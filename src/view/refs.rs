use std::rc::Rc;

use ratatui::{
    crossterm::event::KeyEvent,
    layout::{Constraint, Layout, Rect},
    Frame,
};
use rustc_hash::FxHashSet;

use crate::{
    app::{AppContext, RefFilterChange},
    event::{AppEvent, Sender, UserEvent, UserEventWithCount},
    git::Ref,
    view::{ListRefreshViewContext, RefreshViewContext, RefsRefreshViewContext},
    widget::{
        commit_list::{CommitList, CommitListState, ListScroll},
        ref_list::{RefList, RefListState},
    },
};

#[derive(Debug)]
pub struct RefsView<'a> {
    commit_list_state: Option<CommitListState<'a>>,
    ref_list_state: RefListState,

    ctx: Rc<AppContext>,
    tx: Sender,
}

impl<'a> RefsView<'a> {
    pub fn new(
        commit_list_state: CommitListState<'a>,
        refs: &[&Ref],
        checked_ref_names: Option<&FxHashSet<String>>,
        ctx: Rc<AppContext>,
        tx: Sender,
    ) -> RefsView<'a> {
        let mut ref_list_state = RefListState::new(refs);
        if let Some(names) = checked_ref_names {
            ref_list_state.check_refs(names);
        }
        RefsView {
            commit_list_state: Some(commit_list_state),
            ref_list_state,
            ctx,
            tx,
        }
    }

    pub fn handle_event(&mut self, event_with_count: UserEventWithCount, key: KeyEvent) {
        let event = event_with_count.event;
        let count = event_with_count.count;

        if self.ref_list_state.is_search_editing() {
            // Every key but Enter and Esc edits the query, including the refs list keys.
            match event {
                UserEvent::Confirm => {
                    self.ref_list_state.apply_search();
                    self.update_search_result();
                }
                UserEvent::Cancel => {
                    self.cancel_search();
                }
                _ => {
                    self.ref_list_state.handle_search_input(key);
                    self.update_commit_list_selected();
                    self.update_search_status();
                }
            }
            return;
        }

        match event {
            UserEvent::Quit => {
                self.tx.send(AppEvent::Quit);
            }
            UserEvent::Cancel if self.ref_list_state.is_search_active() => {
                self.cancel_search();
            }
            UserEvent::Cancel | UserEvent::Close | UserEvent::RefList => {
                self.tx.send(AppEvent::CloseRefs);
            }
            UserEvent::Search => {
                self.ref_list_state.start_search();
                self.update_search_status();
            }
            UserEvent::RefCheckAll => {
                self.ref_list_state.check_visible();
            }
            UserEvent::RefUncheckAll => {
                self.ref_list_state.uncheck_all();
            }
            UserEvent::NavigateDown | UserEvent::SelectDown => {
                for _ in 0..count {
                    self.ref_list_state.select_next();
                }
                self.update_commit_list_selected();
            }
            UserEvent::NavigateUp | UserEvent::SelectUp => {
                for _ in 0..count {
                    self.ref_list_state.select_prev();
                }
                self.update_commit_list_selected();
            }
            UserEvent::GoToTop => {
                self.ref_list_state.select_first();
                self.update_commit_list_selected();
            }
            UserEvent::GoToBottom => {
                self.ref_list_state.select_last();
                self.update_commit_list_selected();
            }
            UserEvent::NavigateRight => {
                self.ref_list_state.open_node();
                self.update_commit_list_selected();
            }
            UserEvent::NavigateLeft => {
                self.ref_list_state.close_node();
                self.update_commit_list_selected();
            }
            UserEvent::ShortCopy | UserEvent::FullCopy => {
                self.copy_ref_name();
            }
            UserEvent::HelpToggle => {
                self.tx.send(AppEvent::OpenHelp);
            }
            UserEvent::Refresh => {
                self.refresh();
            }
            UserEvent::RefCheckToggle => {
                self.ref_list_state.toggle_selected_check();
            }
            UserEvent::RefFilterApply => {
                self.apply_ref_filter();
            }
            UserEvent::RefFilterClear => {
                self.change_ref_filter(RefFilterChange::Clear);
            }
            _ => {}
        }
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect) {
        let [list_area, refs_area] = self.split_areas(area);

        let commit_list = CommitList::new(self.ctx.clone());
        f.render_stateful_widget(commit_list, list_area, self.as_mut_list_state());

        let ref_list = RefList::new(self.ctx.clone());
        f.render_stateful_widget(ref_list, refs_area, &mut self.ref_list_state);
    }

    pub fn update_layout(&mut self, area: Rect) {
        let [list_area, _] = self.split_areas(area);
        let state = self.as_mut_list_state();
        state.update_height(list_area.height as usize);
        state.update_list_width(list_area.width);
        // The split depends on the graph width, so settle it within this frame.
        let [settled_area, _] = self.split_areas(area);
        if settled_area.width != list_area.width {
            self.as_mut_list_state()
                .update_list_width(settled_area.width);
        }
    }

    pub fn take_graph_width_changed(&mut self) -> bool {
        self.as_mut_list_state().take_graph_width_changed()
    }

    pub fn prepare_graph_uploads(&mut self, scroll_width: Option<u16>) {
        self.as_mut_list_state()
            .ensure_visible_graph_uploaded(scroll_width);
    }

    pub fn graph_pieced(&self) -> bool {
        self.commit_list_state
            .as_ref()
            .is_some_and(CommitListState::graph_pieced)
    }

    pub fn take_list_scroll(&mut self) -> Option<ListScroll> {
        self.as_mut_list_state().take_pending_scroll()
    }
}

