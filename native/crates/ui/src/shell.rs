use crate::controls::{Palette, button, status};
use anyhow::Result;
use desktop_core::{
    CancelToken, Capabilities, Change, ChangesState, Key, LocalRequest, ObjectId, Onboarding,
    Preferences, QuitPolicy, Rect, Registration, RepositoryId, RepositoryService, Section, Session,
    SessionService, SessionState, Theme, UncommittedStrategy, Value, sidebar_width,
};
use gpui::{
    App, Bounds, Context, ElementId, Entity, FocusHandle, Focusable, KeyBinding, MouseButton,
    PathPromptOptions, Pixels, Role, SharedString, Subscription, Task, Toggled, Window,
    WindowAppearance, WindowBounds, actions, div, point, prelude::*, px, size, text, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[cfg(test)]
mod tests;

mod activity;
mod app_menu;
mod assisted;
mod check_notifications;
mod comparison;
mod copilot_settings;
mod credentials;
mod github;
mod image_review;
mod inspection;
mod local;
mod operations;
mod preference_sections;
mod push_recovery;
mod refresh;
mod remotes;
mod repository_actions;
mod repository_list;
mod repository_settings;
mod review;
mod spelling;
mod suggestions;
mod title_bar;
mod tutorial;
mod views;
mod worktrees;

actions!(
    foundation,
    [
        NextFocus,
        PreviousFocus,
        CancelOverlay,
        OpenMenu,
        OpenFileMenu,
        OpenViewMenu,
        OpenRepositoryMenu,
        OpenBranchMenu,
        OpenHelpMenu,
        OpenEditMenu,
        OpenRepositories,
        OpenFolder,
        OpenPreferences,
        ShowChanges,
        ShowHistory,
        FindDiff,
        Refresh,
        SubmitDraft,
        Quit,
        GrowSidebar,
        ShrinkSidebar,
        ShowBranches,
        NewRepository,
        CloneRepository,
        Push,
        Pull,
        Fetch,
        ShowInFileManager,
        OpenInEditor,
        OpenInTerminal,
        ViewOnGitHub,
    ]
);

const REPOSITORIES: [(RepositoryId, &str); 4] = [
    (RepositoryId(1), "Example project"),
    (RepositoryId(2), "Second project"),
    (RepositoryId(3), "Missing project"),
    (RepositoryId(4), "Unavailable project"),
];

const BRANCHES: [&str; 3] = ["main", "integration", "prototype"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Changes,
    History,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overlay {
    Menu,
    Repositories,
    Branches,
    PullRequests,
    GitHubTutorial,
    CompareBranches,
    MergeBranches,
    SquashBranches,
    RebaseBranches,
    HistoryDestination,
    Worktrees,
    CreateWorktree,
    MoveWorktree,
    RemoveWorktree,
    ChangeListOptions,
    RowMenu,
    ForgetMissing,
    ForgetLocal,
    RepositoryAlias,
    Preferences,
    ConfirmDraft,
    ConfirmLocal,
    AssistedConsent,
    CopilotSuggestion,
    LocalTools,
    Stashes,
    StashFiles,
    SyncActions,
    Remotes,
    PendingTags,
    RemoteEditor,
    Recovery,
    CommitIdentity,
    CreateLocal,
    CloneLocal,
    Credentials,
    Error,
    Quit,
    About,
}

#[derive(Clone, Copy)]
enum Command {
    OpenMenu,
    Repositories,
    Branches,
    Preferences,
    RenameRepository,
    Changes,
    History,
    Refresh,
    Submit,
    Quit,
    Browse,
    MoreWidth,
    LessWidth,
}

enum RepositoryFolder {
    Picker(Option<Registration>),
    Dropped(std::path::PathBuf),
    Main(Registration),
}

pub struct ShellServices {
    pub sessions: Arc<dyn SessionService>,
    pub repositories: Option<RepositoryAccess>,
    pub github: Option<Arc<dyn desktop_core::GitHubService>>,
    pub github_check_poll_interval: Option<std::time::Duration>,
    pub github_toast: Option<GitHubToast>,
    pub assisted: Option<Arc<dyn desktop_core::AssistedProposalSource>>,
    pub managed_copilot: Option<Arc<dyn desktop_core::ManagedCopilot>>,
    pub save: Arc<dyn Fn(Preferences) -> Result<()> + Send + Sync>,
    pub capabilities: Capabilities,
}

pub struct RepositoryAccess {
    pub service: Arc<dyn RepositoryService>,
    pub registrations: Vec<Registration>,
    pub initial: Option<RepositoryId>,
    pub tool_label: String,
}

pub type GitHubToast = Arc<dyn Fn(&str, bool) -> bool + Send + Sync>;

struct CommitDraft {
    summary: Entity<InputState>,
    description: Entity<TextareaState>,
    coauthors: Entity<InputState>,
    sign_off: bool,
    amend: bool,
    allow_empty: bool,
    show_coauthors: bool,
    _summary_subscription: Subscription,
}

impl CommitDraft {
    fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let summary = cx.new(|cx| InputState::new(window, cx).placeholder("Summary (required)"));
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(5)
                .placeholder("Description")
        });
        let subscription =
            cx.subscribe_in(&summary, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        Self {
            summary,
            description,
            coauthors: cx.new(|cx| InputState::new(window, cx).placeholder("Name <email>, …")),
            sign_off: false,
            amend: false,
            allow_empty: false,
            show_coauthors: false,
            _summary_subscription: subscription,
        }
    }
}

