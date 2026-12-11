use std::{fs, path::Path, process::Command};

use rstest::rstest;

use crate::{
    git::{self, Ref, RefFilter, RefSelection, Repository},
    ref_filter_tests::build_fixture,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn load(path: &Path, mailmap: bool, filter: Option<RefFilter>) -> crate::Result<Repository> {
    Repository::load(
        path,
        git::SortCommit::Chronological,
        None,
        mailmap,
        filter.as_ref(),
    )
}

/// Everything the app shows from a loaded repository: commits in order, refs and HEAD.
fn snapshot(repository: &Repository) -> String {
    let mut refs: Vec<String> = repository
        .all_refs()
        .iter()
        .map(|r| format!("{r:?}"))
        .collect();
    refs.sort();
    let labels: Vec<String> = repository
        .all_commits()
        .iter()
        .map(|c| format!("{:?}", repository.refs(&c.commit_hash)))
        .collect();
    let mut filtered: Option<Vec<&String>> = repository
        .filtered_ref_names()
        .map(|names| names.iter().collect());
    if let Some(names) = &mut filtered {
        names.sort();
    }
    format!(
        "{:#?}\n{refs:#?}\n{labels:#?}\n{:?}\n{filtered:?}",
        repository.all_commits(),
        repository.head(),
    )
}

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(path)
        .env("GIT_AUTHOR_NAME", "Author Name")
        .env("GIT_AUTHOR_EMAIL", "author@example.com")
        .env("GIT_AUTHOR_DATE", "2024-02-01T01:02:03Z")
        .env("GIT_COMMITTER_NAME", "Committer Name")
        .env("GIT_COMMITTER_EMAIL", "committer@example.com")
        .env("GIT_COMMITTER_DATE", "2024-02-01T01:02:03Z")
        .env("GIT_CONFIG_NOSYSTEM", "true")
        .env("HOME", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn release_filter() -> Option<RefFilter> {
    Some(RefFilter {
        selection: RefSelection::Patterns(vec!["release-*".into()]),
        primary_branch: None,
    })
}

#[rstest]
#[case::all_refs(None)]
#[case::filtered(release_filter())]
fn unchanged_repository_loads_the_same(#[case] filter: Option<RefFilter>) -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());

    let repository = load(dir.path(), false, filter.clone())?;

    assert!(repository.is_unchanged());
    assert_eq!(
        snapshot(&repository),
        snapshot(&load(dir.path(), false, filter)?)
    );
    Ok(())
}

#[test]
fn packing_refs_changes_nothing() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), false, None)?;

    git(dir.path(), &["pack-refs", "--all"]);

    assert!(repository.is_unchanged());
    assert_eq!(
        snapshot(&repository),
        snapshot(&load(dir.path(), false, None)?)
    );
    Ok(())
}

#[rstest]
#[case::new_branch(&["branch", "new-branch", "master"])]
#[case::deleted_branch(&["branch", "-D", "release-1"])]
#[case::moved_branch(&["branch", "-f", "release-1", "master"])]
#[case::new_tag(&["tag", "v3.0", "release-1"])]
#[case::new_remote_branch(&["update-ref", "refs/remotes/origin/new", "release-1"])]
#[case::new_commit(&["commit", "--allow-empty", "-m", "new"])]
#[case::detached_head(&["checkout", "--detach"])]
#[case::dropped_stash(&["stash", "drop"])]
fn ref_head_or_stash_changes_need_a_reload(#[case] args: &[&str]) -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), false, None)?;

    git(dir.path(), args);

    assert!(!repository.is_unchanged());
    let reloaded = load(dir.path(), false, None)?;
    assert_ne!(snapshot(&reloaded), snapshot(&repository));
    assert!(reloaded.is_unchanged());
    Ok(())
}

#[test]
fn head_on_another_branch_at_the_same_commit_needs_a_reload() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    git(dir.path(), &["branch", "twin"]);
    let repository = load(dir.path(), false, None)?;

    git(dir.path(), &["checkout", "twin"]);

    assert!(!repository.is_unchanged());
    assert_ne!(
        snapshot(&load(dir.path(), false, None)?),
        snapshot(&repository)
    );
    Ok(())
}

