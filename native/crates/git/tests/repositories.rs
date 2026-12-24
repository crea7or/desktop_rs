use desktop_core::{CancelToken, ChangeKind, ComparisonRange, ComparisonSide, ObjectFormat};
use desktop_git::{Error, Git};
use desktop_platform::resolve_git;
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};
use tempfile::TempDir;

/// Runs commands for real, but with the fixture's Git settings instead of the computer's.
struct NativeProcess;

fn isolated(spec: &desktop_core::CommandSpec) -> desktop_core::CommandSpec {
    let settings = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixture.gitconfig");
    let mut environment = vec![
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), settings.into()),
    ];
    // Later entries win, so a test can still name its own settings.
    environment.extend(spec.environment.iter().cloned());
    desktop_core::CommandSpec {
        program: spec.program.clone(),
        directory: spec.directory.clone(),
        arguments: spec.arguments.clone(),
        stdin: spec.stdin.clone(),
        environment,
        strip_environment_prefix: spec.strip_environment_prefix,
        timeout: spec.timeout,
        output_limit: spec.output_limit,
        diagnostic_limit: spec.diagnostic_limit,
        nul_output: spec.nul_output,
    }
}

impl desktop_core::ProcessExecutor for NativeProcess {
    fn run(
        &self,
        spec: &desktop_core::CommandSpec,
        cancel: &CancelToken,
    ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
        desktop_platform::NativeProcess.run(&isolated(spec), cancel)
    }

    fn run_with_diagnostics(
        &self,
        spec: &desktop_core::CommandSpec,
        cancel: &CancelToken,
        observe: &mut (dyn FnMut(&[u8]) + Send),
    ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
        desktop_platform::NativeProcess.run_with_diagnostics(&isolated(spec), cancel, observe)
    }

    fn run_streaming(
        &self,
        spec: &desktop_core::CommandSpec,
        cancel: &CancelToken,
        receive: &mut (dyn FnMut(&[u8]) -> bool + Send),
    ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
        desktop_platform::NativeProcess.run_streaming(&isolated(spec), cancel, receive)
    }

    fn run_with_input_gate(
        &self,
        spec: &desktop_core::CommandSpec,
        cancel: &CancelToken,
        gate: desktop_core::InputGate<'_>,
    ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
        desktop_platform::NativeProcess.run_with_input_gate(&isolated(spec), cancel, gate)
    }
}

struct InterruptGit {
    command: &'static str,
    after: bool,
}

impl desktop_core::ProcessExecutor for InterruptGit {
    fn run(
        &self,
        spec: &desktop_core::CommandSpec,
        cancel: &CancelToken,
    ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
        let selected = spec
            .arguments
            .iter()
            .any(|argument| argument == self.command);
        let failure = || std::io::Error::other("fixture interrupted Git").into();
        if selected && !self.after {
            return Err(failure());
        }
        let result = NativeProcess.run(spec, cancel)?;
        if selected && result.status.success() {
            return Err(failure());
        }
        Ok(result)
    }
}

struct Fixture {
    scratch: TempDir,
    executable: PathBuf,
    git: Git,
}

#[test]
fn native_pull_request_checkout_keeps_remotes_and_never_moves_existing_branches() {
    use desktop_core::{
        GitHubRemote, GitHubRepository, LocalAction, LocalOutcome, LocalRequest, ObjectId,
        PullCheckout,
    };
    const ADDRESS: &str = "https://github.com/org/project.git";
    struct LocalGitHubPeer(String);
    impl desktop_core::ProcessExecutor for LocalGitHubPeer {
        fn run(
            &self,
            spec: &desktop_core::CommandSpec,
            cancel: &CancelToken,
        ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
            if spec.arguments.iter().any(|arg| arg == "push") {
                #[cfg(unix)]
                use std::os::unix::process::ExitStatusExt;
                #[cfg(windows)]
                use std::os::windows::process::ExitStatusExt;
                return Ok(desktop_core::CommandOutput {
                    status: std::process::ExitStatus::from_raw(256),
                    stdout: b"!\tHEAD:refs/heads/main\t[remote rejected]\n".to_vec(),
                    stderr: b"remote: error: GH006: Protected branch update failed\nremote: fixture-private-diagnostic\n".to_vec(),
                    record_ends: None,
                });
            }
            if !spec
                .arguments
                .iter()
                .any(|arg| arg == "ls-remote" || arg == "fetch")
            {
                return NativeProcess.run(spec, cancel);
            }
            let mut args = spec.arguments.clone();
            for arg in &mut args {
                if let Some(value) = arg
                    .to_str()
                    .filter(|value| value.starts_with("url.") && value.contains(ADDRESS))
                {
                    *arg = value.replace(ADDRESS, &self.0).into();
                }
            }
            let mut env = spec.environment.clone();
            env.iter_mut()
                .filter(|(key, _)| key == "GIT_ALLOW_PROTOCOL")
                .for_each(|(_, value)| *value = "file".into());
            NativeProcess.run(
                &desktop_core::CommandSpec {
                    program: spec.program.clone(),
                    directory: spec.directory.clone(),
                    arguments: args,
                    stdin: spec.stdin.clone(),
                    environment: env,
                    strip_environment_prefix: spec.strip_environment_prefix,
                    timeout: spec.timeout,
                    output_limit: spec.output_limit,
                    diagnostic_limit: spec.diagnostic_limit,
                    nul_output: spec.nul_output,
                },
                cancel,
            )
        }
    }
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    let source = root.join("source");
    let bare = root.join("base remote.git");
    let work = root.join("work");
    for directory in [&source, &bare, &work] {
        fs::create_dir(directory).unwrap();
    }
    fixture.run(&source, &["init", "-b", "main"]);
    fixture.run(&source, &["config", "user.name", "Fixture Committer"]);
    fixture.run(
        &source,
        &["config", "user.email", "committer@example.invalid"],
    );
    fixture.run(&source, &["commit", "--allow-empty", "-m", "base"]);
    fixture.run(&bare, &["init", "--bare", "-b", "main"]);
    fixture.run(&source, &["push", bare.to_str().unwrap(), "main"]);
    fixture.run(&work, &["clone", bare.to_str().unwrap(), "."]);
    fixture.run(&work, &["remote", "set-url", "origin", ADDRESS]);
    fixture.run(
        &work,
        &[
            "remote",
            "add",
            "user-fork",
            "https://github.com/alice/project.git",
        ],
    );
    fixture.run(&source, &["switch", "-c", "fork-feature"]);
    fs::write(source.join("notes.txt"), "from a fork").unwrap();
    fixture.run(&source, &["add", "--", "notes.txt"]);
    fixture.run(&source, &["commit", "-m", "fork change"]);
    fixture.run(
        &source,
        &[
            "push",
            bare.to_str().unwrap(),
            "HEAD:refs/pull/9/head",
            "HEAD:refs/pull/10/head",
        ],
    );
    let git = Git::new(
        fixture.executable.clone(),
        Arc::new(LocalGitHubPeer(
            url::Url::from_file_path(&bare).unwrap().into(),
        )),
    );
    let cancel = CancelToken::default();
    let worktree = git.discover(&work, &cancel).unwrap();
    let status = || git.status(&worktree, &cancel).unwrap();
    let unchanged = status();
    let remotes = fixture.run(&work, &["remote", "-v"]);
    let tip = ObjectId::parse(
        fixture
            .run(&source, &["rev-parse", "HEAD"])
            .trim_ascii_end(),
        ObjectFormat::Sha1,
    )
    .unwrap();
    let checkout = |number| {
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: status(),
                action: LocalAction::CheckoutPullRequest(PullCheckout {
                    remote: GitHubRemote {
                        name: "origin".into(),
                        address: ADDRESS.into(),
                        repository: GitHubRepository {
                            origin: "https://github.com".into(),
                            owner: "org".into(),
                            name: "project".into(),
                        },
                    },
                    number,
                    tip: tip.clone(),
                    account: None,
                }),
            },
            &cancel,
        )
    };

    fs::write(work.join("local.txt"), "keep this").unwrap();
    assert!(matches!(
        checkout(9),
        LocalOutcome::Refused(_) | LocalOutcome::Inspect(_)
    ));
    assert_eq!(
        fs::read_to_string(work.join("local.txt")).unwrap(),
        "keep this"
    );
    fs::remove_file(work.join("local.txt")).unwrap();
    assert_eq!(status(), unchanged);
    fixture.run(&work, &["branch", "pr/9"]);
    let outcome = checkout(9);
    assert!(
        matches!(&outcome, LocalOutcome::Refused(message) | LocalOutcome::Inspect(message) if message.contains("already exists")),
        "{outcome:?}"
    );
    let outcome = checkout(10);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(status().head.as_ref(), Some(&tip));
    assert_eq!(status().branch.as_deref(), Some("pr/10"));
    let range = ComparisonRange {
        base: unchanged.head.clone().unwrap(),
        head: tip.clone(),
        branch: "refs/remotes/origin/main".into(),
    };
    let (comparison, paths) = git.compare_pull_paths(&worktree, &range, &cancel).unwrap();
    assert_eq!(comparison.ahead.0, 1);
    assert_eq!(comparison.behind.0, 0);
    assert_eq!(
        paths
            .iter()
            .map(|change| change.path.bytes())
            .collect::<Vec<_>>(),
        [b"notes.txt".as_slice()]
    );
    assert!(matches!(checkout(10), LocalOutcome::Applied(_)));
    fixture.run(&work, &["switch", "main"]);
    fixture.run(
        &source,
        &["push", bare.to_str().unwrap(), ":refs/pull/10/head"],
    );
    let outcome = checkout(10);
    assert!(
        matches!(&outcome, LocalOutcome::Refused(message) | LocalOutcome::Inspect(message) if message.contains("removed")),
        "{outcome:?}"
    );
    assert_eq!(status(), unchanged);
    assert_eq!(fixture.run(&work, &["remote", "-v"]), remotes);
    assert_eq!(
        fixture.run(&work, &["rev-parse", "pr/9"]),
        fixture.run(&work, &["rev-parse", "main"])
    );
    fixture.run(
        &work,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    fixture.run(&work, &["branch", "old-merged", "main"]);
    fixture.run(&work, &["config", "branch.old-merged.remote", "origin"]);
    fixture.run(
        &work,
        &[
            "config",
            "branch.old-merged.merge",
            "refs/heads/deleted-branch",
        ],
    );
    let base_remote = GitHubRemote {
        name: "origin".into(),
        address: ADDRESS.into(),
        repository: GitHubRepository {
            origin: "https://github.com".into(),
            owner: "org".into(),
            name: "project".into(),
        },
    };
    let now = std::time::SystemTime::now();
    for (branch, start) in [
        ("development", "main"),
        ("recent-fixture", "main"),
        ("unmerged", "pr/10"),
    ] {
        fixture.run(&work, &["branch", branch, start]);
        fixture.run(
            &work,
            &["config", &format!("branch.{branch}.remote"), "origin"],
        );
        fixture.run(
            &work,
            &[
                "config",
                &format!("branch.{branch}.merge"),
                "refs/heads/deleted-branch",
            ],
        );
    }
    let recent = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 7 * 24 * 60 * 60;
    for branch in ["recent-fixture", "main"] {
        let result = fixture
            .command(&work)
            .env("GIT_COMMITTER_DATE", format!("@{recent} +0000"))
            .args(["switch", branch])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert!(
        git.github_prune_candidates(&worktree, &base_remote, now, &cancel)
            .unwrap()
            .is_empty()
    );
    let after_two_weeks = now + std::time::Duration::from_secs(15 * 24 * 60 * 60);
    let reviewed = git
        .github_prune_candidates(&worktree, &base_remote, after_two_weeks, &cancel)
        .unwrap();
    assert_eq!(
        reviewed
            .iter()
            .map(|row| row.branch.as_str())
            .collect::<Vec<_>>(),
        ["old-merged"]
    );
    assert!(
        git.prune_reviewed_github_branch(&worktree, &base_remote, &reviewed[0], now, &cancel)
            .is_err()
    );
    fixture.run(&work, &["switch", "old-merged"]);
    assert!(
        git.prune_reviewed_github_branch(
            &worktree,
            &base_remote,
            &reviewed[0],
            after_two_weeks,
            &cancel
        )
        .is_err()
    );
    fixture.run(&work, &["switch", "main"]);
    let linked = root.join("linked branch");
    fixture.run(
        &work,
        &["worktree", "add", linked.to_str().unwrap(), "old-merged"],
    );
    assert!(
        git.github_prune_candidates(&worktree, &base_remote, after_two_weeks, &cancel)
            .unwrap()
            .is_empty()
    );
    assert!(
        git.prune_reviewed_github_branch(
            &worktree,
            &base_remote,
            &reviewed[0],
            after_two_weeks,
            &cancel
        )
        .is_err()
    );
    fixture.run(&work, &["worktree", "remove", linked.to_str().unwrap()]);
    fixture.run(
        &work,
        &[
            "update-ref",
            "refs/remotes/origin/deleted-branch",
            "refs/heads/old-merged",
        ],
    );
    assert!(
        git.prune_reviewed_github_branch(
            &worktree,
            &base_remote,
            &reviewed[0],
            after_two_weeks,
            &cancel
        )
        .is_err()
    );
    fixture.run(
        &work,
        &["update-ref", "-d", "refs/remotes/origin/deleted-branch"],
    );
    fixture.run(
        &bare,
        &["update-ref", "refs/heads/deleted-branch", "refs/heads/main"],
    );
    assert!(
        git.prune_reviewed_github_branch(
            &worktree,
            &base_remote,
            &reviewed[0],
            after_two_weeks,
            &cancel
        )
        .unwrap_err()
        .contains("upstream was restored")
    );
    fixture.run(&bare, &["update-ref", "-d", "refs/heads/deleted-branch"]);
    git.prune_reviewed_github_branch(
        &worktree,
        &base_remote,
        &reviewed[0],
        after_two_weeks,
        &cancel,
    )
    .unwrap();
    assert!(
        fixture
            .run(&work, &["branch", "--list", "old-merged"])
            .trim_ascii()
            .is_empty()
    );
    assert_eq!(fixture.run(&work, &["remote", "-v"]), remotes);
    fixture.run(
        &work,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "retain this local commit",
        ],
    );
    let expected = status();
    let push = git
        .review_sync(
            &worktree,
            desktop_core::SyncKind::Push,
            None,
            &expected,
            &cancel,
        )
        .unwrap();
    let result = git.mutate_local(
        &worktree,
        &LocalRequest {
            expected: expected.clone(),
            action: LocalAction::Synchronize(push),
        },
        &cancel,
    );
    assert!(
        matches!(&result, LocalOutcome::PushRejected { policy, committed: None } if policy.kind == desktop_core::PushPolicyKind::BranchProtection && policy.branch == "main" && Some(&policy.tip) == expected.head.as_ref()),
        "{result:?}"
    );
    assert!(!format!("{result:?}").contains("fixture-private-diagnostic"));
    assert_eq!(status(), expected);
}

#[test]
fn native_history_edits_freeze_order_and_preserve_the_original_tree() {
    use desktop_core::{HistoryEdit, LocalAction, LocalOutcome, LocalRequest, ObjectId};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["config", "user.name", "Fixture Committer"]);
    fixture.run(root, &["config", "user.email", "committer@example.invalid"]);
    let commit = |name: &str| {
        fs::write(root.join(format!("{name}.txt")), name).unwrap();
        fixture.run(root, &["add", "."]);
        fixture.run(root, &["commit", "-m", name]);
        ObjectId::parse(
            fixture.run(root, &["rev-parse", "HEAD"]).trim_ascii_end(),
            ObjectFormat::Sha1,
        )
        .unwrap()
    };
    let base = commit("base");
    let first = commit("first");
    let second = commit("second");
    let third = commit("third");
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let tree = fixture.run(root, &["rev-parse", "HEAD^{tree}"]);
    let status = || git.status(&worktree, &cancel).unwrap();
    let run = |edit: HistoryEdit| {
        let expected = status();
        let review = git
            .review_history_edit(&worktree, &edit, &expected, &cancel)
            .unwrap();
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::EditHistory { edit, review },
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    };

    let invalid = HistoryEdit::Reorder {
        commits: vec![first.clone()],
        before: Some(base.clone()),
    };
    assert!(
        git.review_history_edit(&worktree, &invalid, &status(), &cancel)
            .is_err()
    );
    let reorder = HistoryEdit::Reorder {
        commits: vec![third.clone()],
        before: Some(first.clone()),
    };
    let expected = status();
    let review = git
        .review_history_edit(&worktree, &reorder, &expected, &cancel)
        .unwrap();
    assert_eq!(review.commits, vec![third.clone(), first.clone(), second]);
    fixture.run(root, &["tag", "published-locally", first.as_str()]);
    let stale = git.mutate_local(
        &worktree,
        &LocalRequest {
            expected,
            action: LocalAction::EditHistory {
                edit: reorder.clone(),
                review,
            },
        },
        &cancel,
    );
    assert!(matches!(stale, LocalOutcome::Refused(_)), "{stale:?}");
    assert_eq!(status().head.as_ref(), Some(&third));
    fixture.run(root, &["tag", "-d", "published-locally"]);
    run(reorder);
    assert_eq!(
        fixture.run(root, &["log", "-4", "--format=%s"]),
        b"second\nfirst\nthird\nbase\n"
    );
    assert_eq!(fixture.run(root, &["rev-parse", "HEAD^{tree}"]), tree);
    let recovery = format!("refs/desktop-native/history/{}", third.as_str());
    assert_eq!(
        fixture
            .run(root, &["rev-parse", &recovery])
            .trim_ascii_end(),
        third.as_str().as_bytes()
    );
    let tip = status().head.unwrap();
    let oldest = ObjectId::parse(
        fixture.run(root, &["rev-parse", "HEAD~2"]).trim_ascii_end(),
        ObjectFormat::Sha1,
    )
    .unwrap();
    run(HistoryEdit::Squash {
        commits: vec![oldest],
        onto: tip,
    });
    assert_eq!(
        fixture.run(root, &["log", "-3", "--format=%s"]),
        b"third\nfirst\nbase\n"
    );
    let message = fixture.run(root, &["show", "-s", "--format=%B"]);
    assert!(message.windows(6).any(|word| word == b"second"));
    assert_eq!(fixture.run(root, &["rev-parse", "HEAD^{tree}"]), tree);
    assert!(!worktree.git_dir.join("desktop-native-replay").exists());

    fixture.run(root, &["switch", "-c", "side", base.as_str()]);
    commit("side-only");
    fixture.run(root, &["switch", "main"]);
    fixture.run(root, &["merge", "--no-ff", "-m", "merge boundary", "side"]);
    let before = status();
    let merge_tip = before.head.clone().unwrap();
    let parent = ObjectId::parse(
        fixture.run(root, &["rev-parse", "HEAD^1"]).trim_ascii_end(),
        worktree.object_format,
    )
    .unwrap();
    let invalid = HistoryEdit::Reorder {
        commits: vec![merge_tip],
        before: Some(parent),
    };
    assert!(
        git.review_history_edit(&worktree, &invalid, &before, &cancel)
            .is_err()
    );
    assert_eq!(status(), before);
}

#[test]
fn native_history_reorder_conflict_reopens_to_continue_or_abort() {
    use desktop_core::{
        HistoryEdit, LocalAction, LocalOutcome, LocalRequest, ObjectId, OperationStep,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["config", "user.name", "Fixture Committer"]);
    fixture.run(root, &["config", "user.email", "committer@example.invalid"]);
    let path = root.join("clash.txt");
    let commit = |name: &str| {
        fs::write(&path, name).unwrap();
        fixture.run(root, &["add", "."]);
        fixture.run(root, &["commit", "-m", name]);
        ObjectId::parse(
            fixture.run(root, &["rev-parse", "HEAD"]).trim_ascii_end(),
            ObjectFormat::Sha1,
        )
        .unwrap()
    };
    commit("base");
    let first = commit("first");
    let tip = commit("second");
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let edit = HistoryEdit::Reorder {
        commits: vec![tip.clone()],
        before: Some(first),
    };
    let start = || {
        let expected = git.status(&worktree, &cancel).unwrap();
        let review = git
            .review_history_edit(&worktree, &edit, &expected, &cancel)
            .unwrap();
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::EditHistory {
                    edit: edit.clone(),
                    review,
                },
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    };
    start();
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let current = reopened.inspect(worktree.clone(), &cancel).unwrap();
    let operation = current.operation.unwrap();
    assert!(operation.abort_available, "{operation:?}");
    assert_eq!(operation.progress, Some((1, 2)));
    let review = reopened
        .review_operation_step(
            &worktree,
            &OperationStep::Abort,
            &operation,
            &current.status,
            &cancel,
        )
        .unwrap();
    let outcome = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: current.status,
            action: LocalAction::ResumeOperation(review),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        reopened.status(&worktree, &cancel).unwrap().head,
        Some(tip.clone())
    );
    assert_eq!(fs::read(&path).unwrap(), b"second");
    assert!(!worktree.git_dir.join("desktop-native-replay").exists());

    start();
    for (step, resolution) in [(1, "intermediate reviewed text"), (2, "second")] {
        let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
        let paused = reopened.inspect(worktree.clone(), &cancel).unwrap();
        assert_eq!(paused.operation.unwrap().progress, Some((step, 2)));
        fs::write(&path, resolution).unwrap();
        fixture.run(root, &["add", "clash.txt"]);
        let current = reopened.inspect(worktree.clone(), &cancel).unwrap();
        let review = reopened
            .review_operation_step(
                &worktree,
                &OperationStep::Continue,
                current.operation.as_ref().unwrap(),
                &current.status,
                &cancel,
            )
            .unwrap();
        let result = reopened.mutate_local(
            &worktree,
            &LocalRequest {
                expected: current.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        );
        assert!(
            if step == 1 {
                matches!(result, LocalOutcome::Inspect(_))
            } else {
                matches!(result, LocalOutcome::Applied(_))
            },
            "{result:?}"
        );
    }
    assert_eq!(
        fixture.run(root, &["log", "-3", "--format=%s"]),
        b"first\nsecond\nbase\n"
    );
    assert_eq!(fs::read(&path).unwrap(), b"second");
    assert!(!worktree.git_dir.join("desktop-native-replay").exists());

    fixture.run(root, &["reset", "--hard", tip.as_str()]);
    let latest = commit("last");
    let squash = HistoryEdit::Squash {
        commits: vec![latest.clone()],
        onto: ObjectId::parse(
            fixture.run(root, &["rev-parse", "HEAD~2"]).trim_ascii_end(),
            worktree.object_format,
        )
        .unwrap(),
    };
    let status = git.status(&worktree, &cancel).unwrap();
    let review = git
        .review_history_edit(&worktree, &squash, &status, &cancel)
        .unwrap();
    let result = git.mutate_local(
        &worktree,
        &LocalRequest {
            expected: status,
            action: LocalAction::EditHistory {
                edit: squash,
                review,
            },
        },
        &cancel,
    );
    assert!(matches!(result, LocalOutcome::Inspect(_)), "{result:?}");
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
    let operation = state.operation.unwrap();
    assert_eq!(operation.progress, Some((2, 3)));
    assert!(operation.abort_available);
    let review = reopened
        .review_operation_step(
            &worktree,
            &OperationStep::Abort,
            &operation,
            &state.status,
            &cancel,
        )
        .unwrap();
    let outcome = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: state.status,
            action: LocalAction::ResumeOperation(review),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        reopened.status(&worktree, &cancel).unwrap().head,
        Some(latest)
    );
}

#[test]
fn native_cherry_pick_targets_an_existing_or_new_branch_and_returns_after_abort() {
    use desktop_core::{
        CherryPickDestination, LocalAction, LocalOutcome, LocalRequest, ObjectId, OperationStep,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["config", "user.name", "Fixture Committer"]);
    fixture.run(root, &["config", "user.email", "committer@example.invalid"]);
    let path = root.join("clash.txt");
    fs::write(&path, "base").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "base"]);
    let git = &fixture.git;
    let cancel = CancelToken::default();
    let worktree = git.discover(root, &cancel).unwrap();
    let id = |name: &str| {
        ObjectId::parse(
            fixture.run(root, &["rev-parse", name]).trim_ascii_end(),
            worktree.object_format,
        )
        .unwrap()
    };
    let base = id("HEAD");
    fixture.run(root, &["branch", "existing"]);
    fixture.run(root, &["switch", "-c", "conflict-base"]);
    fs::write(&path, "conflicting target").unwrap();
    fixture.run(root, &["commit", "-am", "target edit"]);
    let conflict = id("HEAD");
    fixture.run(root, &["switch", "main"]);
    fs::write(&path, "source change").unwrap();
    fixture.run(
        root,
        &[
            "commit",
            "--author=Original <original@example.invalid>",
            "-am",
            "first pick",
        ],
    );
    let first = id("HEAD");
    fs::write(root.join("another.txt"), "second").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "second pick"]);
    let second = id("HEAD");
    let picks = vec![first.clone(), second.clone()];
    let run = |destination: CherryPickDestination| {
        let expected = git.status(&worktree, &cancel).unwrap();
        let review = git
            .review_cherry_pick_destination(&worktree, &destination, &picks, &expected, &cancel)
            .unwrap();
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::CherryPickTo {
                    destination,
                    review,
                },
            },
            &cancel,
        )
    };
    let existing = git
        .inspect(worktree.clone(), &cancel)
        .unwrap()
        .refs
        .into_iter()
        .find(|reference| reference.name == "refs/heads/existing")
        .unwrap();
    let outcome = run(CherryPickDestination::Existing(existing));
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(fixture.run(root, &["branch", "--show-current"]), b"main\n");
    assert_eq!(id("main"), second);
    assert_eq!(
        fixture.run(root, &["log", "-2", "--format=%s", "existing"]),
        b"second pick\nfirst pick\n"
    );
    assert_eq!(
        fixture.run(root, &["show", "-s", "--format=%an", "existing~"]),
        b"Original\n"
    );

    let outcome = run(CherryPickDestination::New {
        name: "new-destination".into(),
        start: conflict.clone(),
    });
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
    let operation = state.operation.unwrap();
    assert!(operation.abort_available);
    assert_eq!(state.status.branch.as_deref(), Some("new-destination"));
    let review = reopened
        .review_operation_step(
            &worktree,
            &OperationStep::Abort,
            &operation,
            &state.status,
            &cancel,
        )
        .unwrap();
    let outcome = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: state.status,
            action: LocalAction::ResumeOperation(review),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(fixture.run(root, &["branch", "--show-current"]), b"main\n");
    assert_eq!(id("new-destination"), conflict);
    assert_eq!(id("main"), second);

    let outcome = run(CherryPickDestination::New {
        name: "another-destination".into(),
        start: base,
    });
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(fixture.run(root, &["branch", "--show-current"]), b"main\n");

    let outcome = run(CherryPickDestination::New {
        name: "resumed-destination".into(),
        start: conflict,
    });
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    fs::write(&path, "resolved on the destination").unwrap();
    fixture.run(root, &["add", "clash.txt"]);
    fixture.run(root, &["config", "core.hooksPath", ".git/hooks"]);
    let hook = root.join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let continue_pick = |git: &Git| {
        let state = git.inspect(worktree.clone(), &cancel).unwrap();
        let review = git
            .review_operation_step(
                &worktree,
                &OperationStep::Continue,
                state.operation.as_ref().unwrap(),
                &state.status,
                &cancel,
            )
            .unwrap();
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        )
    };
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let rejected = continue_pick(&reopened);
    assert!(matches!(rejected, LocalOutcome::Inspect(_)), "{rejected:?}");
    assert_eq!(
        fixture.run(root, &["show", ":clash.txt"]),
        b"resolved on the destination"
    );
    fs::remove_file(hook).unwrap();
    let resumed = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let finished = continue_pick(&resumed);
    assert!(matches!(finished, LocalOutcome::Applied(_)), "{finished:?}");
    assert_eq!(fixture.run(root, &["branch", "--show-current"]), b"main\n");
    assert_eq!(
        fixture.run(root, &["log", "-2", "--format=%s", "resumed-destination"]),
        b"second pick\nfirst pick\n"
    );
    assert_eq!(
        fixture.run(root, &["show", "resumed-destination:clash.txt"]),
        b"resolved on the destination"
    );
}

