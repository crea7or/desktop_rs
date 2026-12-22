//! The data behind Desktop's repository list foldout (`app/src/ui/repositories-list`): each
//! repository's group and indicators, read in the background when the list opens.

use super::*;
use desktop_core::RepositorySummary;

/// Desktop shows a Recent group once the list is longer than this.
const RECENT_THRESHOLD: usize = 7;
/// How many recently opened repositories the Recent group holds.
const RECENT_LENGTH: usize = 3;

/// A group heading of the repository list, in Desktop's order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RepositoryGroup {
    Recent,
    /// A GitHub.com owner, compared case-insensitively; holds the login as shown.
    Owner(String, String),
    Other,
}

impl RepositoryGroup {
    pub(super) fn label(&self) -> &str {
        match self {
            Self::Recent => "Recent",
            Self::Owner(_, login) => login,
            Self::Other => "Other",
        }
    }
}

impl Shell {
    /// Reads every registered repository's origin, ahead/behind and changes in the
    /// background, replacing the previous summaries when done.
    pub(super) fn refresh_repository_summaries(&mut self, cx: &mut Context<Self>) {
        let Some(access) = &self.services.repositories else {
            return;
        };
        let service = Arc::clone(&access.service);
        let registrations = access.registrations.clone();
        let token = CancelToken::default();
        let worker = cx.background_spawn(async move {
            registrations
                .iter()
                .filter_map(|registration| {
                    service
                        .summary(registration, &token)
                        .ok()
                        .map(|summary| (registration.id, summary))
                })
                .collect::<HashMap<_, _>>()
        });
        self.summaries_task = Some(cx.spawn(async move |weak, cx| {
            let summaries = worker.await;
            let _ = weak.update(cx, |shell, cx| {
                shell.summaries_task = None;
                shell.repository_summaries = summaries;
                cx.notify();
            });
        }));
    }

    /// The open repository's indicators come from its live inspection; others from the
    /// last background read.
    fn repository_indicators(&self, id: RepositoryId) -> (Option<(u64, u64)>, bool) {
        if self.active == Some(id)
            && let Some(inspection) = self.inspection()
        {
            return (
                inspection.status.divergence,
                !inspection.status.changes.is_empty(),
            );
        }
        self.repository_summaries
            .get(&id)
            .map_or((None, false), |summary| {
                (summary.divergence, summary.changed)
            })
    }

    pub(super) fn repository_row_indicators(&self, id: RepositoryId) -> (u64, u64, bool) {
        let (divergence, changed) = self.repository_indicators(id);
        let (ahead, behind) = divergence.unwrap_or_default();
        (ahead, behind, changed)
    }

    /// Notes an opened repository for the Recent group, most recent first.
    pub(super) fn remember_recent_repository(&mut self, id: RepositoryId) {
        self.recent_repositories.retain(|recent| *recent != id);
        self.recent_repositories.insert(0, id);
        self.recent_repositories.truncate(RECENT_LENGTH);
    }

    /// Desktop's groups for the given repositories: Recent (for long lists), one per
    /// GitHub.com owner, then Other; each sorted by name, case-insensitively.
    pub(super) fn group_repositories<'a>(
        &self,
        registrations: &[&'a Registration],
        total: usize,
    ) -> Vec<(RepositoryGroup, Vec<&'a Registration>)> {
        let mut groups: std::collections::BTreeMap<RepositoryGroup, Vec<&Registration>> =
            Default::default();
        for registration in registrations {
            if total > RECENT_THRESHOLD && self.recent_repositories.contains(&registration.id) {
                groups
                    .entry(RepositoryGroup::Recent)
                    .or_default()
                    .push(registration);
            }
            let owner = self
                .repository_summaries
                .get(&registration.id)
                .and_then(RepositorySummary::github_owner);
            let group = owner.map_or(RepositoryGroup::Other, |login| {
                RepositoryGroup::Owner(login.to_lowercase(), login)
            });
            groups.entry(group).or_default().push(registration);
        }
        groups
            .into_iter()
            .map(|(group, mut rows)| {
                rows.sort_by_cached_key(|registration| {
                    inspection::registration_label(registration).to_lowercase()
                });
                (group, rows)
            })
            .collect()
    }
}
