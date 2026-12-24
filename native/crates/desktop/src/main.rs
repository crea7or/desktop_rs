#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(feature = "assisted-fixture")]
mod assisted_fixture;
mod copilot;
#[cfg(windows)]
mod github_accounts;
mod legacy_profile;
#[cfg(all(windows, feature = "notification-fixture"))]
mod notification_fixture;
mod repositories;

use anyhow::{Context, Result, bail};
use desktop_core::{Activation, CancelToken, RepositoryReads, SessionService};
use desktop_git::Git;
use desktop_platform::{Instance, NativeProcess, Paths, Resource, resolve_git};
use desktop_storage::Store;
use desktop_ui::{RepositoryAccess, Shell, ShellServices};
use gpui::{
    AppContext, AssetSource, SharedString, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use std::{
    borrow::Cow,
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

struct Assets(Vec<u8>);

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "refresh.svg" {
            return Ok(Some(Cow::Owned(self.0.clone())));
        }
        Ok(desktop_ui::load_asset(path))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(if path.is_empty() {
            let mut names = vec!["refresh.svg".into()];
            names.extend(desktop_ui::list_assets());
            names
        } else if path == "octicons" || path == "octicons/" {
            desktop_ui::list_assets()
        } else {
            Vec::new()
        })
    }
}

#[derive(Default)]
struct Options {
    profile: Option<PathBuf>,
    git: Option<PathBuf>,
    open: Option<PathBuf>,
    check_install: bool,
    fail_graphics: bool,
    exercise_quit: bool,
    exercise_startup_delay: bool,
    exercise_simulated: bool,
    copilot_cli: Option<PathBuf>,
    copilot_account: Option<String>,
    #[cfg(all(windows, feature = "notification-fixture"))]
    notification_fixture: Option<PathBuf>,
    #[cfg(feature = "assisted-fixture")]
    assisted_fixture: Option<PathBuf>,
    clone: Option<(String, Option<String>)>,
    link: Option<desktop_core::GitHubLink>,
    check_notice: Option<String>,
    help: bool,
}

