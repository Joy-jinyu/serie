//! The ref filter kept per repository: what a run starts with, what is written, and the timing
//! of the panel on a large repository.

use std::{fs, path::Path, time::Instant};

use ratatui::crossterm::event::KeyCode;

use super::ref_filter_panel_tests::{revisions, store, strings, Run, NONE, SHIFT};
use crate::{
    git::{self, RefSelection, Repository},
    ref_filter_tests::build_fixture,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Applies "branches containing `text`" in one app, like a user would, and reloads.
fn apply_contains(run: &mut Run, text: &str) -> crate::Result<Repository> {
    let repository = run.load(false)?;
    let request = run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        s.type_text(text);
        s.reload_request(KeyCode::Enter, NONE)
    });
    run.reload(&request)
}

#[test]
fn an_applied_filter_is_written_per_repository_and_comes_back_next_time() -> TestResult {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    fs::create_dir(&repo)?;
    build_fixture(&repo);
    let key = git::common_dir(&repo).unwrap();

    let mut run = Run::start(&repo, None, Some(store(dir.path(), &key)), None);
    apply_contains(&mut run, "release")?;
    let text = fs::read_to_string(dir.path().join("state/serie/ref-filters.toml"))?;
    assert_eq!(
        text,
        format!(
            "# Ref filters Serie remembers for each repository. Safe to edit or delete.\n\
             \n[[repository]]\n\
             git_dir = \"{}\"\n\
             filtered = true\n\
             current = {{ contains = \"release\", tags = false }}\n\
             recent = [\n  {{ contains = \"release\", tags = false }},\n]\n",
            key.display()
        )
    );

    // A new run in the same repository starts filtered, and offers it as recent.
    let mut next = Run::start(&repo, None, Some(store(dir.path(), &key)), None);
    let repository = next.load(false)?;
    assert_eq!(
        revisions(&repository),
        ["refs/heads/release-1", "refs/heads/release-2"]
    );
    next.app(&repository, None, |s| {
        assert_eq!(
            s.status_line(),
            "filter: branches containing \"release\" (2 branches)"
        );
        s.press(KeyCode::Char('b'), NONE);
        assert!(s
            .panel()
            .contains(&"Recent: branches containing \"release\"".to_string()));
    });

    // Another repository has its own entry.
    let other = Run::start(
        &repo,
        None,
        Some(store(dir.path(), Path::new("/x/.git"))),
        None,
    );
    assert_eq!(other.session.filter(), None);
    Ok(())
}

#[test]
fn showing_all_is_remembered_too() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let key = dir.path().join(".git");

    let mut run = Run::start(
        dir.path(),
        None,
        Some(store(dir.path(), &key)),
        Some(strings(&["v1.*"])),
    );
    // Before anything is remembered, the config patterns apply.
    let repository = run.load(false)?;
    assert_eq!(revisions(&repository), ["refs/tags/v1.0"]);
    let request = run.app(&repository, None, |s| {
        s.reload_request(KeyCode::Char('B'), SHIFT)
    });
    run.reload(&request)?;

    let text = fs::read_to_string(dir.path().join("state/serie/ref-filters.toml"))?;
    assert!(text.contains("filtered = false\nrecent = [\n]\n"), "{text}");
    // Remembered "all" wins over the config next time.
    let mut next = Run::start(
        dir.path(),
        None,
        Some(store(dir.path(), &key)),
        Some(strings(&["v1.*"])),
    );
    assert_eq!(next.load(false)?.log_revisions(), None);
    Ok(())
}

#[test]
fn command_line_refs_win_over_remembered_and_empty_shows_all_without_forgetting() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let key = dir.path().join(".git");
    let file = dir.path().join("state/serie/ref-filters.toml");
    apply_contains(
        &mut Run::start(dir.path(), None, Some(store(dir.path(), &key)), None),
        "release",
    )?;
    let saved = fs::read_to_string(&file)?;

    let config = Some(strings(&["v1.*"]));
    let mut cli = Run::start(
        dir.path(),
        Some(strings(&["feature"])),
        Some(store(dir.path(), &key)),
        config.clone(),
    );
    assert_eq!(
        revisions(&cli.load(false)?),
        ["refs/heads/feature", "refs/tags/feature"]
    );

    let mut empty = Run::start(
        dir.path(),
        Some(strings(&[""])),
        Some(store(dir.path(), &key)),
        config,
    );
    let repository = empty.load(false)?;
    assert_eq!(repository.log_revisions(), None);
    // Quitting writes nothing: the remembered filter is still there.
    let quit = empty.app(&repository, None, |s| s.press(KeyCode::Char('q'), NONE));
    assert!(matches!(quit, Some(super::Ret::Quit)));
    assert_eq!(fs::read_to_string(&file)?, saved);
    Ok(())
}

