//! The ref filter panel driven through `App` with real key events, and the turns of the loop in
//! `main` around it: applying, reloading, remembering.

use std::path::{Path, PathBuf};

use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use super::{
    refs_list_tests::{with_app_setup, AppSetup, Session, TestResult},
    RefreshRequest, Ret,
};
use crate::{
    color::ColorTheme,
    git::{self, Repository},
    ref_filter::{FilterSession, Store},
    ref_filter_tests::build_fixture,
    test_support::git::GitRepository,
};

pub(super) const NONE: KeyModifiers = KeyModifiers::NONE;
pub(super) const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
pub(super) const CTRL: KeyModifiers = KeyModifiers::CONTROL;

/// The loop in `main`: a filter session over one repository, run app by app.
pub(super) struct Run {
    pub(super) dir: PathBuf,
    pub(super) session: FilterSession,
    pub(super) warnings: Vec<String>,
    pub(super) size: (u16, u16),
}

impl Run {
    pub(super) fn start(
        dir: &Path,
        args_refs: Option<Vec<String>>,
        store: Option<Store>,
        config_refs: Option<Vec<String>>,
    ) -> Self {
        let (session, warning) = FilterSession::start(args_refs, store, config_refs, None);
        Self {
            dir: dir.to_path_buf(),
            session,
            warnings: warning.into_iter().collect(),
            size: (100, 40),
        }
    }

    /// Loads like `main`; `in_app` once the first app ran.
    pub(super) fn load(&mut self, in_app: bool) -> crate::Result<Repository> {
        let dir = self.dir.clone();
        self.session.load(in_app, &mut self.warnings, |filter| {
            Repository::load(&dir, git::SortCommit::Chronological, None, false, filter)
        })
    }

    pub(super) fn app<R>(
        &mut self,
        repository: &Repository,
        request: Option<RefreshRequest>,
        f: impl FnOnce(&mut Session) -> R,
    ) -> R {
        let setup = AppSetup {
            saved_filters: self.session.saved(),
            size: self.size,
            warnings: std::mem::take(&mut self.warnings),
            ..AppSetup::default()
        };
        with_app_setup(repository, request, setup, f)
    }

    /// What `main` does with the request an app ended with, then the next load.
    pub(super) fn reload(&mut self, request: &RefreshRequest) -> crate::Result<Repository> {
        self.warnings
            .extend(self.session.change(request.ref_filter.clone()));
        self.load(true)
    }
}

pub(super) fn store(dir: &Path, repo: &Path) -> Store {
    Store::new(dir.join("state/serie/ref-filters.toml"), repo)
}

pub(super) fn revisions(repository: &Repository) -> Vec<String> {
    repository.log_revisions().unwrap_or_default().to_vec()
}

pub(super) fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

impl Session<'_, '_> {
    /// Rows inside the panel border, trimmed, or nothing when it is closed.
    pub(super) fn panel(&mut self) -> Vec<String> {
        let lines = self.render();
        let Some(top) = lines.iter().position(|line| line.contains("┌ Ref filter")) else {
            return Vec::new();
        };
        let chars: Vec<char> = lines[top].chars().collect();
        let left = chars.iter().position(|&c| c == '┌').unwrap();
        let right = chars.iter().position(|&c| c == '┐').unwrap();
        lines[top + 1..]
            .iter()
            .take_while(|line| !line.contains('└'))
            .map(|line| {
                let row: String = line.chars().skip(left + 1).take(right - left - 1).collect();
                row.trim().to_string()
            })
            .collect()
    }

    /// The ref rows of the panel list.
    pub(super) fn panel_refs(&mut self) -> Vec<String> {
        self.panel()
            .into_iter()
            .filter(|row| row.starts_with("[ ]") || row.starts_with("[x]"))
            .collect()
    }

    /// The bottom line of the panel.
    pub(super) fn enter_hint(&mut self) -> String {
        self.panel().last().cloned().unwrap_or_default()
    }