#[test]
fn native_pull_rebases_interactively_and_preserves_merge_topology() {
    use desktop_core::{
        LocalAction, LocalOutcome, LocalRequest, OperationKind, OperationStep, PullStrategy,
        SyncKind,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    let origin = root.join("origin.git");
    let publisher = root.join("publisher");
    let client = root.join("client");
    fixture.run(
        root,
        &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
    );
    fixture.run(root, &["init", "-b", "main", publisher.to_str().unwrap()]);
    let commit = |directory: &Path, file: &str, message: &str| {
        fs::write(directory.join(file), format!("{message}\n")).unwrap();
        fixture.run(directory, &["add", "--", file]);
        fixture.run(directory, &["commit", "-m", message]);
    };
    commit(&publisher, "base", "base");
    let base = String::from_utf8(fixture.run(&publisher, &["rev-parse", "HEAD"])).unwrap();
    fixture.run(
        &publisher,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    fixture.run(&publisher, &["push", "origin", "main"]);
    fixture.run(
        root,
        &["clone", origin.to_str().unwrap(), client.to_str().unwrap()],
    );
    fixture.run(&client, &["config", "user.name", "Fixture Committer"]);
    fixture.run(
        &client,
        &["config", "user.email", "committer@example.invalid"],
    );
    commit(&client, "first", "first local");
    commit(&client, "second", "second local");
    commit(&publisher, "incoming", "upstream");
    fixture.run(&publisher, &["push", "origin", "main"]);
    let upstream = fixture.run(&publisher, &["rev-parse", "HEAD"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(&client, &cancel).unwrap();
    let pull = |strategy| {
        let expected = git.status(&worktree, &cancel).unwrap();
        let review = git
            .review_sync(&worktree, SyncKind::Pull, None, &expected, &cancel)
            .unwrap();
        assert_eq!(review.pull_strategy, Some(strategy));
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::Synchronize(review),
            },
            &cancel,
        )
    };
    fixture.run(&client, &["config", "branch.main.rebase", "interactive"]);
    let tip = fixture.run(&client, &["rev-parse", "HEAD"]);
    let outcome = pull(PullStrategy::InteractiveRebase);
    let LocalOutcome::ReviewPullRebase(prepared) = outcome else {
        panic!("{outcome:?}");
    };
    let desktop_core::PullRebaseReview {
        source,
        expected,
        review,
        ..
    } = *prepared;
    assert_eq!(fixture.run(&client, &["rev-parse", "HEAD"]), tip);
    assert!(!worktree.git_dir.join("rebase-merge").exists());
    let reversed: Vec<_> = review.commits.iter().cloned().rev().collect();
    let before = LocalRequest {
        expected: expected.clone(),
        action: LocalAction::ApplyPullRebase {
            source: source.clone(),
            review: review.clone(),
            order: vec![reversed[0].clone(); 2],
        },
    };
    assert!(matches!(
        git.mutate_local(&worktree, &before, &cancel),
        LocalOutcome::Refused(_)
    ));
    let request = LocalRequest {
        expected,
        action: LocalAction::ApplyPullRebase {
            source,
            review,
            order: reversed,
        },
    };
    let result = git.mutate_local(&worktree, &request, &cancel);
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert_eq!(
        fixture.run(&client, &["log", "-2", "--format=%s"]),
        b"first local\nsecond local\n"
    );
    assert_eq!(fixture.run(&client, &["rev-parse", "HEAD~2"]), upstream);

    fixture.run(&client, &["reset", "--hard", base.trim()]);
    fixture.run(&client, &["switch", "-c", "side"]);
    commit(&client, "incoming", "side change");
    fixture.run(&client, &["switch", "main"]);
    commit(&client, "main", "main change");
    fixture.run(&client, &["merge", "--no-ff", "side", "-m", "local merge"]);
    let side = fixture.run(&client, &["rev-parse", "side"]);
    let original = fixture.run(&client, &["rev-parse", "HEAD"]);
    fixture.run(&client, &["config", "branch.main.rebase", "merges"]);
    for step in [OperationStep::Abort, OperationStep::Continue] {
        let result = pull(PullStrategy::PreserveMerges);
        assert!(matches!(result, LocalOutcome::Inspect(_)), "{result:?}");
        if step == OperationStep::Continue {
            fs::write(client.join("incoming"), b"resolved side change\n").unwrap();
            fixture.run(&client, &["add", "incoming"]);
        }
        let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
        let current = reopened.inspect(worktree.clone(), &cancel).unwrap();
        let operation = current.operation.as_ref().unwrap();
        assert_eq!(operation.kind, OperationKind::Rebase);
        assert!(operation.abort_available, "{operation:?}");
        let review = reopened
            .review_operation_step(&worktree, &step, operation, &current.status, &cancel)
            .unwrap();
        let result = reopened.mutate_local(
            &worktree,
            &LocalRequest {
                expected: current.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        );
        assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
        if step == OperationStep::Abort {
            assert_eq!(fixture.run(&client, &["rev-parse", "HEAD"]), original);
        }
    }
    assert_eq!(
        fixture.run(&client, &["rev-parse", "HEAD^1^", "HEAD^2^"]),
        [upstream.as_slice(), upstream.as_slice()].concat()
    );
    assert_eq!(fixture.run(&client, &["rev-parse", "side"]), side);
    assert_eq!(
        fixture.run(&client, &["show", "HEAD:incoming"]),
        b"resolved side change\n"
    );
}

#[test]
fn native_recursive_pull_reopens_between_populated_module_checkouts() {
    use desktop_core::{
        GitPath, LocalAction, LocalOutcome, LocalRequest, OperationKind, OperationStep, SyncKind,
        Worktree,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    let prepare = |name: &str| {
        let bare = root.join(format!("{name}.git"));
        let files = root.join(name);
        fixture.run(
            root,
            &["init", "--bare", "-b", "main", bare.to_str().unwrap()],
        );
        fixture.run(root, &["init", "-b", "main", files.to_str().unwrap()]);
        fixture.run(&files, &["remote", "add", "origin", bare.to_str().unwrap()]);
        (bare, files)
    };
    let (leaf_remote, leaf) = prepare("leaf");
    let (child_remote, child) = prepare("child");
    let (parent_remote, parent) = prepare("parent");
    let publish = |directory: &Path, message: &str| {
        fixture.run(directory, &["add", "."]);
        fixture.run(directory, &["commit", "-m", message]);
        fixture.run(directory, &["push", "origin", "main"]);
    };
    let submodule = |directory: &Path, remote: &Path, path: &str| {
        fixture.run(
            directory,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                remote.to_str().unwrap(),
                path,
            ],
        );
    };
    fs::write(leaf.join("tracked"), "original").unwrap();
    publish(&leaf, "leaf original");
    submodule(&child, &leaf_remote, "leaf module");
    publish(&child, "child original");
    submodule(&parent, &child_remote, "child module");
    publish(&parent, "parent original");
    let client = root.join("client");
    fixture.run(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--recurse-submodules",
            parent_remote.to_str().unwrap(),
            client.to_str().unwrap(),
        ],
    );
    let nested = client.join("child module");
    let nested_leaf = nested.join("leaf module");
    let rev = |directory: &Path| fixture.run(directory, &["rev-parse", "HEAD"]);
    let old_leaf = rev(&nested_leaf);
    let old_parent = rev(&client);
    fs::write(leaf.join("tracked"), "leaf changed").unwrap();
    publish(&leaf, "leaf advanced");
    for (directory, path) in [(&child, "leaf module"), (&parent, "child module")] {
        fixture.run(&directory.join(path), &["fetch", "origin"]);
        fixture.run(
            &directory.join(path),
            &["switch", "--detach", "origin/main"],
        );
        publish(directory, "update the gitlink");
    }
    let git = &fixture.git;
    let cancel = CancelToken::default();
    let root_worktree = git.discover(&client, &cancel).unwrap();
    assert_eq!(
        git.initialized_submodules(&root_worktree, &cancel)
            .unwrap()
            .len(),
        2
    );
    let expected = git.status(&root_worktree, &cancel).unwrap();
    let pull = git
        .review_sync(&root_worktree, SyncKind::Pull, None, &expected, &cancel)
        .unwrap();
    let request = LocalRequest {
        expected,
        action: LocalAction::Synchronize(pull),
    };
    assert!(matches!(
        git.mutate_local(&root_worktree, &request, &cancel),
        LocalOutcome::Inspect(_)
    ));
    assert_eq!(rev(&client), old_parent);
    let physical =
        |worktree: &Worktree| desktop_platform::directory_identity(&worktree.common_dir).ok();
    let executor = Git::new(
        fixture.executable.clone(),
        Arc::new(InterruptGit {
            command: "switch",
            after: true,
        }),
    );
    let expected = git.status(&root_worktree, &cancel).unwrap();
    let pull = git
        .review_sync(&root_worktree, SyncKind::Pull, None, &expected, &cancel)
        .unwrap();
    let result = executor.mutate_with_nested_leases(
        &root_worktree,
        &LocalRequest {
            expected,
            action: LocalAction::Synchronize(pull),
        },
        &physical,
        &cancel,
    );
    assert!(matches!(result, LocalOutcome::Inspect(_)), "{result:?}");
    assert_eq!(rev(&client), rev(&parent));
    assert_eq!(rev(&nested), rev(&child));
    assert_eq!(rev(&nested_leaf), old_leaf);
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let resume = || {
        let current = reopened.inspect(root_worktree.clone(), &cancel).unwrap();
        let operation = current.operation.unwrap();
        assert_eq!(operation.kind, OperationKind::RecursivePull);
        reopened.mutate_with_nested_leases(
            &root_worktree,
            &LocalRequest {
                expected: current.status,
                action: LocalAction::ResumeRecursivePull(operation.recursive_pull.unwrap()),
            },
            &physical,
            &cancel,
        )
    };
    fs::write(nested_leaf.join("tracked"), "external edit").unwrap();
    assert!(matches!(resume(), LocalOutcome::Inspect(_)));
    assert_eq!(
        fs::read(nested_leaf.join("tracked")).unwrap(),
        b"external edit"
    );
    fs::write(nested_leaf.join("tracked"), "original").unwrap();
    let result = resume();
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert_eq!(rev(&nested_leaf), rev(&leaf));
    let result = reopened.inspect(root_worktree.clone(), &cancel).unwrap();
    assert!(result.status.changes.is_empty());
    assert!(result.operation.is_none());

    fixture.run(&client, &["config", "user.name", "Fixture Committer"]);
    fixture.run(
        &client,
        &["config", "user.email", "committer@example.invalid"],
    );
    fs::write(client.join("conflict.txt"), "local edit").unwrap();
    fixture.run(&client, &["add", "conflict.txt"]);
    fixture.run(&client, &["commit", "-m", "Local conflicting commit"]);
    let initial_local = rev(&client);
    let initial_leaf = rev(&nested_leaf);
    fs::write(leaf.join("tracked"), "leaf changed again").unwrap();
    publish(&leaf, "leaf advanced again");
    for (directory, path) in [(&child, "leaf module"), (&parent, "child module")] {
        fixture.run(&directory.join(path), &["fetch", "origin"]);
        fixture.run(
            &directory.join(path),
            &["switch", "--detach", "origin/main"],
        );
        if directory == &parent {
            fs::write(directory.join("conflict.txt"), "upstream edit").unwrap();
        }
        publish(directory, "update the gitlink again");
    }
    let expected = reopened.status(&root_worktree, &cancel).unwrap();
    let pull = reopened
        .review_sync(&root_worktree, SyncKind::Pull, None, &expected, &cancel)
        .unwrap();
    let result = reopened.mutate_with_nested_leases(
        &root_worktree,
        &LocalRequest {
            expected,
            action: LocalAction::Synchronize(pull),
        },
        &physical,
        &cancel,
    );
    assert!(matches!(result, LocalOutcome::Inspect(_)), "{result:?}");
    let recover_merge = |action: desktop_core::OperationStep| {
        let fresh = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
        let current = fresh.inspect(root_worktree.clone(), &cancel).unwrap();
        let operation = current.operation.as_ref().unwrap();
        assert_eq!(operation.kind, OperationKind::Merge);
        assert!(operation.abort_available);
        let review = fresh
            .review_operation_step(&root_worktree, &action, operation, &current.status, &cancel)
            .unwrap();
        fresh.mutate_with_nested_leases(
            &root_worktree,
            &LocalRequest {
                expected: current.status,
                action: LocalAction::ResumeOperation(review),
            },
            &physical,
            &cancel,
        )
    };
    let aborted = recover_merge(desktop_core::OperationStep::Abort);
    assert!(matches!(aborted, LocalOutcome::Applied(_)), "{aborted:?}");
    assert_eq!(rev(&client), initial_local);
    assert_eq!(rev(&nested_leaf), initial_leaf);
    let state = reopened.inspect(root_worktree.clone(), &cancel).unwrap();
    assert!(state.operation.is_none());
    let review = reopened
        .review_sync(&root_worktree, SyncKind::Pull, None, &state.status, &cancel)
        .unwrap();
    let retry = reopened.mutate_with_nested_leases(
        &root_worktree,
        &LocalRequest {
            expected: state.status,
            action: LocalAction::Synchronize(review),
        },
        &physical,
        &cancel,
    );
    assert!(matches!(retry, LocalOutcome::Inspect(_)), "{retry:?}");
    let resolve = |name: &str, kind: OperationKind| {
        let current = reopened.inspect(root_worktree.clone(), &cancel).unwrap();
        let operation = current.operation.as_ref().unwrap();
        assert_eq!(operation.kind, kind);
        let path = current
            .status
            .changes
            .iter()
            .find_map(|change| {
                (change.path.bytes() == name.as_bytes()).then(|| change.path.clone())
            })
            .unwrap();
        let record = root_worktree.git_dir.join("desktop-native-recursive-pull");
        let original = fs::read(&record).unwrap();
        let index = root_worktree.git_dir.join("index");
        let before_index = fs::read(&index).unwrap();
        let before_file = fs::read(client.join(name)).unwrap();
        let before_leaf = rev(&nested_leaf);
        let capture = |path: &GitPath| {
            reopened.capture_conflict_suggestion(
                &root_worktree,
                &current.status,
                operation,
                path,
                "file-1".into(),
                &cancel,
            )
        };
        let request = || {
            let captured = capture(&path).unwrap();
            assert_eq!(
                captured.recursive_pull.as_deref(),
                Some(original.as_slice())
            );
            let suggestion = captured
                .validate(
                    br#"{
                "snapshotId":"file-1","reasoning":"Combine both sides","action":"resolve",
                "hunks":[{"id":1,"text":"resolved conflict\n"}]
            }"#,
                )
                .unwrap();
            LocalRequest {
                expected: current.status.clone(),
                action: LocalAction::ApplyConflictSuggestions(vec![suggestion]),
            }
        };
        let stale = request();
        // CRLF is valid for the recovery record but differs from the reviewed bytes.
        let changed = std::str::from_utf8(&original)
            .unwrap()
            .replace('\n', "\r\n");
        fs::write(&record, changed).unwrap();
        let apply = |request: &LocalRequest| {
            reopened.mutate_with_nested_leases(&root_worktree, request, &physical, &cancel)
        };
        let refused = apply(&stale);
        assert!(matches!(refused, LocalOutcome::Refused(_)), "{refused:?}");
        assert_eq!(fs::read(client.join(name)).unwrap(), before_file);
        assert_eq!(fs::read(&index).unwrap(), before_index);
        fs::write(&record, &original).unwrap();

        let applied = apply(&request());
        assert!(matches!(applied, LocalOutcome::Applied(_)), "{applied:?}");
        assert_eq!(fs::read(client.join(name)).unwrap(), b"resolved conflict\n");
        assert_eq!(fs::read(&index).unwrap(), before_index);
        assert_eq!(fs::read(&record).unwrap(), original);
        assert_eq!(rev(&nested_leaf), before_leaf);

        let current = reopened.inspect(root_worktree.clone(), &cancel).unwrap();
        let operation = current.operation.as_ref().unwrap();
        let stage = reopened
            .review_operation_step(
                &root_worktree,
                &OperationStep::Stage(path),
                operation,
                &current.status,
                &cancel,
            )
            .unwrap();
        let staged = apply(&LocalRequest {
            expected: current.status,
            action: LocalAction::ResumeOperation(stage),
        });
        assert!(matches!(staged, LocalOutcome::Applied(_)), "{staged:?}");
    };
    resolve("conflict.txt", OperationKind::Merge);
    let merged = recover_merge(desktop_core::OperationStep::Continue);
    assert!(matches!(merged, LocalOutcome::Applied(_)), "{merged:?}");
    assert_eq!(rev(&nested_leaf), initial_leaf);
    let completed = resume();
    assert!(
        matches!(completed, LocalOutcome::Applied(_)),
        "{completed:?}"
    );
    assert_eq!(rev(&nested_leaf), rev(&leaf));
    assert_eq!(
        fixture.run(&client, &["rev-parse", "HEAD^1"]),
        initial_local
    );
    assert_eq!(fixture.run(&client, &["rev-parse", "HEAD^2"]), rev(&parent));
    assert!(
        reopened
            .status(&root_worktree, &cancel)
            .unwrap()
            .changes
            .is_empty()
    );

    fixture.run(&client, &["reset", "--hard", "origin/main"]);
    fixture.run(&client, &["config", "branch.main.rebase", "interactive"]);
    fs::write(client.join("local.txt"), "local history").unwrap();
    fixture.run(&client, &["add", "local.txt"]);
    fixture.run(&client, &["commit", "-m", "Local work to replay"]);
    let before_rebase = rev(&client);
    let before_leaf = rev(&nested_leaf);
    fs::write(leaf.join("tracked"), "leaf after rebase").unwrap();
    publish(&leaf, "third leaf update");
    for (directory, path) in [(&child, "leaf module"), (&parent, "child module")] {
        fixture.run(&directory.join(path), &["fetch", "origin"]);
        fixture.run(
            &directory.join(path),
            &["switch", "--detach", "origin/main"],
        );
        if directory == &parent {
            fs::write(directory.join("local.txt"), "upstream history").unwrap();
        }
        publish(directory, "advance the gitlink for interactive Pull");
    }
    let expected = reopened.status(&root_worktree, &cancel).unwrap();
    let pull = reopened
        .review_sync(&root_worktree, SyncKind::Pull, None, &expected, &cancel)
        .unwrap();
    let review = reopened.mutate_with_nested_leases(
        &root_worktree,
        &LocalRequest {
            expected,
            action: LocalAction::Synchronize(pull),
        },
        &physical,
        &cancel,
    );
    let LocalOutcome::ReviewPullRebase(prepared) = review else {
        panic!("{review:?}");
    };
    let desktop_core::PullRebaseReview {
        source,
        expected,
        review,
        ..
    } = *prepared;
    assert_eq!(rev(&client), before_rebase);
    assert_eq!(rev(&nested_leaf), before_leaf);
    let order = review.commits.clone();
    let applied = reopened.mutate_with_nested_leases(
        &root_worktree,
        &LocalRequest {
            expected,
            action: LocalAction::ApplyPullRebase {
                source,
                review,
                order,
            },
        },
        &physical,
        &cancel,
    );
    assert!(matches!(applied, LocalOutcome::Inspect(_)), "{applied:?}");
    resolve("local.txt", OperationKind::Rebase);
    let current = reopened.inspect(root_worktree.clone(), &cancel).unwrap();
    let review = reopened
        .review_operation_step(
            &root_worktree,
            &OperationStep::Continue,
            current.operation.as_ref().unwrap(),
            &current.status,
            &cancel,
        )
        .unwrap();
    let continued = reopened.mutate_with_nested_leases(
        &root_worktree,
        &LocalRequest {
            expected: current.status,
            action: LocalAction::ResumeOperation(review),
        },
        &physical,
        &cancel,
    );
    assert!(
        matches!(continued, LocalOutcome::Applied(_)),
        "{continued:?}"
    );
    assert_eq!(rev(&nested_leaf), before_leaf);
    let completed = resume();
    assert!(
        matches!(completed, LocalOutcome::Applied(_)),
        "{completed:?}"
    );
    assert_eq!(fixture.run(&client, &["rev-parse", "HEAD^"]), rev(&parent));
    assert_eq!(rev(&nested_leaf), rev(&leaf));
    assert_eq!(
        fs::read(client.join("local.txt")).unwrap(),
        b"resolved conflict\n"
    );
    assert!(
        reopened
            .inspect(root_worktree, &cancel)
            .unwrap()
            .operation
            .is_none()
    );
}

#[test]
fn native_pull_uses_reviewed_policy_and_reopens_integration_conflicts() {
    use desktop_core::{
        LocalAction, LocalOutcome, LocalRequest, OperationKind, OperationStep, PullStrategy,
        SyncKind,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    let upstream = root.join("upstream");
    let origin = root.join("origin");
    let client = root.join("client");
    fixture.run(
        root,
        &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
    );
    fixture.run(root, &["init", "-b", "main", upstream.to_str().unwrap()]);
    let amend_file = |directory: &Path, text: &str| {
        fs::write(directory.join("clash.txt"), text).unwrap();
        fixture.run(directory, &["add", "."]);
        fixture.run(directory, &["commit", "-m", text]);
    };
    amend_file(&upstream, "base");
    fixture.run(
        &upstream,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    fixture.run(&upstream, &["push", "origin", "main"]);
    fixture.run(
        root,
        &["clone", origin.to_str().unwrap(), client.to_str().unwrap()],
    );
    fixture.run(&client, &["config", "user.name", "Fixture Committer"]);
    fixture.run(
        &client,
        &["config", "user.email", "committer@example.invalid"],
    );
    let revision = |directory: &Path, name: &str| {
        String::from_utf8(fixture.run(directory, &["rev-parse", name]))
            .unwrap()
            .trim()
            .to_owned()
    };
    let base = revision(&client, "HEAD");
    amend_file(&client, "local");
    let local = revision(&client, "HEAD");
    amend_file(&upstream, "upstream");
    fixture.run(&upstream, &["push", "origin", "main"]);
    let remote = revision(&upstream, "HEAD");
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(&client, &cancel).unwrap();
    let request = |git: &Git, kind: SyncKind| {
        let expected = git.status(&worktree, &cancel).unwrap();
        git.review_sync(&worktree, kind, None, &expected, &cancel)
            .map(|review| LocalRequest {
                expected,
                action: LocalAction::Synchronize(review),
            })
    };
    let config = |key: &str, value: &str| {
        fixture.run(&client, &["config", key, value]);
    };
    let pull = |strategy| {
        let reviewed = request(git, SyncKind::Pull).unwrap();
        let LocalAction::Synchronize(review) = &reviewed.action else {
            unreachable!()
        };
        assert_eq!(review.pull_strategy, Some(strategy));
        git.mutate_local(&worktree, &reviewed, &cancel)
    };

    let unset = request(git, SyncKind::Pull).unwrap();
    config("pull.ff", "only");
    assert!(matches!(
        git.mutate_local(&worktree, &unset, &cancel),
        LocalOutcome::Refused(_)
    ));
    assert!(
        matches!(pull(PullStrategy::FastForwardOnly), LocalOutcome::Inspect(message) if message.contains("diverged"))
    );
    assert_eq!(revision(&client, "HEAD"), local);

    config("pull.ff", "true");
    let outcome = pull(PullStrategy::Merge {
        no_fast_forward: false,
    });
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let finish = |kind, step, resolution: Option<&str>| {
        if let Some(resolution) = resolution {
            fs::write(client.join("clash.txt"), resolution).unwrap();
            fixture.run(&client, &["add", "clash.txt"]);
        }
        let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
        let operation = state.operation.unwrap();
        assert_eq!(operation.kind, kind);
        assert!(operation.native_actions && operation.abort_available);
        let review = reopened
            .review_operation_step(&worktree, &step, &operation, &state.status, &cancel)
            .unwrap();
        let outcome = reopened.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    };
    finish(OperationKind::Merge, OperationStep::Abort, None);
    assert_eq!(revision(&client, "HEAD"), local);
    fixture.run(&client, &["config", "--unset", "pull.ff"]);
    assert!(matches!(
        pull(PullStrategy::Merge {
            no_fast_forward: false
        }),
        LocalOutcome::Inspect(_)
    ));
    finish(
        OperationKind::Merge,
        OperationStep::Continue,
        Some("merged"),
    );
    assert_eq!(revision(&client, "HEAD^1"), local);
    assert_eq!(revision(&client, "HEAD^2"), remote);

    fixture.run(&client, &["reset", "--hard", &base]);
    config("pull.ff", "false");
    let outcome = pull(PullStrategy::Merge {
        no_fast_forward: true,
    });
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(revision(&client, "HEAD^1"), base);
    assert_eq!(revision(&client, "HEAD^2"), remote);

    fixture.run(&client, &["reset", "--hard", &local]);
    config("pull.rebase", "false");
    config("branch.main.rebase", "true");
    config("pull.ff", "only");
    assert!(matches!(
        pull(PullStrategy::FastForwardOnly),
        LocalOutcome::Inspect(_)
    ));
    fixture.run(&client, &["config", "--unset", "pull.ff"]);
    let outcome = pull(PullStrategy::Rebase);
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    finish(OperationKind::Rebase, OperationStep::Abort, None);
    assert_eq!(revision(&client, "HEAD"), local);
    assert!(matches!(
        pull(PullStrategy::Rebase),
        LocalOutcome::Inspect(_)
    ));
    finish(
        OperationKind::Rebase,
        OperationStep::Continue,
        Some("rebased"),
    );
    assert_eq!(revision(&client, "HEAD^"), remote);
    assert_eq!(fs::read(client.join("clash.txt")).unwrap(), b"rebased");

    let integrated = revision(&client, "HEAD");
    fixture.run(&upstream, &["reset", "--hard", &base]);
    fs::write(upstream.join("rewritten.txt"), "changed published graph").unwrap();
    fixture.run(&upstream, &["add", "."]);
    fixture.run(&upstream, &["commit", "-m", "Rewrite the upstream"]);
    fixture.run(&upstream, &["push", "--force", "origin", "main"]);
    for _ in 0..2 {
        let refusal = pull(PullStrategy::Rebase);
        assert!(
            matches!(refusal, LocalOutcome::Inspect(message) if message.contains("unpublished"))
        );
        assert_eq!(revision(&client, "HEAD"), integrated);
    }
    let retained = format!("refs/desktop-native/published/{remote}");
    assert_eq!(revision(&client, &retained), remote);

    config("branch.main.rebase", "invalid");
    assert!(request(git, SyncKind::Pull).is_err());
    fixture.run(&client, &["branch", "--unset-upstream"]);
    assert!(request(git, SyncKind::Pull).is_err());

    config("branch.main.rebase", "false");
    fixture.run(&client, &["branch", "--set-upstream-to=origin/main"]);
    fixture.run(&client, &["reset", "--hard", &remote]);
    let nested = root.join("nested");
    fixture.run(root, &["init", "-b", "main", nested.to_str().unwrap()]);
    amend_file(&nested, "nested base");
    fixture.run(
        &upstream,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            nested.to_str().unwrap(),
            "modules/nested",
        ],
    );
    fixture.run(&upstream, &["commit", "-m", "Add nested repository"]);
    fixture.run(&upstream, &["push", "origin", "main"]);
    let pointer = pull(PullStrategy::Merge {
        no_fast_forward: false,
    });
    assert!(matches!(pointer, LocalOutcome::Applied(_)), "{pointer:?}");
    assert_eq!(
        revision(&client, "HEAD^2"),
        revision(&client, "origin/main")
    );
    assert!(!client.join("modules/nested/.git").exists());
    fixture.run(
        &client,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
        ],
    );
    let nested_file = client.join("modules/nested/clash.txt");
    fs::write(&nested_file, "nested dirty contents").unwrap();
    assert!(request(git, SyncKind::Pull).is_err());
    assert_eq!(fs::read(nested_file).unwrap(), b"nested dirty contents");
}

#[test]
fn native_force_push_uses_the_reviewed_remote_tip_and_preserves_protection() {
    use desktop_core::{
        CommandOutput, CommandSpec, HistoryEdit, LocalAction, LocalOutcome, LocalRequest, ObjectId,
        ProcessError, ProcessExecutor, SyncKind,
    };
    struct MoveBeforePush {
        origin: PathBuf,
        old: String,
        new: String,
    }
    impl ProcessExecutor for MoveBeforePush {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            if spec.arguments.iter().any(|argument| argument == "push") {
                let lease = format!("--force-with-lease=refs/heads/main:{}", self.old);
                assert!(
                    spec.arguments
                        .iter()
                        .any(|argument| argument == lease.as_str())
                );
                assert!(
                    Command::new(&spec.program)
                        .current_dir(&self.origin)
                        .args(["update-ref", "refs/heads/main", &self.new, &self.old])
                        .status()
                        .unwrap()
                        .success()
                );
            }
            NativeProcess.run(spec, cancel)
        }
    }
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    let origin = root.join("origin");
    let client = root.join("client");
    fixture.run(
        root,
        &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
    );
    fixture.run(root, &["init", "-b", "main", client.to_str().unwrap()]);
    fixture.run(&client, &["config", "user.name", "Fixture Committer"]);
    fixture.run(
        &client,
        &["config", "user.email", "committer@example.invalid"],
    );
    let commit = |name: &str| {
        fs::write(client.join("tracked.txt"), name).unwrap();
        fixture.run(&client, &["add", "."]);
        fixture.run(&client, &["commit", "-m", name]);
        String::from_utf8(fixture.run(&client, &["rev-parse", "HEAD"]))
            .unwrap()
            .trim()
            .to_owned()
    };
    let base = commit("base");
    let first = commit("first published");
    let old = commit("published");
    fixture.run(
        &client,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    fixture.run(&client, &["push", "-u", "origin", "main"]);
    let git = &fixture.git;
    let cancel = CancelToken::default();
    let worktree = git.discover(&client, &cancel).unwrap();
    let id = |text: &str| ObjectId::parse(text.as_bytes(), worktree.object_format).unwrap();
    let expected = git.status(&worktree, &cancel).unwrap();
    let edit = HistoryEdit::Squash {
        commits: vec![id(&first)],
        onto: id(&old),
    };
    let history = git
        .review_history_edit(&worktree, &edit, &expected, &cancel)
        .unwrap();
    let publication = history
        .history
        .as_ref()
        .unwrap()
        .publication
        .as_ref()
        .unwrap();
    assert_eq!(publication.affected_commits, 2);
    assert_eq!(publication.upstream_tip, id(&old));
    let history = LocalRequest {
        expected,
        action: LocalAction::EditHistory {
            edit,
            review: history,
        },
    };
    fixture.run(
        &client,
        &["update-ref", "refs/remotes/origin/main", &first, &old],
    );
    assert!(matches!(
        git.mutate_local(&worktree, &history, &cancel),
        LocalOutcome::Refused(_)
    ));
    fixture.run(
        &client,
        &["update-ref", "refs/remotes/origin/main", &old, &first],
    );
    let rewritten = git.mutate_local(&worktree, &history, &cancel);
    assert!(
        matches!(rewritten, LocalOutcome::Applied(_)),
        "{rewritten:?}"
    );
    assert_eq!(
        fixture
            .run(&origin, &["rev-parse", "main"])
            .trim_ascii_end(),
        old.as_bytes()
    );
    let new = git
        .status(&worktree, &cancel)
        .unwrap()
        .head
        .unwrap()
        .as_str()
        .to_owned();
    let request = || {
        let expected = git.status(&worktree, &cancel).unwrap();
        let review = git
            .review_sync(&worktree, SyncKind::ForcePush, None, &expected, &cancel)
            .unwrap();
        assert_eq!(
            review
                .rewrite
                .as_ref()
                .map(|impact| (impact.incoming, impact.outgoing)),
            Some((2, 1))
        );
        LocalRequest {
            expected,
            action: LocalAction::Synchronize(review),
        }
    };
    let stale = request();
    fixture.run(&origin, &["update-ref", "refs/heads/main", &base, &old]);
    let stale_outcome = git.mutate_local(&worktree, &stale, &cancel);
    assert!(
        matches!(stale_outcome, LocalOutcome::Refused(_)),
        "{stale_outcome:?}"
    );
    assert_eq!(
        fixture
            .run(&origin, &["rev-parse", "main"])
            .trim_ascii_end(),
        base.as_bytes()
    );
    fixture.run(&origin, &["update-ref", "refs/heads/main", &old, &base]);
    let racing = Git::new(
        fixture.executable.clone(),
        Arc::new(MoveBeforePush {
            origin: origin.clone(),
            old: old.clone(),
            new: base.clone(),
        }),
    );
    let raced = racing.mutate_local(&worktree, &request(), &cancel);
    assert!(matches!(raced, LocalOutcome::Inspect(_)), "{raced:?}");
    assert_eq!(
        fixture
            .run(&origin, &["rev-parse", "main"])
            .trim_ascii_end(),
        base.as_bytes()
    );
    fixture.run(&origin, &["update-ref", "refs/heads/main", &old, &base]);
    fixture.run(&origin, &["config", "receive.denyNonFastForwards", "true"]);
    let protected = git.mutate_local(&worktree, &request(), &cancel);
    assert!(
        matches!(protected, LocalOutcome::Inspect(_)),
        "{protected:?}"
    );
    assert_eq!(
        fixture
            .run(&origin, &["rev-parse", "main"])
            .trim_ascii_end(),
        old.as_bytes()
    );
    fixture.run(&origin, &["config", "receive.denyNonFastForwards", "false"]);
    let accepted = git.mutate_local(&worktree, &request(), &cancel);
    assert!(matches!(accepted, LocalOutcome::Applied(_)), "{accepted:?}");
    assert_eq!(
        fixture
            .run(&origin, &["rev-parse", "main"])
            .trim_ascii_end(),
        new.as_bytes()
    );
}

#[test]
fn native_ignore_file_round_trips_and_refuses_a_changed_file() {
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    assert_eq!(git.ignore_file(&worktree).unwrap(), None);
    git.save_ignore_file(&worktree, None, "*.log\n", &cancel)
        .unwrap();
    assert_eq!(
        git.ignore_file(&worktree).unwrap().as_deref(),
        Some("*.log\n")
    );
    assert!(
        git.save_ignore_file(&worktree, None, "*.tmp\n", &cancel)
            .is_err()
    );
    fs::write(root.join(".gitignore"), "edited elsewhere\n").unwrap();
    assert!(
        git.save_ignore_file(&worktree, Some("*.log\n"), "*.tmp\n", &cancel)
            .is_err()
    );
    assert_eq!(
        fs::read(root.join(".gitignore")).unwrap(),
        b"edited elsewhere\n"
    );
    git.save_ignore_file(&worktree, Some("edited elsewhere\n"), "*.tmp\n", &cancel)
        .unwrap();
    assert_eq!(fs::read(root.join(".gitignore")).unwrap(), b"*.tmp\n");
}

#[test]
fn native_reset_keeps_working_bytes_and_retains_the_old_tip() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, ObjectId};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    let path = root.join("tracked.txt");
    fs::write(&path, "base\n").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "base"]);
    let base = fixture.run(root, &["rev-parse", "HEAD"]);
    fs::write(&path, "first\n").unwrap();
    fixture.run(root, &["commit", "-am", "first"]);
    fs::write(&path, "second\n").unwrap();
    fixture.run(root, &["commit", "-am", "second"]);
    fs::write(&path, "unrelated working edit\n").unwrap();
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let target = ObjectId::parse(base.trim_ascii_end(), worktree.object_format).unwrap();
    let expected = git.status(&worktree, &cancel).unwrap();
    let review = git
        .review_reset(&worktree, &target, &expected, &cancel)
        .unwrap();
    assert_eq!(review.removed_commits.len(), 2);
    let recovery = format!("refs/desktop-native/reset/{}", review.head.as_str());
    let old = review.head.clone();
    let request = LocalRequest {
        expected,
        action: LocalAction::Reset(review),
    };
    fixture.run(root, &["tag", "shared"]);
    assert!(matches!(
        git.mutate_local(&worktree, &request, &cancel),
        LocalOutcome::Refused(_)
    ));
    fixture.run(root, &["tag", "-d", "shared"]);
    let result = git.mutate_local(&worktree, &request, &cancel);
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    let current = git.status(&worktree, &cancel).unwrap();
    assert_eq!(current.head.as_ref(), Some(&target));
    assert!(current.changes.iter().all(|change| !change.is_staged()));
    assert_eq!(fs::read(&path).unwrap(), b"unrelated working edit\n");
    assert_eq!(
        fixture
            .run(root, &["rev-parse", &recovery])
            .trim_ascii_end(),
        old.as_str().as_bytes()
    );
}

