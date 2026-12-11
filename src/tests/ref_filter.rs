use std::path::Path;

use ratatui::buffer::Buffer;
use rustc_hash::FxHashSet;

use crate::{
    git::{self, NoMatchingRefs, RefFilter, RefSelection, Repository},
    test_support::git::GitRepository,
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

fn selection(selection: RefSelection) -> Option<RefFilter> {
    Some(RefFilter {
        selection,
        primary_branch: None,
    })
}

fn revisions(repository: &Repository) -> Vec<String> {
    repository.log_revisions().unwrap_or_default().to_vec()
}

#[test]
fn contains_matches_branches_ignoring_case_and_tags_only_when_asked() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let branches = load(
        dir.path(),
        selection(RefSelection::Contains {
            text: "RELEASE".into(),
            tags: false,
        }),
    )?;
    assert_eq!(
        revisions(&branches),
        ["refs/heads/release-1", "refs/heads/release-2"]
    );

    let with_tags = load(
        dir.path(),
        selection(RefSelection::Contains {
            text: "release".into(),
            tags: true,
        }),
    )?;
    assert_eq!(
        revisions(&with_tags),
        [
            "refs/heads/release-1",
            "refs/heads/release-2",
            "refs/tags/rc-release"
        ]
    );

    // Branches created later are included by the next load, whatever their case.
    let git = GitRepository::new(dir.path());
    git.update_ref("refs/heads/release-3", "master");
    git.update_ref("refs/heads/fix/Pre-RELEASE", "master");
    let later = load(
        dir.path(),
        selection(RefSelection::Contains {
            text: "release".into(),
            tags: false,
        }),
    )?;
    assert_eq!(
        revisions(&later),
        [
            "refs/heads/fix/Pre-RELEASE",
            "refs/heads/release-1",
            "refs/heads/release-2",
            "refs/heads/release-3"
        ]
    );
    Ok(())
}

#[test]
fn current_follows_head_and_a_detached_head_loads_its_commit() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let git = GitRepository::new(dir.path());

    let on_wip = load(dir.path(), selection(RefSelection::Current))?;
    assert_eq!(revisions(&on_wip), ["refs/heads/wip"]);
    assert_eq!(subjects(&on_wip), ["c1", "c2", "w1"]);

    git.checkout("release-1");
    let on_release = load(dir.path(), selection(RefSelection::Current))?;
    assert_eq!(revisions(&on_release), ["refs/heads/release-1"]);

    git.checkout("release-2~0");
    let detached = load(dir.path(), selection(RefSelection::Current))?;
    let head = git.rev_parse_head();
    assert_eq!(revisions(&detached), [head]);
    assert_eq!(subjects(&detached), ["c1", "r2"]);
    assert_eq!(detached.filtered_ref_names().map(|n| n.len()), Some(0));
    Ok(())
}

#[test]
fn main_branch_is_origin_head_or_the_first_existing_fallback() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let git = GitRepository::new(dir.path());

    // Only origin/master and master exist: origin/master comes first.
    let repository = load(dir.path(), selection(RefSelection::CurrentAndMain))?;
    assert_eq!(repository.main_branch(), Some("refs/remotes/origin/master"));
    assert_eq!(
        revisions(&repository),
        ["refs/heads/wip", "refs/remotes/origin/master"]
    );

    // origin/HEAD wins over the fallbacks.
    git.update_ref("refs/remotes/origin/release-2", "release-2");
    git.symbolic_ref("refs/remotes/origin/HEAD", "refs/remotes/origin/release-2");
    let repository = load(dir.path(), None)?;
    assert_eq!(
        repository.main_branch(),
        Some("refs/remotes/origin/release-2")
    );
    Ok(())
}

#[test]
fn without_a_main_branch_current_and_main_is_the_current_branch() -> TestResult {
    let dir = tempfile::tempdir()?;
    let git = GitRepository::new(dir.path());
    git.init();
    git.commit("c1", "2024-01-01");
    git.checkout_b("topic");
    git.commit("t1", "2024-01-02");
    git.branch_d("master");

    let repository = load(dir.path(), selection(RefSelection::CurrentAndMain))?;
    assert_eq!(repository.main_branch(), None);
    assert_eq!(revisions(&repository), ["refs/heads/topic"]);
    Ok(())
}