    /// Rendered text of the highlighted commit list row.
    pub(super) fn selected_commit_row(&mut self) -> String {
        let lines = self.render();
        let buffer = self.terminal.backend().buffer();
        let selected_bg = ColorTheme::default().list_selected_bg;
        let y = (0..buffer.area.height)
            .find(|&y| buffer[(buffer.area.width - 1, y)].bg == selected_bg)
            .expect("a selected row");
        lines[y as usize].clone()
    }

    pub(super) fn reload_request(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> RefreshRequest {
        match self.press(code, modifiers) {
            Some(Ret::Refresh(request)) => request,
            _ => panic!("expected a reload, panel: {:#?}", self.panel()),
        }
    }
}

#[test]
fn b_opens_a_centered_panel_with_the_input_and_esc_changes_nothing() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    run.app(&repository, None, |s| {
        assert!(s.panel().is_empty());
        assert!(s.press(KeyCode::Char('b'), NONE).is_none());
        let lines = s.render();
        let top = lines
            .iter()
            .find(|line| line.contains("┌ Ref filter"))
            .unwrap();
        let chars: Vec<char> = top.chars().collect();
        let left = chars.iter().position(|&c| c == '┌').unwrap();
        let right = chars.len() - chars.iter().position(|&c| c == '┐').unwrap() - 1;
        assert!(left.abs_diff(right) <= 1, "left {left}, right {right}");
        assert_eq!(s.panel()[0], ">");

        // Keys bound elsewhere are typed, then Esc closes without a reload.
        s.type_text("jkq");
        assert_eq!(s.panel()[0], "> jkq");
        assert!(s.press(KeyCode::Esc, NONE).is_none());
        assert!(s.panel().is_empty());
        assert_eq!(s.status_line(), "");
    });
    assert_eq!(repository.log_revisions(), None);
    Ok(())
}

#[test]
fn the_panel_fits_a_narrow_terminal() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    for size in [(40, 24), (24, 10), (8, 6)] {
        let mut run = Run::start(dir.path(), None, None, None);
        run.size = size;
        let repository = run.load(false)?;
        run.app(&repository, None, |s| {
            s.press(KeyCode::Char('b'), NONE);
            s.type_text("release");
            let lines = s.render();
            // The whole border is on screen: its corners and both sides of every row.
            let top = lines.iter().position(|line| line.contains('┌')).unwrap();
            let bottom = lines.iter().position(|line| line.contains('└')).unwrap();
            let top_row: Vec<char> = lines[top].chars().collect();
            let left = top_row.iter().position(|&c| c == '┌').unwrap();
            let right = top_row
                .iter()
                .position(|&c| c == '┐')
                .expect("right corner");
            assert!(lines[bottom].contains('┘'), "{lines:#?}");
            for line in &lines[top + 1..bottom] {
                let row: Vec<char> = line.chars().collect();
                assert_eq!((row[left], row[right]), ('│', '│'), "{lines:#?}");
            }
            if size.0 >= 40 {
                assert!(s.panel()[0].starts_with("> release"));
            }
        });
    }
    Ok(())
}

#[test]
fn typing_lists_matches_ignoring_case_and_backspace_deletes() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        // Local branches first, the current one first of all and marked, then remote ones.
        assert_eq!(
            s.panel_refs(),
            strings(&[
                "[ ] * wip",
                "[ ]   feature",
                "[ ]   master",
                "[ ]   release-1",
                "[ ]   release-2",
                "[ ]   origin/master",
            ])
        );
        s.type_text("MAS");
        assert_eq!(
            s.panel_refs(),
            strings(&["[ ]   master", "[ ]   origin/master"])
        );
        s.type_text("x");
        assert!(s.panel_refs().is_empty());
        assert!(s.panel().contains(&"No matching refs".to_string()));
        s.press(KeyCode::Backspace, NONE);
        assert_eq!(s.panel()[0], "> MAS");
        assert_eq!(s.panel_refs().len(), 2);
    });
    Ok(())
}