#[test]
fn new_stash_needs_a_reload() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), false, None)?;

    fs::write(dir.path().join("another.txt"), "x")?;
    git(dir.path(), &["stash", "--include-untracked"]);

    assert!(!repository.is_unchanged());
    assert_ne!(
        snapshot(&load(dir.path(), false, None)?),
        snapshot(&repository)
    );
    Ok(())
}

#[test]
fn dropping_an_older_stash_needs_a_reload() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    fs::write(dir.path().join("another.txt"), "x")?;
    git(dir.path(), &["stash", "--include-untracked"]);
    let repository = load(dir.path(), false, None)?;

    // `refs/stash` still points to the newest stash.
    git(dir.path(), &["stash", "drop", "stash@{1}"]);

    assert!(!repository.is_unchanged());
    assert_ne!(
        snapshot(&load(dir.path(), false, None)?),
        snapshot(&repository)
    );
    Ok(())
}

#[test]
fn shallow_file_change_needs_a_reload() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), false, None)?;

    let c2 = git(dir.path(), &["rev-parse", "master"]);
    fs::write(dir.path().join(".git/shallow"), format!("{c2}\n"))?;

    assert!(!repository.is_unchanged());
    assert_ne!(
        snapshot(&load(dir.path(), false, None)?),
        snapshot(&repository)
    );
    Ok(())
}

#[test]
fn grafts_file_change_needs_a_reload() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), false, None)?;

    let c2 = git(dir.path(), &["rev-parse", "master"]);
    fs::write(dir.path().join(".git/info/grafts"), format!("{c2}\n"))?;

    assert!(!repository.is_unchanged());
    assert_ne!(
        snapshot(&load(dir.path(), false, None)?),
        snapshot(&repository)
    );
    Ok(())
}

/// The fixture's stash lists its author through the mailmap, which would show any mailmap change.
fn build_fixture_without_stash(path: &Path) {
    build_fixture(path);
    git(path, &["stash", "drop"]);
}

const MAILMAP: &str = "Mapped Name <mapped@example.com> Author Name <author@example.com>\n";
const OTHER_MAILMAP: &str =
    "Other Mapped Name <other@example.com> Author Name <author@example.com>\n";

fn author_names(repository: &Repository) -> Vec<String> {
    let mut names: Vec<String> = repository
        .all_commits()
        .iter()
        .map(|c| c.author_name.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

#[test]
fn mailmap_file_edit_needs_a_reload_when_the_mailmap_is_used() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture_without_stash(dir.path());
    fs::write(dir.path().join(".mailmap"), MAILMAP)?;
    let repository = load(dir.path(), true, None)?;
    assert!(repository.is_unchanged());

    fs::write(dir.path().join(".mailmap"), OTHER_MAILMAP)?;

    assert!(!repository.is_unchanged());
    let reloaded = load(dir.path(), true, None)?;
    assert_eq!(author_names(&repository), ["Mapped Name"]);
    assert_eq!(author_names(&reloaded), ["Other Mapped Name"]);
    Ok(())
}

#[test]
fn mailmap_file_edit_is_ignored_when_the_mailmap_is_not_used() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture_without_stash(dir.path());
    fs::write(dir.path().join(".mailmap"), MAILMAP)?;
    let repository = load(dir.path(), false, None)?;

    fs::write(dir.path().join(".mailmap"), OTHER_MAILMAP)?;

    assert!(repository.is_unchanged());
    assert_eq!(
        snapshot(&repository),
        snapshot(&load(dir.path(), false, None)?)
    );
    Ok(())
}

#[test]
fn mailmap_file_setting_and_its_file_need_a_reload() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture_without_stash(dir.path());
    let mailmap_file = dir.path().join("people.mailmap");
    fs::write(&mailmap_file, MAILMAP)?;
    let repository = load(dir.path(), true, None)?;

    git(dir.path(), &["config", "mailmap.file", "people.mailmap"]);

    assert!(!repository.is_unchanged());
    let reloaded = load(dir.path(), true, None)?;
    assert_eq!(author_names(&reloaded), ["Mapped Name"]);
    assert!(reloaded.is_unchanged());

    fs::write(&mailmap_file, OTHER_MAILMAP)?;

    assert!(!reloaded.is_unchanged());
    assert_eq!(
        author_names(&load(dir.path(), true, None)?),
        ["Other Mapped Name"]
    );
    Ok(())
}

