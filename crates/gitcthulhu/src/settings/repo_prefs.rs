//! `repos.json`: per-repository preferences keyed by canonical repository path (spec 21 §7.4).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::io::{Loaded, load, write_atomic};
use super::state::canonical;
use crate::log_view::columns::LogColumns;
use crate::tab::ui::SideExpansion;

/// Sign-off configuration of one repository (replaces Gitnuro's per-repo INI).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Signoff {
    pub enabled: bool,
    pub text: String,
}

/// What is open and what is collapsed in the side panel of one repository.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidePanelPrefs {
    /// The expanded sections.
    pub expanded: SideExpansion,
    /// Names of the remotes whose branch lists are collapsed.
    pub remotes_collapsed: BTreeSet<String>,
    /// Keys of the collapsed branch folders (`side_panel::model::folder_key`).
    pub folders_collapsed: BTreeSet<String>,
}

/// Preferences of one repository.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoPref {
    pub signoff: Signoff,
    /// Forge override (host name or kind) when detection from remotes is wrong.
    pub forge_override: Option<String>,
    /// Preferred forge account (opaque; owned by the services crate).
    pub preferred_forge_user: Option<serde_json::Value>,
    /// Path of the pull request template.
    pub pr_template_path: Option<String>,
    /// The columns of the log: which are shown and how wide they are.
    #[serde(deserialize_with = "lenient_log_columns")]
    pub log_columns: LogColumns,
    /// The open and collapsed trees of the side panel.
    #[serde(deserialize_with = "lenient_side_panel")]
    pub side_panel: SidePanelPrefs,
}

/// Reads `log_columns` without ever failing: a value that does not fit resets only the columns, where an error would
/// reset every preference of the repository (`io::load` drops the whole entry of a key that does not deserialize).
fn lenient_log_columns<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<LogColumns, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value::<LogColumns>(value)
        .unwrap_or_default()
        .sanitized())
}

/// Reads `side_panel` like [`lenient_log_columns`]: a value that does not fit resets only the side panel.
fn lenient_side_panel<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SidePanelPrefs, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// All repository preferences.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RepoPrefs {
    map: BTreeMap<String, RepoPref>,
}

fn key_of(repo: &Path) -> String {
    canonical(repo).to_string_lossy().into_owned()
}

impl RepoPrefs {
    /// Loads `repos.json` from `path`: empty when missing, empty plus a backup when corrupt (see [`load`]).
    pub fn load_from(path: &Path) -> Loaded<RepoPrefs> {
        load::<RepoPrefs>(path)
    }

    /// Writes the preferences to `path` atomically.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        write_atomic(path, self)
    }

    /// The preferences of `repo` (defaults when none were stored).
    pub fn get(&self, repo: &Path) -> RepoPref {
        self.map.get(&key_of(repo)).cloned().unwrap_or_default()
    }

    /// Edits the preferences of `repo`, creating the entry if needed. Entries equal to the defaults are dropped so
    /// the file does not grow with untouched repositories.
    pub fn edit(&mut self, repo: &Path, edit: impl FnOnce(&mut RepoPref)) {
        let key = key_of(repo);
        let mut pref = self.map.remove(&key).unwrap_or_default();
        edit(&mut pref);
        if pref != RepoPref::default() {
            self.map.insert(key, pref);
        }
    }

    /// Number of repositories with stored preferences.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// `true` when no repository has stored preferences.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}
