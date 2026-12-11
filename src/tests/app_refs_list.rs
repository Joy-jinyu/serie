//! Refs list behavior driven through `App`: key routing, closing and reopening, and refreshing.

use std::{cell::Cell, rc::Rc};

use ratatui::{
    backend::TestBackend,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    Terminal,
};

use super::{App, AppContext, InitialSelection, RefreshRequest, Ret};
use crate::{
    color::{ColorTheme, GraphColorSet},
    config::{CoreConfig, GraphColorConfig, UiConfig},
    event::{AppEvent, EventController},
    git::Repository,
    graph::{calc_graph, CellWidthType, GraphImageManager, GraphImageWidthMode, GraphStyle},
    keybind::KeyBind,
    protocol::ImageProtocol,
    ref_filter::SavedFilters,
    ref_filter_tests::{buffer_lines, build_fixture, load},
};

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

const NONE: KeyModifiers = KeyModifiers::NONE;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;

/// One run of the app over a freshly loaded repository, like one turn of the loop in `main`.
pub(super) fn with_app<R>(
    repository: &Repository,
    request: Option<RefreshRequest>,
    f: impl FnOnce(&mut Session) -> R,
) -> R {
    with_app_using(
        repository,
        request,
        ImageProtocol::Iterm2 { tmux: false },
        f,
    )
}

/// `with_app` with the given image protocol.
pub(super) fn with_app_using<R>(
    repository: &Repository,
    request: Option<RefreshRequest>,
    image_protocol: ImageProtocol,
    f: impl FnOnce(&mut Session) -> R,
) -> R {
    with_app_configured(repository, request, image_protocol, UiConfig::default(), f)
}

/// `with_app_using` with the given UI config.
pub(super) fn with_app_configured<R>(
    repository: &Repository,
    request: Option<RefreshRequest>,
    image_protocol: ImageProtocol,
    ui_config: UiConfig,
    f: impl FnOnce(&mut Session) -> R,
) -> R {
    let setup = AppSetup {
        image_protocol,
        ui_config,
        ..AppSetup::default()
    };
    with_app_setup(repository, request, setup, f)
}

/// What a test app is set up with besides the repository.
pub(super) struct AppSetup {
    pub(super) image_protocol: ImageProtocol,
    pub(super) ui_config: UiConfig,
    pub(super) saved_filters: SavedFilters,
    pub(super) size: (u16, u16),
    /// Sent to the app before the first frame, like `main` does.
    pub(super) warnings: Vec<String>,
}

impl Default for AppSetup {
    fn default() -> Self {
        Self {
            image_protocol: ImageProtocol::Iterm2 { tmux: false },
            ui_config: UiConfig::default(),
            saved_filters: SavedFilters::default(),
            size: (100, 14),
            warnings: Vec::new(),
        }
    }
}

pub(super) fn with_app_setup<R>(
    repository: &Repository,
    request: Option<RefreshRequest>,
    setup: AppSetup,
    f: impl FnOnce(&mut Session) -> R,
) -> R {
    let AppSetup {
        image_protocol,
        ui_config,
        saved_filters,
        size: (width, height),
        warnings,
    } = setup;
    let graph = calc_graph(repository, None);
    let graph_color_set = GraphColorSet::new(&GraphColorConfig::default());
    let graph_image_manager = GraphImageManager::new(
        &graph,
        &graph_color_set,
        CellWidthType::Double,
        GraphStyle::Rounded,
        false,
        GraphImageWidthMode::Compact,
        image_protocol,
    );
    let ctx = Rc::new(AppContext {
        repository_path: std::path::PathBuf::new(),
        keybind: KeyBind::new(None),
        core_config: CoreConfig::default(),
        ui_config,
        color_theme: ColorTheme::default(),
        image_protocol,
        tmux_pane_origin: Cell::new(None),
    });
    let ec = EventController::without_input();
    let context = request.map(|request| request.context);
    let mut app = App::new(
        repository,
        graph_image_manager,
        &graph_color_set,
        InitialSelection::Latest,
        saved_filters,
        ctx,
        &ec,
    );
    let mut session = Session {
        app: &mut app,
        ec: &ec,
        terminal: Terminal::new(TestBackend::new(width, height)).unwrap(),
    };
    session.render();
    if let Some(context) = context {
        session.app.init_with_context(context);
    }
    if !warnings.is_empty() {
        session.ec.send(AppEvent::NotifyWarn(warnings.join("; ")));
        while let Some(event) = session.ec.try_recv() {
            session.app.handle_app_event(event).unwrap();
        }
    }
    f(&mut session)
}

