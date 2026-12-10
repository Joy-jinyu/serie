use std::{
    hash::Hash,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

use jiff::{fmt::temporal::Pieces, tz::TimeZone, ZonedDateTime};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::Result;

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommitHash(String);

impl CommitHash {
    pub fn as_short_hash(&self) -> &str {
        &self.0[0..7]
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for CommitHash {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

#[derive(Debug, Default, Clone)]
pub struct Commit {
    pub commit_hash: CommitHash,
    pub author_name: String,
    pub author_email: String,
    pub author_date: ZonedDateTime,
    pub committer_name: String,
    pub committer_email: String,
    pub committer_date: ZonedDateTime,
    pub subject: String,
    /// Empty in the loaded commits. [`Repository::commit_detail`] reads it.
    pub body: String,
    pub parent_commit_hashes: Vec<CommitHash>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ref {
    Tag {
        name: String,
        target: CommitHash,
    },
    Branch {
        name: String,
        target: CommitHash,
    },
    RemoteBranch {
        name: String,
        target: CommitHash,
    },
    Stash {
        name: String,
        message: String,
        target: CommitHash,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefKind {
    Branch,
    RemoteBranch,
    Tag,
    Stash,
}

pub type RefKey<'a> = (RefKind, &'a str);

impl Ref {
    pub fn kind(&self) -> RefKind {
        match self {
            Ref::Branch { .. } => RefKind::Branch,
            Ref::RemoteBranch { .. } => RefKind::RemoteBranch,
            Ref::Tag { .. } => RefKind::Tag,
            Ref::Stash { .. } => RefKind::Stash,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Ref::Tag { name, .. } => name,
            Ref::Branch { name, .. } => name,
            Ref::RemoteBranch { name, .. } => name,
            Ref::Stash { name, .. } => name,
        }
    }

    pub fn target(&self) -> &CommitHash {
        match self {
            Ref::Tag { target, .. } => target,
            Ref::Branch { target, .. } => target,
            Ref::RemoteBranch { target, .. } => target,
            Ref::Stash { target, .. } => target,
        }
    }

    /// Full name such as `refs/heads/master`, or `None` for a stash.
    pub fn full_name(&self) -> Option<String> {
        full_ref_name(self.kind(), self.name())
    }
}

/// Full name of a branch, remote branch or tag from its short name. Stashes have none.
pub fn full_ref_name(kind: RefKind, name: &str) -> Option<String> {
    let prefix = match kind {
        RefKind::Branch => "refs/heads/",
        RefKind::RemoteBranch => "refs/remotes/",
        RefKind::Tag => "refs/tags/",
        RefKind::Stash => return None,
    };
    Some(format!("{prefix}{name}"))
}

/// Which refs to load commits from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefSelection {
    /// Glob patterns (`*`, `?`) matched against short names such as `origin/release-*`.
    Patterns(Vec<String>),
    /// Full ref names such as `refs/heads/master`.
    Names(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefFilter {
    pub selection: RefSelection,
    /// Always loaded and labelled too, when the local branch exists.
    pub primary_branch: Option<String>,
}

/// Returned by [`Repository::load`] when a ref filter selects no existing ref.
pub struct NoMatchingRefs;

impl std::fmt::Display for NoMatchingRefs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no refs match the ref filter")
    }
}

// `main` prints errors with `Debug`, so show the message there too.
impl std::fmt::Debug for NoMatchingRefs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for NoMatchingRefs {}

#[derive(Debug)]
struct AppliedRefFilter {
    /// Full names the filter selected, without the primary branch.
    selected: FxHashSet<String>,
    /// Full names passed to `git log` and shown as labels: `selected` plus the primary branch.
    shown: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Head {
    Branch { name: String },
    Detached { target: CommitHash },
    None,
}

#[derive(Debug, Clone, Copy)]
pub enum SortCommit {
    Chronological,
    Topological,
}

type CommitMap = FxHashMap<CommitHash, Commit>;
type ChildrenMap = FxHashMap<CommitHash, Vec<CommitHash>>;

type RefMap = FxHashMap<CommitHash, Vec<Ref>>;

#[derive(Debug)]
pub struct Repository {
    path: PathBuf,
    commit_map: CommitMap,

    children_map: ChildrenMap,

    ref_map: RefMap,
    head: Head,
    // to preserve order of the original commits from `git log`, we store the commit hashes
    commit_hashes: Vec<CommitHash>,
    ref_filter: Option<AppliedRefFilter>,
}

impl Repository {
    pub fn load(
        path: &Path,
        sort: SortCommit,
        max_count: Option<usize>,
        mailmap: bool,
        ref_filter: Option<&RefFilter>,
    ) -> Result<Self> {
        check_git_repository(path)?;

        let (mut ref_map, head) = load_refs(path);

        let applied_filter = ref_filter
            .map(|filter| apply_ref_filter(&ref_map, filter))
            .transpose()?;

        let commits = match &applied_filter {
            None => {
                let stashes = load_all_stashes(path, mailmap);
                let revisions = LogRevisions::All {
                    head: &head,
                    stashes: &stashes,
                };
                let commits = load_all_commits(path, sort, revisions, max_count, mailmap);
                merge_stashes_to_commits(commits, stashes)
            }
            Some(filter) => {
                let revisions = LogRevisions::Refs(&filter.shown);
                load_all_commits(path, sort, revisions, max_count, mailmap)
            }
        };
        if commits.is_empty() {
            // e.g. only tags pointing to a tree were selected
            if applied_filter.is_some() {
                return Err(NoMatchingRefs.into());
            }
            return Err("no commits in the repository".into());
        }

        let commit_hashes = commits.iter().map(|c| c.commit_hash.clone()).collect();

        let children_map = build_children_map(&commits);
        let commit_map = to_commit_map(commits);

        let stash_ref_map = load_stashes_as_refs(path);
        merge_ref_maps(&mut ref_map, stash_ref_map);

        let mut repository = Self::new(
            path.to_path_buf(),
            commit_map,
            children_map,
            ref_map,
            head,
            commit_hashes,
        );
        repository.ref_filter = applied_filter;
        Ok(repository)
    }

    pub fn new(
        path: PathBuf,
        commit_map: CommitMap,
        children_map: ChildrenMap,
        ref_map: RefMap,
        head: Head,
        commit_hashes: Vec<CommitHash>,
    ) -> Self {
        Self {
            path,
            commit_map,
            children_map,
            ref_map,
            head,
            commit_hashes,
            ref_filter: None,
        }
    }

    pub fn commit(&self, commit_hash: &CommitHash) -> Option<&Commit> {
        self.commit_map.get(commit_hash)
    }

    pub fn all_commits(&self) -> Vec<&Commit> {
        self.commit_hashes
            .iter()
            .filter_map(|hash| self.commit(hash))
            .collect()
    }

    pub fn children_hash(&self, commit_hash: &CommitHash) -> &[CommitHash] {
        self.children_map
            .get(commit_hash)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Refs labelled on the commit. With a ref filter, only the filtered refs and the primary branch.
    pub fn refs(&self, commit_hash: &CommitHash) -> Vec<&Ref> {
        self.ref_map
            .get(commit_hash)
            .map(|refs| {
                refs.iter()
                    .filter(|r| self.is_ref_shown(r))
                    .collect::<Vec<&Ref>>()
            })
            .unwrap_or_default()
    }

    /// Every ref in the repository, whether filtered out or not.
    pub fn all_refs(&self) -> Vec<&Ref> {
        self.ref_map.values().flatten().collect()
    }

    /// Full names selected by the applied ref filter, without the primary branch.
    pub fn filtered_ref_names(&self) -> Option<&FxHashSet<String>> {
        self.ref_filter.as_ref().map(|filter| &filter.selected)
    }

    fn is_ref_shown(&self, r: &Ref) -> bool {
        let Some(filter) = &self.ref_filter else {
            return true;
        };
        r.full_name()
            .is_some_and(|full_name| filter.shown.contains(&full_name))
    }

    pub fn head(&self) -> &Head {
        &self.head
    }

    /// The commit with its body, and its changed files.
    pub fn commit_detail(&self, commit_hash: &CommitHash) -> (Commit, Vec<FileChange>) {
        let mut commit = self.commit(commit_hash).unwrap().clone();
        let (body, changes) = thread::scope(|s| {
            let body = s.spawn(|| load_commit_body(&self.path, commit_hash));
            let changes = if commit.parent_commit_hashes.is_empty() {
                get_initial_commit_additions(&self.path, commit_hash)
            } else {
                get_diff_summary(&self.path, commit_hash)
            };
            (join(body), changes)
        });
        commit.body = body;
        (commit, changes)
    }
}

fn check_git_repository(path: &Path) -> Result<()> {
    let output = Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree", "--is-bare-repository"])
        .current_dir(path)
        .output()
        .map_err(|err| format!("failed to run git in {}: {err}", path.display()))?;

    // On success, rev-parse prints one `true` or `false` line per flag.
    // Either `true` is enough since we accept work tree and bare repository paths.
    // https://github.com/git/git/blob/v2.54.0/builtin/rev-parse.c#L1070-L1079
    if output.status.success()
        && output
            .stdout
            .split(|&byte| byte == b'\n')
            .any(|line| line == b"true")
    {
        Ok(())
    } else {
        Err(format!(
            "not a git repository (or any of the parent directories): {}",
            path.display()
        )
        .into())
    }
}

fn apply_ref_filter(ref_map: &RefMap, filter: &RefFilter) -> Result<AppliedRefFilter> {
    let candidates = ref_map
        .values()
        .flatten()
        .filter_map(|r| r.full_name().map(|full_name| (r, full_name)));
    let selected: FxHashSet<String> = match &filter.selection {
        RefSelection::Patterns(patterns) => candidates
            .filter(|(r, _)| patterns.iter().any(|pattern| glob_match(pattern, r.name())))
            .map(|(_, full_name)| full_name)
            .collect(),
        RefSelection::Names(names) => candidates
            .map(|(_, full_name)| full_name)
            .filter(|full_name| names.contains(full_name))
            .collect(),
    };

    if selected.is_empty() {
        return Err(NoMatchingRefs.into());
    }

    let primary = filter.primary_branch.as_deref().and_then(|branch| {
        ref_map
            .values()
            .flatten()
            .any(|r| matches!(r, Ref::Branch { name, .. } if name == branch))
            .then(|| full_ref_name(RefKind::Branch, branch))
            .flatten()
    });

    let mut shown: Vec<String> = selected.iter().cloned().chain(primary).collect();
    shown.sort();
    shown.dedup();

    Ok(AppliedRefFilter { selected, shown })
}

/// Matches `*` (any characters, `/` included) and `?` (one character); everything else literally.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    // Position after the last `*` and the text position it is currently matched up to.
    let mut backtrack: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                backtrack = Some((p + 1, t));
                p += 1;
            }
            Some(&c) if c == '?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => match backtrack {
                Some((star_p, star_t)) => {
                    backtrack = Some((star_p, star_t + 1));
                    p = star_p;
                    t = star_t + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

enum LogRevisions<'a> {
    /// Every branch, remote branch and tag, plus the stash bases and HEAD.
    All {
        head: &'a Head,
        stashes: &'a [Commit],
    },
    /// Only these full ref names.
    Refs(&'a [String]),
}

fn load_all_commits(
    path: &Path,
    sort: SortCommit,
    revisions: LogRevisions,
    max_count: Option<usize>,
    mailmap: bool,
) -> Vec<Commit> {
    let mut cmd = Command::new("git");
    cmd.arg("log");

    cmd.arg(match sort {
        SortCommit::Chronological => "--date-order",
        SortCommit::Topological => "--topo-order",
    })
    .arg(format!("--pretty={}", load_commits_format(mailmap)))
    .arg("--date=iso-strict")
    .arg("-z"); // use NUL as a delimiter

    if let LogRevisions::All { head, stashes } = revisions {
        // exclude stashes and other refs
        cmd.arg("--branches").arg("--remotes").arg("--tags");

        // commits that are reachable from the stashes
        stashes.iter().for_each(|stash| {
            cmd.arg(stash.parent_commit_hashes[0].as_str());
        });

        if !matches!(head, Head::None) {
            cmd.arg("HEAD");
        }
    }

    if let Some(n) = max_count {
        cmd.arg("--max-count").arg(n.to_string());
    }

    if let LogRevisions::Refs(names) = revisions {
        // `--` keeps a ref name from being read as a path
        cmd.args(names).arg("--");
    }

    cmd.current_dir(path).stdout(Stdio::piped());

    let mut process = cmd.spawn().unwrap();

    let stdout = process.stdout.take().expect("failed to open stdout");

    let reader = BufReader::new(stdout);

    let mut commits = Vec::new();

    for bytes in reader.split(b'\0') {
        let bytes = bytes.unwrap();
        let s = String::from_utf8_lossy(&bytes);

        let parts: Vec<&str> = s.split('\x1f').collect();
        if parts.len() != COMMIT_FIELDS {
            panic!("unexpected number of parts: {} [{}]", parts.len(), s);
        }

        commits.push(parse_commit(&parts));
    }

    process.wait().unwrap();

    commits
}

fn load_all_stashes(path: &Path, mailmap: bool) -> Vec<Commit> {
    let mut cmd = Command::new("git")
        .arg("stash")
        .arg("list")
        .arg(format!("--pretty={}", load_commits_format(mailmap)))
        .arg("--date=iso-strict")
        .arg("-z") // use NUL as a delimiter
        .current_dir(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let stdout = cmd.stdout.take().expect("failed to open stdout");

    let reader = BufReader::new(stdout);

    let mut commits = Vec::new();

    for bytes in reader.split(b'\0') {
        let bytes = bytes.unwrap();
        let s = String::from_utf8_lossy(&bytes);

        let parts: Vec<&str> = s.split('\x1f').collect();
        if parts.len() != COMMIT_FIELDS {
            panic!("unexpected number of parts: {} [{}]", parts.len(), s);
        }

        commits.push(parse_commit(&parts));
    }

    cmd.wait().unwrap();

    commits
}

/// Number of fields in [`load_commits_format`].
const COMMIT_FIELDS: usize = 9;

/// The body is left out: it is a large part of the output and only the commit detail shows it.
fn load_commits_format(mailmap: bool) -> String {
    // The uppercase name/email placeholders (`%aN`, `%aE`, `%cN`, `%cE`) resolve
    // identities through the repository's .mailmap, while the lowercase variants
    // use the raw values recorded in each commit.
    let format = if mailmap {
        ["%H", "%aN", "%aE", "%ad", "%cN", "%cE", "%cd", "%s", "%P"]
    } else {
        ["%H", "%an", "%ae", "%ad", "%cn", "%ce", "%cd", "%s", "%P"]
    };
    format.join("%x1f") // use Unit Separator as a delimiter
}

fn parse_commit(parts: &[&str]) -> Commit {
    Commit {
        commit_hash: parts[0].into(),
        author_name: parts[1].into(),
        author_email: parts[2].into(),
        author_date: parse_iso_date(parts[3]),
        committer_name: parts[4].into(),
        committer_email: parts[5].into(),
        committer_date: parse_iso_date(parts[6]),
        subject: parts[7].into(),
        body: String::new(),
        parent_commit_hashes: parse_parent_commit_hashes(parts[8]),
    }
}

fn load_commit_body(path: &Path, commit_hash: &CommitHash) -> String {
    let output = git_stdout(
        path,
        &[
            "log",
            "-1",
            "--no-walk",
            "-z",
            "--format=%b",
            commit_hash.as_str(),
            "--",
        ],
    )
    .unwrap();
    let body = output.strip_suffix(b"\0").unwrap_or(&output);
    String::from_utf8_lossy(body).into_owned()
}

fn git_command(path: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(path);
    cmd
}

/// Standard output of a git command; its exit status and standard error are ignored.
fn git_stdout(path: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    git_command(path)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .map(|output| output.stdout)
}

fn join<T>(handle: thread::ScopedJoinHandle<'_, T>) -> T {
    handle
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn parse_iso_date(s: &str) -> ZonedDateTime {
    let pieces = Pieces::parse(s).unwrap();
    let offset = pieces.to_numeric_offset().unwrap();
    pieces
        .date()
        .to_datetime(pieces.time().unwrap())
        .to_zoned_datetime(TimeZone::fixed(offset))
        .unwrap()
}

fn parse_parent_commit_hashes(s: &str) -> Vec<CommitHash> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(' ').map(|s| s.into()).collect()
}

fn build_children_map(commits: &[Commit]) -> ChildrenMap {
    let mut children_map = ChildrenMap::default();
    for commit in commits {
        let hash = &commit.commit_hash;
        for parent_hash in &commit.parent_commit_hashes {
            children_map
                .entry(parent_hash.clone())
                .or_default()
                .push(hash.clone());
        }
    }

    children_map
}

fn to_commit_map(commits: Vec<Commit>) -> CommitMap {
    commits
        .into_iter()
        .map(|commit| (commit.commit_hash.clone(), commit))
        .collect()
}

fn merge_stashes_to_commits(commits: Vec<Commit>, stashes: Vec<Commit>) -> Vec<Commit> {
    // Stash commit has multiple parent commits, but the first parent commit is the commit that the stash was created from.
    // If the first parent commit is not found, the stash commit is ignored.
    let mut ret = Vec::new();
    let mut statsh_map: FxHashMap<CommitHash, Vec<Commit>> =
        stashes
            .into_iter()
            .fold(FxHashMap::default(), |mut acc, commit| {
                let parent = commit.parent_commit_hashes[0].clone();
                acc.entry(parent).or_default().push(commit);
                acc
            });
    for commit in commits {
        if let Some(stashes) = statsh_map.remove(&commit.commit_hash) {
            for stash in stashes {
                ret.push(stash);
            }
        }
        ret.push(commit);
    }
    ret
}

fn load_refs(path: &Path) -> (RefMap, Head) {
    let mut cmd = Command::new("git")
        .arg("show-ref")
        .arg("--head")
        .arg("--dereference")
        .current_dir(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let stdout = cmd.stdout.take().expect("failed to open stdout");

    let reader = BufReader::new(stdout);

    let mut ref_map = RefMap::default();
    let mut tag_map: FxHashMap<String, Ref> = FxHashMap::default();
    let mut head: Head = Head::None;

    for line in reader.lines() {
        let line = line.unwrap();

        let parts: Vec<&str> = line.split(' ').collect();
        if parts.len() != 2 {
            panic!("unexpected number of parts: {} [{}]", parts.len(), line);
        }

        let hash = parts[0];
        let refs = parts[1];

        if refs == "HEAD" {
            head = if let Some(branch) = get_current_branch(path) {
                Head::Branch { name: branch }
            } else {
                Head::Detached {
                    target: hash.into(),
                }
            };
        } else if let Some(r) = parse_branch_refs(hash, refs) {
            ref_map.entry(hash.into()).or_default().push(r);
        } else if let Some(r) = parse_tag_refs(hash, refs) {
            // if annotated tag exists, it will be overwritten by the following line of the same tag
            // this will make the tag point to the commit that the annotated tag points to
            tag_map.insert(r.name().into(), r);
        }
    }

    for tag in tag_map.into_values() {
        ref_map.entry(tag.target().clone()).or_default().push(tag);
    }

    ref_map.values_mut().for_each(|refs| refs.sort());

    cmd.wait().unwrap();

    (ref_map, head)
}

fn load_stashes_as_refs(path: &Path) -> RefMap {
    let format = ["%gd", "%H", "%s"].join("%x1f"); // use Unit Separator as a delimiter
    let mut cmd = Command::new("git")
        .arg("stash")
        .arg("list")
        .arg(format!("--format={format}"))
        .current_dir(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let stdout = cmd.stdout.take().expect("failed to open stdout");

    let reader = BufReader::new(stdout);

    let mut ref_map = RefMap::default();

    for line in reader.lines() {
        let line = line.unwrap();

        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() != 3 {
            panic!("unexpected number of parts: {} [{}]", parts.len(), line);
        }

        let name = parts[0];
        let hash = parts[1];
        let subject = parts[2];

        let r = Ref::Stash {
            name: name.into(),
            message: subject.into(),
            target: hash.into(),
        };

        ref_map.entry(hash.into()).or_default().push(r);
    }

    cmd.wait().unwrap();

    ref_map
}

fn merge_ref_maps(m1: &mut RefMap, m2: RefMap) {
    for (k, v) in m2 {
        m1.entry(k).or_default().extend(v);
    }
}

fn parse_branch_refs(hash: &str, refs: &str) -> Option<Ref> {
    if refs.starts_with("refs/heads/") {
        let name = refs.trim_start_matches("refs/heads/");
        Some(Ref::Branch {
            name: name.into(),
            target: hash.into(),
        })
    } else if refs.starts_with("refs/remotes/") {
        let name = refs.trim_start_matches("refs/remotes/");
        Some(Ref::RemoteBranch {
            name: name.into(),
            target: hash.into(),
        })
    } else {
        None
    }
}

fn parse_tag_refs(hash: &str, refs: &str) -> Option<Ref> {
    if refs.starts_with("refs/tags/") {
        let name = refs.trim_start_matches("refs/tags/");
        let name = name.trim_end_matches("^{}");
        Some(Ref::Tag {
            name: name.into(),
            target: hash.into(),
        })
    } else {
        None
    }
}

fn get_current_branch(path: &Path) -> Option<String> {
    let mut cmd = Command::new("git")
        .arg("branch")
        .arg("--show-current")
        .current_dir(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let stdout = cmd.stdout.take().expect("failed to open stdout");

    let reader = BufReader::new(stdout);

    let branch = if let Some(line) = reader.lines().next() {
        line.ok()
    } else {
        None
    };

    cmd.wait().unwrap();

    branch
}

#[derive(Debug)]
pub enum FileChange {
    Add { path: String },
    Modify { path: String },
    Delete { path: String },
    Move { from: String, to: String },
}

pub fn get_diff_summary(path: &Path, commit_hash: &CommitHash) -> Vec<FileChange> {
    let mut cmd = Command::new("git")
        .arg("diff")
        .arg("--name-status")
        .arg(format!("{}^", commit_hash.0))
        .arg(&commit_hash.0)
        .current_dir(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let stdout = cmd.stdout.take().expect("failed to open stdout");

    let reader = BufReader::new(stdout);

    let mut changes = Vec::new();

    for line in reader.lines() {
        let line = line.unwrap();
        let parts: Vec<&str> = line.split('\t').collect();

        match &parts[0][0..1] {
            "A" => changes.push(FileChange::Add {
                path: parts[1].into(),
            }),
            "M" => changes.push(FileChange::Modify {
                path: parts[1].into(),
            }),
            "D" => changes.push(FileChange::Delete {
                path: parts[1].into(),
            }),
            "R" => changes.push(FileChange::Move {
                from: parts[1].into(),
                to: parts[2].into(),
            }),
            _ => {}
        }
    }

    cmd.wait().unwrap();

    changes
}

pub fn get_initial_commit_additions(path: &Path, commit_hash: &CommitHash) -> Vec<FileChange> {
    let mut cmd = Command::new("git")
        .arg("ls-tree")
        .arg("--name-status")
        .arg("-r") // the empty tree hash
        .arg(&commit_hash.0)
        .current_dir(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let stdout = cmd.stdout.take().expect("failed to open stdout");

    let reader = BufReader::new(stdout);

    let mut changes = Vec::new();

    for line in reader.lines() {
        let line = line.unwrap();
        changes.push(FileChange::Add { path: line });
    }

    cmd.wait().unwrap();

    changes
}

#[cfg(test)]
mod tests {
    use jiff::tz::TimeZone;
    use rstest::rstest;

    use super::parse_iso_date;

    #[rstest]
    #[case("2024-01-01T01:02:03Z", "2024-01-01T01:02:03Z", "+0000")]
    #[case("2024-01-01T01:02:03+00:00", "2024-01-01T01:02:03Z", "+0000")]
    #[case("2024-01-01T01:02:03+09:30", "2023-12-31T15:32:03Z", "+0930")]
    #[case("2024-01-01T01:02:03-03:30", "2024-01-01T04:32:03Z", "-0330")]
    fn test_parse_iso_date_preserves_offset(
        #[case] input: &str,
        #[case] timestamp: &str,
        #[case] offset: &str,
    ) {
        let date = parse_iso_date(input);

        assert_eq!(date.timestamp().to_string(), timestamp);
        assert_eq!(date.strftime("%Y-%m-%d").to_string(), "2024-01-01");
        assert_eq!(
            date.strftime("%Y-%m-%d %H:%M:%S %z").to_string(),
            format!("2024-01-01 01:02:03 {offset}")
        );
    }

    #[rstest]
    #[case("2024-03-10T06:59:59+00:00", "2024-03-10 01:59:59 -0500")]
    #[case("2024-03-10T07:00:00+00:00", "2024-03-10 03:00:00 -0400")]
    fn test_commit_date_conversion_respects_daylight_saving_time(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        let time_zone = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let date = parse_iso_date(input).with_time_zone(time_zone);

        assert_eq!(date.strftime("%Y-%m-%d %H:%M:%S %z").to_string(), expected);
    }
}
