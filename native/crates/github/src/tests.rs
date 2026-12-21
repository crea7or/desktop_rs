use super::*;
use desktop_core::{CommandOutput, CommandSpec, ProcessError, ProcessExecutor};
use serde_json::{Value, json};
use std::{collections::VecDeque, path::PathBuf, process::ExitStatus, sync::Arc};

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
#[cfg(windows)]
use std::os::windows::process::ExitStatusExt;

#[derive(Default)]
struct Script(Mutex<VecDeque<Exchange>>);

struct Exchange {
    url: &'static str,
    input: &'static str,
    status: u16,
    headers: &'static str,
    body: Value,
}

impl Script {
    fn push(
        &self,
        url: &'static str,
        input: &'static str,
        status: u16,
        headers: &'static str,
        body: Value,
    ) {
        self.0.lock().unwrap().push_back(Exchange {
            url,
            input,
            status,
            headers,
            body,
        });
    }
}

impl ProcessExecutor for Script {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError> {
        assert!(!cancel.is_cancelled());
        let exchange = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .expect("Unexpected HTTP request");
        assert_eq!(spec.arguments.last().unwrap(), exchange.url);
        assert_eq!(spec.arguments.first().unwrap(), "--disable");
        assert!(
            !spec
                .arguments
                .iter()
                .any(|arg| arg == "--location" || arg == "--insecure")
        );
        let input = std::str::from_utf8(spec.stdin.as_ref().unwrap()).unwrap();
        if exchange.input.is_empty() {
            assert!(!input.contains("Authorization:"));
        } else {
            assert!(input.contains(exchange.input));
        }
        let stdout = format!(
            "HTTP/2 {} fixture\r\n{}\r\n{}",
            exchange.status, exchange.headers, exchange.body
        )
        .into_bytes();
        Ok(CommandOutput {
            status: ExitStatus::from_raw(0),
            stdout,
            stderr: Vec::new(),
            record_ends: None,
        })
    }
}

fn github(script: Arc<Script>) -> GitHub {
    GitHub::new(
        Curl {
            executable: PathBuf::from("curl"),
            directory: PathBuf::new(),
            process: script,
            system_proxy: None,
        },
        &["https://git.internal".into()],
    )
}

const FIRST: &str =
    "https://api.github.com/repos/team/project/pulls?state=open&per_page=100&page=1";
const SECOND: &str =
    "https://api.github.com/repos/team/project/pulls?state=open&per_page=100&page=2";
const DETAILS: &str = "https://api.github.com/repos/team/project/pulls/9";
const BRANCH: &str = "1111111111111111111111111111111111111111";

fn pull(number: u64, head_repo: Value) -> Value {
    json!({
        "number": number, "title": "Bring change", "draft": true, "state": "open", "body": "description",
        "base": {"ref": "main", "sha": "2222222222222222222222222222222222222222", "repo": {"id": 2, "full_name": "Team/Project"}},
        "head": {"ref": "feature/one", "sha": BRANCH, "repo": head_repo}
    })
}

#[test]
fn pagination_validates_repository_and_ignores_untrusted_link_target() {
    let script = Arc::new(Script::default());
    script.push(
        FIRST,
        "",
        200,
        "ETag: \"page-one\"\r\nLink: <https://untrusted.invalid/>; rel=\"next\"\r\n",
        json!([pull(8, json!(null))]),
    );
    script.push(
        SECOND,
        "",
        200,
        "",
        json!([pull(9, json!({"id": 3, "full_name": "Alice/Project"}))]),
    );
    script.push(
        FIRST,
        "If-None-Match: \\\"page-one\\\"",
        304,
        "",
        json!(null),
    );
    script.push(
        SECOND,
        "",
        200,
        "",
        json!([pull(9, json!({"id": 3, "full_name": "Alice/Project"}))]),
    );
    let github = github(script.clone());
    let remote = github
        .identify_remote("origin", "git@github.com:Team/Project.git")
        .unwrap();
    let cancel = CancelToken::default();
    let list = github
        .list_pulls(&remote.repository, None, &cancel)
        .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].head.repository_id, None);
    assert_eq!(list[1].head.repository_id, Some(3));
    assert_eq!(list[1].author, "Unknown author");
    assert_eq!(
        github
            .list_pulls(&remote.repository, None, &cancel)
            .unwrap(),
        list
    );
    assert!(script.0.lock().unwrap().is_empty());
    assert!(
        github
            .identify_remote(
                "origin",
                "https://github.com@elsewhere.invalid/Team/Project"
            )
            .is_none()
    );
    assert!(
        github
            .identify_remote("origin", "https://github.com/Team/../Project")
            .is_none()
    );
    let enterprise = github
        .identify_remote("origin", "https://git.internal/Team/Project.git")
        .unwrap();
    assert_eq!(
        github
            .page(
                &enterprise.repository,
                GitHubPage::File(&oid(BRANCH).unwrap(), "dir/name #.txt")
            )
            .unwrap(),
        format!("https://git.internal/team/project/blob/{BRANCH}/dir/name%20%23.txt")
    );
    assert!(
        github
            .page(
                &enterprise.repository,
                GitHubPage::File(&oid(BRANCH).unwrap(), "dir/../escape")
            )
            .is_none()
    );
}

