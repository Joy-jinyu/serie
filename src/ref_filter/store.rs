//! The ref filter of each repository, kept in a TOML file under the user's state directory.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::git::RefSelection;

const FILE_NAME: &str = "ref-filters.toml";
const HEADER: &str = "# Ref filters Serie remembers for each repository. Safe to edit or delete.\n";

/// `$XDG_STATE_HOME/serie/ref-filters.toml`, or `~/.local/state/serie/ref-filters.toml`.
pub fn state_file(xdg_state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let dir = xdg_state_home
        .filter(|dir| !dir.is_empty() && Path::new(dir).is_absolute())
        .map(PathBuf::from)
        .or_else(|| home.map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(dir.join("serie").join(FILE_NAME))
}

/// What is remembered for one repository.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Remembered {
    /// `None` when no filter was ever applied in the repository; `Some(None)` after showing all.
    pub current: Option<Option<RefSelection>>,
    /// Most recent first.
    pub recent: Vec<RefSelection>,
}

#[derive(Debug, Clone)]
pub struct Store {
    file: PathBuf,
    /// Absolute path of the repository's git common directory.
    key: String,
}

impl Store {
    pub fn new(file: PathBuf, git_common_dir: &Path) -> Self {
        Self {
            file,
            key: git_common_dir.to_string_lossy().into_owned(),
        }
    }

    /// What the file remembers for this repository. `Err` says why the file was ignored.
    pub fn load(&self) -> Result<Remembered, String> {
        let entries = self.read_entries().map_err(|err| match err {
            ReadError::Io(why) | ReadError::Broken(why) => why,
        })?;
        Ok(entries
            .into_iter()
            .find(|entry| entry.git_dir == self.key)
            .map(|entry| entry.remembered)
            .unwrap_or_default())
    }

    /// Replaces this repository's entry and keeps the others. A file that cannot be parsed is
    /// moved aside to `<name>.broken` first; one that cannot be read is left alone, unsaved.
    pub fn save(&self, remembered: &Remembered) -> Result<(), String> {
        let mut entries = match self.read_entries() {
            Ok(entries) => entries,
            Err(ReadError::Io(why)) => return Err(why),
            Err(ReadError::Broken(_)) => {
                let broken = self.file.with_extension("toml.broken");
                fs::rename(&self.file, &broken).map_err(|err| self.error(err))?;
                Vec::new()
            }
        };
        entries.retain(|entry| entry.git_dir != self.key);
        entries.push(Entry {
            git_dir: self.key.clone(),
            remembered: remembered.clone(),
        });

        let dir = self
            .file
            .parent()
            .ok_or("no directory for the state file")?;
        fs::create_dir_all(dir).map_err(|err| self.error(err))?;
        // Per process, so two instances saving at once never write into the same file.
        let tmp = self
            .file
            .with_extension(format!("toml.{}.tmp", std::process::id()));
        fs::write(&tmp, format_entries(&entries)).map_err(|err| self.error(err))?;
        fs::rename(&tmp, &self.file).map_err(|err| self.error(err))
    }

    fn read_entries(&self) -> Result<Vec<Entry>, ReadError> {
        let text = match fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(ReadError::Io(self.error(err))),
        };
        parse_entries(&text).map_err(|err| ReadError::Broken(self.error(err)))
    }

    fn error(&self, err: impl std::fmt::Display) -> String {
        format!("{}: {err}", self.file.display())
    }
}

enum ReadError {
    /// The file is there but could not be read, e.g. for its permissions.
    Io(String),
    /// The file was read but is not a state file this version understands.
    Broken(String),
}

#[derive(Debug)]
struct Entry {
    git_dir: String,
    remembered: Remembered,
}

// Unknown fields are ignored, so a file written by a newer version is still read.
#[derive(Deserialize)]
struct FileData {
    #[serde(default)]
    repository: Vec<EntryData>,
}

#[derive(Deserialize)]
struct EntryData {
    git_dir: String,
    #[serde(default)]
    filtered: bool,
    current: Option<SelectionData>,
    #[serde(default)]
    recent: Vec<SelectionData>,
}

/// One of `names`, `patterns`, `contains` (with `tags`) or `preset`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectionData {
    names: Option<Vec<String>>,
    patterns: Option<Vec<String>>,
    contains: Option<String>,
    #[serde(default)]
    tags: bool,
    preset: Option<String>,
}

impl TryFrom<SelectionData> for RefSelection {
    type Error = String;

    fn try_from(data: SelectionData) -> Result<Self, String> {
        match (
            data.names,
            data.patterns,
            data.contains,
            data.preset.as_deref(),
        ) {
            (Some(names), None, None, None) if !names.is_empty() => Ok(RefSelection::Names(names)),
            (None, Some(patterns), None, None) if !patterns.is_empty() => {
                Ok(RefSelection::Patterns(patterns))
            }
            (None, None, Some(text), None) if !text.is_empty() => Ok(RefSelection::Contains {
                text,
                tags: data.tags,
            }),
            (None, None, None, Some("current")) => Ok(RefSelection::Current),
            (None, None, None, Some("current-and-main")) => Ok(RefSelection::CurrentAndMain),
            _ => Err(
                "a filter needs one of non-empty names, patterns, contains, or a known preset"
                    .into(),
            ),
        }
    }
}

