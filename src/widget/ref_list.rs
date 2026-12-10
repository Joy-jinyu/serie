use std::{collections::HashSet, rc::Rc};

use ratatui::{
    buffer::Buffer,
    crossterm::event::{Event, KeyEvent},
    layout::Rect,
    style::Style,
    widgets::{Block, Borders, Padding, StatefulWidget},
};
use rustc_hash::FxHashSet;
use semver::Version;
use tui_input::{backend::crossterm::EventHandler, Input};

use crate::{
    app::AppContext,
    git::{full_ref_name, Ref, RefKey, RefKind},
};

const TREE_BRANCH_ROOT_IDENT: &str = "__branches__";
const TREE_REMOTE_ROOT_IDENT: &str = "__remotes__";
const TREE_TAG_ROOT_IDENT: &str = "__tags__";
const TREE_STASH_ROOT_IDENT: &str = "__stashes__";

const TREE_BRANCH_ROOT_TEXT: &str = "Branches";
const TREE_REMOTE_ROOT_TEXT: &str = "Remotes";
const TREE_TAG_ROOT_TEXT: &str = "Tags";
const TREE_STASH_ROOT_TEXT: &str = "Stashes";

const CHECKED_SYMBOL: &str = "✓ ";

#[derive(Debug)]
pub struct RefListState {
    roots: Vec<RefTreeNode>,
    /// Refs that can be checked for the ref filter: branches, remote branches and tags.
    checkable: FxHashSet<(RefKind, String)>,
    checked: FxHashSet<(RefKind, String)>,
    visible_rows: Vec<VisibleRefRow>,
    selected: Vec<String>,
    opened: HashSet<Vec<String>>,
    offset: usize,
    scroll_to_selection: bool,
    /// A non-empty query turns the tree into a flat list of the matching refs.
    search_input: Input,
    search_editing: bool,
}

impl RefListState {
    pub fn new(refs: &[&Ref]) -> Self {
        let selected = vec![TREE_BRANCH_ROOT_IDENT.into()];
        let opened = HashSet::from([selected.clone()]);
        let checkable = refs
            .iter()
            .filter(|r| r.kind() != RefKind::Stash)
            .map(|r| (r.kind(), r.name().to_string()))
            .collect();
        let mut state = Self {
            roots: build_ref_tree_nodes(refs),
            checkable,
            checked: FxHashSet::default(),
            visible_rows: Vec::new(),
            selected,
            opened,
            offset: 0,
            scroll_to_selection: true,
            search_input: Input::default(),
            search_editing: false,
        };
        state.rebuild_visible_rows();
        state
    }

    pub fn select_next(&mut self) {
        let next = self
            .selected_index()
            .map_or(0, |index| index.saturating_add(1))
            .min(self.visible_rows.len().saturating_sub(1));
        self.select_visible_index(next);
    }

    pub fn select_prev(&mut self) {
        let prev = self
            .selected_index()
            .map_or(self.visible_rows.len().saturating_sub(1), |index| {
                index.saturating_sub(1)
            });
        self.select_visible_index(prev);
    }

    pub fn select_first(&mut self) {
        self.select_visible_index(0);
    }

    pub fn select_last(&mut self) {
        self.select_visible_index(self.visible_rows.len().saturating_sub(1));
    }

    pub fn open_node(&mut self) {
        // Search rows are always shown open; the tree keeps its state until the search ends.
        if self.is_search_active() {
            return;
        }
        if self
            .visible_rows
            .iter()
            .any(|row| row.identifier == self.selected && row.has_children)
            && self.opened.insert(self.selected.clone())
        {
            self.rebuild_visible_rows();
            self.scroll_to_selection = true;
        }
    }

    pub fn close_node(&mut self) {
        if self.is_search_active() {
            if self.selected.len() > 1 {
                self.selected.truncate(1);
                self.scroll_to_selection = true;
            }
            return;
        }
        if self.opened.remove(&self.selected) {
            self.rebuild_visible_rows();
        } else if self.selected.len() > 1 {
            self.selected.pop();
        }
        // The four category roots always remain selectable.
        self.scroll_to_selection = true;
    }

