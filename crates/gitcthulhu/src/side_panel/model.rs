//! The flattened row model of the side panel (owned by G3 after G0b; spec 21 §4.3). Rows are rebuilt (pure, UI
//! thread) on refs/submodules/worktrees changes, filter changes and expansion changes; the Worktrees section exists
//! only when `worktrees::section_enabled(cx)` (milestone 1: never).
//!
//! Local branches and the branches of a remote that share a prefix up to a `/` are grouped into folders
//! ([`BranchRows`]).

use std::collections::{BTreeSet, HashMap};

use crate::backend::{
    ByteSlice as _, FullName, LocalBranch, ObjectId, RefList, RemoteInfo, StashInfo, SubmoduleInfo,
    SubmoduleState, TagInfo, WorktreeInfo,
};
use crate::tab::ui::SideExpansion;

/// A section of the side panel, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    LocalBranches,
    Remotes,
    Tags,
    Stashes,
    Submodules,
    Worktrees,
}

impl Section {
    /// The sections in display order (07 §6.2).
    pub const ALL: [Section; 6] = [
        Section::LocalBranches,
        Section::Remotes,
        Section::Tags,
        Section::Stashes,
        Section::Submodules,
        Section::Worktrees,
    ];

    /// The header title (07 §6.3).
    pub fn title(self) -> &'static str {
        match self {
            Section::LocalBranches => "Local branches",
            Section::Remotes => "Remotes",
            Section::Tags => "Tags",
            Section::Stashes => "Stashes",
            Section::Submodules => "Submodules",
            Section::Worktrees => "Worktrees",
        }
    }

    /// A short id used in element ids and tests.
    pub fn key(self) -> &'static str {
        match self {
            Section::LocalBranches => "local",
            Section::Remotes => "remotes",
            Section::Tags => "tags",
            Section::Stashes => "stashes",
            Section::Submodules => "submodules",
            Section::Worktrees => "worktrees",
        }
    }

    /// Whether the header shows a "+" button instead of the count while hovered (07 §6.3; the Worktrees "+" is
    /// D0.7's).
    pub fn has_add_button(self) -> bool {
        matches!(
            self,
            Section::Remotes | Section::Submodules | Section::Worktrees
        )
    }

    /// Whether the section is expanded in `expanded`.
    pub fn is_expanded(self, expanded: &SideExpansion) -> bool {
        match self {
            Section::LocalBranches => expanded.local,
            Section::Remotes => expanded.remotes,
            Section::Tags => expanded.tags,
            Section::Stashes => expanded.stashes,
            Section::Submodules => expanded.submodules,
            Section::Worktrees => expanded.worktrees,
        }
    }

    /// Flips the section's expansion in `expanded`.
    pub fn toggle(self, expanded: &mut SideExpansion) {
        let flag = match self {
            Section::LocalBranches => &mut expanded.local,
            Section::Remotes => &mut expanded.remotes,
            Section::Tags => &mut expanded.tags,
            Section::Stashes => &mut expanded.stashes,
            Section::Submodules => &mut expanded.submodules,
            Section::Worktrees => &mut expanded.worktrees,
        };
        *flag = !*flag;
    }
}

/// Where a branch or folder row stands in the tree of branch folders. The default is the top level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// How many folders the row is in.
    pub depth: usize,
    /// The part of the full branch name (bytes, up to and including a `/`) that these folders show already.
    pub prefix: usize,
}

/// One row of the flattened list; indexes point into the model's ref lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideRow {
    Header {
        section: Section,
        count: usize,
        expanded: bool,
    },
    LocalBranch {
        ix: usize,
        place: Place,
    },
    /// Two or more branches with a common prefix.
    BranchFolder {
        /// Identifies the folder ([`folder_key`]).
        key: String,
        /// The folder holds branches of a remote.
        remote: bool,
        /// The part of the prefix that the folders around this one do not show, without the last `/`.
        label: String,
        place: Place,
        /// The branches in the folder and in the folders inside it.
        count: usize,
        collapsed: bool,
    },
    Remote {
        ix: usize,
        collapsed: bool,
    },
    RemoteBranch {
        remote: usize,
        ix: usize,
        place: Place,
    },
    Tag {
        ix: usize,
    },
    Stash {
        ix: usize,
    },
    Submodule {
        ix: usize,
    },
    Worktree {
        ix: usize,
    },
}

