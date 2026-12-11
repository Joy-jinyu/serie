//! Which ref filter a run starts with, how changes made in the app are kept, and how a filter is
//! described to the user.

mod store;

use std::{env, path::Path};

pub use store::{state_file, Remembered, Store};

use crate::git::{self, short_ref_name, RefFilter, RefSelection};

/// How many filters the filter panel offers as recent.
const RECENT_LIMIT: usize = 3;

/// The store of the repository at `repo` in the user's state directory.
pub fn default_store(repo: &Path) -> Option<Store> {
    let file = state_file(env::var_os("XDG_STATE_HOME"), env::var_os("HOME"))?;
    Some(Store::new(file, &git::common_dir(repo)?))
}

/// A change of the ref filter asked for in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefFilterChange {
    Keep,
    Apply(RefSelection),
    /// Show all refs.
    Clear,
}

/// The remembered filters as the app sees them.
#[derive(Debug, Default, Clone)]
pub struct SavedFilters {
    /// Recently applied filters, most recent first.
    pub recent: Vec<RefSelection>,
    /// A filter is remembered but not loaded (it matched nothing, or `--refs` replaced it), so
    /// showing all refs still changes what is remembered.
    pub unloaded: bool,
}

/// Where the filter of this run came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSource {
    None,
    CommandLine,
    Remembered,
    Config,
    /// Applied in the app.
    App,
}

#[derive(Debug)]
pub struct FilterSession {
    store: Option<Store>,
    remembered: Remembered,
    selection: Option<RefSelection>,
    source: FilterSource,
    primary_branch: Option<String>,
}

impl FilterSession {
    /// The filter is taken from `--refs`, else what the store remembers for the repository, else
    /// `core.option.refs`. An empty `--refs` shows all refs and leaves the store as it is.
    /// Also returns a warning when the store could not be read.
    pub fn start(
        args_refs: Option<Vec<String>>,
        store: Option<Store>,
        config_refs: Option<Vec<String>>,
        primary_branch: Option<String>,
    ) -> (Self, Option<String>) {
        let (remembered, warning) = match store.as_ref().map(Store::load) {
            Some(Ok(remembered)) => (remembered, None),
            Some(Err(err)) => (
                Remembered::default(),
                Some(format!("Ignored the saved ref filters, {err}")),
            ),
            None => (Remembered::default(), None),
        };
        let (selection, source) = if let Some(patterns) = args_refs {
            (patterns_selection(patterns), FilterSource::CommandLine)
        } else if let Some(current) = &remembered.current {
            (current.clone(), FilterSource::Remembered)
        } else {
            (
                config_refs.and_then(patterns_selection),
                FilterSource::Config,
            )
        };
        let source = if selection.is_some() {
            source
        } else {
            FilterSource::None
        };
        let session = Self {
            store,
            remembered,
            selection,
            source,
            primary_branch,
        };
        (session, warning)
    }

    pub fn filter(&self) -> Option<RefFilter> {
        self.selection.as_ref().map(|selection| RefFilter {
            selection: selection.clone(),
            primary_branch: self.primary_branch.clone(),
        })
    }

    /// What the app needs to know about the remembered filters.
    pub fn saved(&self) -> SavedFilters {
        SavedFilters {
            recent: self.remembered.recent.clone(),
            unloaded: self.selection.is_none() && matches!(self.remembered.current, Some(Some(_))),
        }
    }

    /// Loads with the filter through `load`. When the filter matches nothing, it is dropped for
    /// this run and the load repeated without it, with a warning added to `warnings`, if it was
    /// remembered or `in_app` (the refs changed since it was chosen). Patterns given at startup
    /// that match nothing stay an error.
    pub fn load<T>(
        &mut self,
        in_app: bool,
        warnings: &mut Vec<String>,
        load: impl Fn(Option<&RefFilter>) -> crate::Result<T>,
    ) -> crate::Result<T> {
        match load(self.filter().as_ref()) {
            Err(err)
                if err.is::<git::NoMatchingRefs>()
                    && (in_app || self.source == FilterSource::Remembered) =>
            {
                warnings.extend(self.drop_unmatched());
                load(None)
            }
            result => result,
        }
    }

