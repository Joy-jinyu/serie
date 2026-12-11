//! The ref filter panel: an input box over the branches (and tags, when shown), with preset
//! filters above them. Enter applies one filter, decided by [`RefFilterPanelState::enter_action`].

use ratatui::crossterm::event::{Event, KeyEvent};
use tui_input::{backend::crossterm::EventHandler, Input};

use crate::{
    git::{full_ref_name, is_filterable_branch, short_ref_name, Head, Ref, RefKind, RefSelection},
    ref_filter::describe,
};

#[derive(Debug)]
struct Entry {
    full_name: String,
    name: String,
    lowercase: String,
    is_tag: bool,
    is_current: bool,
    checked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetAction {
    /// Show all refs.
    Clear,
    Apply(RefSelection),
}

#[derive(Debug)]
pub struct Preset {
    pub label: String,
    pub action: PresetAction,
    /// What Enter does on this row, after `Enter: `.
    hint: String,
}

/// What Enter does now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnterAction {
    Clear,
    Apply(RefSelection),
    /// Nothing to apply; the text says why.
    Nothing(String),
}

/// A row of the panel list as it is drawn.
pub enum Row<'a> {
    Preset(&'a Preset),
    Ref {
        name: &'a str,
        is_tag: bool,
        is_current: bool,
        checked: bool,
    },
}

/// Everything the panel needs to know about the loaded repository.
pub struct PanelSource<'a> {
    pub refs: &'a [&'a Ref],
    pub head: &'a Head,
    pub main_branch: Option<&'a str>,
    /// The applied filter and the full names it selected.
    pub applied: Option<(&'a RefSelection, Vec<String>)>,
    pub recent: &'a [RefSelection],
}

#[derive(Debug)]
pub struct RefFilterPanelState {
    /// Branches (local ones first, the current one first of all), then tags.
    entries: Vec<Entry>,
    branch_count: usize,
    show_tags: bool,
    input: Input,
    /// Indices into `entries` of the listed refs.
    matches: Vec<usize>,
    presets: Vec<Preset>,
    /// Over the presets, then the matches. `presets.len() + matches.len()` selects nothing.
    cursor: usize,
    pub(crate) offset: usize,
}

impl RefFilterPanelState {
    pub fn new(source: PanelSource) -> Self {
        let current_branch = match source.head {
            Head::Branch { name } => Some(name.as_str()),
            _ => None,
        };
        let mut entries: Vec<Entry> = source
            .refs
            .iter()
            .filter(|r| is_filterable_branch(r) || r.kind() == RefKind::Tag)
            .filter_map(|r| {
                let full_name = full_ref_name(r.kind(), r.name())?;
                Some(Entry {
                    name: r.name().to_string(),
                    lowercase: r.name().to_lowercase(),
                    is_tag: r.kind() == RefKind::Tag,
                    is_current: r.kind() == RefKind::Branch && Some(r.name()) == current_branch,
                    checked: false,
                    full_name,
                })
            })
            .collect();
        // Local branches before remote ones before tags, by name, with the current branch first.
        let order = |e: &Entry| match (e.is_tag, e.full_name.starts_with("refs/heads/")) {
            (false, true) => 0,
            (false, false) => 1,
            (true, _) => 2,
        };
        entries.sort_by(|a, b| {
            (order(a), !a.is_current, &a.name).cmp(&(order(b), !b.is_current, &b.name))
        });
        entries.dedup_by(|a, b| a.full_name == b.full_name);
        let branch_count = entries.iter().filter(|e| !e.is_tag).count();

        let presets = build_presets(&source);
        let mut state = Self {
            entries,
            branch_count,
            show_tags: false,
            input: Input::default(),
            matches: Vec::new(),
            presets,
            cursor: 0,
            offset: 0,
        };
        state.prefill(source.applied);
        state
    }