#[test]
fn details_discard_a_moving_base_and_rate_limits_pause_retries() {
    let script = Arc::new(Script::default());
    let row = pull(9, json!({"id": 2, "full_name": "Team/Project"}));
    script.push(DETAILS, "", 200, "", row.clone());
    script.push(
        "https://api.github.com/repos/team/project/pulls/9/commits?per_page=100&page=1",
        "",
        200,
        "",
        json!([{ "sha": BRANCH, "commit": {"message":"subject\nbody"} }]),
    );
    script.push(
        "https://api.github.com/repos/team/project/pulls/9/files?per_page=100&page=1",
        "",
        200,
        "",
        json!([{ "filename": "note.txt", "status": "added" }]),
    );
    script.push("https://api.github.com/repos/team/project/commits/1111111111111111111111111111111111111111/check-runs?per_page=100&page=1",
        "", 200, "", json!({"check_runs": [{ "name": "Compile", "status": "completed", "conclusion": "success" }]}));
    let mut changed = row;
    changed["base"]["sha"] = json!(BRANCH);
    script.push(DETAILS, "", 200, "", changed);
    script.push(FIRST, "", 429, "Retry-After: 60\r\n", json!(null));
    let github = github(script.clone());
    let remote = github
        .identify_remote("origin", "https://github.com/team/project.git")
        .unwrap();
    let cancel = CancelToken::default();
    assert!(
        github
            .pull_details(&remote.repository, 9, None, &cancel)
            .unwrap_err()
            .contains("changed during review")
    );
    for _ in 0..2 {
        assert!(
            github
                .list_pulls(&remote.repository, None, &cancel)
                .unwrap_err()
                .contains("limit reached")
        );
    }
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn provider_read_errors_distinguish_access_timeout_and_interruption() {
    struct Transport {
        http: Script,
        failures: Mutex<VecDeque<ProcessError>>,
    }
    impl ProcessExecutor for Transport {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            if !self.http.0.lock().unwrap().is_empty() {
                self.http.run(spec, cancel)
            } else {
                Err(self
                    .failures
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("Unexpected retry"))
            }
        }
    }
    let transport = Arc::new(Transport {
        http: Script::default(),
        failures: Mutex::new(VecDeque::from([
            ProcessError::Timeout,
            ProcessError::Cancelled,
        ])),
    });
    for (status, headers) in [
        (401, ""),
        (403, ""),
        (
            403,
            "X-GitHub-SSO: required; url=https://untrusted.invalid/\r\n",
        ),
        (404, ""),
    ] {
        transport.http.push(FIRST, "", status, headers, json!(null));
    }
    let client = GitHub::new(
        Curl {
            executable: "curl".into(),
            directory: PathBuf::new(),
            process: transport.clone(),
            system_proxy: None,
        },
        &[],
    );
    let repository = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap()
        .repository;
    let cancel = CancelToken::default();
    for text in [
        "authorization",
        "denied access",
        "single sign-on",
        "could not find",
        "timed out",
        "cancelled",
    ] {
        let error = client.list_pulls(&repository, None, &cancel).unwrap_err();
        assert!(error.contains(text), "{error}");
        assert!(!error.contains("untrusted.invalid"));
    }
    assert!(transport.failures.lock().unwrap().is_empty());
}