    /// Shows all refs for now, when the filter selects nothing. The store is left as it is, so the
    /// filter comes back once its refs do. Returns the warning to show.
    fn drop_unmatched(&mut self) -> Option<String> {
        let selection = self.selection.take()?;
        let source = std::mem::replace(&mut self.source, FilterSource::None);
        let what = match source {
            FilterSource::Remembered => "The saved filter",
            _ => "The filter",
        };
        Some(format!(
            "{what} \"{}\" matches no refs now, showing all",
            describe(&selection)
        ))
    }

    /// Applies a change made in the app and remembers it. Returns a warning when it cannot be saved.
    pub fn change(&mut self, change: RefFilterChange) -> Option<String> {
        let selection = match change {
            RefFilterChange::Keep => return None,
            RefFilterChange::Apply(selection) => Some(selection),
            RefFilterChange::Clear => None,
        };
        if let Some(selection) = selection.as_ref().filter(|s| is_recent_kind(s)) {
            self.remembered.recent.retain(|recent| recent != selection);
            self.remembered.recent.insert(0, selection.clone());
            self.remembered.recent.truncate(RECENT_LIMIT);
        }
        self.remembered.current = Some(selection.clone());
        self.source = if selection.is_some() {
            FilterSource::App
        } else {
            FilterSource::None
        };
        self.selection = selection;
        let store = self.store.as_ref()?;
        store
            .save(&self.remembered)
            .err()
            .map(|err| format!("Could not save the ref filter, {err}"))
    }
}

/// Presets have their own rows in the filter panel, so only the others are recent.
fn is_recent_kind(selection: &RefSelection) -> bool {
    !matches!(
        selection,
        RefSelection::Current | RefSelection::CurrentAndMain
    )
}

/// Trimmed patterns, or `None` when none is left.
fn patterns_selection(patterns: Vec<String>) -> Option<RefSelection> {
    let patterns: Vec<String> = patterns
        .into_iter()
        .map(|pattern| pattern.trim().to_string())
        .filter(|pattern| !pattern.is_empty())
        .collect();
    (!patterns.is_empty()).then_some(RefSelection::Patterns(patterns))
}

/// What the selection shows, in a few words.
pub fn describe(selection: &RefSelection) -> String {
    match selection {
        RefSelection::Patterns(patterns) => format!("refs matching {}", patterns.join(", ")),
        RefSelection::Names(names) => {
            let shorts: Vec<&str> = names.iter().map(|name| short_ref_name(name)).collect();
            match shorts.as_slice() {
                [] => "no refs".into(),
                [a] => a.to_string(),
                [a, b] => format!("{a}, {b}"),
                [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
            }
        }
        RefSelection::Contains { text, tags: false } => format!("branches containing \"{text}\""),
        RefSelection::Contains { text, tags: true } => {
            format!("branches and tags containing \"{text}\"")
        }
        RefSelection::Current => "current branch".into(),
        RefSelection::CurrentAndMain => "current branch + main".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> RefSelection {
        RefSelection::Names(items.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn describes_each_kind_in_short_names() {
        assert_eq!(describe(&names(&["refs/heads/a"])), "a");
        assert_eq!(
            describe(&names(&["refs/heads/a", "refs/remotes/origin/b"])),
            "a, origin/b"
        );
        assert_eq!(
            describe(&names(&[
                "refs/heads/a",
                "refs/heads/b",
                "refs/tags/v1",
                "refs/heads/c"
            ])),
            "a, b and 2 more"
        );
        assert_eq!(
            describe(&RefSelection::Contains {
                text: "rel".into(),
                tags: false
            }),
            "branches containing \"rel\""
        );
        assert_eq!(
            describe(&RefSelection::Patterns(vec!["v*".into(), "main".into()])),
            "refs matching v*, main"
        );
    }

    #[test]
    fn recent_keeps_three_distinct_non_preset_filters() {
        let (mut session, _) = FilterSession::start(None, None, None, None);
        for selection in [
            names(&["refs/heads/a"]),
            names(&["refs/heads/b"]),
            RefSelection::Current,
            names(&["refs/heads/c"]),
            names(&["refs/heads/a"]),
            names(&["refs/heads/d"]),
        ] {
            session.change(RefFilterChange::Apply(selection));
        }
        assert_eq!(
            session.saved().recent,
            &[
                names(&["refs/heads/d"]),
                names(&["refs/heads/a"]),
                names(&["refs/heads/c"]),
            ]
        );
    }
}