fn parse_entries(text: &str) -> Result<Vec<Entry>, String> {
    let data: FileData = toml::from_str(text).map_err(|err| err.message().to_string())?;
    data.repository
        .into_iter()
        .map(|entry| {
            let current = entry.current.map(RefSelection::try_from).transpose()?;
            let current = match (entry.filtered, current) {
                (_, Some(selection)) => Some(Some(selection)),
                // `filtered = false` without a filter: all refs were shown on purpose.
                (false, None) => Some(None),
                (true, None) => return Err("`filtered = true` needs `current`".into()),
            };
            let recent = entry
                .recent
                .into_iter()
                .map(RefSelection::try_from)
                .collect::<Result<_, _>>()?;
            Ok(Entry {
                git_dir: entry.git_dir,
                remembered: Remembered { current, recent },
            })
        })
        .collect()
}

fn format_entries(entries: &[Entry]) -> String {
    let mut text = HEADER.to_string();
    for entry in entries {
        text.push_str("\n[[repository]]\n");
        text.push_str(&format!("git_dir = {}\n", quote(&entry.git_dir)));
        let current = entry.remembered.current.as_ref().and_then(Option::as_ref);
        text.push_str(&format!("filtered = {}\n", current.is_some()));
        if let Some(selection) = current {
            text.push_str(&format!("current = {}\n", format_selection(selection)));
        }
        text.push_str("recent = [\n");
        for selection in &entry.remembered.recent {
            text.push_str(&format!("  {},\n", format_selection(selection)));
        }
        text.push_str("]\n");
    }
    text
}

fn format_selection(selection: &RefSelection) -> String {
    let list = |items: &[String]| {
        let items: Vec<String> = items.iter().map(|item| quote(item)).collect();
        format!("[{}]", items.join(", "))
    };
    match selection {
        RefSelection::Names(names) => format!("{{ names = {} }}", list(names)),
        RefSelection::Patterns(patterns) => format!("{{ patterns = {} }}", list(patterns)),
        RefSelection::Contains { text, tags } => {
            format!("{{ contains = {}, tags = {tags} }}", quote(text))
        }
        RefSelection::Current => "{ preset = \"current\" }".into(),
        RefSelection::CurrentAndMain => "{ preset = \"current-and-main\" }".into(),
    }
}

/// A TOML basic string.
fn quote(s: &str) -> String {
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('"');
    for c in s.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            '\r' => quoted.push_str("\\r"),
            c if c.is_control() => quoted.push_str(&format!("\\u{:04X}", c as u32)),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_file_prefers_an_absolute_xdg_state_home() {
        assert_eq!(
            state_file(Some("/x/state".into()), Some("/home/u".into())),
            Some(PathBuf::from("/x/state/serie/ref-filters.toml"))
        );
        // The XDG spec says to ignore a relative path.
        assert_eq!(
            state_file(Some("rel".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/serie/ref-filters.toml"))
        );
        assert_eq!(
            state_file(Some("".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/serie/ref-filters.toml"))
        );
        assert_eq!(state_file(None, None), None);
    }

    #[test]
    fn saving_keeps_other_repositories_and_round_trips_every_kind() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("serie").join(FILE_NAME);
        let a = Store::new(file.clone(), Path::new("/repo/a/.git"));
        let b = Store::new(file.clone(), Path::new("/repo/\"b\"\\.git"));
        let remembered = Remembered {
            current: Some(Some(RefSelection::Contains {
                text: "rel\"ease".into(),
                tags: true,
            })),
            recent: vec![
                RefSelection::Names(vec!["refs/heads/a".into(), "refs/remotes/o/b".into()]),
                RefSelection::Patterns(vec!["v*".into()]),
                RefSelection::Current,
                RefSelection::CurrentAndMain,
            ],
        };
        a.save(&remembered).unwrap();
        b.save(&Remembered {
            current: Some(None),
            recent: Vec::new(),
        })
        .unwrap();

        assert_eq!(a.load().unwrap(), remembered);
        assert_eq!(b.load().unwrap().current, Some(None));
        let other = Store::new(file, Path::new("/repo/c/.git"));
        assert_eq!(other.load().unwrap(), Remembered::default());
    }

    #[test]
    fn a_broken_file_is_reported_and_moved_aside_when_saving() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        fs::write(&file, "[[repository]\nnot toml").unwrap();
        let store = Store::new(file.clone(), Path::new("/repo/.git"));

        let err = store.load().unwrap_err();
        assert!(err.contains(FILE_NAME), "{err}");

        store
            .save(&Remembered {
                current: Some(Some(RefSelection::Current)),
                recent: Vec::new(),
            })
            .unwrap();
        assert_eq!(
            store.load().unwrap().current,
            Some(Some(RefSelection::Current))
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("ref-filters.toml.broken")).unwrap(),
            "[[repository]\nnot toml"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let store = Store::new(file.clone(), Path::new("/repo/.git"));
        store.save(&Remembered::default()).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_to_string(&file).is_ok() {
            return; // running as root
        }

        assert!(store.save(&Remembered::default()).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(file.exists());
        assert!(!dir.path().join("ref-filters.toml.broken").exists());
    }

    #[test]
    fn fields_from_a_newer_version_are_ignored() {
        let text =
            "[[repository]]\ngit_dir = \"/r\"\nfiltered = false\nlast_used = 1\nrecent = []\n";
        assert!(parse_entries(text).is_ok());
    }

    #[test]
    fn an_entry_with_two_kinds_is_an_error() {
        let text = "[[repository]]\ngit_dir = \"/r\"\nfiltered = true\ncurrent = { names = [\"refs/heads/a\"], contains = \"a\" }\n";
        assert!(parse_entries(text).is_err());
    }
}
