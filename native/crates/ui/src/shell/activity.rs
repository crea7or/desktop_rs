//! What the shell is doing right now, and what that allows.
//!
//! Controls used to combine `local_task`, `folder_prompt`, `quitting`, `overlay` and
//! `session_task` checks by hand, each in a slightly different mix. `Activity` is a snapshot
//! of those facts with named rules, so a new kind of work changes one place.

use super::{Overlay, Shell};

/// A snapshot of the shell's long-running work and modal state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Activity {
    /// A local write (commit, checkout, stash, network transfer, …) is running.
    pub(super) writing: bool,
    /// A repository session read is running.
    pub(super) reading: bool,
    /// A refresh is queued behind the running work.
    pub(super) refresh_queued: bool,
    /// The native folder picker is open.
    pub(super) folder_prompt: bool,
    /// A repository registration is being changed.
    pub(super) registration_edit: bool,
    /// The window is closing.
    pub(super) quitting: bool,
    /// The open overlay, if any.
    pub(super) overlay: Option<Overlay>,
}

impl Activity {
    /// No local write is running. Most actions that start Git work need this.
    pub(super) fn idle(self) -> bool {
        !self.writing
    }

    /// A local write is running.
    pub(super) fn busy(self) -> bool {
        self.writing
    }

    /// The window accepts input: no write, no folder picker and not closing.
    pub(super) fn interactive(self) -> bool {
        !self.writing && !self.folder_prompt && !self.quitting
    }

    /// The main surfaces accept input: interactive with no overlay open.
    pub(super) fn navigable(self) -> bool {
        self.interactive() && self.overlay.is_none()
    }

    /// No write runs and the window is not closing; a folder picker may be open.
    pub(super) fn accepts_writes(self) -> bool {
        !self.writing && !self.quitting
    }

    /// Nothing is running or open: navigable, settled and no registration change. Work the
    /// app starts on its own (check notices, automatic suggestions) waits for this.
    pub(super) fn undisturbed(self) -> bool {
        self.navigable() && self.settled() && !self.registration_edit
    }

    /// Neither a write nor a session read is running.
    pub(super) fn settled(self) -> bool {
        !self.writing && !self.reading
    }

    /// Settled with no refresh waiting behind the finished work.
    pub(super) fn quiet(self) -> bool {
        self.settled() && !self.refresh_queued
    }

    /// Whether a command may run. While a write runs or a dialog is open only Quit may;
    /// while closing, picking a folder or changing a registration nothing may. The app menu
    /// is the one overlay that leaves commands available.
    pub(super) fn admits_commands(self, quit: bool) -> bool {
        if self.writing {
            return quit;
        }
        if self.quitting || self.folder_prompt || self.registration_edit {
            return false;
        }
        if self.overlay.is_some_and(|overlay| overlay != Overlay::Menu) {
            return quit;
        }
        true
    }
}

impl Shell {
    pub(super) fn activity(&self) -> Activity {
        Activity {
            writing: self.local_task.is_some(),
            reading: self.session_task.is_some(),
            refresh_queued: self.refresh_pending,
            folder_prompt: self.folder_prompt.is_some(),
            registration_edit: self.registration_edit,
            quitting: self.quitting,
            overlay: self.overlay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_follow_the_running_work() {
        let idle = Activity::default();
        assert!(idle.idle() && idle.interactive() && idle.navigable() && idle.quiet());
        assert!(idle.admits_commands(false));

        let writing = Activity {
            writing: true,
            ..idle
        };
        assert!(writing.busy() && !writing.interactive() && !writing.settled());
        assert!(!writing.admits_commands(false) && writing.admits_commands(true));

        let reading = Activity {
            reading: true,
            ..idle
        };
        assert!(reading.idle() && reading.navigable() && !reading.settled());

        let queued = Activity {
            refresh_queued: true,
            ..idle
        };
        assert!(queued.settled() && !queued.quiet());

        let picking = Activity {
            folder_prompt: true,
            ..idle
        };
        assert!(picking.idle() && !picking.interactive());
        assert!(!picking.admits_commands(true));

        let quitting = Activity {
            quitting: true,
            ..idle
        };
        assert!(!quitting.interactive() && !quitting.admits_commands(true));

        let editing = Activity {
            registration_edit: true,
            ..idle
        };
        assert!(editing.interactive() && !editing.admits_commands(false));
        assert!(!editing.undisturbed() && !reading.undisturbed() && idle.undisturbed());
        assert!(picking.accepts_writes() && !quitting.accepts_writes());
    }

    #[test]
    fn only_the_app_menu_leaves_commands_available() {
        let menu = Activity {
            overlay: Some(Overlay::Menu),
            ..Activity::default()
        };
        assert!(menu.interactive() && !menu.navigable());
        assert!(menu.admits_commands(false));

        let dialog = Activity {
            overlay: Some(Overlay::Preferences),
            ..Activity::default()
        };
        assert!(!dialog.navigable());
        assert!(!dialog.admits_commands(false) && dialog.admits_commands(true));
    }
}