/// Everything the row list depends on.
pub struct RowInputs<'a> {
    /// The loaded refs; `None` before the first load.
    pub refs: Option<&'a RefList>,
    /// The loaded submodules.
    pub submodules: &'a [SubmoduleInfo],
    /// The loaded worktrees, `Some` only when the Worktrees section is enabled.
    pub worktrees: Option<&'a [WorktreeInfo]>,
    /// The filter text (any case).
    pub filter: &'a str,
    /// Which sections are expanded.
    pub expanded: &'a SideExpansion,
    /// Names of the remotes whose branch lists are collapsed.
    pub remotes_collapsed: &'a BTreeSet<String>,
    /// Keys of the collapsed branch folders ([`folder_key`]). A filter shows every folder open, so that no match is
    /// hidden.
    pub folders_collapsed: &'a BTreeSet<String>,
}

/// The key of the folder of the branches below `path` (`fix/ui`): local ones, or those of `remote`.
pub fn folder_key(remote: Option<&str>, path: &str) -> String {
    match remote {
        Some(remote) => format!("remote:{remote}:{path}"),
        None => format!("local:{path}"),
    }
}

/// Appends the rows of one list of branches (the local ones, or those of one remote), grouped into folders.
///
/// Branches with a common prefix up to a `/` form a folder when there are at least two of them. Folders nest, but a
/// folder that would hold only another folder is one with it (`fix/ui`). Folders and branches are sorted together,
/// case-insensitively.
struct BranchRows<'a, F: Fn(usize, Place) -> SideRow> {
    rows: &'a mut Vec<SideRow>,
    /// The remote whose branches these are.
    remote: Option<&'a str>,
    /// Keys of the collapsed folders; `None` shows all of them open.
    collapsed: Option<&'a BTreeSet<String>>,
    /// Makes the row of the branch with the given index.
    branch: F,
}

impl<F: Fn(usize, Place) -> SideRow> BranchRows<'_, F> {
    /// Appends the rows of `branches` (name, index).
    fn push(&mut self, mut branches: Vec<(&str, usize)>) {
        // By path component, so that the branches of a folder are neighbours.
        branches.sort_by_cached_key(|&(name, _)| {
            name.split('/')
                .map(|part| (part.to_lowercase(), part))
                .collect::<Vec<_>>()
        });
        self.push_level(&branches, Place::default());
    }

    /// Appends the rows of the sorted `branches`, which all have the prefix of `place`.
    fn push_level(&mut self, branches: &[(&str, usize)], place: Place) {
        let mut rest = branches;
        while let Some(&(name, ix)) = rest.first() {
            let in_folder = match name[place.prefix..].find('/') {
                Some(slash) => {
                    let folder = &name[..=place.prefix + slash];
                    rest.iter()
                        .take_while(|(name, _)| name.starts_with(folder))
                        .count()
                }
                None => 1,
            };
            let (inside, after) = rest.split_at(in_folder.max(1));
            rest = after;
            if let [(first, _), .., (last, _)] = inside {
                self.push_folder(inside, common_folder(first, last), place);
            } else {
                self.rows.push((self.branch)(ix, place));
            }
        }
    }

    /// Appends the folder of `branches`, whose names all begin with `prefix` (it ends with a `/`), and its content.
    fn push_folder(&mut self, branches: &[(&str, usize)], prefix: &str, place: Place) {
        let path = prefix.trim_end_matches('/');
        let key = folder_key(self.remote, path);
        let collapsed = self.collapsed.is_some_and(|keys| keys.contains(&key));
        self.rows.push(SideRow::BranchFolder {
            key,
            remote: self.remote.is_some(),
            label: path[place.prefix..].to_owned(),
            place,
            count: branches.len(),
            collapsed,
        });
        if !collapsed {
            let inside = Place {
                depth: place.depth + 1,
                prefix: prefix.len(),
            };
            self.push_level(branches, inside);
        }
    }
}