pub struct Shell {
    services: ShellServices,
    settings: Preferences,
    session: Session,
    active: Option<RepositoryId>,
    /// The resolved commit author for the active repository, shown as the commit avatar.
    commit_author: Option<(RepositoryId, Option<desktop_core::IdentityPerson>)>,
    commit_author_pending: bool,
    /// Where the commit options menu opened, while it is open.
    commit_options_at: Option<gpui::Point<gpui::Pixels>>,
    tab: Tab,
    branch: &'static str,
    overlay: Option<Overlay>,
    worktree_list: Option<Result<Vec<desktop_core::WorktreeEntry>, String>>,
    worktree_task: Option<Task<()>>,
    worktree_choice: Option<desktop_core::WorktreeEntry>,
    previous_focus: Option<FocusHandle>,
    /// The element focused while no overlay was open: where the Edit menu's commands go.
    edit_focus: Option<FocusHandle>,
    /// Every setting as Options found it when it opened. Cancel puts these back; Save drops
    /// them, as Desktop's Options dialog does.
    preferences_snapshot: Option<Vec<(Key, Value)>>,
    root_focus: FocusHandle,
    overlay_focus: FocusHandle,
    splitter_focus: FocusHandle,
    inspection_lists: inspection::InspectionLists,
    row_menu: Option<inspection::RowMenu>,
    /// The branch-foldout row whose extra actions are shown.
    expanded_reference: Option<String>,
    /// Desktop's Add menu beside the repository filter is open.
    add_repository_menu: bool,
    /// The repository row whose Desktop context menu is open, and where it opened.
    repository_menu: Option<(RepositoryId, gpui::Point<gpui::Pixels>)>,
    /// Focus for the context menus that open at the pointer, so Escape reaches them.
    pointer_menu_focus: FocusHandle,
    /// The local branch being renamed in place in the branch foldout, with its name field.
    branch_rename: Option<(desktop_core::Reference, Entity<InputState>, Subscription)>,
    /// Where the open branch context menu is anchored, in window coordinates.
    /// Where a right click opened a branch row's menu; `None` when the keyboard opened it.
    reference_menu_at: Option<gpui::Point<Pixels>>,
    /// What each repository's remotes are, as Desktop uses to choose between Publish
    /// repository and push/pull, and to offer the Pull requests tab.
    remote_facts: HashMap<RepositoryId, RemoteFacts>,
    menu_section: app_menu::MenuSection,
    menu_focus: app_menu::MenuFocus,
    search: Entity<InputState>,
    onboarding_identity: [Entity<InputState>; 2],
    draft: CommitDraft,
    inactive_drafts: HashMap<RepositoryId, CommitDraft>,
    local_task: Option<Task<()>>,
    sync_operation: Option<(desktop_core::SyncKind, CancelToken)>,
    clone_cancel: Option<CancelToken>,
    credential_dialog: Option<credentials::CredentialDialog>,
    commit_publication: Option<CancelToken>,
    transfer_watch: Option<Task<()>>,
    local_confirmation: Option<(Registration, LocalRequest, String)>,
    assisted_consent: Option<assisted::AssistedConsent>,
    copilot_settings: copilot_settings::CopilotSettings,
    recent_pull_context: Option<github::PullContext>,
    copilot_suggestion: Option<suggestions::SuggestionPanel>,
    auto_conflict_attempts: HashMap<RepositoryId, suggestions::ConflictStep>,
    assisted_cancel: Option<CancelToken>,
    assisted_apply_cancel: Option<CancelToken>,
    stash_listing: Option<local::StashListing>,
    remote_inventory: Option<Result<desktop_core::RemoteInventory, String>>,
    remote_preferences: Option<desktop_core::SyncPreferences>,
    pending_tags: Option<(String, Result<Vec<desktop_core::PendingTag>, String>)>,
    background_fetch: Option<(Task<()>, CancelToken)>,
    remote_editor: Option<remotes::RemoteEditor>,
    remote_task: Option<(Task<()>, CancelToken)>,
    recovery_review: Option<Result<desktop_core::RecoveryReview, String>>,
    github: Option<github::PullRequests>,
    github_notifications: check_notifications::Notifications,
    push_recovery: Option<push_recovery::Recovery>,
    tutorial_identity_review: Option<(RepositoryId, String)>,
    github_link_search: Option<desktop_core::GitHubLink>,
    pending_github_link: Option<(RepositoryId, desktop_core::GitHubLink)>,
    next_github_prune: Option<(RepositoryId, std::time::Instant)>,
    identity_settings: Option<Result<desktop_core::CommitIdentity, String>>,
    local_partials: HashMap<RepositoryId, Vec<desktop_core::PartialSelection>>,
    local_optional: Entity<InputState>,
    clone_branch: Entity<InputState>,
    clone_replacing: Option<Registration>,
    clone_lfs: bool,
    clone_submodules: bool,
    clone_credentials: bool,
    /// The Clone dialog shows Desktop's GitHub tab instead of its URL tab.
    clone_github_tab: bool,
    /// The Preferences select whose option list is open.
    open_select: Option<Key>,
    /// The branch chosen in the merge, squash or rebase dialog, with its comparison.
    merge_choice: Option<operations::MergeChoice>,
    settings_tab: repository_settings::SettingsTab,
    ignore: repository_settings::IgnoreEditor,
    create_readme: bool,
    create_in_existing: bool,
    create_extras: local::CreateExtras,
    folder_prompt: Option<(Task<()>, CancelToken)>,
    registration_edit: bool,
    session_task: Option<Task<()>>,
    monitoring: Option<refresh::Monitoring>,
    refresh_pending: bool,
    history: inspection::HistoryNavigation,
    history_destination: Option<operations::HistoryDestination>,
    comparison: Option<comparison::Comparison>,
    changes_filter: Entity<InputState>,
    changes: ChangesState,
    inactive_changes: HashMap<RepositoryId, ChangesState>,
    unavailable_repositories: HashSet<RepositoryId>,
    /// What the repository list shows for repositories that are not open.
    repository_summaries: HashMap<RepositoryId, desktop_core::RepositorySummary>,
    summaries_task: Option<Task<()>>,
    /// Recently opened repositories, most recent first, for the list's Recent group.
    recent_repositories: Vec<RepositoryId>,
    commit_paths: Option<Result<Vec<Change>, String>>,
    commit_task: Option<(Task<()>, CancelToken)>,
    review_find: Entity<InputState>,
    review: review::ReviewState,
    image_amount: Entity<gpui_component::slider::SliderState>,
    notice: Option<SharedString>,
    /// The notice that reported a completed local Git action, shown as Desktop's success banner.
    success_notice: Option<SharedString>,
    error: Option<SharedString>,
    saving: bool,
    pending_save: Option<Preferences>,
    quitting: bool,
    policy: QuitPolicy,
    check: Toggled,
    section: Section,
    simulated_submissions: usize,
    dragging: bool,
    /// Width of History's changed-file list beside the diff, as in Desktop's resizable split.
    commit_files_width: f32,
    /// The pointer x and width when a drag of the History file-list splitter began.
    commit_files_drag: Option<(f32, f32)>,
    _subscriptions: Vec<Subscription>,
}

/// A shortcut on the platform's primary modifier: Ctrl on Windows and Linux, Cmd on macOS.
macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

