use crate::{Change, ChangeKind, GitPath};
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
    pub focused: Option<GitPath>,
    pub filters: HashSet<ChangeFilter>,
    pub highlighted: HashSet<GitPath>,
    anchor: Option<GitPath>,
    inclusion: HashMap<GitPath, bool>,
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

    pub fn highlight(&mut self, path: &GitPath, visible: &[GitPath], extend: bool, toggle: bool) {
        self.focused = Some(path.clone());
        if extend
            && let Some(anchor) = &self.anchor
            && let Some(start) = visible.iter().position(|candidate| candidate == anchor)
            && let Some(end) = visible.iter().position(|candidate| candidate == path)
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
        if !self.highlighted.remove(path) {
            self.highlighted.insert(path.clone());
        }
        self.anchor = Some(path.clone());
    }

    pub fn includes(&self, change: &Change) -> bool {
        self.inclusion
            .get(&change.path)
            .copied()
            .unwrap_or_else(|| {
                change.submodule.is_none_or(|state| state[1] == b'C')
                    || change.index == b'A'
                    || change.index == b'D'
                    || change.worktree == b'D'
            })
    }

    pub fn toggle_inclusion(&mut self, change: &Change) {
        self.inclusion
            .insert(change.path.clone(), !self.includes(change));
    }

    pub fn include(&mut self, path: GitPath, included: bool) {
        self.inclusion.insert(path, included);
    }

    pub fn reconcile(&mut self, changes: &[Change]) {
        if self.focused.is_none() && self.highlighted.is_empty() && self.inclusion.is_empty() {
            return;
        }
        let current: HashSet<_> = changes.iter().map(|change| &change.path).collect();
        self.inclusion.retain(|path, _| current.contains(path));
        self.highlighted.retain(|path| current.contains(path));
        if self
            .anchor
            .as_ref()
            .is_some_and(|path| !current.contains(path))
        {
            self.anchor = None;
        }
        if self
            .focused
            .as_ref()
            .is_some_and(|path| !current.contains(path))
        {
            self.focused = None;
        }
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
            focused: Some(untracked.path.clone()),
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
        let visible = [untracked.path.clone(), modified.path.clone()];
        state.highlight(&untracked.path, &visible, false, false);
        state.highlight(&modified.path, &visible, true, false);
        assert_eq!(state.highlighted.len(), 2);
        assert!(state.includes(&modified));
        state.highlight(&untracked.path, &visible, false, true);
        assert_eq!(state.highlighted.len(), 1);
        state.filters.insert(ChangeFilter::Included);
        assert!(!state.matches(&untracked, "docs"));
        state.filters.clear();
        assert!(state.matches(&untracked, "docs"));
        assert!(!state.includes(&untracked));
        assert_eq!(state.focused.as_ref(), Some(&untracked.path));
        state.reconcile(&[modified]);
        assert!(state.focused.is_none());
        assert!(state.includes(&untracked));
    }
}