    pub fn selected_ref_key(&self) -> Option<RefKey<'_>> {
        ref_key_of(&self.selected)
    }

    /// Checks the refs whose full names are given, such as `refs/heads/master`.
    pub fn check_refs(&mut self, full_names: &FxHashSet<String>) {
        self.checked = self
            .checkable
            .iter()
            .filter(|(kind, name)| {
                full_ref_name(*kind, name).is_some_and(|full_name| full_names.contains(&full_name))
            })
            .cloned()
            .collect();
    }

    /// Checks or unchecks the selected ref. Category and directory nodes and stashes are left alone.
    pub fn toggle_selected_check(&mut self) {
        let Some((kind, name)) = self.selected_ref_key() else {
            return;
        };
        let key = (kind, name.to_string());
        if !self.checkable.contains(&key) {
            return;
        }
        if !self.checked.remove(&key) {
            self.checked.insert(key);
        }
    }

    /// Checks every checkable ref in the visible rows: the opened part of the tree, or all search matches.
    pub fn check_visible(&mut self) {
        let keys: Vec<(RefKind, String)> = self
            .visible_rows
            .iter()
            .filter_map(|row| ref_key_of(&row.identifier))
            .map(|(kind, name)| (kind, name.to_string()))
            .filter(|key| self.checkable.contains(key))
            .collect();
        self.checked.extend(keys);
    }

    /// Unchecks every ref, visible or not.
    pub fn uncheck_all(&mut self) {
        self.checked.clear();
    }

    pub fn is_search_editing(&self) -> bool {
        self.search_editing
    }

    /// Whether a query filters the list, while it is edited or after it is confirmed.
    pub fn is_search_active(&self) -> bool {
        self.search_editing || !self.search_input.value().is_empty()
    }

    pub fn start_search(&mut self) {
        self.search_editing = true;
    }

    pub fn handle_search_input(&mut self, key: KeyEvent) {
        let selected = tree_path(&self.selected);
        self.search_input.handle_event(&Event::Key(key));
        if self.search_input.value().is_empty() {
            self.show_tree_selecting(selected);
            return;
        }
        self.rebuild_visible_rows();
        // A search row is `[root, short name]`.
        self.selected = match selected.as_slice() {
            [root, .., name] => vec![root.clone(), name.clone()],
            _ => selected,
        };
        if self.selected_index().is_none() {
            // Move to the first match. With no match nothing is selected, so no key acts on a hidden ref.
            self.selected = self
                .visible_rows
                .iter()
                .find(|row| row.depth > 0)
                .map(|row| row.identifier.clone())
                .unwrap_or_default();
        }
        self.offset = 0;
        self.scroll_to_selection = true;
    }

    /// Keeps the list filtered and goes back to moving in it. An empty query ends the search.
    pub fn apply_search(&mut self) {
        self.search_editing = false;
        if self.search_input.value().is_empty() {
            self.cancel_search();
        }
    }

    /// Shows the whole tree again, keeping the selected ref selected.
    pub fn cancel_search(&mut self) {
        let selected = tree_path(&self.selected);
        self.search_editing = false;
        self.search_input.reset();
        self.show_tree_selecting(selected);
    }

    /// Rebuilds the tree rows with `selected` (a tree path) opened up to and selected.
    fn show_tree_selecting(&mut self, selected: Vec<String>) {
        for depth in 1..selected.len() {
            self.opened.insert(selected[..depth].to_vec());
        }
        self.rebuild_visible_rows();
        self.selected = selected;
        if self.selected_index().is_none() {
            self.selected = vec![TREE_BRANCH_ROOT_IDENT.into()];
        }
        self.offset = 0;
        self.scroll_to_selection = true;
    }

    /// The query shown in the status line, with the `/` prompt.
    pub fn search_query_string(&self) -> String {
        format!("/{}", self.search_input.value())
    }

    pub fn search_query_cursor_byte_index(&self) -> usize {
        let query = self.search_input.value();
        query
            .char_indices()
            .nth(self.search_input.cursor())
            .map_or(query.len(), |(index, _)| index)
            + 1 // add 1 for "/"
    }

    pub fn search_query(&self) -> &str {
        self.search_input.value()
    }

    /// Number of refs listed while searching.
    pub fn search_match_count(&self) -> usize {
        if self.search_input.value().is_empty() {
            return 0;
        }
        self.visible_rows.iter().filter(|row| row.depth > 0).count()
    }

    /// Full names of the checked refs, sorted.
    pub fn checked_ref_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .checked
            .iter()
            .filter_map(|(kind, name)| full_ref_name(*kind, name))
            .collect();
        names.sort();
        names
    }

    fn is_checked(&self, identifier: &[String]) -> bool {
        ref_key_of(identifier)
            .is_some_and(|(kind, name)| self.checked.contains(&(kind, name.to_string())))
    }

    pub fn selected_branch(&self) -> Option<String> {
        if self.selected.len() > 1
            && (self.selected[0] == TREE_BRANCH_ROOT_IDENT
                || self.selected[0] == TREE_REMOTE_ROOT_IDENT)
        {
            self.selected.last().cloned()
        } else {
            None
        }
    }

    pub fn selected_tag(&self) -> Option<String> {
        if self.selected.len() > 1 && self.selected[0] == TREE_TAG_ROOT_IDENT {
            self.selected.last().cloned()
        } else {
            None
        }
    }

    /// Selection and opened nodes of the tree, with a search match translated to its place in the tree.
    pub fn current_tree_status(&self) -> (Vec<String>, Vec<Vec<String>>) {
        let selected = tree_path(&self.selected);
        let mut opened: Vec<Vec<String>> = self.opened.iter().cloned().collect();
        opened.extend((1..selected.len()).map(|depth| selected[..depth].to_vec()));
        (selected, opened)
    }

    pub fn reset_tree_status(&mut self, selected: Vec<String>, opened: Vec<Vec<String>>) {
        self.opened = opened.into_iter().collect();
        self.rebuild_visible_rows();
        self.selected = selected;
        while !self.selected.is_empty() && self.selected_index().is_none() {
            self.selected.pop();
        }
        if self.selected.is_empty() {
            self.selected = vec![TREE_BRANCH_ROOT_IDENT.into()];
        }
        self.scroll_to_selection = true;
    }

    fn selected_index(&self) -> Option<usize> {
        self.visible_rows
            .iter()
            .position(|row| row.identifier == self.selected)
    }

    fn select_visible_index(&mut self, index: usize) {
        if let Some(row) = self.visible_rows.get(index) {
            self.selected.clone_from(&row.identifier);
            self.scroll_to_selection = true;
        }
    }

    fn rebuild_visible_rows(&mut self) {
        self.visible_rows.clear();
        let query = self.search_input.value().to_lowercase();
        if query.is_empty() {
            collect_visible_rows(&self.roots, &self.opened, &[], &mut self.visible_rows);
        } else {
            collect_search_rows(&self.roots, &query, &mut self.visible_rows);
        }
    }
}