/// The longest common prefix of two branch names that ends with a `/`.
fn common_folder<'a>(a: &'a str, b: &str) -> &'a str {
    let common = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    let end = a.as_bytes()[..common]
        .iter()
        .rposition(|b| *b == b'/')
        .map_or(0, |slash| slash + 1);
    &a[..end]
}

/// Case-insensitive substring match; `needle_lower` must already be lower-case (07 §6.2).
pub fn matches_filter(needle_lower: &str, haystack: &str) -> bool {
    needle_lower.is_empty() || haystack.to_lowercase().contains(needle_lower)
}

/// The first line of a stash message (`stash.shortMessage`).
pub fn stash_title(message: &str) -> &str {
    message.lines().next().unwrap_or("")
}

/// Builds the flattened list: five (six with worktrees) headers, each followed by its rows when expanded. Sections
/// are always present, even with zero items; counts are the filtered counts (the Remotes count is the number of
/// remotes, whose headers stay visible whatever the filter).
pub fn build_rows(inputs: &RowInputs<'_>) -> Vec<SideRow> {
    let needle = inputs.filter.to_lowercase();
    let mut rows = Vec::new();
    let (local_all, remotes, tag_all, stash_all): (
        &[LocalBranch],
        &[RemoteInfo],
        &[TagInfo],
        &[StashInfo],
    ) = match inputs.refs {
        Some(refs) => (&refs.local, &refs.remotes, &refs.tags, &refs.stashes),
        None => (&[], &[], &[], &[]),
    };

    let folders_collapsed = needle.is_empty().then_some(inputs.folders_collapsed);

    // Local branches: the current one first, outside the folders; filtered on the full ref name.
    let local: Vec<usize> = (0..local_all.len())
        .filter(|&ix| {
            needle.is_empty() || matches_filter(&needle, &local_all[ix].full.as_bstr().to_string())
        })
        .collect();
    header(
        &mut rows,
        Section::LocalBranches,
        local.len(),
        inputs.expanded,
    );
    if inputs.expanded.local {
        let (head, others): (Vec<usize>, Vec<usize>) =
            local.into_iter().partition(|&ix| local_all[ix].is_head);
        let row = |ix, place| SideRow::LocalBranch { ix, place };
        rows.extend(head.into_iter().map(|ix| row(ix, Place::default())));
        BranchRows {
            rows: &mut rows,
            remote: None,
            collapsed: folders_collapsed,
            branch: row,
        }
        .push(
            others
                .into_iter()
                .map(|ix| (local_all[ix].name.as_str(), ix))
                .collect(),
        );
    }

    // Remotes: the headers stay visible, their branches are filtered on the simple name.
    header(&mut rows, Section::Remotes, remotes.len(), inputs.expanded);
    if inputs.expanded.remotes {
        for (remote_ix, remote) in remotes.iter().enumerate() {
            let collapsed = inputs.remotes_collapsed.contains(&remote.name);
            rows.push(SideRow::Remote {
                ix: remote_ix,
                collapsed,
            });
            if !collapsed {
                BranchRows {
                    rows: &mut rows,
                    remote: Some(&remote.name),
                    collapsed: folders_collapsed,
                    branch: |ix, place| SideRow::RemoteBranch {
                        remote: remote_ix,
                        ix,
                        place,
                    },
                }
                .push(
                    remote
                        .branches
                        .iter()
                        .enumerate()
                        .filter(|(_, b)| matches_filter(&needle, &b.name))
                        .map(|(ix, b)| (b.name.as_str(), ix))
                        .collect(),
                );
            }
        }
    }

    let tags: Vec<usize> = (0..tag_all.len())
        .filter(|&ix| matches_filter(&needle, &tag_all[ix].name))
        .collect();
    header(&mut rows, Section::Tags, tags.len(), inputs.expanded);
    if inputs.expanded.tags {
        rows.extend(tags.into_iter().map(|ix| SideRow::Tag { ix }));
    }

    let stashes: Vec<usize> = (0..stash_all.len())
        .filter(|&ix| matches_filter(&needle, &stash_all[ix].message))
        .collect();
    header(&mut rows, Section::Stashes, stashes.len(), inputs.expanded);
    if inputs.expanded.stashes {
        rows.extend(stashes.into_iter().map(|ix| SideRow::Stash { ix }));
    }

    let submodules: Vec<usize> = (0..inputs.submodules.len())
        .filter(|&ix| {
            needle.is_empty() || matches_filter(&needle, &inputs.submodules[ix].path.to_str_lossy())
        })
        .collect();
    header(
        &mut rows,
        Section::Submodules,
        submodules.len(),
        inputs.expanded,
    );
    if inputs.expanded.submodules {
        rows.extend(submodules.into_iter().map(|ix| SideRow::Submodule { ix }));
    }

    // Worktrees: filtered on the directory name and the checked-out branch (the two texts of the row).
    if let Some(worktrees) = inputs.worktrees {
        let shown: Vec<usize> = (0..worktrees.len())
            .filter(|&ix| {
                let info = &worktrees[ix];
                needle.is_empty()
                    || matches_filter(&needle, &crate::worktrees::display_name(&info.path))
                    || matches_filter(&needle, &crate::worktrees::branch_label(info))
            })
            .collect();
        header(&mut rows, Section::Worktrees, shown.len(), inputs.expanded);
        if inputs.expanded.worktrees {
            rows.extend(shown.into_iter().map(|ix| SideRow::Worktree { ix }));
        }
    }
    rows
}