impl Options {
    fn parse() -> Result<Self> {
        let mut args = std::env::args_os().skip(1);
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--profile") if options.profile.is_none() => {
                    let path = PathBuf::from(
                        args.next()
                            .context("Pass an absolute folder after --profile.")?,
                    );
                    if !path.is_absolute() {
                        bail!("Pass an absolute folder after --profile.");
                    }
                    options.profile = Some(path);
                }
                Some("--check-install") => options.check_install = true,
                Some("--git") if options.git.is_none() => {
                    options.git = Some(Self::absolute_path(args.next(), "--git")?)
                }
                Some("--open") if options.open.is_none() => {
                    options.open = Some(Self::sender_path(
                        args.next().context("Pass a folder after --open.")?,
                    )?)
                }
                Some("--help" | "-h" | "help") => {
                    options.help = true;
                    break;
                }
                Some("--link")
                    if options.open.is_none()
                        && options.clone.is_none()
                        && options.link.is_none() =>
                {
                    let link = args
                        .next()
                        .and_then(|value| value.into_string().ok())
                        .context("Pass a native GitHub repository link after --link.")?;
                    let notice = link.strip_prefix("desktop-native://check/");
                    #[cfg(all(windows, feature = "notification-fixture"))]
                    let notice = notice
                        .or_else(|| link.strip_prefix("desktop-native-toast-fixture://check/"));
                    if let Some(tag) = notice {
                        if !desktop_core::valid_check_notice_tag(tag) {
                            bail!("Invalid native check notification link.");
                        }
                        options.check_notice = Some(tag.to_owned());
                    } else {
                        options.link = Some(
                            desktop_github::open_repository_link(&link, &enterprise_origins())
                                .map_err(anyhow::Error::msg)?,
                        );
                    }
                    if args.next().is_some() {
                        bail!("Pass a single repository link.");
                    }
                    break;
                }
                Some("open") if options.open.is_none() && options.clone.is_none() => {
                    options.open = Some(Self::sender_path(
                        args.next().unwrap_or_else(|| ".".into()),
                    )?);
                    if args.next().is_some() {
                        bail!("Pass a single repository folder to open.");
                    }
                    break;
                }
                Some("clone") if options.open.is_none() && options.clone.is_none() => {
                    let mut url = None;
                    let mut branch = None;
                    while let Some(arg) = args.next() {
                        let arg = arg.into_string().map_err(|_| {
                            anyhow::anyhow!("Enter a valid repository URL and branch.")
                        })?;
                        match arg.as_str() {
                            "-b" | "--branch" if branch.is_none() => {
                                branch = Some(
                                    args.next()
                                        .and_then(|value| value.into_string().ok())
                                        .context("Pass a branch name after --branch.")?,
                                );
                            }
                            _ if !arg.starts_with('-') && url.is_none() => url = Some(arg),
                            _ => bail!("Use clone [-b branch] <url or owner/name>."),
                        }
                    }
                    let mut url = url.context("Pass a repository URL or owner/name to clone.")?;
                    if let Some((owner, repo)) = url.split_once('/')
                        && [owner, repo].iter().all(|part| {
                            !part.is_empty()
                                && !matches!(*part, "." | "..")
                                && part.bytes().all(|byte| {
                                    byte.is_ascii_alphanumeric()
                                        || matches!(byte, b'_' | b'-' | b'.')
                                })
                        })
                    {
                        url = format!("https://github.com/{url}");
                    } else if !url.contains("://") && !url.starts_with("git@") {
                        url = Self::sender_path(url.into())?
                            .into_os_string()
                            .into_string()
                            .map_err(|_| {
                                anyhow::anyhow!(
                                    "The clone source path cannot be displayed as text."
                                )
                            })?;
                    }
                    options.clone = Some((url, branch));
                    break;
                }
                Some("--simulate-graphics-failure") => options.fail_graphics = true,
                Some("--exercise-quit") => options.exercise_quit = true,
                Some("--exercise-startup-delay") => options.exercise_startup_delay = true,
                Some("--exercise-simulated") => options.exercise_simulated = true,
                Some("--copilot-cli") if options.copilot_cli.is_none() => {
                    options.copilot_cli = Some(Self::absolute_path(args.next(), "--copilot-cli")?);
                }
                Some("--copilot-account") if options.copilot_account.is_none() => {
                    options.copilot_account = Some(
                        args.next()
                            .and_then(|value| value.into_string().ok())
                            .context("Pass a GitHub.com login after --copilot-account.")?,
                    );
                }
                #[cfg(feature = "assisted-fixture")]
                Some("--assisted-fixture") if options.assisted_fixture.is_none() => {
                    options.assisted_fixture =
                        Some(Self::absolute_path(args.next(), "--assisted-fixture")?);
                }
                #[cfg(all(windows, feature = "notification-fixture"))]
                Some("--exercise-notifications") if options.notification_fixture.is_none() => {
                    options.notification_fixture = Some(Self::absolute_path(
                        args.next(),
                        "--exercise-notifications",
                    )?);
                }
                _ if !arg.to_string_lossy().starts_with('-') && options.open.is_none() => {
                    options.open = Some(Self::sender_path(arg)?);
                    if args.next().is_some() {
                        bail!("Pass a single repository folder to open.");
                    }
                    break;
                }
                _ => bail!(
                    "Unknown native preview argument. Supported options are documented in native/README.md."
                ),
            }
        }
        if options.exercise_simulated
            && (options.open.is_some()
                || options.git.is_some()
                || options.clone.is_some()
                || options.link.is_some()
                || options.check_notice.is_some())
        {
            bail!("The simulated fixture cannot accept a real repository or Git override.");
        }
        Ok(options)
    }

    fn sender_path(value: std::ffi::OsString) -> Result<PathBuf> {
        std::path::absolute(PathBuf::from(value))
            .context("Could not resolve the repository path in the invoking directory.")
    }

    fn absolute_path(value: Option<std::ffi::OsString>, option: &str) -> Result<PathBuf> {
        let path = value.map(PathBuf::from).filter(|path| path.is_absolute());
        path.with_context(|| format!("Pass an absolute path after {option}."))
    }
}

#[derive(Clone)]
struct Diagnostics(PathBuf);

fn enterprise_origins() -> Vec<String> {
    std::env::var("DESKTOP_NATIVE_GITHUB_ENTERPRISE")
        .unwrap_or_default()
        .split(',')
        .map(str::to_owned)
        .collect()
}

impl Diagnostics {
    fn rotate(&self) {
        const MAX_BYTES: u64 = 512 * 1024;
        if self.0.metadata().is_ok_and(|info| info.len() >= MAX_BYTES) {
            let previous = self.0.with_extension("previous.log");
            let _ = std::fs::remove_file(&previous);
            let _ = std::fs::rename(&self.0, previous);
        }
    }