#[test]
fn ctrl_t_lists_tags_too_and_says_so() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        s.type_text("release");
        let footer = |s: &mut Session| s.panel().iter().rev().nth(1).cloned().unwrap();
        assert_eq!(footer(s), "2 of 6 branches  Tags hidden (Ctrl-t)");
        assert_eq!(
            s.panel_refs(),
            strings(&["[ ]   release-1", "[ ]   release-2"])
        );

        s.press(KeyCode::Char('t'), CTRL);
        assert_eq!(footer(s), "3 of 6 branches and 4 tags  Tags shown (Ctrl-t)");
        assert_eq!(
            s.panel_refs(),
            strings(&[
                "[ ]   release-1",
                "[ ]   release-2",
                "[ ]   rc-release (tag)"
            ])
        );
        assert_eq!(
            s.enter_hint(),
            "Enter: show refs containing \"release\" (3 now, new ones too)"
        );
    });
    Ok(())
}

#[test]
fn presets_sit_above_the_list_and_arrows_move_through_both() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        let panel = s.panel();
        assert_eq!(
            panel[..7],
            strings(&[
                ">",
                &"─".repeat(panel[1].chars().count()),
                "All branches",
                "Current branch (wip)",
                "Current branch + main (origin/master)",
                &"─".repeat(panel[1].chars().count()),
                "[ ] * wip",
            ])
        );
        assert_eq!(s.enter_hint(), "Enter: show all branches");
        s.press(KeyCode::Down, NONE);
        assert_eq!(s.enter_hint(), "Enter: show only the current branch (wip)");
        s.press(KeyCode::Char('n'), CTRL);
        assert_eq!(
            s.enter_hint(),
            "Enter: show the current branch and origin/master"
        );
        s.press(KeyCode::Char('n'), CTRL);
        assert_eq!(s.enter_hint(), "Enter: show only wip");
        s.press(KeyCode::Down, NONE);
        assert_eq!(s.enter_hint(), "Enter: show only feature");
        s.press(KeyCode::Char('p'), CTRL);
        s.press(KeyCode::Up, NONE);
        assert_eq!(
            s.enter_hint(),
            "Enter: show the current branch and origin/master"
        );
    });
    Ok(())
}

#[test]
fn a_detached_head_is_the_current_commit_and_no_main_hides_its_preset() -> TestResult {
    let dir = tempfile::tempdir()?;
    let git = GitRepository::new(dir.path());
    git.init();
    git.commit("c1", "2024-01-01");
    git.checkout_b("topic");
    git.commit("t1", "2024-01-02");
    git.branch_d("master");
    git.checkout("topic~0");
    let head = git.rev_parse_head();
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    let request = run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        let presets: Vec<String> = s.panel()[2..4].to_vec();
        assert_eq!(
            presets,
            strings(&[
                "All branches",
                &format!("Current branch (detached at {})", &head[..7])
            ])
        );
        assert!(s.panel().iter().all(|row| !row.contains("+ main")));
        s.press(KeyCode::Down, NONE);
        s.reload_request(KeyCode::Enter, NONE)
    });
    let repository = run.reload(&request)?;
    assert_eq!(revisions(&repository), [head]);
    run.app(&repository, Some(request), |s| {
        assert_eq!(s.status_line(), "filter: current branch (HEAD commit)");
    });
    Ok(())
}