#[test]
fn native_squash_merge_keeps_one_parent_and_recovers_after_conflict() {
    use desktop_core::{
        GitPath, LocalAction, LocalOutcome, LocalRequest, OperationKind, OperationStep,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    let path = root.join("shared.txt");
    fs::write(&path, "base\n").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fs::write(&path, "topic\n").unwrap();
    fixture.run(root, &["commit", "-am", "topic"]);
    fixture.run(root, &["switch", "main"]);
    fs::write(&path, "main\n").unwrap();
    fixture.run(root, &["commit", "-am", "main"]);
    let original = fixture.run(root, &["rev-parse", "HEAD"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let read = |git: &Git| git.inspect(worktree.clone(), &cancel).unwrap();
    fs::write(&path, "pre-existing work\n").unwrap();
    let dirty = read(git);
    let source = dirty
        .refs
        .iter()
        .find(|reference| reference.name == "refs/heads/topic")
        .unwrap();
    assert!(
        git.review_squash_merge(&worktree, source, &dirty.status, &cancel)
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"pre-existing work\n");
    fs::write(&path, "main\n").unwrap();
    let start = |git: &Git| {
        let state = read(git);
        let source = state
            .refs
            .iter()
            .find(|reference| reference.name == "refs/heads/topic")
            .unwrap();
        let review = git
            .review_squash_merge(&worktree, source, &state.status, &cancel)
            .unwrap();
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::Merge(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    };
    let step = |git: &Git, action| {
        let state = read(git);
        let operation = state.operation.as_ref().unwrap();
        assert_eq!(operation.kind, OperationKind::SquashMerge);
        assert!(operation.native_actions, "{operation:?}");
        let review = git
            .review_operation_step(&worktree, &action, operation, &state.status, &cancel)
            .unwrap();
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    };
    start(git);
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    step(&reopened, OperationStep::Abort);
    assert_eq!(fixture.run(root, &["rev-parse", "HEAD"]), original);
    assert_eq!(fs::read(&path).unwrap(), b"main\n");
    start(&reopened);
    fs::write(&path, "resolved squash\n").unwrap();
    step(
        &reopened,
        OperationStep::Stage(GitPath::new(b"shared.txt".to_vec())),
    );
    fixture.run(root, &["config", "--local", "core.hooksPath", ".git/hooks"]);
    let hook = root.join(".git/hooks/commit-msg");
    fs::write(&hook, b"#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let paused = read(&reopened);
    let review = reopened
        .review_operation_step(
            &worktree,
            &OperationStep::Continue,
            paused.operation.as_ref().unwrap(),
            &paused.status,
            &cancel,
        )
        .unwrap();
    let outcome = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: paused.status,
            action: LocalAction::ResumeOperation(review),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    assert_eq!(fixture.run(root, &["rev-parse", "HEAD"]), original);
    assert_eq!(
        fixture.run(root, &["show", ":shared.txt"]),
        b"resolved squash\n"
    );
    fs::remove_file(hook).unwrap();
    step(&reopened, OperationStep::Continue);
    assert_eq!(
        fixture.run(root, &["show", "-s", "--format=%P", "HEAD"]),
        original
    );
    assert_eq!(
        fixture.run(root, &["show", "HEAD:shared.txt"]),
        b"resolved squash\n"
    );
    assert!(read(&reopened).operation.is_none());
    let before = fixture.run(root, &["rev-parse", "HEAD"]);
    fixture.run(root, &["switch", "-c", "clean-source"]);
    fs::write(root.join("incoming.txt"), "clean squash addition\n").unwrap();
    fixture.run(root, &["add", "incoming.txt"]);
    fixture.run(root, &["commit", "-m", "clean squash source"]);
    fixture.run(root, &["switch", "main"]);
    let state = read(&reopened);
    let source = state
        .refs
        .iter()
        .find(|reference| reference.name == "refs/heads/clean-source")
        .unwrap();
    let review = reopened
        .review_squash_merge(&worktree, source, &state.status, &cancel)
        .unwrap();
    let outcome = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: state.status,
            action: LocalAction::Merge(review),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        fixture.run(root, &["show", "-s", "--format=%P", "HEAD"]),
        before
    );
    assert_eq!(
        fs::read(root.join("incoming.txt")).unwrap(),
        b"clean squash addition\n"
    );
    assert!(read(&reopened).operation.is_none());
}

#[test]
fn native_worktree_create_lists_main_and_linked_checkout() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path();
    let root = base.join("main checkout");
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "-b", "main"]);
    fs::write(root.join("tracked.txt"), "working contents\n").unwrap();
    fixture.run(&root, &["add", "."]);
    fixture.run(&root, &["commit", "-m", "base"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let main = git.discover(&root, &cancel).unwrap();
    let main_index = fs::read(main.git_dir.join("index")).unwrap();
    let tip = git.status(&main, &cancel).unwrap().head.unwrap();
    let created = base.canonicalize().unwrap().join("linked checkout");
    git.add_linked_worktree(&main, &created, "topic", &tip, &cancel)
        .unwrap();
    let linked = git.discover(&created, &cancel).unwrap();
    let entries = git.list_worktrees(&linked, &cancel).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries[0].main && !entries[0].current && entries[0].available);
    assert!(entries[1].current && entries[1].available);
    assert_eq!(entries[1].branch.as_deref(), Some("topic"));
    assert_eq!(entries[1].head.as_ref(), Some(&tip));
    assert_eq!(main.common_dir, linked.common_dir);
    fs::write(created.join("tracked.txt"), "dirty linked change\n").unwrap();
    assert!(
        git.add_linked_worktree(&main, &created, "another", &tip, &cancel)
            .is_err()
    );
    assert_eq!(
        fs::read(created.join("tracked.txt")).unwrap(),
        b"dirty linked change\n"
    );
    assert!(
        git.add_linked_worktree(&main, &root.join("nested"), "nested", &tip, &cancel)
            .is_err()
    );
    let selected = git.list_worktrees(&main, &cancel).unwrap().remove(1);
    let renamed = base.canonicalize().unwrap().join("renamed checkout");
    let move_request = desktop_core::WorktreeEdit::Move(renamed.clone());
    assert!(
        git.edit_linked_worktree(&main, &selected, &move_request, &cancel)
            .is_err()
    );
    fs::write(created.join("tracked.txt"), "working contents\n").unwrap();
    let moved = git
        .edit_linked_worktree(&main, &selected, &move_request, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(moved.git_dir, linked.git_dir);
    assert!(!created.exists());
    let selected = git.list_worktrees(&main, &cancel).unwrap().remove(1);
    let remove = desktop_core::WorktreeEdit::Remove;
    fs::write(main.git_dir.join("info/exclude"), "ignored.txt\n").unwrap();
    let ignored = renamed.join("ignored.txt");
    fs::write(&ignored, "preserve\n").unwrap();
    assert!(
        git.edit_linked_worktree(&main, &selected, &remove, &cancel)
            .is_err()
    );
    assert_eq!(fs::read(&ignored).unwrap(), b"preserve\n");
    fs::remove_file(ignored).unwrap();
    for (mark, clear) in [
        ("--assume-unchanged", "--no-assume-unchanged"),
        ("--skip-worktree", "--no-skip-worktree"),
    ] {
        fixture.run(&renamed, &["update-index", mark, "tracked.txt"]);
        fs::write(renamed.join("tracked.txt"), "hidden change\n").unwrap();
        let error = git
            .edit_linked_worktree(&main, &selected, &remove, &cancel)
            .unwrap_err();
        assert!(error.contains("assume-unchanged"), "{error}");
        assert_eq!(
            fs::read(renamed.join("tracked.txt")).unwrap(),
            b"hidden change\n"
        );
        fs::write(renamed.join("tracked.txt"), "working contents\n").unwrap();
        fixture.run(&renamed, &["update-index", clear, "tracked.txt"]);
    }
    assert!(
        git.edit_linked_worktree(&main, &selected, &remove, &cancel)
            .unwrap()
            .is_none()
    );
    assert!(!renamed.exists());
    assert_eq!(
        fixture
            .run(&root, &["rev-parse", "refs/heads/topic"])
            .trim_ascii_end(),
        tip.as_str().as_bytes()
    );
    let missing = base.canonicalize().unwrap().join("missing checkout");
    git.add_linked_worktree(&main, &missing, "missing", &tip, &cancel)
        .unwrap();
    let displaced = base.canonicalize().unwrap().join("displaced checkout");
    fs::rename(&missing, &displaced).unwrap();
    let unavailable = git
        .list_worktrees(&main, &cancel)
        .unwrap()
        .into_iter()
        .find(|entry| entry.branch.as_deref() == Some("missing"))
        .unwrap();
    assert!(!unavailable.available);
    assert!(
        git.edit_linked_worktree(&main, &unavailable, &remove, &cancel)
            .is_err()
    );
    assert_eq!(
        fs::read(displaced.join("tracked.txt")).unwrap(),
        b"working contents\n"
    );
    assert_eq!(fs::read(main.git_dir.join("index")).unwrap(), main_index);
}

#[test]
fn native_rebase_reopens_and_resumes_a_reviewed_linear_conflict() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, OperationKind, OperationStep};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    let path = root.join("clash.txt");
    let other = root.join("second.txt");
    fs::write(&path, "base\n").unwrap();
    fs::write(&other, "base two\n").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fs::write(&path, "topic\n").unwrap();
    fixture.run(root, &["commit", "-am", "topic"]);
    fs::write(&other, "topic two\n").unwrap();
    fixture.run(root, &["commit", "-am", "second topic change"]);
    fixture.run(root, &["switch", "main"]);
    fs::write(&path, "main\n").unwrap();
    fs::write(&other, "main two\n").unwrap();
    fixture.run(root, &["commit", "-am", "main"]);
    let main = fixture.run(root, &["rev-parse", "HEAD"]);
    fixture.run(root, &["switch", "topic"]);
    let original = fixture.run(root, &["rev-parse", "HEAD"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let read = |git: &Git| git.inspect(worktree.clone(), &cancel).unwrap();
    let start = |git: &Git| {
        let state = read(git);
        let source = state
            .refs
            .iter()
            .find(|reference| reference.name == "refs/heads/main")
            .unwrap()
            .clone();
        let review = git
            .review_rebase(&worktree, &source, &state.status, &cancel)
            .unwrap();
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::Rebase { source, review },
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    };
    let step = |git: &Git, action| {
        let state = read(git);
        let review = git
            .review_operation_step(
                &worktree,
                &action,
                state.operation.as_ref().unwrap(),
                &state.status,
                &cancel,
            )
            .unwrap();
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        )
    };
    start(git);
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let state = read(&reopened).operation.unwrap();
    assert_eq!(state.kind, OperationKind::Rebase);
    assert!(state.abort_available);
    assert_eq!(state.progress, Some((1, 2)));
    assert!(matches!(
        step(&reopened, OperationStep::Abort),
        LocalOutcome::Applied(_)
    ));
    assert_eq!(fixture.run(root, &["rev-parse", "HEAD"]), original);
    start(&reopened);
    fs::write(&path, "resolution\n").unwrap();
    fixture.run(root, &["add", "clash.txt"]);
    let remaining = step(&reopened, OperationStep::Continue);
    assert!(
        matches!(remaining, LocalOutcome::Inspect(_)),
        "{remaining:?}"
    );
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let state = read(&reopened).operation.unwrap();
    assert_eq!(state.progress, Some((2, 2)));
    assert!(state.native_actions);
    fs::write(&other, "second resolution\n").unwrap();
    fixture.run(root, &["add", "second.txt"]);
    let completed = step(&reopened, OperationStep::Continue);
    assert!(
        matches!(completed, LocalOutcome::Applied(_)),
        "{completed:?}"
    );
    assert_eq!(fixture.run(root, &["branch", "--show-current"]), b"topic\n");
    assert_eq!(fixture.run(root, &["rev-parse", "HEAD~2"]), main);
    assert_eq!(
        fixture.run(root, &["show", "HEAD:clash.txt"]),
        b"resolution\n"
    );
    assert!(read(&reopened).operation.is_none());
    assert_eq!(
        fixture.run(root, &["show", "HEAD:second.txt"]),
        b"second resolution\n"
    );
}

#[test]
fn native_replay_applies_commits_in_order_then_reverts_one() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, ObjectId, ReplayKind};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["commit", "--allow-empty", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fs::write(root.join("topic.txt"), "first\n").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(
        root,
        &[
            "commit",
            "--author=First Author <first@example.invalid>",
            "-m",
            "first",
        ],
    );
    let first = fixture.run(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("topic.txt"), "second\n").unwrap();
    fixture.run(root, &["commit", "-am", "second"]);
    let second = fixture.run(root, &["rev-parse", "HEAD"]);
    fixture.run(root, &["switch", "main"]);
    fixture.run(root, &["commit", "--allow-empty", "-m", "main"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let apply = |kind, commits: &[ObjectId]| {
        let expected = git.status(&worktree, &cancel).unwrap();
        let review = git
            .review_replay(&worktree, kind, commits, &expected, &cancel)
            .unwrap();
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::Replay(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    };
    let id =
        |bytes: &[u8]| ObjectId::parse(bytes.trim_ascii_end(), worktree.object_format).unwrap();
    apply(ReplayKind::CherryPick, &[id(&first), id(&second)]);
    assert_eq!(fs::read(root.join("topic.txt")).unwrap(), b"second\n");
    assert_eq!(
        fixture.run(root, &["log", "-2", "--format=%s"]),
        b"second\nfirst\n"
    );
    assert_eq!(
        fixture.run(root, &["show", "-s", "--format=%an", "HEAD^"]),
        b"First Author\n"
    );
    let tip = git.status(&worktree, &cancel).unwrap().head.unwrap();
    apply(ReplayKind::Revert, &[tip]);
    assert_eq!(fs::read(root.join("topic.txt")).unwrap(), b"first\n");
    assert!(!worktree.git_dir.join("desktop-native-replay").exists());
}

#[test]
fn native_revert_reopens_to_continue_or_abort_a_conflict() {
    use desktop_core::{
        LocalAction, LocalOutcome, LocalRequest, ObjectId, OperationKind, OperationStep, ReplayKind,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["config", "user.name", "Fixture Committer"]);
    fixture.run(root, &["config", "user.email", "committer@example.invalid"]);
    let path = root.join("shared.txt");
    for text in ["base", "old change", "later change"] {
        fs::write(&path, text).unwrap();
        fixture.run(root, &["add", "."]);
        fixture.run(root, &["commit", "-m", text]);
    }
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let pick = fixture.run(root, &["rev-parse", "HEAD^"]);
    let revert = ObjectId::parse(pick.trim_ascii_end(), worktree.object_format).unwrap();
    let tip = git.status(&worktree, &cancel).unwrap().head.unwrap();
    for action in [OperationStep::Abort, OperationStep::Continue] {
        let expected = git.status(&worktree, &cancel).unwrap();
        let review = git
            .review_replay(
                &worktree,
                ReplayKind::Revert,
                std::slice::from_ref(&revert),
                &expected,
                &cancel,
            )
            .unwrap();
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::Replay(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
        if action == OperationStep::Continue {
            fs::write(&path, "resolved revert").unwrap();
            fixture.run(root, &["add", "shared.txt"]);
        }
        let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
        let current = reopened.inspect(worktree.clone(), &cancel).unwrap();
        let operation = current.operation.unwrap();
        assert_eq!(operation.kind, OperationKind::Revert);
        assert!(operation.abort_available);
        let review = reopened
            .review_operation_step(&worktree, &action, &operation, &current.status, &cancel)
            .unwrap();
        let outcome = reopened.mutate_local(
            &worktree,
            &LocalRequest {
                expected: current.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
        let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
        assert!(state.operation.is_none());
        if action == OperationStep::Abort {
            assert_eq!(state.status.head.as_ref(), Some(&tip));
            assert_eq!(fs::read(&path).unwrap(), b"later change");
        }
    }
    assert_eq!(
        fixture.run(root, &["rev-parse", "HEAD^"]).trim_ascii_end(),
        tip.as_str().as_bytes()
    );
    assert_eq!(fs::read(path).unwrap(), b"resolved revert");
}

#[test]
fn native_replay_reopens_empty_step_and_skips_only_that_commit() {
    use desktop_core::{
        LocalAction, LocalOutcome, LocalRequest, ObjectId, OperationStep, ReplayKind,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["commit", "--allow-empty", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fs::write(root.join("first.txt"), "first\n").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "first"]);
    let first = fixture.run(root, &["rev-parse", "HEAD"]);
    fs::write(root.join("second.txt"), "second\n").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "second"]);
    let second = fixture.run(root, &["rev-parse", "HEAD"]);
    fixture.run(root, &["switch", "main"]);
    fixture.run(
        root,
        &[
            "cherry-pick",
            std::str::from_utf8(first.trim_ascii_end()).unwrap(),
        ],
    );
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let id =
        |bytes: &[u8]| ObjectId::parse(bytes.trim_ascii_end(), worktree.object_format).unwrap();
    let expected = git.status(&worktree, &cancel).unwrap();
    let review = git
        .review_replay(
            &worktree,
            ReplayKind::CherryPick,
            &[id(&first), id(&second)],
            &expected,
            &cancel,
        )
        .unwrap();
    let outcome = git.mutate_local(
        &worktree,
        &LocalRequest {
            expected,
            action: LocalAction::Replay(review),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let paused = reopened.inspect(worktree.clone(), &cancel).unwrap();
    let operation = paused.operation.unwrap();
    assert!(operation.skip_available);
    assert_eq!(operation.progress, Some((1, 2)));
    assert!(!root.join("second.txt").exists());
    let step = reopened
        .review_operation_step(
            &worktree,
            &OperationStep::Skip,
            &operation,
            &paused.status,
            &cancel,
        )
        .unwrap();
    let outcome = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: paused.status,
            action: LocalAction::ResumeOperation(step),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(fs::read(root.join("second.txt")).unwrap(), b"second\n");
    assert_eq!(
        fixture.run(root, &["log", "-3", "--format=%s"]),
        b"second\nfirst\nbase\n"
    );
}

#[test]
fn native_merge_reopens_and_preserves_reviewed_resolutions() {
    use desktop_core::{
        GitPath, LocalAction, LocalOutcome, LocalRequest, MergeRelation, OperationStep,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    let conflict = root.join("clash.txt");
    let unrelated = root.join("unrelated.txt");
    fs::write(&conflict, "base\n").unwrap();
    fs::write(&unrelated, "untouched\n").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fs::write(&conflict, "topic\n").unwrap();
    fixture.run(root, &["commit", "-am", "topic"]);
    fixture.run(root, &["switch", "main"]);
    fs::write(&conflict, "main\n").unwrap();
    fixture.run(root, &["commit", "-am", "main"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let read = |git: &Git| git.inspect(worktree.clone(), &cancel).unwrap();
    let start = |git: &Git| {
        let state = read(git);
        let topic = state
            .refs
            .iter()
            .find(|reference| reference.name == "refs/heads/topic")
            .unwrap();
        let review = git
            .review_merge(&worktree, topic, &state.status, &cancel)
            .unwrap();
        assert_eq!(review.relation, MergeRelation::Diverged);
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::Merge(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    };
    let review_step = |git: &Git, step: OperationStep| {
        let state = read(git);
        let review = git.review_operation_step(
            &worktree,
            &step,
            state.operation.as_ref().unwrap(),
            &state.status,
            &cancel,
        )?;
        Ok::<_, String>(LocalRequest {
            expected: state.status,
            action: LocalAction::ResumeOperation(review),
        })
    };
    let initial = read(git).status.head.unwrap();
    start(git);
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    assert!(read(&reopened).operation.unwrap().abort_available);
    assert!(review_step(&reopened, OperationStep::Continue).is_err());
    fs::write(&unrelated, "external edit\n").unwrap();
    assert!(review_step(&reopened, OperationStep::Abort).is_err());
    assert_eq!(fs::read(&unrelated).unwrap(), b"external edit\n");
    fs::write(&unrelated, "untouched\n").unwrap();
    let abort = review_step(&reopened, OperationStep::Abort).unwrap();
    let outcome = reopened.mutate_local(&worktree, &abort, &cancel);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(read(&reopened).status.head.as_ref(), Some(&initial));
    assert_eq!(fs::read(&conflict).unwrap(), b"main\n");

    start(&reopened);
    fs::write(&conflict, "first resolution\n").unwrap();
    let step = OperationStep::Stage(GitPath::new(b"clash.txt".to_vec()));
    let stale = review_step(&reopened, step.clone()).unwrap();
    fs::write(&conflict, "reviewed resolution\n").unwrap();
    assert!(matches!(
        reopened.mutate_local(&worktree, &stale, &cancel),
        LocalOutcome::Refused(_)
    ));
    let stage = review_step(&reopened, step).unwrap();
    let outcome = reopened.mutate_local(&worktree, &stage, &cancel);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    fs::write(&unrelated, "unrelated staged edit\n").unwrap();
    fixture.run(root, &["add", "unrelated.txt"]);
    assert!(review_step(&reopened, OperationStep::Continue).is_err());
    assert_eq!(
        fixture.run(root, &["show", ":unrelated.txt"]),
        b"unrelated staged edit\n"
    );
    fixture.run(root, &["restore", "--staged", "unrelated.txt"]);
    fs::write(&unrelated, "untouched\n").unwrap();
    let request = review_step(&reopened, OperationStep::Continue).unwrap();
    let outcome = reopened.mutate_local(&worktree, &request, &cancel);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        fixture.run(root, &["show", "HEAD:clash.txt"]),
        b"reviewed resolution\n"
    );
    assert_eq!(
        fixture
            .run(root, &["show", "-s", "--format=%P", "HEAD"])
            .split(|b| *b == b' ')
            .count(),
        2
    );
    assert!(read(&reopened).operation.is_none());
    assert!(!worktree.git_dir.join("desktop-native-merge").exists());

    fixture.run(
        root,
        &["switch", "-c", "external-completion", initial.as_str()],
    );
    start(&reopened);
    fs::write(&conflict, "external resolution\n").unwrap();
    fixture.run(root, &["add", "clash.txt"]);
    let pending = review_step(&reopened, OperationStep::Continue).unwrap();
    fixture.run(root, &["commit", "-m", "complete outside the app"]);
    let external_tip = read(&reopened).status.head.unwrap();
    assert!(matches!(
        reopened.mutate_local(&worktree, &pending, &cancel),
        LocalOutcome::Refused(_)
    ));
    let refreshed = read(&reopened);
    assert_eq!(refreshed.status.head.as_ref(), Some(&external_tip));
    let interrupted = refreshed.operation.unwrap();
    assert_eq!(interrupted.kind, desktop_core::OperationKind::NativeRecord);
    let outcome = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: refreshed.status,
            action: LocalAction::AcknowledgeOperation(interrupted.records.unwrap()),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert!(read(&reopened).operation.is_none());
    assert_eq!(
        fixture.run(root, &["show", "HEAD:clash.txt"]),
        b"external resolution\n"
    );
}

#[test]
fn native_merge_fast_forward_and_noop_keep_the_reviewed_tip() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, MergeRelation};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["commit", "--allow-empty", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fixture.run(root, &["commit", "--allow-empty", "-m", "topic"]);
    fixture.run(root, &["switch", "main"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    for relation in [MergeRelation::FastForward, MergeRelation::UpToDate] {
        let state = git.inspect(worktree.clone(), &cancel).unwrap();
        let topic = state
            .refs
            .iter()
            .find(|reference| reference.name == "refs/heads/topic")
            .unwrap();
        let review = git
            .review_merge(&worktree, topic, &state.status, &cancel)
            .unwrap();
        assert_eq!(review.relation, relation);
        let outcome = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::Merge(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
        assert_eq!(
            git.status(&worktree, &cancel).unwrap().head.as_ref(),
            Some(&topic.object)
        );
    }
}

#[test]
fn native_operation_acknowledgement_preserves_git_state_before_and_after_ref_update() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, OperationKind};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["commit", "--allow-empty", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fs::write(root.join("incoming.txt"), "topic payload").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "topic"]);
    fixture.run(root, &["switch", "main"]);
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let cancel = CancelToken::default();
    let worktree = reopened.discover(root, &cancel).unwrap();
    for after in [false, true] {
        let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
        let reference = state
            .refs
            .iter()
            .find(|reference| reference.name == "refs/heads/topic")
            .unwrap();
        let initial = state.status.head.clone();
        let final_tip = Some(reference.object.clone());
        let merge = reopened
            .review_merge(&worktree, reference, &state.status, &cancel)
            .unwrap();
        let interrupted = Git::new(
            fixture.executable.clone(),
            Arc::new(InterruptGit {
                command: "merge",
                after,
            }),
        );
        let outcome = interrupted.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::Merge(merge),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
        let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
        let expected_tip = if after { final_tip } else { initial };
        assert_eq!(state.status.head, expected_tip);
        assert_eq!(root.join("incoming.txt").exists(), after);
        let record = state.operation.unwrap();
        assert_eq!(record.kind, OperationKind::NativeRecord);
        let outcome = reopened.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::AcknowledgeOperation(record.records.unwrap()),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
        let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
        assert_eq!(state.status.head, expected_tip);
        assert!(state.operation.is_none());
    }
    assert_eq!(
        fs::read(root.join("incoming.txt")).unwrap(),
        b"topic payload"
    );
}

#[test]
fn native_merge_reviews_binary_and_rename_delete_conflicts() {
    use desktop_core::{
        ConflictSide, DiffError, DiffQuery, GitPath, LocalAction, LocalOutcome, LocalRequest,
        OperationStep,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    fixture.run(root, &["config", "user.name", "Fixture Committer"]);
    fixture.run(root, &["config", "user.email", "committer@example.invalid"]);
    fs::write(root.join("old.txt"), "content for Git rename detection\n").unwrap();
    fs::write(root.join("asset.bin"), b"\0old").unwrap();
    fixture.run(root, &["add", "."]);
    fixture.run(root, &["commit", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fixture.run(root, &["mv", "old.txt", "renamed.txt"]);
    fs::write(root.join("asset.bin"), b"\0theirs").unwrap();
    fixture.run(root, &["commit", "-am", "rename and update binary"]);
    fixture.run(root, &["switch", "main"]);
    fixture.run(root, &["rm", "old.txt"]);
    fs::write(root.join("asset.bin"), b"\0ours").unwrap();
    fixture.run(root, &["commit", "-am", "delete and update binary"]);
    let cancel = CancelToken::default();
    let git = &fixture.git;
    let worktree = git.discover(root, &cancel).unwrap();
    let state = git.inspect(worktree.clone(), &cancel).unwrap();
    let source = state
        .refs
        .iter()
        .find(|reference| reference.name == "refs/heads/topic")
        .unwrap();
    let merge = git
        .review_merge(&worktree, source, &state.status, &cancel)
        .unwrap();
    assert_eq!(merge.overlapping_paths, 2);
    assert!(matches!(
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::Merge(merge),
            },
            &cancel
        ),
        LocalOutcome::Inspect(_)
    ));
    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
    assert_eq!(state.operation.as_ref().unwrap().conflicts, 2);
    let change = |name: &[u8]| {
        state
            .status
            .changes
            .iter()
            .find(|change| change.path.bytes() == name && change.kind == ChangeKind::Conflicted)
            .unwrap()
            .clone()
    };
    let inspect_side = |change, conflict| {
        reopened.diff_review(
            &worktree,
            &DiffQuery::Worktree {
                head: state.status.head.clone(),
                change,
                conflict,
            },
            &cancel,
        )
    };
    let binary = inspect_side(change(b"asset.bin"), ConflictSide::Theirs).unwrap();
    assert!(binary.document.files.iter().any(|file| file.binary));
    let rename = change(b"renamed.txt");
    assert!(matches!(
        inspect_side(rename.clone(), ConflictSide::Ours),
        Err(DiffError::Unavailable(_))
    ));
    assert!(inspect_side(rename, ConflictSide::Theirs).is_ok());

    fs::write(root.join("asset.bin"), b"\0reviewed").unwrap();
    fs::remove_file(root.join("renamed.txt")).unwrap();
    for step in [
        OperationStep::Stage(GitPath::new(b"asset.bin".to_vec())),
        OperationStep::Stage(GitPath::new(b"renamed.txt".to_vec())),
        OperationStep::Continue,
    ] {
        let state = reopened.inspect(worktree.clone(), &cancel).unwrap();
        let review = reopened
            .review_operation_step(
                &worktree,
                &step,
                state.operation.as_ref().unwrap(),
                &state.status,
                &cancel,
            )
            .unwrap();
        let outcome = reopened.mutate_local(
            &worktree,
            &LocalRequest {
                expected: state.status,
                action: LocalAction::ResumeOperation(review),
            },
            &cancel,
        );
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    }
    assert_eq!(
        fixture.run(root, &["show", "HEAD:asset.bin"]),
        b"\0reviewed"
    );
    assert!(!root.join("renamed.txt").exists());
}

#[test]
fn external_rebase_progress_survives_reopen_and_clears_after_external_abort() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, OperationKind, OperationPhase};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    fixture.run(root, &["init", "-b", "main"]);
    let path = root.join("clash.txt");
    fs::write(&path, b"base\n").unwrap();
    fixture.run(root, &["add", "clash.txt"]);
    fixture.run(root, &["commit", "-m", "base"]);
    fixture.run(root, &["switch", "-c", "topic"]);
    fs::write(&path, b"topic\n").unwrap();
    fixture.run(root, &["commit", "-am", "topic"]);
    let topic = fixture.run(root, &["rev-parse", "HEAD"]);
    fixture.run(root, &["switch", "main"]);
    fs::write(&path, b"main\n").unwrap();
    fixture.run(root, &["commit", "-am", "main"]);
    let main = fixture.run(root, &["rev-parse", "HEAD"]);
    fixture.run(root, &["switch", "topic"]);
    let command = fixture
        .command(root)
        .args(["rebase", "main"])
        .output()
        .unwrap();
    assert_eq!(
        command.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&command.stderr)
    );

    let reopened = Git::new(fixture.executable.clone(), Arc::new(NativeProcess));
    let cancel = CancelToken::default();
    let worktree = reopened.discover(root, &cancel).unwrap();
    let read = || reopened.inspect(worktree.clone(), &cancel).unwrap();
    let current = read();
    let operation = current.operation.unwrap();
    assert_eq!(operation.kind, OperationKind::Rebase);
    assert_eq!(operation.phase, OperationPhase::Conflicts);
    assert_eq!(operation.conflicts, 1);
    assert_eq!(operation.progress, Some((1, 1)));
    assert_eq!(
        operation.original_head.unwrap().as_str().as_bytes(),
        topic.trim_ascii_end()
    );
    assert_eq!(
        operation.onto.unwrap().as_str().as_bytes(),
        main.trim_ascii_end()
    );
    let head = current.status.head.clone().unwrap();
    let blocked = reopened.mutate_local(
        &worktree,
        &LocalRequest {
            expected: current.status,
            action: LocalAction::CreateBranch {
                name: "unsafe-during-rebase".into(),
                start: head,
            },
        },
        &cancel,
    );
    assert!(
        matches!(blocked, LocalOutcome::Refused(ref message) if message.contains("Rebase")),
        "{blocked:?}"
    );

    fs::write(&path, b"resolved outside the application\n").unwrap();
    fixture.run(root, &["add", "clash.txt"]);
    let ready = read().operation.unwrap();
    assert_eq!(ready.phase, OperationPhase::AwaitingContinuation);
    assert_eq!(ready.conflicts, 0);
    fixture.run(root, &["rebase", "--abort"]);
    let restored = read();
    assert!(restored.operation.is_none());
    assert_eq!(
        restored.status.head.unwrap().as_str().as_bytes(),
        topic.trim_ascii_end()
    );
    fs::write(
        worktree.git_dir.join("SQUASH_MSG"),
        "older squash message\n",
    )
    .unwrap();
    let uncertain = read().operation.unwrap();
    assert_eq!(uncertain.kind, OperationKind::SquashMerge);
    assert_eq!(uncertain.phase, OperationPhase::Uncertain);
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated HTTPS Git backend with a test CA and disposable refs"]
fn synchronize_over_controlled_https() {
    use desktop_core::{
        CloneRepository, CommandOutput, CommandSpec, LocalAction, LocalOutcome, LocalRequest,
        ProcessError, ProcessExecutor, SyncKind,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct IsolatedTransport {
        config: PathBuf,
        connections: AtomicUsize,
        ssh_config: std::sync::Mutex<Option<PathBuf>>,
    }
    impl ProcessExecutor for IsolatedTransport {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            self.run_with_diagnostics(spec, cancel, &mut |_| {})
        }

        fn run_with_diagnostics(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
            observe: &mut (dyn FnMut(&[u8]) + Send),
        ) -> Result<CommandOutput, ProcessError> {
            let mut environment = spec.environment.clone();
            if let Some(path) = self.ssh_config.lock().unwrap().as_ref()
                && let Some((_, command)) = environment
                    .iter_mut()
                    .find(|(key, _)| key == "GIT_SSH_COMMAND")
            {
                command.push(format!(
                    " -F '{}'",
                    path.to_string_lossy().replace('\\', "/")
                ));
            }
            if environment.iter().any(|(key, value)| {
                key == "GIT_ALLOW_PROTOCOL" && (value == "https" || value == "ssh")
            }) {
                self.connections.fetch_add(1, Ordering::Relaxed);
            }
            environment.extend([
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ("GIT_CONFIG_GLOBAL".into(), self.config.as_os_str().into()),
            ]);
            NativeProcess.run_with_diagnostics(
                &CommandSpec {
                    program: spec.program.clone(),
                    directory: spec.directory.clone(),
                    arguments: spec.arguments.clone(),
                    stdin: spec.stdin.clone(),
                    environment,
                    strip_environment_prefix: spec.strip_environment_prefix,
                    timeout: spec.timeout,
                    output_limit: spec.output_limit,
                    diagnostic_limit: spec.diagnostic_limit,
                    nul_output: spec.nul_output,
                },
                cancel,
                observe,
            )
        }
    }

    let base_url = std::env::var("DESKTOP_TEST_HTTPS_BASE").unwrap();
    assert!(base_url.starts_with("https://127.0.0.1:"));
    let ca = std::env::var("DESKTOP_TEST_HTTPS_CA").unwrap();
    let fixture = Fixture::new();
    let root = fixture.scratch.path().canonicalize().unwrap();
    let config = fixture.scratch.path().join("fixture-config");
    fs::write(&config, "").unwrap();
    let transport = Arc::new(IsolatedTransport {
        config: config.clone(),
        connections: AtomicUsize::new(0),
        ssh_config: std::sync::Mutex::new(None),
    });
    let git = Git::new(fixture.executable.clone(), transport.clone());
    let cancel = CancelToken::tracking_transfer();
    let clone = |name: &str, route: &str, cancel: &CancelToken| {
        let target = root.join(name);
        let request = CloneRepository {
            source: format!("{base_url}/{route}.git").into(),
            destination: target.clone(),
            branch: Some("main".into()),
            download_lfs: false,
            initialize_submodules: false,
        };
        git.clone_repository(&target, &request, cancel)
            .map(|()| target)
    };
    let refused = clone("unknown certificate", "seed", &cancel).unwrap_err();
    assert!(refused.contains("certificate trust"), "{refused}");
    assert!(!root.join("unknown certificate").exists());
    let configure = |key: &str, value: &str| {
        fixture.run(
            &root,
            &["config", "--file", config.to_str().unwrap(), key, value],
        );
    };
    configure("http.sslBackend", "openssl");
    configure("http.sslCAInfo", &ca);
    configure("http.followRedirects", "true");
    if let Some(started) = std::env::var_os("DESKTOP_TEST_HTTPS_TRANSFER_MARKER").map(PathBuf::from)
    {
        let token = CancelToken::tracking_transfer();
        std::thread::scope(|scope| {
            let cloning = scope.spawn(|| clone("cancelled transfer", "slow", &token));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while !started.is_file() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let contacted = started.is_file();
            token.cancel();
            let message = cloning.join().unwrap().unwrap_err();
            assert!(
                contacted,
                "The upload-pack response never started: {message}"
            );
            assert!(message.contains("cancel"), "{message}");
        });
        assert!(!root.join("cancelled transfer").exists());
        assert!(!fs::read_dir(&root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("desktop-native-clone-")
        }));
    }
    let refused = clone("redirected route", "redirect", &cancel).unwrap_err();
    assert!(refused.contains("redirected"), "{refused}");
    assert!(!root.join("redirected route").exists());
    let offline = root.join("offline destination");
    let result = git.clone_repository(
        &offline,
        &CloneRepository {
            source: "https://127.0.0.1:1/unavailable.git".into(),
            destination: offline.clone(),
            branch: Some("main".into()),
            download_lfs: false,
            initialize_submodules: false,
        },
        &cancel,
    );
    assert!(matches!(result, Err(message) if message.contains("could not reach")));
    assert!(!offline.exists());
    let refused = clone("missing credentials", "private", &cancel).unwrap_err();
    assert!(refused.contains("could not authenticate"), "{refused}");
    assert!(!root.join("missing credentials").exists());
    configure(
        "credential.helper",
        "!f() { if test \"$1\" = get; then printf 'username=fixture\\npassword=%s\\n' \"$DESKTOP_TEST_TOKEN\"; fi; }; f",
    );

    let first = clone("online first", "private", &cancel).unwrap();
    let second = clone("online second", "private", &cancel).unwrap();
    let contents = format!(
        "online update {}\n",
        root.file_name().unwrap().to_string_lossy()
    );
    fs::write(first.join("file.txt"), &contents).unwrap();
    fixture.run(&first, &["commit", "-am", "HTTPS update"]);
    let run_sync = |root: &Path, kind| {
        let worktree = git.discover(root, &cancel).unwrap();
        let expected = git.inspect(worktree.clone(), &cancel).unwrap().status;
        let connections = transport.connections.load(Ordering::Relaxed);
        let review = git
            .review_sync(&worktree, kind, None, &expected, &cancel)
            .unwrap();
        assert_eq!(connections, transport.connections.load(Ordering::Relaxed));
        assert!(review.peer.is_online());
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::Synchronize(review),
            },
            &cancel,
        )
    };
    let submit = |root: &Path, kind| {
        let outcome = run_sync(root, kind);
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    };
    submit(&first, SyncKind::Push);
    submit(&second, SyncKind::Fetch);
    assert_ne!(
        fs::read(second.join("file.txt")).unwrap(),
        contents.as_bytes()
    );
    submit(&second, SyncKind::Pull);
    assert_eq!(
        fs::read(second.join("file.txt")).unwrap(),
        contents.as_bytes()
    );
    assert_eq!(
        fixture.run(&first, &["rev-parse", "HEAD"]),
        fixture.run(&second, &["rev-parse", "HEAD"])
    );
    if let Ok(port) = std::env::var("DESKTOP_TEST_PROXY_PORT") {
        let port: u16 = port.parse().unwrap();
        fixture.run(&first, &["config", "http.proxy", "http://127.0.0.1:1"]);
        fixture.run(
            &first,
            &[
                "config",
                "remote.origin.proxy",
                &format!("http://127.0.0.1:{port}"),
            ],
        );
        let denied = run_sync(&first, SyncKind::Fetch);
        assert!(
            matches!(denied, LocalOutcome::Refused(ref message) if message.contains("proxy")),
            "{denied:?}"
        );
        fixture.run(
            &first,
            &[
                "config",
                "remote.origin.proxy",
                &format!("http://fixture@127.0.0.1:{port}"),
            ],
        );
        fixture.run(
            &first,
            &["config", "remote.origin.proxyAuthMethod", "basic"],
        );
        submit(&first, SyncKind::Fetch);
        let marker = std::env::var_os("DESKTOP_TEST_PROXY_MARKER").unwrap();
        assert!(
            Path::new(&marker).exists(),
            "Git bypassed the controlled proxy"
        );
    }
    let helper = fixture.scratch.path().join("fixture-askpass.sh");
    fs::write(&helper, b"#!/bin/sh\ncase \"$1\" in\nUsername*) printf 'fixture\\n';;\nPassword*) printf '%s\\n' \"$DESKTOP_TEST_TOKEN\";;\n*) exit 1;;\nesac\n").unwrap();
    fixture.run(&second, &["config", "credential.helper", ""]);
    fixture.run(
        &second,
        &["config", "core.askPass", helper.to_str().unwrap()],
    );
    fixture.run(
        &second,
        &["config", "desktop-native.credentialHelper", "askpass"],
    );
    let silent = CancelToken::default();
    let tree = git.discover(&second, &silent).unwrap();
    let expected = git.status(&tree, &silent).unwrap();
    let review = git
        .review_sync(&tree, SyncKind::Fetch, None, &expected, &silent)
        .unwrap();
    let refused = git.mutate_local(
        &tree,
        &LocalRequest {
            expected,
            action: LocalAction::Synchronize(review),
        },
        &silent,
    );
    assert!(
        matches!(refused, LocalOutcome::Refused(ref message) if message.contains("authenticate")),
        "{refused:?}"
    );
    submit(&second, SyncKind::Fetch);
    if let Some(payload) = std::env::var_os("DESKTOP_TEST_LFS_ASSET") {
        let target = root.join("clone with LFS");
        git.clone_repository(
            &target,
            &CloneRepository {
                source: format!("{base_url}/lfs.git").into(),
                destination: target.clone(),
                branch: Some("main".into()),
                download_lfs: true,
                initialize_submodules: false,
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(
            fs::read(target.join("asset.bin")).unwrap(),
            fs::read(payload).unwrap()
        );
        let cloned = git.discover(&target, &cancel).unwrap();
        assert!(git.status(&cloned, &cancel).unwrap().changes.is_empty());
        if let Some(marker) = std::env::var_os("DESKTOP_TEST_LFS_UPLOAD").map(PathBuf::from) {
            use desktop_core::LfsSetup;
            let apply = |action, token: &CancelToken| {
                let expected = git.status(&cloned, token).unwrap();
                git.mutate_local(&cloned, &LocalRequest { expected, action }, token)
            };
            let applied = apply(LocalAction::ConfigureLfs(LfsSetup::Hooks), &cancel);
            assert!(matches!(applied, LocalOutcome::Applied(_)), "{applied:?}");
            let contents = format!(
                "LFS upload from {}",
                root.file_name().unwrap().to_string_lossy()
            );
            fs::write(target.join("asset.bin"), &contents).unwrap();
            fixture.run(&target, &["commit", "-am", "Upload Git LFS fixture"]);
            let expected = git.status(&cloned, &cancel).unwrap();
            let review = || {
                git.review_sync(&cloned, SyncKind::Push, None, &expected, &cancel)
                    .unwrap()
            };
            let initial = review().branch.unwrap().remote_tip;
            let start = marker.with_file_name("lfs-transfer-started");
            let condition = marker.with_file_name("stall-lfs");
            let _ = fs::remove_file(&start);
            let _ = fs::remove_file(&marker);
            fs::write(&condition, "").unwrap();
            let stop = CancelToken::tracking_transfer();
            let stopped = std::thread::scope(|scope| {
                let operation = scope.spawn(|| apply(LocalAction::Synchronize(review()), &stop));
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !start.is_file()
                    && !operation.is_finished()
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                stop.cancel();
                operation.join().unwrap()
            });
            fs::remove_file(&condition).unwrap();
            assert!(start.is_file(), "The LFS upload never started: {stopped:?}");
            assert!(matches!(stopped, LocalOutcome::Inspect(_)), "{stopped:?}");
            assert!(!marker.exists());
            assert_eq!(review().branch.unwrap().remote_tip, initial);
            assert_eq!(git.status(&cloned, &cancel).unwrap().head, expected.head);
            let lock = marker.with_file_name("lock-lfs");
            fixture.run(
                &target,
                &[
                    "config",
                    &format!("lfs.{base_url}/lfs.git/info/lfs.locksverify"),
                    "true",
                ],
            );
            fs::write(&lock, "").unwrap();
            let blocked = run_sync(&target, SyncKind::Push);
            fs::remove_file(&lock).unwrap();
            assert!(
                matches!(blocked, LocalOutcome::Inspect(ref message) if message.contains("locked")),
                "{blocked:?}"
            );
            assert_eq!(review().branch.unwrap().remote_tip, initial);
            submit(&target, SyncKind::Push);
            assert_eq!(fs::read(&marker).unwrap(), contents.as_bytes());
        }
    }
    if std::env::var_os("DESKTOP_TEST_SUBMODULES").is_some() {
        let target = root.join("clone with submodule");
        git.clone_repository(
            &target,
            &CloneRepository {
                source: format!("{base_url}/modules.git").into(),
                destination: target.clone(),
                branch: Some("main".into()),
                download_lfs: false,
                initialize_submodules: true,
            },
            &cancel,
        )
        .unwrap();
        assert!(target.join("nested/file.txt").is_file());
        assert_eq!(
            fixture.run(&target, &["rev-parse", "HEAD:nested"]),
            fixture.run(&target.join("nested"), &["rev-parse", "HEAD"])
        );
    }
    if let Ok(source) = std::env::var("DESKTOP_TEST_SSH_URL") {
        assert!(source.starts_with("ssh://fixture@127.0.0.1:"));
        for case in ["unknown", "changed", "trusted"] {
            let config =
                std::env::var_os(format!("DESKTOP_TEST_SSH_{}", case.to_ascii_uppercase()))
                    .unwrap();
            *transport.ssh_config.lock().unwrap() = Some(config.into());
            let target = root.join(format!("{case} ssh host"));
            let result = git.clone_repository(
                &target,
                &CloneRepository {
                    source: source.clone().into(),
                    destination: target.clone(),
                    branch: Some("main".into()),
                    download_lfs: false,
                    initialize_submodules: false,
                },
                &cancel,
            );
            if case == "trusted" {
                result.unwrap();
                submit(&target, SyncKind::Fetch);
                assert!(target.join("file.txt").is_file());
                if let Some(host_key) = std::env::var_os("DESKTOP_TEST_SSH_HOST_KEY") {
                    let tree = git.discover(&target, &cancel).unwrap();
                    let expected = git.status(&tree, &cancel).unwrap();
                    let key = fs::read_to_string(host_key).unwrap();
                    let review = git
                        .review_ssh_host(&tree, "origin", false, &key, &expected, &cancel)
                        .unwrap();
                    assert!(review.fingerprint.starts_with("SHA256:"));
                    let outcome = git.mutate_local(
                        &tree,
                        &LocalRequest {
                            expected,
                            action: LocalAction::TrustSshHost(review),
                        },
                        &cancel,
                    );
                    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
                    *transport.ssh_config.lock().unwrap() =
                        Some(std::env::var_os("DESKTOP_TEST_SSH_UNKNOWN").unwrap().into());
                    submit(&target, SyncKind::Fetch);
                }
            } else {
                let message = result.unwrap_err();
                assert!(message.contains("host key"), "{case}: {message}");
                assert!(!target.exists());
            }
        }
    }
}

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let executable = resolve_git(None, scratch.path()).unwrap().path;
        let git = Git::new(executable.clone(), Arc::new(NativeProcess));
        assert!(git.verify().is_ok());
        Self {
            scratch,
            executable,
            git,
        }
    }

    fn command(&self, directory: &Path) -> Command {
        let mut command = Command::new(&self.executable);
        command.current_dir(directory);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(key);
            }
        }
        let home = self.scratch.path().join("config-home");
        fs::create_dir_all(&home).unwrap();
        command
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Fixture Author",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.hooksPath=fixture-no-hooks",
            ]);
        command
    }

    fn run(&self, directory: &Path, args: &[&str]) -> Vec<u8> {
        let output = self.command(directory).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "fixture Git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }
}

#[test]
fn remote_inventory_reviews_configuration_without_contacting_remotes() {
    use desktop_core::{CommandOutput, CommandSpec, ProcessError, ProcessExecutor};
    struct IsolatedRead(PathBuf);
    impl ProcessExecutor for IsolatedRead {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            assert!(
                spec.arguments
                    .iter()
                    .all(|arg| !matches!(arg.to_str(), Some("fetch" | "push" | "ls-remote")))
            );
            let mut environment = spec.environment.clone();
            environment.extend([
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ("GIT_CONFIG_GLOBAL".into(), self.0.as_os_str().into()),
            ]);
            NativeProcess.run(
                &CommandSpec {
                    program: spec.program.clone(),
                    directory: spec.directory.clone(),
                    arguments: spec.arguments.clone(),
                    stdin: spec.stdin.clone(),
                    environment,
                    strip_environment_prefix: spec.strip_environment_prefix,
                    timeout: spec.timeout,
                    output_limit: spec.output_limit,
                    diagnostic_limit: spec.diagnostic_limit,
                    nul_output: spec.nul_output,
                },
                cancel,
            )
        }
    }
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("remote review");
    let global = fixture.scratch.path().join("remote-global.config");
    fs::create_dir(&root).unwrap();
    fs::write(&global, b"").unwrap();
    let git = Git::new(
        fixture.executable.clone(),
        Arc::new(IsolatedRead(global.clone())),
    );
    let cancel = CancelToken::default();
    fixture.run(&root, &["init", "-b", "main"]);
    fixture.run(&root, &["commit", "--allow-empty", "-m", "Initial"]);
    let worktree = git.discover(&root, &cancel).unwrap();
    let initial = git.remote_inventory(&worktree, &cancel).unwrap();
    assert!(initial.remotes.is_empty());
    assert!(initial.upstream.is_none());

    fs::write(
        &global,
        b"[remote \"included\"]\n\turl = /local/release.git\n",
    )
    .unwrap();
    for (key, value) in [
        (
            "remote.origin.url",
            "https://fixture-user:fixture-password@example.invalid/team/work.git?query-placeholder#fragment-placeholder",
        ),
        (
            "remote.origin.url",
            "ssh://fixture-user@[::1]:2222/mirror.git",
        ),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        (
            "remote.origin.pushurl",
            "fixture-user@write.example.invalid:team/work.git",
        ),
        ("remote.origin.pushurl", "R:/offline fixture/bare.git"),
        ("remote.helper.url", "ext::placeholder-helper"),
        (
            "remote.malformed.url",
            "fixture-user:misplaced-password@example.invalid:team/work",
        ),
        (
            "remote.malformed.url",
            "https://buried-password\\@example.invalid/repository",
        ),
        (
            "remote.multiline.url",
            "https://example.invalid/path\nprivate-continuation",
        ),
        (
            "remote.fetch-only.fetch",
            "+refs/heads/*:refs/remotes/fetch-only/*",
        ),
        ("remote.clear.url", "https://discarded.example.invalid/old"),
        ("remote.clear.url", ""),
        ("url.https://rewrite.example.invalid/.insteadof", "example:"),
    ] {
        fixture.run(&root, &["config", "--local", "--add", key, value]);
    }
    fixture.run(&root, &["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
    fixture.run(
        &root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    fixture.run(&root, &["branch", "--set-upstream-to", "origin/trunk"]);
    fixture.run(&root, &["commit", "--allow-empty", "-m", "Ahead"]);
    let config = fs::read(root.join(".git/config")).unwrap();
    let refs = fixture.run(&root, &["show-ref"]);
    let status = fixture.run(&root, &["status", "--porcelain=v2", "--branch"]);
    let review = git.remote_inventory(&worktree, &cancel).unwrap();
    assert!(review.has_rewrites);
    assert_eq!(review.branch.as_deref(), Some("main"));
    assert_eq!(review.upstream.as_deref(), Some("origin/trunk"));
    assert_eq!(review.divergence, Some((1, 0)));
    let names: Vec<_> = review
        .remotes
        .iter()
        .map(|remote| remote.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "clear",
            "fetch-only",
            "helper",
            "included",
            "malformed",
            "multiline",
            "origin"
        ]
    );
    let origin = review
        .remotes
        .iter()
        .find(|remote| remote.name == "origin")
        .unwrap();
    assert_eq!(
        origin.fetch_urls,
        [
            "https://example.invalid/team/work.git",
            "ssh://[::1]:2222/mirror.git"
        ]
    );
    assert_eq!(
        origin.push_urls,
        [
            "write.example.invalid:team/work.git",
            "R:/offline fixture/bare.git"
        ]
    );
    assert_eq!(origin.default_branch.as_deref(), Some("trunk"));
    assert_eq!(review.remotes[3].fetch_urls, ["/local/release.git"]);
    assert!(review.remotes[0].fetch_urls.is_empty());
    let displayed = format!("{review:?}");
    for secret in [
        "fixture-user",
        "fixture-password",
        "misplaced-password",
        "buried-password",
        "query-placeholder",
        "fragment-placeholder",
        "private-continuation",
        "placeholder-helper",
        "discarded.example.invalid",
        "rewrite.example.invalid",
    ] {
        assert!(
            !displayed.contains(secret),
            "unexpected raw remote configuration"
        );
    }
    assert_eq!(fs::read(root.join(".git/config")).unwrap(), config);
    assert_eq!(fixture.run(&root, &["show-ref"]), refs);
    assert_eq!(
        fixture.run(&root, &["status", "--porcelain=v2", "--branch"]),
        status
    );
    fixture.run(&root, &["update-ref", "-d", "refs/remotes/origin/trunk"]);
    let missing = git.remote_inventory(&worktree, &cancel).unwrap();
    assert_eq!(missing.upstream.as_deref(), Some("origin/trunk"));
    assert_eq!(missing.divergence, None);
    assert!(
        missing
            .remotes
            .iter()
            .all(|remote| remote.default_branch.is_none())
    );
}

#[test]
fn remote_ref_lifecycle_preserves_local_branches_and_rejects_stale_deletion() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, RemoteRefEdit, SyncKind};
    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    let bare = root.join("peer");
    let client = root.join("client");
    fs::create_dir(&bare).unwrap();
    fs::create_dir(&client).unwrap();
    fixture.run(&bare, &["init", "--bare", "-b", "main"]);
    fixture.run(&client, &["init", "-b", "main"]);
    fixture.run(&client, &["config", "core.hooksPath", "fixture-no-hooks"]);
    fixture.run(&client, &["commit", "--allow-empty", "-m", "Base"]);
    fixture.run(
        &client,
        &["remote", "add", "shared", bare.to_str().unwrap()],
    );
    fixture.run(&client, &["push", "--set-upstream", "shared", "main"]);
    fixture.run(&bare, &["branch", "topic", "main"]);
    fixture.run(&client, &["fetch", "shared"]);
    fixture.run(&client, &["remote", "set-head", "shared", "main"]);
    let git = &fixture.git;
    let cancel = CancelToken::default();
    let worktree = git.discover(&client, &cancel).unwrap();
    let inspect = || git.inspect(worktree.clone(), &cancel).unwrap();
    let get = |name: &str| {
        inspect()
            .refs
            .into_iter()
            .find(|reference| reference.name == name)
            .unwrap()
    };
    let apply = |action| {
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: git.status(&worktree, &cancel).unwrap(),
                action,
            },
            &cancel,
        )
    };
    let applied = |result| assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    let tracking = || get("refs/remotes/shared/topic");
    applied(apply(LocalAction::CheckoutTracking(tracking())));
    assert_eq!(
        git.status(&worktree, &cancel).unwrap().upstream.as_deref(),
        Some("shared/topic")
    );
    fixture.run(&client, &["switch", "main"]);
    applied(apply(LocalAction::SetUpstream(tracking())));
    assert_eq!(
        git.status(&worktree, &cancel).unwrap().upstream.as_deref(),
        Some("shared/topic")
    );
    fixture.run(
        &client,
        &["branch", "--set-upstream-to=shared/main", "main"],
    );
    fixture.run(&client, &["tag", "-a", "-m", "Release", "release"]);
    let review = |edit| {
        git.review_remote_ref(
            &worktree,
            edit,
            &git.status(&worktree, &cancel).unwrap(),
            &cancel,
        )
        .unwrap()
    };
    let tag = get("refs/tags/release");
    let tag_review = review(RemoteRefEdit::PublishTag {
        tag,
        remote: Some("shared".into()),
    });
    let push = git
        .review_sync(
            &worktree,
            SyncKind::Push,
            Some("shared"),
            &git.status(&worktree, &cancel).unwrap(),
            &cancel,
        )
        .unwrap();
    assert!(git.has_unpushed_tags(&worktree, &push, &cancel).unwrap());
    applied(apply(LocalAction::ChangeRemoteRef(tag_review)));
    assert_eq!(
        fixture.run(&client, &["rev-parse", "refs/tags/release"]),
        fixture.run(&bare, &["rev-parse", "refs/tags/release"])
    );
    let old = review(RemoteRefEdit::DeleteBranch(tracking()));
    fixture.run(&client, &["commit", "--allow-empty", "-m", "Move"]);
    fixture.run(&client, &["push", "shared", "main"]);
    fixture.run(&bare, &["branch", "--force", "topic", "main"]);
    let refused = apply(LocalAction::ChangeRemoteRef(old));
    assert!(matches!(refused, LocalOutcome::Inspect(message) if message.contains("moved")));
    fixture.run(&client, &["fetch", "shared"]);
    applied(apply(LocalAction::ChangeRemoteRef(review(
        RemoteRefEdit::DeleteBranch(tracking()),
    ))));
    assert!(
        fixture
            .run(&bare, &["for-each-ref", "refs/heads/topic"])
            .is_empty()
    );
    assert!(get("refs/heads/topic").name.ends_with("/topic"));
    assert!(tracking().name.ends_with("/topic"));
    let expected = git.status(&worktree, &cancel).unwrap();
    let prune = git
        .review_sync(
            &worktree,
            SyncKind::FetchPrune,
            Some("shared"),
            &expected,
            &cancel,
        )
        .unwrap();
    applied(apply(LocalAction::Synchronize(prune)));
    assert!(
        inspect()
            .refs
            .iter()
            .all(|reference| reference.name != "refs/remotes/shared/topic")
    );
    assert!(get("refs/remotes/shared/HEAD").symbolic_target.is_some());
    assert!(get("refs/heads/topic").name.ends_with("/topic"));
    let alternate = root.join("alternate");
    fs::create_dir(&alternate).unwrap();
    fixture.run(&alternate, &["init", "--bare", "-b", "main"]);
    fixture.run(
        &client,
        &["remote", "add", "alternate", alternate.to_str().unwrap()],
    );
    let expected = git.status(&worktree, &cancel).unwrap();
    let push = git
        .review_sync(
            &worktree,
            SyncKind::PushTo,
            Some("alternate"),
            &expected,
            &cancel,
        )
        .unwrap();
    applied(apply(LocalAction::Synchronize(push)));
    assert_eq!(
        fixture.run(&alternate, &["rev-parse", "refs/heads/main"]),
        fixture.run(&client, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git.status(&worktree, &cancel).unwrap().upstream.as_deref(),
        Some("shared/main")
    );
}

