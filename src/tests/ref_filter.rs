use std::{cell::Cell, path::Path, path::PathBuf, rc::Rc};

use ratatui::{
    backend::TestBackend,
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    style::Color,
    Terminal,
};
use rustc_hash::FxHashSet;

use crate::{
    app::{AppContext, RefFilterChange},
    color::{ColorTheme, GraphColorSet},
    config::{CoreConfig, GraphColorConfig, UiConfig},
    event::{test_channel, AppEvent, UserEventWithCount},
    git::{self, NoMatchingRefs, RefFilter, RefSelection, Repository},
    graph::{calc_graph, CellWidthType, GraphImageManager, GraphImageWidthMode, GraphStyle},
    initial_ref_selection,
    keybind::KeyBind,
    protocol::ImageProtocol,
    search::SearchOptions,
    test_support::git::GitRepository,
    view::View,
    widget::commit_list::{CommitInfo, CommitListState, ListLayout},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// master: c1 - c2 (v1.0, origin/master)
/// feature: c1 - f1 (v2.0), tags `feature` and `rc-release` on c1
/// release-1: c2 - r1, release-2: c1 - r2
/// wip (HEAD): c2 - w1, with a stash on top
pub(crate) fn build_fixture(path: &Path) {
    let git = GitRepository::new(path);
    git.init();
    git.commit("c1", "2024-01-01");
    git.tag("feature");
    git.tag("rc-release");
    git.checkout_b("feature");
    git.commit("f1", "2024-01-02");
    git.tag("v2.0");
    git.checkout("master");
    git.commit("c2", "2024-01-03");
    git.tag("v1.0");
    git.update_ref("refs/remotes/origin/master", "master");
    git.checkout_b("release-1");
    git.commit("r1", "2024-01-04");
    git.checkout("master");
    git.checkout_b("wip");
    git.commit("w1", "2024-01-06");
    git.checkout("master");
    git.update_ref("refs/heads/release-2", "master~1");
    git.checkout("release-2");
    git.commit("r2", "2024-01-05");
    git.checkout("wip");
    git.stash("2024-01-07");
}

pub(crate) fn load(path: &Path, filter: Option<RefFilter>) -> crate::Result<Repository> {
    Repository::load(
        path,
        git::SortCommit::Chronological,
        None,
        false,
        filter.as_ref(),
    )
}

fn patterns(patterns: &[&str], primary_branch: Option<&str>) -> Option<RefFilter> {
    Some(RefFilter {
        selection: RefSelection::Patterns(patterns.iter().map(|p| p.to_string()).collect()),
        primary_branch: primary_branch.map(str::to_string),
    })
}

fn subjects(repository: &Repository) -> Vec<String> {
    let mut subjects: Vec<String> = repository
        .all_commits()
        .iter()
        .map(|c| c.subject.clone())
        .collect();
    subjects.sort();
    subjects
}

/// Ref labels by commit subject, only for commits that have labels.
fn labels(repository: &Repository) -> Vec<(String, Vec<String>)> {
    let mut labels: Vec<(String, Vec<String>)> = repository
        .all_commits()
        .iter()
        .map(|c| {
            let mut names: Vec<String> = repository
                .refs(&c.commit_hash)
                .iter()
                .map(|r| r.name().to_string())
                .collect();
            names.sort();
            (c.subject.clone(), names)
        })
        .filter(|(_, names)| !names.is_empty())
        .collect();
    labels.sort();
    labels
}

fn set(names: &[&str]) -> FxHashSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn owned(items: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    items
        .iter()
        .map(|(subject, names)| {
            (
                subject.to_string(),
                names.iter().map(|n| n.to_string()).collect(),
            )
        })
        .collect()
}

#[test]
fn without_filter_loads_every_ref_stash_and_head() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let repository = load(dir.path(), None)?;

    let all = subjects(&repository);
    for subject in ["c1", "c2", "f1", "r1", "r2", "w1"] {
        assert!(all.contains(&subject.to_string()), "{subject} in {all:?}");
    }
    assert!(all.iter().any(|s| s.starts_with("WIP on wip")), "{all:?}");
    assert_eq!(repository.filtered_ref_names(), None);
    Ok(())
}

#[test]
fn patterns_load_only_matching_refs_without_stash_and_head() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let repository = load(dir.path(), patterns(&["origin/master", "release-*"], None))?;

    assert_eq!(subjects(&repository), ["c1", "c2", "r1", "r2"]);
    assert_eq!(
        labels(&repository),
        owned(&[
            ("c2", &["origin/master"]),
            ("r1", &["release-1"]),
            ("r2", &["release-2"]),
        ])
    );
    assert_eq!(
        repository.filtered_ref_names(),
        Some(&set(&[
            "refs/remotes/origin/master",
            "refs/heads/release-1",
            "refs/heads/release-2",
        ]))
    );
    Ok(())
}

