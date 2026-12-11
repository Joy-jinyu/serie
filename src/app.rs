use std::{
    cell::Cell,
    io::{self, Write},
    path::PathBuf,
    rc::Rc,
};

use ratatui::{
    backend::Backend,
    buffer::{Buffer, CellDiffOption},
    crossterm::{
        event::{DisableFocusChange, EnableFocusChange, KeyCode, KeyEvent},
        execute, SynchronizedUpdate,
    },
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Borders, Padding, Paragraph},
    DefaultTerminal, Frame, Terminal,
};

pub use crate::ref_filter::RefFilterChange;
use crate::{
    color::{ColorTheme, GraphColorSet},
    config::{CoreConfig, CursorType, UiConfig, UserCommand, UserCommandType},
    event::{AppEvent, EventController, UserEvent, UserEventWithCount},
    external::{
        copy_to_clipboard, exec_user_command, exec_user_command_suspend, ExternalCommandParameters,
    },
    git::{Commit, CommitHash, FileChange, Head, Ref, RefKind, Repository},
    graph::GraphImageManager,
    keybind::{KeyBind, KeyScope},
    protocol::ImageProtocol,
    ref_filter::{describe, SavedFilters},
    search::SearchOptions,
    view::{RefreshViewContext, View},
    widget::{
        commit_list::{CommitInfo, CommitListState, ListLayout, ListScroll},
        ref_filter_panel::{PanelSource, RefFilterPanelState},
    },
};

#[derive(Debug, Default)]
enum StatusLine {
    #[default]
    None,
    Input {
        message: String,
        cursor_byte_index: usize,
        metadata: String,
    },
    Transient(String),
    SearchResult {
        message: String,
        options: String,
        matched: bool,
    },
    NotificationInfo(String),
    NotificationSuccess(String),
    NotificationWarn(String),
    NotificationError(String),
}

#[derive(Clone, Copy)]
pub enum InitialSelection {
    Latest,
    Head,
}

pub enum Ret {
    Quit,
    Refresh(RefreshRequest),
}

pub struct RefreshRequest {
    pub context: RefreshViewContext,
    pub ref_filter: RefFilterChange,
}

#[derive(Debug)]
pub struct AppContext {
    pub repository_path: PathBuf,
    pub keybind: KeyBind,
    pub core_config: CoreConfig,
    pub ui_config: UiConfig,
    pub color_theme: ColorTheme,
    pub image_protocol: ImageProtocol,
    pub tmux_pane_origin: Cell<Option<(u16, u16)>>,
}

/// How long scrolling must stop before the pieced graph column is sent as one image.
const REGATHER_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Debug, Default, PartialEq, Eq)]
enum PendingClear {
    #[default]
    None,
    ViewImages,
    /// The area a closed panel covered. Only its rows are written again.
    Uncovered(Rect),
    Screen,
}

#[derive(Debug, Default)]
struct AppStatus {
    status_line: StatusLine,
    numeric_prefix: String,
    view_area: Rect,
    pending_clear: PendingClear,
}

#[derive(Debug)]
pub struct App<'a> {
    repository: &'a Repository,
    view: View<'a>,
    app_status: AppStatus,
    ctx: Rc<AppContext>,
    ec: &'a EventController,
    saved_filters: SavedFilters,
    /// An event taken from the queue that ended a batch; it is handled after the next frame.
    held_event: Option<AppEvent>,
    /// Scrolling the terminal moves the graph images along with the text.
    scroll_moves_images: bool,
    /// The last frame drawn, kept while `scroll_moves_images` to be scrolled with the terminal.
    last_frame: Option<Buffer>,
    /// The next frame sends the graph column as one image again, without scrolling.
    regather_graph: bool,
}

impl<'a> App<'a> {
    pub fn new(
        repository: &'a Repository,
        graph_image_manager: GraphImageManager<'a>,
        graph_color_set: &'a GraphColorSet,
        initial_selection: InitialSelection,
        saved_filters: SavedFilters,
        ctx: Rc<AppContext>,
        ec: &'a EventController,
    ) -> Self {
        let graph = graph_image_manager.graph();
        let commits = graph
            .commits
            .iter()
            .map(|commit| {
                let refs = repository.refs(&commit.commit_hash);
                let (pos_x, _) = graph.commit_pos_map[&commit.commit_hash];
                let graph_color = graph_color_set.get(pos_x).to_ratatui_color();
                CommitInfo::new(commit, refs, graph_color)
            })
            .collect();
        let head = repository.head();
        let mut commit_list_state = CommitListState::new(
            commits,
            graph_image_manager,
            ListLayout::from_config(&ctx.ui_config.list),
            head,
            SearchOptions {
                target: ctx.core_config.search.target,
                ignore_case: ctx.core_config.search.ignore_case,
                fuzzy: ctx.core_config.search.fuzzy,
            },
            ctx.ui_config.list.scrolloff as usize,
        );
        if let InitialSelection::Head = initial_selection {
            match repository.head() {
                Head::Branch { name } => commit_list_state.select_ref((RefKind::Branch, name)),
                Head::Detached { target } => commit_list_state.select_commit_hash(target),
                Head::None => {}
            }
        }
        let view = View::of_list(commit_list_state, ctx.clone(), ec.sender());

        let mut app = Self {
            repository,
            view,
            app_status: AppStatus::default(),
            ctx,
            ec,
            saved_filters,
            held_event: None,
            scroll_moves_images: false,
            last_frame: None,
            regather_graph: false,
        };

        if let Some(warning) = &graph.warning {
            app.warn_notification(warning.clone());
        }

        app
    }
}