pub fn bindings(cx: &mut App) {
    let [repositories, preferences, changes, history, submit, quit] = if cfg!(target_os = "macos") {
        ["cmd-t", "cmd-,", "cmd-1", "cmd-2", "cmd-enter", "cmd-q"]
    } else {
        [
            "ctrl-t",
            "ctrl-,",
            "ctrl-1",
            "ctrl-2",
            "ctrl-enter",
            "ctrl-q",
        ]
    };
    let folder = if cfg!(target_os = "macos") {
        "cmd-o"
    } else {
        "ctrl-o"
    };
    cx.bind_keys([
        KeyBinding::new("tab", NextFocus, Some("DesktopNative")),
        KeyBinding::new("shift-tab", PreviousFocus, Some("DesktopNative")),
        KeyBinding::new("escape", CancelOverlay, Some("DesktopNative")),
        KeyBinding::new("alt-a", OpenMenu, Some("DesktopNative")),
        // The access keys of Desktop's menu bar (&File, &View, &Repository, &Branch, &Help).
        KeyBinding::new("alt-f", OpenFileMenu, Some("DesktopNative")),
        KeyBinding::new("alt-v", OpenViewMenu, Some("DesktopNative")),
        KeyBinding::new("alt-r", OpenRepositoryMenu, Some("DesktopNative")),
        KeyBinding::new("alt-b", OpenBranchMenu, Some("DesktopNative")),
        KeyBinding::new("alt-h", OpenHelpMenu, Some("DesktopNative")),
        KeyBinding::new("alt-e", OpenEditMenu, Some("DesktopNative")),
        KeyBinding::new(repositories, OpenRepositories, Some("DesktopNative")),
        KeyBinding::new(folder, OpenFolder, Some("DesktopNative")),
        KeyBinding::new(preferences, OpenPreferences, Some("DesktopNative")),
        KeyBinding::new(changes, ShowChanges, Some("DesktopNative")),
        KeyBinding::new(history, ShowHistory, Some("DesktopNative")),
        KeyBinding::new("f5", Refresh, Some("DesktopNative")),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-f"
            } else {
                "ctrl-f"
            },
            FindDiff,
            Some("DesktopNative"),
        ),
        KeyBinding::new(submit, SubmitDraft, Some("DesktopNative")),
        KeyBinding::new(quit, Quit, Some("DesktopNative")),
        // Desktop's menu accelerators (app/src/main-process/menu/build-default-menu.ts).
        KeyBinding::new(primary!("b"), ShowBranches, Some("DesktopNative")),
        KeyBinding::new(primary!("n"), NewRepository, Some("DesktopNative")),
        KeyBinding::new(primary!("shift-o"), CloneRepository, Some("DesktopNative")),
        KeyBinding::new(primary!("p"), Push, Some("DesktopNative")),
        KeyBinding::new(primary!("shift-p"), Pull, Some("DesktopNative")),
        KeyBinding::new(primary!("shift-t"), Fetch, Some("DesktopNative")),
        KeyBinding::new(
            primary!("shift-f"),
            ShowInFileManager,
            Some("DesktopNative"),
        ),
        KeyBinding::new(primary!("shift-a"), OpenInEditor, Some("DesktopNative")),
        KeyBinding::new("ctrl-`", OpenInTerminal, Some("DesktopNative")),
        KeyBinding::new(primary!("shift-g"), ViewOnGitHub, Some("DesktopNative")),
        KeyBinding::new("right", GrowSidebar, Some("DesktopSidebarSplitter")),
        KeyBinding::new("left", ShrinkSidebar, Some("DesktopSidebarSplitter")),
    ]);
}

pub fn restored_bounds(saved: Option<Rect>, cx: &App) -> Bounds<Pixels> {
    let as_rect = |display: std::rc::Rc<dyn gpui::PlatformDisplay>| rect(display.visible_bounds());
    let mut displays: Vec<_> = cx.primary_display().map(as_rect).into_iter().collect();
    displays.extend(cx.displays().into_iter().map(as_rect));
    saved.map_or_else(
        || Bounds::centered(None, size(px(1100.), px(720.)), cx),
        |bounds| gpui_bounds(bounds.restore(&displays)),
    )
}

pub fn gpui_bounds(bounds: Rect) -> Bounds<Pixels> {
    Bounds::new(
        point(px(bounds.x as f32), px(bounds.y as f32)),
        size(px(bounds.width as f32), px(bounds.height as f32)),
    )
}

fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: f32::from(bounds.origin.x).round() as i32,
        y: f32::from(bounds.origin.y).round() as i32,
        width: f32::from(bounds.size.width).round() as i32,
        height: f32::from(bounds.size.height).round() as i32,
    }
}

/// What a repository's remotes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RemoteFacts {
    /// It has at least one remote.
    pub any: bool,
    /// One of its remotes is on GitHub (or a configured GitHub Enterprise host).
    pub github: bool,
}

impl Shell {
    pub fn exercise_quit(&mut self) {
        self.policy.mutation_active = true;
    }