pub(super) struct Session<'s, 'a> {
    pub(super) app: &'s mut App<'a>,
    pub(super) ec: &'s EventController,
    pub(super) terminal: Terminal<TestBackend>,
}

impl Session<'_, '_> {
    /// Sends a key and every event it causes. `Some` when the app ends for a reload.
    pub(super) fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Option<Ret> {
        let mut next = Some(AppEvent::Key(KeyEvent::new(code, modifiers)));
        while let Some(event) = next {
            if let Some(ret) = self.app.handle_app_event(event).unwrap() {
                return Some(ret);
            }
            next = self.ec.try_recv();
        }
        None
    }

    pub(super) fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            assert!(self.press(KeyCode::Char(c), NONE).is_none());
        }
    }

    /// Rendered rows: the refs list text when it is open, and the status line last.
    pub(super) fn render(&mut self) -> Vec<String> {
        let app = &mut *self.app;
        self.terminal
            .draw(|f| {
                let [view_area, _] = super::split_app_areas(f.area());
                app.view.update_layout(view_area);
                app.view.prepare_graph_uploads(None);
                app.render(f);
            })
            .unwrap();
        buffer_lines(self.terminal.backend().buffer())
    }

    /// Rows of the refs list, or nothing when it is closed.
    fn refs_rows(&mut self) -> Vec<String> {
        let lines = self.render();
        let rows: Vec<String> = lines[..lines.len() - 2]
            .iter()
            .filter_map(|line| {
                line.rsplit_once('│')
                    .map(|(_, panel)| panel.trim().to_string())
            })
            .filter(|row| !row.is_empty())
            .collect();
        let is_header = |row: &String| {
            ["Branches", "Remotes", "Tags", "Stashes"]
                .iter()
                .any(|name| *row == format!("▾ {name}") || *row == format!("▸ {name}"))
        };
        if rows.iter().any(is_header) {
            rows
        } else {
            Vec::new()
        }
    }

    pub(super) fn status_line(&mut self) -> String {
        self.render().last().unwrap().trim().to_string()
    }

    pub(super) fn refresh_request(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> RefreshRequest {
        match self.press(code, modifiers) {
            Some(Ret::Refresh(request)) => request,
            _ => panic!("expected a reload"),
        }
    }
}

fn rows(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn search_lists_matching_refs_under_their_categories() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('/'), NONE);
        s.type_text("RELEASE");

        assert_eq!(
            s.refs_rows(),
            rows(&[
                "▾ Branches",
                "release-1",
                "release-2",
                "▾ Tags",
                "rc-release"
            ])
        );
        assert!(
            s.status_line().starts_with("/RELEASE"),
            "{}",
            s.status_line()
        );
        assert!(s.status_line().ends_with("3 matching refs"));

        // Enter keeps the list filtered; Esc shows the whole tree again.
        s.press(KeyCode::Enter, NONE);
        assert_eq!(s.refs_rows().len(), 5);
        s.press(KeyCode::Esc, NONE);
        assert_eq!(
            s.refs_rows(),
            rows(&[
                "▾ Branches",
                "feature",
                "master",
                "release-1",
                "release-2",
                "wip",
                "▸ Remotes",
                "▸ Tags",
                "▸ Stashes"
            ])
        );
        // With no search left, Esc closes the refs list.
        s.press(KeyCode::Esc, NONE);
        assert!(s.refs_rows().is_empty());
    });
    Ok(())
}