impl App<'_> {
    pub fn run(
        &mut self,
        terminal: &mut DefaultTerminal,
        refresh_view_context: Option<RefreshViewContext>,
    ) -> Result<Ret, std::io::Error> {
        if let Some(context) = refresh_view_context {
            let [view_area, _] = split_app_areas(terminal.size()?.into());
            self.update_state(view_area);
            self.init_with_context(context);
        }

        self.update_pane_info();
        self.app_status.pending_clear = PendingClear::Screen;

        loop {
            self.prepare_render(terminal)?;
            // Keep image deletion, uploads, and text updates in the same frame.
            // Preparation and event handling stay outside the synchronized update.
            io::stdout().sync_update(|_| self.draw(terminal))??;
            if let Some(ret) = self.handle_pending_events()? {
                return Ok(ret);
            }
        }
    }

    /// Waits for an event and handles it. Keys already queued behind a key are handled too
    /// while the commit list is shown, so a held key is drawn once instead of frame by frame.
    /// Other views size and clamp their scrolling when drawn, and other events can change what
    /// the next key does, so they end the batch and the event that follows waits for a frame.
    fn handle_pending_events(&mut self) -> Result<Option<Ret>, std::io::Error> {
        let mut event = match self.held_event.take() {
            Some(event) => event,
            // Once scrolling stops, the column pieced together from scrolled-in rows is sent as
            // one image again. A single timeout, so an idle app still only waits.
            None if self.view.graph_pieced() => match self.ec.recv_timeout(REGATHER_DELAY) {
                Some(event) => event,
                None => {
                    self.regather_graph = true;
                    return Ok(None);
                }
            },
            None => self.ec.recv(),
        };
        loop {
            let is_key = matches!(event, AppEvent::Key(_));
            if let Some(ret) = self.handle_app_event(event)? {
                return Ok(Some(ret));
            }
            if !is_key || !matches!(self.view, View::List(_)) {
                return Ok(None);
            }
            match self.ec.try_recv() {
                Some(next @ AppEvent::Key(_)) => event = next,
                Some(next) => {
                    self.held_event = Some(next);
                    return Ok(None);
                }
                None => return Ok(None),
            }
        }
    }

    /// Handles one event. `Some` ends this app, to quit or to reload the repository.
    fn handle_app_event(&mut self, event: AppEvent) -> Result<Option<Ret>, std::io::Error> {
        match event {
            AppEvent::Key(key) => {
                match self.app_status.status_line {
                    StatusLine::None | StatusLine::Input { .. } => {
                        // do nothing
                    }
                    StatusLine::Transient(_)
                    | StatusLine::SearchResult { .. }
                    | StatusLine::NotificationInfo(_)
                    | StatusLine::NotificationSuccess(_)
                    | StatusLine::NotificationWarn(_) => {
                        // Clear message and pass key input as is
                        self.clear_status_line();
                    }
                    StatusLine::NotificationError(_) => {
                        // Clear message and cancel key input
                        self.clear_status_line();
                        return Ok(None);
                    }
                }

                let scope = match self.view {
                    View::RefFilter(_) => KeyScope::RefFilterPanel,
                    _ => KeyScope::Global,
                };
                let user_event = self.ctx.keybind.get(&key, scope);

                if let Some(UserEvent::Cancel) = user_event {
                    if !self.app_status.numeric_prefix.is_empty() {
                        // Clear numeric prefix and cancel the event
                        self.app_status.numeric_prefix.clear();
                        return Ok(None);
                    }
                }

                match user_event {
                    Some(UserEvent::ForceQuit) => {
                        self.ec.send(AppEvent::Quit);
                    }
                    Some(ue) => {
                        let event_with_count =
                            process_numeric_prefix(&self.app_status.numeric_prefix, *ue, key);
                        self.view.handle_event(event_with_count, key);
                        self.app_status.numeric_prefix.clear();
                    }
                    None => {
                        if let StatusLine::Input { .. } = self.app_status.status_line {
                            // In input mode, pass all key events to the view
                            // fixme: currently, the only thing that processes key_event is searching the list,
                            //        so this probably works, but it's not the right process...
                            self.app_status.numeric_prefix.clear();
                            self.view.handle_event(
                                UserEventWithCount::from_event(UserEvent::Unknown),
                                key,
                            );
                        } else if let KeyCode::Char(c) = key.code {
                            // Accumulate numeric prefix
                            if c.is_ascii_digit()
                                && (c != '0' || !self.app_status.numeric_prefix.is_empty())
                            {
                                self.app_status.numeric_prefix.push(c);
                            }
                        }
                    }
                }
            }
            AppEvent::Resize(w, h) => {
                let _ = (w, h);
                self.update_pane_info();
            }
            AppEvent::FocusGained => {
                if self.ctx.image_protocol.redraw_on_focus_gained() {
                    self.update_pane_info();
                    self.app_status.pending_clear = PendingClear::Screen;
                }
            }
            AppEvent::Quit => {
                self.cleanup_graph_images()?;
                return Ok(Some(Ret::Quit));
            }
            AppEvent::OpenDetail => {
                self.open_detail();
                self.app_status.pending_clear = PendingClear::ViewImages;
            }
            AppEvent::CloseDetail => {
                let covered = self.view.image_clear_area(self.app_status.view_area);
                self.close_detail();
                self.app_status.pending_clear =
                    covered.map_or(PendingClear::Screen, PendingClear::Uncovered);
            }
            AppEvent::OpenUserCommand(n) => {
                self.open_user_command(n);
            }
            AppEvent::CloseUserCommand => {
                self.close_user_command();
                self.app_status.pending_clear = PendingClear::Screen;
            }
            AppEvent::OpenRefs => {
                self.open_refs();
            }
            AppEvent::CloseRefs => {
                self.close_refs();
            }
            AppEvent::OpenRefFilter => {
                self.open_ref_filter();
                self.app_status.pending_clear = PendingClear::ViewImages;
            }
            AppEvent::CloseRefFilter => {
                let covered = self.view.image_clear_area(self.app_status.view_area);
                self.close_ref_filter();
                self.clear_status_line();
                self.app_status.pending_clear =
                    covered.map_or(PendingClear::Screen, PendingClear::Uncovered);
            }
            AppEvent::OpenHelp => {
                self.open_help();
                self.app_status.pending_clear = PendingClear::ViewImages;
            }
            AppEvent::CloseHelp => {
                self.close_help();
                self.app_status.pending_clear = PendingClear::Screen;
            }
            AppEvent::SelectOlderCommit => {
                self.select_older_commit();
            }
            AppEvent::SelectNewerCommit => {
                self.select_newer_commit();
            }
            AppEvent::SelectParentCommit => {
                self.select_parent_commit();
            }
            AppEvent::CopyToClipboard { name, value } => {
                self.copy_to_clipboard(name, value);
            }
            AppEvent::Refresh(context) => {
                self.cleanup_graph_images()?;
                let request = RefreshRequest {
                    context,
                    ref_filter: RefFilterChange::Keep,
                };
                return Ok(Some(Ret::Refresh(request)));
            }
            AppEvent::ChangeRefFilter { context, change } => {
                if change == RefFilterChange::Clear
                    && self.repository.filtered_ref_names().is_none()
                    && !self.saved_filters.unloaded
                {
                    if matches!(self.view, View::RefFilter(_)) {
                        self.handle_app_event(AppEvent::CloseRefFilter)?;
                    }
                    self.info_notification("No ref filter is applied".into());
                    return Ok(None);
                }
                self.cleanup_graph_images()?;
                let request = RefreshRequest {
                    context,
                    ref_filter: change,
                };
                return Ok(Some(Ret::Refresh(request)));
            }
            AppEvent::ClearStatusLine => {
                self.clear_status_line();
            }
            AppEvent::UpdateStatusInput {
                message,
                cursor_byte_index,
                metadata,
            } => {
                self.update_status_input(message, cursor_byte_index, metadata);
            }
            AppEvent::UpdateStatusTransient(msg) => {
                self.update_status_transient(msg);
            }
            AppEvent::UpdateSearchResult {
                message,
                options,
                matched,
            } => {
                self.update_search_result(message, options, matched);
            }
            AppEvent::NotifyInfo(msg) => {
                self.info_notification(msg);
            }
            AppEvent::NotifySuccess(msg) => {
                self.success_notification(msg);
            }
            AppEvent::NotifyWarn(msg) => {
                self.warn_notification(msg);
            }
            AppEvent::NotifyError(msg) => {
                self.error_notification(msg);
            }
        }
        Ok(None)
    }

    fn prepare_render<B: Backend<Error = io::Error>>(
        &mut self,
        terminal: &mut Terminal<B>,
    ) -> Result<(), std::io::Error> {
        let area: Rect = terminal.size()?.into();
        let [view_area, _] = split_app_areas(area);
        self.update_state(view_area);
        self.view.update_layout(view_area);
        if self.view.take_graph_width_changed() {
            self.app_status.pending_clear = PendingClear::Screen;
        }
        // The terminal still shows the last frame unless something clears it first.
        let regather = std::mem::take(&mut self.regather_graph);
        let scroll_width = (self.scroll_moves_images
            && !regather
            && self.last_frame.is_some()
            && self.app_status.pending_clear == PendingClear::None)
            .then_some(area.width);
        self.view.prepare_graph_uploads(scroll_width);
        Ok(())
    }

    fn draw<B: Backend<Error = io::Error> + Write>(
        &mut self,
        terminal: &mut Terminal<B>,
    ) -> Result<(), std::io::Error> {
        // A size change found while drawing clears the screen and drops the scrolled frame, so
        // look for it before scrolling, and then plan a frame that draws everything.
        terminal.autoresize()?;
        let area: Rect = terminal.size()?.into();
        if self
            .last_frame
            .as_ref()
            .is_some_and(|last| last.area != area)
        {
            self.last_frame = None;
            self.prepare_render(terminal)?;
        }
        match self.app_status.pending_clear {
            PendingClear::None => {}
            PendingClear::ViewImages => self.clear_view_image_area(terminal)?,
            PendingClear::Uncovered(area) => self.draw_with_blank_area(terminal, area)?,
            PendingClear::Screen => {
                self.ctx.image_protocol.clear();
                clear_fullscreen(terminal)?;
            }
        }
        self.app_status.pending_clear = PendingClear::None;
        if let Some(scroll) = self.view.take_list_scroll() {
            self.scroll_list(terminal, scroll)?;
        }
        self.flush_pending_graph_uploads()?;
        let frame = terminal.draw(|f| self.render(f))?;
        if frame.area != area {
            // It resized after all, clearing what this frame did not draw: draw it all next.
            self.app_status.pending_clear = PendingClear::Screen;
        }
        if self.scroll_moves_images {
            match &mut self.last_frame {
                Some(last) => last.clone_from(frame.buffer),
                None => self.last_frame = Some(frame.buffer.clone()),
            }
        }
        Ok(())
    }

    /// Scrolls the list rows on the terminal, and the last frame with them, so the next diff
    /// writes only what scrolled in and what changed.
    fn scroll_list<B: Backend<Error = io::Error> + Write>(
        &mut self,
        terminal: &mut Terminal<B>,
        scroll: ListScroll,
    ) -> Result<(), std::io::Error> {
        let Some(mut shifted) = self.last_frame.take() else {
            return Ok(());
        };
        let ListScroll { top, bottom, delta } = scroll;
        let command = if delta > 0 { 'S' } else { 'T' };
        // Resetting the region ends it: tmux holds lines scrolled up (`CSI S`) until something
        // flushes them, while the images it passes through are written at once.
        write!(
            terminal.backend_mut(),
            "\x1b[{};{}r\x1b[{}{command}\x1b[r",
            top + 1,
            bottom,
            delta.unsigned_abs()
        )?;
        scroll_rows(&mut shifted, top, bottom, delta);
        // The diff compares with the previous buffer, which only a swap can replace.
        terminal.swap_buffers();
        *terminal.current_buffer_mut() = shifted;
        terminal.swap_buffers();
        Ok(())
    }

    fn flush_pending_graph_uploads(&mut self) -> Result<(), std::io::Error> {
        let uploads = self.view.drain_pending_graph_uploads();
        if uploads.is_empty() {
            return Ok(());
        }

        let mut stdout = io::stdout().lock();
        for upload in uploads {
            stdout.write_all(upload.as_bytes())?;
        }
        stdout.flush()
    }

    fn cleanup_graph_images(&self) -> Result<(), std::io::Error> {
        let image_ids = self.view.graph_image_ids_sorted();
        self.ctx.image_protocol.delete_images(&image_ids)
    }

    fn render(&mut self, f: &mut Frame) {
        let base = Block::default()
            .fg(self.ctx.color_theme.fg)
            .bg(self.ctx.color_theme.bg);
        f.render_widget(base, f.area());

        let [view_area, status_line_area] = split_app_areas(f.area());

        self.update_state(view_area);

        self.view.render(f, view_area);
        self.render_status_line(f, status_line_area);
    }
}

