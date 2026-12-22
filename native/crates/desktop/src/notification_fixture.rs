//! Controlled API transport for the opt-in Windows toast smoke test.
use super::*;
use desktop_core::{
    CommandOutput, CommandSpec, GitHubAccount, GitHubCheckWatch, GitHubRepository, GitHubVault,
    Onboarding, Preferences, ProcessError, ProcessExecutor, Registration, SavedGitHubAccount,
    Secret,
};
use desktop_github::{Curl, GitHub};
use std::{io, os::windows::process::ExitStatusExt, process::ExitStatus};

const ORIGIN: &str = "https://checks.example.invalid";
const API: &str = "https://checks.example.invalid/api/v3/repos/fixture/watched/";
const HEAD: &str = "1111111111111111111111111111111111111111";
const PULL: &str = r#"{"number":9,"title":"Controlled native toast routing","state":"open","base":{"ref":"main","sha":"2222222222222222222222222222222222222222","repo":{"id":1,"full_name":"fixture/watched"}},"head":{"ref":"patch","sha":"1111111111111111111111111111111111111111","repo":{"id":1,"full_name":"fixture/watched"}}}"#;
const PRIVATE_REPOSITORY: &str = r#"{"full_name":"fixture/watched","clone_url":"https://checks.example.invalid/fixture/watched.git","default_branch":"main","private":true,"permissions":{"pull":true,"push":true}}"#;

fn fork_pull() -> String {
    PULL.replace(r#""ref":"patch","sha":"1111111111111111111111111111111111111111","repo":{"id":1,"full_name":"fixture/watched"}"#, r#""ref":"patch","sha":"1111111111111111111111111111111111111111","repo":{"id":2,"full_name":"fixture/fork"}"#)
}

#[derive(Clone)]
pub(super) struct Fixture(PathBuf);

struct ToastLog;

impl log::Log for ToastLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().contains("system_notifications")
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("Windows notification adapter: {}", record.args());
        }
    }
    fn flush(&self) {}
}

pub(super) fn enable_log() {
    if log::set_logger(&ToastLog).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
}

impl Fixture {
    pub(super) fn new(root: &Path, profile: &Path, other: Option<&Path>) -> Result<Self> {
        if !root.join(".notification-fixture").is_file()
            || profile != root.join("profile")
            || other != Some(root.join("unrelated").as_path())
        {
            bail!(
                "Use the isolated notification fixture directory and its profile and unrelated worktree."
            );
        }
        Ok(Self(root.to_owned()))
    }

    fn account() -> GitHubAccount {
        GitHubAccount {
            origin: ORIGIN.into(),
            id: 7,
            login: "fixture".into(),
        }
    }

    pub(super) fn seed(
        &self,
        service: &dyn desktop_core::RepositoryService,
        settings: &mut Preferences,
    ) -> Result<Registration> {
        let registration = service
            .open(&self.0.join("watched"), &CancelToken::default())
            .map_err(anyhow::Error::msg)?;
        let account = Self::account();
        service
            .assign_github_account(&registration, ORIGIN, Some(&account))
            .map_err(anyhow::Error::msg)?;
        settings.onboarding = Onboarding::Ready;
        settings.github_check_watches = if self.0.join("fork-workflow").is_file() {
            Vec::new()
        } else {
            vec![GitHubCheckWatch {
                worktree: registration.id,
                repository: GitHubRepository {
                    origin: ORIGIN.into(),
                    owner: "fixture".into(),
                    name: "watched".into(),
                },
                pull: 9,
                account,
            }]
        };
        Ok(registration)
    }

    pub(super) fn provider(&self, profile: &Path, executable: PathBuf) -> GitHub {
        let mut provider = GitHub::new(
            Curl {
                executable,
                directory: profile.to_owned(),
                process: Arc::new(self.clone()),
                system_proxy: None,
            },
            &[ORIGIN.into()],
        );
        provider
            .enable_vault(Arc::new(self.clone()))
            .expect("fixture vault");
        provider
    }

    pub(super) fn publication_mode(&self) -> bool {
        self.0.join("publication-check").is_file()
    }

    pub(super) fn publication_git(&self) -> Arc<dyn ProcessExecutor> {
        Arc::new(PublicationGit(self.0.clone()))
    }
}

struct PublicationGit(PathBuf);

impl ProcessExecutor for PublicationGit {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError> {
        if cancel.is_cancelled() {
            return Err(ProcessError::Cancelled);
        }
        if spec
            .arguments
            .iter()
            .any(|arg| arg == "push" || arg == "ls-remote" || arg == "fetch")
        {
            if !spec
                .arguments
                .iter()
                .any(|arg| arg.to_string_lossy().contains(ORIGIN))
            {
                return Err(io::Error::other("Unexpected fixture Git transport").into());
            }
            if spec.arguments.iter().any(|arg| arg == "push") {
                std::fs::write(self.0.join("initial-push-rejected"), b"")?;
                return Ok(CommandOutput {
                    status: ExitStatus::from_raw(1),
                    stdout: b"!\tHEAD:refs/heads/main\t[remote rejected]\n".to_vec(),
                    stderr: b"remote: fixture rejected first push\n".to_vec(),
                    record_ends: None,
                });
            }
            return Ok(CommandOutput {
                status: ExitStatus::from_raw(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
                record_ends: None,
            });
        }
        NativeProcess.run(spec, cancel)
    }
}

impl GitHubVault for Fixture {
    fn restore(&self) -> Result<Vec<(SavedGitHubAccount, Secret)>, String> {
        Ok(vec![(
            SavedGitHubAccount {
                account: Self::account(),
                expires_unix: None,
            },
            Secret::new(b"toast-fixture".to_vec()),
        )])
    }