    /// A startup step and the milliseconds since `main` began, for the startup timeline.
    fn milestone(&self, step: &str) {
        let elapsed = STARTED
            .get()
            .map_or(0, |started| started.elapsed().as_millis());
        self.event(&format!("startup {step} +{elapsed}ms"));
    }

    fn event(&self, event: &str) {
        if let Ok(mut output) = OpenOptions::new().create(true).append(true).open(&self.0) {
            let _ = writeln!(output, "{event}");
        }
    }
}

fn read_resources(paths: &Paths, diagnostic: &Diagnostics) -> Result<Assets> {
    paths
        .resource(Resource::RefreshIcon)
        .map(Assets)
        .inspect_err(|_| {
            diagnostic.event("startup_resource_missing");
        })
}

fn run() -> Result<()> {
    let options = Options::parse()?;
    if options.help {
        println!(
            "Desktop Native\n  desktop-native open [folder]\n  desktop-native <folder>\n  desktop-native clone [-b branch] <url or owner/name>\n  desktop-native --link <native GitHub repository link>\nOptions before the action: --profile <absolute folder>, --git <absolute executable>\nCopilot: --copilot-cli <absolute executable> --copilot-account <GitHub.com login>"
        );
        return Ok(());
    }
    #[cfg(windows)]
    let default_profile = options.profile.is_none();
    let executable = std::env::current_exe()?;
    let paths = Paths::resolve(options.profile, &executable)?;
    if options.check_install {
        paths.resource(Resource::RefreshIcon)?;
        println!("Required resource found beside executable.");
        return Ok(());
    }
    let initial_action = options
        .clone
        .as_ref()
        .map(|(url, branch)| Activation::CloneRepository {
            url: url.clone(),
            branch: branch.clone(),
        })
        .or_else(|| options.link.clone().map(Activation::OpenGitHub))
        .or_else(|| {
            options
                .check_notice
                .clone()
                .map(Activation::OpenCheckNotice)
        });
    let activation = options
        .open
        .clone()
        .map(Activation::OpenRepository)
        .or_else(|| initial_action.clone())
        .unwrap_or(Activation::ShowWindow);
    let Instance::Owner(mut owner) = Instance::elect_with(&paths.profile, activation)? else {
        return Ok(());
    };
    let diagnostics = Diagnostics(paths.profile.join("diagnostics.log"));
    diagnostics.rotate();
    diagnostics.event("profile_owner_acquired");
    diagnostics.milestone("profile");
    if options.exercise_startup_delay {
        thread::sleep(Duration::from_millis(900));
    }
    let remote = match desktop_platform::is_remote_session() {
        Some(true) => "remote",
        Some(false) => "local",
        None => "unknown",
    };
    diagnostics.event(&format!("display_session={remote}"));
    let assets = read_resources(&paths, &diagnostics)?;
    if options.fail_graphics {
        diagnostics.event("startup_graphics_unavailable injected=true");
        bail!(
            "Graphics initialization failed. Reopen the preview from a supported local desktop with an available display adapter."
        );
    }
    let store = Store::open(&paths.profile)
        .inspect_err(|_| diagnostics.event("startup_profile_open_failed"))?;
    let settings = store
        .preferences()
        .inspect_err(|_| diagnostics.event("startup_preferences_read_failed"))?;
    diagnostics.milestone("preferences");
    let mut startup_error = None;
    let registrations = if options.exercise_simulated {
        Vec::new()
    } else {
        store.registrations()?
    };
    let store = Arc::new(Mutex::new(store));
    let transport: Arc<dyn desktop_core::ProcessExecutor> = Arc::new(NativeProcess);
    #[cfg(all(windows, feature = "notification-fixture"))]
    let fixture = options
        .notification_fixture
        .as_ref()
        .map(|path| {
            notification_fixture::Fixture::new(path, &paths.profile, options.open.as_deref())
        })
        .transpose()?;
    #[cfg(all(windows, feature = "notification-fixture"))]
    let app_identity = if fixture.is_some() {
        "org.desktopnative.checkfixture"
    } else {
        "org.desktopnative.preview"
    };
    #[cfg(not(all(windows, feature = "notification-fixture")))]
    let app_identity = "org.desktopnative.preview";
    #[cfg(windows)]
    let toast_protocol = default_profile.then_some("desktop-native");
    #[cfg(all(windows, feature = "notification-fixture"))]
    let toast_protocol = if fixture.is_some() {
        Some("desktop-native-toast-fixture")
    } else {
        toast_protocol
    };
    #[cfg(windows)]
    let github_toast: Option<desktop_ui::GitHubToast> = toast_protocol
        .filter(|protocol| desktop_platform::check_toast::available(protocol, &executable))
        .map(|protocol| {
            Arc::new(move |tag: &str, show| {
                desktop_platform::check_toast::update(app_identity, protocol, tag, show)
            }) as desktop_ui::GitHubToast
        });
    #[cfg(not(windows))]
    let github_toast = None;
    #[cfg(all(windows, feature = "notification-fixture"))]
    let github_check_poll_interval = fixture.as_ref().map(|_| {
        notification_fixture::enable_log();
        Duration::from_secs(6)
    });
    #[cfg(not(all(windows, feature = "notification-fixture")))]
    let github_check_poll_interval = None;
    #[cfg(all(windows, feature = "notification-fixture"))]
    let mut settings = settings;
    let (sessions, repositories): (Arc<dyn SessionService>, RepositoryAccess) = if options
        .exercise_simulated
    {
        // The foundation demo: in-memory repositories behind the real services.
        let demo = Arc::new(desktop_ui::demo::DemoRepositories::new(true));
        (
            demo.clone(),
            RepositoryAccess {
                service: demo,
                registrations: desktop_ui::demo::registrations(),
                initial: None,
                tool_label: "Demo repositories".into(),
            },
        )
    } else {
        let executable = resolve_git(options.git.as_deref(), &paths.resources)?;
        let git_process: Arc<dyn desktop_core::ProcessExecutor> = Arc::new(NativeProcess);
        #[cfg(all(windows, feature = "notification-fixture"))]
        let git_process = fixture
            .as_ref()
            .filter(|fixture| fixture.publication_mode())
            .map_or(git_process, |fixture| fixture.publication_git());
        let git = Git::new(executable.path, git_process).with_search_path(executable.search_path);
        #[cfg(windows)]
        let git = git
            .with_system_proxy(desktop_platform::system_proxy)
            .with_credential_broker(desktop_platform::bind_credentials);
        let tool = git.verify()?;
        diagnostics.milestone("git_verified");
        diagnostics.event(&format!(
            "git_origin={} lfs_available={}",
            executable.origin, tool.lfs_available
        ));
        let service = Arc::new(repositories::GitRepositories {
            git,
            store: store.clone(),
            ownership: Default::default(),
            graphs: Some(desktop_storage::GraphFiles::new(paths.cache.join("graphs"))),
        });
        let mut registrations = registrations;
        #[cfg(all(windows, feature = "notification-fixture"))]
        if let Some(fixture) = &fixture {
            registrations.push(fixture.seed(service.as_ref(), &mut settings)?);
        }
        let mut initial = None;
        if let Some(path) = &options.open {
            match service.open(path, &CancelToken::default()) {
                Ok(registration) => {
                    initial = Some(registration.id);
                    registrations.retain(|known| known.id != registration.id);
                    registrations.push(registration);
                }
                Err(error) => startup_error = Some(error),
            }
        }
        // Without a folder to open, reopen the repository selected last, as Desktop does,
        // while it is still registered.
        if options.open.is_none() {
            initial = settings
                .last_repository
                .filter(|id| registrations.iter().any(|known| known.id == *id));
        }
        let tool_label = format!(
            "{} · {} · LFS {}",
            tool.version,
            executable.origin,
            if tool.lfs_available {
                "available"
            } else {
                "unavailable"
            }
        );
        (
            service.clone(),
            RepositoryAccess {
                service,
                registrations,
                initial,
                tool_label,
            },
        )
    };
    let write_diagnostics = diagnostics.clone();
    let github = desktop_platform::system_curl()
        .filter(|_| !options.exercise_simulated)
        .map(|executable| {
            #[cfg(all(windows, feature = "notification-fixture"))]
            if let Some(fixture) = &fixture {
                return Arc::new(fixture.provider(&paths.profile, executable))
                    as Arc<dyn desktop_core::GitHubService>;
            }
            let origins = enterprise_origins();
            let client_ids = std::env::var("DESKTOP_NATIVE_GITHUB_CLIENT_IDS").unwrap_or_default();
            let client_ids = client_ids
                .split(',')
                .filter_map(|entry| entry.split_once('='))
                .map(|(origin, client_id)| (origin.trim().to_owned(), client_id.trim().to_owned()));
            let service = desktop_github::GitHub::new(
                desktop_github::Curl {
                    executable,
                    directory: paths.profile.clone(),
                    process: transport,
                    #[cfg(windows)]
                    system_proxy: Some(desktop_platform::system_proxy),
                    #[cfg(not(windows))]
                    system_proxy: None,
                },
                &origins,
            )
            .with_client_ids(client_ids);
            #[cfg(windows)]
            let service = {
                let mut service = service;
                if let Ok(profile) = desktop_platform::directory_identity(&paths.profile)
                    && let Err(_error) =
                        service.enable_vault(Arc::new(github_accounts::ProfileVault {
                            profile,
                            store: store.clone(),
                        }))
                {
                    diagnostics.event("github_account_vault_unavailable");
                }
                service
            };
            Arc::new(service) as Arc<dyn desktop_core::GitHubService>
        });
    #[cfg(windows)]
    let copilot_run_storage = copilot::prepare_run_storage(&paths.cache.join("copilot-runs"));
    #[cfg(not(windows))]
    let copilot_run_storage = None;
    #[cfg(windows)]
    let managed_copilot = if options.copilot_cli.is_none() && !options.exercise_simulated {
        desktop_platform::directory_identity(&paths.profile)
            .ok()
            .map(|identity| {
                Arc::new(copilot::CopilotVault {
                    identity,
                    run_storage: copilot_run_storage.clone(),
                }) as Arc<dyn desktop_core::ManagedCopilot>
            })
    } else {
        None
    };
    #[cfg(not(windows))]
    let managed_copilot: Option<Arc<dyn desktop_core::ManagedCopilot>> = None;
    let assisted: Option<Arc<dyn desktop_core::AssistedProposalSource>> =
        match (&options.copilot_cli, &options.copilot_account) {
            (Some(executable), Some(account)) => Some(Arc::new(
                copilot::Copilot::configured(executable, account)?
                    .with_run_storage(copilot_run_storage),
            )),
            (None, None) => managed_copilot.as_ref().and_then(|manager| {
                let selected = settings.active_copilot_account.as_deref()?;
                let entry = settings
                    .copilot_accounts
                    .iter()
                    .find(|entry| entry.storage_key() == selected)?;
                manager.configure(entry, None).ok()
            }),
            _ => {
                bail!("Pass both --copilot-cli and --copilot-account to enable Copilot proposals.")
            }
        };
    #[cfg(feature = "assisted-fixture")]
    let assisted = match options.assisted_fixture.as_ref() {
        Some(path) if assisted.is_none() => Some(Arc::new(assisted_fixture::Fixture(path.clone()))
            as Arc<dyn desktop_core::AssistedProposalSource>),
        Some(_) => bail!("Choose either Copilot or the local proposal fixture."),
        None => assisted,
    };
    #[cfg(feature = "assisted-fixture")]
    let managed_copilot = if options.assisted_fixture.is_some() {
        None
    } else {
        managed_copilot
    };
    let services = ShellServices {
        sessions,
        repositories,
        github,
        github_check_poll_interval,
        github_toast,
        assisted,
        managed_copilot,
        save: Arc::new(move |preferences| {
            let result = store
                .lock()
                .map_err(|_| anyhow::anyhow!("The profile writer is unavailable."))?
                .save(&preferences);
            if result.is_err() {
                write_diagnostics.event("preferences_write_failed");
            }
            result
        }),
        capabilities: desktop_core::Capabilities {
            // Until the dictionaries turn out to be missing.
            spellcheck: cfg!(windows),
            external_tools: !options.exercise_simulated,
        },
        tools: (!options.exercise_simulated)
            .then(|| std::sync::Arc::new(desktop_platform::installed_tools) as _),
        #[cfg(windows)]
        spelling: Some(Box::new(desktop_platform::system_spelling)),
        #[cfg(not(windows))]
        spelling: None,
    };
    diagnostics.milestone("services");
    let startup = diagnostics.clone();
    let result = std::rc::Rc::new(std::cell::RefCell::new(Ok(())));
    let startup_result = result.clone();
    // GPUI's Windows backend can panic before an App exists if graphics initialization fails.
    // Suppress the default panic dump, which can include local paths, and report a fixed diagnostic.
    std::panic::set_hook(Box::new(|info| {
        eprintln!("The native preview encountered an internal error.");
        if cfg!(debug_assertions) {
            eprintln!("{info}");
        }
    }));
    let graphics =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(gpui_platform::application));
    let app = graphics.map_err(|_| {
        diagnostics.event("startup_graphics_unavailable");
        anyhow::anyhow!("Could not initialize the GPUI backend. Check the display or graphics driver, then retry.")
    })?;
    app.with_assets(assets).run(move |cx| {
        cx.set_app_identity(app_identity, "Desktop Native");
        gpui_component_init(cx);
        follow_animation_setting(cx);
        let bounds = desktop_ui::restored_bounds(settings.window, cx);
        // Desktop draws its own title bar on Windows and Linux and keeps the system one on macOS.
        let titlebar = TitlebarOptions {
            title: Some("Desktop Native".into()),
            appears_transparent: !cfg!(target_os = "macos"),
            ..Default::default()
        };
        let window_diagnostics = startup.clone();
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(titlebar), window_min_size: Some(size(px(720.), px(480.))),
                ..Default::default()
            },
            move |window, cx| {
                let shell = cx.new(|cx| Shell::new(settings, services, window, cx));
                if options.exercise_quit {
                    shell.update(cx, |shell, _| shell.exercise_quit());
                }
                if let Some(error) = startup_error {
                    shell.update(cx, |shell, cx| shell.report_open_error(error.into(), cx));
                }
                window_diagnostics.event(&format!("window_opened scale={:.2}", window.scale_factor()));
                window_diagnostics.milestone("window");
                let sink = window_diagnostics.clone();
                shell.update(cx, |shell, _| {
                    shell.log_startup(Box::new(move |step| sink.milestone(step)))
                });
                desktop_ui::component_root(shell, window, cx)
            },
        );
        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx| {
            let handle = match window.await {
                Ok(handle) => handle,
                Err(_) => {
                    startup.event("startup_window_failed");
                    *startup_result.borrow_mut() = Err(anyhow::anyhow!("Could not open the native window. Check the display connection and graphics driver."));
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            cx.update(|cx| cx.activate(true));
            let mut pending = std::collections::VecDeque::from_iter(initial_action);
            let mut passes = 0u32;
            loop {
                // The setting can change while the app runs; about once a second is soon enough.
                passes = passes.wrapping_add(1);
                if passes.is_multiple_of(25) {
                    cx.update(follow_animation_setting);
                }
                if pending.len() < 8 && let Some(activation) = owner.poll() && !pending.contains(&activation) {
                    startup.event(if activation == Activation::ShowWindow { "activation_show_window" } else { "activation_received" });
                    pending.push_back(activation);
                }
                if let Some(activation) = pending.front() {
                    let update = handle.update(cx, |root, window, cx| {
                        if let Ok(shell) = root.view().clone().downcast::<Shell>() {
                            shell.update(cx, |shell, cx| shell.activate_request(activation, window, cx))
                        } else { true }
                    });
                    match update {
                        Ok(true) => { pending.pop_front(); }
                        Ok(false) => {}
                        Err(_) => break,
                    }
                }
                executor.timer(Duration::from_millis(40)).await;
            }
        }).detach();
    });
    diagnostics.event("application_exited");
    std::mem::replace(&mut *result.borrow_mut(), Ok(()))
}