impl App<'_> {
    fn render_status_line(&self, f: &mut Frame, area: Rect) {
        // Room in the content width after the numeric prefix and the gap before the status.
        let room = (area.width as usize)
            .saturating_sub(2 + Span::raw(self.app_status.numeric_prefix.as_str()).width() + 2);
        let ref_filter_status = ref_filter_status(self.repository, room);
        let text: Line = match &self.app_status.status_line {
            StatusLine::None => {
                let line = if self.app_status.numeric_prefix.is_empty() {
                    Line::raw("")
                } else {
                    Line::raw(self.app_status.numeric_prefix.as_str())
                        .fg(self.ctx.color_theme.status_input_transient_fg)
                };
                match &ref_filter_status {
                    Some(status) => status_line_with_metadata(
                        line,
                        status,
                        Style::default().fg(self.ctx.color_theme.status_info_fg),
                        area.width,
                    ),
                    None => line,
                }
            }
            StatusLine::Input {
                message,
                cursor_byte_index,
                metadata,
            } => status_line_with_metadata(
                status_input_line(
                    message,
                    *cursor_byte_index,
                    &self.ctx.ui_config.common.cursor_type,
                    Style::default().fg(self.ctx.color_theme.status_input_fg),
                    Style::default().fg(self.ctx.color_theme.virtual_cursor_fg),
                ),
                metadata,
                Style::default().fg(self.ctx.color_theme.status_input_transient_fg),
                area.width,
            ),
            StatusLine::Transient(msg) => {
                let msg_w = console::measure_text_width(msg.as_str());
                let pad_w = (area.width as usize).saturating_sub(msg_w + 2 /* pad */);
                Line::from(vec![
                    " ".repeat(pad_w).into(),
                    msg.as_str()
                        .fg(self.ctx.color_theme.status_input_transient_fg),
                ])
            }
            StatusLine::SearchResult {
                message,
                options,
                matched,
            } => {
                let message_style = if *matched {
                    Style::default().fg(self.ctx.color_theme.status_info_fg)
                } else {
                    Style::default()
                        .fg(self.ctx.color_theme.status_warn_fg)
                        .add_modifier(Modifier::BOLD)
                };
                status_line_with_metadata(
                    Line::from(Span::styled(message.as_str(), message_style)),
                    options,
                    Style::default().fg(self.ctx.color_theme.status_input_transient_fg),
                    area.width,
                )
            }
            StatusLine::NotificationInfo(msg) => {
                Line::raw(msg).fg(self.ctx.color_theme.status_info_fg)
            }
            StatusLine::NotificationSuccess(msg) => Line::raw(msg)
                .add_modifier(Modifier::BOLD)
                .fg(self.ctx.color_theme.status_success_fg),
            StatusLine::NotificationWarn(msg) => Line::raw(msg)
                .add_modifier(Modifier::BOLD)
                .fg(self.ctx.color_theme.status_warn_fg),
            StatusLine::NotificationError(msg) => Line::raw(format!("ERROR: {msg}"))
                .add_modifier(Modifier::BOLD)
                .fg(self.ctx.color_theme.status_error_fg),
        };
        let paragraph = Paragraph::new(text).block(
            Block::default()
                .borders(Borders::TOP)
                .style(Style::default().fg(self.ctx.color_theme.divider_fg))
                .padding(Padding::horizontal(1)),
        );
        f.render_widget(paragraph, area);

        if let (
            StatusLine::Input {
                message,
                cursor_byte_index,
                ..
            },
            CursorType::Native,
        ) = (
            &self.app_status.status_line,
            &self.ctx.ui_config.common.cursor_type,
        ) {
            let cursor_position = Line::raw(&message[..*cursor_byte_index]).width() as u16;
            let (x, y) = (area.x + cursor_position + 1, area.y + 1);
            f.set_cursor_position((x, y));
        }
    }
}