#[test]
fn remote_edits_preserve_other_endpoints_and_refuse_stale_reviews() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest, RemoteEdit};

    let fixture = Fixture::new();
    let root = fixture.scratch.path();
    let client = root.join("client");
    let fetch = root.join("fetch peer");
    let push = root.join("push peer");
    let other = root.join("other peer");
    for path in [&client, &fetch, &push, &other] {
        fs::create_dir(path).unwrap();
        if path == &client {
            fixture.run(path, &["init", "-b", "main"]);
        } else {
            fixture.run(path, &["init", "--bare", "-b", "main"]);
        }
    }
    fixture.run(&client, &["commit", "--allow-empty", "-m", "Initial"]);
    let initial = fixture.run(&client, &["rev-parse", "HEAD"]);
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&client, &cancel).unwrap();
    let review = |edit| {
        let expected = fixture
            .git
            .inspect(worktree.clone(), &cancel)
            .unwrap()
            .status;
        let edit = fixture
            .git
            .review_remote_edit(&worktree, edit, &expected, &cancel)
            .unwrap();
        LocalRequest {
            expected,
            action: LocalAction::EditRemote(edit),
        }
    };
    let submit = |request| fixture.git.mutate_local(&worktree, &request, &cancel);
    let apply = |edit| {
        let result = submit(review(edit));
        assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    };
    apply(RemoteEdit::Add {
        name: "one".into(),
        peer: fetch.clone(),
    });
    apply(RemoteEdit::Add {
        name: "two".into(),
        peer: other.clone(),
    });
    apply(RemoteEdit::SetPush {
        name: "one".into(),
        peer: push.clone(),
    });
    apply(RemoteEdit::SetPush {
        name: "two".into(),
        peer: fetch.clone(),
    });
    apply(RemoteEdit::SetFetch {
        name: "one".into(),
        peer: other.clone(),
    });
    apply(RemoteEdit::AppendUrl {
        name: "one".into(),
        push: false,
        peer: fetch.clone(),
    });
    apply(RemoteEdit::AppendUrl {
        name: "one".into(),
        push: true,
        peer: other.clone(),
    });
    let expected = fixture.git.status(&worktree, &cancel).unwrap();
    let peer = fixture
        .git
        .review_sync(
            &worktree,
            desktop_core::SyncKind::Fetch,
            Some("one"),
            &expected,
            &cancel,
        )
        .unwrap()
        .peer;
    assert_eq!(
        peer,
        desktop_core::RemoteEndpoint::Disk(other.canonicalize().unwrap())
    );
    assert!(
        fixture
            .git
            .review_sync(
                &worktree,
                desktop_core::SyncKind::PushTo,
                Some("one"),
                &expected,
                &cancel
            )
            .is_err()
    );
    apply(RemoteEdit::RemoveUrl {
        name: "one".into(),
        push: true,
        index: 1,
    });
    apply(RemoteEdit::RemoveUrl {
        name: "one".into(),
        push: false,
        index: 1,
    });
    let resolved = url::Url::from_file_path(&other).unwrap();
    fixture.run(
        &client,
        &[
            "config",
            &format!("url.{resolved}.insteadOf"),
            "fixture-alias::",
        ],
    );
    fixture.run(&client, &["config", "remote.one.url", "fixture-alias::"]);
    let peer = fixture
        .git
        .review_sync(
            &worktree,
            desktop_core::SyncKind::Fetch,
            Some("one"),
            &expected,
            &cancel,
        )
        .unwrap()
        .peer;
    assert_eq!(
        peer,
        desktop_core::RemoteEndpoint::Disk(other.canonicalize().unwrap())
    );
    apply(RemoteEdit::SetFetch {
        name: "one".into(),
        peer: other.clone(),
    });
    let two_fetch = fixture.run(&client, &["remote", "get-url", "two"]);
    let two_push = fixture.run(&client, &["remote", "get-url", "--push", "two"]);
    let one_push = fixture.run(&client, &["remote", "get-url", "--push", "one"]);
    fixture.run(&client, &["update-ref", "refs/remotes/one/main", "HEAD"]);
    fixture.run(&client, &["branch", "--set-upstream-to=one/main", "main"]);
    let rename = || RemoteEdit::Rename {
        name: "one".into(),
        new_name: "renamed".into(),
    };
    let stale = review(rename());
    fixture.run(
        &client,
        &["config", "--local", "branch.main.description", "changed"],
    );
    assert!(matches!(submit(stale), LocalOutcome::Refused(_)));
    apply(rename());
    assert_eq!(
        fixture.run(&client, &["rev-parse", "refs/remotes/renamed/main"]),
        initial
    );
    assert_eq!(
        fixture.run(&client, &["config", "branch.main.remote"]),
        b"renamed\n"
    );
    assert_eq!(
        fixture.run(&client, &["remote", "get-url", "--push", "renamed"]),
        one_push
    );
    apply(RemoteEdit::Remove {
        name: "renamed".into(),
    });
    assert_eq!(fixture.run(&client, &["remote"]), b"two\n");
    assert_eq!(
        fixture.run(&client, &["remote", "get-url", "two"]),
        two_fetch
    );
    assert_eq!(
        fixture.run(&client, &["remote", "get-url", "--push", "two"]),
        two_push
    );
    assert_eq!(fixture.run(&client, &["for-each-ref", "refs/remotes"]), b"");
    assert_eq!(fixture.run(&client, &["rev-parse", "HEAD"]), initial);
    for peer in [fetch, push, other] {
        assert_eq!(fixture.run(&peer, &["for-each-ref"]), b"");
    }
}

