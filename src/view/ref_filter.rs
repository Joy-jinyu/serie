use std::rc::Rc;

use ratatui::{
    crossterm::event::KeyEvent,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph},
    Frame,
};

use crate::{
    app::{input_cursor_byte_index, status_input_line, AppContext},
    config::CursorType,
    event::{AppEvent, Sender, UserEvent, UserEventWithCount},
    ref_filter::RefFilterChange,
    view::{ListRefreshViewContext, RefreshViewContext},
    widget::{
        commit_list::{CommitList, CommitListState, ListScroll},
        ref_filter_panel::{EnterAction, RefFilterPanelState, Row},
    },
};

const PROMPT: &str = "> ";
const MAX_WIDTH: u16 = 100;
const MIN_WIDTH: u16 = 50;
const MAX_LIST_HEIGHT: u16 = 20;

#[derive(Debug)]
pub struct RefFilterView<'a> {
    commit_list_state: Option<CommitListState<'a>>,
    panel_state: RefFilterPanelState,

    ctx: Rc<AppContext>,
    tx: Sender,
}

impl<'a> RefFilterView<'a> {
    pub fn new(
        commit_list_state: CommitListState<'a>,
        panel_state: RefFilterPanelState,
        ctx: Rc<AppContext>,
        tx: Sender,
    ) -> RefFilterView<'a> {
        RefFilterView {
            commit_list_state: Some(commit_list_state),
            panel_state,
            ctx,
            tx,
        }
    }

    pub fn handle_event(&mut self, event_with_count: UserEventWithCount, key: KeyEvent) {
        match event_with_count.event {
            UserEvent::Confirm => self.apply(),
            UserEvent::Cancel => self.tx.send(AppEvent::CloseRefFilter),
            UserEvent::RefFilterCheck => self.panel_state.toggle_check(),
            UserEvent::RefFilterTagsToggle => self.panel_state.toggle_tags(),
            UserEvent::RefFilterUp => self.panel_state.select_prev(),
            UserEvent::RefFilterDown => self.panel_state.select_next(),
            _ => self.panel_state.handle_input(key),
        }
    }

    fn apply(&self) {
        let change = match self.panel_state.enter_action() {
            EnterAction::Clear => RefFilterChange::Clear,
            EnterAction::Apply(selection) => RefFilterChange::Apply(selection),
            EnterAction::Nothing(why) => {
                self.tx
                    .send(AppEvent::NotifyWarn(format!("Nothing to apply: {why}")));
                return;
            }
        };
        let list_context = ListRefreshViewContext::from(self.as_list_state());
        let context = RefreshViewContext::List { list_context };
        self.tx.send(AppEvent::ChangeRefFilter { context, change });
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect) {
        let commit_list = CommitList::new(self.ctx.clone());
        f.render_stateful_widget(commit_list, area, self.as_mut_list_state());
        self.render_panel(f, area);
    }

    /// The area the panel covers in the view `area`.
    pub fn panel_area(&self, area: Rect) -> Rect {
        let width = ((u32::from(area.width) * 7 / 10) as u16)
            .clamp(MIN_WIDTH, MAX_WIDTH)
            .min(area.width.saturating_sub(2))
            .max(area.width.min(1));
        // Borders, input, three separators, presets, list, two footer lines.
        let wanted = 2 + 1 + 3 + self.panel_state.preset_count() as u16 + MAX_LIST_HEIGHT + 2;
        let height = wanted
            .min(area.height.saturating_sub(2))
            .max(area.height.min(1));
        Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        )
    }

    fn render_panel(&mut self, f: &mut Frame, area: Rect) {
        let theme = &self.ctx.color_theme;
        let panel = self.panel_area(area);
        f.render_widget(Clear, panel);
        let divider = Style::default().fg(theme.divider_fg);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(divider)
            .title(Span::styled(" Ref filter ", Style::default().fg(theme.fg)))
            .style(Style::default().bg(theme.bg))
            .padding(Padding::horizontal(1));
        let inner = block.inner(panel);
        f.render_widget(block, panel);
        if inner.is_empty() {
            return;
        }

        let state = &mut self.panel_state;
        let preset_count = state.preset_count() as u16;
        let [input_area, sep1, presets_area, sep2, list_area, sep3, footer_area] =
            Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(preset_count),
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(1),
                Constraint::Length(2),
            ])
            .areas(inner);

        // Input
        let value = state.input().value();
        let message = format!("{PROMPT}{value}");
        let cursor_byte_index = PROMPT.len() + input_cursor_byte_index(state.input());
        let cursor_type = &self.ctx.ui_config.common.cursor_type;
        let line = status_input_line(
            &message,
            cursor_byte_index,
            cursor_type,
            Style::default().fg(theme.status_input_fg),
            Style::default().fg(theme.virtual_cursor_fg),
        );
        f.render_widget(Paragraph::new(line), input_area);
        if let CursorType::Native = cursor_type {
            let x = Line::raw(&message[..cursor_byte_index]).width() as u16;
            if input_area.width > x {
                f.set_cursor_position((input_area.x + x, input_area.y));
            }
        }

        for sep in [sep1, sep2, sep3] {
            let line = "─".repeat(sep.width as usize);
            f.render_widget(Paragraph::new(line).style(divider), sep);
        }

        let normal = Style::default().fg(theme.fg);
        let selected = Style::default()
            .fg(theme.ref_selected_fg)
            .bg(theme.ref_selected_bg);
        let cursor = state.cursor();

        // Presets
        for (i, preset) in state.presets().iter().enumerate() {
            let y = presets_area.y + i as u16;
            if y >= presets_area.bottom() {
                break;
            }
            let style = if i == cursor { selected } else { normal };
            render_row(
                f,
                Rect::new(presets_area.x, y, presets_area.width, 1),
                &Row::Preset(preset),
                style,
            );
        }

        // Listed refs, scrolled to keep the cursor in view
        let height = list_area.height as usize;
        let cursor_row = cursor.checked_sub(state.preset_count());
        if let Some(row) = cursor_row.filter(|&row| row < state.match_count()) {
            if row < state.offset {
                state.offset = row;
            } else if height > 0 && row >= state.offset + height {
                state.offset = row + 1 - height;
            }
        }
        state.offset = state.offset.min(state.match_count().saturating_sub(height));
        let offset = state.offset;
        for (i, row) in state.match_rows(offset, height).enumerate() {
            let style = if cursor_row == Some(offset + i) {
                selected
            } else {
                normal
            };
            let y = list_area.y + i as u16;
            render_row(
                f,
                Rect::new(list_area.x, y, list_area.width, 1),
                &row,
                style,
            );
        }
        if state.match_count() == 0 && height > 0 {
            let empty = Paragraph::new("No matching refs")
                .style(Style::default().fg(theme.status_input_transient_fg));
            f.render_widget(empty, list_area);
        }

        // Footer: counts and the tags switch, then what Enter does
        let tags_key = self
            .ctx
            .keybind
            .keys_for_event(UserEvent::RefFilterTagsToggle)
            .into_iter()
            .next()
            .unwrap_or_default();
        let listed = if state.show_tags() {
            format!(
                "{} of {} branches and {} tags",
                state.match_count(),
                state.branch_count(),
                state.tag_count()
            )
        } else {
            format!(
                "{} of {} branches",
                state.match_count(),
                state.branch_count()
            )
        };
        let checked = match state.checked_count() {
            0 => String::new(),
            n => format!(", {n} checked"),
        };
        let tags = format!(
            "Tags {} ({tags_key})",
            if state.show_tags() { "shown" } else { "hidden" }
        );
        let info = Style::default().fg(theme.status_input_transient_fg);
        let status = Line::from(vec![
            Span::styled(format!("{listed}{checked}"), info),
            Span::raw("  "),
            Span::styled(tags, info),
        ]);
        let hint = Line::from(Span::styled(
            state.enter_hint(),
            Style::default()
                .fg(theme.status_info_fg)
                .add_modifier(Modifier::BOLD),
        ));
        f.render_widget(Paragraph::new(vec![status, hint]), footer_area);
    }

    pub fn update_layout(&mut self, area: Rect) {
        let state = self.as_mut_list_state();
        state.update_height(area.height as usize);
        state.update_list_width(area.width);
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

    pub fn refresh(&self) {
        let list_context = ListRefreshViewContext::from(self.as_list_state());
        self.tx
            .send(AppEvent::Refresh(RefreshViewContext::List { list_context }));
    }
}

fn render_row(f: &mut Frame, area: Rect, row: &Row, style: Style) {
    let text = match row {
        Row::Preset(preset) => preset.label.clone(),
        Row::Ref {
            name,
            is_tag,
            is_current,
            checked,
        } => format!(
            "{} {}{name}{}",
            if *checked { "[x]" } else { "[ ]" },
            if *is_current { "* " } else { "  " },
            if *is_tag { " (tag)" } else { "" },
        ),
    };
    let line = Line::from(text);
    f.render_widget(Paragraph::new(line).style(style), area);
}