#[test]
fn a_remembered_filter_matching_nothing_shows_all_and_says_why() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let key = dir.path().join(".git");
    let state = store(dir.path(), &key);
    state.save(&crate::ref_filter::Remembered {
        current: Some(Some(RefSelection::Names(strings(&["refs/heads/gone"])))),
        recent: Vec::new(),
    })?;

    let mut run = Run::start(dir.path(), None, Some(state), None);
    let repository = run.load(false)?;
    assert_eq!(repository.log_revisions(), None);
    run.app(&repository, None, |s| {
        assert_eq!(
            s.status_line(),
            "The saved filter \"gone\" matches no refs now, showing all"
        );
    });
    // It is kept for when the branch comes back.
    assert!(
        fs::read_to_string(dir.path().join("state/serie/ref-filters.toml"))?
            .contains("refs/heads/gone")
    );

    // `--refs` matching nothing is still an error.
    let mut cli = Run::start(dir.path(), Some(strings(&["gone"])), None, None);
    assert!(cli.load(false).unwrap_err().is::<git::NoMatchingRefs>());
    Ok(())
}

#[test]
fn a_broken_state_file_is_ignored_with_a_warning() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let file = dir.path().join("state/serie/ref-filters.toml");
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(&file, "[[repository]\ngit_dir = ")?;

    let mut run = Run::start(
        dir.path(),
        None,
        Some(store(dir.path(), &dir.path().join(".git"))),
        None,
    );
    let repository = run.load(false)?;
    assert_eq!(repository.log_revisions(), None);
    run.app(&repository, None, |s| {
        let status = s.status_line();
        assert!(
            status.starts_with("Ignored the saved ref filters, "),
            "{status}"
        );
    });
    Ok(())
}

/// Time to handle each typed key and draw the panel, on a large repository.
/// `SERIE_PERF_REPO=<path> cargo test --release ref_filter_panel_keys_are_fast -- --ignored --nocapture`,
/// with `SERIE_PERF_TAGS=1` to list the tags too.
#[test]
#[ignore]
fn ref_filter_panel_keys_are_fast() -> TestResult {
    let Some(path) = std::env::var_os("SERIE_PERF_REPO") else {
        return Ok(());
    };
    let query = std::env::var("SERIE_PERF_QUERY").unwrap_or_else(|_| "release".into());
    let mut run = Run::start(Path::new(&path), None, None, None);
    run.size = (106, 54);
    let repository = run.load(false)?;
    let refs = repository.all_refs().len();
    run.app(&repository, None, |s| {
        let started = Instant::now();
        s.press(KeyCode::Char('b'), NONE);
        if std::env::var_os("SERIE_PERF_TAGS").is_some() {
            s.press(KeyCode::Char('t'), super::ref_filter_panel_tests::CTRL);
        }
        s.render();
        println!("refs: {refs}, open: {:?}", started.elapsed());
        let mut times = Vec::new();
        let keys = query
            .chars()
            .map(KeyCode::Char)
            .chain([KeyCode::Backspace, KeyCode::Backspace]);
        for code in keys {
            let started = Instant::now();
            s.press(code, NONE);
            s.render();
            times.push(started.elapsed());
        }
        let max = times.iter().max().unwrap();
        println!("per key: {times:?}");
        println!("max per key: {max:?}");
        println!("matches: {:?}", s.panel().iter().rev().nth(1));
        assert!(max.as_millis() < 16, "{max:?}");
    });
    Ok(())
}

#[test]
fn showing_all_forgets_a_remembered_filter_that_matched_nothing() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let key = dir.path().join(".git");
    let file = dir.path().join("state/serie/ref-filters.toml");
    store(dir.path(), &key).save(&crate::ref_filter::Remembered {
        current: Some(Some(RefSelection::Names(strings(&["refs/heads/gone"])))),
        recent: Vec::new(),
    })?;

    let mut run = Run::start(dir.path(), None, Some(store(dir.path(), &key)), None);
    let repository = run.load(false)?;
    let request = run.app(&repository, None, |s| {
        s.reload_request(KeyCode::Char('B'), SHIFT)
    });
    run.reload(&request)?;
    assert!(fs::read_to_string(&file)?.contains("filtered = false"));

    // The next start shows all without the warning.
    let mut next = Run::start(dir.path(), None, Some(store(dir.path(), &key)), None);
    let repository = next.load(false)?;
    next.app(&repository, None, |s| assert_eq!(s.status_line(), ""));
    Ok(())
}

#[test]
fn reopening_a_pattern_filter_keeps_it_a_pattern() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), Some(strings(&["release-*"])), None, None);
    let repository = run.load(false)?;
    let request = run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        assert!(s.panel_refs().iter().all(|row| row.starts_with("[ ]")));
        assert_eq!(
            s.enter_hint(),
            "Enter: keep showing refs matching release-*"
        );
        s.reload_request(KeyCode::Enter, NONE)
    });
    // A branch created since is taken in.
    crate::test_support::git::GitRepository::new(dir.path())
        .update_ref("refs/heads/release-3", "master");
    let repository = run.reload(&request)?;
    assert_eq!(
        revisions(&repository),
        [
            "refs/heads/release-1",
            "refs/heads/release-2",
            "refs/heads/release-3"
        ]
    );
    Ok(())
}