fn ref_key_of(identifier: &[String]) -> Option<RefKey<'_>> {
    let [root, .., name] = identifier else {
        return None;
    };
    let kind = match root.as_str() {
        TREE_BRANCH_ROOT_IDENT => RefKind::Branch,
        TREE_REMOTE_ROOT_IDENT => RefKind::RemoteBranch,
        TREE_TAG_ROOT_IDENT => RefKind::Tag,
        TREE_STASH_ROOT_IDENT => RefKind::Stash,
        _ => return None,
    };
    Some((kind, name))
}

/// Tree path of a row: `[root, "origin", "origin/master"]` for `[root, "origin/master"]`.
fn tree_path(identifier: &[String]) -> Vec<String> {
    let [root, .., name] = identifier else {
        return identifier.to_vec();
    };
    let mut path = vec![root.clone()];
    let mut prefix = String::new();
    for part in name.split('/') {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        path.push(prefix.clone());
    }
    path
}

#[derive(Debug)]
struct VisibleRefRow {
    identifier: Vec<String>,
    name: String,
    depth: usize,
    has_children: bool,
    expanded: bool,
}

fn collect_visible_rows(
    nodes: &[RefTreeNode],
    opened: &HashSet<Vec<String>>,
    parent: &[String],
    rows: &mut Vec<VisibleRefRow>,
) {
    for node in nodes {
        let mut identifier = parent.to_vec();
        identifier.push(node.identifier.clone());
        let expanded = opened.contains(&identifier);
        rows.push(VisibleRefRow {
            identifier: identifier.clone(),
            name: node.name.clone(),
            depth: parent.len(),
            has_children: !node.children.is_empty(),
            expanded,
        });
        if expanded {
            collect_visible_rows(&node.children, opened, &identifier, rows);
        }
    }
}