#[test]
fn checked_branches_win_in_the_list_and_a_preset_row_wins_over_them() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    let request = run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        s.type_text("release");
        s.press(KeyCode::Char(' '), NONE); // release-1
        assert_eq!(s.enter_hint(), "Enter: show only release-1");
        // Checks stay while the text changes.
        for _ in 0.."release".len() {
            s.press(KeyCode::Backspace, NONE);
        }
        s.type_text("feat");
        s.press(KeyCode::Char(' '), NONE);
        assert_eq!(s.panel_refs(), strings(&["[x]   feature"]));
        // In the list the checks win over the text and the row; on a preset row the preset does.
        assert_eq!(s.enter_hint(), "Enter: show only the 2 checked branches");
        s.press(KeyCode::Up, NONE);
        assert_eq!(
            s.enter_hint(),
            "Enter: show the current branch and origin/master"
        );
        s.press(KeyCode::Down, NONE);
        assert_eq!(s.enter_hint(), "Enter: show only the 2 checked branches");
        s.reload_request(KeyCode::Enter, NONE)
    });
    let repository = run.reload(&request)?;
    assert_eq!(
        revisions(&repository),
        ["refs/heads/feature", "refs/heads/release-1"]
    );
    run.app(&repository, Some(request), |s| {
        assert!(s.panel().is_empty());
        assert_eq!(s.status_line(), "filter: feature, release-1 (2 branches)");
        // Reopening starts from the applied checks.
        s.press(KeyCode::Char('b'), NONE);
        let checked: Vec<String> = s
            .panel_refs()
            .into_iter()
            .filter(|row| row.starts_with("[x]"))
            .collect();
        assert_eq!(checked, strings(&["[x]   feature", "[x]   release-1"]));
        // The checks do not hide the presets: the row above the list is now the recent filter.
        s.press(KeyCode::Up, NONE);
        assert_eq!(s.enter_hint(), "Enter: show feature, release-1");
        s.press(KeyCode::Up, NONE);
        assert_eq!(
            s.enter_hint(),
            "Enter: show the current branch and origin/master"
        );
    });
    Ok(())
}

#[test]
fn typed_text_applies_as_a_pattern_that_takes_in_new_branches() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    let request = run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        s.type_text("Release");
        assert_eq!(
            s.enter_hint(),
            "Enter: show branches containing \"Release\" (2 now, new ones too)"
        );
        s.reload_request(KeyCode::Enter, NONE)
    });
    let repository = run.reload(&request)?;
    assert_eq!(
        revisions(&repository),
        ["refs/heads/release-1", "refs/heads/release-2"]
    );
    let request = run.app(&repository, Some(request), |s| {
        assert_eq!(
            s.status_line(),
            "filter: branches containing \"Release\" (2 branches)"
        );
        s.press(KeyCode::Char('b'), NONE);
        assert_eq!(s.panel()[0], "> Release");
        s.press(KeyCode::Esc, NONE);
        s.reload_request(KeyCode::Char('R'), SHIFT)
    });

    // Shift-R keeps the filter, and takes in a branch created since.
    GitRepository::new(dir.path()).update_ref("refs/heads/release-3", "feature");
    let repository = run.reload(&request)?;
    assert_eq!(
        revisions(&repository),
        [
            "refs/heads/release-1",
            "refs/heads/release-2",
            "refs/heads/release-3"
        ]
    );
    run.app(&repository, Some(request), |s| {
        assert_eq!(
            s.status_line(),
            "filter: branches containing \"Release\" (3 branches)"
        );
    });
    Ok(())
}

#[test]
fn enter_on_a_branch_row_shows_only_it_and_keeps_the_nearest_commit() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    let request = run.app(&repository, None, |s| {
        // Select r1 (2024-01-04), which feature does not reach.
        while !s.selected_commit_row().contains(" r1") {
            s.press(KeyCode::Char('j'), NONE);
        }
        s.press(KeyCode::Char('b'), NONE);
        for _ in 0..4 {
            s.press(KeyCode::Down, NONE); // past three presets, onto wip, then feature
        }
        assert_eq!(s.enter_hint(), "Enter: show only feature");
        s.reload_request(KeyCode::Enter, NONE)
    });
    let repository = run.reload(&request)?;
    assert_eq!(revisions(&repository), ["refs/heads/feature"]);
    run.app(&repository, Some(request), |s| {
        assert_eq!(s.status_line(), "filter: feature (1 branch)");
        // f1 (2024-01-02) is the newest listed commit not newer than r1.
        assert!(
            s.selected_commit_row().contains(" f1"),
            "{}",
            s.selected_commit_row()
        );
    });
    Ok(())
}