#[test]
fn same_visible_login_remains_separate_across_hosts_and_rate_limits() {
    const ENTERPRISE: &str =
        "https://git.internal/api/v3/repos/team/project/pulls?state=open&per_page=100&page=1";
    let script = Arc::new(Script::default());
    let client = github(script.clone());
    let first = stored_account(&client, "cloud-session");
    let second = GitHubAccount {
        origin: "https://git.internal".into(),
        ..first.clone()
    };
    client
        .restore_accounts(vec![(
            desktop_core::SavedGitHubAccount {
                account: second.clone(),
                expires_unix: None,
            },
            desktop_core::Secret::new(b"enterprise-session".to_vec()),
        )])
        .unwrap();
    let cloud = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap()
        .repository;
    let enterprise = client
        .identify_remote("origin", "https://git.internal/team/project")
        .unwrap()
        .repository;
    let cancel = CancelToken::default();
    assert!(
        client
            .list_pulls(&enterprise, Some(&first), &cancel)
            .unwrap_err()
            .contains("different host")
    );
    script.push(
        FIRST,
        "Bearer cloud-session",
        429,
        "Retry-After: 60\r\n",
        json!(null),
    );
    assert!(
        client
            .list_pulls(&cloud, Some(&first), &cancel)
            .unwrap_err()
            .contains("limit")
    );
    script.push(
        ENTERPRISE,
        "Bearer enterprise-session",
        200,
        "ETag: \"private-enterprise\"\r\n",
        json!([pull(9, json!(null))]),
    );
    assert_eq!(
        client
            .list_pulls(&enterprise, Some(&second), &cancel)
            .unwrap()
            .len(),
        1
    );
    client.sign_out(&first).unwrap();
    assert_eq!(
        client.accounts(&second.origin),
        std::slice::from_ref(&second)
    );
    script.push(ENTERPRISE, "Bearer enterprise-session", 200, "", json!([]));
    assert!(
        client
            .list_pulls(&enterprise, Some(&second), &cancel)
            .unwrap()
            .is_empty()
    );
    assert!(client.cache.lock().unwrap().is_empty());
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn closed_fork_pull_stops_watching_and_refuses_rerun_without_a_write() {
    let script = Arc::new(Script::default());
    let client = github(script.clone());
    let account = stored_account(&client, "closed-fixture");
    let repository = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap()
        .repository;
    let watch = desktop_core::GitHubCheckWatch {
        worktree: desktop_core::RepositoryId(1),
        repository: repository.clone(),
        pull: 9,
        account,
    };
    let mut row = pull(9, json!({"id":3,"full_name":"Fork/Project"}));
    row["state"] = json!("closed");
    script.push(DETAILS, "Bearer closed-fixture", 200, "", row.clone());
    script.push(DETAILS, "Bearer closed-fixture", 200, "", row);
    let cancel = CancelToken::default();
    assert!(client.watched_checks(&watch, &cancel).unwrap().is_none());
    let target = desktop_core::GitHubCheckTarget {
        repository,
        check: 2,
        suite: 3,
        actions: true,
    };
    assert!(
        client
            .rerun_check(&watch, &oid(BRANCH).unwrap(), &target, &cancel)
            .is_err()
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn device_sign_in_is_single_use_and_the_account_is_bound_to_the_api_host() {
    let script = Arc::new(Script::default());
    const DEVICE: &str = "https://github.com/login/device/code";
    const POLL: &str = "https://github.com/login/oauth/access_token";
    let mut device = json!({ "device_code": "temporary_code", "user_code": "ABCD-EFGH",
        "expires_in": 60, "interval": 5, "verification_uri": "https://github.com/login/device" });
    script.push(DEVICE, "client_id=fixture-client", 200, "", device.clone());
    device["verification_uri"] = json!("https://other.invalid/login/device");
    script.push(DEVICE, "client_id=fixture-client", 200, "", device.clone());
    device["verification_uri"] = json!("https://github.com/login/device");
    script.push(DEVICE, "client_id=fixture-client", 200, "", device);
    script.push(
        POLL,
        "device_code=temporary_code",
        200,
        "",
        json!({"access_token": "fixture_token", "expires_in": 600}),
    );
    script.push(
        "https://api.github.com/user",
        "Authorization: Bearer fixture_token",
        200,
        "",
        json!({"id": 31, "login": "same-login"}),
    );
    script.push(
        FIRST,
        "Authorization: Bearer fixture_token",
        200,
        "",
        json!([]),
    );
    script.push("https://api.github.com/user/repos?visibility=all&affiliation=owner%2Ccollaborator%2Corganization_member&sort=full_name&per_page=100&page=1",
        "Authorization: Bearer fixture_token", 200, "", json!([
            {"full_name":"Team/Project", "clone_url":"https://github.com/Team/Project.git", "default_branch":"trunk", "private":true, "permissions":{"pull":true}},
            {"full_name":"Team/Other", "clone_url":"https://git.internal/Team/Other.git", "default_branch":"main", "private":true},
            {"full_name":"Team/Hidden", "clone_url":"https://github.com/Team/Hidden.git", "default_branch":"main", "private":true, "permissions":{"pull":false}}
        ]));
    let github = github(script.clone())
        .with_client_ids([("https://github.com".into(), "fixture-client".into())]);
    let cancel = CancelToken::default();
    let first = github.begin_sign_in("https://github.com", &cancel).unwrap();
    github.cancel_sign_in(first.id);
    assert!(github.finish_sign_in(first.id, &cancel).is_err());
    assert!(
        github
            .begin_sign_in("https://github.com", &cancel)
            .unwrap_err()
            .contains("invalid sign-in code")
    );
    let pending = github.begin_sign_in("https://github.com", &cancel).unwrap();
    let account = github.finish_sign_in(pending.id, &cancel).unwrap();
    assert_eq!(
        github.accounts("https://github.com"),
        std::slice::from_ref(&account)
    );
    assert!(github.finish_sign_in(pending.id, &cancel).is_err());
    let cloud = github
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap();
    let other = GitHubAccount {
        origin: "https://git.internal".into(),
        ..account.clone()
    };
    assert!(
        github
            .list_pulls(&cloud.repository, Some(&other), &cancel)
            .unwrap_err()
            .contains("different host")
    );
    assert!(
        github
            .list_pulls(&cloud.repository, Some(&account), &cancel)
            .unwrap()
            .is_empty()
    );
    let cloneable = github.cloneable_repositories(&account, &cancel).unwrap();
    assert_eq!(cloneable.len(), 1);
    assert_eq!(cloneable[0].default_branch, "trunk");
    assert!(cloneable[0].private);
    github.sign_out(&account).unwrap();
    assert!(
        github
            .list_pulls(&cloud.repository, Some(&account), &cancel)
            .unwrap_err()
            .contains("signed out")
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn compare_preview_keeps_the_reviewed_base_and_escapes_the_fork_ref() {
    let script = Arc::new(Script::default());
    const BASE: &str = "2222222222222222222222222222222222222222";
    let commit = |sha: &str, title: &str| json!({"sha": sha, "commit": {"message": title}});
    script.push(
        "https://api.github.com/repos/team/project",
        "",
        200,
        "",
        json!({"default_branch":"main"}),
    );
    script.push("https://api.github.com/repos/team/project/compare/main...alice:feature%2Fone", "", 200, "", json!({
        "base_commit": commit(BASE, "base subject"), "merge_base_commit": commit(BASE, "base subject"),
        "ahead_by": 1, "behind_by": 0, "commits": [commit(BRANCH, "feature subject")],
        "files": [{"filename": "notes.txt", "status": "added"}]
    }));
    let github = github(script.clone());
    let remote = github
        .identify_remote("upstream", "https://github.com/team/project")
        .unwrap();
    let expected = github
        .compare(
            &remote.repository,
            None,
            "alice:feature/one",
            None,
            &CancelToken::default(),
        )
        .unwrap();
    assert_eq!(expected.base_tip.as_str(), BASE);
    assert_eq!(expected.head_tip.as_str(), BRANCH);
    assert_eq!(expected.files, [("notes.txt".into(), "added".into())]);
    assert_eq!(
        github
            .page(
                &remote.repository,
                GitHubPage::Compare {
                    base: &expected.base,
                    head: &expected.head
                }
            )
            .unwrap(),
        "https://github.com/team/project/compare/main...alice:feature%2Fone?expand=1"
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn native_links_validate_provider_repository_and_numeric_pull() {
    let base = "desktop-native://openrepo?url=https%3A%2F%2Fgithub.com%2FTeam%2FProject";
    let link = open_repository_link(&format!("{base}&pr=9"), &[]).unwrap();
    assert_eq!(link.repository.owner, "team");
    assert_eq!(link.pull, Some(9));
    assert_eq!(
        open_repository_link(
            "desktop-native://openrepo/https://github.com/Team/Project?branch=main",
            &[]
        )
        .unwrap()
        .branch
        .as_deref(),
        Some("main")
    );
    let link = open_repository_link(
        &format!("{base}&pr=9&branch=pr%2F9&filepath=dir%2FREADME.md"),
        &[],
    )
    .unwrap();
    assert_eq!(link.branch.as_deref(), Some("pr/9"));
    assert_eq!(link.file.as_deref(), Some("dir/README.md"));
    for suffix in [
        "&pr=0",
        "&pr=-9",
        "&pr=9&pr=10",
        "&pr=9&branch=other",
        "&pr=9&branch=pr%2F10",
        "&branch=feature%2Fbad.lock",
        "&filepath=..%2FREADME.md",
        "&filepath=src%5CREADME.md",
        "&filepath=.GiT%2Fconfig",
        "&filepath=README.md%3Astream",
        "&file=../local",
    ] {
        assert!(
            open_repository_link(&format!("{base}{suffix}"), &[]).is_err(),
            "{suffix}"
        );
    }
    assert!(open_repository_link(&base.replace("desktop-native", "x-github-client"), &[]).is_err());
    let enterprise = base.replace("github.com", "git.internal");
    assert!(open_repository_link(&enterprise, &[]).is_err());
    assert!(open_repository_link(&enterprise, &["https://git.internal".into()]).is_ok());
}

#[test]
fn repository_info_verifies_parent_origin_and_reads_the_selected_branch_rules() {
    let script = Arc::new(Script::default());
    let client = github(script.clone());
    let repository = client
        .identify_remote("origin", "https://github.com/team/project.git")
        .unwrap()
        .repository;
    let url = "https://api.github.com/repos/team/project";
    script.push(url, "", 200, "", json!({
        "full_name": "Team/Project", "default_branch": "main",
        "parent": {"full_name": "Upstream/Project", "clone_url": "https://github.com/Upstream/Project.git"}
    }));
    script.push(
        "https://api.github.com/repos/team/project/rules/branches/topic%2Fone",
        "",
        200,
        "",
        json!([
            {"type":"required_status_checks"}, {"type":"pull_request"}, {"type":"pull_request"}
        ]),
    );
    let cancel = CancelToken::default();
    let info = client
        .repository_info(&repository, Some("topic/one"), None, &cancel)
        .unwrap();
    assert_eq!(info.default_branch, "main");
    assert_eq!(info.parent.unwrap().repository.owner, "upstream");
    assert_eq!(
        info.rules.unwrap(),
        ["pull request", "required status checks"]
    );
    script.push(url, "", 200, "", json!({
        "full_name": "Team/Project", "default_branch": "main",
        "parent": {"full_name": "Upstream/Project", "clone_url": "https://git.internal/Upstream/Project.git"}
    }));
    assert!(
        client
            .repository_info(&repository, None, None, &cancel)
            .is_err()
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn contributors_allow_profile_links_and_scope_generated_coauthor_email_to_cloud() {
    let script = Arc::new(Script::default());
    let client = github(script.clone());
    let rows = json!([
        {"id":7,"login":"some-user","type":"User","html_url":"https://untrusted.invalid"},
        {"id":12,"login":"../some-user","type":"User"},
        {"id":13,"login":"build-bot","type":"Bot"}
    ]);
    script.push(
        "https://api.github.com/repos/team/project/contributors?per_page=100",
        "",
        200,
        "",
        rows.clone(),
    );
    script.push(
        "https://git.internal/api/v3/repos/team/project/contributors?per_page=100",
        "",
        200,
        "",
        rows,
    );
    let cancel = CancelToken::default();
    for (origin, email) in [
        (
            "https://github.com",
            Some("some-user <7+some-user@users.noreply.github.com>"),
        ),
        ("https://git.internal", None),
    ] {
        let remote = client
            .identify_remote("origin", &format!("{origin}/team/project"))
            .unwrap();
        let people = client
            .contributors(&remote.repository, None, &cancel)
            .unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].coauthor.as_deref(), email);
        assert_eq!(
            client
                .page(&remote.repository, GitHubPage::Profile(&people[0].login))
                .unwrap(),
            format!("{origin}/some-user")
        );
    }
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn signing_out_during_a_private_read_drops_the_result_and_keeps_other_accounts() {
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };
    struct PausedRead {
        inner: Script,
        paused_once: AtomicBool,
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl ProcessExecutor for PausedRead {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            if !self.paused_once.swap(true, Ordering::Relaxed) {
                self.entered.send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            }
            self.inner.run(spec, cancel)
        }
    }
    let (entered, wait_for_read) = mpsc::channel();
    let (release, wait_for_signout) = mpsc::channel();
    let script = Arc::new(PausedRead {
        inner: Script::default(),
        paused_once: AtomicBool::new(false),
        entered,
        release: Mutex::new(wait_for_signout),
    });
    script.inner.push(
        FIRST,
        "Bearer first_account",
        200,
        "ETag: \"private\"\r\n",
        json!([pull(7, json!(null))]),
    );
    script
        .inner
        .push(FIRST, "Bearer second_account", 200, "", json!([]));
    script.inner.push(FIRST, "", 200, "", json!([]));
    let github = GitHub::new(
        Curl {
            executable: PathBuf::from("curl"),
            directory: PathBuf::new(),
            process: script.clone(),
            system_proxy: None,
        },
        &[],
    );
    let first = GitHubAccount {
        origin: "https://github.com".into(),
        id: 1,
        login: "first".into(),
    };
    let second = GitHubAccount {
        origin: first.origin.clone(),
        id: 2,
        login: "second".into(),
    };
    github
        .restore_accounts(
            [
                (&first, b"first_account".as_slice()),
                (&second, b"second_account".as_slice()),
            ]
            .into_iter()
            .map(|(account, bytes)| {
                (
                    desktop_core::SavedGitHubAccount {
                        account: account.clone(),
                        expires_unix: None,
                    },
                    desktop_core::Secret::new(bytes.to_vec()),
                )
            })
            .collect(),
        )
        .unwrap();
    let remote = github
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap();
    std::thread::scope(|scope| {
        let pending = scope
            .spawn(|| github.list_pulls(&remote.repository, Some(&first), &CancelToken::default()));
        wait_for_read.recv_timeout(Duration::from_secs(5)).unwrap();
        github.sign_out(&first).unwrap();
        release.send(()).unwrap();
        assert!(pending.join().unwrap().unwrap_err().contains("signed out"));
    });
    assert_eq!(
        github.accounts(&second.origin),
        std::slice::from_ref(&second)
    );
    assert!(
        github
            .list_pulls(&remote.repository, Some(&second), &CancelToken::default())
            .unwrap()
            .is_empty()
    );
    assert!(
        github
            .list_pulls(&remote.repository, None, &CancelToken::default())
            .unwrap()
            .is_empty()
    );
    assert!(github.cache.lock().unwrap().is_empty());
}

#[test]
fn publication_reconnects_to_the_reviewed_private_repository_without_another_create() {
    let script = Arc::new(Script::default());
    let account = GitHubAccount {
        origin: "https://github.com".into(),
        id: 11,
        login: "fixture-user".into(),
    };
    let created = json!({"full_name":"Team/Project", "clone_url":"https://github.com/Team/Project.git", "default_branch":"main",
        "private":true, "permissions":{"pull":true,"push":true}});
    script.push(
        "https://api.github.com/orgs/Team/repos",
        "\\\"private\\\":true",
        201,
        "",
        created.clone(),
    );
    script.push(
        "https://api.github.com/repos/team/project",
        "Authorization: Bearer fixture-publish",
        200,
        "",
        created.clone(),
    );
    script.push(
        "https://api.github.com/repos/team/project",
        "Authorization: Bearer fixture-publish",
        200,
        "",
        created,
    );
    let github = github(script.clone());
    github
        .restore_accounts(vec![(
            desktop_core::SavedGitHubAccount {
                account: account.clone(),
                expires_unix: None,
            },
            desktop_core::Secret::new(b"fixture-publish".to_vec()),
        )])
        .unwrap();
    let mut draft = GitHubPublication {
        owner: "Team".into(),
        name: "Project".into(),
        private: true,
        organization: true,
    };
    let cancel = CancelToken::default();
    let result = github
        .publish_repository(&account, &draft, false, &cancel)
        .unwrap();
    assert!(result.private);
    // Model a rejected initial Git push by reconnecting without another creation call.
    assert_eq!(
        github
            .publish_repository(&account, &draft, true, &cancel)
            .unwrap(),
        result
    );
    draft.private = false;
    assert!(
        github
            .publish_repository(&account, &draft, true, &cancel)
            .unwrap_err()
            .contains("visibility")
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn issue_listing_excludes_pull_requests_and_routes_numbers_to_the_verified_host() {
    let script = Arc::new(Script::default());
    script.push(
        "https://api.github.com/repos/team/project/issues?state=open&per_page=100&page=1",
        "",
        200,
        "",
        json!([
            {"number":7,"title":"Issue title","user":{"login":"reviewer"}},
            {"number":8,"title":"PR title","pull_request":{}},
        ]),
    );
    let github = github(script.clone());
    let remote = github
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap();
    let issues = github
        .list_issues(&remote.repository, None, &CancelToken::default())
        .unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(
        github
            .page(&remote.repository, GitHubPage::Issue(issues[0].number))
            .as_deref(),
        Some("https://github.com/team/project/issues/7")
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn fork_checks_are_read_for_the_reviewed_tip_on_the_same_provider() {
    let script = Arc::new(Script::default());
    let fork = pull(9, json!({"id":3,"full_name":"Alice/Project"}));
    script.push(DETAILS, "", 200, "", fork.clone());
    script.push(
        "https://api.github.com/repos/team/project/pulls/9/commits?per_page=100&page=1",
        "",
        200,
        "",
        json!([]),
    );
    script.push(
        "https://api.github.com/repos/team/project/pulls/9/files?per_page=100&page=1",
        "",
        200,
        "",
        json!([]),
    );
    script.push("https://api.github.com/repos/team/project/commits/1111111111111111111111111111111111111111/check-runs?per_page=100&page=1", "", 404, "", json!(null));
    script.push("https://api.github.com/repos/alice/project/commits/1111111111111111111111111111111111111111/check-runs?per_page=100&page=1", "", 200, "",
        json!({"check_runs":[{"name":"Compile","status":"completed","conclusion":"success"}]}));
    script.push(DETAILS, "", 200, "", fork);
    let github = github(script.clone());
    let remote = github
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap();
    let detail = github
        .pull_details(&remote.repository, 9, None, &CancelToken::default())
        .unwrap();
    assert_eq!(
        detail.checks.unwrap(),
        [GitHubCheck {
            name: "alice/project · Compile".into(),
            status: "success".into(),
            target: None,
        }]
    );
    assert!(
        detail
            .checks_note
            .unwrap()
            .contains("Base repository checks unavailable")
    );
    assert!(script.0.lock().unwrap().is_empty());
}

fn stored_account(github: &GitHub, secret: &str) -> GitHubAccount {
    let account = GitHubAccount {
        origin: "https://github.com".into(),
        id: 31,
        login: "fixture".into(),
    };
    github
        .restore_accounts(vec![(
            desktop_core::SavedGitHubAccount {
                account: account.clone(),
                expires_unix: None,
            },
            desktop_core::Secret::new(secret.as_bytes().to_vec()),
        )])
        .unwrap();
    account
}

#[test]
fn concurrent_reads_share_one_token_renewal_and_save_a_restartable_pair() {
    use desktop_core::{GitHubVault, SavedGitHubAccount, Secret};
    use std::sync::Barrier;
    struct Vault(Mutex<Option<(GitHubAccount, Secret)>>);
    impl GitHubVault for Vault {
        fn restore(&self) -> Result<Vec<(SavedGitHubAccount, Secret)>, String> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .as_ref()
                .map(|(account, secret)| {
                    (
                        SavedGitHubAccount {
                            account: account.clone(),
                            expires_unix: None,
                        },
                        Secret::new(secret.bytes().to_vec()),
                    )
                })
                .into_iter()
                .collect())
        }
        fn save(&self, entry: &SavedGitHubAccount, secret: &Secret) -> Result<(), String> {
            self.0
                .lock()
                .unwrap()
                .replace((entry.account.clone(), Secret::new(secret.bytes().to_vec())));
            Ok(())
        }
        fn remove(&self, _: &GitHubAccount) -> Result<(), String> {
            self.0.lock().unwrap().take();
            Ok(())
        }
    }
    let scripted = Arc::new(Script::default());
    scripted.push("https://github.com/login/oauth/access_token", "grant_type=refresh_token&refresh_token=prior-renewal", 200, "",
        json!({"access_token":"next-access","expires_in":3600,"refresh_token":"next-renewal","refresh_token_expires_in":86400}));
    for _ in 0..3 {
        scripted.push(FIRST, "Bearer next-access", 200, "", json!([]));
    }
    let ids = [("https://github.com".into(), "fixture-client".into())];
    let mut client = github(scripted.clone()).with_client_ids(ids.clone());
    let vault = Arc::new(Vault(Mutex::new(None)));
    client.enable_vault(vault.clone()).unwrap();
    let account = stored_account(&client, "v1|prior-access|1|prior-renewal||fixture-client");
    let remote = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap();
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                start.wait();
                assert!(
                    client
                        .list_pulls(&remote.repository, Some(&account), &CancelToken::default())
                        .unwrap()
                        .is_empty()
                );
            });
        }
    });
    assert!(
        std::str::from_utf8(vault.0.lock().unwrap().as_ref().unwrap().1.bytes())
            .unwrap()
            .contains("|next-renewal|")
    );
    let mut reopened = github(scripted.clone()).with_client_ids(ids);
    reopened.enable_vault(vault).unwrap();
    assert!(
        reopened
            .list_pulls(&remote.repository, Some(&account), &CancelToken::default())
            .unwrap()
            .is_empty()
    );
    assert!(scripted.0.lock().unwrap().is_empty());
}

#[test]
fn native_actions_rerun_confirms_identity_permission_and_suite_and_sends_one_write() {
    use desktop_core::{GitHubCheckTarget, GitHubCheckWatch, RepositoryId};
    let scripted = Arc::new(Script::default());
    let client = github(scripted.clone());
    let account = stored_account(&client, "rerun-access");
    let repository = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap()
        .repository;
    let watch = GitHubCheckWatch {
        worktree: RepositoryId(9),
        repository: repository.clone(),
        pull: 9,
        account,
    };
    let target = GitHubCheckTarget {
        repository,
        check: 21,
        suite: 45,
        actions: true,
    };
    let enqueue = |can_push| {
        let row = pull(9, json!({"id":2,"full_name":"Team/Project"}));
        scripted.push(DETAILS, "Bearer rerun-access", 200, "", row.clone());
        scripted.push(
            "https://api.github.com/repos/team/project",
            "Bearer rerun-access",
            200,
            "",
            json!({"permissions":{"push":can_push}}),
        );
        if can_push {
            scripted.push("https://api.github.com/repos/team/project/commits/1111111111111111111111111111111111111111/check-runs?filter=latest&per_page=100&page=1",
                "Bearer rerun-access", 200, "", json!({"check_runs":[{"id":21,"name":"Build","head_sha":BRANCH,"check_suite":{"id":45},"app":{"slug":"github-actions"},"status":"completed","conclusion":"failure"}]}));
            scripted.push("https://api.github.com/repos/team/project/actions/runs?check_suite_id=45&head_sha=1111111111111111111111111111111111111111&per_page=100&page=1",
                "Bearer rerun-access", 200, "", json!({"workflow_runs":[{"id":77,"check_suite_id":45,"head_sha":BRANCH,"status":"completed","conclusion":"failure"}]}));
            scripted.push(DETAILS, "Bearer rerun-access", 200, "", row);
        }
    };
    enqueue(false);
    let cancel = CancelToken::default();
    let tip = oid(BRANCH).unwrap();
    assert!(
        client
            .rerun_check(&watch, &tip, &target, &cancel)
            .unwrap_err()
            .contains("permission")
    );
    enqueue(true);
    scripted.push(
        "https://api.github.com/repos/team/project/actions/runs/77/rerun-failed-jobs",
        "Content-Type: application/json",
        201,
        "",
        json!(null),
    );
    client.rerun_check(&watch, &tip, &target, &cancel).unwrap();
    enqueue(true);
    assert!(
        client
            .rerun_check(&watch, &tip, &target, &cancel)
            .unwrap_err()
            .contains("already requested")
    );
    assert!(scripted.0.lock().unwrap().is_empty());
}

#[test]
fn fork_approval_checks_permission_head_attempt_and_makes_one_write() {
    use desktop_core::{GitHubCheckWatch, RepositoryId};
    let script = Arc::new(Script::default());
    let client = github(script.clone());
    let account = stored_account(&client, "approval-access");
    let repository = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap()
        .repository;
    let watch = GitHubCheckWatch {
        worktree: RepositoryId(9),
        repository,
        pull: 9,
        account,
    };
    let cancel = CancelToken::default();
    const AUTH: &str = "Bearer approval-access";
    let wire = pull(9, json!({"id":3,"full_name":"Fork/Project"}));
    script.push(DETAILS, AUTH, 200, "", wire.clone());
    let reviewed = client
        .read_pull(&watch.repository, 9, Some(&watch.account), &cancel)
        .unwrap();
    let enqueue = |permission, attempt| {
        script.push(DETAILS, AUTH, 200, "", wire.clone());
        script.push(
            "https://api.github.com/repos/team/project",
            AUTH,
            200,
            "",
            json!({"permissions":{"push":permission}}),
        );
        if permission {
            let run = json!({"id":77,"run_attempt":attempt,"name":"Fork build","status":"action_required","conclusion":null,"event":"pull_request","repository":{"id":2},"head_repository":{"id":3},"head_branch":"feature/one","head_sha":BRANCH,"pull_requests":[]});
            let wrong = json!({"id":78,"run_attempt":1,"name":"Other repository","status":"action_required","conclusion":null,"event":"pull_request","repository":{"id":2},"head_repository":{"id":4},"head_branch":"feature/one","head_sha":BRANCH,"pull_requests":[]});
            script.push("https://api.github.com/repos/team/project/actions/runs?event=pull_request&head_sha=1111111111111111111111111111111111111111&per_page=100&page=1", AUTH, 200, "", json!({"workflow_runs":[run,wrong]}));
            script.push("https://api.github.com/repos/team/project/pulls?state=open&head=Fork%3Afeature%2Fone&per_page=100&page=1", AUTH, 200, "", json!([wire.clone()]));
            script.push(DETAILS, AUTH, 200, "", wire.clone());
        }
    };
    enqueue(true, 1);
    let candidates = client
        .pending_fork_workflows(&watch, &reviewed, &cancel)
        .unwrap();
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    enqueue(false, 1);
    assert!(
        client
            .approve_fork_workflow(&watch, &reviewed, candidate, &cancel)
            .unwrap_err()
            .contains("permission")
    );
    enqueue(true, 2);
    assert!(
        client
            .approve_fork_workflow(&watch, &reviewed, candidate, &cancel)
            .unwrap_err()
            .contains("no longer")
    );
    enqueue(true, 1);
    script.push(
        "https://api.github.com/repos/team/project/actions/runs/77/approve",
        "Content-Type: application/json",
        201,
        "",
        json!(null),
    );
    client
        .approve_fork_workflow(&watch, &reviewed, candidate, &cancel)
        .unwrap();
    enqueue(true, 1);
    assert!(
        client
            .approve_fork_workflow(&watch, &reviewed, candidate, &cancel)
            .unwrap_err()
            .contains("already requested")
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn mentionables_are_authenticated_and_avatar_requests_are_credential_free_and_origin_scoped() {
    let script = Arc::new(Script::default());
    let client = github(script.clone());
    let account = stored_account(&client, "mention-access");
    let repository = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap()
        .repository;
    let source = "https://avatars.githubusercontent.com/u/42?v=4";
    script.push("https://api.github.com/repos/team/project/mentionables/users", "Bearer mention-access", 200, "", json!([
        {"login":"Some-User","name":"Test Person","email":"public@example.invalid","avatar_url":source},
        {"login":"some-user","email":null},
        {"login":"../invalid","email":null}
    ]));
    let cancel = CancelToken::default();
    let people = client
        .contributors(&repository, Some(&account), &cancel)
        .unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!(
        people[0].coauthor.as_deref(),
        Some("Test Person <public@example.invalid>")
    );
    assert_eq!(people[0].avatar.as_deref(), Some(source));
    for address in [
        "https://avatars.githubusercontent.com.evil.invalid/u/42",
        "https://avatars.githubusercontent.com:8080/u/42",
        "https://avatar:token@avatars.githubusercontent.com/u/42",
        "https://git.internal/avatars/u/42",
    ] {
        assert!(client.avatar(&repository.origin, address, &cancel).is_err());
    }
    script.push(
        "https://avatars.githubusercontent.com/u/42?s=64",
        "",
        302,
        "Location: https://wrong.invalid/\r\n",
        json!(null),
    );
    assert!(client.avatar(&repository.origin, source, &cancel).is_err());
    script.push(
        "https://avatars.githubusercontent.com/u/42?s=64",
        "",
        200,
        "Content-Type: image/png\r\n",
        json!("transport bytes"),
    );
    assert!(client.avatar(&repository.origin, source, &cancel).is_ok());
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn classic_branch_protection_checks_the_exact_destination_and_maps_review_requirements() {
    let script = Arc::new(Script::default());
    let client = github(script.clone());
    let repository = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap()
        .repository;
    script.push(
        "https://api.github.com/repos/team/project/branches/release%2Fmain",
        "",
        200,
        "",
        json!({"name":"release/main","protected":true}),
    );
    script.push("https://api.github.com/repos/team/project/branches/release%2Fmain/protection", "", 200, "", json!({"required_status_checks":{"contexts":["Build"]},"required_pull_request_reviews":{"required_approving_review_count":2}}));
    let cancel = CancelToken::default();
    let rules = client
        .classic_branch_protection(&repository, "release/main", None, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        rules,
        [
            "Required status checks",
            "Build",
            "Pull request required · 2 approvals"
        ]
    );
    assert!(script.0.lock().unwrap().is_empty());
}

#[test]
fn logout_cancels_renewal_and_drops_even_a_late_success_response() {
    use std::{sync::mpsc, time::Duration};
    struct PausedRenewal {
        script: Script,
        started: mpsc::Sender<CancelToken>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl ProcessExecutor for PausedRenewal {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            let response = self.script.run(spec, cancel);
            self.started.send(cancel.clone()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            response
        }
    }
    let (started, waiting) = mpsc::channel();
    let (release, paused) = mpsc::channel();
    let process = Arc::new(PausedRenewal {
        script: Script::default(),
        started,
        release: Mutex::new(paused),
    });
    process.script.push(
        "https://github.com/login/oauth/access_token",
        "refresh_token=prior-renewal",
        200,
        "",
        json!({"access_token":"stale-access","expires_in":3600,"refresh_token":"stale-renewal"}),
    );
    let client = GitHub::new(
        Curl {
            executable: PathBuf::from("curl"),
            directory: PathBuf::new(),
            process,
            system_proxy: None,
        },
        &[],
    )
    .with_client_ids([("https://github.com".into(), "fixture-client".into())]);
    let account = stored_account(&client, "v1|prior-access|1|prior-renewal||fixture-client");
    let remote = client
        .identify_remote("origin", "https://github.com/team/project")
        .unwrap();
    std::thread::scope(|scope| {
        let requesting = scope.spawn(|| {
            client.list_pulls(&remote.repository, Some(&account), &CancelToken::default())
        });
        let renewal = waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        client.sign_out(&account).unwrap();
        assert!(renewal.is_cancelled());
        release.send(()).unwrap();
        assert!(
            requesting
                .join()
                .unwrap()
                .unwrap_err()
                .contains("signed out")
        );
    });
    assert!(client.accounts(&account.origin).is_empty());
}