/// Category roots that have matches, each followed by its matching refs by short name.
/// `query` is lowercase; a ref matches when its name (or a stash message) contains it.
fn collect_search_rows(roots: &[RefTreeNode], query: &str, rows: &mut Vec<VisibleRefRow>) {
    for root in roots {
        let mut leaves = Vec::new();
        collect_leaves(&root.children, &mut leaves);
        let is_stash = root.identifier == TREE_STASH_ROOT_IDENT;
        let matches: Vec<&RefTreeNode> = leaves
            .into_iter()
            .filter(|leaf| {
                leaf.identifier.to_lowercase().contains(query)
                    || (is_stash && leaf.name.to_lowercase().contains(query))
            })
            .collect();
        if matches.is_empty() {
            continue;
        }
        rows.push(VisibleRefRow {
            identifier: vec![root.identifier.clone()],
            name: root.name.clone(),
            depth: 0,
            has_children: true,
            expanded: true,
        });
        rows.extend(matches.into_iter().map(|leaf| VisibleRefRow {
            identifier: vec![root.identifier.clone(), leaf.identifier.clone()],
            // A stash row shows its message, a ref row its whole short name.
            name: if is_stash {
                leaf.name.clone()
            } else {
                leaf.identifier.clone()
            },
            depth: 1,
            has_children: false,
            expanded: false,
        }));
    }
}

fn collect_leaves<'a>(nodes: &'a [RefTreeNode], leaves: &mut Vec<&'a RefTreeNode>) {
    for node in nodes {
        if node.children.is_empty() {
            leaves.push(node);
        } else {
            collect_leaves(&node.children, leaves);
        }
    }
}

pub struct RefList {
    ctx: Rc<AppContext>,
}

impl RefList {
    pub fn new(ctx: Rc<AppContext>) -> RefList {
        RefList { ctx }
    }
}

impl StatefulWidget for RefList {
    type State = RefListState;

    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let block = Block::default()
            .borders(Borders::LEFT)
            .style(Style::default().fg(self.ctx.color_theme.divider_fg))
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        ratatui::widgets::Widget::render(block, area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let height = inner.height as usize;
        state.offset = state.offset.min(state.visible_rows.len().saturating_sub(1));
        if state.scroll_to_selection {
            if let Some(index) = state.selected_index() {
                if index < state.offset {
                    state.offset = index;
                } else if index >= state.offset + height {
                    state.offset = index + 1 - height;
                }
            }
            state.scroll_to_selection = false;
        }

        let item_style = Style::default().fg(self.ctx.color_theme.fg);
        let highlight_style = Style::default()
            .bg(self.ctx.color_theme.ref_selected_bg)
            .fg(self.ctx.color_theme.ref_selected_fg);

        for (line, row) in state
            .visible_rows
            .iter()
            .skip(state.offset)
            .take(height)
            .enumerate()
        {
            let y = inner.y + line as u16;
            let symbol = if !row.has_children {
                if state.is_checked(&row.identifier) {
                    CHECKED_SYMBOL
                } else {
                    "  "
                }
            } else if row.expanded {
                "▾ "
            } else {
                "▸ "
            };
            let prefix = format!("{}{symbol}", "  ".repeat(row.depth));
            let (text_x, _) = buf.set_stringn(inner.x, y, prefix, inner.width as usize, item_style);
            let remaining = inner.width.saturating_sub(text_x - inner.x);
            buf.set_stringn(text_x, y, &row.name, remaining as usize, item_style);
            if row.identifier == state.selected {
                buf.set_style(Rect::new(inner.x, y, inner.width, 1), highlight_style);
            }
        }
    }
}