    fn save(&self, _: &SavedGitHubAccount, _: &Secret) -> Result<(), String> {
        Ok(())
    }
    fn remove(&self, _: &GitHubAccount) -> Result<(), String> {
        Ok(())
    }
}

impl ProcessExecutor for Fixture {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError> {
        if cancel.is_cancelled() {
            return Err(ProcessError::Cancelled);
        }
        let path = spec
            .arguments
            .last()
            .and_then(|arg| arg.to_str())
            .and_then(|url| {
                url.strip_prefix(API)
                    .or_else(|| {
                        url.strip_prefix(
                            "https://checks.example.invalid/api/v3/repos/fixture/fork/",
                        )
                        .and_then(|path| path.starts_with("commits/").then_some("fork-checks"))
                    })
                    .or_else(|| {
                        (url == "https://checks.example.invalid/api/v3/user/repos")
                            .then_some("create-private")
                    })
                    .or_else(|| (url == API.trim_end_matches('/')).then_some(""))
            });
        let authenticated = spec
            .stdin
            .as_deref()
            .and_then(|body| std::str::from_utf8(body).ok())
            .is_some_and(|config| config.contains("Authorization: Bearer toast-fixture"));
        if !authenticated {
            return Err(io::Error::other("Unexpected fixture account").into());
        }
        let (path, _) = path
            .and_then(|value| value.split_once('?'))
            .or(path.map(|value| (value, "")))
            .ok_or_else(|| io::Error::other("Unexpected fixture endpoint"))?;
        let workflow = self.0.join("fork-workflow").is_file();
        let mut status = 200;
        let body = match path {
            "create-private" if self.publication_mode() => {
                let receipt = self.0.join("repository-create-attempts");
                let mut receipt = OpenOptions::new().create(true).append(true).open(receipt)?;
                receipt.write_all(b"POST\n")?;
                status = 201;
                PRIVATE_REPOSITORY.into()
            }
            "" if self.publication_mode() && self.0.join("initial-push-rejected").is_file() => {
                std::fs::write(self.0.join("repository-reconnected"), b"")?;
                PRIVATE_REPOSITORY.into()
            }
            "" if workflow => r#"{"permissions":{"push":true}}"#.into(),
            "pulls/9" if workflow => fork_pull(),
            "pulls" if workflow => format!("[{}]", fork_pull()),
            "actions/runs" if workflow => {
                std::fs::write(self.0.join("workflow-read"), b"")?;
                let state = if self.0.join("approved-workflow").is_file() {
                    "queued"
                } else {
                    "action_required"
                };
                format!(
                    r#"{{"workflow_runs":[{{"id":77,"run_attempt":1,"name":"Fixture fork build","event":"pull_request","status":"{state}","conclusion":null,"repository":{{"id":1}},"head_repository":{{"id":2}},"head_branch":"patch","head_sha":"{HEAD}"}}]}}"#
                )
            }
            "actions/runs/77/approve" if workflow => {
                let mut receipt = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(self.0.join("approved-workflow"))?;
                receipt.write_all(b"77\n")?;
                status = 201;
                String::new()
            }
            "pulls/9" => PULL.into(),
            "pulls" => format!("[{PULL}]"),
            "pulls/9/files" | "pulls/9/commits" => "[]".into(),
            "fork-checks" if workflow => r#"{"check_runs":[]}"#.into(),
            path if path == format!("commits/{HEAD}/check-runs") => {
                if self.0.join("pause-check-read").is_file() {
                    std::fs::write(self.0.join("check-read-paused"), b"")?;
                    let deadline = std::time::Instant::now() + Duration::from_secs(25);
                    while self.0.join("pause-check-read").is_file()
                        && std::time::Instant::now() < deadline
                    {
                        if cancel.is_cancelled() {
                            std::fs::write(self.0.join("assignment-cancelled-read"), b"")?;
                            return Err(ProcessError::Cancelled);
                        }
                        std::thread::sleep(Duration::from_millis(40));
                    }
                }
                if self.0.join("deny-checks").is_file() {
                    std::fs::write(self.0.join("denied-read"), b"")?;
                    return Ok(CommandOutput {
                        status: ExitStatus::from_raw(0),
                        stdout: b"HTTP/2 403 fixture\r\n\r\n{}".to_vec(),
                        stderr: Vec::new(),
                        record_ends: None,
                    });
                }
                let failed = self.0.join("fail-check").is_file();
                let attempt = if self.0.join("third-failure").is_file() {
                    17
                } else if self.0.join("second-failure").is_file() {
                    16
                } else {
                    15
                };
                std::fs::write(self.0.join(format!("check-{attempt}-read")), b"")?;
                std::fs::write(
                    self.0.join(if failed {
                        "failure-read"
                    } else {
                        "baseline-read"
                    }),
                    b"",
                )?;
                let status = if failed {
                    r#""status":"completed","conclusion":"failure""#
                } else {
                    r#""status":"in_progress","conclusion":null"#
                };
                format!(
                    r#"{{"check_runs":[{{"id":{attempt},"name":"Controlled check","head_sha":"{HEAD}","check_suite":{{"id":19}},{status}}}]}}"#
                )
            }
            _ => return Err(io::Error::other("Unexpected fixture request").into()),
        };
        Ok(CommandOutput {
            status: ExitStatus::from_raw(0),
            stdout: format!("HTTP/2 {status} fixture\r\n\r\n{body}").into_bytes(),
            stderr: Vec::new(),
            record_ends: None,
        })
    }
}