    /// Starts from the applied filter: its checks, its text, or its preset row.
    fn prefill(&mut self, applied: Option<(&RefSelection, Vec<String>)>) {
        let Some((selection, selected)) = applied else {
            self.update_matches();
            return;
        };
        match selection {
            RefSelection::Contains { text, tags } => {
                self.show_tags = *tags;
                self.input = Input::new(text.clone());
                self.update_matches();
                self.cursor = self.presets.len();
            }
            RefSelection::Names(_) => {
                self.show_tags = self
                    .entries
                    .iter()
                    .any(|e| e.is_tag && selected.contains(&e.full_name));
                for entry in &mut self.entries {
                    entry.checked = selected.contains(&entry.full_name);
                }
                self.update_matches();
                self.cursor = self.presets.len();
            }
            // Kept as what it is, so refs created later still count: its preset row.
            RefSelection::Patterns(_) | RefSelection::Current | RefSelection::CurrentAndMain => {
                self.update_matches();
                let target = PresetAction::Apply(selection.clone());
                self.cursor = self
                    .presets
                    .iter()
                    .position(|preset| preset.action == target)
                    .unwrap_or(0);
            }
        }
    }

    pub fn handle_input(&mut self, key: KeyEvent) {
        let before = self.input.value().to_string();
        self.input.handle_event(&Event::Key(key));
        if self.input.value() != before {
            self.update_matches();
            self.cursor = self.presets.len();
            self.offset = 0;
        }
    }

    pub fn toggle_tags(&mut self) {
        self.show_tags = !self.show_tags;
        if !self.show_tags {
            // What is checked stays what is listed.
            self.entries
                .iter_mut()
                .filter(|e| e.is_tag)
                .for_each(|e| e.checked = false);
        }
        let selected = self.selected_entry();
        self.update_matches();
        self.cursor = selected
            .and_then(|index| self.matches.iter().position(|&m| m == index))
            .map_or(self.cursor.min(self.row_count()), |row| {
                self.presets.len() + row
            });
    }

    pub fn select_next(&mut self) {
        if self.cursor + 1 < self.row_count() {
            self.cursor += 1;
        }
    }

    pub fn select_prev(&mut self) {
        self.cursor = self.cursor.min(self.row_count()).saturating_sub(1);
    }

    /// Checks or unchecks the ref under the cursor; presets cannot be checked.
    pub fn toggle_check(&mut self) {
        if let Some(index) = self.selected_entry() {
            self.entries[index].checked = !self.entries[index].checked;
        }
    }

    pub fn enter_action(&self) -> EnterAction {
        self.decide_enter().0
    }

    /// The bottom line of the panel: what Enter does now.
    pub fn enter_hint(&self) -> String {
        format!("Enter: {}", self.decide_enter().1)
    }

    /// The one rule for Enter, in order: the preset under the cursor; the checked refs; every ref
    /// containing the typed text; the ref under the cursor. With the action, what it does in words.
    /// The preset comes first so checks brought back from the applied filter never hide it.
    fn decide_enter(&self) -> (EnterAction, String) {
        if let Some(preset) = self.presets.get(self.cursor) {
            let action = match &preset.action {
                PresetAction::Clear => EnterAction::Clear,
                PresetAction::Apply(selection) => EnterAction::Apply(selection.clone()),
            };
            return (action, preset.hint.clone());
        }
        let checked: Vec<&Entry> = self.entries.iter().filter(|e| e.checked).collect();
        if let [only] = checked.as_slice() {
            let selection = RefSelection::Names(vec![only.full_name.clone()]);
            return (
                EnterAction::Apply(selection),
                format!("show only {}", only.name),
            );
        }
        if !checked.is_empty() {
            let mut names: Vec<String> = checked.iter().map(|e| e.full_name.clone()).collect();
            names.sort();
            let unit = if checked.iter().any(|e| e.is_tag) {
                "refs"
            } else {
                "branches"
            };
            let hint = format!("show only the {} checked {unit}", checked.len());
            return (EnterAction::Apply(RefSelection::Names(names)), hint);
        }
        let query = self.input.value();
        if !query.is_empty() {
            if self.matches.is_empty() {
                let why = format!("nothing contains \"{query}\"");
                return (EnterAction::Nothing(why.clone()), why);
            }
            let what = if self.show_tags { "refs" } else { "branches" };
            let hint = format!(
                "show {what} containing \"{query}\" ({} now, new ones too)",
                self.matches.len()
            );
            let selection = RefSelection::Contains {
                text: query.to_string(),
                tags: self.show_tags,
            };
            return (EnterAction::Apply(selection), hint);
        }
        match self.selected_entry() {
            Some(index) => {
                let entry = &self.entries[index];
                let selection = RefSelection::Names(vec![entry.full_name.clone()]);
                (
                    EnterAction::Apply(selection),
                    format!("show only {}", entry.name),
                )
            }
            None => {
                let why = "nothing selected".to_string();
                (EnterAction::Nothing(why.clone()), why)
            }
        }
    }