/// `filter: <description> (<count> branches)` while a ref filter is applied, with the description
/// shortened to fit in `width` columns.
fn ref_filter_status(repository: &Repository, width: usize) -> Option<String> {
    let selection = repository.ref_selection()?;
    let names = repository.filtered_ref_names()?;
    let count = names.len();
    let unit = match (
        names.iter().any(|name| name.starts_with("refs/tags/")),
        count,
    ) {
        (true, 1) => "ref",
        (true, _) => "refs",
        (false, 1) => "branch",
        (false, _) => "branches",
    };
    let count = if count == 0 {
        // The current branch on a detached HEAD
        "HEAD commit".to_string()
    } else {
        format!("{count} {unit}")
    };
    let description = describe(selection);
    let fixed = Span::raw(format!("filter:  ({count})")).width();
    Some(format!(
        "filter: {} ({count})",
        shorten(&description, width.saturating_sub(fixed))
    ))
}

/// `text` cut to `width` columns, ending with `…` when cut.
fn shorten(text: &str, width: usize) -> String {
    if Span::raw(text).width() <= width {
        return text.to_string();
    }
    let mut shortened = String::new();
    for c in text.chars() {
        if Span::raw(format!("{shortened}{c}…")).width() > width {
            break;
        }
        shortened.push(c);
    }
    shortened.push('…');
    shortened
}

fn split_app_areas(area: Rect) -> [Rect; 2] {
    Layout::vertical([Constraint::Min(0), Constraint::Length(2)]).areas(area)
}

/// Enables focus reporting when the image protocol needs it, and disables it again on panic.
pub fn init_focus_reporting(image_protocol: ImageProtocol) {
    if !image_protocol.redraw_on_focus_gained() {
        return;
    }
    set_focus_reporting(&image_protocol, true);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        set_focus_reporting(&image_protocol, false);
        hook(info);
    }));
}

/// Focus reporting is only enabled when the image protocol needs a redraw on focus gained.
pub fn set_focus_reporting(image_protocol: &ImageProtocol, enabled: bool) {
    if !image_protocol.redraw_on_focus_gained() {
        return;
    }
    let mut stdout = io::stdout();
    let _ = if enabled {
        execute!(stdout, EnableFocusChange)
    } else {
        execute!(stdout, DisableFocusChange)
    };
}

/// Moves rows `top..bottom` of `buf` up by `delta` (down when negative), like a terminal scrolling
/// that region: rows moved in are blank.
fn scroll_rows(buf: &mut Buffer, top: u16, bottom: u16, delta: isize) {
    let width = buf.area.width as usize;
    let rows = &mut buf.content[top as usize * width..bottom as usize * width];
    let moved = (delta.unsigned_abs() * width).min(rows.len());
    if delta > 0 {
        rows.rotate_left(moved);
        let len = rows.len();
        rows[len - moved..].iter_mut().for_each(|cell| {
            cell.reset();
        });
    } else {
        rows.rotate_right(moved);
        rows[..moved].iter_mut().for_each(|cell| {
            cell.reset();
        });
    }
}

