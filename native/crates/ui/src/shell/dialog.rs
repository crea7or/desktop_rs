//! State that lives only while a dialog, menu or picker is open.
//!
//! `Shell::dismiss` replaces the whole value, so a new dialog's state is cleared with the
//! rest instead of by a line someone has to remember. Dropping it cancels the work it started.

use super::*;

#[derive(Default)]
pub(super) struct DialogState {
    /// The local branch being renamed in place in the branch foldout, with its name field.
    pub(super) branch_rename: Option<(desktop_core::Reference, Entity<InputState>, Subscription)>,
    /// The repository row whose Desktop context menu is open, and where it opened.
    pub(super) repository_menu: Option<(RepositoryId, gpui::Point<gpui::Pixels>)>,
    pub(super) credential_dialog: Option<super::credentials::CredentialDialog>,
    /// The branch-foldout row whose extra actions are shown.
    pub(super) expanded_reference: Option<String>,
    /// Desktop's Add menu beside the repository filter is open.
    pub(super) add_repository_menu: bool,
    pub(super) tutorial_identity_review: Option<(RepositoryId, String)>,
    pub(super) github: Option<super::github::PullRequests>,
    pub(super) worktree_list: Option<Result<Vec<desktop_core::WorktreeEntry>, String>>,
    pub(super) worktree_task: Option<Task<()>>,
    pub(super) worktree_choice: Option<desktop_core::WorktreeEntry>,
    pub(super) history_destination: Option<super::operations::HistoryDestination>,
    pub(super) row_menu: Option<super::inspection::RowMenu>,
    pub(super) local_confirmation: Option<(Registration, LocalRequest, String)>,
    pub(super) assisted_consent: Option<super::assisted::AssistedConsent>,
    pub(super) copilot_suggestion: Option<super::suggestions::SuggestionPanel>,
    pub(super) assisted_cancel: Option<CancelToken>,
    pub(super) stash_listing: Option<super::local::StashListing>,
    pub(super) remote_inventory: Option<Result<desktop_core::RemoteInventory, String>>,
    pub(super) pending_tags: Option<(String, Result<Vec<desktop_core::PendingTag>, String>)>,
    pub(super) remote_editor: Option<super::remotes::RemoteEditor>,
    pub(super) remote_task: Option<(Task<()>, CancelToken)>,
    pub(super) recovery_review: Option<Result<desktop_core::RecoveryReview, String>>,
    pub(super) identity_settings: Option<Result<desktop_core::CommitIdentity, String>>,
    /// The branch chosen in the merge, squash or rebase dialog, with its comparison.
    pub(super) merge_choice: Option<super::operations::MergeChoice>,
    /// The merge dialog's operation menu (Desktop's DropdownSelectButton) is open.
    pub(super) merge_options_open: bool,
}

impl Drop for DialogState {
    fn drop(&mut self) {
        if let Some(dialog) = &self.credential_dialog {
            dialog.cancel.cancel();
        }
        if let Some(cancel) = &self.assisted_cancel {
            cancel.cancel();
        }
        if let Some((_, cancel)) = &self.remote_task {
            cancel.cancel();
        }
    }
}