#[test]
fn primary_branch_is_loaded_and_labelled_but_not_counted() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let repository = load(
        dir.path(),
        patterns(&["refs-that-do-not-exist", "release-1"], Some("master")),
    )?;

    assert_eq!(subjects(&repository), ["c1", "c2", "r1"]);
    assert_eq!(
        labels(&repository),
        owned(&[("c2", &["master"]), ("r1", &["release-1"])])
    );
    assert_eq!(
        repository.filtered_ref_names(),
        Some(&set(&["refs/heads/release-1"]))
    );
    Ok(())
}

#[test]
fn missing_primary_branch_is_skipped() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let repository = load(dir.path(), patterns(&["release-1"], Some("trunk")))?;

    assert_eq!(subjects(&repository), ["c1", "c2", "r1"]);
    Ok(())
}

#[test]
fn patterns_match_tags_and_branches_by_short_name() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let tags = load(dir.path(), patterns(&["v1.*"], None))?;
    assert_eq!(subjects(&tags), ["c1", "c2"]);
    assert_eq!(labels(&tags), owned(&[("c2", &["v1.0"])]));

    // `feature` is both a branch (f1) and a tag (c1).
    let both = load(dir.path(), patterns(&["feature"], None))?;
    assert_eq!(subjects(&both), ["c1", "f1"]);
    assert_eq!(
        labels(&both),
        owned(&[("c1", &["feature"]), ("f1", &["feature"])])
    );
    Ok(())
}

#[test]
fn names_select_one_kind_of_ref_only() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let filter = RefFilter {
        selection: RefSelection::Names(vec!["refs/heads/feature".into()]),
        primary_branch: None,
    };
    let repository = load(dir.path(), Some(filter))?;

    assert_eq!(subjects(&repository), ["c1", "f1"]);
    assert_eq!(labels(&repository), owned(&[("f1", &["feature"])]));
    Ok(())
}

#[test]
fn head_branch_is_loaded_when_selected() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let repository = load(dir.path(), patterns(&["wip"], None))?;

    assert_eq!(subjects(&repository), ["c1", "c2", "w1"]);
    assert_eq!(labels(&repository), owned(&[("w1", &["wip"])]));
    Ok(())
}

#[test]
fn filter_matching_nothing_is_an_error() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    // The primary branch alone does not make a match.
    let err = load(dir.path(), patterns(&["nothing-*"], Some("master"))).unwrap_err();

    assert!(err.is::<NoMatchingRefs>(), "{err}");
    Ok(())
}

#[test]
fn filtered_repository_still_lists_every_ref() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let repository = load(dir.path(), patterns(&["release-1"], None))?;

    let mut names: Vec<&str> = repository.all_refs().iter().map(|r| r.name()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "feature",
            "feature",
            "master",
            "origin/master",
            "rc-release",
            "release-1",
            "release-2",
            "stash@{0}",
            "v1.0",
            "v2.0",
            "wip",
        ]
    );
    Ok(())
}

#[test]
fn command_line_refs_win_over_config_and_empty_means_no_filter() {
    let config = Some(vec!["v1.*".to_string()]);
    let args = Some(vec!["origin/master".to_string(), " release-* ".to_string()]);

    assert_eq!(
        initial_ref_selection(args, config.clone()),
        Some(RefSelection::Patterns(vec![
            "origin/master".into(),
            "release-*".into()
        ]))
    );
    assert_eq!(
        initial_ref_selection(None, config),
        Some(RefSelection::Patterns(vec!["v1.*".into()]))
    );
    assert_eq!(
        initial_ref_selection(Some(vec![String::new()]), Some(vec!["v1.*".into()])),
        None
    );
    assert_eq!(initial_ref_selection(None, None), None);
}

