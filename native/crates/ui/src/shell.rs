use crate::controls::{Palette, ScrollY as _, button, status};
use crate::typography::Typography as _;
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
use gpui_component::input::{InputEvent, InputState, TextareaState};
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
mod commit_form;
mod copilot_settings;
mod credentials;
mod dialog;
mod github;
mod graph;
mod history;
mod image_review;
mod inspection;
mod integrations;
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
mod welcome;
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
        ShowGraph,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Changes,
    History,
    Graph,
}

impl Tab {
    /// The tab whose rules a surface shared with the graph follows: commits are shown and
    /// their files compared as in History.
    fn for_commits(self) -> Self {
        match self {
            Self::Graph => Self::History,
            tab => tab,
        }
    }
}

/// Local work that Desktop shows in the control that started it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RunningWork {
    /// Checking the remote before a synchronization is offered.
    ReviewingSync(desktop_core::SyncKind),
    Committing,
    /// Checking out the named branch.
    SwitchingTo(String),
    Reverting,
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

impl Overlay {
    /// Menus and foldouts, which open at a control; every other overlay is a dialog.
    fn is_popup(self) -> bool {
        matches!(
            self,
            Self::Menu
                | Self::Repositories
                | Self::Worktrees
                | Self::Branches
                | Self::PullRequests
                | Self::SyncActions
                | Self::ChangeListOptions
                | Self::RowMenu
        )
    }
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
    Graph,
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

/// Receives the startup timeline's UI steps by name.
pub type StartupSink = Box<dyn Fn(&str)>;

pub struct ShellServices {
    pub sessions: Arc<dyn SessionService>,
    pub repositories: RepositoryAccess,
    pub github: Option<Arc<dyn desktop_core::GitHubService>>,
    pub github_check_poll_interval: Option<std::time::Duration>,
    pub github_toast: Option<GitHubToast>,
    pub assisted: Option<Arc<dyn desktop_core::AssistedProposalSource>>,
    pub managed_copilot: Option<Arc<dyn desktop_core::ManagedCopilot>>,
    pub save: Arc<dyn Fn(Preferences) -> Result<()> + Send + Sync>,
    pub capabilities: Capabilities,
    pub spelling: Option<desktop_core::LoadSpelling>,
    /// Finds the installed editors and shells.
    pub tools: Option<desktop_core::FindTools>,
}

pub struct RepositoryAccess {
    pub service: Arc<dyn RepositoryService>,
    pub registrations: Vec<Registration>,
    pub initial: Option<RepositoryId>,
    pub tool_label: String,
}

pub type GitHubToast = Arc<dyn Fn(&str, bool) -> bool + Send + Sync>;

/// Desktop's placeholder while a summary has to be typed.
const SUMMARY_PLACEHOLDER: &str = "Summary (required)";

struct CommitDraft {
    summary: Entity<InputState>,
    /// What the empty summary shows.
    summary_placeholder: SharedString,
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
        let summary = cx.new(|cx| InputState::new(window, cx).placeholder(SUMMARY_PLACEHOLDER));
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .placeholder("Description")
        });
        let subscription =
            cx.subscribe_in(&summary, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        Self {
            summary,
            summary_placeholder: SUMMARY_PLACEHOLDER.into(),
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
    /// The platform's spell checker, once its dictionaries are read.
    spelling: Option<std::rc::Rc<dyn gpui_component::input::SpellChecker>>,
    session: Session,
    active: Option<RepositoryId>,
    /// The resolved commit author for the active repository, shown as the commit avatar.
    commit_author: Option<(RepositoryId, Option<desktop_core::IdentityPerson>)>,
    commit_author_pending: bool,
    /// The repository was read again since; the author may be another one now.
    commit_author_stale: bool,
    /// State that lives only while a dialog, menu or picker is open.
    dialog: dialog::DialogState,
    tab: Tab,
    overlay: Option<Overlay>,
    previous_focus: Option<FocusHandle>,
    /// The element focused while no overlay was open: where the Edit menu's commands go.
    edit_focus: Option<FocusHandle>,
    /// Every setting as Options found it when it opened. Cancel puts these back; Save drops
    /// them, as Desktop's Options dialog does.
    /// The preferences as they were when Options opened, while it is open: what its controls
    /// change is a preview, which only Save stores (see [`restore_options`]).
    saved_preferences: Option<Preferences>,
    root_focus: FocusHandle,
    overlay_focus: FocusHandle,
    splitter_focus: FocusHandle,
    /// The window's current width, which limits the panes.
    window_width: i32,
    inspection_lists: inspection::InspectionLists,
    /// Focus for the context menus that open at the pointer, so Escape reaches them.
    pointer_menu_focus: FocusHandle,
    /// Where the open branch context menu is anchored, in window coordinates.
    /// Where a right click opened a branch row's menu; `None` when the keyboard opened it.
    reference_menu_at: Option<gpui::Point<Pixels>>,
    /// What each repository's remotes are, as Desktop uses to choose between Publish
    /// repository and push/pull, and to offer the Pull requests tab.
    remote_facts: HashMap<RepositoryId, RemoteFacts>,
    /// The user asked for a refresh: read the remotes whether or not they changed.
    remote_facts_due: bool,
    /// When the open repository last fetched, in seconds since 1970.
    last_fetch: Option<(RepositoryId, i64)>,
    /// The notice that was there before the open dialog; it belongs to the window behind.
    earlier_notice: Option<SharedString>,
    menu_section: app_menu::MenuSection,
    menu_focus: app_menu::MenuFocus,
    search: Entity<InputState>,
    onboarding_identity: [Entity<InputState>; 2],
    welcome: welcome::Welcome,
    /// The commit form and its draft, its own entity.
    commit: Entity<commit_form::CommitForm>,
    inactive_drafts: HashMap<RepositoryId, CommitDraft>,
    /// The active repository's GitHub repository, from its preferred remote, once read:
    /// History links `#N` to its pull requests and shows its authors' pictures.
    github_repository: Option<desktop_core::GitHubRepository>,
    /// The remotes were read, so no `github_repository` means it is not on GitHub.
    github_repository_known: bool,
    github_repository_task: Option<Task<()>>,
    /// Where the first repository read and diff are recorded, until both are.
    startup_log: Option<(StartupSink, Vec<&'static str>)>,
    local_task: Option<Task<()>>,
    sync_operation: Option<(desktop_core::SyncKind, CancelToken)>,
    /// What `local_task` does, when a control shows it.
    running: Option<RunningWork>,
    /// The background fetch that is contacting the remote right now.
    background_transfer: Option<CancelToken>,
    clone_cancel: Option<CancelToken>,
    commit_publication: Option<CancelToken>,
    transfer_watch: Option<Task<()>>,
    copilot_settings: copilot_settings::CopilotSettings,
    integrations: integrations::Integrations,
    recent_pull_context: Option<github::PullContext>,
    auto_conflict_attempts: HashMap<RepositoryId, suggestions::ConflictStep>,
    assisted_apply_cancel: Option<CancelToken>,
    remote_preferences: Option<desktop_core::SyncPreferences>,
    background_fetch: Option<(Task<()>, CancelToken)>,
    github_notifications: check_notifications::Notifications,
    push_recovery: Option<push_recovery::Recovery>,
    github_link_search: Option<desktop_core::GitHubLink>,
    pending_github_link: Option<(RepositoryId, desktop_core::GitHubLink)>,
    next_github_prune: Option<(RepositoryId, std::time::Instant)>,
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
    /// History's commit list, comparison and commit details, its own entity.
    history: Entity<history::HistoryView>,
    /// The branch graph and its runs, its own entity.
    graph: Entity<graph::GraphPane>,
    /// The details of the commit selected in the graph, shown as History shows them.
    graph_commit: Entity<history::HistoryView>,
    changes_filter: Entity<InputState>,
    changes: ChangesState,
    inactive_changes: HashMap<RepositoryId, ChangesState>,
    changed_rows: std::cell::RefCell<Option<std::rc::Rc<inspection::ChangedRows>>>,
    unavailable_repositories: HashSet<RepositoryId>,
    /// What the repository list shows for repositories that are not open.
    repository_summaries: HashMap<RepositoryId, desktop_core::RepositorySummary>,
    summaries_task: Option<Task<()>>,
    /// Recently opened repositories, most recent first, for the list's Recent group.
    recent_repositories: Vec<RepositoryId>,
    /// The diff review, its own entity.
    diff: Entity<review::DiffView>,
    notice: Option<SharedString>,
    /// The notice that reported a completed local Git action, shown as Desktop's success banner.
    success_notice: Option<SharedString>,
    error: Option<SharedString>,
    saving: bool,
    pending_save: Option<Preferences>,
    quitting: bool,
    policy: QuitPolicy,
    section: Section,
    dragging: bool,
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
        KeyBinding::new(primary!("3"), ShowGraph, Some("DesktopNative")),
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

fn window_width(window: &Window) -> i32 {
    f32::from(window.viewport_size().width).round() as i32
}

/// What a repository's remotes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RemoteFacts {
    /// It has at least one remote.
    pub any: bool,
    /// One of its remotes is on GitHub (or a configured GitHub Enterprise host).
    pub github: bool,
    /// When the configuration these came from was written, and its size.
    pub config: Option<(std::time::SystemTime, u64)>,
}

/// Puts back everything Options previews; other settings keep their current values.
fn restore_options(settings: &mut Preferences, saved: &Preferences) {
    for key in Key::ALL {
        let value = saved.value(key);
        if settings.value(key) != value {
            settings.set(key, value);
        }
    }
    settings.sidebar = saved.sidebar;
    settings.commit_files = saved.commit_files;
    settings
        .copilot_conflict_account
        .clone_from(&saved.copilot_conflict_account);
    settings
        .copilot_app_executable
        .clone_from(&saved.copilot_app_executable);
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
        window.set_rem_size(px(crate::typography::BODY));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter items"));
        let changes_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let local_optional = cx.new(|cx| InputState::new(window, cx));
        let diff = cx.new(|cx| review::DiffView::new(root_focus.clone(), window, cx));
        let history = cx.new(|cx| history::HistoryView::new(diff.clone(), cx));
        let graph_commit = cx.new(|cx| history::HistoryView::new(diff.clone(), cx));
        let graph = cx.new(|cx| graph::GraphPane::new(services.repositories.service.clone(), cx));
        let draft = CommitDraft::new(window, cx);
        let commit = cx.new(|_| commit_form::CommitForm::new(draft));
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
                        shell.refresh(window, cx);
                        shell.refresh_visible_github(true, window, cx);
                        shell.poll_check_notifications(window, cx);
                    });
                });
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                this.update_kit_theme(window, cx);
                cx.notify();
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.window_width = window_width(window);
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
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
            cx.subscribe_in(&diff, window, Self::on_diff_event),
            cx.subscribe_in(&history, window, Self::on_history_event),
            cx.subscribe_in(&graph_commit, window, Self::on_history_event),
            cx.subscribe_in(&graph, window, Self::on_graph_event),
            cx.subscribe_in(&commit, window, Self::on_commit_event),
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
            commit_author_stale: false,
            dialog: dialog::DialogState::default(),
            tab: Tab::Changes,
            overlay: None,
            previous_focus: None,
            edit_focus: None,
            saved_preferences: None,
            root_focus,
            overlay_focus: cx.focus_handle(),
            splitter_focus: cx.focus_handle(),
            window_width: window_width(window),
            inspection_lists: inspection::InspectionLists::new(cx),
            pointer_menu_focus: cx.focus_handle(),
            reference_menu_at: None,
            remote_facts: HashMap::new(),
            remote_facts_due: false,
            last_fetch: None,
            earlier_notice: None,
            menu_section: app_menu::MenuSection::File,
            menu_focus: app_menu::MenuFocus::new(cx),
            search,
            onboarding_identity,
            welcome: Default::default(),
            commit,
            inactive_drafts: HashMap::new(),
            github_repository: None,
            github_repository_known: false,
            github_repository_task: None,
            startup_log: None,
            local_task: None,
            sync_operation: None,
            running: None,
            background_transfer: None,
            clone_cancel: None,
            commit_publication: None,
            transfer_watch: None,
            copilot_settings: copilot_settings::CopilotSettings::new(window, cx),
            integrations: integrations::Integrations::new(window, cx),
            recent_pull_context: None,
            auto_conflict_attempts: HashMap::new(),
            assisted_apply_cancel: None,
            remote_preferences: None,
            background_fetch: None,
            github_notifications: check_notifications::Notifications::default(),
            push_recovery: None,
            github_link_search: None,
            pending_github_link: None,
            next_github_prune: None,
            local_partials: HashMap::new(),
            local_optional,
            clone_branch: cx.new(|cx| InputState::new(window, cx)),
            clone_replacing: None,
            clone_lfs: false,
            clone_submodules: false,
            clone_credentials: false,
            clone_github_tab: false,
            open_select: None,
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
            history,
            graph,
            graph_commit,
            changes_filter,
            changes: ChangesState::default(),
            inactive_changes: HashMap::new(),
            changed_rows: std::cell::RefCell::default(),
            unavailable_repositories: HashSet::new(),
            repository_summaries: HashMap::new(),
            summaries_task: None,
            recent_repositories: Vec::new(),
            diff,
            notice: None,
            success_notice: None,
            error: None,
            saving: false,
            pending_save: None,
            quitting: false,
            spelling: None,
            policy: QuitPolicy::default(),
            section: Section::Accounts,
            dragging: false,
            _subscriptions: subscriptions,
        };
        shell.update_kit_theme(window, cx);
        shell.load_spelling(cx);
        shell.find_tools(cx);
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
        self.read_global_identity(window, cx);
        if self.settings.onboarding == Onboarding::Ready
            && let Some(id) = self.services.repositories.initial.take()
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
        if self.quitting {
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
            theme.font_size = px(crate::typography::BODY);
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
            // Desktop's tooltip: --tooltip-background-color (gray-900 light, gray-800
            // dark) with --tooltip-color (gray-100). Tooltips read both the colour and the
            // token, so both are set.
            let background: gpui::Hsla = if mode.is_dark() {
                gpui::rgb(0x2f363d).into()
            } else {
                gpui::rgb(0x24292e).into()
            };
            let text: gpui::Hsla = gpui::rgb(0xf6f8fa).into();
            colors.popover = background;
            colors.popover_foreground = text;
            theme.tokens.popover = background.into();
            theme.tokens.popover_foreground = text.into();
        }
        if self.settings.theme() == Theme::HighContrast {
            let palette = Palette::new(true, true);
            let colors = &mut gpui_component::Theme::global_mut(cx).colors;
            colors.background = palette.background;
            colors.foreground = palette.text;
            colors.input = palette.border;
            colors.ring = palette.accent;
            colors.muted_foreground = palette.muted;
            colors.popover = palette.background;
            colors.popover_foreground = palette.text;
            let tokens = &mut gpui_component::Theme::global_mut(cx).tokens;
            tokens.popover = palette.background.into();
            tokens.popover_foreground = palette.text.into();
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
            Command::Submit => self.local_commit_available(),
            Command::Branches => {
                matches!(self.session.state(), SessionState::Active(..))
            }
            Command::Refresh => self.active.is_some(),
            Command::Changes
            | Command::History
            | Command::Graph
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
            Command::Changes | Command::History | Command::Graph => {
                let tab = match command {
                    Command::Changes => Tab::Changes,
                    Command::History => Tab::History,
                    _ => Tab::Graph,
                };
                if self.tab != tab {
                    self.clear_review(cx);
                    self.tab = tab;
                    if tab == Tab::Changes {
                        self.sync_worktree_review(window, cx);
                    }
                }
            }
            Command::Refresh => {
                if self.tab == Tab::Graph {
                    // Shift reads the whole graph again.
                    let request = if window.modifiers().shift {
                        desktop_core::GraphRequest::Reload
                    } else {
                        desktop_core::GraphRequest::Refresh
                    };
                    self.graph
                        .update(cx, |graph, cx| graph.request(request, cx));
                }
                self.remote_facts_due = true;
                self.refresh(window, cx)
            }
            Command::Submit => {
                let summary = self.draft(cx).summary.read(cx);
                if !summary.is_composing()
                    && !self.draft(cx).description.read(cx).is_composing()
                    && self.effective_summary(cx).is_some()
                    && self.tab == Tab::Changes
                {
                    self.preview_local_commit(local::CommitScope::Working, window, cx);
                }
            }
            Command::Quit => self.ask_to_quit(window, cx),
            Command::Browse => {
                if self.overlay == Some(Overlay::Menu) {
                    self.dismiss(window, cx);
                }
                self.open_folder(RepositoryFolder::Picker(None), window, cx);
            }
            Command::MoreWidth => self.resize(self.sidebar() + 16, cx),
            Command::LessWidth => self.resize(self.sidebar() - 16, cx),
        }
        if self.overlay == Some(Overlay::Menu) && !matches!(command, Command::OpenMenu) {
            self.dismiss(window, cx);
        }
        cx.notify();
    }

    fn load(&mut self, repository: RepositoryId, window: &mut Window, cx: &mut Context<Self>) {
        if self.active == Some(repository) {
            self.refresh(window, cx);
            return;
        }
        self.monitoring.take();
        self.stop_background_fetch();
        self.clear_review(cx);
        self.refresh_pending = false;
        self.reset_comparison(cx);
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
        // Each repository keeps its own commit draft, as in Desktop.
        if self.active != Some(repository) {
            let next = self
                .inactive_drafts
                .remove(&repository)
                .unwrap_or_else(|| CommitDraft::new(window, cx));
            let previous = self.replace_draft(next, cx);
            if let Some(previous_id) = self.active {
                self.inactive_drafts.insert(previous_id, previous);
            }
            self.configure_spelling(cx);
        }
        self.active = Some(repository);
        self.notice = None;
        self.error = None;
        if self.settings.last_repository != Some(repository) {
            self.settings.last_repository = Some(repository);
            self.queue_save(window, cx);
        }
        self.github_repository = None;
        self.github_repository_known = false;
        self.read_github_repository(repository, window, cx);
        self.read_session(repository, false, window, cx);
    }

    /// Records the startup timeline's UI steps through `sink`: the first repository read and
    /// the first diff shown.
    pub fn log_startup(&mut self, sink: StartupSink) {
        self.startup_log = Some((sink, Vec::new()));
    }

    fn startup_milestone(&mut self, step: &'static str) {
        let Some((sink, seen)) = &mut self.startup_log else {
            return;
        };
        if !seen.contains(&step) {
            seen.push(step);
            sink(step);
        }
        if seen.len() == 2 {
            self.startup_log = None;
        }
    }

    /// Identifies the repository on GitHub from its preferred remote (the current branch's
    /// upstream remote, else `origin`), as the pull request list does.
    fn read_github_repository(
        &mut self,
        repository: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(github), Some(registration)) = (
            self.services.github.clone(),
            self.registration(repository).cloned(),
        ) else {
            return;
        };
        let git = Arc::clone(&self.services.repositories.service);
        let worker = cx.background_spawn(async move {
            let inventory = git
                .collaboration_remotes(&registration, &CancelToken::default())
                .ok()?;
            let preferred = inventory
                .upstream
                .as_deref()
                .and_then(|upstream| upstream.split_once('/'))
                .map_or("origin", |(name, _)| name);
            let found = inventory
                .remotes
                .iter()
                .filter_map(|entry| {
                    let [address] = entry.fetch_urls.as_slice() else {
                        return None;
                    };
                    github.identify_remote(&entry.name, address)
                })
                .min_by_key(|remote| (remote.name != preferred, remote.name.clone()))
                .map(|remote| remote.repository);
            Some(found)
        });
        // A later read replaces this one.
        self.github_repository_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let found = worker.await;
            let _ = weak.update(cx, |shell, cx| {
                // After a failure, what was known stays.
                if shell.active == Some(repository)
                    && let Some(found) = found
                {
                    shell.github_repository_known = true;
                    shell.github_repository = found;
                    cx.notify();
                }
            });
        }));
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
        let service = Arc::clone(&self.services.repositories.service);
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
                        return executor
                            .spawn(async move { service.open_main(&registration, &worker_cancel) })
                            .await
                            .map(Some);
                    }
                };
                let Some(path) = path else { return Ok(None) };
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
                            shell.clear_repository(cx);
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
        let access = &mut self.services.repositories;
        access
            .registrations
            .retain(|known| known.id != registration.id);
        access.registrations.push(registration);
    }

    fn missing_registration(&self) -> Option<&Registration> {
        match self.session.state() {
            SessionState::Missing(id) => self.registration(*id),
            _ => None,
        }
    }

    fn clear_repository(&mut self, cx: &mut Context<Self>) {
        self.clear_review(cx);
        if let Some(id) = self.active.take() {
            self.inactive_changes.remove(&id);
            // Another folder may take this registration's place.
            self.local_partials.remove(&id);
            self.remote_facts.remove(&id);
        }
        self.commit_author = None;
        self.session.clear();
        self.session_task.take();
        self.monitoring.take();
        self.stop_background_fetch();
        self.refresh_pending = false;
        self.reset_comparison(cx);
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
        let Some(registration) = registration else {
            return;
        };
        let access = &self.services.repositories;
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
        let Some(registration) = registration else {
            return;
        };
        let access = &self.services.repositories;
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
                        shell
                            .services
                            .repositories
                            .registrations
                            .retain(|known| known.id != id);
                        shell.unavailable_repositories.remove(&id);
                        shell.clear_repository(cx);
                        shell.graph.update(cx, |graph, _| graph.forget(id));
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
        // Another dialog replaces Options, so its unsaved changes go as if it were cancelled.
        if !reopened {
            self.discard_options(window, cx);
        }
        if self.overlay.is_none() {
            self.previous_focus = window.focused(cx);
        }
        if overlay != Overlay::PullRequests {
            self.dialog.github.take();
        }
        if !reopened {
            self.earlier_notice = self.notice.clone();
        }
        self.overlay = Some(overlay);
        self.dialog.merge_choice = None;
        self.dialog.merge_options_open = false;
        if overlay != Overlay::RowMenu {
            self.dialog.row_menu = None;
        }
        if overlay == Overlay::Repositories {
            self.refresh_repository_summaries(cx);
        }
        if overlay == Overlay::Preferences {
            if !reopened {
                self.saved_preferences = Some(self.settings.clone());
            }
            self.load_integrations(window, cx);
            self.find_tools(cx);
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
                Overlay::CreateLocal => "repository path",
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

    /// Closing Options without Save puts back what changed while it was open.
    fn discard_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(saved) = self.saved_preferences.take() {
            restore_options(&mut self.settings, &saved);
            self.update_kit_theme(window, cx);
            self.configure_spelling(cx);
        }
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let restore_review = self.overlay == Some(Overlay::RowMenu);
        let closed_preferences = self.overlay == Some(Overlay::Preferences);
        self.discard_options(window, cx);
        if closed_preferences {
            self.copilot_settings.clear_credential(window, cx);
        }
        self.overlay = None;
        // Everything a dialog, menu or picker kept; dropping it cancels their work.
        self.dialog = dialog::DialogState::default();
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
        // A refresh behind the overlay left the diff waiting. One still running opens it.
        if self.session_task.is_none() && self.diff.read(cx).needs_reload() {
            self.sync_worktree_review(window, cx);
        }
        if closed_preferences && let Some(repository) = self.active {
            self.maybe_auto_suggest_conflicts(repository, window, cx);
        }
        cx.notify();
    }

    /// The sidebar's width in this window. The chosen width stays for a larger one.
    fn sidebar(&self) -> i32 {
        sidebar_width(self.settings.sidebar, self.window_width)
    }

    fn resize(&mut self, width: i32, cx: &mut Context<Self>) {
        self.settings.sidebar = sidebar_width(width, self.window_width);
        cx.notify();
    }

    /// Ends a drag of the sidebar's or the changed files' edge, and keeps the new width.
    fn end_pane_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let commit_view = self.commit_view().clone();
        let files = commit_view.update(cx, |history, _| history.end_files_drag());
        if std::mem::take(&mut self.dragging) || files {
            self.queue_save(window, cx);
        }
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
        let mut settings = self.settings.clone();
        if let Some(saved) = &self.saved_preferences {
            restore_options(&mut settings, saved);
        }
        self.pending_save = Some(settings);
        self.save_next(window, cx);
    }

    fn save_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(settings) = self.pending_save.take() else {
            if self.quitting {
                if self.graph.update(cx, |graph, _| graph.stop_all()) {
                    // Its end calls this again.
                    return;
                }
                self.session.close();
                self.session_task.take();
                self.monitoring.take();
                self.reset_comparison(cx);
                self.clear_review(cx);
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

    fn content(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        if self.settings.onboarding != Onboarding::Ready {
            return self.welcome(colors, cx);
        }
        match self.session.state() {
            SessionState::Loading(_) => div()
                .p_5()
                .child(crate::controls::loading(
                    "busy",
                    "Loading repository…",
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
                    return self.inspect_view(inspection, colors, cx);
                }
                // Sessions load with their inspection; show the wait until one arrives.
                div()
                    .p_5()
                    .child(crate::controls::loading(
                        "loading-inspection",
                        "Loading repository…",
                        colors,
                    ))
                    .into_any_element()
            }
        }
    }
}