#[test]
fn synchronize_two_clients_with_a_guarded_local_remote() {
    use desktop_core::{
        CommandOutput, CommandSpec, LocalAction, LocalOutcome, LocalRequest, ProcessError,
        ProcessExecutor, SyncKind,
    };
    struct LoseDeliveredPush(String);
    impl ProcessExecutor for LoseDeliveredPush {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            if !spec.arguments.iter().any(|arg| arg == "push") {
                return NativeProcess.run(spec, cancel);
            }
            let mut arguments = vec!["-c".into(), self.0.clone().into()];
            arguments.extend(spec.arguments.iter().cloned());
            let output = NativeProcess.run(
                &CommandSpec {
                    program: spec.program.clone(),
                    directory: spec.directory.clone(),
                    arguments,
                    stdin: spec.stdin.clone(),
                    environment: spec.environment.clone(),
                    strip_environment_prefix: spec.strip_environment_prefix,
                    timeout: spec.timeout,
                    output_limit: spec.output_limit,
                    diagnostic_limit: spec.diagnostic_limit,
                    nul_output: spec.nul_output,
                },
                cancel,
            )?;
            if output.status.success() {
                return Err(std::io::Error::other("fixture lost the delivered push result").into());
            }
            Ok(output)
        }
    }
    let fixture = Fixture::new();
    let base = fixture.scratch.path();
    let origin = base.join("bare origin");
    let first = base.join("first client");
    let second = base.join("second client");
    fs::create_dir(&origin).unwrap();
    fs::create_dir(&first).unwrap();
    fixture.run(&origin, &["init", "--bare", "-b", "main"]);
    fixture.run(&first, &["init", "-b", "main"]);
    fs::write(first.join("file.txt"), b"base\n").unwrap();
    fixture.run(&first, &["add", "--", "file.txt"]);
    fixture.run(&first, &["commit", "-m", "Initial"]);
    fixture.run(
        &first,
        &[
            "remote",
            "add",
            "upstream-fixture",
            origin.to_str().unwrap(),
        ],
    );
    fixture.run(
        &first,
        &["push", "--set-upstream", "upstream-fixture", "main"],
    );
    #[cfg(not(windows))]
    fixture.run(
        base,
        &[
            "clone",
            "--no-local",
            origin.to_str().unwrap(),
            second.to_str().unwrap(),
        ],
    );
    #[cfg(windows)]
    {
        let target = base.canonicalize().unwrap().join("second client");
        fixture
            .git
            .clone_repository(
                &target,
                &desktop_core::CloneRepository {
                    source: origin.clone(),
                    destination: target.clone(),
                    branch: Some("main".into()),
                    download_lfs: false,
                    initialize_submodules: false,
                },
                &CancelToken::default(),
            )
            .unwrap();
    }
    for directory in [&first, &second] {
        fixture.run(
            directory,
            &["config", "--local", "user.name", "Sync fixture"],
        );
        fixture.run(
            directory,
            &["config", "--local", "user.email", "sync@example.invalid"],
        );
        fixture.run(directory, &["config", "--local", "core.autocrlf", "false"]);
        fixture.run(
            directory,
            &["config", "--local", "core.hooksPath", "fixture-no-hooks"],
        );
    }
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&first, &cancel).unwrap();
    let inspect = || {
        fixture
            .git
            .inspect(worktree.clone(), &cancel)
            .unwrap()
            .status
    };
    let request = |kind| {
        let expected = inspect();
        let review = fixture
            .git
            .review_sync(&worktree, kind, None, &expected, &cancel)
            .unwrap();
        LocalRequest {
            expected,
            action: LocalAction::Synchronize(review),
        }
    };
    let submit = |request| fixture.git.mutate_local(&worktree, &request, &cancel);
    let applied = |result| assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    let first_tip = inspect().head.unwrap();
    fs::write(second.join("file.txt"), b"second update\n").unwrap();
    fixture.run(&second, &["commit", "-am", "Second update"]);
    fixture.run(&second, &["push", "origin", "main"]);
    // The toolbar takes its "Last fetched" time from this file.
    let fetch_head = worktree.git_dir.join("FETCH_HEAD");
    assert!(!fetch_head.exists());
    applied(submit(request(SyncKind::Fetch)));
    let fetched = inspect();
    assert_eq!(fetched.head.as_ref(), Some(&first_tip));
    assert_eq!(fetched.divergence, Some((0, 1)));
    assert!(fs::metadata(&fetch_head).unwrap().len() > 0);
    assert_eq!(fs::read(first.join("file.txt")).unwrap(), b"base\n");

    fixture.run(&first, &["config", "--local", "pull.rebase", "true"]);
    let pull = request(SyncKind::Pull);
    assert!(matches!(&pull.action, LocalAction::Synchronize(review)
        if review.pull_strategy == Some(desktop_core::PullStrategy::Rebase)));
    applied(submit(pull));
    fixture.run(&first, &["config", "--local", "pull.rebase", "false"]);
    assert_eq!(inspect().divergence, Some((0, 0)));
    assert_eq!(
        fs::read(first.join("file.txt")).unwrap(),
        b"second update\n"
    );

    fs::write(first.join("file.txt"), b"first update\n").unwrap();
    fixture.run(&first, &["commit", "-am", "First update"]);
    let ready = request(SyncKind::Push);
    let second_origin = base.join("unreviewed destination");
    fs::create_dir(&second_origin).unwrap();
    fixture.run(&second_origin, &["init", "--bare", "-b", "main"]);
    fixture.run(
        &first,
        &[
            "config",
            "--local",
            "remote.upstream-fixture.pushurl",
            second_origin.to_str().unwrap(),
        ],
    );
    let stale = submit(ready);
    assert!(matches!(stale, LocalOutcome::Refused(_)), "{stale:?}");
    assert!(
        fixture
            .run(&second_origin, &["for-each-ref", "refs/heads"])
            .is_empty()
    );
    fixture.run(
        &first,
        &[
            "config",
            "--local",
            "--unset",
            "remote.upstream-fixture.pushurl",
        ],
    );
    let hook = first.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fixture.run(
        &first,
        &["config", "--local", "core.hooksPath", ".git/hooks"],
    );
    fs::write(
        &hook,
        b"#!/bin/sh\nprintf 'the fixture rejected this push\\n' >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let remote_before_hook = fixture.run(&origin, &["rev-parse", "refs/heads/main"]);
    let blocked = submit(request(SyncKind::Push));
    assert!(
        matches!(blocked, LocalOutcome::Inspect(message) if message.contains("destination is unchanged"))
    );
    assert_eq!(
        fixture.run(&origin, &["rev-parse", "refs/heads/main"]),
        remote_before_hook
    );
    fs::remove_file(hook).unwrap();
    fixture.run(
        &first,
        &["config", "--local", "core.hooksPath", "fixture-no-hooks"],
    );
    let rewritten = format!(
        "url.{}.insteadOf={}",
        second_origin.display(),
        origin.display()
    );
    let interrupted = Git::new(
        fixture.executable.clone(),
        Arc::new(LoseDeliveredPush(rewritten)),
    );
    let delivered = interrupted.mutate_local(&worktree, &request(SyncKind::Push), &cancel);
    assert!(
        matches!(delivered, LocalOutcome::Applied(message) if message.contains("result was unavailable"))
    );
    assert_eq!(inspect().divergence, Some((0, 0)));
    assert!(
        fixture
            .run(&second_origin, &["for-each-ref", "refs/heads"])
            .is_empty()
    );
    let pushed = fixture.run(&origin, &["rev-parse", "refs/heads/main"]);
    assert_eq!(fixture.run(&first, &["rev-parse", "HEAD"]), pushed);

    fixture.run(&second, &["pull", "--ff-only"]);
    fs::write(second.join("second.txt"), b"new remote file\n").unwrap();
    fixture.run(&second, &["add", "--", "second.txt"]);
    fixture.run(&second, &["commit", "-m", "Remote change"]);
    fixture.run(&second, &["push", "origin", "main"]);
    fs::write(first.join("file.txt"), b"independent local change\n").unwrap();
    fixture.run(&first, &["commit", "-am", "Local divergent change"]);
    let before = fixture.run(&first, &["rev-parse", "HEAD"]);
    let remote_before = fixture.run(&origin, &["rev-parse", "refs/heads/main"]);
    let rejected = submit(request(SyncKind::Push));
    assert!(
        matches!(rejected, LocalOutcome::Inspect(ref message) if message.contains("rejected")),
        "{rejected:?}"
    );
    fixture.run(&first, &["config", "pull.ff", "only"]);
    let refused = submit(request(SyncKind::Pull));
    assert!(
        matches!(refused, LocalOutcome::Inspect(ref message) if message.contains("diverged")),
        "{refused:?}"
    );
    assert_eq!(inspect().divergence, Some((1, 1)));
    assert_eq!(fixture.run(&first, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        fixture.run(&origin, &["rev-parse", "refs/heads/main"]),
        remote_before
    );
    assert_eq!(
        fs::read(first.join("file.txt")).unwrap(),
        b"independent local change\n"
    );

    fixture.run(&first, &["switch", "-c", "publish-fixture"]);
    applied(submit(request(SyncKind::Push)));
    assert_eq!(
        inspect().upstream.as_deref(),
        Some("upstream-fixture/publish-fixture")
    );
    assert_eq!(inspect().divergence, Some((0, 0)));
    assert_eq!(
        fixture.run(&origin, &["rev-parse", "refs/heads/publish-fixture"]),
        before
    );
    assert_eq!(
        fixture.run(&origin, &["rev-parse", "refs/heads/main"]),
        remote_before
    );

    fixture.run(
        &first,
        &[
            "switch",
            "-c",
            "lfs-fixture",
            "--track",
            "upstream-fixture/main",
        ],
    );
    let before_lfs = fixture.run(&first, &["rev-parse", "HEAD"]);
    fs::write(second.join(".gitattributes"), b"large.txt filter=lfs\n").unwrap();
    fs::write(second.join("large.txt"), b"fixture pointer\n").unwrap();
    fixture.run(&second, &["add", "--", ".gitattributes", "large.txt"]);
    fixture.run(&second, &["commit", "-m", "LFS fixture"]);
    fixture.run(&second, &["push", "origin", "main"]);
    let lfs = submit(request(SyncKind::Pull));
    assert!(
        matches!(lfs, LocalOutcome::Inspect(ref message) if message.contains("Git LFS")),
        "{lfs:?}"
    );
    assert_eq!(fixture.run(&first, &["rev-parse", "HEAD"]), before_lfs);
    assert!(!first.join("large.txt").exists());
}

#[cfg(windows)]
#[test]
fn local_clone_preserves_a_concurrent_destination_and_cleans_cancelled_preparation() {
    use desktop_core::{
        CloneRepository, CommandOutput, CommandSpec, ProcessError, ProcessExecutor,
    };
    struct InterruptClone(Option<PathBuf>);
    impl ProcessExecutor for InterruptClone {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            let output = NativeProcess.run(spec, cancel)?;
            if output.status.success() && spec.arguments.iter().any(|arg| arg == "clone") {
                if let Some(path) = self.0.as_ref() {
                    fs::create_dir(path)?;
                    fs::write(path.join("sentinel.txt"), b"owned by another writer")?;
                } else {
                    cancel.cancel();
                }
            }
            Ok(output)
        }
    }
    let fixture = Fixture::new();
    let base = fixture.scratch.path().canonicalize().unwrap();
    let bare = base.join("empty source");
    fs::create_dir(&bare).unwrap();
    fixture.run(&bare, &["init", "--bare", "-b", "main"]);
    let clone_at = |name| CloneRepository {
        source: bare.clone(),
        destination: base.join(name),
        branch: None,
        download_lfs: false,
        initialize_submodules: false,
    };
    let occupied = clone_at("concurrent destination");
    let collision = Git::new(
        fixture.executable.clone(),
        Arc::new(InterruptClone(Some(occupied.destination.clone()))),
    );
    let result =
        collision.clone_repository(&occupied.destination, &occupied, &CancelToken::default());
    assert!(matches!(result, Err(message) if message.contains("without replacing")));
    assert_eq!(
        fs::read(occupied.destination.join("sentinel.txt")).unwrap(),
        b"owned by another writer"
    );
    let result =
        fixture
            .git
            .clone_repository(&occupied.destination, &occupied, &CancelToken::default());
    assert!(matches!(result, Err(message) if message.contains("existing path")));
    let cancelled = clone_at("cancelled clone");
    let cancel = CancelToken::default();
    cancel.cancel();
    assert!(
        fixture
            .git
            .clone_repository(&cancelled.destination, &cancelled, &cancel)
            .is_err()
    );
    let interrupted = Git::new(fixture.executable.clone(), Arc::new(InterruptClone(None)));
    assert!(
        interrupted
            .clone_repository(&cancelled.destination, &cancelled, &CancelToken::default())
            .is_err()
    );
    assert!(!cancelled.destination.exists());
    assert!(fs::read_dir(&base).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("desktop-native-clone-")
    }));
    let retry =
        fixture
            .git
            .clone_repository(&cancelled.destination, &cancelled, &CancelToken::default());
    assert!(retry.is_ok(), "{retry:?}");
    let worktree = fixture
        .git
        .discover(&cancelled.destination, &CancelToken::default())
        .unwrap();
    assert!(
        fixture
            .git
            .inspect(worktree, &CancelToken::default())
            .unwrap()
            .status
            .head
            .is_none()
    );
}

#[test]
fn local_commit_preserves_staged_bytes_and_rechecks_partial_content() {
    use desktop_core::{
        CommitIntent, ConflictSide, DiffQuery, LocalAction, LocalOutcome, LocalRequest,
        PartialSelection,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("local writes");
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", "Local Author"),
        ("user.email", "local@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", ".git/hooks"),
    ] {
        fixture.run(&root, &["config", "--local", key, value]);
    }
    let token = CancelToken::default();
    let worktree = fixture.git.discover(&root, &token).unwrap();
    let inspect = || {
        fixture
            .git
            .inspect(worktree.clone(), &token)
            .unwrap()
            .status
    };
    let request = |expected, whole: Vec<_>, partial: Vec<PartialSelection>, sign_off| {
        let basis = fixture
            .git
            .capture_commit(&worktree, &expected, &whole, &token)
            .ok();
        LocalRequest {
            expected,
            action: LocalAction::Commit(CommitIntent {
                attribution: None,
                summary: "Local work".into(),
                body: "Description\n\nSecond paragraph".into(),
                coauthors: vec![desktop_core::Coauthor {
                    name: "Other Author".into(),
                    email: "other@example.invalid".into(),
                }],
                sign_off,
                amend: false,
                allow_empty: false,
                selection: desktop_core::CommitSelection::Working {
                    whole,
                    partial,
                    basis,
                    index: desktop_core::WorkingIndex::Clean,
                },
            }),
        }
    };
    let commit = |expected, whole, partial, sign_off| {
        fixture.git.mutate_local(
            &worktree,
            &request(expected, whole, partial, sign_off),
            &token,
        )
    };
    let before = b"first\nold one\nkeep\nold two\nlast\n";
    let path = root.join("file name.txt");
    let second = root.join("second file.txt");
    fs::write(&path, before).unwrap();
    fs::write(&second, before).unwrap();
    let status = inspect();
    let mut invalid = request(status.clone(), status.changes.clone(), Vec::new(), false);
    let LocalAction::Commit(intent) = &mut invalid.action else {
        unreachable!()
    };
    intent.summary = "   ".into();
    let result = fixture.git.mutate_local(&worktree, &invalid, &token);
    assert!(matches!(result, LocalOutcome::Refused(message) if message.contains("summary")));
    assert_eq!(inspect(), status);
    assert!(!root.join(".git/index").exists());
    let outcome = commit(status.clone(), status.changes, Vec::new(), true);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    let first = inspect();
    assert!(first.changes.is_empty());
    let message = fixture.run(&root, &["show", "-s", "--format=%B"]);
    let message = String::from_utf8(message).unwrap();
    assert!(message.contains(
        "Description\n\nSecond paragraph\n\nCo-authored-by: Other Author <other@example.invalid>"
    ));
    assert!(message.contains("Signed-off-by: Local Author <local@example.invalid>"));

    fs::write(&path, b"first\nnew one\nkeep\nold two\nlast\n").unwrap();
    fixture.run(&root, &["add", "--", "file name.txt"]);
    let modified = b"first\nnew one\nkeep\nnew two\nlast\n";
    fs::write(&path, modified).unwrap();
    fs::write(root.join("other.txt"), b"untracked").unwrap();
    let status = inspect();
    let saved = fs::read(root.join(".git/index")).unwrap();
    let other = status
        .changes
        .iter()
        .find(|change| change.kind == ChangeKind::Untracked)
        .unwrap()
        .clone();
    let outcome = commit(status.clone(), vec![other], Vec::new(), false);
    assert!(
        matches!(outcome, LocalOutcome::Refused(message) if message.contains("staged changes"))
    );
    let outcome = commit(status.clone(), status.changes, Vec::new(), false);
    assert!(
        matches!(outcome, LocalOutcome::Refused(message) if message.contains("staged changes"))
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), saved);

    fixture.run(&root, &["reset", "--mixed"]);
    fs::write(&second, modified).unwrap();
    let status = inspect();
    let selection: Vec<_> = status
        .changes
        .iter()
        .filter(|change| change.kind == ChangeKind::Tracked)
        .map(|change| {
            let query = DiffQuery::Worktree {
                head: status.head.clone(),
                change: change.clone(),
                conflict: ConflictSide::default(),
            };
            let review = fixture.git.diff_review(&worktree, &query, &token).unwrap();
            let lines = review.document.changed_lines().take(2).collect();
            PartialSelection {
                query,
                reviewed_patch: review.document.raw().to_vec(),
                lines,
            }
        })
        .collect();
    assert_eq!(selection.len(), 2);
    fs::write(&path, b"first\nother newer one\nkeep\nnew two\nlast\n").unwrap();
    let outcome = commit(status.clone(), Vec::new(), selection.clone(), false);
    assert!(matches!(outcome, LocalOutcome::Refused(_)), "{outcome:?}");
    assert_eq!(inspect().head, first.head);
    fs::write(&path, modified).unwrap();

    let untracked = status
        .changes
        .iter()
        .find(|change| change.path.bytes() == b"other.txt")
        .unwrap();
    let original_index = fs::read(root.join(".git/index")).unwrap();
    for interruption in [
        InterruptGit {
            command: "add",
            after: false,
        },
        InterruptGit {
            command: "apply",
            after: true,
        },
    ] {
        let interrupted = Git::new(fixture.executable.clone(), Arc::new(interruption));
        let failure = interrupted.mutate_local(
            &worktree,
            &request(
                status.clone(),
                vec![untracked.clone()],
                selection.clone(),
                false,
            ),
            &token,
        );
        assert!(matches!(failure, LocalOutcome::Refused(_)), "{failure:?}");
        assert_eq!(inspect(), status);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), original_index);
        assert_eq!(fs::read(&path).unwrap(), modified);
        assert_eq!(fs::read(&second).unwrap(), modified);
        assert_eq!(fs::read(root.join("other.txt")).unwrap(), b"untracked");
        assert!(!root.join(".git/desktop-native-index-recovery").exists());
    }

    let hook = root.join(".git/hooks/pre-commit");
    let hook_edit = root.join("hook edit.txt");
    fs::write(
        &hook,
        b"#!/bin/sh\nprintf 'hook-owned contents\\n' > 'hook edit.txt'\nprintf 'hook refused\\n' >&2\nexit 1\n",
    ).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let saved = fs::read(root.join(".git/index")).unwrap();
    let outcome = commit(status.clone(), Vec::new(), selection.clone(), false);
    assert!(matches!(outcome, LocalOutcome::Refused(message) if message.contains("hook refused")));
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), saved);
    assert_eq!(inspect().head, first.head);
    assert_eq!(fs::read(&hook_edit).unwrap(), b"hook-owned contents\n");
    fs::remove_file(hook).unwrap();
    fs::remove_file(hook_edit).unwrap();
    fs::write(root.join(".git/index.lock"), b"foreign lock").unwrap();
    let outcome = commit(status.clone(), Vec::new(), selection.clone(), false);
    assert!(matches!(outcome, LocalOutcome::Refused(message) if message.contains("locked")));
    assert_eq!(
        fs::read(root.join(".git/index.lock")).unwrap(),
        b"foreign lock"
    );
    fs::remove_file(root.join(".git/index.lock")).unwrap();
    fixture.run(&root, &["config", "--local", "commit.gpgsign", "true"]);
    fixture.run(
        &root,
        &[
            "config",
            "--local",
            "gpg.program",
            "missing-native-fixture-signer",
        ],
    );
    let signing = commit(status.clone(), Vec::new(), selection.clone(), false);
    assert!(
        matches!(signing, LocalOutcome::Refused(ref message) if message.contains("sign")),
        "{signing:?}"
    );
    assert_eq!(inspect().head, first.head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), saved);
    fixture.run(&root, &["config", "--local", "commit.gpgsign", "false"]);
    let outcome = commit(status, Vec::new(), selection, false);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:file name.txt"]),
        b"first\nnew one\nkeep\nold two\nlast\n"
    );
    assert_eq!(fs::read(path).unwrap(), modified);
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:second file.txt"]),
        b"first\nnew one\nkeep\nold two\nlast\n"
    );
    assert_eq!(fs::read(second).unwrap(), modified);
    assert_eq!(
        fixture.run(&root, &["diff", "--cached", "--name-only"]),
        b""
    );
    let after_partial = inspect();
    let partial_tip = after_partial.head.clone();
    let amend = fixture.git.mutate_local(
        &worktree,
        &LocalRequest {
            expected: after_partial,
            action: LocalAction::Commit(CommitIntent {
                attribution: None,
                summary: "Amended local work".into(),
                body: String::new(),
                coauthors: Vec::new(),
                sign_off: false,
                amend: true,
                allow_empty: false,
                selection: desktop_core::CommitSelection::Working {
                    whole: Vec::new(),
                    basis: Some(desktop_core::CommitBasis(Vec::new())),
                    partial: Vec::new(),
                    index: desktop_core::WorkingIndex::Clean,
                },
            }),
        },
        &token,
    );
    assert!(matches!(amend, LocalOutcome::Applied(_)), "{amend:?}");
    assert_ne!(inspect().head, partial_tip);
    assert_eq!(
        fixture.run(&root, &["show", "-s", "--format=%an <%ae>", "HEAD"]),
        b"Local Author <local@example.invalid>\n"
    );
    let current = inspect();
    let change = current
        .changes
        .iter()
        .find(|change| change.path.bytes() == b"file name.txt")
        .unwrap()
        .clone();
    let query = DiffQuery::Worktree {
        head: current.head.clone(),
        change,
        conflict: ConflictSide::default(),
    };
    let review = fixture.git.diff_review(&worktree, &query, &token).unwrap();
    let discard = fixture.git.mutate_local(
        &worktree,
        &LocalRequest {
            expected: current,
            action: LocalAction::DiscardLines(PartialSelection {
                query,
                reviewed_patch: review.document.raw().to_vec(),
                lines: review.document.changed_lines().collect(),
            }),
        },
        &token,
    );
    assert!(matches!(discard, LocalOutcome::Applied(_)), "{discard:?}");
    let recovery = fs::read_dir(root.join(".git"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("desktop-native-discard-")
        })
        .unwrap();
    assert_eq!(
        fs::read(recovery.path().join("original")).unwrap(),
        modified
    );
    assert_eq!(
        fs::read(root.join("file name.txt")).unwrap(),
        b"first\nnew one\nkeep\nold two\nlast\n"
    );
    let undo = |expected| {
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::UndoCommit,
            },
            &token,
        )
    };
    let working_before_undo = fs::read(root.join("file name.txt")).unwrap();
    let undone = undo(inspect());
    assert!(
        matches!(undone, LocalOutcome::Undone { ref summary, .. } if summary == "Amended local work"),
        "{undone:?}"
    );
    assert_eq!(inspect().head, first.head);
    assert_eq!(
        fs::read(root.join("file name.txt")).unwrap(),
        working_before_undo
    );
    let undone = undo(inspect());
    assert!(
        matches!(undone, LocalOutcome::Undone { ref coauthors, .. } if coauthors == &["Other Author <other@example.invalid>" ]),
        "{undone:?}"
    );
    assert!(inspect().head.is_none());
    assert!(
        fixture
            .run(&root, &["show-ref"])
            .windows(b"refs/desktop-native/undo/".len())
            .any(|part| part == b"refs/desktop-native/undo/")
    );
}

#[test]
fn local_staged_commit_reviews_exact_index_and_preserves_recreated_rename_source() {
    use desktop_core::{
        CommitIntent, CommitSelection, DiffQuery, LocalAction, LocalOutcome, LocalRequest,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("staged commit");
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", "Fixture Author"),
        ("user.email", "fixture@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "fixture-no-hooks"),
    ] {
        fixture.run(&root, &["config", "--local", key, value]);
    }
    fs::write(root.join("old name.txt"), b"rename original\n").unwrap();
    fs::write(root.join("side.txt"), b"side original\n").unwrap();
    fs::create_dir_all(root.join("nested/missing")).unwrap();
    fs::write(root.join("nested/missing/file.txt"), b"nested original\n").unwrap();
    fixture.run(&root, &["add", "--", "."]);
    fixture.run(&root, &["commit", "-m", "Base"]);
    fixture.run(&root, &["mv", "--", "old name.txt", "new name.txt"]);
    fs::write(root.join("old name.txt"), b"recreated source\n").unwrap();
    fs::write(root.join("new name.txt"), b"working destination\n").unwrap();
    fs::write(root.join("side.txt"), b"first staged side\n").unwrap();
    fixture.run(&root, &["add", "--", "side.txt"]);
    fs::write(root.join("side.txt"), b"working side\n").unwrap();
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let inspect = || {
        fixture
            .git
            .inspect(worktree.clone(), &cancel)
            .unwrap()
            .status
    };
    let expected = inspect();
    let rename = expected
        .changes
        .iter()
        .find(|change| change.kind == ChangeKind::Renamed)
        .unwrap()
        .clone();
    let staged = fixture
        .git
        .diff_review(
            &worktree,
            &DiffQuery::Staged {
                head: expected.head.clone(),
                change: rename,
            },
            &cancel,
        )
        .unwrap();
    let patch = std::str::from_utf8(staged.document.raw()).unwrap();
    assert!(patch.contains("+rename original"));
    assert!(!patch.contains("working destination") && !patch.contains("recreated source"));
    let before = fixture
        .git
        .capture_index(&worktree, &expected, &cancel)
        .unwrap();
    fs::write(root.join("side.txt"), b"second staged side\n").unwrap();
    fixture.run(&root, &["add", "--", "side.txt"]);
    fs::write(root.join("side.txt"), b"working side\n").unwrap();
    assert_eq!(inspect(), expected);
    let submit = |basis| {
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: expected.clone(),
                action: LocalAction::Commit(CommitIntent {
                    attribution: None,
                    summary: "Commit reviewed index".into(),
                    body: String::new(),
                    coauthors: Vec::new(),
                    sign_off: false,
                    amend: false,
                    allow_empty: false,
                    selection: CommitSelection::Staged { basis: Some(basis) },
                }),
            },
            &cancel,
        )
    };
    let index = fs::read(root.join(".git/index")).unwrap();
    assert!(
        matches!(submit(before), LocalOutcome::Refused(message) if message.contains("staged contents changed"))
    );
    assert_eq!(inspect().head, expected.head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    let reviewed = fixture
        .git
        .capture_index(&worktree, &expected, &cancel)
        .unwrap();
    let outcome = submit(reviewed);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        fixture.run(&root, &["ls-tree", "-r", "--name-only", "HEAD"]),
        b"nested/missing/file.txt\nnew name.txt\nside.txt\n"
    );
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:new name.txt"]),
        b"rename original\n"
    );
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:side.txt"]),
        b"second staged side\n"
    );
    assert_eq!(
        fs::read(root.join("old name.txt")).unwrap(),
        b"recreated source\n"
    );
    assert_eq!(
        fs::read(root.join("new name.txt")).unwrap(),
        b"working destination\n"
    );
    assert_eq!(fs::read(root.join("side.txt")).unwrap(), b"working side\n");
    assert!(inspect().changes.iter().all(|change| !change.is_staged()));

    fixture.run(&root, &["mv", "--", "new name.txt", "next name.txt"]);
    fs::write(root.join("new name.txt"), b"recreated again\n").unwrap();
    fs::write(
        root.join("next name.txt"),
        b"editing after staging the second rename\n",
    )
    .unwrap();
    fs::remove_file(root.join("nested/missing/file.txt")).unwrap();
    fs::remove_dir(root.join("nested/missing")).unwrap();
    fs::remove_dir(root.join("nested")).unwrap();
    let expected = inspect();
    let paths: Vec<_> = [b"nested/missing/file.txt".as_slice(), b"next name.txt"]
        .into_iter()
        .map(|path| {
            expected
                .changes
                .iter()
                .find(|change| change.path.bytes() == path)
                .unwrap()
                .clone()
        })
        .collect();
    let basis = fixture
        .git
        .capture_commit(&worktree, &expected, &paths, &cancel)
        .unwrap();
    let index = fixture
        .git
        .capture_index(&worktree, &expected, &cancel)
        .unwrap();
    let original_index = fs::read(root.join(".git/index")).unwrap();
    let destination = fixture.scratch.path().join("recycled rename destination");
    let discard = fixture.git.discard_files(
        &worktree,
        &LocalRequest {
            expected,
            action: LocalAction::DiscardFiles {
                paths,
                basis: Some(basis),
                index: Some(index),
                source: desktop_core::DiscardSource::Index,
            },
        },
        &cancel,
        |path| fs::rename(path, &destination).map_err(|error| error.to_string()),
    );
    assert!(matches!(discard, LocalOutcome::Applied(_)), "{discard:?}");
    assert_eq!(
        fs::read(root.join("nested/missing/file.txt")).unwrap(),
        b"nested original\n"
    );
    assert_eq!(
        fs::read(root.join("next name.txt")).unwrap(),
        b"rename original\n"
    );
    assert_eq!(
        fs::read(root.join("new name.txt")).unwrap(),
        b"recreated again\n"
    );
    assert_eq!(
        fs::read(destination).unwrap(),
        b"editing after staging the second rename\n"
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), original_index);
    assert!(
        inspect()
            .changes
            .iter()
            .any(|change| change.kind == ChangeKind::Renamed && change.worktree == b'.')
    );
    let commit_index = |expected: desktop_core::Status| {
        let basis = fixture
            .git
            .capture_index(&worktree, &expected, &cancel)
            .unwrap();
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::Commit(CommitIntent {
                    attribution: None,
                    summary: "Reviewed index".into(),
                    body: String::new(),
                    coauthors: Vec::new(),
                    sign_off: false,
                    amend: false,
                    allow_empty: false,
                    selection: CommitSelection::Staged { basis: Some(basis) },
                }),
            },
            &cancel,
        )
    };
    assert!(matches!(commit_index(inspect()), LocalOutcome::Applied(_)));
    fixture.run(
        &root,
        &["mv", "--", "next name.txt", "temporary casing.txt"],
    );
    fixture.run(
        &root,
        &["mv", "--", "temporary casing.txt", "Next name.txt"],
    );
    fixture.run(&root, &["rm", "--", "nested/missing/file.txt"]);
    fs::write(
        root.join("Next name.txt"),
        b"working case-only rename edit\n",
    )
    .unwrap();
    let status = inspect();
    assert!(status.changes.iter().any(|change| {
        change.index == b'R'
            && change.path.bytes() == b"Next name.txt"
            && change
                .original
                .as_ref()
                .is_some_and(|path| path.bytes() == b"next name.txt")
    }));
    let result = commit_index(status);
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert_eq!(
        fixture.run(&root, &["ls-tree", "-r", "--name-only", "HEAD"]),
        b"Next name.txt\nside.txt\n"
    );
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:Next name.txt"]),
        b"rename original\n"
    );
    assert_eq!(
        fs::read(root.join("Next name.txt")).unwrap(),
        b"working case-only rename edit\n"
    );
    assert_eq!(
        fs::read(root.join("new name.txt")).unwrap(),
        b"recreated again\n"
    );
}