    pub fn new(
        settings: Preferences,
        services: ShellServices,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let root_focus = cx.focus_handle();
        window.focus(&root_focus, cx);
        // Desktop's --font-size. Rem-based text and spacing scale with it.
        window.set_rem_size(px(crate::controls::metrics::FONT_SIZE));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter items"));
        let changes_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter changed paths"));
        let review_find = cx.new(|cx| InputState::new(window, cx).placeholder("Find in diff"));
        let local_optional = cx.new(|cx| InputState::new(window, cx));
        let image_amount =
            cx.new(|_| gpui_component::slider::SliderState::new().default_value(50.0));
        let draft = CommitDraft::new(window, cx);
        let wake_window = window.window_handle();
        let wake_shell = cx.weak_entity();
        let onboarding_identity = [
            cx.new(|cx| InputState::new(window, cx).placeholder("Name")),
            cx.new(|cx| InputState::new(window, cx).placeholder("Email")),
        ];
        let subscriptions = vec![
            // The identity step previews the commit as the fields change.
            cx.subscribe(&onboarding_identity[0], |_, _, _: &InputEvent, cx| {
                cx.notify()
            }),
            cx.subscribe(&onboarding_identity[1], |_, _, _: &InputEvent, cx| {
                cx.notify()
            }),
            cx.on_system_wake(move |cx| {
                let _ = wake_window.update(cx, |_, window, cx| {
                    let _ = wake_shell.update(cx, |shell, cx| {
                        if shell.services.repositories.is_some() {
                            shell.refresh(window, cx);
                            shell.refresh_visible_github(true, window, cx);
                            shell.poll_check_notifications(window, cx);
                        }
                    });
                });
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                this.update_kit_theme(window, cx);
                cx.notify();
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                let width = rect(window.bounds()).width;
                this.settings.sidebar = sidebar_width(this.settings.sidebar, width);
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && this.services.repositories.is_some() {
                    this.refresh(window, cx);
                    this.refresh_visible_github(false, window, cx);
                    this.poll_check_notifications(window, cx);
                }
            }),
            cx.subscribe_in(
                &search,
                window,
                |shell, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        shell.confirm_dialog(window, cx);
                    }
                    shell.request_github_avatars(window, cx);
                    cx.notify();
                },
            ),
            cx.subscribe_in(
                &local_optional,
                window,
                |shell, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        shell.confirm_dialog(window, cx);
                    }
                    cx.notify()
                },
            ),
            cx.subscribe_in(&changes_filter, window, |_, _, _: &InputEvent, _, cx| {
                cx.notify()
            }),
            cx.subscribe_in(&review_find, window, |this, _, _: &InputEvent, _, cx| {
                this.update_review_search(cx);
            }),
            cx.subscribe_in(
                &image_amount,
                window,
                |this, _, event: &gpui_component::slider::SliderEvent, window, cx| {
                    if let gpui_component::slider::SliderEvent::Release(
                        gpui_component::slider::SliderValue::Single(amount),
                    ) = event
                    {
                        this.compose_review_image(*amount, window, cx);
                    }
                },
            ),
        ];
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak.update(cx, |shell, cx| shell.ask_to_quit(window, cx));
            false
        });
        let mut shell = Self {
            services,
            settings,
            session: Session::default(),
            active: None,
            commit_author: None,
            commit_author_pending: false,
            commit_options_at: None,
            tab: Tab::Changes,
            branch: "main",
            overlay: None,
            worktree_list: None,
            worktree_task: None,
            worktree_choice: None,
            previous_focus: None,
            edit_focus: None,
            preferences_snapshot: None,
            root_focus,
            overlay_focus: cx.focus_handle(),
            splitter_focus: cx.focus_handle(),
            inspection_lists: inspection::InspectionLists::new(cx),
            row_menu: None,
            expanded_reference: None,
            add_repository_menu: false,
            repository_menu: None,
            pointer_menu_focus: cx.focus_handle(),
            branch_rename: None,
            reference_menu_at: None,
            remote_facts: HashMap::new(),
            menu_section: app_menu::MenuSection::File,
            menu_focus: app_menu::MenuFocus::new(cx),
            search,
            onboarding_identity,
            draft,
            inactive_drafts: HashMap::new(),
            local_task: None,
            sync_operation: None,
            clone_cancel: None,
            credential_dialog: None,
            commit_publication: None,
            transfer_watch: None,
            local_confirmation: None,
            assisted_consent: None,
            copilot_settings: copilot_settings::CopilotSettings::new(window, cx),
            recent_pull_context: None,
            copilot_suggestion: None,
            auto_conflict_attempts: HashMap::new(),
            assisted_cancel: None,
            assisted_apply_cancel: None,
            stash_listing: None,
            remote_inventory: None,
            remote_preferences: None,
            pending_tags: None,
            background_fetch: None,
            remote_editor: None,
            remote_task: None,
            recovery_review: None,
            github: None,
            github_notifications: check_notifications::Notifications::default(),
            push_recovery: None,
            tutorial_identity_review: None,
            github_link_search: None,
            pending_github_link: None,
            next_github_prune: None,
            identity_settings: None,
            local_partials: HashMap::new(),
            local_optional,
            clone_branch: cx.new(|cx| InputState::new(window, cx)),
            clone_replacing: None,
            clone_lfs: false,
            clone_submodules: false,
            clone_credentials: false,
            clone_github_tab: false,
            open_select: None,
            merge_choice: None,
            settings_tab: repository_settings::SettingsTab::Remote,
            ignore: repository_settings::IgnoreEditor::new(window, cx),
            create_readme: false,
            create_in_existing: false,
            create_extras: local::CreateExtras::new(window, cx),
            folder_prompt: None,
            registration_edit: false,
            session_task: None,
            monitoring: None,
            refresh_pending: false,
            history: inspection::HistoryNavigation::default(),
            history_destination: None,
            comparison: None,
            changes_filter,
            changes: ChangesState::default(),
            inactive_changes: HashMap::new(),
            unavailable_repositories: HashSet::new(),
            repository_summaries: HashMap::new(),
            summaries_task: None,
            recent_repositories: Vec::new(),
            commit_paths: None,
            commit_task: None,
            review_find,
            review: review::ReviewState::default(),
            image_amount,
            notice: None,
            success_notice: None,
            error: None,
            saving: false,
            pending_save: None,
            quitting: false,
            policy: QuitPolicy::default(),
            check: Toggled::Mixed,
            section: Section::Accounts,
            simulated_submissions: 0,
            dragging: false,
            commit_files_width: 230.,
            commit_files_drag: None,
            _subscriptions: subscriptions,
        };
        shell.update_kit_theme(window, cx);
        shell.configure_spelling(cx);
        shell.open_initial(window, cx);
        shell.start_check_clock(window, cx);
        shell
    }

    /// Shows a service failure as the notice. A cancelled request shows nothing: whoever
    /// cancelled it already moved on.
    fn notify_error(&mut self, error: desktop_core::ServiceError) {
        if !error.is_cancelled() {
            self.notice = Some(error.message.into());
        }
    }

    pub fn report_open_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn open_initial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.onboarding == Onboarding::Ready
            && let Some(id) = self
                .services
                .repositories
                .as_mut()
                .and_then(|access| access.initial.take())
        {
            self.load(id, window, cx);
        }
    }

    pub fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        self.notice = Some("Window activated by another invocation".into());
        cx.notify();
    }

    pub fn activate_request(
        &mut self,
        request: &desktop_core::Activation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use desktop_core::Activation;
        if *request == Activation::ShowWindow {
            self.activate(window, cx);
            return true;
        }
        if let Activation::OpenCheckNotice(tag) = request {
            self.activate_check_notice(tag, window, cx);
            return true;
        }
        if self.services.repositories.is_none() || self.quitting {
            return true;
        }
        let activity = self.activity();
        if self.settings.onboarding != Onboarding::Ready
            || !activity.settled()
            || activity.folder_prompt
            || activity.registration_edit
        {
            return false;
        }
        if let Activation::CloneRepository { url, branch } = request
            && self.overlay == Some(Overlay::CloneLocal)
            && self.search.read(cx).value() == url.as_str()
            && self.clone_branch.read(cx).value() == branch.as_deref().unwrap_or_default()
        {
            return true;
        }
        if let Activation::OpenGitHub(link) = request
            && (self.github_link_is_open(link)
                || self.github_link_search.as_ref() == Some(link)
                || self
                    .pending_github_link
                    .as_ref()
                    .is_some_and(|(_, pending)| pending == link))
        {
            return true;
        }
        if self.overlay.is_some()
            || self.github_link_search.is_some()
            || self.pending_github_link.is_some()
        {
            return false;
        }
        window.activate_window();
        match request {
            Activation::OpenRepository(path) => {
                self.open_folder(RepositoryFolder::Dropped(path.clone()), window, cx)
            }
            Activation::OpenGitHub(link) => self.route_github_link(link.clone(), window, cx),
            Activation::CloneRepository { url, branch } => {
                self.open_clone_local(window, cx);
                self.search
                    .update(cx, |input, cx| input.set_value(url.clone(), window, cx));
                self.clone_branch.update(cx, |input, cx| {
                    input.set_value(branch.clone().unwrap_or_default(), window, cx)
                });
            }
            Activation::ShowWindow | Activation::OpenCheckNotice(_) => unreachable!(),
        }
        true
    }

    fn is_dark(&self, window: &Window) -> bool {
        match self.settings.theme() {
            Theme::Dark | Theme::HighContrast => true,
            Theme::Light => false,
            Theme::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        }
    }

    fn update_kit_theme(&self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = if self.is_dark(window) {
            gpui_component::ThemeMode::Dark
        } else {
            gpui_component::ThemeMode::Light
        };
        gpui_component::Theme::change(mode, Some(window), cx);
        {
            let palette = Palette::new(mode.is_dark(), false);
            let theme = gpui_component::Theme::global_mut(cx);
            theme.font_size = px(crate::controls::metrics::FONT_SIZE);
            theme.radius = px(crate::controls::metrics::BUTTON_RADIUS);
            let colors = &mut theme.colors;
            colors.background = palette.background;
            colors.foreground = palette.text;
            colors.border = palette.border;
            colors.input = palette.border_strong;
            colors.ring = palette.accent;
            colors.muted_foreground = palette.muted;
            colors.primary = palette.button;
            colors.primary_hover = palette.button_hover;
            colors.primary_foreground = palette.button_text;
        }
        if self.settings.theme() == Theme::HighContrast {
            let palette = Palette::new(true, true);
            let colors = &mut gpui_component::Theme::global_mut(cx).colors;
            colors.background = palette.background;
            colors.foreground = palette.text;
            colors.input = palette.border;
            colors.ring = palette.accent;
            colors.muted_foreground = palette.muted;
        }
    }

    fn command_enabled(&self, command: Command) -> bool {
        if !self
            .activity()
            .admits_commands(matches!(command, Command::Quit))
        {
            return false;
        }
        match command {
            Command::RenameRepository => self.active.and_then(|id| self.registration(id)).is_some(),
            Command::Submit if self.services.repositories.is_some() => {
                self.local_commit_available()
            }
            Command::Branches | Command::Submit => {
                matches!(self.session.state(), SessionState::Active(..))
            }
            Command::Refresh => self.active.is_some(),
            Command::Changes
            | Command::History
            | Command::Repositories
            | Command::Browse
            | Command::MoreWidth
            | Command::LessWidth => self.settings.onboarding == Onboarding::Ready,
            _ => true,
        }
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if !self.command_enabled(command) {
            return;
        }
        match command {
            Command::OpenMenu => {
                self.menu_section = app_menu::MenuSection::File;
                self.open(Overlay::Menu, window, cx)
            }
            Command::Repositories => self.open(Overlay::Repositories, window, cx),
            Command::Branches => self.open(Overlay::Branches, window, cx),
            Command::Preferences => self.open(Overlay::Preferences, window, cx),
            Command::RenameRepository => self.open(Overlay::RepositoryAlias, window, cx),
            Command::Changes | Command::History => {
                let tab = if matches!(command, Command::Changes) {
                    Tab::Changes
                } else {
                    Tab::History
                };
                if self.tab != tab {
                    self.clear_review();
                    self.tab = tab;
                    if tab == Tab::Changes {
                        self.sync_worktree_review(window, cx);
                    }
                }
            }
            Command::Refresh => self.refresh(window, cx),
            Command::Submit => {
                let summary = self.draft.summary.read(cx);
                if !summary.is_composing()
                    && !self.draft.description.read(cx).is_composing()
                    && !summary.value().trim().is_empty()
                    && self.tab == Tab::Changes
                {
                    if self.services.repositories.is_some() {
                        self.preview_local_commit(local::CommitScope::Working, window, cx);
                    } else {
                        self.open(Overlay::ConfirmDraft, window, cx);
                    }
                }
            }
            Command::Quit => self.ask_to_quit(window, cx),
            Command::Browse => {
                if self.overlay == Some(Overlay::Menu) {
                    self.dismiss(window, cx);
                }
                self.open_folder(RepositoryFolder::Picker(None), window, cx);
            }
            Command::MoreWidth => self.resize(self.settings.sidebar + 16, window, cx),
            Command::LessWidth => self.resize(self.settings.sidebar - 16, window, cx),
        }
        if self.overlay == Some(Overlay::Menu) && !matches!(command, Command::OpenMenu) {
            self.dismiss(window, cx);
        }
        cx.notify();
    }

    fn load(&mut self, repository: RepositoryId, window: &mut Window, cx: &mut Context<Self>) {
        if self.active == Some(repository) && self.services.repositories.is_some() {
            self.refresh(window, cx);
            return;
        }
        self.monitoring.take();
        self.stop_background_fetch();
        self.clear_review();
        self.refresh_pending = false;
        self.reset_comparison();
        if self.active != Some(repository) {
            let next = self
                .inactive_changes
                .remove(&repository)
                .unwrap_or_default();
            let mut previous = std::mem::replace(&mut self.changes, next);
            if let Some(previous_id) = self.active {
                previous.query = self.changes_filter.read(cx).value().to_string();
                self.inactive_changes.insert(previous_id, previous);
            }
            let query = self.changes.query.clone();
            self.changes_filter
                .update(cx, |field, cx| field.set_value(query, window, cx));
        }
        if self.services.repositories.is_none() && self.active != Some(repository) {
            let next = self
                .inactive_drafts
                .remove(&repository)
                .unwrap_or_else(|| CommitDraft::new(window, cx));
            let previous = std::mem::replace(&mut self.draft, next);
            if let Some(previous_id) = self.active {
                self.inactive_drafts.insert(previous_id, previous);
            }
            self.configure_spelling(cx);
            self.branch = "main";
        }
        self.active = Some(repository);
        self.notice = None;
        self.error = None;
        self.read_session(repository, false, window, cx);
    }

    fn open_folder(
        &mut self,
        source: RepositoryFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let locating = matches!(source, RepositoryFolder::Picker(Some(_)));
        self.notice = None;
        self.error = None;
        let previous_focus = window.focused(cx);
        let response = matches!(source, RepositoryFolder::Picker(_)).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(
                    if locating {
                        "Locate Git repository"
                    } else {
                        "Choose a folder"
                    }
                    .into(),
                ),
            })
        });
        let service = self
            .services
            .repositories
            .as_ref()
            .map(|access| Arc::clone(&access.service));
        let executor = cx.background_executor().clone();
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = async {
                let (path, missing) = match source {
                    RepositoryFolder::Picker(missing) => {
                        match response.expect("picker receiver").await {
                            Ok(Ok(Some(paths))) => (paths.into_iter().next(), missing),
                            Ok(Ok(None)) => return Ok(None),
                            _ => {
                                return Err(
                                    "The system folder picker could not be opened. Try again."
                                        .into(),
                                );
                            }
                        }
                    }
                    RepositoryFolder::Dropped(path) => (Some(path), None),
                    RepositoryFolder::Main(registration) => {
                        let service = service.expect("main worktree requires repository access");
                        return executor
                            .spawn(async move { service.open_main(&registration, &worker_cancel) })
                            .await
                            .map(Some);
                    }
                };
                let Some(path) = path else { return Ok(None) };
                let Some(service) = service else {
                    let _ = weak.update_in(cx, |shell, _, _| {
                        shell.notice = Some(
                            "Folder selected. This preview uses simulated repositories.".into(),
                        );
                    });
                    return Ok(None);
                };
                let _ = weak.update_in(cx, |shell, _, cx| {
                    shell.notice = Some(
                        if locating {
                            "Checking the new repository location…"
                        } else {
                            "Opening Git folder…"
                        }
                        .into(),
                    );
                    cx.notify();
                });
                executor
                    .spawn(async move {
                        if let Some(registration) = missing {
                            service.locate(&registration, &path, &worker_cancel)
                        } else {
                            service.open(&path, &worker_cancel)
                        }
                    })
                    .await
                    .map(Some)
            }
            .await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.folder_prompt.take();
                if let Some(focus) = previous_focus {
                    window.focus(&focus, cx);
                }
                match result {
                    Ok(Some(registration)) => {
                        let id = registration.id;
                        shell.remember_registration(registration);
                        if locating {
                            shell.clear_repository();
                        }
                        shell.load(id, window, cx);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        shell.notice = None;
                        shell.report_open_error(error.into(), cx);
                    }
                }
                cx.notify();
            });
        });
        self.folder_prompt = Some((task, cancel));
        cx.notify();
    }

    fn remember_registration(&mut self, registration: Registration) {
        if let Some(access) = &mut self.services.repositories {
            access
                .registrations
                .retain(|known| known.id != registration.id);
            access.registrations.push(registration);
        }
    }

    fn missing_registration(&self) -> Option<&Registration> {
        match self.session.state() {
            SessionState::Missing(id) => self.registration(*id),
            _ => None,
        }
    }

    fn clear_repository(&mut self) {
        self.clear_review();
        if let Some(id) = self.active.take() {
            self.inactive_changes.remove(&id);
        }
        self.session.clear();
        self.session_task.take();
        self.monitoring.take();
        self.stop_background_fetch();
        self.refresh_pending = false;
        self.reset_comparison();
        self.changes = ChangesState::default();
        self.error = None;
        self.notice = None;
    }

    fn save_repository_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay != Some(Overlay::RepositoryAlias) || self.registration_edit || self.quitting
        {
            return;
        }
        let registration = self.active.and_then(|id| self.registration(id)).cloned();
        self.dismiss(window, cx);
        let (Some(registration), Some(access)) = (registration, &self.services.repositories) else {
            return;
        };
        let alias = self.search.read(cx).value().trim().to_owned();
        let alias = (!alias.is_empty()).then_some(alias);
        let service = Arc::clone(&access.service);
        self.registration_edit = true;
        let worker = cx.background_spawn(async move { service.set_alias(&registration, alias) });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                shell.registration_edit = false;
                match result {
                    Ok(registration) => shell.remember_registration(registration),
                    Err(message) => shell.report_open_error(message.into(), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn forget_missing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.registration_edit || !self.activity().accepts_writes() {
            return;
        }
        let registration = match self.overlay {
            Some(Overlay::ForgetMissing) => self.missing_registration(),
            Some(Overlay::ForgetLocal) => self.active.and_then(|id| self.registration(id)),
            _ => return,
        }
        .cloned();
        self.dismiss(window, cx);
        let (Some(registration), Some(access)) = (registration, &self.services.repositories) else {
            return;
        };
        self.registration_edit = true;
        let service = Arc::clone(&access.service);
        let id = registration.id;
        let worker = cx.background_spawn(async move { service.forget(&registration) });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.registration_edit = false;
                match result {
                    Ok(()) => {
                        if let Some(access) = &mut shell.services.repositories {
                            access.registrations.retain(|known| known.id != id);
                        }
                        shell.unavailable_repositories.remove(&id);
                        shell.clear_repository();
                        shell.inactive_drafts.remove(&id);
                        shell.inactive_changes.remove(&id);
                        shell.local_partials.remove(&id);
                        shell.notice = Some("Repository forgotten.".into());
                        window.focus(&shell.root_focus, cx);
                    }
                    Err(message) => shell.report_open_error(message.into(), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open(&mut self, overlay: Overlay, window: &mut Window, cx: &mut Context<Self>) {
        let reopened = self.overlay == Some(overlay);
        if self.overlay.is_none() {
            self.previous_focus = window.focused(cx);
        }
        if overlay != Overlay::PullRequests {
            self.github.take();
        }
        self.overlay = Some(overlay);
        self.merge_choice = None;
        if overlay != Overlay::RowMenu {
            self.row_menu = None;
        }
        if overlay == Overlay::Repositories {
            self.refresh_repository_summaries(cx);
        }
        if overlay == Overlay::Preferences {
            if !reopened {
                self.preferences_snapshot = Some(
                    Key::ALL
                        .into_iter()
                        .map(|key| (key, self.settings.value(key)))
                        .collect(),
                );
            }
            self.load_tool_paths(window, cx);
            self.load_active_copilot_settings(window, cx);
        }
        if matches!(
            overlay,
            Overlay::Repositories
                | Overlay::Branches
                | Overlay::PullRequests
                | Overlay::GitHubTutorial
                | Overlay::CompareBranches
                | Overlay::MergeBranches
                | Overlay::SquashBranches
                | Overlay::RebaseBranches
                | Overlay::HistoryDestination
                | Overlay::CreateWorktree
                | Overlay::MoveWorktree
                | Overlay::RepositoryAlias
                | Overlay::LocalTools
                | Overlay::CommitIdentity
                | Overlay::CreateLocal
                | Overlay::CloneLocal
                | Overlay::RemoteEditor
        ) {
            let initial = if overlay == Overlay::RepositoryAlias {
                self.active
                    .and_then(|id| self.registration(id))
                    .and_then(|registration| registration.alias.clone())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            // The shared field filters lists in pickers; dialogs label it instead.
            let placeholder = match overlay {
                Overlay::Repositories
                | Overlay::Branches
                | Overlay::PullRequests
                | Overlay::CompareBranches
                | Overlay::MergeBranches
                | Overlay::SquashBranches
                | Overlay::RebaseBranches
                | Overlay::HistoryDestination => "Filter",
                _ => "",
            };
            self.search.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
                input.set_value(initial, window, cx)
            });
            let focus = self.search.focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            window.focus(&self.overlay_focus, cx);
        }
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_rename = None;
        self.repository_menu = None;
        if let Some(dialog) = self.credential_dialog.take() {
            dialog.cancel.cancel();
        }
        let restore_review = self.overlay == Some(Overlay::RowMenu);
        let closed_preferences = self.overlay == Some(Overlay::Preferences);
        // Closing Options without Save puts back what changed while it was open.
        if closed_preferences && let Some(snapshot) = self.preferences_snapshot.take() {
            for (key, value) in snapshot {
                if self.settings.value(key) != value {
                    self.set_preference(key, value, window, cx);
                }
            }
        }
        if closed_preferences {
            self.copilot_settings.clear_credential(window, cx);
        }
        self.overlay = None;
        self.expanded_reference = None;
        self.add_repository_menu = false;
        self.tutorial_identity_review = None;
        self.github.take();
        self.worktree_list = None;
        self.worktree_task.take();
        self.worktree_choice = None;
        self.history_destination = None;
        self.row_menu = None;
        self.local_confirmation = None;
        self.assisted_consent = None;
        self.copilot_suggestion = None;
        if let Some(cancel) = self.assisted_cancel.take() {
            cancel.cancel();
        }
        self.stash_listing = None;
        self.remote_inventory = None;
        self.pending_tags = None;
        self.remote_editor = None;
        if let Some((_, cancel)) = self.remote_task.take() {
            cancel.cancel();
        }
        self.recovery_review = None;
        self.identity_settings = None;
        window.focus(
            &self
                .previous_focus
                .take()
                .unwrap_or_else(|| self.root_focus.clone()),
            cx,
        );
        if restore_review {
            self.restore_history_review(window, cx);
        }
        if closed_preferences && let Some(repository) = self.active {
            self.maybe_auto_suggest_conflicts(repository, window, cx);
        }
        cx.notify();
    }

    fn resize(&mut self, width: i32, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.sidebar = sidebar_width(width, rect(window.bounds()).width);
        cx.notify();
    }

    fn ask_to_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        if self.activity().busy() {
            self.notice = Some(
                "Wait for the local Git action and its reconciliation before quitting.".into(),
            );
            cx.notify();
            return;
        }
        // Dropping the pending receiver lets the platform cancel its modal loop.
        if let Some((_, cancel)) = self.folder_prompt.take() {
            cancel.cancel();
        }
        if self.policy.request() {
            self.finish(window, cx);
        } else {
            self.open(Overlay::Quit, window, cx);
        }
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quitting = true;
        self.stop_background_fetch();
        if let WindowBounds::Windowed(bounds) = window.window_bounds() {
            self.settings.window = Some(rect(bounds));
        }
        self.queue_save(window, cx);
    }

    fn queue_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_save = Some(self.settings.clone());
        self.save_next(window, cx);
    }

    fn save_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(settings) = self.pending_save.take() else {
            if self.quitting {
                self.session.close();
                self.session_task.take();
                self.monitoring.take();
                self.reset_comparison();
                self.clear_review();
                window.remove_window();
                cx.quit();
            }
            return;
        };
        self.saving = true;
        let save = Arc::clone(&self.services.save);
        let worker = cx.background_spawn(async move { save(settings) });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.saving = false;
                if result.is_err() {
                    shell.quitting = false;
                    shell.policy.resolve(false);
                    shell.error = Some("Preferences could not be saved. Check profile permissions and available space, then retry.".into());
                    shell.open(Overlay::Error, window, cx);
                }
                shell.save_next(window, cx);
                cx.notify();
            });
        }).detach();
    }

    fn change_step(&mut self, next: Onboarding, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.onboarding = next;
        self.queue_save(window, cx);
        window.focus(&self.root_focus, cx);
        self.open_initial(window, cx);
        cx.notify();
    }

    fn simulate_submission(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay != Some(Overlay::ConfirmDraft) || self.quitting {
            return;
        }
        self.draft = CommitDraft::new(window, cx);
        self.configure_spelling(cx);
        self.simulated_submissions += 1;
        self.notice = Some(format!("Simulated submission {}", self.simulated_submissions).into());
        self.previous_focus = Some(self.draft.summary.focus_handle(cx));
        self.dismiss(window, cx);
    }

    fn command_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        command: Command,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let enabled = self.command_enabled(command)
            && (self.overlay.is_none() || self.overlay == Some(Overlay::Menu));
        button(
            id,
            label,
            enabled,
            colors,
            cx.listener(move |this, _, window, cx| this.run(command, window, cx)),
        )
    }

    fn content(&self, colors: Palette, window: &Window, cx: &Context<Self>) -> gpui::AnyElement {
        if self.settings.onboarding != Onboarding::Ready {
            return self.welcome(colors, cx);
        }
        match self.session.state() {
            SessionState::Loading(_) => div()
                .p_5()
                .flex()
                .items_center()
                .gap_2()
                .child(gpui_component::spinner::Spinner::new())
                .child(status(
                    "busy",
                    if self.services.repositories.is_some() {
                        "Loading repository…"
                    } else {
                        "Loading simulated repository…"
                    },
                    false,
                    colors,
                ))
                .into_any_element(),
            SessionState::Missing(_) => self.missing_view(colors, cx),
            SessionState::Failed(_, _) => div()
                .p_5()
                .child("The repository could not be loaded. ")
                .child(self.command_button("retry-failed", "Retry", Command::Refresh, colors, cx))
                .into_any_element(),
            SessionState::Closing => div().child("Closing…").into_any_element(),
            SessionState::Empty => self.no_repositories_view(colors, cx),
            SessionState::Active(_, snapshot) => {
                if let Some(inspection) = &snapshot.inspection {
                    return self.inspect_view(inspection, colors, window, cx);
                }
                let active = self.overlay.is_none() && !self.quitting;
                let history = self.tab == Tab::History;
                div()
                    .id("workspace")
                    .flex()
                    .flex_col()
                    .size_full()
                    .p_4()
                    .gap_2()
                    .min_w_0()
                    .overflow_hidden()
                    .child(text!(if history {
                        "Simulated history"
                    } else {
                        "Simulated changes"
                    }))
                    .child(
                        div()
                            .id("row-container")
                            .role(Role::List)
                            .aria_label(if history {
                                "Revisions"
                            } else {
                                "Changed files"
                            })
                            .flex_1()
                            .min_h_0()
                            .child(
                                uniform_list("rows", snapshot.rows, move |range, _, _| {
                                    range
                                        .map(|index| {
                                            div()
                                                .id(index)
                                                .role(Role::ListItem)
                                                .h(px(28.))
                                                .px_2()
                                                .border_b_1()
                                                .border_color(colors.border.opacity(0.45))
                                                .child(text!(if history {
                                                    format!("Example revision {}", index + 1)
                                                } else {
                                                    format!("fixture-{index:04}.txt")
                                                }))
                                        })
                                        .collect()
                                })
                                .size_full(),
                            ),
                    )
                    .when(!history, |el| {
                        let toggle = self.check;
                        el.child(
                            button(
                                "mixed",
                                match toggle {
                                    Toggled::Mixed => "Include files: some",
                                    Toggled::True => "Include files: all",
                                    Toggled::False => "Include files: none",
                                },
                                active,
                                colors,
                                cx.listener(|this, _, _, cx| {
                                    this.check = if this.check == Toggled::True {
                                        Toggled::False
                                    } else {
                                        Toggled::True
                                    };
                                    cx.notify();
                                }),
                            )
                            .role(Role::CheckBox)
                            .aria_label("Include files")
                            .aria_toggled(toggle),
                        )
                        .child(
                            Input::new(&self.draft.summary)
                                .aria_label("Commit summary")
                                .disabled(!active),
                        )
                        .when(
                            self.settings.value(Key::CommitLength) == Value::Toggle(true)
                                && self.draft.summary.read(cx).value().encode_utf16().count() > 50,
                            |el| {
                                el.child(status(
                                    "summary-length",
                                    "The commit summary exceeds 50 characters.",
                                    false,
                                    colors,
                                ))
                            },
                        )
                        .child(
                            Textarea::new(&self.draft.description)
                                .aria_label("Commit description")
                                .disabled(!active),
                        )
                        .child(button(
                            "submit",
                            "Submit simulated draft",
                            active && !self.draft.summary.read(cx).value().trim().is_empty(),
                            colors,
                            cx.listener(|this, _, window, cx| {
                                this.run(Command::Submit, window, cx)
                            }),
                        ))
                    })
                    .into_any_element()
            }
        }
    }

    fn welcome(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let usable = self.overlay.is_none() && !self.quitting;
        let step = self.settings.onboarding;
        let heading = match step {
            Onboarding::Welcome => "Welcome to Desktop Native",
            Onboarding::Terms => "Terms and local preview",
            Onboarding::Privacy => "Privacy preferences",
            Onboarding::Identity => "Simulated Git identity",
            Onboarding::Ready => return div().into_any_element(),
        };
        let text = |message: &'static str| div().text_color(colors.muted).child(text!(message));
        let primary = |id: &'static str, label: &'static str, click: views::ShellAction| {
            crate::controls::primary_button(
                id,
                label,
                usable,
                colors,
                cx.listener(move |this, _, window, cx| click(this, window, cx)),
            )
            .justify_center()
            .min_w(px(160.))
        };
        let content = match step {
            Onboarding::Welcome => div().flex().flex_col().gap(px(20.))
                .child(text("Try repository navigation, Changes, History and the commit form with local repositories or simulated data. Nothing here needs an account."))
                .child(div().flex().gap_2().child(primary("welcome-next", "Continue locally",
                    Box::new(|this, window, cx| this.change_step(Onboarding::Terms, window, cx))))),
            Onboarding::Terms => div().flex().flex_col().gap(px(20.))
                .child(text("The local preview uses no account or remote services. Signing in to GitHub stays optional and can be done later from Preferences."))
                .child(div().flex().gap_2().child(primary("terms-next", "Continue",
                    Box::new(|this, window, cx| this.change_step(Onboarding::Privacy, window, cx))))),
            Onboarding::Privacy => div().flex().flex_col().gap(px(20.))
                .child(text("Choose a preference for future usage reporting. The preview sends no usage data."))
                .child(div().flex().gap_2().children([false, true].into_iter().map(|opt_in| {
                    let click = cx.listener(move |this, _, window, cx| {
                        this.settings.telemetry_opt_in = Some(opt_in);
                        this.change_step(Onboarding::Identity, window, cx);
                    });
                    let label = if opt_in { "Allow reporting" } else { "Keep reporting off" };
                    if opt_in {
                        button(("privacy", usize::from(opt_in)), label, usable, colors, click).justify_center().min_w(px(160.))
                    } else {
                        crate::controls::primary_button(("privacy", usize::from(opt_in)), label, usable, colors, click).justify_center().min_w(px(160.))
                    }
                }))),
            Onboarding::Identity => {
                let name = self.onboarding_identity[0].read(cx).value().trim().to_owned();
                let email = self.onboarding_identity[1].read(cx).value().trim().to_owned();
                let shown = if name.is_empty() { "Your name".to_owned() } else { name.clone() };
                div().flex().flex_col().gap(px(12.))
                    .child(text("Enter an example identity or finish without one. This preview leaves Git configuration untouched."))
                    .child(crate::controls::field("Name", colors).child(Input::new(&self.onboarding_identity[0]).aria_label("Example name").disabled(!usable)))
                    .child(crate::controls::field("Email", colors).child(Input::new(&self.onboarding_identity[1]).aria_label("Example email").disabled(!usable)))
                    // Desktop's configure-git preview: how a commit by this identity will look.
                    .child(
                        div().id("identity-preview").flex().flex_col().gap(px(6.)).pt_2()
                            .child(div().text_size(px(crate::controls::metrics::FONT_SIZE_SM)).text_color(colors.muted)
                                .child(text!("This is how your commits will look in History")))
                            .child(
                                div().flex().items_center().gap(px(8.)).p(px(10.)).rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                                    .border_1().border_color(colors.border).bg(colors.background)
                                    .child(inspection::author_avatar(&shown, &email, 20., None))
                                    .child(div().flex().flex_col().min_w_0()
                                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(text!("Fix all the things")))
                                        .child(div().truncate().text_size(px(crate::controls::metrics::FONT_SIZE_SM)).text_color(colors.muted)
                                            .child(text!(format!("{shown} • just now"))))),
                            ),
                    )
                    .child(div().flex().gap_2().pt_2().child(primary("identity-next", "Finish local setup",
                        Box::new(|this, window, cx| {
                            for field in &this.onboarding_identity {
                                field.update(cx, |field, cx| field.set_value("", window, cx));
                            }
                            this.change_step(Onboarding::Ready, window, cx);
                        }))))
            }
            Onboarding::Ready => div(),
        };
        // Desktop's welcome layout: content and two small illustrations on the left, the
        // large illustration on a dark panel to the right.
        div()
            .id("onboarding")
            .size_full()
            .flex()
            .child(
                div()
                    .relative()
                    .w(gpui::relative(0.6))
                    .h_full()
                    .flex()
                    .items_center()
                    .p(px(40.))
                    .child(
                        gpui::img(crate::illustrations::welcome_left_top())
                            .absolute()
                            .right(px(80.))
                            .top(px(40.))
                            .w(gpui::relative(0.2))
                            .h(gpui::relative(0.25))
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                    .child(
                        gpui::img(crate::illustrations::welcome_left_bottom())
                            .absolute()
                            .right(px(10.))
                            .bottom(px(10.))
                            .w(gpui::relative(0.4))
                            .h(gpui::relative(0.4))
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                    .child(
                        div()
                            .max_w(px(500.))
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(20.))
                            .child(
                                div()
                                    .id("step-heading")
                                    .role(Role::Heading)
                                    .aria_level(1)
                                    .text_size(px(28.))
                                    .font_weight(gpui::FontWeight::LIGHT)
                                    .child(text!(heading)),
                            )
                            .child(content),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .pt(px(40.))
                    .pl(px(40.))
                    .bg(gpui::rgb(0x28373b))
                    .child(
                        gpui::img(crate::illustrations::welcome_right())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    ),
            )
            .into_any_element()
    }
}