fn clear_fullscreen<B: Backend>(terminal: &mut Terminal<B>) -> Result<(), B::Error> {
    // Terminal::clear queries the cursor position, competing with our input thread.
    // A fullscreen redraw positions the cursor itself, so only clear the screen and
    // reset both diff buffers. Swapping twice preserves the current buffer index.
    terminal.backend_mut().clear()?;
    terminal.swap_buffers();
    terminal.swap_buffers();
    Ok(())
}

impl App<'_> {
    fn update_state(&mut self, view_area: Rect) {
        self.app_status.view_area = view_area;
    }

    fn update_pane_info(&mut self) {
        let info = self.ctx.image_protocol.pane_info();
        self.ctx.tmux_pane_origin.set(info.tmux_pane_origin);
        self.scroll_moves_images = info.scroll_moves_images;
        if !info.scroll_moves_images {
            self.last_frame = None;
        }
    }

    fn clear_view_image_area<B: Backend<Error = io::Error>>(
        &self,
        terminal: &mut Terminal<B>,
    ) -> Result<(), std::io::Error> {
        if let Some(area) = self.view.image_clear_area(self.app_status.view_area) {
            let area = area.intersection(terminal.size()?.into());
            for y in area.top()..area.bottom() {
                self.ctx.image_protocol.clear_line(y);
            }
        }
        Ok(())
    }

    /// Draws this frame with `area` left blank, so the next draw writes every cell of `area`.
    /// Image cells skip the cells they cover, so text left there would show through the images.
    fn draw_with_blank_area<B: Backend<Error = io::Error>>(
        &mut self,
        terminal: &mut Terminal<B>,
        area: Rect,
    ) -> Result<(), std::io::Error> {
        // This frame already places the images outside `area`.
        self.flush_pending_graph_uploads()?;
        terminal.draw(|f| {
            self.render(f);
            let area = area.intersection(f.area());
            let buf = f.buffer_mut();
            // An image starting above `area` and reaching into it would be sent before the blanks
            // and lose its part in `area`. Blank its first cell too, so the next draw sends it.
            let skipped = |cell: &ratatui::buffer::Cell| cell.diff_option == CellDiffOption::Skip;
            for x in area.left()..area.right() {
                if area.is_empty() || !skipped(&buf[(x, area.top())]) {
                    continue;
                }
                let start = (0..area.top()).rev().find(|&y| !skipped(&buf[(x, y)]));
                if let Some(y) = start.filter(|&y| buf[(x, y)].symbol().starts_with('\x1b')) {
                    buf[(x, y)].reset();
                }
            }
            for position in area.positions() {
                buf[position].reset();
            }
        })?;
        Ok(())
    }

    fn open_detail(&mut self) {
        let commit_list_state = match self.view {
            View::List(ref mut view) => view.take_list_state(),
            View::UserCommand(ref mut view) => view.take_list_state(),
            _ => return,
        };
        let (commit, changes, refs) = selected_commit_details(self.repository, &commit_list_state);
        self.view = View::of_detail(
            commit_list_state,
            commit,
            changes,
            refs,
            self.ctx.clone(),
            self.ec.sender(),
        );
    }

    fn close_detail(&mut self) {
        if let View::Detail(ref mut view) = self.view {
            let commit_list_state = view.take_list_state();
            self.view = View::of_list(commit_list_state, self.ctx.clone(), self.ec.sender());
        }
    }

    fn open_user_command(&mut self, user_command_number: usize) {
        match extract_user_command_by_number(user_command_number, &self.ctx).map(|c| &c.r#type) {
            Ok(UserCommandType::Inline) => {
                self.open_user_command_inline(user_command_number);
                self.app_status.pending_clear = PendingClear::ViewImages;
            }
            Ok(UserCommandType::Silent) => {
                self.open_user_command_silent(user_command_number);
                self.app_status.pending_clear = PendingClear::Screen;
            }
            Ok(UserCommandType::Suspend) => {
                self.open_user_command_suspend(user_command_number);
                self.app_status.pending_clear = PendingClear::Screen;
            }
            Err(err) => {
                self.ec.send(AppEvent::NotifyError(err));
            }
        };
    }

    fn open_user_command_inline(&mut self, user_command_number: usize) {
        let commit_list_state = match self.view {
            View::List(ref mut view) => view.as_list_state(),
            View::Detail(ref mut view) => view.as_list_state(),
            View::UserCommand(ref mut view) => view.as_list_state(),
            _ => return,
        };
        let (commit, _, refs) = selected_commit_details(self.repository, commit_list_state);
        let result = build_external_command_parameters_and_exec_command(
            &commit,
            &refs,
            commit_list_state.marked_commit_hash(),
            user_command_number,
            self.app_status.view_area,
            &self.ctx,
        );
        match result {
            Ok(output) => {
                // take list state only when the command execution is successful, to avoid losing the state when the command fails
                let commit_list_state = match self.view {
                    View::List(ref mut view) => view.take_list_state(),
                    View::Detail(ref mut view) => view.take_list_state(),
                    View::UserCommand(ref mut view) => view.take_list_state(),
                    _ => return,
                };
                self.view = View::of_user_command(
                    commit_list_state,
                    output,
                    user_command_number,
                    self.ctx.clone(),
                    self.ec.sender(),
                );
            }
            Err(err) => {
                self.ec.send(AppEvent::NotifyError(err));
            }
        };
    }

    fn open_user_command_silent(&mut self, user_command_number: usize) {
        let commit_list_state = match self.view {
            View::List(ref mut view) => view.as_list_state(),
            View::Detail(ref mut view) => view.as_list_state(),
            View::UserCommand(ref mut view) => view.as_list_state(),
            _ => return,
        };
        let (commit, _, refs) = selected_commit_details(self.repository, commit_list_state);
        let result = build_external_command_parameters_and_exec_command(
            &commit,
            &refs,
            commit_list_state.marked_commit_hash(),
            user_command_number,
            self.app_status.view_area,
            &self.ctx,
        );
        match result {
            Ok(_) => {
                if extract_user_command_refresh_by_number(user_command_number, &self.ctx) {
                    self.view.refresh();
                }
            }
            Err(err) => {
                self.ec.send(AppEvent::NotifyError(err));
            }
        }
    }

    fn open_user_command_suspend(&mut self, user_command_number: usize) {
        let commit_list_state = match self.view {
            View::List(ref mut view) => view.as_list_state(),
            View::Detail(ref mut view) => view.as_list_state(),
            View::UserCommand(ref mut view) => view.as_list_state(),
            _ => return,
        };
        let (commit, _, refs) = selected_commit_details(self.repository, commit_list_state);
        match build_external_command_parameters(
            &commit,
            &refs,
            commit_list_state.marked_commit_hash(),
            user_command_number,
            self.app_status.view_area,
            &self.ctx,
        ) {
            Ok(params) => {
                set_focus_reporting(&self.ctx.image_protocol, false);
                self.ec.suspend();
                let exec_result = exec_user_command_suspend(params);
                self.ec.resume();
                set_focus_reporting(&self.ctx.image_protocol, true);

                if extract_user_command_refresh_by_number(user_command_number, &self.ctx) {
                    self.view.refresh();
                }

                // notify after resuming and refreshing
                if let Err(err) = exec_result {
                    self.ec.send(AppEvent::NotifyError(err));
                }
            }
            Err(err) => {
                self.ec.send(AppEvent::NotifyError(err));
            }
        }
    }

    fn close_user_command(&mut self) {
        if let View::UserCommand(ref mut view) = self.view {
            let commit_list_state = view.take_list_state();
            self.view = View::of_list(commit_list_state, self.ctx.clone(), self.ec.sender());
        }
    }

    fn open_refs(&mut self) {
        if let View::List(ref mut view) = self.view {
            let commit_list_state = view.take_list_state();
            let refs = self.repository.all_refs();
            self.view = View::of_refs(commit_list_state, &refs, self.ctx.clone(), self.ec.sender());
        }
    }

    fn close_refs(&mut self) {
        if let View::Refs(ref mut view) = self.view {
            let commit_list_state = view.take_list_state();
            self.view = View::of_list(commit_list_state, self.ctx.clone(), self.ec.sender());
        }
    }

    fn open_ref_filter(&mut self) {
        if let View::List(ref mut view) = self.view {
            let commit_list_state = view.take_list_state();
            let refs = self.repository.all_refs();
            let applied = self.repository.ref_selection().map(|selection| {
                let names = self
                    .repository
                    .filtered_ref_names()
                    .map(|names| names.iter().cloned().collect())
                    .unwrap_or_default();
                (selection, names)
            });
            let panel_state = RefFilterPanelState::new(PanelSource {
                refs: &refs,
                head: self.repository.head(),
                main_branch: self.repository.main_branch(),
                applied,
                recent: &self.saved_filters.recent,
            });
            self.view = View::of_ref_filter(
                commit_list_state,
                panel_state,
                self.ctx.clone(),
                self.ec.sender(),
            );
        }
    }

    fn close_ref_filter(&mut self) {
        if let View::RefFilter(ref mut view) = self.view {
            let commit_list_state = view.take_list_state();
            self.view = View::of_list(commit_list_state, self.ctx.clone(), self.ec.sender());
        }
    }

    fn open_help(&mut self) {
        let before_view = std::mem::take(&mut self.view);
        self.view = View::of_help(before_view, self.ctx.clone(), self.ec.sender());
    }

    fn close_help(&mut self) {
        if let View::Help(ref mut view) = self.view {
            self.view = view.take_before_view();
        }
    }

    fn select_older_commit(&mut self) {
        if let View::Detail(ref mut view) = self.view {
            view.select_older_commit(self.repository);
        } else if let View::UserCommand(ref mut view) = self.view {
            view.select_older_commit(
                self.repository,
                self.app_status.view_area,
                build_external_command_parameters_and_exec_command,
            );
        }
    }

    fn select_newer_commit(&mut self) {
        if let View::Detail(ref mut view) = self.view {
            view.select_newer_commit(self.repository);
        } else if let View::UserCommand(ref mut view) = self.view {
            view.select_newer_commit(
                self.repository,
                self.app_status.view_area,
                build_external_command_parameters_and_exec_command,
            );
        }
    }

    fn select_parent_commit(&mut self) {
        if let View::Detail(ref mut view) = self.view {
            view.select_parent_commit(self.repository);
        } else if let View::UserCommand(ref mut view) = self.view {
            view.select_parent_commit(
                self.repository,
                self.app_status.view_area,
                build_external_command_parameters_and_exec_command,
            );
        }
    }

    fn init_with_context(&mut self, context: RefreshViewContext) {
        if let View::List(ref mut view) = self.view {
            view.reset_commit_list_with(context.list_context());
        }
        match context {
            RefreshViewContext::List { .. } => {}
            RefreshViewContext::Detail { .. } => {
                self.open_detail();
            }
            RefreshViewContext::UserCommand {
                user_command_context,
                ..
            } => {
                self.open_user_command(user_command_context.n);
            }
            RefreshViewContext::Refs { refs_context, .. } => {
                self.open_refs();
                if let View::Refs(ref mut view) = self.view {
                    view.reset_refs_with(refs_context);
                }
            }
        }
    }

    fn clear_status_line(&mut self) {
        self.app_status.status_line = StatusLine::None;
    }

    fn update_status_input(&mut self, message: String, cursor_byte_index: usize, metadata: String) {
        self.app_status.status_line = StatusLine::Input {
            message,
            cursor_byte_index,
            metadata,
        };
    }

    fn update_status_transient(&mut self, msg: String) {
        self.app_status.status_line = StatusLine::Transient(msg);
    }

    fn update_search_result(&mut self, message: String, options: String, matched: bool) {
        self.app_status.status_line = StatusLine::SearchResult {
            message,
            options,
            matched,
        };
    }

    fn info_notification(&mut self, msg: String) {
        self.app_status.status_line = StatusLine::NotificationInfo(msg);
    }

    fn success_notification(&mut self, msg: String) {
        self.app_status.status_line = StatusLine::NotificationSuccess(msg);
    }

    fn warn_notification(&mut self, msg: String) {
        self.app_status.status_line = StatusLine::NotificationWarn(msg);
    }

    fn error_notification(&mut self, msg: String) {
        self.app_status.status_line = StatusLine::NotificationError(msg);
    }

    fn copy_to_clipboard(&self, name: String, value: String) {
        match copy_to_clipboard(value, &self.ctx.core_config.external.clipboard) {
            Ok(_) => {
                let msg = format!("Copied {name} to clipboard successfully");
                self.ec.send(AppEvent::NotifySuccess(msg));
            }
            Err(msg) => {
                self.ec.send(AppEvent::NotifyError(msg));
            }
        }
    }
}

