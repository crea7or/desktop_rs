mod assisted;
mod changes;
mod copilot_assistance;
mod credentials;
mod error;
mod external_tools;
mod formatting;
mod github;
mod graph;
mod local;
mod preferences;
mod process;
mod repository;
mod session;
mod window;

pub use assisted::*;
pub use changes::*;
pub use copilot_assistance::*;
pub use credentials::*;
pub use desktop_diff as diff;
pub use error::*;
pub use external_tools::*;
pub use formatting::*;
pub use github::*;
pub use graph::*;
pub use local::*;
pub use preferences::*;
pub use process::*;
pub use repository::*;
pub use session::*;
pub use window::*;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Activation {
    ShowWindow,
    OpenRepository(PathBuf),
    OpenGitHub(GitHubLink),
    OpenCheckNotice(String),
    CloneRepository { url: String, branch: Option<String> },
}

pub fn valid_check_notice_tag(value: &str) -> bool {
    value.len() <= 64
        && value.strip_prefix("check-").is_some_and(|id| {
            let Some((process, epoch)) = id.split_once('-') else {
                return false;
            };
            !process.is_empty()
                && !epoch.is_empty()
                && process
                    .bytes()
                    .chain(epoch.bytes())
                    .all(|byte| byte.is_ascii_digit())
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    pub id: RepositoryId,
    pub path: PathBuf,
    pub alias: Option<String>,
    pub git_dir: Option<PathBuf>,
    pub location: Option<RegistrationLocation>,
}

impl Registration {
    pub fn can_open_main(&self) -> bool {
        self.location.as_ref().map_or_else(
            || {
                self.git_dir
                    .as_ref()
                    .and_then(|path| path.parent())
                    .and_then(|path| path.file_name())
                    .is_some_and(|name| name == "worktrees")
            },
            |location| location.main_path.is_some(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationLocation {
    pub git_identity: [u8; 16],
    pub common_identity: [u8; 16],
    pub main_path: Option<PathBuf>,
}

/// A spell checker for text the user writes. Ranges are UTF-8 byte ranges, in order.
pub trait Spelling {
    fn misspelled(&self, text: &str) -> Vec<std::ops::Range<usize>>;

    /// What `word` may have been meant to be, best first.
    fn suggestions(&self, word: &str) -> Vec<String>;

    /// Accept `word` from now on, in every app that uses the same dictionary.
    fn learn(&self, word: &str);
}

/// Reads the dictionaries, which takes a while; `None` when there are none.
pub type LoadSpelling = Box<dyn FnOnce() -> Option<Box<dyn Spelling + Send>> + Send>;

#[derive(Default)]
pub struct QuitPolicy {
    pub mutation_active: bool,
    confirmed: bool,
}

impl QuitPolicy {
    pub fn request(&self) -> bool {
        !self.mutation_active || self.confirmed
    }

    pub fn resolve(&mut self, confirm: bool) {
        self.confirmed = confirm;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_operation_requires_resolution_and_cancel_keeps_owner() {
        let mut policy = QuitPolicy {
            mutation_active: true,
            ..QuitPolicy::default()
        };
        assert!(!policy.request());
        policy.resolve(false);
        assert!(!policy.request());
        policy.resolve(true);
        assert!(policy.request());
    }
}