impl<'a> RefsView<'a> {
    pub fn take_list_state(&mut self) -> CommitListState<'a> {
        self.commit_list_state.take().unwrap()
    }

    fn as_mut_list_state(&mut self) -> &mut CommitListState<'a> {
        self.commit_list_state.as_mut().unwrap()
    }

    fn as_list_state(&self) -> &CommitListState<'a> {
        self.commit_list_state.as_ref().unwrap()
    }

    pub fn drain_pending_graph_uploads(&mut self) -> Vec<String> {
        self.as_mut_list_state().drain_pending_graph_uploads()
    }

    pub fn graph_image_ids_sorted(&self) -> Vec<u32> {
        self.as_list_state().graph_image_ids_sorted()
    }

    fn split_areas(&self, area: Rect) -> [Rect; 2] {
        let graph_width = self.as_list_state().graph_area_cell_width() + 1; // graph area + marker
        let refs_width =
            (area.width.saturating_sub(graph_width)).min(self.ctx.ui_config.refs.width);
        Layout::horizontal([Constraint::Min(0), Constraint::Length(refs_width)]).areas(area)
    }

    fn update_commit_list_selected(&mut self) {
        if let Some(key) = self.ref_list_state.selected_ref_key() {
            self.commit_list_state.as_mut().unwrap().select_ref(key);
        }
    }

    fn copy_ref_name(&self) {
        if let Some(selected) = self.ref_list_state.selected_branch() {
            self.copy_to_clipboard("Branch Name".into(), selected);
        } else if let Some(selected) = self.ref_list_state.selected_tag() {
            self.copy_to_clipboard("Tag Name".into(), selected);
        }
    }

    fn copy_to_clipboard(&self, name: String, value: String) {
        self.tx.send(AppEvent::CopyToClipboard { name, value });
    }

    fn cancel_search(&mut self) {
        self.ref_list_state.cancel_search();
        self.update_commit_list_selected();
        self.tx.send(AppEvent::ClearStatusLine);
    }

    fn update_search_status(&self) {
        let state = &self.ref_list_state;
        self.tx.send(AppEvent::UpdateStatusInput {
            message: state.search_query_string(),
            cursor_byte_index: state.search_query_cursor_byte_index(),
            metadata: if state.search_query().is_empty() {
                String::new()
            } else {
                match_count_text(state.search_match_count())
            },
        });
    }

    fn update_search_result(&self) {
        let state = &self.ref_list_state;
        if !state.is_search_active() {
            self.tx.send(AppEvent::ClearStatusLine);
            return;
        }
        let count = state.search_match_count();
        self.tx.send(AppEvent::UpdateSearchResult {
            message: format!(
                "{} (query: \"{}\")",
                match_count_text(count),
                state.search_query()
            ),
            options: String::new(),
            matched: count > 0,
        });
    }

    /// Full names of the checked refs, including checks not applied yet.
    pub fn checked_ref_names(&self) -> Vec<String> {
        self.ref_list_state.checked_ref_names()
    }

    fn apply_ref_filter(&self) {
        let names = self.ref_list_state.checked_ref_names();
        if names.is_empty() {
            self.tx.send(AppEvent::NotifyWarn(
                "No refs checked, check refs to filter first".into(),
            ));
            return;
        }
        self.change_ref_filter(RefFilterChange::Apply(names));
    }

    fn change_ref_filter(&self, change: RefFilterChange) {
        let context = self.refresh_context();
        self.tx.send(AppEvent::ChangeRefFilter { context, change });
    }

    pub fn refresh(&self) {
        self.tx.send(AppEvent::Refresh(self.refresh_context()));
    }

    fn refresh_context(&self) -> RefreshViewContext {
        let list_state = self.as_list_state();
        let list_context = ListRefreshViewContext::from(list_state);
        let (tree_selected, tree_opened) = self.ref_list_state.current_tree_status();
        let refs_context = RefsRefreshViewContext {
            selected: tree_selected,
            opened: tree_opened,
        };
        RefreshViewContext::Refs {
            list_context,
            refs_context,
        }
    }

    pub fn reset_refs_with(&mut self, refs_context: RefsRefreshViewContext) {
        self.ref_list_state
            .reset_tree_status(refs_context.selected, refs_context.opened);

        let (selected_row, _, _) = self.as_list_state().current_list_status();
        self.update_commit_list_selected();
        self.as_mut_list_state().restore_selected_row(selected_row);
    }
}

fn match_count_text(count: usize) -> String {
    let unit = if count == 1 { "ref" } else { "refs" };
    format!("{count} matching {unit}")
}
