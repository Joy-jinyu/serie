use std::{path::Path, process::Command};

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
