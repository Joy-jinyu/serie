//! Refs list behavior driven through `App`: key routing, closing and reopening, and refreshing.

use std::{cell::Cell, rc::Rc};

use ratatui::{
    backend::TestBackend,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    Terminal,
};

use super::{App, AppContext, InitialSelection, RefFilterChange, RefreshRequest, Ret};
use crate::{
    color::{ColorTheme, GraphColorSet},
    config::{CoreConfig, GraphColorConfig, UiConfig},
    event::{AppEvent, EventController},
    git::{RefFilter, RefSelection, Repository},
    graph::{calc_graph, CellWidthType, GraphImageManager, GraphImageWidthMode, GraphStyle},
    keybind::KeyBind,
    protocol::ImageProtocol,
    ref_filter_tests::{buffer_lines, build_fixture, load},
    test_support::git::GitRepository,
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
    let (context, ref_checks) = match request {
        Some(request) => (Some(request.context), request.ref_checks),
        None => (None, None),
    };
    let mut app = App::new(
        repository,
        graph_image_manager,
        &graph_color_set,
        InitialSelection::Latest,
        ref_checks,
        ctx,
        &ec,
    );
    let mut session = Session {
        app: &mut app,
        ec: &ec,
        terminal: Terminal::new(TestBackend::new(100, 14)).unwrap(),
    };
    session.render();
    if let Some(context) = context {
        session.app.init_with_context(context);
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
    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Option<Ret> {
        let mut next = Some(AppEvent::Key(KeyEvent::new(code, modifiers)));
        while let Some(event) = next {
            if let Some(ret) = self.app.handle_app_event(event).unwrap() {
                return Some(ret);
            }
            next = self.ec.try_recv();
        }
        None
    }

    fn type_text(&mut self, text: &str) {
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

    fn status_line(&mut self) -> String {
        self.render().last().unwrap().trim().to_string()
    }

    fn refresh_request(&mut self, code: KeyCode, modifiers: KeyModifiers) -> RefreshRequest {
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
fn a_checks_every_match_and_f_filters_to_them() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    let request = with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('/'), NONE);
        s.type_text("release");
        s.press(KeyCode::Enter, NONE);
        s.press(KeyCode::Char('a'), NONE);
        assert_eq!(
            s.refs_rows(),
            rows(&[
                "▾ Branches",
                "✓ release-1",
                "✓ release-2",
                "▾ Tags",
                "✓ rc-release"
            ])
        );
        s.refresh_request(KeyCode::Char('f'), NONE)
    });
    assert_eq!(
        request.ref_filter,
        RefFilterChange::Apply(rows(&[
            "refs/heads/release-1",
            "refs/heads/release-2",
            "refs/tags/rc-release"
        ]))
    );

    let filtered = Repository::load(
        dir.path(),
        crate::git::SortCommit::Chronological,
        None,
        false,
        Some(&RefFilter {
            selection: RefSelection::Names(match request.ref_filter {
                RefFilterChange::Apply(ref names) => names.clone(),
                _ => unreachable!(),
            }),
            primary_branch: None,
        }),
    )?;
    with_app(&filtered, Some(request), |s| {
        assert_eq!(s.status_line(), "filter: 3 refs");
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
        // `f`, `a`, Space and `q` are bound in the refs list, but here they are text.
        for c in ['f', 'a', ' ', 'q'] {
            assert!(s.press(KeyCode::Char(c), NONE).is_none(), "{c:?} acted");
        }
        assert!(s.status_line().starts_with("/fa q"), "{}", s.status_line());
        assert!(s.refs_rows().iter().all(|row| !row.contains('✓')));
    });
    Ok(())
}

#[test]
fn a_outside_search_checks_the_opened_part_and_shift_a_unchecks_all() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        // Check a tag that the tree hides, through a search.
        s.press(KeyCode::Char('/'), NONE);
        s.type_text("v1.0");
        s.press(KeyCode::Enter, NONE);
        s.press(KeyCode::Char(' '), NONE);
        s.press(KeyCode::Esc, NONE);
        // Esc opened Tags to keep v1.0 selected. `a` checks the opened Branches and Tags,
        // not the collapsed Remotes.
        s.press(KeyCode::Char('a'), NONE);
        let request = s.press(KeyCode::Char('f'), NONE);
        match request {
            Some(Ret::Refresh(request)) => assert_eq!(
                request.ref_filter,
                RefFilterChange::Apply(rows(&[
                    "refs/heads/feature",
                    "refs/heads/master",
                    "refs/heads/release-1",
                    "refs/heads/release-2",
                    "refs/heads/wip",
                    "refs/tags/feature",
                    "refs/tags/rc-release",
                    "refs/tags/v1.0",
                    "refs/tags/v2.0",
                ]))
            ),
            _ => panic!("expected a reload"),
        }
    });

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('a'), NONE);
        s.press(KeyCode::Char('/'), NONE);
        s.type_text("master");
        s.press(KeyCode::Enter, NONE);
        // Shift-A also unchecks refs the search hides.
        s.press(KeyCode::Char('A'), SHIFT);
        s.press(KeyCode::Esc, NONE);
        assert!(s.refs_rows().iter().all(|row| !row.contains('✓')));
        s.press(KeyCode::Char('f'), NONE);
        assert!(s.status_line().contains("No refs checked"));
    });
    Ok(())
}

