use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TAB_SIZES: [u8; 9] = [1, 2, 3, 4, 5, 6, 8, 10, 12];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
    HighContrast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Section {
    Accounts,
    Integrations,
    Copilot,
    Git,
    Appearance,
    Notifications,
    Prompts,
    Advanced,
    Accessibility,
}

impl Section {
    /// Desktop's Preferences tabs, in order.
    pub const ALL: [Self; 9] = [
        Self::Accounts,
        Self::Integrations,
        Self::Copilot,
        Self::Git,
        Self::Appearance,
        Self::Notifications,
        Self::Prompts,
        Self::Advanced,
        Self::Accessibility,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Accounts => "Accounts",
            Self::Integrations => "Integrations",
            Self::Copilot => "Copilot",
            Self::Git => "Git",
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Prompts => "Prompts",
            Self::Advanced => "Advanced",
            Self::Accessibility => "Accessibility",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Profile,
    ChangesView,
    HistoryView,
    PullRequestView,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    AllHosts,
    MacOs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Spellcheck,
    ExternalTools,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Capabilities {
    pub spellcheck: bool,
    pub external_tools: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UncommittedStrategy {
    Ask,
    Stash,
    Move,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Value {
    Toggle(bool),
    TabSize(u8),
    Text(String),
    Theme(Theme),
    Strategy(UncommittedStrategy),
    Date(crate::DateFormat),
    Time(crate::TimeFormat),
    Number(crate::NumberFormat),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Key {
    Theme,
    PromptDiscard,
    PromptRemove,
    PromptForcePush,
    PromptPermanentDiscard,
    PromptDiscardStash,
    PromptCheckoutCommit,
    PromptUndoCommit,
    PromptFilteredCommit,
    PromptCommitMessageOverride,
    PromptWorktreeRemoval,
    PromptMoveToApplications,
    UncommittedStrategy,
    TabSize,
    AbsoluteDates,
    UnderlineLinks,
    DateFormat,
    TimeFormat,
    NumberFormat,
    CommitLength,
    Spellcheck,
    RepositoryIndicators,
    AuthorAvatars,
    Worktrees,
    ChangesWhitespace,
    HistoryWhitespace,
    PullRequestWhitespace,
    DiffMarks,
    CustomEditor,
    CustomShell,
    UseCustomEditor,
    UseCustomShell,
    ReviewCommits,
    Editor,
    Shell,
    CustomEditorArguments,
    CustomShellArguments,
}

pub struct Setting {
    pub key: Key,
    pub label: &'static str,
    pub section: Section,
    pub scope: Scope,
    pub visibility: Visibility,
    pub capability: Option<Capability>,
    pub default: Value,
}

impl Setting {
    pub fn visible_on(&self, macos: bool) -> bool {
        self.visibility == Visibility::AllHosts || macos
    }

    pub fn available(&self, capabilities: Capabilities) -> bool {
        match self.capability {
            Some(Capability::Spellcheck) => capabilities.spellcheck,
            Some(Capability::ExternalTools) => capabilities.external_tools,
            None => true,
        }
    }

    fn accepts(&self, value: &Value) -> bool {
        match (&self.default, value) {
            (Value::Toggle(_), Value::Toggle(_))
            | (Value::Theme(_), Value::Theme(_))
            | (Value::Strategy(_), Value::Strategy(_))
            | (Value::Date(_), Value::Date(_))
            | (Value::Time(_), Value::Time(_))
            | (Value::Number(_), Value::Number(_)) => true,
            (Value::TabSize(_), Value::TabSize(n)) => TAB_SIZES.contains(n),
            (Value::Text(_), Value::Text(text)) => text.len() <= 4096 && !text.contains('\0'),
            _ => false,
        }
    }
}

impl Key {
    /// Every setting, in the order Preferences lists them.
    pub const ALL: [Self; 37] = [
        Self::Theme,
        // Desktop's Prompts order (`app/src/ui/preferences/prompts.tsx`).
        Self::PromptRemove,
        Self::PromptDiscard,
        Self::PromptPermanentDiscard,
        Self::PromptDiscardStash,
        Self::PromptCheckoutCommit,
        Self::PromptForcePush,
        Self::PromptUndoCommit,
        Self::PromptCommitMessageOverride,
        Self::PromptWorktreeRemoval,
        Self::PromptFilteredCommit,
        Self::PromptMoveToApplications,
        Self::UncommittedStrategy,
        // Desktop's Formatting group, then the rest of Appearance.
        Self::DateFormat,
        Self::TimeFormat,
        Self::NumberFormat,
        Self::AbsoluteDates,
        Self::TabSize,
        Self::UnderlineLinks,
        Self::CommitLength,
        Self::Spellcheck,
        Self::RepositoryIndicators,
        Self::AuthorAvatars,
        Self::Worktrees,
        Self::ChangesWhitespace,
        Self::HistoryWhitespace,
        Self::PullRequestWhitespace,
        Self::DiffMarks,
        Self::CustomEditor,
        Self::CustomShell,
        Self::UseCustomEditor,
        Self::UseCustomShell,
        Self::ReviewCommits,
        Self::Editor,
        Self::Shell,
        Self::CustomEditorArguments,
        Self::CustomShellArguments,
    ];

    pub fn setting(self) -> Setting {
        use Key::*;
        use Section::*;
        use Value::{TabSize as Size, Text, Toggle};
        let (label, section, scope, capability, default) = match self {
            Theme => (
                "Theme",
                Appearance,
                Scope::Profile,
                None,
                Value::Theme(crate::Theme::System),
            ),
            PromptDiscard => (
                "Discarding changes",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptRemove => (
                "Removing repositories",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptForcePush => ("Force pushing", Prompts, Scope::Profile, None, Toggle(true)),
            PromptPermanentDiscard => (
                "Discarding changes permanently",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptDiscardStash => (
                "Discarding stash",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptCheckoutCommit => (
                "Checking out a commit",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptUndoCommit => ("Undo commit", Prompts, Scope::Profile, None, Toggle(true)),
            PromptFilteredCommit => (
                "Committing changes hidden by filter",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptCommitMessageOverride => (
                "Overriding commit message with generated message",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptWorktreeRemoval => (
                "Removing worktrees",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            PromptMoveToApplications => (
                "Offer to move the app to Applications",
                Prompts,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            UncommittedStrategy => (
                "If I have changes and I switch branches...",
                Prompts,
                Scope::Profile,
                None,
                Value::Strategy(crate::UncommittedStrategy::Ask),
            ),
            TabSize => ("Diff tab size", Appearance, Scope::Profile, None, Size(4)),
            DateFormat => (
                "Date format",
                Appearance,
                Scope::Profile,
                None,
                Value::Date(crate::DateFormat::default()),
            ),
            TimeFormat => (
                "Time format",
                Appearance,
                Scope::Profile,
                None,
                Value::Time(crate::TimeFormat::default()),
            ),
            NumberFormat => (
                "Number format",
                Appearance,
                Scope::Profile,
                None,
                Value::Number(crate::NumberFormat::default()),
            ),
            AbsoluteDates => (
                "Prefer absolute dates over relative",
                Appearance,
                Scope::Profile,
                None,
                Toggle(false),
            ),
            UnderlineLinks => (
                "Underline links",
                Accessibility,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            CommitLength => (
                "Show commit length warning",
                Prompts,
                Scope::Profile,
                None,
                Toggle(false),
            ),
            Spellcheck => (
                "Check spelling",
                Advanced,
                Scope::Profile,
                Some(Capability::Spellcheck),
                Toggle(true),
            ),
            RepositoryIndicators => (
                "Show status icons in the repository list",
                Advanced,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            // Desktop always asks GitHub for a picture by the author's email address;
            // this lets the address stay local, with initials in its place.
            AuthorAvatars => (
                "Show commit authors' pictures from GitHub",
                Advanced,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            Worktrees => (
                "Always show worktree list",
                Appearance,
                Scope::Profile,
                None,
                Toggle(false),
            ),
            ChangesWhitespace => (
                "Ignore whitespace in Changes",
                Appearance,
                Scope::ChangesView,
                None,
                Toggle(false),
            ),
            HistoryWhitespace => (
                "Ignore whitespace in History",
                Appearance,
                Scope::HistoryView,
                None,
                Toggle(false),
            ),
            PullRequestWhitespace => (
                "Ignore whitespace in pull requests",
                Appearance,
                Scope::PullRequestView,
                None,
                Toggle(false),
            ),
            DiffMarks => (
                "Show check marks in the diff",
                Accessibility,
                Scope::Profile,
                None,
                Toggle(true),
            ),
            CustomEditor => (
                "Custom editor",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Text(String::new()),
            ),
            CustomShell => (
                "Custom shell",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Text(String::new()),
            ),
            UseCustomEditor => (
                "Use a custom editor",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Toggle(false),
            ),
            UseCustomShell => (
                "Use a custom shell",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Toggle(false),
            ),
            // The chosen program's name in `InstalledTools`; empty until one is chosen.
            Editor => (
                "External editor",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Text(String::new()),
            ),
            Shell => (
                "Shell",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Text(String::new()),
            ),
            CustomEditorArguments => (
                "Custom editor arguments",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Text(crate::TARGET_PATH.into()),
            ),
            CustomShellArguments => (
                "Custom shell arguments",
                Integrations,
                Scope::Profile,
                Some(Capability::ExternalTools),
                Text(String::new()),
            ),
            // Desktop commits directly; the native review step is opt-in.
            ReviewCommits => (
                "Review commits before committing",
                Git,
                Scope::Profile,
                None,
                Toggle(false),
            ),
        };
        Setting {
            key: self,
            label,
            section,
            scope,
            visibility: if self == PromptMoveToApplications {
                Visibility::MacOs
            } else {
                Visibility::AllHosts
            },
            capability,
            default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Onboarding {
    #[default]
    Welcome,
    Terms,
    Privacy,
    Identity,
    Ready,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    overrides: BTreeMap<Key, Value>,
    pub window: Option<crate::Rect>,
    /// The width chosen for the sidebar. A small window shows it narrower.
    pub sidebar: i32,
    /// The width chosen for a commit's changed files, likewise.
    pub commit_files: i32,
    pub onboarding: Onboarding,
    pub telemetry_opt_in: Option<bool>,
    pub tutorial_step: u8,
    pub github_check_watches: Vec<crate::GitHubCheckWatch>,
    pub github_tutorial: Option<crate::GitHubTutorial>,
    pub github_prune_reports: Vec<crate::GitHubPruneReport>,
    pub copilot_conflict_account: Option<String>,
    pub copilot_accounts: Vec<crate::CopilotConfiguration>,
    pub active_copilot_account: Option<String>,
    pub copilot_app_executable: Option<std::path::PathBuf>,
    /// The repository selected last, reopened at the next start as Desktop does.
    pub last_repository: Option<crate::RepositoryId>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            overrides: BTreeMap::new(),
            window: None,
            sidebar: 260,
            commit_files: 300,
            onboarding: Onboarding::Welcome,
            telemetry_opt_in: None,
            tutorial_step: 0,
            github_check_watches: Vec::new(),
            github_tutorial: None,
            github_prune_reports: Vec::new(),
            copilot_conflict_account: None,
            copilot_accounts: Vec::new(),
            active_copilot_account: None,
            copilot_app_executable: None,
            last_repository: None,
        }
    }
}

impl Preferences {
    pub fn value(&self, key: Key) -> Value {
        let setting = key.setting();
        self.overrides
            .get(&key)
            .filter(|value| setting.accepts(value))
            .cloned()
            .unwrap_or(setting.default)
    }

    pub fn set(&mut self, key: Key, value: Value) -> bool {
        if !key.setting().accepts(&value) {
            return false;
        }
        self.overrides.insert(key, value);
        true
    }

    pub fn reset(&mut self, section: Section) {
        self.overrides
            .retain(|key, _| key.setting().section != section);
        if section == Section::Appearance {
            self.sidebar = Self::default().sidebar;
            self.commit_files = Self::default().commit_files;
        }
        if section == Section::Copilot {
            self.copilot_conflict_account = None;
        }
    }

    pub fn always_use_copilot_for_conflicts(&self, account: &str) -> bool {
        self.copilot_conflict_account.as_deref() == Some(account)
    }

    pub fn theme(&self) -> Theme {
        match self.value(Key::Theme) {
            Value::Theme(theme) => theme,
            _ => Theme::System,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copilot_conflict_consent_is_persisted_and_account_bound() {
        let mut settings: Preferences = serde_json::from_str("{}").unwrap();
        assert!(!settings.always_use_copilot_for_conflicts("account"));
        settings.copilot_conflict_account = Some("account".into());
        let mut settings: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert!(settings.always_use_copilot_for_conflicts("account"));
        assert!(!settings.always_use_copilot_for_conflicts("other account"));
        settings.reset(Section::Copilot);
        assert!(!settings.always_use_copilot_for_conflicts("account"));
    }

    #[test]
    fn unavailable_setting_preserves_selection_and_section_reset_is_local() {
        let mut settings = Preferences::default();
        assert!(!settings.set(Key::TabSize, Value::TabSize(0)));
        assert!(!settings.set(Key::PromptDiscard, Value::TabSize(4)));
        assert!(settings.set(Key::PromptDiscard, Value::Toggle(false)));
        assert!(settings.set(Key::Spellcheck, Value::Toggle(false)));
        assert!(!Key::Spellcheck.setting().available(Capabilities::default()));
        assert!(!Key::PromptMoveToApplications.setting().visible_on(false));
        assert!(Key::PromptMoveToApplications.setting().visible_on(true));
        assert_eq!(
            Key::PullRequestWhitespace.setting().scope,
            Scope::PullRequestView
        );
        assert!(Key::Spellcheck.setting().available(Capabilities {
            spellcheck: true,
            external_tools: false
        }));
        assert!(settings.set(Key::Theme, Value::Theme(Theme::Dark)));
        settings.onboarding = Onboarding::Identity;
        settings.tutorial_step = 2;
        settings.reset(Section::Appearance);
        assert_eq!(settings.theme(), Theme::System);
        assert_eq!(settings.value(Key::Spellcheck), Value::Toggle(false));
        assert_eq!(settings.value(Key::PromptDiscard), Value::Toggle(false));
        assert_eq!(settings.onboarding, Onboarding::Identity);
        assert_eq!(settings.tutorial_step, 2);
    }
}
