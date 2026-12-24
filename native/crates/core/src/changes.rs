use crate::{Change, ChangeKey, ChangeKind};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChangeFilter {
    Included,
    Excluded,
    New,
    Modified,
    Deleted,
}

#[derive(Default)]
pub struct ChangesState {
    pub query: String,
    pub focused: Option<ChangeKey>,
    pub filters: HashSet<ChangeFilter>,
    pub highlighted: HashSet<ChangeKey>,
    anchor: Option<ChangeKey>,
    inclusion: HashMap<ChangeKey, bool>,
    /// Counts the changes to `inclusion`, for what is computed from it.
    revision: u64,
}

pub struct FilteredChanges {
    pub rows: Vec<usize>,
    pub hidden_included: usize,
}

impl ChangesState {
    pub fn visible(&self, changes: &[Change], query: &str) -> FilteredChanges {
        let query = query.to_lowercase();
        let mut hidden_included = 0;
        let rows = changes
            .iter()
            .enumerate()
            .filter_map(|(index, change)| {
                if self.matches(change, &query) {
                    Some(index)
                } else {
                    hidden_included += usize::from(self.includes(change));
                    None
                }
            })
            .collect();
        FilteredChanges {
            rows,
            hidden_included,
        }
    }

    pub fn highlight(
        &mut self,
        key: &ChangeKey,
        visible: &[ChangeKey],
        extend: bool,
        toggle: bool,
    ) {
        self.focused = Some(key.clone());
        if extend
            && let Some(anchor) = &self.anchor
            && let Some(start) = visible.iter().position(|candidate| candidate == anchor)
            && let Some(end) = visible.iter().position(|candidate| candidate == key)
        {
            self.highlighted = visible[start.min(end)..=start.max(end)]
                .iter()
                .cloned()
                .collect();
            return;
        }
        if !toggle {
            self.highlighted.clear();
        }
        if !self.highlighted.remove(key) {
            self.highlighted.insert(key.clone());
        } else if let Some(other) = self.highlighted.iter().next() {
            // The row taken out of the selection is not the one to show any more.
            self.focused = Some(other.clone());
        }
        self.anchor = Some(key.clone());
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn includes(&self, change: &Change) -> bool {
        (!self.inclusion.is_empty())
            .then(|| self.inclusion.get(&change.key()).copied())
            .flatten()
            .unwrap_or_else(|| {
                change.submodule.is_none_or(|state| state[1] == b'C')
                    || change.index == b'A'
                    || change.index == b'D'
                    || change.worktree == b'D'
            })
    }

    pub fn toggle_inclusion(&mut self, change: &Change) {
        self.include(change.key(), !self.includes(change));
    }

    pub fn include(&mut self, key: ChangeKey, included: bool) {
        self.inclusion.insert(key, included);
        self.revision += 1;
    }

    pub fn reconcile(&mut self, changes: &[Change]) {
        if self.focused.is_none() && self.highlighted.is_empty() && self.inclusion.is_empty() {
            return;
        }
        let current: HashSet<_> = changes.iter().map(Change::key).collect();
        // Staging a new file, or taking it back out, keeps the choices made for its row.
        let follow = |key: &ChangeKey| {
            if current.contains(key) {
                return Some(key.clone());
            }
            let other = ChangeKey {
                path: key.path.clone(),
                untracked: !key.untracked,
            };
            current.contains(&other).then_some(other)
        };
        self.revision += 1;
        let mut moved = Vec::new();
        self.inclusion.retain(|key, included| {
            if current.contains(key) {
                return true;
            }
            moved.extend(follow(key).map(|key| (key, *included)));
            false
        });
        for (key, included) in moved {
            self.inclusion.entry(key).or_insert(included);
        }
        self.highlighted = self.highlighted.iter().filter_map(follow).collect();
        self.anchor = self.anchor.as_ref().and_then(follow);
        self.focused = self.focused.as_ref().and_then(follow);
    }

    /// How many changes one filter option matches on its own, as Desktop's filter options
    /// show beside each choice.
    pub fn count(&self, changes: &[Change], filter: ChangeFilter) -> usize {
        changes
            .iter()
            .filter(|change| match filter {
                ChangeFilter::Included => self.includes(change),
                ChangeFilter::Excluded => !self.includes(change),
                status => file_status(change) == Some(status),
            })
            .count()
    }

    pub fn matches(&self, change: &Change, lower_query: &str) -> bool {
        let matches_path = lower_query.is_empty()
            || change.path.to_string().to_lowercase().contains(lower_query)
            || change
                .original
                .as_ref()
                .is_some_and(|path| path.to_string().to_lowercase().contains(lower_query));
        matches_path
            && self.filters.iter().all(|filter| match filter {
                ChangeFilter::Included => self.includes(change),
                ChangeFilter::Excluded => !self.includes(change),
                status => file_status(change) == Some(*status),
            })
    }
}

fn file_status(change: &Change) -> Option<ChangeFilter> {
    match change.kind {
        ChangeKind::Untracked => Some(ChangeFilter::New),
        ChangeKind::Tracked if change.index == b'A' || change.worktree == b'A' => {
            Some(ChangeFilter::New)
        }
        ChangeKind::Tracked if change.index == b'D' || change.worktree == b'D' => {
            Some(ChangeFilter::Deleted)
        }
        ChangeKind::Tracked => Some(ChangeFilter::Modified),
        ChangeKind::Renamed | ChangeKind::Conflicted => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GitPath;

    #[test]
    fn filters_intersect_without_changing_inclusion_or_focus() {
        let untracked = Change {
            path: GitPath::new(b"docs/new.txt".to_vec()),
            original: None,
            kind: ChangeKind::Untracked,
            index: b'.',
            worktree: b'?',
            submodule: None,
        };
        let modified = Change {
            path: GitPath::new(b"docs/edit.txt".to_vec()),
            kind: ChangeKind::Tracked,
            worktree: b'M',
            ..untracked.clone()
        };
        let mut state = ChangesState {
            focused: Some(untracked.key()),
            ..ChangesState::default()
        };
        state
            .filters
            .extend([ChangeFilter::New, ChangeFilter::Excluded]);
        assert!(!state.matches(&untracked, "docs"));
        state.toggle_inclusion(&untracked);
        assert!(state.matches(&untracked, "docs"));
        assert!(!state.matches(&untracked, "src"));
        assert!(!state.matches(&modified, "docs"));
        let view = state.visible(&[untracked.clone(), modified.clone()], "DOCS");
        assert_eq!(view.rows, [0]);
        assert_eq!(view.hidden_included, 1);
        let visible = [untracked.key(), modified.key()];
        state.highlight(&untracked.key(), &visible, false, false);
        state.highlight(&modified.key(), &visible, true, false);
        assert_eq!(state.highlighted.len(), 2);
        assert!(state.includes(&modified));
        state.highlight(&untracked.key(), &visible, false, true);
        assert_eq!(state.highlighted.len(), 1);
        state.filters.insert(ChangeFilter::Included);
        assert!(!state.matches(&untracked, "docs"));
        state.filters.clear();
        assert!(state.matches(&untracked, "docs"));
        assert!(!state.includes(&untracked));
        // Taking a row out of the selection leaves the other one to show.
        assert_eq!(state.focused.as_ref(), Some(&modified.key()));
        state.focused = Some(untracked.key());
        state.reconcile(&[modified]);
        assert!(state.focused.is_none());
        assert!(state.includes(&untracked));
    }

    #[test]
    fn a_staged_deletion_and_a_new_file_at_its_path_are_separate_rows() {
        let created = Change {
            path: GitPath::new(b"main.txt".to_vec()),
            original: None,
            kind: ChangeKind::Untracked,
            index: b'.',
            worktree: b'?',
            submodule: None,
        };
        let deleted = Change {
            kind: ChangeKind::Tracked,
            index: b'D',
            worktree: b'.',
            ..created.clone()
        };
        let both = [deleted.clone(), created.clone()];
        let mut state = ChangesState::default();
        state.highlight(&created.key(), &[], false, false);
        state.toggle_inclusion(&created);
        assert!(!state.highlighted.contains(&deleted.key()));
        assert!(state.includes(&deleted) && !state.includes(&created));
        state.reconcile(&both);
        assert_eq!(state.focused, Some(created.key()));

        // Once only one of the two is left, its row keeps the choices.
        let added = Change {
            kind: ChangeKind::Tracked,
            index: b'A',
            worktree: b'.',
            ..created.clone()
        };
        state.reconcile(std::slice::from_ref(&added));
        assert_eq!(state.focused, Some(added.key()));
        assert!(!state.includes(&added));
    }

    #[test]
    fn staged_paths_overlap_files_and_folders() {
        let staged = |path: &str, original: Option<&str>| Change {
            path: GitPath::new(path.into()),
            original: original.map(|path| GitPath::new(path.into())),
            kind: ChangeKind::Tracked,
            index: b'M',
            worktree: b'.',
            submodule: None,
        };
        let status = crate::Status {
            branch: None,
            head: None,
            upstream: None,
            divergence: None,
            changes: vec![staged("docs/a/one.txt", None), staged("new", Some("old"))],
        };
        let paths = status.staged_paths();
        let overlaps = |path: &str| paths.overlaps(&GitPath::new(path.into()));
        for path in ["docs/a/one.txt", "docs/a", "docs", "new/file", "old"] {
            assert!(overlaps(path), "{path}");
        }
        for path in ["docs/a/one", "docs/b", "do", "newer"] {
            assert!(!overlaps(path), "{path}");
        }
        assert_eq!(overlaps("DOCS/A/ONE.TXT"), cfg!(windows));
    }
}