fn gpui_component_init(cx: &mut gpui::App) {
    desktop_ui::init_components(cx);
    desktop_ui::bindings(cx);
}

/// When `main` began; startup milestones count from here.
static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn main() {
    STARTED.get_or_init(std::time::Instant::now);
    let mut migration_args = std::env::args_os().skip(1);
    if let Some(action @ ("--preview-legacy" | "--import-legacy")) = migration_args
        .next()
        .as_deref()
        .and_then(std::ffi::OsStr::to_str)
    {
        if let Err(error) = legacy_profile::run(action == "--import-legacy", migration_args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(windows)]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(std::ffi::OsStr::new("--git-credential-helper")) {
            let action = args.next();
            let result = action
                .as_deref()
                .and_then(std::ffi::OsStr::to_str)
                .filter(|_| args.next().is_none())
                .map(desktop_platform::credential_helper);
            std::process::exit(if matches!(result, Some(Ok(()))) { 0 } else { 1 });
        }
    }
    if let Err(error) = run() {
        let message = error.to_string();
        eprintln!("{message}");
        if cfg!(all(windows, not(debug_assertions)))
            && !std::env::args_os()
                .skip(1)
                .any(|arg| arg == "--check-install")
        {
            desktop_platform::report_startup_error(Path::new("Desktop Native"), &message);
        }
        std::process::exit(1);
    }
}

/// Shows everything at rest when the system's settings turn animations off.
fn follow_animation_setting(cx: &mut gpui::App) {
    cx.set_reduce_motion(desktop_platform::animations_enabled() == Some(false));
}