#[test]
fn keys_typed_into_the_search_only_edit_the_query() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('/'), NONE);
        // `b`, Space and `q` are bound elsewhere, but here they are text.
        for c in ['b', ' ', 'q'] {
            assert!(s.press(KeyCode::Char(c), NONE).is_none(), "{c:?} acted");
        }
        assert!(s.status_line().starts_with("/b q"), "{}", s.status_line());
    });
    Ok(())
}

#[test]
fn typing_a_query_scrolls_the_matches_into_view() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        // Open Tags so the tree is taller than the panel, and select its last tag.
        s.press(KeyCode::Char('G'), SHIFT); // Stashes
        s.press(KeyCode::Char('k'), NONE); // Tags
        s.press(KeyCode::Char('l'), NONE);
        s.press(KeyCode::Char('G'), SHIFT); // Stashes
        s.render(); // scrolls the list down to the last row
        s.press(KeyCode::Char('k'), NONE); // rc-release
        assert_eq!(s.refs_rows().first().map(String::as_str), Some("feature"));

        s.press(KeyCode::Char('/'), NONE);
        s.type_text("rel");
        assert_eq!(
            s.refs_rows(),
            rows(&[
                "▾ Branches",
                "release-1",
                "release-2",
                "▾ Tags",
                "rc-release"
            ])
        );
    });
    Ok(())
}

#[test]
fn emptying_the_query_keeps_the_selected_ref() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('/'), NONE);
        assert_eq!(s.status_line(), "/");
        s.type_text("origin/m");
        for _ in 0.."origin/m".len() {
            s.press(KeyCode::Backspace, NONE);
        }
        s.press(KeyCode::Esc, NONE);
        // The tree opened up to origin/master, and it is still the selected ref.
        assert_eq!(
            s.refs_rows(),
            rows(&[
                "▾ Branches",
                "feature",
                "master",
                "release-1",
                "release-2",
                "wip",
                "▾ Remotes",
                "▾ origin",
                "master",
                "▸ Tags",
                "▸ Stashes"
            ])
        );
    });
    Ok(())
}

#[test]
fn the_refs_list_only_browses_and_old_filter_keys_do_nothing() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('j'), NONE); // feature
        let before = s.refs_rows();
        for (code, modifiers) in [
            (KeyCode::Char(' '), NONE),
            (KeyCode::Char('f'), NONE),
            (KeyCode::Char('F'), SHIFT),
            (KeyCode::Char('a'), NONE),
            (KeyCode::Char('A'), SHIFT),
        ] {
            assert!(s.press(code, modifiers).is_none(), "{code:?} reloaded");
        }
        let after = s.refs_rows();
        assert_eq!(after, before);
        assert!(after
            .iter()
            .all(|row| !row.contains('✓') && !row.contains("[x]")));
        // Browsing still works: open Tags.
        s.press(KeyCode::Char('G'), SHIFT); // Stashes
        s.press(KeyCode::Char('k'), NONE); // Tags
        s.press(KeyCode::Char('l'), NONE);
        assert!(s.refs_rows().contains(&"v2.0".to_string()));
    });
    Ok(())
}

#[test]
fn refreshing_with_the_refs_list_open_keeps_it_open_where_it_was() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    let request = with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('G'), SHIFT); // Stashes
        s.press(KeyCode::Char('k'), NONE); // Tags
        s.press(KeyCode::Char('l'), NONE);
        s.refresh_request(KeyCode::Char('R'), SHIFT)
    });
    let repository = load(dir.path(), None)?;
    with_app(&repository, Some(request), |s| {
        let rows = s.refs_rows();
        assert!(rows.contains(&"▾ Tags".to_string()), "{rows:?}");
        assert!(rows.contains(&"v1.0".to_string()), "{rows:?}");
    });
    Ok(())
}