#[test]
fn the_current_and_main_preset_and_shift_b_back_to_all() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    let request = run.app(&repository, None, |s| {
        // The selected commit stays selected when it is still listed.
        s.press(KeyCode::Char('j'), NONE);
        while !s.selected_commit_row().contains(" c2") {
            s.press(KeyCode::Char('j'), NONE);
        }
        s.press(KeyCode::Char('b'), NONE);
        s.press(KeyCode::Down, NONE);
        s.press(KeyCode::Down, NONE);
        s.reload_request(KeyCode::Enter, NONE)
    });
    let repository = run.reload(&request)?;
    assert_eq!(
        revisions(&repository),
        ["refs/heads/wip", "refs/remotes/origin/master"]
    );
    let request = run.app(&repository, Some(request), |s| {
        assert_eq!(
            s.status_line(),
            "filter: current branch + main (2 branches)"
        );
        assert!(s.selected_commit_row().contains(" c2"));
        // Reopening puts the cursor back on the applied preset.
        s.press(KeyCode::Char('b'), NONE);
        assert_eq!(
            s.enter_hint(),
            "Enter: show the current branch and origin/master"
        );
        s.press(KeyCode::Esc, NONE);
        s.reload_request(KeyCode::Char('B'), SHIFT)
    });
    let repository = run.reload(&request)?;
    assert_eq!(repository.log_revisions(), None);
    run.app(&repository, Some(request), |s| {
        assert_eq!(s.status_line(), "");
        // Nothing to clear now.
        assert!(s.press(KeyCode::Char('B'), SHIFT).is_none());
        assert_eq!(s.status_line(), "No ref filter is applied");
    });
    Ok(())
}

#[test]
fn enter_with_nothing_matching_warns_and_keeps_the_panel_open() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        s.type_text("nope");
        assert_eq!(s.enter_hint(), "Enter: nothing contains \"nope\"");
        assert!(s.press(KeyCode::Enter, NONE).is_none());
        assert_eq!(s.panel()[0], "> nope");
        assert_eq!(
            s.status_line(),
            "Nothing to apply: nothing contains \"nope\""
        );
        // All branches with no filter applied just closes.
        for _ in 0.."nope".len() {
            s.press(KeyCode::Backspace, NONE);
        }
        s.press(KeyCode::Up, NONE);
        s.press(KeyCode::Up, NONE);
        s.press(KeyCode::Up, NONE);
        assert_eq!(s.enter_hint(), "Enter: show all branches");
        assert!(s.press(KeyCode::Enter, NONE).is_none());
        assert!(s.panel().is_empty());
    });
    Ok(())
}

#[test]
fn a_long_description_is_shortened_so_the_count_stays_on_the_status_line() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let git = GitRepository::new(dir.path());
    let long_a = "topic/a-very-long-branch-name-for-the-status-line-one";
    let long_b = "topic/a-very-long-branch-name-for-the-status-line-two";
    git.update_ref(&format!("refs/heads/{long_a}"), "release-1");
    git.update_ref(&format!("refs/heads/{long_b}"), "release-2");
    let mut run = Run::start(dir.path(), None, None, None);
    let repository = run.load(false)?;

    let request = run.app(&repository, None, |s| {
        s.press(KeyCode::Char('b'), NONE);
        s.type_text("status-line");
        s.press(KeyCode::Char(' '), NONE);
        s.press(KeyCode::Down, NONE);
        s.press(KeyCode::Char(' '), NONE);
        s.reload_request(KeyCode::Enter, NONE)
    });
    let repository = run.reload(&request)?;
    run.app(&repository, Some(request), |s| {
        let status = s.status_line();
        assert!(status.starts_with("filter: topic/a-very-long"), "{status}");
        assert!(status.ends_with("… (2 branches)"), "{status}");
        assert!(status.chars().count() <= 96, "{status}");
    });
    Ok(())
}