#[test]
fn local_working_selection_preserves_unrelated_staging() {
    use desktop_core::{
        CommitIntent, CommitSelection, LocalAction, LocalOutcome, LocalRequest, WorkingIndex,
    };
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("mixed-index");
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", "Fixture Author"),
        ("user.email", "fixture@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "fixture-no-hooks"),
    ] {
        fixture.run(&root, &["config", "--local", key, value]);
    }
    for path in [
        "selected.txt",
        "remove.txt",
        "side.txt",
        "rename source.txt",
    ] {
        fs::write(root.join(path), format!("original {path}\n")).unwrap();
    }
    fixture.run(&root, &["add", "--", "."]);
    fixture.run(&root, &["commit", "-m", "Base"]);
    fixture.run(
        &root,
        &["mv", "--", "rename source.txt", "rename destination.txt"],
    );
    fs::write(root.join("rename source.txt"), b"recreated source\n").unwrap();
    fs::write(root.join("side.txt"), b"first staged bytes\n").unwrap();
    fixture.run(&root, &["add", "--", "side.txt"]);
    fs::write(root.join("side.txt"), b"working bytes\n").unwrap();
    fs::write(root.join("selected.txt"), b"selected edit\n").unwrap();
    fs::write(root.join("new selected.txt"), b"selected addition\n").unwrap();
    fs::remove_file(root.join("remove.txt")).unwrap();
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let inspect = || {
        fixture
            .git
            .inspect(worktree.clone(), &cancel)
            .unwrap()
            .status
    };
    let expected = inspect();
    let capture_index = || {
        fixture
            .git
            .capture_index(&worktree, &expected, &cancel)
            .unwrap()
    };
    let submit = |git: &Git, expected: &desktop_core::Status, names: &[&str], index_basis| {
        let whole: Vec<_> = names
            .iter()
            .map(|name| {
                expected
                    .changes
                    .iter()
                    .find(|change| change.path.bytes() == name.as_bytes())
                    .unwrap()
                    .clone()
            })
            .collect();
        let basis = git
            .capture_commit(&worktree, expected, &whole, &cancel)
            .unwrap();
        git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: expected.clone(),
                action: LocalAction::Commit(CommitIntent {
                    attribution: None,
                    summary: "Commit selected unstaged paths".into(),
                    body: String::new(),
                    coauthors: Vec::new(),
                    sign_off: false,
                    amend: false,
                    allow_empty: false,
                    selection: CommitSelection::Working {
                        whole,
                        basis: Some(basis),
                        partial: Vec::new(),
                        index: WorkingIndex::Preserve(Some(index_basis)),
                    },
                }),
            },
            &cancel,
        )
    };
    let stale_basis = capture_index();
    fs::write(root.join("side.txt"), b"second staged bytes\n").unwrap();
    fixture.run(&root, &["add", "--", "side.txt"]);
    fs::write(root.join("side.txt"), b"working bytes\n").unwrap();
    assert_eq!(inspect(), expected);
    let real_index = fs::read(root.join(".git/index")).unwrap();
    let selected = ["selected.txt", "new selected.txt", "remove.txt"];
    assert!(
        matches!(submit(&fixture.git, &expected, &selected, stale_basis), LocalOutcome::Refused(message)
        if message.contains("staged contents changed"))
    );
    for overlap in ["rename source.txt", "side.txt"] {
        assert!(
            matches!(submit(&fixture.git, &expected, &[overlap], capture_index()), LocalOutcome::Refused(message)
            if message.contains("overlaps staged"))
        );
    }
    assert_eq!(inspect().head, expected.head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), real_index);
    let staged_patch = || {
        fixture.run(
            &root,
            &[
                "diff",
                "--cached",
                "--raw",
                "--no-abbrev",
                "--no-renames",
                "-z",
            ],
        )
    };
    let staged = staged_patch();
    let outcome = submit(&fixture.git, &expected, &selected, capture_index());
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(staged_patch(), staged);
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:side.txt"]),
        b"original side.txt\n"
    );
    assert_eq!(
        fixture.run(&root, &["show", ":side.txt"]),
        b"second staged bytes\n"
    );
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:selected.txt"]),
        b"selected edit\n"
    );
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:new selected.txt"]),
        b"selected addition\n"
    );
    assert_eq!(
        fixture.run(&root, &["ls-tree", "HEAD", "--", "remove.txt"]),
        b""
    );
    assert_eq!(fs::read(root.join("side.txt")).unwrap(), b"working bytes\n");
    assert_eq!(
        fs::read(root.join("rename source.txt")).unwrap(),
        b"recreated source\n"
    );

    fs::write(root.join("selected.txt"), b"edit before interruption\n").unwrap();
    let expected = inspect();
    let before = fixture
        .git
        .capture_index(&worktree, &expected, &cancel)
        .unwrap();
    let interrupted = Git::new(fixture.executable.clone(), Arc::new(LostCommitResult));
    let outcome = submit(&interrupted, &expected, &["selected.txt"], before);
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    assert_ne!(inspect().head, expected.head);
    let review = fixture.git.recovery_review(&worktree, &cancel).unwrap();
    assert!(review.blocking_reason.is_some());
    fixture.run(&root, &["reset", "HEAD", "--", "selected.txt"]);
    let review = fixture.git.recovery_review(&worktree, &cancel).unwrap();
    assert!(
        review.blocking_reason.is_none(),
        "{:?}",
        review.blocking_reason
    );
    let outcome = fixture.git.mutate_local(
        &worktree,
        &LocalRequest {
            expected: inspect(),
            action: LocalAction::ClearRecovery(review.record),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(staged_patch(), staged);
}

struct LostCommitResult;

impl desktop_core::ProcessExecutor for LostCommitResult {
    fn run(
        &self,
        spec: &desktop_core::CommandSpec,
        cancel: &CancelToken,
    ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
        let output = NativeProcess.run(spec, cancel)?;
        if output.status.success()
            && spec
                .arguments
                .iter()
                .any(|argument| argument == "--cleanup=verbatim")
        {
            return Err(std::io::Error::other("fixture lost the Git result after commit").into());
        }
        Ok(output)
    }
}

#[test]
fn local_managed_identity_is_scoped_and_interrupted_commit_can_be_acknowledged() {
    use desktop_core::{
        CommitIdentity, CommitIntent, IdentityPerson, LocalAction, LocalOutcome, LocalRequest,
    };
    let fixture = Fixture::new();
    let cancel = CancelToken::default();
    let root = fixture.scratch.path().join("managed");
    let other = fixture.scratch.path().join("configured");
    for path in [&root, &other] {
        fs::create_dir(path).unwrap();
        fixture.run(path, &["init", "--initial-branch=main"]);
        for (key, value) in [
            ("user.name", "Git Config Author"),
            ("user.email", "config@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "fixture-no-hooks"),
        ] {
            fixture.run(path, &["config", "--local", key, value]);
        }
        fs::write(path.join("file.txt"), b"fixture contents\n").unwrap();
    }
    let prepare = |git: &Git, root: &Path, mode: &CommitIdentity, amend: bool| {
        let worktree = git.discover(root, &cancel).unwrap();
        let expected = git.inspect(worktree.clone(), &cancel).unwrap().status;
        let attribution = git
            .commit_attribution(&worktree, &expected, amend, mode, &cancel)
            .unwrap();
        let whole = expected.changes.clone();
        let basis = git
            .capture_commit(&worktree, &expected, &whole, &cancel)
            .unwrap();
        (
            worktree,
            LocalRequest {
                expected,
                action: LocalAction::Commit(CommitIntent {
                    attribution: Some(attribution),
                    summary: if amend {
                        "Amend fixture".into()
                    } else {
                        "Initial fixture".into()
                    },
                    body: String::new(),
                    coauthors: Vec::new(),
                    sign_off: !amend,
                    amend,
                    allow_empty: false,
                    selection: desktop_core::CommitSelection::Working {
                        whole,
                        basis: Some(basis),
                        partial: Vec::new(),
                        index: desktop_core::WorkingIndex::Clean,
                    },
                }),
            },
        )
    };
    let submit = |git: &Git, root: &Path, mode: &CommitIdentity, amend: bool| {
        let (worktree, request) = prepare(git, root, mode, amend);
        git.mutate_local(&worktree, &request, &cancel)
    };
    let mode = |name: &str, email: &str| {
        CommitIdentity::Managed(Some(IdentityPerson {
            name: name.into(),
            email: email.into(),
        }))
    };
    let config = fs::read(root.join(".git/config")).unwrap();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let status = fixture
        .git
        .inspect(worktree.clone(), &cancel)
        .unwrap()
        .status;
    assert!(
        fixture
            .git
            .commit_attribution(
                &worktree,
                &status,
                false,
                &CommitIdentity::Managed(None),
                &cancel
            )
            .is_err()
    );
    let (reviewed, request) = prepare(&fixture.git, &root, &CommitIdentity::Git, false);
    fixture.run(&root, &["config", "--local", "commit.gpgsign", "true"]);
    let refused = fixture.git.mutate_local(&reviewed, &request, &cancel);
    assert!(
        matches!(refused, LocalOutcome::Refused(message) if message.contains("signing policy changed"))
    );
    assert!(
        fixture
            .git
            .inspect(reviewed, &cancel)
            .unwrap()
            .status
            .head
            .is_none()
    );
    fixture.run(&root, &["config", "--local", "commit.gpgsign", "false"]);
    let first = submit(
        &fixture.git,
        &root,
        &mode("Managed Author", "managed@example.invalid"),
        false,
    );
    assert!(matches!(first, LocalOutcome::Applied(_)), "{first:?}");
    let log = fixture.run(&root, &["log", "-1", "--format=%an <%ae>|%cn <%ce>|%B"]);
    let log = String::from_utf8(log).unwrap();
    assert!(log.starts_with(
        "Managed Author <managed@example.invalid>|Managed Author <managed@example.invalid>|"
    ));
    assert!(log.contains("Signed-off-by: Managed Author <managed@example.invalid>"));
    let amend = submit(
        &fixture.git,
        &root,
        &mode("Managed Editor", "editor@example.invalid"),
        true,
    );
    assert!(matches!(amend, LocalOutcome::Applied(_)), "{amend:?}");
    assert_eq!(
        fixture.run(&root, &["log", "-1", "--format=%an <%ae>|%cn <%ce>"]),
        b"Managed Author <managed@example.invalid>|Managed Editor <editor@example.invalid>\n"
    );
    assert_eq!(fs::read(root.join(".git/config")).unwrap(), config);
    fixture.run(&root, &["commit", "--allow-empty", "-m", "External Git"]);
    assert_eq!(
        fixture.run(&root, &["log", "-1", "--format=%an <%ae>"]),
        b"Fixture Author <fixture@example.invalid>\n"
    );

    let interrupted = Git::new(fixture.executable.clone(), Arc::new(LostCommitResult));
    let result = submit(&interrupted, &other, &CommitIdentity::Git, false);
    assert!(matches!(result, LocalOutcome::Inspect(_)), "{result:?}");
    let worktree = fixture.git.discover(&other, &cancel).unwrap();
    let inspect = || fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    assert_eq!(
        inspect().operation.map(|operation| operation.kind),
        Some(desktop_core::OperationKind::IndexRecovery)
    );
    assert_eq!(
        fixture.run(&other, &["log", "-1", "--format=%an <%ae>"]),
        b"Git Config Author <config@example.invalid>\n"
    );
    let review = fixture.git.recovery_review(&worktree, &cancel).unwrap();
    assert!(
        review
            .blocking_reason
            .as_deref()
            .is_some_and(|message| message.contains("staged"))
    );
    fixture.run(&other, &["reset", "--mixed"]);
    let review = fixture.git.recovery_review(&worktree, &cancel).unwrap();
    assert!(
        review.blocking_reason.is_none(),
        "{:?}",
        review.blocking_reason
    );
    let clear = || {
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: inspect().status,
                action: LocalAction::ClearRecovery(review.record.clone()),
            },
            &cancel,
        )
    };
    let index = fs::read(other.join(".git/index")).unwrap();
    let tip = inspect().status.head;
    let foreign_lock = other.join(".git/index.lock");
    let release = || {
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: inspect().status,
                action: LocalAction::ReleaseRecoveryLock(review.record.clone()),
            },
            &cancel,
        )
    };
    fs::write(&foreign_lock, b"fixture lock").unwrap();
    assert!(matches!(clear(), LocalOutcome::Refused(_)));
    assert!(matches!(release(), LocalOutcome::Refused(_)));
    assert_eq!(fs::read(&foreign_lock).unwrap(), b"fixture lock");
    let token = std::str::from_utf8(&review.record)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("index-lock="))
        .unwrap();
    fs::write(&foreign_lock, token).unwrap();
    let busy = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&foreign_lock)
        .unwrap();
    busy.try_lock().unwrap();
    assert!(matches!(release(), LocalOutcome::Refused(_)));
    drop(busy);
    assert!(
        fixture
            .git
            .recovery_review(&worktree, &cancel)
            .unwrap()
            .can_release_lock
    );
    let released = release();
    assert!(matches!(released, LocalOutcome::Applied(_)), "{released:?}");
    assert!(!foreign_lock.exists());
    assert!(matches!(clear(), LocalOutcome::Applied(_)));
    assert_eq!(inspect().status.head, tip);
    assert!(inspect().operation.is_none());
    assert_eq!(fs::read(other.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read(other.join("file.txt")).unwrap(),
        b"fixture contents\n"
    );
}

#[test]
fn local_drops_sole_native_stash_and_protects_foreign_reflog_entries() {
    use desktop_core::{
        CommandOutput, CommandSpec, InputGate, LocalAction, LocalOutcome, LocalRequest, ObjectId,
        ProcessError, ProcessExecutor,
    };
    struct ExitAfterPublishedStashTip(Vec<u8>);
    impl ProcessExecutor for ExitAfterPublishedStashTip {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            if spec.arguments.iter().any(|argument| argument == "show-ref")
                && spec
                    .arguments
                    .last()
                    .is_some_and(|argument| argument == "refs/stash")
                && fs::read(spec.directory.join(".git/refs/stash"))
                    .as_deref()
                    .ok()
                    == Some(self.0.as_slice())
            {
                std::process::exit(73);
            }
            NativeProcess.run(spec, cancel)
        }
    }
    if let Some(root) = std::env::var_os("DESKTOP_NATIVE_FIXTURE_STASH_CRASH") {
        let root = PathBuf::from(root);
        let previous = std::env::var("DESKTOP_NATIVE_FIXTURE_PREVIOUS_STASH").unwrap();
        let git = Git::new(
            resolve_git(None, &root).unwrap().path,
            Arc::new(ExitAfterPublishedStashTip(
                format!("{previous}\n").into_bytes(),
            )),
        );
        let cancel = CancelToken::default();
        let worktree = git.discover(&root, &cancel).unwrap();
        let inspection = git.inspect(worktree.clone(), &cancel).unwrap();
        let result = git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: inspection.status,
                action: LocalAction::DropStash(inspection.stashes[0].id.clone()),
            },
            &cancel,
        );
        panic!("expected process exit after publishing the stash tip, received {result:?}");
    }
    struct ReuseStashTip {
        foreign: ObjectId,
        native: ObjectId,
    }
    impl ProcessExecutor for ReuseStashTip {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            NativeProcess.run(spec, cancel)
        }
        fn run_with_input_gate(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
            gate: InputGate<'_>,
        ) -> Result<CommandOutput, ProcessError> {
            for (oid, message) in [
                (&self.foreign, "Concurrent foreign entry"),
                (&self.native, "Concurrent reuse of the old tip"),
            ] {
                let external = CommandSpec {
                    program: spec.program.clone(),
                    directory: spec.directory.clone(),
                    arguments: ["stash", "store", "-m", message, oid.as_str()]
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                    stdin: None,
                    environment: spec.environment.clone(),
                    strip_environment_prefix: spec.strip_environment_prefix,
                    timeout: spec.timeout,
                    output_limit: spec.output_limit,
                    diagnostic_limit: spec.diagnostic_limit,
                    nul_output: false,
                };
                let result = NativeProcess.run(&external, cancel)?;
                assert!(
                    result.status.success(),
                    "{}",
                    String::from_utf8_lossy(&result.stderr)
                );
            }
            NativeProcess.run_with_input_gate(spec, cancel, gate)
        }
    }
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("stash removal");
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Fixture Author"),
        ("user.email", "fixture@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "fixture-no-hooks"),
        ("core.autocrlf", "false"),
    ] {
        fixture.run(&root, &["config", "--local", key, value]);
    }
    fs::write(root.join("file.txt"), b"base\n").unwrap();
    fixture.run(&root, &["add", "file.txt"]);
    fixture.run(&root, &["commit", "-m", "Base"]);
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let inspect = || fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    let act = |action| {
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: inspect().status,
                action,
            },
            &cancel,
        )
    };
    fs::write(root.join("file.txt"), b"native stash\n").unwrap();
    let result = act(LocalAction::Stash {
        include_untracked: false,
    });
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    let stash = inspect().stashes[0].id.clone();
    fs::write(root.join("file.txt"), b"foreign stash\n").unwrap();
    fixture.run(&root, &["stash", "push", "-m", "External Git stash"]);
    let foreign = inspect().stashes[0].id.clone();
    fixture.run(
        &root,
        &[
            "stash",
            "store",
            "-m",
            "Reuse the native object as the top entry",
            stash.as_str(),
        ],
    );
    let before = fixture.run(&root, &["stash", "list", "--format=%H%x09%gs"]);
    let refused = act(LocalAction::DropStash(stash.clone()));
    assert!(matches!(refused, LocalOutcome::Inspect(message) if message.contains("unambiguous")));
    assert_eq!(
        fixture.run(&root, &["stash", "list", "--format=%H%x09%gs"]),
        before
    );
    fixture.run(&root, &["stash", "drop", "stash@{0}"]);
    fixture.run(&root, &["stash", "drop", "stash@{0}"]);
    assert_eq!(inspect().stashes.len(), 1);
    let concurrent = Git::new(
        fixture.executable.clone(),
        Arc::new(ReuseStashTip {
            foreign: foreign.clone(),
            native: stash.clone(),
        }),
    );
    let failed = concurrent.mutate_local(
        &worktree,
        &LocalRequest {
            expected: inspect().status,
            action: LocalAction::DropStash(stash.clone()),
        },
        &cancel,
    );
    assert!(
        matches!(failed, LocalOutcome::Inspect(ref message) if message.contains("reviewed stash was kept")),
        "{failed:?}"
    );
    assert_eq!(
        inspect()
            .stashes
            .into_iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [stash.clone(), foreign, stash.clone()]
    );
    fixture.run(&root, &["stash", "drop", "stash@{0}"]);
    fixture.run(&root, &["stash", "drop", "stash@{0}"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    let result = act(LocalAction::DropStash(stash.clone()));
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert!(inspect().stashes.is_empty());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"base\n");
    let recovery = format!("refs/desktop-native/dropped-stashes/{}", stash.as_str());
    assert_eq!(
        fixture.run(&root, &["show", &format!("{recovery}:file.txt")]),
        b"native stash\n"
    );

    fs::write(root.join("file.txt"), b"external oldest\n").unwrap();
    fixture.run(&root, &["stash", "push", "-m", "Oldest external stash"]);
    fs::write(root.join("file.txt"), b"native middle\n").unwrap();
    let result = act(LocalAction::Stash {
        include_untracked: false,
    });
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    let middle = inspect().stashes[0].id.clone();
    fs::write(root.join("file.txt"), b"external newest\n").unwrap();
    fixture.run(&root, &["stash", "push", "-m", "Newest external stash"]);
    let stack = || fixture.run(&root, &["stash", "list", "--format=%H%x09%gs"]);
    let before = stack();
    let expected: Vec<u8> = before
        .split_inclusive(|byte| *byte == b'\n')
        .filter(|line| !line.starts_with(middle.as_str().as_bytes()))
        .flatten()
        .copied()
        .collect();
    let foreign_lock = root.join(".git/logs/refs/stash.lock");
    fs::write(&foreign_lock, b"foreign reflog lock").unwrap();
    let rejected = act(LocalAction::DropStash(middle.clone()));
    assert!(matches!(rejected, LocalOutcome::Inspect(message) if message.contains("locked")));
    assert_eq!(stack(), before);
    assert_eq!(fs::read(&foreign_lock).unwrap(), b"foreign reflog lock");
    fs::remove_file(foreign_lock).unwrap();
    let result = act(LocalAction::DropStash(middle));
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert_eq!(stack(), expected);

    fs::write(root.join("file.txt"), b"native tip\n").unwrap();
    let result = act(LocalAction::Stash {
        include_untracked: false,
    });
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    let entries = inspect().stashes;
    let tip = &entries[0].id;
    let previous = &entries[1].id;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let before = stack();
        let contents = fs::read(root.join(".git/logs/refs/stash")).unwrap();
        let reference = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(root.join(".git/refs/stash"))
            .unwrap();
        let failed = act(LocalAction::DropStash(tip.clone()));
        assert!(
            matches!(failed, LocalOutcome::Inspect(ref message)
            if message.contains("Restored the original stash list")),
            "{failed:?}"
        );
        assert_eq!(stack(), before);
        assert_eq!(
            fs::read(root.join(".git/logs/refs/stash")).unwrap(),
            contents
        );
        drop(reference);
    }
    fixture.run(&root, &["pack-refs", "--all"]);
    assert!(!root.join(".git/refs/stash").exists());
    let result = act(LocalAction::DropStash(tip.clone()));
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert_eq!(stack(), expected);
    assert_eq!(
        fixture.run(&root, &["rev-parse", "refs/stash"]),
        format!("{}\n", previous.as_str()).as_bytes()
    );
    let recovery = format!("refs/desktop-native/dropped-stashes/{}", tip.as_str());
    assert_eq!(
        fixture.run(&root, &["show", &format!("{recovery}:file.txt")]),
        b"native tip\n"
    );
    assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"base\n");

    fs::write(
        root.join("file.txt"),
        b"stash interrupted after publication\n",
    )
    .unwrap();
    let result = act(LocalAction::Stash {
        include_untracked: false,
    });
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    let entries = inspect().stashes;
    let interrupted = &entries[0].id;
    let previous = &entries[1].id;
    let log_before = fs::read(root.join(".git/logs/refs/stash")).unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "local_drops_sole_native_stash_and_protects_foreign_reflog_entries",
        ])
        .env("DESKTOP_NATIVE_FIXTURE_STASH_CRASH", &root)
        .env("DESKTOP_NATIVE_FIXTURE_PREVIOUS_STASH", previous.as_str())
        .output()
        .unwrap();
    assert_eq!(
        child.status.code(),
        Some(73),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(stack(), expected);
    assert_eq!(inspect().stashes, entries[1..]);
    assert!(root.join(".git/refs/stash.lock").is_file());
    assert!(root.join(".git/logs/refs/stash.lock").is_file());
    let old_tip = format!("{}\n", interrupted.as_str());
    let journal = fs::read_dir(root.join(".git"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| {
            fs::read(path.join("stash-ref-before")).ok().as_deref() == Some(old_tip.as_bytes())
        })
        .expect("interrupted drop retains its metadata journal");
    assert_eq!(
        fs::read(journal.join("stash-reflog-before")).unwrap(),
        log_before
    );
    let recovery = format!(
        "refs/desktop-native/dropped-stashes/{}",
        interrupted.as_str()
    );
    assert_eq!(
        fixture.run(&root, &["show", &format!("{recovery}:file.txt")]),
        b"stash interrupted after publication\n"
    );
    let refused = act(LocalAction::DropStash(interrupted.clone()));
    assert!(matches!(refused, LocalOutcome::Inspect(message) if message.contains("unambiguous")));
}

#[test]
fn local_discard_restores_staged_rename_and_retains_index_recovery() {
    use desktop_core::{DiscardSource, LocalAction, LocalOutcome, LocalRequest};
    struct LostDiscardVerification;
    impl desktop_core::ProcessExecutor for LostDiscardVerification {
        fn run(
            &self,
            spec: &desktop_core::CommandSpec,
            cancel: &CancelToken,
        ) -> Result<desktop_core::CommandOutput, desktop_core::ProcessError> {
            if spec.arguments.iter().any(|argument| argument == "ls-files")
                && spec
                    .directory
                    .join(".git/desktop-native-index-recovery")
                    .is_file()
            {
                return Err(
                    std::io::Error::other("fixture lost the staged discard verification").into(),
                );
            }
            NativeProcess.run(spec, cancel)
        }
    }
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("staged discard");
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", "Fixture Author"),
        ("user.email", "fixture@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "fixture-no-hooks"),
        ("core.autocrlf", "false"),
        ("core.symlinks", "false"),
    ] {
        fixture.run(&root, &["config", "--local", key, value]);
    }
    for path in ["old name.txt", "delete.txt", "side.txt"] {
        fs::write(root.join(path), format!("original {path}\n")).unwrap();
    }
    fs::write(root.join(".gitignore"), b"ignored.txt\n").unwrap();
    fs::write(root.join("ignored.txt"), b"ignored bytes\n").unwrap();
    fs::write(root.join("link.txt"), b"old name.txt").unwrap();
    fixture.run(&root, &["add", "--", "."]);
    let link = fixture.run(&root, &["hash-object", "-w", "link.txt"]);
    let link_entry = format!(
        "120000,{},link.txt",
        std::str::from_utf8(&link).unwrap().trim()
    );
    fixture.run(&root, &["update-index", "--cacheinfo", &link_entry]);
    fixture.run(&root, &["commit", "-m", "Base"]);
    fixture.run(&root, &["mv", "--", "old name.txt", "new name.txt"]);
    fixture.run(&root, &["rm", "--", "delete.txt"]);
    fs::write(root.join("added.txt"), b"staged addition\n").unwrap();
    fs::write(root.join("side.txt"), b"unrelated staging\n").unwrap();
    fs::write(root.join("link.txt"), b"new name.txt").unwrap();
    fixture.run(&root, &["add", "--", "added.txt", "side.txt", "link.txt"]);
    fs::write(root.join("new name.txt"), b"newer rename contents\n").unwrap();
    fs::write(root.join("old name.txt"), b"recreated original path\n").unwrap();
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let trash = fixture.scratch.path().join("recycled");
    fs::create_dir(&trash).unwrap();
    let discard = || {
        let status = fixture
            .git
            .inspect(worktree.clone(), &cancel)
            .unwrap()
            .status;
        let paths: Vec<_> = ["new name.txt", "delete.txt", "added.txt", "link.txt"]
            .iter()
            .map(|name| {
                status
                    .changes
                    .iter()
                    .find(|change| change.path.bytes() == name.as_bytes())
                    .unwrap()
                    .clone()
            })
            .collect();
        let basis = fixture
            .git
            .capture_commit(&worktree, &status, &paths, &cancel)
            .unwrap();
        let index = fixture
            .git
            .capture_index(&worktree, &status, &cancel)
            .unwrap();
        fixture.git.discard_files(
            &worktree,
            &LocalRequest {
                expected: status,
                action: LocalAction::DiscardFiles {
                    paths,
                    basis: Some(basis),
                    index: Some(index),
                    source: DiscardSource::Head,
                },
            },
            &cancel,
            |path| {
                fs::rename(path, trash.join(path.file_name().unwrap()))
                    .map_err(|error| error.to_string())
            },
        )
    };
    let original_tree = fixture.run(&root, &["write-tree"]);
    let rejected = discard();
    assert!(matches!(rejected, LocalOutcome::Refused(message) if message.contains("recreated")));
    assert_eq!(fixture.run(&root, &["write-tree"]), original_tree);
    assert_eq!(
        fs::read(root.join("old name.txt")).unwrap(),
        b"recreated original path\n"
    );
    assert_eq!(fs::read_dir(&trash).unwrap().count(), 0);
    fs::remove_file(root.join("old name.txt")).unwrap();
    let outcome = discard();
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        fixture.run(&root, &["diff", "--cached", "--name-only"]),
        b"side.txt\n"
    );
    assert_eq!(
        fixture.run(&root, &["show", ":side.txt"]),
        b"unrelated staging\n"
    );
    assert_eq!(
        fs::read(root.join("old name.txt")).unwrap(),
        b"original old name.txt\n"
    );
    assert_eq!(
        fs::read(root.join("delete.txt")).unwrap(),
        b"original delete.txt\n"
    );
    assert_eq!(
        fs::read(trash.join("new name.txt")).unwrap(),
        b"newer rename contents\n"
    );
    assert_eq!(
        fs::read(trash.join("added.txt")).unwrap(),
        b"staged addition\n"
    );
    assert_eq!(fs::read(trash.join("link.txt")).unwrap(), b"new name.txt");
    assert_eq!(fs::read(root.join("link.txt")).unwrap(), b"old name.txt");
    assert_eq!(
        fs::read(root.join("ignored.txt")).unwrap(),
        b"ignored bytes\n"
    );
    let tree = std::str::from_utf8(&original_tree).unwrap().trim();
    let recovered_path = format!("refs/desktop-native/discards/{tree}:new name.txt");
    assert_eq!(
        fixture.run(&root, &["show", &recovered_path]),
        b"original old name.txt\n"
    );

    fixture.run(&root, &["rm", "--", "old name.txt"]);
    let inspect = || {
        fixture
            .git
            .inspect(worktree.clone(), &cancel)
            .unwrap()
            .status
    };
    let before = inspect();
    let selected = before
        .changes
        .iter()
        .filter(|change| change.path.bytes() == b"old name.txt")
        .cloned()
        .collect::<Vec<_>>();
    let basis = fixture
        .git
        .capture_commit(&worktree, &before, &selected, &cancel)
        .unwrap();
    let index = fixture
        .git
        .capture_index(&worktree, &before, &cancel)
        .unwrap();
    let interrupted = Git::new(
        fixture.executable.clone(),
        Arc::new(LostDiscardVerification),
    );
    let result = interrupted.discard_files(
        &worktree,
        &LocalRequest {
            expected: before,
            action: LocalAction::DiscardFiles {
                paths: selected,
                basis: Some(basis),
                index: Some(index),
                source: DiscardSource::Head,
            },
        },
        &cancel,
        |_| panic!("a deleted fixture does not need recycling"),
    );
    assert!(matches!(result, LocalOutcome::Inspect(_)), "{result:?}");
    let review = fixture.git.recovery_review(&worktree, &cancel).unwrap();
    assert_eq!(review.action, "Discard");
    assert!(
        review.blocking_reason.is_none(),
        "{:?}",
        review.blocking_reason
    );
    let cleared = fixture.git.mutate_local(
        &worktree,
        &LocalRequest {
            expected: inspect(),
            action: LocalAction::ClearRecovery(review.record),
        },
        &cancel,
    );
    assert!(matches!(cleared, LocalOutcome::Applied(_)), "{cleared:?}");
    assert_eq!(
        fixture.run(&root, &["diff", "--cached", "--name-only"]),
        b"side.txt\n"
    );
    assert_eq!(
        fs::read(root.join("old name.txt")).unwrap(),
        b"original old name.txt\n"
    );

    fs::write(root.join("bulk-new.txt"), b"untracked bulk change\n").unwrap();
    fs::write(root.join("delete.txt"), b"unstaged bulk change\n").unwrap();
    let discard = |expected: desktop_core::Status, paths: Vec<_>, source, folder: &Path| {
        let basis = fixture
            .git
            .capture_commit(&worktree, &expected, &paths, &cancel)
            .unwrap();
        let index = fixture
            .git
            .capture_index(&worktree, &expected, &cancel)
            .unwrap();
        fixture.git.discard_files(
            &worktree,
            &LocalRequest {
                expected,
                action: LocalAction::DiscardFiles {
                    paths,
                    basis: Some(basis),
                    index: Some(index),
                    source,
                },
            },
            &cancel,
            |path| {
                fs::rename(path, folder.join(path.file_name().unwrap()))
                    .map_err(|error| error.to_string())
            },
        )
    };
    let bulk_trash = fixture.scratch.path().join("bulk recycle");
    fs::create_dir(&bulk_trash).unwrap();
    let expected = inspect();
    let bulk = discard(
        expected.clone(),
        expected.changes,
        DiscardSource::Head,
        &bulk_trash,
    );
    assert!(matches!(bulk, LocalOutcome::Applied(_)), "{bulk:?}");
    assert!(inspect().changes.is_empty());
    assert_eq!(
        fs::read(root.join("ignored.txt")).unwrap(),
        b"ignored bytes\n"
    );
    assert_eq!(
        fs::read(root.join("side.txt")).unwrap(),
        b"original side.txt\n"
    );
    assert_eq!(
        fs::read(bulk_trash.join("bulk-new.txt")).unwrap(),
        b"untracked bulk change\n"
    );
    assert_eq!(
        fs::read(bulk_trash.join("delete.txt")).unwrap(),
        b"unstaged bulk change\n"
    );

    #[cfg(windows)]
    {
        fixture.run(&root, &["config", "--local", "core.symlinks", "true"]);
        let probe = fixture.scratch.path().join("link probe");
        fs::create_dir(&probe).unwrap();
        let prefix = format!(
            "--prefix={}/",
            probe.display().to_string().replace('\\', "/")
        );
        let git_checkout = fixture
            .command(&root)
            .args(["checkout-index", &prefix, "--", "link.txt"])
            .output()
            .unwrap();
        let can_create = git_checkout.status.success()
            && probe
                .join("link.txt")
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_symlink());
        let expected = inspect();
        let selected = expected
            .changes
            .iter()
            .filter(|change| change.path.bytes() == b"link.txt")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(selected.len(), 1);
        let outcome = discard(expected, selected, DiscardSource::Index, &bulk_trash);
        if can_create {
            assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
            assert_eq!(
                fs::read_link(root.join("link.txt")).unwrap(),
                Path::new("old name.txt")
            );
            assert_eq!(
                fs::read(bulk_trash.join("link.txt")).unwrap(),
                b"old name.txt"
            );
        } else {
            eprintln!(
                "Git could not create a native symbolic link on this host. Verified preflight refusal."
            );
            assert!(
                matches!(outcome, LocalOutcome::Refused(message) if message.contains("symbolic link"))
            );
            assert_eq!(fs::read(root.join("link.txt")).unwrap(), b"old name.txt");
            assert!(!bulk_trash.join("link.txt").exists());
        }
    }
}