/// Byte index in `input`'s text of its cursor, which `tui_input` counts in characters.
pub(crate) fn input_cursor_byte_index(input: &tui_input::Input) -> usize {
    let value = input.value();
    value
        .char_indices()
        .nth(input.cursor())
        .map_or(value.len(), |(index, _)| index)
}

pub(crate) fn status_input_line<'a>(
    message: &'a str,
    cursor_byte_index: usize,
    cursor_type: &'a CursorType,
    input_style: Style,
    cursor_style: Style,
) -> Line<'a> {
    match cursor_type {
        CursorType::Native => Line::from(Span::styled(message, input_style)),
        CursorType::Virtual(cursor) => {
            let (before, after) = message.split_at(cursor_byte_index);
            Line::from(vec![
                Span::styled(before, input_style),
                Span::styled(cursor.as_str(), cursor_style),
                Span::styled(after, input_style),
            ])
        }
    }
}

fn status_line_with_metadata<'a>(
    mut message: Line<'a>,
    metadata: &'a str,
    metadata_style: Style,
    area_width: u16,
) -> Line<'a> {
    let content_width = area_width.saturating_sub(2) as usize;
    let message_width = message.width();
    let metadata_width = Span::raw(metadata).width();
    let min_gap_width = 2;

    if message_width + min_gap_width + metadata_width > content_width {
        return message;
    }

    let pad_width = content_width - message_width - metadata_width;
    message.spans.extend([
        Span::raw(" ".repeat(pad_width)),
        Span::styled(metadata, metadata_style),
    ]);
    message
}