fn build_ref_tree_nodes(refs: &[&Ref]) -> Vec<RefTreeNode> {
    let mut branch_refs = Vec::new();
    let mut remote_refs = Vec::new();
    let mut tag_refs = Vec::new();
    let mut stash_refs = Vec::new();

    for &r in refs {
        match r {
            Ref::Tag { name, .. } => tag_refs.push(name.into()),
            Ref::Branch { name, .. } => branch_refs.push(name.into()),
            Ref::RemoteBranch { name, .. } => remote_refs.push(name.into()),
            Ref::Stash { name, message, .. } => stash_refs.push((name.into(), message.into())),
        }
    }

    let mut branch_nodes = refs_to_ref_tree_nodes(branch_refs);
    let mut remote_nodes = refs_to_ref_tree_nodes(remote_refs);
    let mut tag_nodes = refs_to_ref_tree_nodes(tag_refs);
    let mut stash_nodes = refs_to_stash_ref_tree_nodes(stash_refs);

    sort_branch_tree_nodes(&mut branch_nodes);
    sort_branch_tree_nodes(&mut remote_nodes);
    sort_tag_tree_nodes(&mut tag_nodes);
    sort_stash_tree_nodes(&mut stash_nodes);

    vec![
        RefTreeNode::new(
            TREE_BRANCH_ROOT_IDENT.into(),
            TREE_BRANCH_ROOT_TEXT.into(),
            branch_nodes,
        ),
        RefTreeNode::new(
            TREE_REMOTE_ROOT_IDENT.into(),
            TREE_REMOTE_ROOT_TEXT.into(),
            remote_nodes,
        ),
        RefTreeNode::new(
            TREE_TAG_ROOT_IDENT.into(),
            TREE_TAG_ROOT_TEXT.into(),
            tag_nodes,
        ),
        RefTreeNode::new(
            TREE_STASH_ROOT_IDENT.into(),
            TREE_STASH_ROOT_TEXT.into(),
            stash_nodes,
        ),
    ]
}

#[derive(Debug)]
struct RefTreeNode {
    identifier: String,
    name: String,
    children: Vec<RefTreeNode>,
}

impl RefTreeNode {
    fn new(identifier: String, name: String, children: Vec<Self>) -> Self {
        Self {
            identifier,
            name,
            children,
        }
    }
}

fn refs_to_stash_ref_tree_nodes(ref_name_messages: Vec<(String, String)>) -> Vec<RefTreeNode> {
    let mut nodes: Vec<RefTreeNode> = Vec::new();
    for (name, message) in ref_name_messages {
        let node = RefTreeNode {
            identifier: name.clone(),
            name: message.to_string(),
            children: Vec::new(),
        };
        nodes.push(node);
    }
    nodes
}

fn refs_to_ref_tree_nodes(ref_names: Vec<String>) -> Vec<RefTreeNode> {
    let mut nodes: Vec<RefTreeNode> = Vec::new();

    for ref_name in ref_names {
        let mut current_nodes = &mut nodes;
        let mut parent_identifier = String::new();

        for part in ref_name.split('/') {
            if let Some(index) = current_nodes.iter().position(|n| n.name == part) {
                let node = &mut current_nodes[index];
                current_nodes = &mut node.children;
                parent_identifier.clone_from(&node.identifier);
            } else {
                let identifier = if parent_identifier.is_empty() {
                    part.to_string()
                } else {
                    format!("{parent_identifier}/{part}")
                };
                let node = RefTreeNode {
                    identifier: identifier.clone(),
                    name: part.to_string(),
                    children: Vec::new(),
                };
                current_nodes.push(node);
                current_nodes = current_nodes.last_mut().unwrap().children.as_mut();
                parent_identifier = identifier;
            }
        }
    }

    nodes
}

fn sort_branch_tree_nodes(nodes: &mut [RefTreeNode]) {
    nodes.sort_by(|a, b| {
        b.children
            .len()
            .cmp(&a.children.len())
            .then(a.name.cmp(&b.name))
    });
    for node in nodes {
        sort_branch_tree_nodes(&mut node.children);
    }
}

fn sort_tag_tree_nodes(nodes: &mut [RefTreeNode]) {
    nodes.sort_by(|a, b| {
        let a_version = parse_semantic_version_tag(&a.name);
        let b_version = parse_semantic_version_tag(&b.name);
        if a_version.is_none() && b_version.is_none() {
            // if both are not semantic versions, sort by name asc
            a.name.cmp(&b.name)
        } else {
            // if both are semantic versions, sort by version desc
            // if only one is a semantic version, it will be sorted first
            b_version.cmp(&a_version)
        }
    });
}

fn sort_stash_tree_nodes(nodes: &mut [RefTreeNode]) {
    nodes.sort_by(|a, b| a.identifier.cmp(&b.identifier));
}

fn parse_semantic_version_tag(tag: &str) -> Option<Version> {
    let tag = tag.trim_start_matches('v');
    Version::parse(tag).ok()
}