#[test]
fn relative_mailmap_file_is_read_from_the_top_when_started_in_a_subdirectory() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture_without_stash(dir.path());
    let sub = dir.path().join("sub");
    fs::create_dir(&sub)?;
    let mailmap_file = dir.path().join("people.mailmap");
    fs::write(&mailmap_file, MAILMAP)?;
    git(dir.path(), &["config", "mailmap.file", "people.mailmap"]);
    let repository = load(&sub, true, None)?;
    assert_eq!(author_names(&repository), ["Mapped Name"]);

    fs::write(&mailmap_file, OTHER_MAILMAP)?;

    assert!(!repository.is_unchanged());
    assert_eq!(
        author_names(&load(&sub, true, None)?),
        ["Other Mapped Name"]
    );
    Ok(())
}

#[test]
fn mailmap_blob_setting_needs_a_reload() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture_without_stash(dir.path());
    let mailmap_path = dir.path().join("people.mailmap");
    fs::write(&mailmap_path, MAILMAP)?;
    let blob = git(
        dir.path(),
        &["hash-object", "-w", mailmap_path.to_str().unwrap()],
    );
    fs::remove_file(&mailmap_path)?;
    let repository = load(dir.path(), true, None)?;

    git(dir.path(), &["config", "mailmap.blob", &blob]);

    assert!(!repository.is_unchanged());
    assert_eq!(author_names(&repository), ["Author Name"]);
    assert_eq!(
        author_names(&load(dir.path(), true, None)?),
        ["Mapped Name"]
    );
    Ok(())
}

#[test]
fn commit_detail_reads_the_body() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    git(
        dir.path(),
        &[
            "commit",
            "--allow-empty",
            "-m",
            "subject",
            "-m",
            "line one\nline two",
        ],
    );
    let head = git(dir.path(), &["rev-parse", "HEAD"]);
    let repository = load(dir.path(), false, None)?;

    let (commit, _) = repository.commit_detail(&head.as_str().into());

    assert_eq!(commit.subject, "subject");
    assert_eq!(commit.body, "line one\nline two\n");
    Ok(())
}

#[test]
fn commit_detail_body_matches_git_for_every_commit() -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let repository = load(dir.path(), false, None)?;

    for commit in repository.all_commits() {
        let hash = commit.commit_hash.as_str();
        let expected = git(dir.path(), &["log", "-1", "--format=%b", hash]);
        let (detail, _) = repository.commit_detail(&commit.commit_hash);
        assert_eq!(detail.body.trim_end(), expected, "{}", commit.subject);
    }
    Ok(())
}

#[rstest]
#[case::all_refs(None)]
#[case::filtered(release_filter())]
fn stash_is_a_ref_with_its_message(#[case] filter: Option<RefFilter>) -> TestResult {
    let dir = tempfile::tempdir()?;
    build_fixture(dir.path());
    let stash = git(dir.path(), &["rev-parse", "stash@{0}"]);
    let message = git(dir.path(), &["log", "-1", "--format=%s", "stash@{0}"]);

    let repository = load(dir.path(), false, filter.clone())?;

    let stashes: Vec<&Ref> = repository
        .all_refs()
        .into_iter()
        .filter(|r| matches!(r, Ref::Stash { .. }))
        .collect();
    assert_eq!(
        stashes,
        [&Ref::Stash {
            name: "stash@{0}".into(),
            message: message.clone(),
            target: stash.as_str().into(),
        }]
    );
    // Without a filter the stash is also a commit in the list.
    let listed = repository
        .all_commits()
        .iter()
        .any(|c| c.commit_hash.as_str() == stash && c.subject == message);
    assert_eq!(listed, filter.is_none());
    Ok(())
}

#[test]
fn not_a_repository_is_an_error() -> TestResult {
    let dir = tempfile::tempdir()?;

    let err = load(dir.path(), false, None).unwrap_err();

    assert_eq!(
        err.to_string(),
        format!(
            "not a git repository (or any of the parent directories): {}",
            dir.path().display()
        )
    );
    Ok(())
}