    pub fn input(&self) -> &Input {
        &self.input
    }

    pub fn show_tags(&self) -> bool {
        self.show_tags
    }

    pub fn preset_count(&self) -> usize {
        self.presets.len()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn match_count(&self) -> usize {
        self.matches.len()
    }

    pub fn branch_count(&self) -> usize {
        self.branch_count
    }

    pub fn tag_count(&self) -> usize {
        self.entries.len() - self.branch_count
    }

    pub fn checked_count(&self) -> usize {
        self.entries.iter().filter(|e| e.checked).count()
    }

    pub fn presets(&self) -> &[Preset] {
        &self.presets
    }

    /// The listed refs from `start`, at most `len`.
    pub fn match_rows(&self, start: usize, len: usize) -> impl Iterator<Item = Row<'_>> {
        self.matches.iter().skip(start).take(len).map(|&index| {
            let e = &self.entries[index];
            Row::Ref {
                name: &e.name,
                is_tag: e.is_tag,
                is_current: e.is_current,
                checked: e.checked,
            }
        })
    }

    fn row_count(&self) -> usize {
        self.presets.len() + self.matches.len()
    }

    fn selected_entry(&self) -> Option<usize> {
        self.cursor
            .checked_sub(self.presets.len())
            .and_then(|row| self.matches.get(row).copied())
    }

    fn update_matches(&mut self) {
        let query = self.input.value().to_lowercase();
        let show_tags = self.show_tags;
        self.matches = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| (show_tags || !e.is_tag) && e.lowercase.contains(&query))
            .map(|(index, _)| index)
            .collect();
    }
}

fn build_presets(source: &PanelSource) -> Vec<Preset> {
    let mut presets = vec![Preset {
        label: "All branches".into(),
        action: PresetAction::Clear,
        hint: "show all branches".into(),
    }];
    let current = match source.head {
        Head::Branch { name } => Some(name.clone()),
        Head::Detached { target } => Some(format!("detached at {}", target.as_short_hash())),
        Head::None => None,
    };
    if let Some(current) = current {
        presets.push(Preset {
            label: format!("Current branch ({current})"),
            action: PresetAction::Apply(RefSelection::Current),
            hint: format!("show only the current branch ({current})"),
        });
        if let Some(main) = source.main_branch {
            let main = short_ref_name(main);
            presets.push(Preset {
                label: format!("Current branch + main ({main})"),
                action: PresetAction::Apply(RefSelection::CurrentAndMain),
                hint: format!("show the current branch and {main}"),
            });
        }
    }
    // Patterns from the command line or the config have no row of their own otherwise.
    if let Some((selection @ RefSelection::Patterns(_), _)) = &source.applied {
        if !source.recent.contains(selection) {
            let description = describe(selection);
            presets.push(Preset {
                label: format!("Applied: {description}"),
                action: PresetAction::Apply((*selection).clone()),
                hint: format!("keep showing {description}"),
            });
        }
    }
    presets.extend(source.recent.iter().map(|selection| {
        let description = describe(selection);
        Preset {
            label: format!("Recent: {description}"),
            action: PresetAction::Apply(selection.clone()),
            hint: format!("show {description}"),
        }
    }));
    presets
}