pub(crate) fn buffer_lines(buffer: &Buffer) -> Vec<String> {
    let area = buffer.area;
    (area.top()..area.bottom())
        .map(|y| {
            (area.left()..area.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

fn press(view: &mut View, keybind: &KeyBind, code: KeyCode, modifiers: KeyModifiers) {
    let key = KeyEvent::new(code, modifiers);
    let event = *keybind
        .get(&key, true)
        .expect("key is bound in the refs list");
    view.handle_event(UserEventWithCount::from_event(event), key);
}

fn render(view: &mut View, terminal: &mut Terminal<TestBackend>) -> Vec<String> {
    terminal
        .draw(|f| {
            view.update_layout(f.area());
            view.prepare_graph_uploads(None);
            view.render(f, f.area());
        })
        .unwrap();
    buffer_lines(terminal.backend().buffer())
}

/// Runs `f` on the refs list opened over a repository loaded with `filter`.
fn with_refs_view(
    path: &Path,
    filter: Option<RefFilter>,
    f: impl FnOnce(
        &Repository,
        &mut View,
        &mut Terminal<TestBackend>,
        &KeyBind,
        &std::sync::mpsc::Receiver<AppEvent>,
    ),
) -> TestResult {
    let repository = load(path, filter)?;
    let graph = calc_graph(&repository, None);
    let graph_color_set = GraphColorSet::new(&GraphColorConfig::default());
    let image_protocol = ImageProtocol::Iterm2 { tmux: false };
    let graph_image_manager = GraphImageManager::new(
        &graph,
        &graph_color_set,
        CellWidthType::Double,
        GraphStyle::Rounded,
        false,
        GraphImageWidthMode::Compact,
        image_protocol,
    );
    let commits = graph
        .commits
        .iter()
        .map(|c| CommitInfo::new(c, repository.refs(&c.commit_hash), Color::Reset))
        .collect();
    let list_state = CommitListState::new(
        commits,
        graph_image_manager,
        ListLayout::from_config(&UiConfig::default().list),
        repository.head(),
        SearchOptions::default(),
        0,
    );
    let ctx = Rc::new(AppContext {
        repository_path: PathBuf::from(path),
        keybind: KeyBind::new(None),
        core_config: CoreConfig::default(),
        ui_config: UiConfig::default(),
        color_theme: ColorTheme::default(),
        image_protocol,
        tmux_pane_origin: Cell::new(None),
    });
    let (tx, rx) = test_channel();
    let refs = repository.all_refs();
    let mut view = View::of_refs(
        list_state,
        &refs,
        repository.filtered_ref_names(),
        ctx.clone(),
        tx,
    );
    let mut terminal = Terminal::new(TestBackend::new(100, 12))?;
    f(&repository, &mut view, &mut terminal, &ctx.keybind, &rx);
    Ok(())
}

fn line_with<'a>(lines: &'a [String], text: &str) -> &'a str {
    lines
        .iter()
        .find(|line| line.contains(text))
        .unwrap_or_else(|| panic!("no line with {text:?} in {lines:#?}"))
}

#[test]
fn refs_list_checks_the_filtered_refs_and_shows_their_labels() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    with_refs_view(
        dir.path(),
        patterns(&["release-*"], Some("master")),
        |_, view, terminal, _, _| {
            let lines = render(view, terminal);
            assert!(line_with(&lines, "release-1  ").contains("✓ release-1"));
            assert!(line_with(&lines, "release-2  ").contains("✓ release-2"));
            // The primary branch is loaded but not checked.
            assert!(lines.iter().all(|line| !line.contains("✓ master")));
            assert!(lines.iter().all(|line| !line.contains("✓ feature")));
            // Commit rows label only the filtered refs and the primary branch.
            line_with(&lines, "(master) c2");
            assert!(lines.iter().all(|line| !line.contains("v1.0")));
        },
    )
}

#[test]
fn space_checks_a_ref_f_applies_and_shift_f_clears() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    with_refs_view(dir.path(), None, |_, view, terminal, keybind, rx| {
        let lines = render(view, terminal);
        assert!(lines.iter().all(|line| !line.contains('✓')), "{lines:#?}");

        // Branches -> feature -> master
        press(view, keybind, KeyCode::Char('j'), KeyModifiers::NONE);
        press(view, keybind, KeyCode::Char('j'), KeyModifiers::NONE);
        press(view, keybind, KeyCode::Char(' '), KeyModifiers::NONE);
        // -> release-1
        press(view, keybind, KeyCode::Char('j'), KeyModifiers::NONE);
        press(view, keybind, KeyCode::Char(' '), KeyModifiers::NONE);
        let lines = render(view, terminal);
        assert!(line_with(&lines, "master  ").contains("✓ master"));
        assert!(line_with(&lines, "release-1  ").contains("✓ release-1"));
        assert!(!line_with(&lines, "release-2  ").contains('✓'));

        press(view, keybind, KeyCode::Char('f'), KeyModifiers::NONE);
        match rx.try_recv() {
            Ok(AppEvent::ChangeRefFilter { change, .. }) => assert_eq!(
                change,
                RefFilterChange::Apply(vec![
                    "refs/heads/master".into(),
                    "refs/heads/release-1".into()
                ])
            ),
            other => panic!("unexpected {other:?}"),
        }

        press(view, keybind, KeyCode::Char('F'), KeyModifiers::SHIFT);
        match rx.try_recv() {
            Ok(AppEvent::ChangeRefFilter { change, .. }) => {
                assert_eq!(change, RefFilterChange::Clear)
            }
            other => panic!("unexpected {other:?}"),
        }

        // Unchecking release-1 again leaves master only.
        press(view, keybind, KeyCode::Char(' '), KeyModifiers::NONE);
        let lines = render(view, terminal);
        assert!(!line_with(&lines, "release-1  ").contains('✓'));
    })
}

#[test]
fn f_without_checked_refs_only_warns() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    with_refs_view(dir.path(), None, |_, view, _, keybind, rx| {
        // The category root cannot be checked.
        press(view, keybind, KeyCode::Char(' '), KeyModifiers::NONE);
        press(view, keybind, KeyCode::Char('f'), KeyModifiers::NONE);
        assert!(
            matches!(rx.try_recv(), Ok(AppEvent::NotifyWarn(_))),
            "expected a warning"
        );
        assert!(rx.try_recv().is_err(), "no other event");
    })
}