#[test]
fn local_tools_preserve_dirty_files_and_stashes_and_escape_ignore_rules() {
    use desktop_core::{CreateRepository, IgnoreScope, LocalAction, LocalOutcome, LocalRequest};
    let fixture = Fixture::new();
    let root = fixture
        .scratch
        .path()
        .canonicalize()
        .unwrap()
        .join("created repository");
    let cancel = CancelToken::default();
    let request = CreateRepository {
        path: root.clone(),
        title: String::new(),
        branch: "initial".into(),
        readme: true,
        description: " Notes for the fixture ".into(),
        existing_folder: false,
        ignore_rules: "*.bak".into(),
        license: Some(desktop_core::LicenseTemplate::Mit {
            year: 2026,
            holder: "Fixture Holder".into(),
        }),
        initial_commit: false,
    };
    fixture
        .git
        .create_repository(&root, &request, &cancel)
        .unwrap();
    assert_eq!(
        fs::read(root.join("README.md")).unwrap(),
        b"# created repository\nNotes for the fixture\n"
    );
    let existing_path = fixture
        .scratch
        .path()
        .canonicalize()
        .unwrap()
        .join("existing destination");
    fs::create_dir(&existing_path).unwrap();
    fs::write(existing_path.join("README.md"), b"user-owned contents\n").unwrap();
    let mut existing = CreateRepository {
        path: existing_path.clone(),
        title: String::new(),
        branch: "main".into(),
        existing_folder: true,
        readme: true,
        description: String::new(),
        ignore_rules: String::new(),
        license: None,
        initial_commit: false,
    };
    assert!(
        fixture
            .git
            .create_repository(&existing_path, &existing, &cancel)
            .unwrap_err()
            .contains("README.md")
    );
    assert!(!existing_path.join(".git").exists());
    existing.readme = false;
    fixture
        .git
        .create_repository(&existing_path, &existing, &cancel)
        .unwrap();
    assert_eq!(
        fs::read(existing_path.join("README.md")).unwrap(),
        b"user-owned contents\n"
    );
    let partial_path = existing_path.with_file_name("interrupted initialization");
    fs::create_dir(&partial_path).unwrap();
    fs::write(
        partial_path.join("sentinel.txt"),
        b"keep existing contents\n",
    )
    .unwrap();
    let interrupted = Git::new(
        fixture.executable.clone(),
        Arc::new(InterruptGit {
            command: "init",
            after: true,
        }),
    );
    existing.path = partial_path.clone();
    existing.readme = true;
    let result = interrupted.create_repository(&partial_path, &existing, &cancel);
    assert!(
        matches!(result, Err(message) if message.contains("initialization could not be verified"))
    );
    let reopened = fixture.git.discover(&partial_path, &cancel).unwrap();
    assert!(
        fixture
            .git
            .inspect(reopened, &cancel)
            .unwrap()
            .status
            .head
            .is_none()
    );
    assert_eq!(
        fs::read(partial_path.join("sentinel.txt")).unwrap(),
        b"keep existing contents\n"
    );
    assert!(!partial_path.join("README.md").exists());
    assert!(
        fixture
            .git
            .create_repository(&root, &request, &cancel)
            .is_err()
    );
    fixture.run(&root, &["config", "--local", "core.autocrlf", "false"]);
    fixture.run(
        &root,
        &["config", "--local", "core.hooksPath", "fixture-no-hooks"],
    );
    assert_eq!(fs::read(root.join(".gitignore")).unwrap(), b"*.bak\n");
    assert!(
        fs::read_to_string(root.join("LICENSE"))
            .unwrap()
            .contains("Copyright (c) 2026 Fixture Holder")
    );
    fixture.run(&root, &["add", "README.md", "LICENSE", ".gitignore"]);
    fixture.run(&root, &["commit", "-m", "root"]);
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let inspect = || fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    let act = |action| {
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: inspect().status,
                action,
            },
            &cancel,
        )
    };
    let assert_applied =
        |result: LocalOutcome| assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert_applied(act(LocalAction::SetIdentity {
        name: "Repository Fixture".into(),
        email: "repository@example.invalid".into(),
    }));
    assert_eq!(
        fixture.run(&root, &["config", "--local", "--get", "user.email"]),
        b"repository@example.invalid\n"
    );
    let head = inspect().status.head.unwrap();
    assert_applied(act(LocalAction::CreateBranch {
        name: "other".into(),
        start: head.clone(),
    }));
    let branch = inspect()
        .refs
        .into_iter()
        .find(|reference| reference.name == "refs/heads/other")
        .unwrap();
    let dirty = b"dirty readme\n";
    fs::write(root.join("README.md"), dirty).unwrap();
    fs::write(root.join("file [1].txt"), b"untracked\n").unwrap();
    let outcome = act(LocalAction::SwitchBranch {
        branch: branch.clone(),
        carry_changes: false,
    });
    assert!(
        matches!(outcome, LocalOutcome::Inspect(message) if message.contains("Commit or stash"))
    );
    assert_applied(act(LocalAction::Stash {
        include_untracked: true,
    }));
    let stash = inspect().stashes.first().unwrap().id.clone();
    assert_eq!(
        inspect().stashes[0].native_origin.as_deref(),
        Some("initial")
    );
    let stashed_status = inspect().status;
    assert!(stashed_status.changes.is_empty(), "{stashed_status:?}");
    fs::write(root.join("README.md"), b"external changes\n").unwrap();
    fixture.run(
        &root,
        &["stash", "push", "--message", "!!GitHub_Desktop<initial>"],
    );
    let current = inspect();
    assert_eq!(
        current.stashes[0].desktop_marker.as_deref(),
        Some("initial")
    );
    assert!(current.stashes[0].native_origin.is_none());
    assert_ne!(current.stashes[0].id, stash);
    let files = fixture.git.stash_files(&worktree, &stash, &cancel).unwrap();
    assert!(
        files
            .iter()
            .any(|file| file.part == desktop_core::StashPart::Working
                && file.change.path.bytes() == b"README.md")
    );
    let new_file = files
        .iter()
        .find(|file| file.part == desktop_core::StashPart::Untracked)
        .unwrap();
    assert_eq!(new_file.change.path.bytes(), b"file [1].txt");
    let diff = fixture
        .git
        .diff_review(&worktree, &new_file.diff, &cancel)
        .unwrap();
    assert!(
        diff.document
            .raw()
            .windows(b"+untracked".len())
            .any(|part| part == b"+untracked")
    );
    let original_branch = current
        .refs
        .into_iter()
        .find(|reference| reference.name == "refs/heads/initial")
        .unwrap();
    assert_applied(act(LocalAction::RenameBranch {
        branch: original_branch,
        name: "primary".into(),
    }));
    let reassociated = inspect();
    assert!(
        reassociated
            .stashes
            .iter()
            .any(|entry| entry.id == stash && entry.native_origin.as_deref() == Some("primary"))
    );
    assert!(
        reassociated
            .stashes
            .iter()
            .any(|entry| entry.desktop_marker.as_deref() == Some("initial"))
    );
    let conflict = fixture.scratch.path().join("stash conflict");
    fixture.run(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            "stash-conflict",
            conflict.to_str().unwrap(),
        ],
    );
    fs::write(conflict.join("README.md"), b"incompatible branch edit\n").unwrap();
    fixture.run(&conflict, &["commit", "-am", "Conflicting branch"]);
    let conflict_tree = fixture.git.discover(&conflict, &cancel).unwrap();
    let before = fixture.git.inspect(conflict_tree.clone(), &cancel).unwrap();
    let result = fixture.git.mutate_local(
        &conflict_tree,
        &LocalRequest {
            expected: before.status.clone(),
            action: LocalAction::ApplyStash(stash.clone()),
        },
        &cancel,
    );
    assert!(
        matches!(result, LocalOutcome::Inspect(message) if message.contains("retained the stash"))
    );
    let after = fixture.git.inspect(conflict_tree, &cancel).unwrap();
    assert_eq!(after.status.head, before.status.head);
    assert_eq!(after.stashes, before.stashes);
    assert!(
        after
            .status
            .changes
            .iter()
            .any(|change| change.kind == ChangeKind::Conflicted)
    );
    assert!(after.stashes.iter().any(|entry| entry.id == stash));

    fixture.run(&root, &["tag", "detach-fixture", head.as_str()]);
    let tagged = fixture.run(&root, &["rev-parse", "refs/tags/detach-fixture"]);
    assert_eq!(tagged.strip_suffix(b"\n"), Some(head.as_str().as_bytes()));
    assert_applied(act(LocalAction::Detach(head.clone())));
    let detached = inspect().status;
    assert_eq!(detached.head.as_ref(), Some(&head));
    assert!(detached.branch.is_none());
    assert_applied(act(LocalAction::SwitchBranch {
        branch,
        carry_changes: false,
    }));
    assert_applied(act(LocalAction::ApplyStash(stash.clone())));
    assert_eq!(fs::read(root.join("README.md")).unwrap(), dirty);
    assert!(inspect().stashes.iter().any(|entry| entry.id == stash));
    fs::create_dir(root.join("ignore-test")).unwrap();
    fs::write(
        root.join("ignore-test/.gitignore"),
        b"# keep this ignore file\n",
    )
    .unwrap();
    fs::write(root.join("second [2].txt"), b"second selected file\n").unwrap();
    let paths = inspect()
        .status
        .changes
        .into_iter()
        .filter(|change| change.kind == ChangeKind::Untracked)
        .map(|change| change.path)
        .collect();
    assert_applied(act(LocalAction::Ignore {
        paths,
        scope: IgnoreScope::Path,
    }));
    assert_eq!(
        fs::read(root.join(".gitignore")).unwrap(),
        b"*.bak\n/file\\ \\[1\\].txt\n/second\\ \\[2\\].txt\n"
    );
    assert_eq!(
        fixture.run(
            &root,
            &["check-ignore", "--", "file [1].txt", "second [2].txt"]
        ),
        b"file [1].txt\nsecond [2].txt\n"
    );
    assert_eq!(
        fs::read(root.join("ignore-test/.gitignore")).unwrap(),
        b"# keep this ignore file\n"
    );
    assert!(
        inspect()
            .status
            .changes
            .iter()
            .any(|change| change.path.bytes() == b"ignore-test/.gitignore")
    );
    // Keep the remainder of the fixture on its original selection.
    fs::remove_file(root.join("ignore-test/.gitignore")).unwrap();
    fs::remove_dir(root.join("ignore-test")).unwrap();
    assert_applied(act(LocalAction::CreateTag {
        name: "test-tag".into(),
        commit: head.clone(),
    }));
    let result = act(LocalAction::CreateTag {
        name: "test-tag".into(),
        commit: head,
    });
    assert!(matches!(result, LocalOutcome::Inspect(_)), "{result:?}");

    fs::remove_file(root.join("README.md")).unwrap();
    fs::write(root.join("discard-1"), b"first untracked").unwrap();
    fs::write(root.join("discard-2"), b"second untracked").unwrap();
    let status = inspect().status;
    let mut paths = Vec::new();
    for name in [b"README.md".as_slice(), b"discard-1", b"discard-2"] {
        paths.push(
            status
                .changes
                .iter()
                .find(|change| change.path.bytes() == name)
                .unwrap()
                .clone(),
        );
    }
    let basis = fixture
        .git
        .capture_commit(&worktree, &status, &paths, &cancel)
        .unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let recycled = fixture.scratch.path().join("fixture-recycled-file");
    let reviewed_index = fixture
        .git
        .capture_index(&worktree, &status, &cancel)
        .unwrap();
    let outcome = fixture.git.discard_files(
        &worktree,
        &LocalRequest {
            expected: status,
            action: LocalAction::DiscardFiles {
                paths,
                basis: Some(basis),
                index: Some(reviewed_index),
                source: desktop_core::DiscardSource::Index,
            },
        },
        &cancel,
        |path| {
            if path.file_name().is_some_and(|name| name == "discard-1") {
                fs::rename(path, &recycled).map_err(|error| error.to_string())
            } else {
                Err("fixture trash is unavailable for the second file".into())
            }
        },
    );
    assert!(
        matches!(outcome, LocalOutcome::Inspect(ref message) if message.contains("completing 2 of 3")),
        "{outcome:?}"
    );
    assert_eq!(fs::read(recycled).unwrap(), b"first untracked");
    assert_eq!(
        fs::read(root.join("discard-2")).unwrap(),
        b"second untracked"
    );
    assert_eq!(
        fs::read(root.join("README.md")).unwrap(),
        b"# created repository\nNotes for the fixture\n"
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    let branch = inspect()
        .refs
        .into_iter()
        .find(|reference| reference.name == "refs/heads/primary")
        .unwrap();
    assert_applied(act(LocalAction::StashAndSwitch(branch)));
    let switched = inspect().status;
    assert_eq!(switched.branch.as_deref(), Some("primary"));
    let carried: Vec<_> = switched
        .changes
        .iter()
        .map(|change| change.path.bytes())
        .collect();
    assert_eq!(carried, [b"file [1].txt".as_slice(), b"second [2].txt"]);
    assert_eq!(fs::read(root.join("file [1].txt")).unwrap(), b"untracked\n");
    fs::write(root.join("unrelated.txt"), b"leave me\n").unwrap();
    fs::write(root.join("README.md"), b"keep the tracked edit\n").unwrap();
    let expected = inspect().status;
    let paths = vec![
        expected
            .changes
            .iter()
            .find(|change| change.path.bytes() == b"file [1].txt")
            .unwrap()
            .clone(),
    ];
    let basis = fixture
        .git
        .capture_commit(&worktree, &expected, &paths, &cancel)
        .unwrap();
    assert_applied(fixture.git.mutate_local(
        &worktree,
        &LocalRequest {
            expected,
            action: LocalAction::StashFiles {
                paths,
                basis: Some(basis),
            },
        },
        &cancel,
    ));
    assert!(!root.join("file [1].txt").exists());
    assert_eq!(
        fs::read(root.join("second [2].txt")).unwrap(),
        b"second selected file\n"
    );
    assert_eq!(fs::read(root.join("unrelated.txt")).unwrap(), b"leave me\n");
    assert_eq!(
        fs::read(root.join("README.md")).unwrap(),
        b"keep the tracked edit\n"
    );
}