fn selected_commit_details(
    repository: &Repository,
    commit_list_state: &CommitListState,
) -> (Commit, Vec<FileChange>, Vec<Ref>) {
    let selected = commit_list_state.selected_commit_hash().clone();
    let (commit, changes) = repository.commit_detail(&selected);
    let refs: Vec<Ref> = repository.refs(&selected).into_iter().cloned().collect();
    (commit, changes, refs)
}

fn process_numeric_prefix(
    numeric_prefix: &str,
    user_event: UserEvent,
    _key_event: KeyEvent,
) -> UserEventWithCount {
    if user_event.is_countable() {
        let count = if numeric_prefix.is_empty() {
            1
        } else {
            numeric_prefix.parse::<usize>().unwrap_or(1)
        };
        UserEventWithCount::new(user_event, count)
    } else {
        UserEventWithCount::from_event(user_event)
    }
}

fn extract_user_command_by_number(
    user_command_number: usize,
    ctx: &AppContext,
) -> Result<&UserCommand, String> {
    ctx.core_config
        .user_command
        .commands
        .get(&user_command_number.to_string())
        .ok_or_else(|| format!("No user command configured for number {user_command_number}",))
}

fn extract_user_command_refresh_by_number(user_command_number: usize, ctx: &AppContext) -> bool {
    extract_user_command_by_number(user_command_number, ctx)
        .map(|c| c.refresh)
        .unwrap_or_default()
}

fn build_external_command_parameters_and_exec_command(
    commit: &Commit,
    refs: &[Ref],
    marked_commit_hash: Option<&CommitHash>,
    user_command_number: usize,
    view_area: Rect,
    ctx: &AppContext,
) -> Result<String, String> {
    build_external_command_parameters(
        commit,
        refs,
        marked_commit_hash,
        user_command_number,
        view_area,
        ctx,
    )
    .and_then(exec_user_command)
}

fn build_external_command_parameters<'a>(
    commit: &'a Commit,
    refs: &'a [Ref],
    marked_commit_hash: Option<&'a CommitHash>,
    user_command_number: usize,
    view_area: Rect,
    ctx: &'a AppContext,
) -> Result<ExternalCommandParameters<'a>, String> {
    let command = &extract_user_command_by_number(user_command_number, ctx)?.commands;
    let target_hash = commit.commit_hash.as_str();
    let parent_hashes = commit
        .parent_commit_hashes
        .iter()
        .map(|c| c.as_str())
        .collect();

    let mut all_refs = vec![];
    let mut branches = vec![];
    let mut remote_branches = vec![];
    let mut tags = vec![];
    let mut stash = None;
    for r in refs {
        match r {
            Ref::Tag { .. } => tags.push(r.name()),
            Ref::Branch { .. } => branches.push(r.name()),
            Ref::RemoteBranch { .. } => remote_branches.push(r.name()),
            Ref::Stash { .. } => {
                stash = Some(r.name());
                continue; // skip stashes from {{refs}}
            }
        }
        all_refs.push(r.name());
    }

    let area_width = view_area.width.saturating_sub(4); // minus the left and right padding
    let area_height = (view_area.height.saturating_sub(1))
        .min(ctx.ui_config.user_command.height)
        .saturating_sub(1); // minus the top border
    Ok(ExternalCommandParameters {
        command,
        working_dir: &ctx.repository_path,
        target_hash,
        marked_hash: marked_commit_hash.map(CommitHash::as_str),
        parent_hashes,
        all_refs,
        branches,
        remote_branches,
        tags,
        stash,
        area_width,
        area_height,
    })
}

#[cfg(test)]
#[path = "tests/app_refs_list.rs"]
mod refs_list_tests;

#[cfg(test)]
#[path = "tests/app_ref_filter.rs"]
mod ref_filter_panel_tests;

#[cfg(test)]
#[path = "tests/app_ref_filter_memory.rs"]
mod ref_filter_memory_tests;

#[cfg(test)]
#[path = "tests/app_events.rs"]
mod events_tests;

#[cfg(test)]
#[path = "tests/app_detail_redraw.rs"]
mod detail_redraw_tests;

#[cfg(test)]
#[path = "tests/app_scroll_region.rs"]
mod scroll_region_tests;