#[test]
fn unapplied_checks_survive_reopening_and_refreshing() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    let request = with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('j'), NONE); // feature
        s.press(KeyCode::Char('j'), NONE); // master
        s.press(KeyCode::Char(' '), NONE);
        s.press(KeyCode::Char('j'), NONE); // release-1
        s.press(KeyCode::Char('j'), NONE); // release-2
        s.press(KeyCode::Char(' '), NONE);
        s.press(KeyCode::Tab, NONE);
        assert!(s.refs_rows().is_empty());
        s.press(KeyCode::Tab, NONE);
        assert!(s.refs_rows().contains(&"✓ master".to_string()));
        assert!(s.refs_rows().contains(&"✓ release-2".to_string()));
        s.refresh_request(KeyCode::Char('R'), SHIFT)
    });
    assert_eq!(request.ref_filter, RefFilterChange::Keep);

    // Refreshed with the refs list open: it comes back with the checks.
    let repository = load(dir.path(), None)?;
    let request = with_app(&repository, Some(request), |s| {
        let refs = s.refs_rows();
        assert!(refs.contains(&"✓ master".to_string()), "{refs:?}");
        assert!(refs.contains(&"✓ release-2".to_string()), "{refs:?}");
        // Close it, then refresh from the commit list.
        s.press(KeyCode::Tab, NONE);
        s.refresh_request(KeyCode::Char('R'), SHIFT)
    });

    // release-2 is deleted before the reload: its check is dropped, master's stays.
    GitRepository::new(dir.path()).branch_d("release-2");
    let repository = load(dir.path(), None)?;
    with_app(&repository, Some(request), |s| {
        s.press(KeyCode::Tab, NONE);
        let refs = s.refs_rows();
        assert!(refs.contains(&"✓ master".to_string()), "{refs:?}");
        assert!(
            refs.iter().all(|row| !row.contains("release-2")),
            "{refs:?}"
        );
        match s.press(KeyCode::Char('f'), NONE) {
            Some(Ret::Refresh(request)) => assert_eq!(
                request.ref_filter,
                RefFilterChange::Apply(rows(&["refs/heads/master"]))
            ),
            _ => panic!("expected a reload"),
        }
    });
    Ok(())
}

#[test]
fn clearing_the_filter_drops_unapplied_checks() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    // Without a filter, F only says so.
    let repository = load(dir.path(), None)?;
    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        assert!(s.press(KeyCode::Char('F'), SHIFT).is_none());
        assert_eq!(s.status_line(), "No ref filter is applied");
    });

    let filter = RefFilter {
        selection: RefSelection::Patterns(rows(&["release-1"])),
        primary_branch: None,
    };
    let repository = load(dir.path(), Some(filter))?;
    let request = with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        assert!(s.refs_rows().contains(&"✓ release-1".to_string()));
        s.press(KeyCode::Char('j'), NONE); // feature
        s.press(KeyCode::Char(' '), NONE);
        s.refresh_request(KeyCode::Char('F'), SHIFT)
    });
    assert_eq!(request.ref_filter, RefFilterChange::Clear);

    let repository = load(dir.path(), None)?;
    with_app(&repository, Some(request), |s| {
        let refs = s.refs_rows();
        assert!(refs.contains(&"▾ Branches".to_string()), "{refs:?}");
        assert!(refs.iter().all(|row| !row.contains('✓')), "{refs:?}");
        assert!(!s.status_line().contains("filter:"));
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
fn no_match_leaves_nothing_to_check() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), None)?;

    with_app(&repository, None, |s| {
        s.press(KeyCode::Tab, NONE);
        s.press(KeyCode::Char('j'), NONE); // feature, so a ref is selected when the search starts
        s.press(KeyCode::Char('/'), NONE);
        s.type_text("master"); // selects the first match, master
        s.type_text("x");
        assert!(
            s.status_line().ends_with("0 matching refs"),
            "{}",
            s.status_line()
        );
        s.press(KeyCode::Enter, NONE);
        s.press(KeyCode::Char(' '), NONE);
        s.press(KeyCode::Char('a'), NONE);
        s.press(KeyCode::Esc, NONE);
        assert!(s.refs_rows().iter().all(|row| !row.contains('✓')));
        assert!(s.press(KeyCode::Char('f'), NONE).is_none());
        assert!(s.status_line().contains("No refs checked"));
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
        assert!(s.refs_rows().contains(&"master".to_string()));
        s.press(KeyCode::Char(' '), NONE);
        match s.press(KeyCode::Char('f'), NONE) {
            Some(Ret::Refresh(request)) => assert_eq!(
                request.ref_filter,
                RefFilterChange::Apply(rows(&["refs/remotes/origin/master"]))
            ),
            _ => panic!("expected a reload"),
        }
    });
    Ok(())
}