#[test]
fn reviews_canonical_changes_and_applies_selected_patches_only_to_an_isolated_index() {
    use desktop_core::{ConflictSide, DiffQuery, GitPath};
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("diff fixture");
    fs::create_dir(&root).unwrap();
    fixture.run(
        &root,
        &["init", "--initial-branch=main", "--object-format=sha1"],
    );
    let path = root.join("tracked file.txt");
    let initial = b"line one\nbefore one\nkeep\nbefore two\nlast\n";
    fs::write(&path, initial).unwrap();
    let rename_base = b"Original content stays the same through the move.\n".repeat(20);
    fs::write(root.join("old name.txt"), &rename_base).unwrap();
    fixture.run(&root, &["add", "--", "tracked file.txt", "old name.txt"]);
    fixture.run(&root, &["commit", "-m", "root"]);
    fs::write(&path, b"line one\nafter one\nkeep\nbefore two\nlast\n").unwrap();
    fixture.run(&root, &["add", "--", "tracked file.txt"]);
    let working = b"line one\nafter one\nkeep\nafter two\nlast\n";
    fs::write(&path, working).unwrap();
    fs::write(root.join("-new.txt"), b"new text with no final newline").unwrap();
    fs::write(root.join("image.png"), b"\0binary bytes").unwrap();
    fixture.run(&root, &["mv", "old name.txt", "new name.txt"]);
    let mut renamed = rename_base;
    renamed.extend_from_slice(b"staged rename edit\n");
    fs::write(root.join("new name.txt"), &renamed).unwrap();
    fixture.run(&root, &["add", "--", "new name.txt"]);
    renamed.extend_from_slice(b"unstaged rename edit\n");
    fs::write(root.join("new name.txt"), &renamed).unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let inspected = fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    let review_path = |name: &[u8]| {
        let change = inspected
            .status
            .changes
            .iter()
            .find(|change| change.path.bytes() == name)
            .unwrap();
        fixture.git.diff_review(
            &worktree,
            &DiffQuery::Worktree {
                head: inspected.status.head.clone(),
                change: change.clone(),
                conflict: ConflictSide::Ours,
            },
            &cancel,
        )
    };
    let reviewed = review_path(b"tracked file.txt").unwrap();
    assert!(reviewed.selection_unavailable.is_none());
    assert!(
        reviewed
            .document
            .raw()
            .windows(b"+after two".len())
            .any(|bytes| bytes == b"+after two")
    );
    let chosen: BTreeSet<_> = reviewed
        .document
        .changed_lines()
        .filter(|id| {
            let bytes = reviewed
                .document
                .content(reviewed.document.line(*id).unwrap());
            matches!(bytes, b"before one" | b"after one")
        })
        .collect();
    assert_eq!(chosen.len(), 2);
    let plan = reviewed.document.selected_patch(&chosen).unwrap().unwrap();
    let isolated = fixture.scratch.path().join("isolated index");
    let command = || {
        let mut command = fixture.command(&root);
        command.env("GIT_INDEX_FILE", &isolated);
        command
    };
    assert!(
        command()
            .args(["read-tree", "HEAD"])
            .status()
            .unwrap()
            .success()
    );
    let apply = |bytes: &[u8]| {
        let mut child = command()
            .args(["apply", "--cached", "--whitespace=nowarn", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        command()
            .args(["show", ":tracked file.txt"])
            .output()
            .unwrap()
            .stdout
    };
    assert_eq!(
        apply(&plan.forward),
        b"line one\nafter one\nkeep\nbefore two\nlast\n"
    );
    assert_eq!(apply(&plan.reverse), initial);
    let new = review_path(b"-new.txt").unwrap();
    assert!(new.document.changed_lines().next().is_some());
    assert!(new.selection_unavailable.is_some());
    let binary = review_path(b"image.png").unwrap();
    assert!(binary.document.files.iter().any(|file| file.binary));
    assert_eq!(
        binary.images.unwrap().unwrap().after.unwrap(),
        b"\0binary bytes"
    );
    let rename = review_path(b"new name.txt").unwrap();
    assert_eq!(rename.document.files.len(), 2);
    assert!(rename.selection_unavailable.is_some());
    let patch = String::from_utf8_lossy(rename.document.raw());
    assert!(patch.contains("+staged rename edit") && patch.contains("+unstaged rename edit"));
    let commit = &inspected.history.commits[0];
    let root_query = DiffQuery::Commit {
        id: commit.id.clone(),
        first_parent: None,
        path: GitPath::new(b"tracked file.txt".to_vec()),
    };
    let root_patch = fixture
        .git
        .diff_review(&worktree, &root_query, &cancel)
        .unwrap();
    assert!(root_patch.document.changed_lines().next().is_some());
    let range = fixture
        .git
        .diff_review(
            &worktree,
            &DiffQuery::Revisions {
                base: None,
                tip: commit.id.clone(),
                path: root_query.path().clone(),
            },
            &cancel,
        )
        .unwrap();
    assert!(range.document.changed_lines().next().is_some());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(path).unwrap(), working);
    fs::write(root.join(".gitattributes"), b"* filter=fixture\n").unwrap();
    assert!(
        matches!(review_path(b"tracked file.txt"), Err(desktop_core::DiffError::Unavailable(message)) if message.contains("clean filter"))
    );
}

#[test]
fn history_pages_match_git_log_order_and_reject_stale_boundaries() {
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("paged-history");
    fs::create_dir(&root).unwrap();
    fixture.run(
        &root,
        &["init", "--initial-branch=main", "--object-format=sha1"],
    );

    let mut input = String::new();
    for mark in 1..=103 {
        let branch = if mark == 102 { "side" } else { "main" };
        writeln!(input, "commit refs/heads/{branch}\nmark :{mark}\ncommitter Fixture <fixture@example.invalid> {} +0000\ndata 4\nsame", 1_700_000_000 + mark).unwrap();
        match mark {
            1 => {}
            102 => writeln!(input, "from :50").unwrap(),
            103 => writeln!(input, "from :101\nmerge :102").unwrap(),
            _ => writeln!(input, "from :{}", mark - 1).unwrap(),
        }
        if mark == 102 || mark == 103 {
            let name = if mark == 102 { "side.txt" } else { "merge.txt" };
            writeln!(
                input,
                "M 100644 inline {name}\ndata 1\nx\nM 100644 inline repeated.txt\ndata 1\nx"
            )
            .unwrap();
        }
        input.push('\n');
    }
    let mut importer = fixture
        .command(&root)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    importer
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let result = importer.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let inspection = fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    assert_eq!(inspection.history.commits.len(), 100);
    assert_eq!(inspection.history.commits[0].parents.len(), 2);
    let side = inspection
        .history
        .commits
        .iter()
        .find(|commit| commit.id == inspection.history.commits[0].parents[1])
        .unwrap();
    let paths = fixture
        .git
        .changed_paths_for_commits(
            &worktree,
            &[inspection.history.commits[0].clone(), side.clone()],
            &cancel,
        )
        .unwrap();
    assert_eq!(
        paths
            .iter()
            .map(|change| change.path.bytes())
            .collect::<Vec<_>>(),
        [b"merge.txt".as_slice(), b"repeated.txt", b"side.txt"]
    );
    // Against its first parent the merge adds one line to each of merge.txt and repeated.txt.
    let (_, lines) = fixture
        .git
        .changed_paths_and_lines(&worktree, &[inspection.history.commits[0].clone()], &cancel)
        .unwrap();
    assert_eq!(lines, (2, 0));
    let cursor = inspection.history.next.as_ref().unwrap();
    let tail = fixture
        .git
        .history_page(&worktree, cursor, &cancel)
        .unwrap();
    assert_eq!(tail.offset, 100);
    assert_eq!(tail.commits.len(), 3);
    assert!(tail.next.is_none());
    // Git's default order, as Desktop shows history.
    let expected = fixture.run(&root, &["rev-list", "HEAD"]);
    let expected = std::str::from_utf8(&expected)
        .unwrap()
        .lines()
        .collect::<Vec<_>>();
    let observed = inspection
        .history
        .commits
        .iter()
        .chain(tail.commits.iter())
        .map(|commit| commit.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(observed, expected);
    // Put two commits on a distinct branch while leaving HEAD checked out on main.
    let fork = observed.last().unwrap();
    let tree = fixture.run(&root, &["rev-parse", "HEAD^{tree}"]);
    let tree = std::str::from_utf8(&tree).unwrap().trim();
    let first = fixture.run(&root, &["commit-tree", tree, "-p", fork, "-m", "base 1"]);
    let first = std::str::from_utf8(&first).unwrap().trim();
    let second = fixture.run(&root, &["commit-tree", tree, "-p", first, "-m", "base 2"]);
    let second = std::str::from_utf8(&second).unwrap().trim();
    // The branch name is also a real path in the working tree.
    fs::write(root.join("comparison"), b"working copy").unwrap();
    fixture.run(&root, &["branch", "comparison", second]);
    fixture.run(
        &root,
        &["update-ref", "refs/remotes/origin/topic/HEAD", second],
    );
    fixture.run(
        &root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/topic/HEAD",
        ],
    );
    let updated = fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    assert!(updated.refs.iter().any(|reference| {
        reference.name == "refs/remotes/origin/topic/HEAD" && reference.symbolic_target.is_none()
    }));
    assert!(updated.refs.iter().any(|reference| {
        reference.name == "refs/remotes/origin/HEAD"
            && reference.symbolic_target.as_deref() == Some("refs/remotes/origin/topic/HEAD")
    }));
    let refs_before = fixture.run(&root, &["show-ref"]);
    let range = ComparisonRange {
        head: inspection.status.head.clone().unwrap(),
        branch: "refs/heads/comparison".into(),
        base: desktop_core::ObjectId::parse(second.as_bytes(), worktree.object_format).unwrap(),
    };
    let comparison = fixture.git.compare(&worktree, &range, &cancel).unwrap();
    assert_eq!(comparison.ahead.0, 102);
    assert_eq!(comparison.behind.0, 2);
    assert!(comparison.ahead.1.local_only.contains(&range.head));
    assert!(comparison.behind.1.local_only.is_empty());
    assert_eq!(comparison.behind.1.commits[0].id.as_str(), second);
    assert_eq!(comparison.behind.1.commits[1].id.as_str(), first);
    assert_eq!(comparison.ahead.1.commits[0].parents.len(), 2);
    let comparison_cursor = comparison.ahead.1.next.as_ref().unwrap();
    let comparison_tail = fixture
        .git
        .comparison_page(
            &worktree,
            &range,
            ComparisonSide::Ahead,
            comparison_cursor,
            &cancel,
        )
        .unwrap();
    let actual = comparison
        .ahead
        .1
        .commits
        .iter()
        .chain(comparison_tail.commits.iter())
        .map(|commit| commit.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(actual, &observed[..observed.len() - 1]);
    assert_eq!(fixture.run(&root, &["show-ref"]), refs_before);
    assert_eq!(
        fixture.run(&root, &["symbolic-ref", "HEAD"]),
        b"refs/heads/main\n"
    );
    assert_eq!(fs::read(root.join("comparison")).unwrap(), b"working copy");
    fixture.run(&root, &["branch", "--force", "comparison", "HEAD"]);
    assert_eq!(
        fixture.git.comparison_page(
            &worktree,
            &range,
            ComparisonSide::Ahead,
            comparison_cursor,
            &cancel
        ),
        Err(Error::ComparisonChanged)
    );
    let wrong_boundary = desktop_core::HistoryCursor {
        boundary: inspection.history.commits[0].id.clone(),
        ..cursor.clone()
    };
    assert_eq!(
        fixture
            .git
            .history_page(&worktree, &wrong_boundary, &cancel),
        Err(Error::StaleHistoryCursor)
    );
    fixture.run(&root, &["commit", "--allow-empty", "-m", "moved HEAD"]);
    assert_eq!(
        fixture.git.history_page(&worktree, cursor, &cancel),
        Err(Error::ChangedWhileReading)
    );
}

#[test]
fn discovers_and_inspects_without_changing_head_index_refs_or_working_bytes() {
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("working tree");
    fs::create_dir(&root).unwrap();
    fixture.run(
        &root,
        &["init", "--initial-branch=main", "--object-format=sha1"],
    );
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("before.txt"), b"rename source\n").unwrap();
    fs::write(root.join("tracked.txt"), b"initial\n").unwrap();
    fixture.run(&root, &["add", "--", "before.txt", "tracked.txt"]);
    fixture.run(
        &root,
        &[
            "commit",
            "-m",
            "root",
            "-m",
            "Root body",
            "-m",
            "Reviewed-by: Fixture",
        ],
    );
    fixture.run(&root, &["branch", "another"]);
    fixture.run(&root, &["tag", "marker"]);
    fixture.run(&root, &["tag", "-a", "annotated", "-m", "Fixture tag"]);
    fixture.run(&root, &["mv", "--", "before.txt", "nested/after.txt"]);
    fs::write(root.join("tracked.txt"), b"staged\n").unwrap();
    fixture.run(&root, &["add", "--", "tracked.txt"]);
    fs::write(root.join("tracked.txt"), b"unstaged\n").unwrap();
    fs::write(root.join("nested/новый.txt"), b"untracked\n").unwrap();

    let before = |args: &[&str]| fixture.run(&root, args);
    let head = before(&["rev-parse", "HEAD"]);
    let refs = before(&["show-ref"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    let tracked = fs::read(root.join("tracked.txt")).unwrap();
    let expected_status = before(&[
        "--no-optional-locks",
        "status",
        "--untracked-files=all",
        "--branch",
        "--porcelain=2",
        "-z",
    ]);
    let cancel = CancelToken::default();
    let location = fixture.git.discover(&root.join("nested"), &cancel).unwrap();
    assert_eq!(location.root, root.canonicalize().unwrap());
    assert_eq!(location.object_format, ObjectFormat::Sha1);
    let inspection = fixture.git.inspect(location, &cancel).unwrap();
    assert_eq!(inspection.status.branch.as_deref(), Some("main"));
    assert_eq!(
        inspection.status.head.as_ref().unwrap().as_str().as_bytes(),
        head.strip_suffix(b"\n").unwrap()
    );
    assert_eq!(inspection.status.changes.len(), 3);
    assert!(
        inspection
            .status
            .changes
            .iter()
            .any(|change| change.kind == ChangeKind::Renamed
                && change.path.bytes() == b"nested/after.txt"
                && change.original.as_ref().unwrap().bytes() == b"before.txt")
    );
    assert!(
        inspection
            .status
            .changes
            .iter()
            .any(|change| change.index == b'M' && change.worktree == b'M')
    );
    assert!(
        inspection
            .status
            .changes
            .iter()
            .any(|change| change.path.bytes() == "nested/новый.txt".as_bytes())
    );
    assert!(
        inspection
            .refs
            .iter()
            .filter(|reference| reference.tag_commit == inspection.status.head)
            .count()
            == 2
    );
    let commit = &inspection.history.commits[0];
    assert_eq!(commit.summary, "root");
    assert!(commit.body.starts_with("Root body"));
    assert_eq!(commit.trailers, [("Reviewed-by".into(), "Fixture".into())]);
    assert!(commit.parents.is_empty());
    assert_eq!(
        fixture
            .git
            .changed_paths(&inspection.worktree, commit, &cancel)
            .unwrap()
            .len(),
        2
    );

    assert_eq!(before(&["rev-parse", "HEAD"]), head);
    assert_eq!(before(&["show-ref"]), refs);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("tracked.txt")).unwrap(), tracked);
    assert_eq!(
        before(&[
            "--no-optional-locks",
            "status",
            "--untracked-files=all",
            "--branch",
            "--porcelain=2",
            "-z"
        ]),
        expected_status
    );
}

#[test]
fn local_reads_a_conflict_and_refuses_discard_in_a_dirty_nested_submodule() {
    let fixture = Fixture::new();
    let base = fixture.scratch.path();
    let root = base.join("conflict");
    let source = base.join("submodule-source");
    for directory in [&root, &source] {
        fs::create_dir(directory).unwrap();
        fixture.run(
            directory,
            &["init", "--initial-branch=main", "--object-format=sha1"],
        );
    }
    fs::write(source.join("nested.txt"), b"original\n").unwrap();
    fixture.run(&source, &["add", "--", "nested.txt"]);
    fixture.run(&source, &["commit", "-m", "nested"]);
    fixture.run(
        &root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--",
            source.to_str().unwrap(),
            "nested/vendor",
        ],
    );
    fs::write(root.join("clash.txt"), b"original\n").unwrap();
    fixture.run(&root, &["add", "--", "clash.txt"]);
    fixture.run(&root, &["commit", "-m", "main and submodule"]);
    fixture.run(&root, &["switch", "-c", "other"]);
    fs::write(root.join("clash.txt"), b"other\n").unwrap();
    fixture.run(&root, &["commit", "-am", "other"]);
    fixture.run(&root, &["switch", "main"]);
    fs::write(root.join("clash.txt"), b"main\n").unwrap();
    fixture.run(&root, &["commit", "-am", "main"]);
    fs::write(root.join("nested/vendor/nested.txt"), b"modified\n").unwrap();
    fs::write(root.join("nested/vendor/new.txt"), b"untracked\n").unwrap();
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let status = fixture
        .git
        .inspect(worktree.clone(), &cancel)
        .unwrap()
        .status;
    let submodule = status
        .changes
        .iter()
        .find(|change| change.path.bytes() == b"nested/vendor")
        .unwrap()
        .clone();
    for source in [
        desktop_core::DiscardSource::Index,
        desktop_core::DiscardSource::Head,
    ] {
        assert!(!source.supports(&submodule));
    }
    let staged = fixture
        .git
        .capture_index(&worktree, &status, &cancel)
        .unwrap();
    let index_before = fs::read(root.join(".git/index")).unwrap();
    let result = fixture.git.discard_files(
        &worktree,
        &desktop_core::LocalRequest {
            expected: status,
            action: desktop_core::LocalAction::DiscardFiles {
                paths: vec![submodule],
                basis: Some(desktop_core::CommitBasis(Vec::new())),
                index: Some(staged),
                source: desktop_core::DiscardSource::Index,
            },
        },
        &cancel,
        |_| panic!("a dirty nested repo must never be recycled"),
    );
    assert!(
        matches!(result, desktop_core::LocalOutcome::Refused(_)),
        "{result:?}"
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index_before);
    assert_eq!(
        fs::read(root.join("nested/vendor/nested.txt")).unwrap(),
        b"modified\n"
    );
    assert_eq!(
        fs::read(root.join("nested/vendor/new.txt")).unwrap(),
        b"untracked\n"
    );
    let conflict = fixture
        .command(&root)
        .args(["merge", "other"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(1));
    let index = fs::read(root.join(".git/index")).unwrap();
    let inspected = fixture.git.inspect(worktree, &cancel).unwrap();
    let operation = inspected.operation.unwrap();
    assert_eq!(operation.kind, desktop_core::OperationKind::Merge);
    assert_eq!(operation.phase, desktop_core::OperationPhase::Conflicts);
    assert_eq!(operation.conflicts, 1);
    assert_eq!(operation.commits.len(), 1);
    assert!(inspected.status.changes.iter().any(|change| {
        change.path.bytes() == b"clash.txt"
            && change.kind == ChangeKind::Conflicted
            && (change.index, change.worktree) == (b'U', b'U')
    }));
    assert!(inspected.status.changes.iter().any(|change| {
        change.path.bytes() == b"nested/vendor" && change.submodule == Some(*b"S.MU")
    }));
    let clash = inspected
        .status
        .changes
        .iter()
        .find(|change| change.kind == ChangeKind::Conflicted)
        .unwrap();
    for side in [
        desktop_core::ConflictSide::Ours,
        desktop_core::ConflictSide::Theirs,
        desktop_core::ConflictSide::Base,
    ] {
        let review = fixture
            .git
            .diff_review(
                &inspected.worktree,
                &desktop_core::DiffQuery::Worktree {
                    head: inspected.status.head.clone(),
                    change: clash.clone(),
                    conflict: side,
                },
                &cancel,
            )
            .unwrap();
        assert!(review.document.changed_lines().next().is_some());
        assert!(review.selection_unavailable.is_some());
    }
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

#[test]
fn missing_history_leaves_status_available_and_retries_after_the_object_returns() {
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("history recovery");
    fs::create_dir(&root).unwrap();
    fixture.run(
        &root,
        &["init", "--initial-branch=main", "--object-format=sha1"],
    );
    fixture.run(&root, &["commit", "--allow-empty", "-m", "published"]);
    fixture.run(&root, &["switch", "-c", "topic"]);
    fixture.run(&root, &["switch", "main"]);
    fixture.run(&root, &["commit", "--allow-empty", "-m", "local work"]);
    fixture.run(&root, &["update-ref", "refs/remotes/origin/main", "HEAD^"]);
    fixture.run(
        &root,
        &[
            "config",
            "remote.origin.url",
            "https://example.invalid/fixture",
        ],
    );
    fixture.run(
        &root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    fixture.run(&root, &["config", "branch.main.remote", "origin"]);
    fixture.run(&root, &["config", "branch.main.merge", "refs/heads/main"]);
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let before = fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    assert_eq!(
        before.recent_branches,
        ["refs/heads/main", "refs/heads/topic"]
    );
    assert_eq!(
        *before.history.local_only,
        [before.history.commits[0].id.clone()].into()
    );
    assert_eq!(before.status.divergence, Some((1, 0)));
    fixture.run(&root, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert!(
        fixture
            .git
            .inspect(worktree.clone(), &cancel)
            .unwrap()
            .status
            .divergence
            .is_none()
    );
    fixture.run(&root, &["branch", "-D", "topic"]);
    let parent = before.history.commits[1].id.as_str();
    let loose = root
        .join(".git/objects")
        .join(&parent[..2])
        .join(&parent[2..]);
    let recovery = fixture.scratch.path().join("saved fixture object");
    fs::rename(&loose, &recovery).unwrap();
    fs::write(root.join("still-readable.txt"), b"working tree").unwrap();
    let unavailable = fixture.git.inspect(worktree.clone(), &cancel).unwrap();
    assert!(unavailable.history_error.is_some());
    assert!(unavailable.history.commits.is_empty());
    assert_eq!(
        unavailable.status.changes[0].path.bytes(),
        b"still-readable.txt"
    );
    assert!(!loose.exists());
    fs::rename(recovery, loose).unwrap();
    let recovered = fixture.git.inspect(worktree, &cancel).unwrap();
    assert!(recovered.history_error.is_none());
    assert_eq!(recovered.history.commits.len(), 2);
}

#[test]
fn distinguishes_linked_detached_unborn_bare_and_cancelled_reads() {
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("main");
    let bare = fixture.scratch.path().join("bare");
    let linked = fixture.scratch.path().join("linked");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&bare).unwrap();
    fixture.run(
        &root,
        &["init", "--initial-branch=main", "--object-format=sha256"],
    );
    let cancel = CancelToken::default();
    let main = fixture.git.discover(&root, &cancel).unwrap();
    let initial = fixture.git.inspect(main.clone(), &cancel).unwrap();
    assert_eq!(main.object_format, ObjectFormat::Sha256);
    assert!(initial.status.head.is_none() && initial.history.commits.is_empty());
    fixture.run(&root, &["commit", "--allow-empty", "-m", "same"]);
    fixture.run(&root, &["commit", "--allow-empty", "-m", "same"]);
    fixture.run(
        &root,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let other = fixture.git.discover(&linked, &cancel).unwrap();
    let (recorded_main, common) = fixture
        .git
        .linked_main_from_git_dir(&other.git_dir, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(recorded_main.canonicalize().unwrap(), main.root);
    assert_eq!(common, main.git_dir);
    assert_eq!(
        fixture
            .git
            .main_worktree(&other, &cancel)
            .unwrap()
            .unwrap()
            .canonicalize()
            .unwrap(),
        main.root
    );
    assert_ne!(main.root, other.root);
    assert_ne!(main.git_dir, other.git_dir);
    assert_eq!(main.common_dir, other.common_dir);
    let inspection = fixture.git.inspect(other, &cancel).unwrap();
    assert!(inspection.status.branch.is_none());
    assert_eq!(inspection.history.commits.len(), 2);
    assert_ne!(
        inspection.history.commits[0].id,
        inspection.history.commits[1].id
    );
    assert_eq!(inspection.history.commits[0].id.as_str().len(), 64);
    fixture.run(&bare, &["init", "--bare"]);
    assert!(matches!(
        fixture.git.discover(&bare, &cancel),
        Err(Error::Bare)
    ));
    cancel.cancel();
    assert!(matches!(
        fixture.git.inspect(main, &cancel),
        Err(Error::Cancelled)
    ));
}

#[test]
fn undo_takes_back_unpushed_commits_on_a_tracking_branch_and_merges() {
    use desktop_core::{LocalAction, LocalOutcome, LocalRequest};
    let fixture = Fixture::new();
    let origin = fixture.scratch.path().join("undo origin");
    let root = fixture.scratch.path().join("undo clone");
    fs::create_dir(&origin).unwrap();
    fixture.run(&origin, &["init", "--bare", "--initial-branch=main"]);
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", "Undo Author"),
        ("user.email", "undo@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "fixture-no-hooks"),
    ] {
        fixture.run(&root, &["config", "--local", key, value]);
    }
    fs::write(root.join("file.txt"), "base\n").unwrap();
    fixture.run(&root, &["add", "file.txt"]);
    fixture.run(&root, &["commit", "-m", "Published"]);
    fixture.run(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    fixture.run(&root, &["push", "-u", "origin", "main"]);
    let published = fixture.run(&root, &["rev-parse", "HEAD"]);

    let token = CancelToken::default();
    let worktree = fixture.git.discover(&root, &token).unwrap();
    let inspect = || {
        fixture
            .git
            .inspect(worktree.clone(), &token)
            .unwrap()
            .status
    };
    let undo = || {
        fixture.git.mutate_local(
            &worktree,
            &LocalRequest {
                expected: inspect(),
                action: LocalAction::UndoCommit,
            },
            &token,
        )
    };

    // A merge of a side branch, not yet pushed, on a branch that tracks origin/main.
    fixture.run(&root, &["checkout", "-b", "side"]);
    fs::write(root.join("side.txt"), "side\n").unwrap();
    fixture.run(&root, &["add", "side.txt"]);
    fixture.run(&root, &["commit", "-m", "Side work"]);
    fixture.run(&root, &["checkout", "main"]);
    fs::write(root.join("file.txt"), "base\nlocal\n").unwrap();
    fixture.run(&root, &["commit", "-am", "Local work"]);
    let local = fixture.run(&root, &["rev-parse", "HEAD"]);
    fixture.run(&root, &["merge", "--no-ff", "-m", "Merge side", "side"]);
    fixture.run(&root, &["branch", "-D", "side"]);
    assert!(inspect().upstream.is_some());

    let undone = undo();
    assert!(
        matches!(undone, LocalOutcome::Undone { ref summary, .. } if summary == "Merge side"),
        "{undone:?}"
    );
    assert_eq!(fixture.run(&root, &["rev-parse", "HEAD"]), local);
    assert_eq!(fs::read(root.join("side.txt")).unwrap(), b"side\n");

    fixture.run(&root, &["add", "side.txt"]);
    fixture.run(&root, &["stash"]);
    let undone = undo();
    assert!(
        matches!(undone, LocalOutcome::Undone { ref summary, .. } if summary == "Local work"),
        "{undone:?}"
    );
    assert_eq!(fixture.run(&root, &["rev-parse", "HEAD"]), published);
    assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"base\nlocal\n");

    // The pushed commit stays.
    fixture.run(&root, &["checkout", "--", "file.txt"]);
    let refused = undo();
    assert!(matches!(refused, LocalOutcome::Refused(_)), "{refused:?}");
    assert_eq!(fixture.run(&root, &["rev-parse", "HEAD"]), published);
}

#[test]
fn ignoring_folders_and_changed_files_adds_rules() {
    use desktop_core::{GitPath, IgnoreScope, LocalAction, LocalOutcome, LocalRequest};
    let fixture = Fixture::new();
    let root = fixture.scratch.path().join("ignore rules");
    fs::create_dir_all(root.join("one/two")).unwrap();
    fixture.run(&root, &["init", "-b", "main"]);
    fs::write(root.join("one/two/tracked.log"), "first\n").unwrap();
    fixture.run(&root, &["add", "."]);
    fixture.run(&root, &["commit", "-m", "base"]);
    fs::write(root.join("one/two/tracked.log"), "changed\n").unwrap();
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&root, &cancel).unwrap();
    let ignore = |scope| {
        let request = LocalRequest {
            expected: fixture.git.status(&worktree, &cancel).unwrap(),
            action: LocalAction::Ignore {
                paths: vec![GitPath::new(b"one/two/tracked.log".to_vec())],
                scope,
            },
        };
        fixture.git.mutate_local(&worktree, &request, &cancel)
    };
    for scope in [
        IgnoreScope::Folder { up: 0 },
        IgnoreScope::Folder { up: 1 },
        IgnoreScope::Extension,
    ] {
        let outcome = ignore(scope);
        assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    }
    let outcome = ignore(IgnoreScope::Folder { up: 2 });
    assert!(matches!(outcome, LocalOutcome::Refused(_)), "{outcome:?}");
    assert_eq!(
        fs::read(root.join(".gitignore")).unwrap(),
        b"/one/two/\n/one/\n*.log\n"
    );
}

/// A repository on `main` with the given files committed, and a way to run local actions in it.
fn local_repository(
    fixture: &Fixture,
    name: &str,
    files: &[(&str, &str)],
) -> (PathBuf, desktop_core::Worktree) {
    let root = fixture.scratch.path().join(name);
    fs::create_dir(&root).unwrap();
    fixture.run(&root, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Fixture Author"),
        ("user.email", "fixture@example.invalid"),
        ("core.autocrlf", "false"),
    ] {
        fixture.run(&root, &["config", "--local", key, value]);
    }
    for (path, contents) in files {
        fs::write(root.join(path), contents).unwrap();
    }
    fixture.run(&root, &["add", "."]);
    fixture.run(&root, &["commit", "-m", "base"]);
    let worktree = fixture
        .git
        .discover(&root, &CancelToken::default())
        .unwrap();
    (root, worktree)
}

fn act(
    fixture: &Fixture,
    worktree: &desktop_core::Worktree,
    action: desktop_core::LocalAction,
) -> desktop_core::LocalOutcome {
    let cancel = CancelToken::default();
    let expected = fixture.git.status(worktree, &cancel).unwrap();
    fixture.git.mutate_local(
        worktree,
        &desktop_core::LocalRequest { expected, action },
        &cancel,
    )
}

#[test]
fn checkouts_keep_ignored_files_that_the_target_tracks() {
    use desktop_core::{LocalAction, LocalOutcome};
    let fixture = Fixture::new();
    let (root, worktree) = local_repository(
        &fixture,
        "ignored checkout",
        &[(".gitignore", "local.json\n"), ("file.txt", "base\n")],
    );
    let origin = fixture.scratch.path().join("ignored origin");
    fs::create_dir(&origin).unwrap();
    fixture.run(&origin, &["init", "--bare", "-b", "main"]);
    fixture.run(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    fixture.run(&root, &["switch", "-c", "other"]);
    fs::write(root.join("local.json"), "tracked\n").unwrap();
    fixture.run(&root, &["add", "--force", "local.json"]);
    fixture.run(&root, &["commit", "-m", "track it"]);
    fixture.run(&root, &["push", "origin", "other:remote-only"]);
    fixture.run(&root, &["switch", "main"]);
    fs::write(root.join("local.json"), "mine\n").unwrap();

    let refs = fixture
        .git
        .inspect(worktree.clone(), &CancelToken::default())
        .unwrap()
        .refs;
    let find = |name: &str| {
        refs.iter()
            .find(|reference| reference.name == name)
            .unwrap()
            .clone()
    };
    let other = find("refs/heads/other");
    let refused = |action| {
        let outcome = act(&fixture, &worktree, action);
        assert!(
            matches!(outcome, LocalOutcome::Refused(_) | LocalOutcome::Inspect(_)),
            "{outcome:?}"
        );
        assert_eq!(fs::read(root.join("local.json")).unwrap(), b"mine\n");
        assert_eq!(fixture.run(&root, &["branch", "--show-current"]), b"main\n");
    };
    refused(LocalAction::SwitchBranch {
        branch: other.clone(),
        carry_changes: false,
    });
    refused(LocalAction::Detach(other.object.clone()));
    refused(LocalAction::CheckoutTracking(find(
        "refs/remotes/origin/remote-only",
    )));
    fs::write(root.join("file.txt"), "changed\n").unwrap();
    refused(LocalAction::StashAndSwitch(other.clone()));

    fs::remove_file(root.join("local.json")).unwrap();
    let outcome = act(
        &fixture,
        &worktree,
        LocalAction::SwitchBranch {
            branch: other,
            carry_changes: false,
        },
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(fs::read(root.join("local.json")).unwrap(), b"tracked\n");
}

#[test]
fn undo_keeps_index_flags() {
    use desktop_core::{LocalAction, LocalOutcome};
    let fixture = Fixture::new();
    let (root, worktree) = local_repository(
        &fixture,
        "undo flags",
        &[
            ("assumed", "a\n"),
            ("skipped", "s\n"),
            ("file.txt", "base\n"),
        ],
    );
    fixture.run(&root, &["update-index", "--assume-unchanged", "assumed"]);
    fixture.run(&root, &["update-index", "--skip-worktree", "skipped"]);
    fs::write(root.join("assumed"), "local\n").unwrap();
    fs::remove_file(root.join("skipped")).unwrap();
    fs::write(root.join("file.txt"), "changed\n").unwrap();
    fs::write(root.join("new.txt"), "new\n").unwrap();
    fixture.run(&root, &["add", "file.txt", "new.txt"]);
    fixture.run(&root, &["commit", "-m", "change"]);

    let outcome = act(&fixture, &worktree, LocalAction::UndoCommit);
    assert!(
        matches!(outcome, LocalOutcome::Undone { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fixture.run(&root, &["ls-files", "-v"]),
        b"h assumed\nH file.txt\nS skipped\n"
    );
    assert_eq!(
        fixture.run(&root, &["status", "--porcelain"]),
        b" M file.txt\n?? new.txt\n"
    );
    assert_eq!(fs::read(root.join("assumed")).unwrap(), b"local\n");
}

#[test]
fn discarding_some_lines_keeps_the_other_changes() {
    use desktop_core::{ConflictSide, DiffQuery, LocalAction, LocalOutcome, PartialSelection};
    let fixture = Fixture::new();
    let far = "far\n".repeat(200);
    let original = format!("first\nold A\nmiddle\nold B\nlast\n{far}old C\nkeep\nend");
    let (root, worktree) = local_repository(&fixture, "discard lines", &[("file.txt", &original)]);
    let changed =
        format!("top\nfirst\nnew A\nmiddle\nnew B\nmore B\nlast\n{far}new C\nkeep\nlast end");
    // The changed lines to discard, and the file that leaves.
    let discard = |lines: &[&str], expected: Option<String>| {
        fs::write(root.join("file.txt"), &changed).unwrap();
        let cancel = CancelToken::default();
        let status = fixture.git.status(&worktree, &cancel).unwrap();
        let query = DiffQuery::Worktree {
            head: status.head.clone(),
            change: status.changes[0].clone(),
            conflict: ConflictSide::default(),
        };
        let review = fixture.git.diff_review(&worktree, &query, &cancel).unwrap();
        let document = &review.document;
        let selected = document
            .changed_lines()
            .filter(|id| {
                let content = document.content(document.line(*id).unwrap());
                lines.iter().any(|line| line.as_bytes() == content)
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(selected.len(), lines.len());
        let outcome = act(
            &fixture,
            &worktree,
            LocalAction::DiscardLines(PartialSelection {
                query,
                reviewed_patch: document.raw().to_vec(),
                lines: selected,
            }),
        );
        let file = fs::read_to_string(root.join("file.txt")).unwrap();
        if let Some(expected) = expected {
            assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
            assert_eq!(file, expected);
        } else {
            assert!(matches!(outcome, LocalOutcome::Refused(_)), "{outcome:?}");
            assert_eq!(file, changed);
        }
    };
    discard(&["old A", "new A"], Some(changed.replace("new A", "old A")));
    discard(&["more B"], Some(changed.replace("more B\n", "")));
    discard(
        &["old B"],
        Some(changed.replace("new B\n", "old B\nnew B\n")),
    );
    // Two separate parts of the file, the second one at its end.
    discard(
        &["top", "end", "last end"],
        Some(changed.replace("top\n", "").replace("last end", "end")),
    );
    // A line without an ending cannot be put back in front of another.
    discard(&["end"], None);
}

/// Commits the named changes as the app does, keeping what is staged when `preserve` is set.
fn commit_changes(
    fixture: &Fixture,
    git: &Git,
    worktree: &desktop_core::Worktree,
    names: &[&str],
    preserve: bool,
) -> desktop_core::LocalOutcome {
    use desktop_core::{CommitIntent, CommitSelection, LocalAction, LocalRequest, WorkingIndex};
    let cancel = CancelToken::default();
    let expected = fixture.git.status(worktree, &cancel).unwrap();
    let whole: Vec<_> = expected
        .changes
        .iter()
        .filter(|change| {
            names
                .iter()
                .any(|name| change.path.bytes() == name.as_bytes())
        })
        .cloned()
        .collect();
    assert_eq!(whole.len(), names.len());
    let basis = git
        .capture_commit(worktree, &expected, &whole, &cancel)
        .unwrap();
    let index = if preserve {
        WorkingIndex::Preserve(Some(
            git.capture_index(worktree, &expected, &cancel).unwrap(),
        ))
    } else {
        WorkingIndex::Clean
    };
    git.mutate_local(
        worktree,
        &LocalRequest {
            expected,
            action: LocalAction::Commit(CommitIntent {
                attribution: None,
                summary: "Commit with hooks".into(),
                body: String::new(),
                coauthors: Vec::new(),
                sign_off: false,
                amend: false,
                allow_empty: false,
                selection: CommitSelection::Working {
                    whole,
                    basis: Some(basis),
                    partial: Vec::new(),
                    index,
                },
            }),
        },
        &cancel,
    )
}

fn install_hook(fixture: &Fixture, root: &Path, name: &str, script: &str) {
    fixture.run(root, &["config", "--local", "core.hooksPath", ".git/hooks"]);
    let hook = root.join(".git/hooks").join(name);
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn a_commit_hook_may_change_the_commit() {
    use desktop_core::LocalOutcome;
    let fixture = Fixture::new();
    let (root, worktree) = local_repository(
        &fixture,
        "hooked commit",
        &[("a.txt", "one\n"), ("b.txt", "base\n"), ("c.txt", "base\n")],
    );
    // As a formatter does, the hook rewrites the committed file.
    install_hook(
        &fixture,
        &root,
        "pre-commit",
        "printf 'FORMATTED\\n' > a.txt\ngit add a.txt",
    );
    fs::write(root.join("a.txt"), "two\n").unwrap();
    let outcome = commit_changes(&fixture, &fixture.git, &worktree, &["a.txt"], false);
    assert!(
        matches!(&outcome, LocalOutcome::Applied(message)
            if message.contains("hook") && !message.contains("not selected")),
        "{outcome:?}"
    );
    assert_eq!(fixture.run(&root, &["show", "HEAD:a.txt"]), b"FORMATTED\n");
    assert_eq!(fixture.run(&root, &["status", "--porcelain"]), b"");

    // Staged work the commit leaves out stays staged.
    fs::write(root.join("a.txt"), "three\n").unwrap();
    fs::write(root.join("b.txt"), "staged\n").unwrap();
    fixture.run(&root, &["add", "b.txt"]);
    install_hook(
        &fixture,
        &root,
        "pre-commit",
        "printf 'FORMATTED AGAIN\\n' > a.txt\ngit add a.txt",
    );
    let outcome = commit_changes(&fixture, &fixture.git, &worktree, &["a.txt"], true);
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(
        fixture.run(&root, &["show", "HEAD:a.txt"]),
        b"FORMATTED AGAIN\n"
    );
    assert_eq!(
        fixture.run(&root, &["status", "--porcelain"]),
        b"M  b.txt\n"
    );
    fixture.run(&root, &["reset", "--hard"]);

    // A file the hook adds is named.
    fs::write(root.join("a.txt"), "four\n").unwrap();
    fs::write(root.join("c.txt"), "hook\n").unwrap();
    install_hook(&fixture, &root, "pre-commit", "git add c.txt");
    let outcome = commit_changes(&fixture, &fixture.git, &worktree, &["a.txt"], false);
    assert!(
        matches!(&outcome, LocalOutcome::Applied(message)
            if message.contains("not selected") && message.contains("c.txt")),
        "{outcome:?}"
    );
    assert_eq!(fixture.run(&root, &["show", "HEAD:c.txt"]), b"hook\n");
    assert_eq!(fixture.run(&root, &["status", "--porcelain"]), b"");
    assert!(!root.join(".git/desktop-native-index-recovery").exists());

    // Another commit on top is not the one that was asked for.
    fs::remove_file(root.join(".git/hooks/pre-commit")).unwrap();
    install_hook(
        &fixture,
        &root,
        "post-commit",
        "git -c core.hooksPath=none commit --quiet --allow-empty -m foreign",
    );
    fs::write(root.join("a.txt"), "five\n").unwrap();
    let outcome = commit_changes(&fixture, &fixture.git, &worktree, &["a.txt"], false);
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
}

#[test]
fn recovery_accepts_a_commit_its_hook_changed() {
    use desktop_core::{LocalAction, LocalOutcome};
    let fixture = Fixture::new();
    let cancel = CancelToken::default();
    let (root, worktree) = local_repository(
        &fixture,
        "hooked recovery",
        &[("a.txt", "one\n"), ("b.txt", "base\n")],
    );
    install_hook(
        &fixture,
        &root,
        "pre-commit",
        "printf 'FORMATTED\\n' > a.txt\ngit add a.txt",
    );
    fs::write(root.join("a.txt"), "two\n").unwrap();
    let interrupted = Git::new(fixture.executable.clone(), Arc::new(LostCommitResult));
    let outcome = commit_changes(&fixture, &interrupted, &worktree, &["a.txt"], false);
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    let tip = fixture.git.status(&worktree, &cancel).unwrap().head;

    // Other staged work is not the app's to drop.
    fs::write(root.join("b.txt"), "staged\n").unwrap();
    fixture.run(&root, &["add", "b.txt"]);
    let review = fixture.git.recovery_review(&worktree, &cancel).unwrap();
    assert!(review.blocking_reason.is_some());
    fixture.run(&root, &["reset", "HEAD~1", "--", "b.txt"]);
    fs::write(root.join("b.txt"), "base\n").unwrap();

    let review = fixture.git.recovery_review(&worktree, &cancel).unwrap();
    assert_eq!(review.blocking_reason, None);
    assert_eq!(review.hook_changes.len(), 1);
    assert_eq!(review.hook_changes[0].bytes(), b"a.txt");
    let outcome = act(
        &fixture,
        &worktree,
        LocalAction::ClearRecovery(review.record),
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
    assert_eq!(fixture.git.status(&worktree, &cancel).unwrap().head, tip);
    assert_eq!(fixture.run(&root, &["status", "--porcelain"]), b"");
    assert!(!root.join(".git/desktop-native-index-recovery").exists());
}

#[test]
fn a_new_file_at_a_staged_deletion_shows_its_own_contents() {
    use desktop_core::{ConflictSide, DiffQuery};
    let fixture = Fixture::new();
    let cancel = CancelToken::default();
    let (root, worktree) = local_repository(&fixture, "twin records", &[("main.txt", "old\n")]);
    fixture.run(&root, &["rm", "--cached", "main.txt"]);
    fs::write(root.join("main.txt"), "new contents\n").unwrap();
    let status = fixture.git.status(&worktree, &cancel).unwrap();
    assert_eq!(status.changes.len(), 2);
    assert_ne!(status.changes[0].key(), status.changes[1].key());
    let change = status
        .changes
        .iter()
        .find(|change| change.kind == ChangeKind::Untracked)
        .unwrap()
        .clone();
    let review = fixture
        .git
        .diff_review(
            &worktree,
            &DiffQuery::Worktree {
                head: status.head.clone(),
                change,
                conflict: ConflictSide::default(),
            },
            &cancel,
        )
        .unwrap();
    let patch = String::from_utf8_lossy(review.document.raw());
    assert!(patch.contains("+new contents"), "{patch}");
    assert!(!patch.contains("-old"), "{patch}");
}

#[test]
fn changes_are_sorted_without_regard_to_case() {
    let fixture = Fixture::new();
    let (root, worktree) = local_repository(&fixture, "sorted", &[("base.txt", "base\n")]);
    for name in ["Zebra.txt", "fresh.txt", "Alpha.txt"] {
        fs::write(root.join(name), "new\n").unwrap();
    }
    let status = fixture
        .git
        .status(&worktree, &CancelToken::default())
        .unwrap();
    let names: Vec<_> = status
        .changes
        .iter()
        .map(|change| change.path.to_string())
        .collect();
    assert_eq!(names, ["Alpha.txt", "fresh.txt", "Zebra.txt"]);
}

#[test]
fn a_new_repository_starts_with_a_commit() {
    let fixture = Fixture::new();
    let cancel = CancelToken::default();
    let folder = fixture.scratch.path().canonicalize().unwrap();
    let create = |git: &Git, name: &str| {
        let path = folder.join(name);
        let request = desktop_core::CreateRepository {
            path: path.clone(),
            title: name.into(),
            branch: "main".into(),
            readme: true,
            description: String::new(),
            existing_folder: false,
            ignore_rules: String::new(),
            license: None,
            initial_commit: true,
        };
        let remaining = git.create_repository(&path, &request, &cancel).unwrap();
        (path, remaining)
    };
    let (root, remaining) = create(&fixture.git, "Field Notes");
    assert_eq!(remaining, None);
    assert_eq!(
        fixture.run(&root, &["log", "--format=%s"]),
        b"Initial commit\n"
    );
    assert_eq!(
        fixture.run(&root, &["ls-files"]),
        b".gitattributes\nREADME.md\n"
    );
    assert_eq!(fixture.run(&root, &["status", "--porcelain"]), b"");

    // Without the commit the repository stays, and nothing is left staged.
    let refused = Git::new(
        fixture.executable.clone(),
        Arc::new(InterruptGit {
            command: "commit",
            after: false,
        }),
    );
    let (root, remaining) = create(&refused, "No author");
    assert!(remaining.is_some_and(|text| text.contains("initial commit failed")));
    assert_eq!(fixture.run(&root, &["ls-files"]), b"");
    assert!(root.join("README.md").exists());
}