#[cfg(test)]
mod tests {
    use ratatui::{backend::TestBackend, buffer::Buffer, style::Color};
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case(1)]
    #[case(2)]
    fn test_fullscreen_clear_redraws_unchanged_content(#[case] frames_before_clear: usize) {
        let mut terminal = Terminal::new(TestBackend::new(5, 1)).unwrap();
        let draw = |terminal: &mut Terminal<TestBackend>| {
            terminal
                .draw(|frame| frame.render_widget(Paragraph::new("hello"), frame.area()))
                .unwrap();
        };
        for _ in 0..frames_before_clear {
            draw(&mut terminal);
        }

        clear_fullscreen(&mut terminal).unwrap();
        assert_eq!(terminal.backend().buffer(), &Buffer::with_lines(["     "]));
        for _ in 0..2 {
            draw(&mut terminal);
            assert_eq!(terminal.backend().buffer(), &Buffer::with_lines(["hello"]));
        }
    }

    #[rustfmt::skip]
    #[rstest]
    #[case("",    UserEvent::NavigateDown, UserEventWithCount::new(UserEvent::NavigateDown, 1))] // no prefix
    #[case("5",   UserEvent::NavigateUp,   UserEventWithCount::new(UserEvent::NavigateUp, 5))] // with prefix
    #[case("0",   UserEvent::PageDown,     UserEventWithCount::new(UserEvent::PageDown, 1))] // zero should be converted to 1
    #[case("42",  UserEvent::ScrollDown,   UserEventWithCount::new(UserEvent::ScrollDown, 42))] // multi-digit number
    #[case("999", UserEvent::PageDown,     UserEventWithCount::new(UserEvent::PageDown, 999))] // large number
    #[case("abc", UserEvent::ScrollUp,     UserEventWithCount::new(UserEvent::ScrollUp, 1))] // should fallback to 1
    #[case("5",   UserEvent::Quit,         UserEventWithCount::new(UserEvent::Quit, 1))] // non-countable event with prefix
    #[case("",    UserEvent::Confirm,      UserEventWithCount::new(UserEvent::Confirm, 1))] // non-countable event without prefix
    fn test_process_numeric_prefix(
        #[case] numeric_prefix: &str,
        #[case] user_event: UserEvent,
        #[case] expected: UserEventWithCount,
    ) {
        let dummy_key_event = KeyEvent::from(KeyCode::Enter); // KeyEvent is not used in the logic
        let actual = process_numeric_prefix(numeric_prefix, user_event, dummy_key_event);
        assert_eq!(actual, expected);
    }

    #[rstest]
    #[case("/", 1, "|", "/|")]
    #[case("/abc", 1, "|", "/|abc")]
    #[case("/abc", 2, "|", "/a|bc")]
    #[case("/abc", 4, "|", "/abc|")]
    #[case("/a界b", 2, "|", "/a|界b")]
    #[case("/a界b", 5, "|", "/a界|b")]
    #[case("/ae\u{301}b", 5, "|", "/ae\u{301}|b")]
    #[case("/a👩‍💻b", 13, "|", "/a👩‍💻|b")]
    #[case("/abc", 2, "||", "/a||bc")]
    #[case("/abc", 2, "界", "/a界bc")]
    #[case("/abc", 2, "", "/abc")]
    fn test_status_input_line_inserts_virtual_cursor_without_hiding_text(
        #[case] message: &str,
        #[case] cursor_byte_index: usize,
        #[case] cursor: &str,
        #[case] expected: &str,
    ) {
        let cursor_type = CursorType::Virtual(cursor.into());
        let mut terminal = Terminal::new(TestBackend::new(20, 1)).unwrap();
        terminal
            .draw(|frame| {
                let line = status_input_line(
                    message,
                    cursor_byte_index,
                    &cursor_type,
                    Style::default(),
                    Style::default(),
                );
                frame.render_widget(Paragraph::new(line), frame.area());
            })
            .unwrap();

        let mut expected_buffer = Buffer::with_lines([expected]);
        expected_buffer.resize(Rect::new(0, 0, 20, 1));
        assert_eq!(terminal.backend().buffer(), &expected_buffer);
    }

    #[rstest]
    #[case(16, "/a||bc  [meta]")]
    #[case(15, "/a||bc")]
    #[case(5, "/a||bc")]
    fn test_status_input_metadata_uses_cursor_width_and_preserves_styles(
        #[case] width: u16,
        #[case] expected: &str,
    ) {
        let cursor_type = CursorType::Virtual("||".into());
        let line = status_input_line(
            "/abc",
            2,
            &cursor_type,
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            Style::default().fg(Color::Red),
        );
        let line =
            status_line_with_metadata(line, "[meta]", Style::default().fg(Color::Blue), width);
        assert_eq!(line.to_string(), expected);

        let mut terminal = Terminal::new(TestBackend::new(width, 2)).unwrap();
        terminal
            .draw(|frame| {
                frame.render_widget(
                    Paragraph::new(line).block(
                        Block::default()
                            .borders(Borders::TOP)
                            .padding(Padding::horizontal(1)),
                    ),
                    frame.area(),
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(1, 1)].fg, Color::Green);
        assert!(buffer[(1, 1)].modifier.contains(Modifier::BOLD));
        assert_eq!(buffer[(3, 1)].fg, Color::Red);
        assert!(!buffer[(3, 1)].modifier.contains(Modifier::BOLD));
        assert_eq!(buffer[(width - 1, 1)].symbol(), " ");
        if width == 16 {
            assert_eq!(buffer[(5, 1)].fg, Color::Green);
            assert_eq!(buffer[(9, 1)].symbol(), "[");
            assert_eq!(buffer[(9, 1)].fg, Color::Blue);
            assert!(!buffer[(9, 1)].modifier.contains(Modifier::BOLD));
        }
    }

    #[test]
    fn test_status_line_with_metadata_right_aligns_metadata() {
        let line = status_line_with_metadata(Line::raw("left"), "[meta]", Style::default(), 14);

        assert_eq!(line.spans.len(), 3);
        assert_eq!(line.spans[0].content.as_ref(), "left");
        assert_eq!(line.spans[1].content.as_ref(), "  ");
        assert_eq!(line.spans[2].content.as_ref(), "[meta]");
    }

    #[test]
    fn test_status_line_with_metadata_hides_metadata_when_area_is_too_narrow() {
        let line = status_line_with_metadata(Line::raw("left"), "[meta]", Style::default(), 13);

        assert_eq!(line.spans.len(), 1);
        assert_eq!(line.spans[0].content.as_ref(), "left");
    }
}