fn header(rows: &mut Vec<SideRow>, section: Section, count: usize, expanded: &SideExpansion) {
    rows.push(SideRow::Header {
        section,
        count,
        expanded: section.is_expanded(expanded),
    });
}

/// For each local branch (index into `RefList::local`) whose upstream has a tracking ref: the (local target,
/// tracking target) pair `RepoTab::request_ahead_behind` and `RepoModel::ahead_behind` use.
pub fn tracking_pairs_by_branch(refs: &RefList) -> HashMap<usize, (ObjectId, ObjectId)> {
    let wanted: HashMap<&FullName, Vec<usize>> = {
        let mut map: HashMap<&FullName, Vec<usize>> = HashMap::new();
        for (ix, branch) in refs.local.iter().enumerate() {
            if let Some(tracking) = branch.upstream.as_ref().and_then(|u| u.tracking.as_ref()) {
                map.entry(tracking).or_default().push(ix);
            }
        }
        map
    };
    let mut pairs = HashMap::new();
    if wanted.is_empty() {
        return pairs;
    }
    for branch in refs.remotes.iter().flat_map(|r| &r.branches) {
        if let Some(locals) = wanted.get(&branch.full) {
            for &ix in locals {
                pairs.insert(ix, (refs.local[ix].target, branch.target));
            }
        }
    }
    pairs
}

/// The letter and full name of a submodule state (07 §6.5: M/U/I/R with a tooltip of the state's name).
pub fn submodule_state(state: SubmoduleState) -> (&'static str, &'static str) {
    match state {
        SubmoduleState::Missing => ("M", "MISSING"),
        SubmoduleState::Uninitialized => ("U", "UNINITIALIZED"),
        SubmoduleState::Initialized => ("I", "INITIALIZED"),
        SubmoduleState::CheckedOut => ("R", "REV_CHECKED_OUT"),
    }
}

/// Whether a submodule can be opened in a tab (INITIALIZED or REV_CHECKED_OUT).
pub fn submodule_is_valid(state: SubmoduleState) -> bool {
    matches!(
        state,
        SubmoduleState::Initialized | SubmoduleState::CheckedOut
    )
}
