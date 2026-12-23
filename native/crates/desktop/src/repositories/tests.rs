use super::*;
use desktop_core::{
    CommandOutput, CommandSpec, CommitIntent, CommitSelection, LocalAction, ProcessError,
    ProcessExecutor,
};
use desktop_platform::{NativeProcess, resolve_git};
use std::{fs, io, process::Command, sync::mpsc, thread};

struct PauseCommit {
    entered: mpsc::Sender<()>,
    resume: Mutex<mpsc::Receiver<()>>,
}

#[cfg(windows)]
#[test]
#[ignore = "requires the compiled offline Copilot application peer"]
fn native_copilot_app_receives_one_reviewed_repository_path() {
    let supplied = std::env::var_os("DESKTOP_NATIVE_TEST_COPILOT_APP").expect("offline app peer");
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let repository = root.join("repository with spaces");
    let profile = root.join("profile");
    fs::create_dir(&repository).unwrap();
    fs::create_dir(&profile).unwrap();
    let peer = root.join("copilot-fixture.exe");
    fs::copy(supplied, &peer).unwrap();
    let executable = resolve_git(None, root).unwrap().path;
    assert!(
        Command::new(&executable)
            .current_dir(&repository)
            .args(["init", "-b", "main"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let service = GitRepositories {
        git: Git::new(executable, Arc::new(NativeProcess)),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    };
    let cancel = CancelToken::default();
    let registration = service.open(&repository, &cancel).unwrap();
    service
        .launch_tool(
            &registration,
            desktop_core::ToolLaunch::Copilot(Some(peer)),
            &cancel,
        )
        .unwrap();
    let received = fs::read_to_string(root.join("copilot-app-handoff")).unwrap();
    assert_eq!(
        desktop_platform::directory_identity(Path::new(&received)).unwrap(),
        desktop_platform::directory_identity(&repository).unwrap(),
    );
}

struct InterruptAssistedCleanup {
    original_index: Vec<u8>,
    displaced: Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>>,
}

impl ProcessExecutor for InterruptAssistedCleanup {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError> {
        if spec.arguments.iter().any(|arg| arg == "status") {
            let git = spec.directory.join(".git");
            let mut displaced = self.displaced.lock().unwrap();
            if displaced.is_none()
                && fs::read(git.join("index")).is_ok_and(|index| index != self.original_index)
                && let Ok(record) = fs::read_to_string(git.join("desktop-native-index-recovery"))
                && let Some(token) = record
                    .lines()
                    .find_map(|line| line.strip_prefix("index-lock="))
            {
                let owned = git.join(format!("desktop-native-assisted-{token}"));
                let parked = git.join("fixture-displaced-assisted");
                fs::rename(&owned, &parked)?;
                fs::create_dir(&owned)?;
                fs::write(owned.join("unrelated"), b"fixture cleanup blocker")?;
                *displaced = Some((owned, parked));
            }
        }
        NativeProcess.run(spec, cancel)
    }
}

#[test]
fn assisted_batch_applies_reviewed_paths_and_rolls_back_only_owned_history() {
    use desktop_core::{
        AssistedCommitBatch, AssistedPlanDecision, AssistedPlanningMode, AssistedSelectedPath,
        AssistedSelectionUnit, ConflictSide, DiffQuery, PartialSelection, validate_assisted_plan,
    };
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let repo = root.join("repo");
    let profile = root.join("profile");
    let peer = root.join("peer.git");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&profile).unwrap();
    let executable = resolve_git(None, root).unwrap().path;
    let git = |args: &[&str]| {
        let result = Command::new(&executable)
            .current_dir(&repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", ".git/hooks"),
    ] {
        git(&["config", "--local", key, value]);
    }
    let middle = "unchanged context\n".repeat(140);
    fs::write(
        repo.join("first.txt"),
        format!("first base\n{middle}last base\n"),
    )
    .unwrap();
    fs::write(repo.join("second.txt"), "second base\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "Base"]);
    let base = git(&["rev-parse", "HEAD"]);
    git(&["init", "--bare", "-b", "main", peer.to_str().unwrap()]);
    git(&["remote", "add", "origin", peer.to_str().unwrap()]);
    git(&["push", "--set-upstream", "origin", "main"]);
    let index = repo.join(".git/index");
    let original = fs::read(&index).unwrap();
    let working = format!("first selected\n{middle}excluded line sentinel\n");
    fs::write(repo.join("first.txt"), &working).unwrap();
    fs::write(repo.join("second.txt"), "second selected\n").unwrap();
    fs::write(repo.join("unselected.txt"), "excluded sentinel\n").unwrap();
    let service = GitRepositories {
        git: Git::new(executable.clone(), Arc::new(NativeProcess)),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    };
    let token = CancelToken::default();
    let registration = service.open(&repo, &token).unwrap();
    let worktree = service.known_worktree(&registration, &token).unwrap();
    let capture = || {
        let expected = service.git.status(&worktree, &token).unwrap();
        let paths = expected
            .changes
            .iter()
            .filter(|change| change.path.to_string() != "unselected.txt")
            .cloned()
            .collect::<Vec<_>>();
        let units = ["change-1", "change-2"].map(|id| AssistedSelectionUnit {
            id,
            changed_lines: None,
        });
        let AssistedPlanDecision::Review(plan) = validate_assisted_plan(
            "run", &units, AssistedPlanningMode::Split,
            br#"{"result":{"kind":"plan","snapshotId":"run","commits":[{"title":"First proposed commit","changeIds":["change-1"]},{"title":"Second proposed commit","changeIds":["change-2"]}]}}"#,
        ).unwrap() else { panic!("expected a reviewable proposal") };
        let basis = service
            .capture_commit(&registration, &expected, &paths, &token)
            .unwrap();
        let index = service
            .capture_assisted_index(&registration, &expected, &token)
            .unwrap();
        let attribution = service
            .commit_attribution(&registration, &expected, false, &token)
            .unwrap();
        let head = expected.head.clone();
        LocalRequest {
            expected,
            action: LocalAction::ApplyAssisted(AssistedCommitBatch {
                attribution,
                sign_off: false,
                basis,
                index,
                plan,
                split_candidates: Vec::new(),
                context: None,
                selection: paths
                    .into_iter()
                    .map(|change| {
                        let partial = if change.path.to_string() == "first.txt" {
                            let query = DiffQuery::Worktree {
                                head: head.clone(),
                                change: change.clone(),
                                conflict: ConflictSide::Ours,
                            };
                            let review =
                                service.git.diff_review(&worktree, &query, &token).unwrap();
                            assert!(review.selection_unavailable.is_none());
                            assert!(review.document.changed_lines().any(|id| id.hunk > 0));
                            Some(PartialSelection {
                                query,
                                reviewed_patch: review.document.raw().to_vec(),
                                lines: review
                                    .document
                                    .changed_lines()
                                    .filter(|id| id.hunk == 0)
                                    .collect(),
                            })
                        } else {
                            None
                        };
                        AssistedSelectedPath { change, partial }
                    })
                    .collect(),
            }),
        }
    };
    let no_recovery = || {
        for name in ["index.lock", "desktop-native-index-recovery"] {
            assert!(!repo.join(".git").join(name).exists(), "{name}");
        }
    };
    let stale = capture();
    fs::write(repo.join("first.txt"), "after review\n").unwrap();
    assert!(matches!(
        service.mutate_local(&registration, stale, &token),
        LocalOutcome::Refused(_)
    ));
    assert_eq!(git(&["rev-parse", "HEAD"]), base);
    assert_eq!(fs::read(&index).unwrap(), original);
    no_recovery();
    fs::write(repo.join("first.txt"), &working).unwrap();

    let hook = repo.join(".git/hooks/commit-msg");
    fs::write(
        &hook,
        "#!/bin/sh\nif grep -q '^Second proposed commit$' \"$1\"; then exit 1; fi\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let outcome = service.mutate_local(&registration, capture(), &token);
    assert!(matches!(outcome, LocalOutcome::Refused(_)), "{outcome:?}");
    assert_eq!(git(&["rev-parse", "HEAD"]), base);
    assert_eq!(fs::read(&index).unwrap(), original);
    assert!(git(&["reflog", "-3", "--format=%gs"]).contains("rollback assisted commits"));
    no_recovery();
    let base_tree = git(&["rev-parse", "HEAD^{tree}"]);
    let external = git(&[
        "commit-tree",
        &base_tree,
        "-p",
        &base,
        "-m",
        "External update",
    ]);
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nif grep -q '^Second proposed commit$' \"$1\"; then\n  git update-ref refs/heads/main {external} HEAD || exit 2\n  exit 1\nfi\n"
        ),
    )
    .unwrap();
    let outcome = service.mutate_local(&registration, capture(), &token);
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    assert_eq!(git(&["rev-parse", "HEAD"]), external);
    assert_eq!(fs::read(&index).unwrap(), original);
    assert!(repo.join(".git/desktop-native-index-recovery").exists());
    assert!(!repo.join(".git/index.lock").exists());
    let recovery = service.recovery_review(&registration, &token).unwrap();
    assert_eq!(recovery.action, "Assisted commits");
    assert!(recovery.blocking_reason.is_some());
    git(&["update-ref", "refs/heads/main", &base, &external]);
    let recovery = service.recovery_review(&registration, &token).unwrap();
    assert!(recovery.blocking_reason.is_none());
    let expected = service.git.status(&worktree, &token).unwrap();
    let cleared = service.mutate_local(
        &registration,
        LocalRequest {
            expected,
            action: LocalAction::ClearRecovery(recovery.record),
        },
        &token,
    );
    assert!(matches!(cleared, LocalOutcome::Applied(_)), "{cleared:?}");

    fs::write(&hook, "#!/bin/sh\nif grep -q '^Second proposed commit$' \"$1\"; then\n  mv .git/desktop-native-index-recovery .git/fixture-interrupted-record || exit 2\n  exit 1\nfi\n").unwrap();
    let outcome = service.mutate_local(&registration, capture(), &token);
    assert!(matches!(outcome, LocalOutcome::Inspect(_)), "{outcome:?}");
    let marker = repo.join(".git/desktop-native-index-recovery");
    let lock = repo.join(".git/index.lock");
    fs::rename(repo.join(".git/fixture-interrupted-record"), &marker).unwrap();
    fs::remove_file(&hook).unwrap();
    let prefix = git(&["rev-parse", "HEAD"]);
    assert_eq!(git(&["log", "-1", "--format=%s"]), "First proposed commit");
    let reopen = || GitRepositories {
        git: Git::new(executable.clone(), Arc::new(NativeProcess)),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    };
    let reopened = reopen();
    assert!(matches!(
        reopened.load(registration.id, Some(&registration), token.clone()),
        SessionOutcome::Ready(_)
    ));
    assert_eq!(git(&["rev-parse", "HEAD"]), prefix);
    let review = reopened.recovery_review(&registration, &token).unwrap();
    assert!(review.can_rollback_assisted);
    let rolled_back = reopened.mutate_local(
        &registration,
        LocalRequest {
            expected: reopened.git.status(&worktree, &token).unwrap(),
            action: LocalAction::RollbackAssisted(review.record),
        },
        &token,
    );
    assert!(
        matches!(rolled_back, LocalOutcome::Applied(_)),
        "{rolled_back:?}"
    );
    assert_eq!(git(&["rev-parse", "HEAD"]), base);
    assert_eq!(fs::read(&index).unwrap(), original);
    no_recovery();

    let failure = Arc::new(InterruptAssistedCleanup {
        original_index: original.clone(),
        displaced: Mutex::new(None),
    });
    let interrupted = GitRepositories {
        git: Git::new(executable.clone(), failure.clone()),
        ..reopen()
    };
    let settings = service.mutate_local(
        &registration,
        LocalRequest {
            expected: service.git.status(&worktree, &token).unwrap(),
            action: LocalAction::SetSyncPreferences(SyncPreferences {
                push_after_commit: true,
                background_fetch: false,
            }),
        },
        &token,
    );
    assert!(matches!(settings, LocalOutcome::Applied(_)), "{settings:?}");
    let outcome = interrupted.mutate_local(&registration, capture(), &token);
    assert!(
        matches!(&outcome, LocalOutcome::Inspect(message) if message.contains("Saved 2 assisted commits locally")),
        "{outcome:?}"
    );
    let accepted_tip = git(&["rev-parse", "HEAD"]);
    assert_eq!(
        git(&["--git-dir", peer.to_str().unwrap(), "rev-parse", "HEAD"]),
        base
    );
    let accepted_index = fs::read(&index).unwrap();
    let journal = fs::read_to_string(&marker).unwrap();
    let owned_token = journal
        .lines()
        .find_map(|line| line.strip_prefix("index-lock="))
        .unwrap();
    let (owned, parked) = failure.displaced.lock().unwrap().take().unwrap();
    assert_eq!(
        fs::read(owned.join("unrelated")).unwrap(),
        b"fixture cleanup blocker"
    );
    fs::remove_file(owned.join("unrelated")).unwrap();
    fs::remove_dir(&owned).unwrap();
    fs::rename(parked, &owned).unwrap();
    let unrelated = repo.join(".git/fixture-unrelated");
    fs::write(&unrelated, "preserve").unwrap();
    fs::write(&lock, "foreign index lock").unwrap();
    let reopened = reopen();
    let load = || reopened.load(registration.id, Some(&registration), token.clone());
    assert!(matches!(load(), SessionOutcome::Ready(_)));
    assert_eq!(fs::read_to_string(&lock).unwrap(), "foreign index lock");
    assert!(marker.exists());
    assert!(owned.exists());
    fs::write(&lock, owned_token).unwrap();
    assert!(matches!(load(), SessionOutcome::Ready(_)));
    assert!(matches!(load(), SessionOutcome::Ready(_)));
    assert_eq!(git(&["rev-parse", "HEAD"]), accepted_tip);
    assert_eq!(fs::read(&index).unwrap(), accepted_index);
    assert_eq!(fs::read_to_string(&unrelated).unwrap(), "preserve");
    assert!(!owned.exists());
    assert_eq!(
        git(&["--git-dir", peer.to_str().unwrap(), "rev-parse", "HEAD"]),
        base
    );
    assert_eq!(
        git(&["log", "-3", "--format=%s"]),
        "Second proposed commit\nFirst proposed commit\nBase"
    );
    assert_eq!(
        git(&["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD^"]),
        "first.txt"
    );
    assert_eq!(
        git(&["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD"]),
        "second.txt"
    );
    assert_eq!(
        git(&["status", "--porcelain"]),
        "M first.txt\n?? unselected.txt"
    );
    assert_eq!(
        git(&["show", "HEAD:first.txt"]),
        format!("first selected\n{middle}last base")
    );
    assert_eq!(fs::read_to_string(repo.join("first.txt")).unwrap(), working);
    assert_eq!(
        fs::read_to_string(repo.join("unselected.txt")).unwrap(),
        "excluded sentinel\n"
    );
    no_recovery();

    let expected = service.git.status(&worktree, &token).unwrap();
    assert!(matches!(
        service.mutate_local(
            &registration,
            LocalRequest {
                expected,
                action: LocalAction::SetSyncPreferences(SyncPreferences::default()),
            },
            &token
        ),
        LocalOutcome::Applied(_)
    ));
    fs::write(
        repo.join("first.txt"),
        format!("new first\n{middle}new last\n"),
    )
    .unwrap();
    let split_request = || {
        let expected = service.git.status(&worktree, &token).unwrap();
        let change = expected
            .changes
            .iter()
            .find(|change| change.path.bytes() == b"first.txt")
            .unwrap()
            .clone();
        let selection = vec![AssistedSelectedPath {
            change,
            partial: None,
        }];
        let capture = service
            .capture_assisted_content(&registration, &expected, &selection, &token)
            .unwrap();
        let unit = &capture.units[0];
        assert_eq!(unit.changed_lines.unwrap().get(), 4);
        let units = [AssistedSelectionUnit {
            id: &unit.id,
            changed_lines: unit.changed_lines,
        }];
        let AssistedPlanDecision::Review(plan) = validate_assisted_plan(
            "split", &units, AssistedPlanningMode::Split,
            br#"{"result":{"kind":"plan","snapshotId":"split","commits":[
                {"title":"First line","partialChanges":[{"changeId":"change-1","lineRanges":[{"from":1,"to":2}]}]},
                {"title":"Last line","partialChanges":[{"changeId":"change-1","lineRanges":[{"from":3,"to":4}]}]}
            ]}}"#,
        ).unwrap() else { panic!("expected reviewed ranges") };
        LocalRequest {
            action: LocalAction::ApplyAssisted(AssistedCommitBatch {
                attribution: service
                    .commit_attribution(&registration, &expected, false, &token)
                    .unwrap(),
                sign_off: false,
                selection,
                basis: capture.basis,
                index: capture.index,
                plan,
                split_candidates: capture.split_candidates,
                context: capture.context,
            }),
            expected,
        }
    };
    let stale = split_request();
    let attributes = repo.join(".git/info/attributes");
    fs::write(&attributes, "first.txt diff=reviewed-driver\n").unwrap();
    assert!(matches!(
        service.mutate_local(&registration, stale, &token),
        LocalOutcome::Refused(_)
    ));
    fs::remove_file(attributes).unwrap();
    assert_eq!(git(&["rev-parse", "HEAD"]), accepted_tip);
    assert_eq!(fs::read(&index).unwrap(), accepted_index);
    let stale = split_request();
    fs::File::options()
        .write(true)
        .open(repo.join("first.txt"))
        .unwrap()
        .set_times(
            fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
        )
        .unwrap();
    assert!(matches!(
        service.mutate_local(&registration, stale, &token),
        LocalOutcome::Refused(_)
    ));
    let how = service.mutate_local(&registration, split_request(), &token);
    assert!(matches!(how, LocalOutcome::Applied(_)), "{how:?}");
    assert_eq!(
        git(&["show", "HEAD^:first.txt"]),
        format!("new first\n{middle}last base")
    );
    assert_eq!(
        git(&["show", "HEAD:first.txt"]),
        format!("new first\n{middle}new last")
    );
    assert_eq!(git(&["status", "--porcelain"]), "?? unselected.txt");
    no_recovery();

    let primary_tip = git(&["rev-parse", "HEAD"]);
    let primary_index = fs::read(&index).unwrap();
    let linked = root.join("linked");
    let linked_path = linked.to_str().unwrap();
    git(&["worktree", "add", "-b", "linked", linked_path]);
    let linked_registration = service.open(&linked, &token).unwrap();
    let linked_worktree = service
        .known_worktree(&linked_registration, &token)
        .unwrap();
    assert_eq!(linked_worktree.common_dir, worktree.common_dir);
    assert_ne!(linked_worktree.git_dir, worktree.git_dir);
    fs::write(linked.join("first.txt"), "linked selected edit\n").unwrap();
    fs::remove_file(linked.join("second.txt")).unwrap();
    let expected = service.git.status(&linked_worktree, &token).unwrap();
    let selection = vec![AssistedSelectedPath {
        change: expected
            .changes
            .iter()
            .find(|change| change.path.bytes() == b"first.txt")
            .unwrap()
            .clone(),
        partial: None,
    }];
    let capture = service
        .capture_assisted_content(&linked_registration, &expected, &selection, &token)
        .unwrap();
    let plan = desktop_core::ReviewableAssistedPlan::single_commit(
        "linked".into(),
        vec![capture.units[0].id.clone()],
        desktop_core::AssistedCommitMessage {
            title: "Linked worktree change".into(),
            description: None,
        },
    )
    .unwrap();
    let result = service.mutate_local(
        &linked_registration,
        LocalRequest {
            action: LocalAction::ApplyAssisted(AssistedCommitBatch {
                attribution: service
                    .commit_attribution(&linked_registration, &expected, false, &token)
                    .unwrap(),
                sign_off: false,
                selection,
                basis: capture.basis,
                index: capture.index,
                plan,
                split_candidates: capture.split_candidates,
                context: capture.context,
            }),
            expected,
        },
        &token,
    );
    assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    assert_eq!(
        git(&["-C", linked_path, "status", "--porcelain"]),
        "D second.txt"
    );
    assert_eq!(
        git(&["-C", linked_path, "show", "HEAD:second.txt"]),
        "second selected"
    );
    assert_eq!(git(&["rev-parse", "HEAD"]), primary_tip);
    assert_eq!(fs::read(&index).unwrap(), primary_index);
    assert!(
        !linked_worktree
            .git_dir
            .join("desktop-native-index-recovery")
            .exists()
    );

    git(&["-C", linked_path, "switch", "--detach", "HEAD"]);
    let detached = service.git.status(&linked_worktree, &token).unwrap();
    let deletion = [AssistedSelectedPath {
        change: detached.changes[0].clone(),
        partial: None,
    }];
    assert!(
        matches!(service.capture_assisted_content(&linked_registration, &detached, &deletion, &token),
        Err(error) if error.message.contains("existing commit"))
    );

    let unborn = root.join("unborn");
    git(&["init", "-b", "main", unborn.to_str().unwrap()]);
    fs::write(unborn.join("unborn.txt"), "initial local file\n").unwrap();
    let unborn_registration = service.open(&unborn, &token).unwrap();
    let unborn_worktree = service
        .known_worktree(&unborn_registration, &token)
        .unwrap();
    let expected = service.git.status(&unborn_worktree, &token).unwrap();
    let first = [AssistedSelectedPath {
        change: expected.changes[0].clone(),
        partial: None,
    }];
    assert!(
        matches!(service.capture_assisted_content(&unborn_registration, &expected, &first, &token),
        Err(error) if error.message.contains("existing commit"))
    );
}

#[cfg(windows)]
#[test]
fn reclone_replaces_only_a_missing_registration() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let repo = root.join("original");
    let retained = root.join("retained");
    let bare = root.join("remote");
    let profile = root.join("profile");
    fs::create_dir(&profile).unwrap();
    let executable = resolve_git(None, root).unwrap().path;
    let cli = |args: &[&str]| {
        let output = Command::new(&executable)
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    cli(&["init", "--initial-branch=main", repo.to_str().unwrap()]);
    cli(&[
        "-C",
        repo.to_str().unwrap(),
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-m",
        "Kept",
    ]);
    cli(&[
        "clone",
        "--bare",
        repo.to_str().unwrap(),
        bare.to_str().unwrap(),
    ]);
    let service = GitRepositories {
        git: Git::new(executable, Arc::new(NativeProcess)),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    };
    let cancel = CancelToken::default();
    let original = service.open(&repo, &cancel).unwrap();
    let request = || desktop_core::CloneRepository {
        source: bare.clone(),
        destination: repo.clone(),
        branch: Some("main".into()),
        download_lfs: false,
        initialize_submodules: false,
    };
    assert!(
        service
            .reclone_missing(&original, request(), &cancel)
            .is_err()
    );
    fs::rename(&repo, &retained).unwrap();
    let replaced = service
        .reclone_missing(&original, request(), &cancel)
        .unwrap();
    assert_eq!(replaced.id, original.id);
    assert_eq!(replaced.path, original.path);
    assert_ne!(replaced.location, original.location);
    assert!(retained.join(".git").is_dir());
    assert!(service.open(&repo, &cancel).is_ok());
}

#[test]
fn automatic_push_uses_the_accepted_commit_and_skips_pending_tags() {
    use desktop_core::{
        AssistedCommitBatch, AssistedPlanDecision, AssistedPlanningMode, AssistedSelectedPath,
        AssistedSelectionUnit, validate_assisted_plan,
    };
    let scratch = tempfile::tempdir().unwrap();
    let client = scratch.path().join("client");
    let peer = scratch.path().join("peer");
    let profile = scratch.path().join("profile");
    for path in [&client, &peer, &profile] {
        fs::create_dir(path).unwrap();
    }
    let executable = resolve_git(None, scratch.path()).unwrap().path;
    let cli = |root: &Path, args: &[&str]| {
        let output = Command::new(&executable)
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    cli(&peer, &["init", "--bare", "-b", "main"]);
    cli(&client, &["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Fixture author"),
        ("user.email", "fixture@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "fixture-no-hooks"),
        ("core.autocrlf", "false"),
    ] {
        cli(&client, &["config", "--local", key, value]);
    }
    cli(&client, &["commit", "--allow-empty", "-m", "Base"]);
    cli(
        &client,
        &["remote", "add", "shared", peer.to_str().unwrap()],
    );
    cli(&client, &["push", "--set-upstream", "shared", "main"]);
    let repositories = GitRepositories {
        git: Git::new(executable.clone(), Arc::new(NativeProcess)),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    };
    let token = CancelToken::default();
    let registration = repositories.open(&client, &token).unwrap();
    let worktree = repositories.git.discover(&client, &token).unwrap();
    assert!(
        !repositories
            .sync_preferences(&registration)
            .unwrap()
            .push_after_commit
    );
    assert!(
        repositories
            .background_fetch(&registration, &token)
            .is_none()
    );
    cli(&peer, &["branch", "background"]);
    let start = repositories.git.status(&worktree, &token).unwrap();
    let prefs = repositories.mutate_local(
        &registration,
        LocalRequest {
            expected: start,
            action: LocalAction::SetSyncPreferences(SyncPreferences {
                push_after_commit: true,
                background_fetch: true,
            }),
        },
        &token,
    );
    assert!(matches!(prefs, LocalOutcome::Applied(_)), "{prefs:?}");
    let fetched = repositories.background_fetch(&registration, &token);
    assert!(
        matches!(fetched, Some(LocalOutcome::Applied(_))),
        "{fetched:?}"
    );
    assert_eq!(
        cli(&client, &["rev-parse", "refs/remotes/shared/background"]),
        cli(&peer, &["rev-parse", "refs/heads/background"])
    );
    cli(&peer, &["branch", "after-recovery"]);
    let groups = repositories
        .ownership
        .group(GitRepositories::identities(&worktree).unwrap().1)
        .unwrap();
    {
        let _operation = groups.write().unwrap();
        assert!(
            repositories
                .background_fetch(&registration, &token)
                .is_none()
        );
    }
    let rebase = worktree.git_dir.join("rebase-merge");
    fs::create_dir(&rebase).unwrap();
    assert!(
        repositories
            .background_fetch(&registration, &token)
            .is_none()
    );
    assert!(
        !worktree
            .common_dir
            .join("refs/remotes/shared/after-recovery")
            .exists()
    );
    fs::remove_dir(rebase).unwrap();
    assert!(matches!(
        repositories.background_fetch(&registration, &token),
        Some(LocalOutcome::Applied(_))
    ));
    assert_eq!(
        cli(
            &client,
            &["rev-parse", "refs/remotes/shared/after-recovery"]
        ),
        cli(&peer, &["rev-parse", "refs/heads/after-recovery"])
    );
    let commit = |summary: &str, amend: bool| {
        let expected = repositories.git.status(&worktree, &token).unwrap();
        let reviewed = repositories
            .commit_attribution(&registration, &expected, amend, &token)
            .unwrap();
        let whole = expected.changes.clone();
        let basis = repositories
            .capture_commit(&registration, &expected, &whole, &token)
            .unwrap();
        repositories.mutate_local(
            &registration,
            LocalRequest {
                expected,
                action: LocalAction::Commit(CommitIntent {
                    attribution: Some(reviewed),
                    summary: summary.into(),
                    body: String::new(),
                    coauthors: Vec::new(),
                    sign_off: false,
                    amend,
                    allow_empty: true,
                    selection: CommitSelection::Working {
                        whole,
                        basis: Some(basis),
                        partial: Vec::new(),
                        index: desktop_core::WorkingIndex::Clean,
                    },
                }),
            },
            &token,
        )
    };
    let result = commit("Delivered", false);
    assert!(
        matches!(result, LocalOutcome::Applied(ref message) if message.contains("Pushed")),
        "{result:?}"
    );
    let published = cli(&peer, &["rev-parse", "HEAD"]);
    assert_eq!(cli(&client, &["rev-parse", "HEAD"]), published);
    let accepted = repositories.git.status(&worktree, &token).unwrap();
    let receipt = CommitReceipt {
        branch: accepted.branch.clone().unwrap(),
        tip: accepted.head.clone().unwrap(),
    };
    let approved = || {
        repositories
            .git
            .review_sync(&worktree, SyncKind::Push, None, &accepted, &token)
    };
    let route = approved();
    assert!(route.is_ok());
    let group = repositories
        .ownership
        .group(GitRepositories::identities(&worktree).unwrap().1)
        .unwrap();
    let competing_fetch = group.try_write().unwrap();
    assert!(
        repositories
            .push_committed(&registration, &receipt, route, &token)
            .unwrap_err()
            .contains("busy")
    );
    drop(competing_fetch);
    let route = approved();
    cli(&client, &["switch", "--no-track", "-c", "draft"]);
    assert!(
        repositories
            .push_committed(&registration, &receipt, route, &token)
            .unwrap_err()
            .contains("branch")
    );
    cli(&client, &["commit", "--allow-empty", "-m", "Draft"]);
    let amend = commit("Amended only locally", true);
    assert!(
        matches!(amend, LocalOutcome::Applied(ref message) if !message.contains("Pushed")),
        "{amend:?}"
    );
    assert_eq!(cli(&peer, &["rev-parse", "HEAD"]), published);
    cli(&client, &["switch", "main"]);
    cli(&client, &["tag", "unpublished"]);
    let skipped = commit("Pending tag", false);
    assert!(
        matches!(skipped, LocalOutcome::Applied(ref message) if message.contains("local tags")),
        "{skipped:?}"
    );
    assert_eq!(cli(&peer, &["rev-parse", "HEAD"]), published);
    assert_ne!(cli(&client, &["rev-parse", "HEAD"]), published);

    cli(&client, &["tag", "-d", "unpublished"]);
    let reject = peer.join("hooks/pre-receive");
    fs::write(&reject, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&reject, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for name in ["assisted-first", "assisted-second", "excluded"] {
        fs::write(client.join(name), name).unwrap();
    }
    let expected = repositories.git.status(&worktree, &token).unwrap();
    let paths = expected
        .changes
        .iter()
        .filter(|change| change.path.bytes().starts_with(b"assisted-"))
        .cloned()
        .collect::<Vec<_>>();
    let units = ["change-1", "change-2"].map(|id| AssistedSelectionUnit {
        id,
        changed_lines: None,
    });
    let AssistedPlanDecision::Review(plan) = validate_assisted_plan(
        "publish", &units, AssistedPlanningMode::Split,
        br#"{"result":{"kind":"plan","snapshotId":"publish","commits":[{"title":"Assisted one","changeIds":["change-1"]},{"title":"Assisted two","changeIds":["change-2"]}]}}"#,
    ).unwrap() else { panic!("expected a reviewable proposal") };
    let batch = AssistedCommitBatch {
        attribution: repositories
            .commit_attribution(&registration, &expected, false, &token)
            .unwrap(),
        sign_off: false,
        basis: repositories
            .capture_commit(&registration, &expected, &paths, &token)
            .unwrap(),
        index: repositories
            .capture_assisted_index(&registration, &expected, &token)
            .unwrap(),
        selection: paths
            .into_iter()
            .map(|change| AssistedSelectedPath {
                change,
                partial: None,
            })
            .collect(),
        plan,
        split_candidates: Vec::new(),
        context: None,
    };
    let result = repositories.mutate_local(
        &registration,
        LocalRequest {
            expected,
            action: LocalAction::ApplyAssisted(batch),
        },
        &token,
    );
    assert!(
        matches!(&result, LocalOutcome::Applied(message)
        if message.contains("Saved 2 assisted commits locally")
        && message.contains("Git rejected the push.")),
        "{result:?}"
    );
    let accepted = cli(&client, &["rev-parse", "HEAD"]);
    assert_eq!(cli(&peer, &["rev-parse", "HEAD"]), published);
    assert_eq!(
        cli(&client, &["log", "-2", "--format=%s"]),
        b"Assisted two\nAssisted one\n"
    );
    assert!(
        !worktree
            .git_dir
            .join("desktop-native-index-recovery")
            .exists()
    );
    assert!(!worktree.git_dir.join("index.lock").exists());

    fs::remove_file(reject).unwrap();
    let expected = repositories.git.status(&worktree, &token).unwrap();
    let reviewed = repositories
        .git
        .review_sync(&worktree, SyncKind::Push, None, &expected, &token)
        .unwrap();
    let result = repositories.mutate_local(
        &registration,
        LocalRequest {
            expected,
            action: LocalAction::Synchronize(reviewed),
        },
        &token,
    );
    assert!(
        matches!(&result, LocalOutcome::Applied(message) if message.contains("Pushed")),
        "{result:?}"
    );
    assert_eq!(cli(&client, &["rev-parse", "HEAD"]), accepted);
    assert_eq!(cli(&peer, &["rev-parse", "HEAD"]), accepted);
    assert_eq!(cli(&client, &["status", "--porcelain"]), b"?? excluded\n");
}

impl ProcessExecutor for PauseCommit {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError> {
        if spec.arguments.iter().any(|arg| arg == "--cleanup=verbatim") {
            self.entered.send(()).map_err(io::Error::other)?;
            self.resume
                .lock()
                .map_err(|_| io::Error::other("commit gate unavailable"))?
                .recv_timeout(Duration::from_secs(20))
                .map_err(io::Error::other)?;
        }
        NativeProcess.run(spec, cancel)
    }
}

#[test]
fn local_commit_owns_linked_worktrees_but_leaves_unrelated_repositories_available() {
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("main");
    let sibling = scratch.path().join("sibling");
    let unrelated = scratch.path().join("unrelated");
    let profile = scratch.path().join("profile");
    for directory in [&main, &unrelated, &profile] {
        fs::create_dir(directory).unwrap();
    }
    let executable = resolve_git(None, scratch.path()).unwrap().path;
    let cli = |directory: &Path, args: &[&str]| {
        let mut command = Command::new(&executable);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(key);
            }
        }
        let output = command.current_dir(directory).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    for directory in [&main, &unrelated] {
        cli(directory, &["init", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Fixture author"),
            ("user.email", "fixture@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "fixture-no-hooks"),
            ("core.autocrlf", "false"),
        ] {
            cli(directory, &["config", "--local", key, value]);
        }
        fs::write(directory.join("tracked.txt"), b"base\n").unwrap();
        cli(directory, &["add", "tracked.txt"]);
        cli(directory, &["commit", "-m", "Base"]);
    }
    cli(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "sibling",
            sibling.to_str().unwrap(),
        ],
    );
    fs::write(main.join("tracked.txt"), b"main work\n").unwrap();
    fs::write(sibling.join("tracked.txt"), b"sibling work\n").unwrap();
    let (entered, ready) = mpsc::channel();
    let (continue_commit, resume) = mpsc::channel();
    let repositories = GitRepositories {
        git: Git::new(
            executable.clone(),
            Arc::new(PauseCommit {
                entered,
                resume: Mutex::new(resume),
            }),
        ),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    };
    let token = CancelToken::default();
    let primary = repositories.open(&main, &token).unwrap();
    let linked = repositories.open(&sibling, &token).unwrap();
    let independent = repositories.open(&unrelated, &token).unwrap();
    let alternate_path = main.join("alias-fixture").join("..");
    fs::create_dir(main.join("alias-fixture")).unwrap();
    assert_eq!(
        repositories.open(&alternate_path, &token).unwrap().id,
        primary.id
    );
    let snapshot = |registration: &Registration| {
        let SessionOutcome::Ready(snapshot) =
            repositories.load(registration.id, Some(registration), token.clone())
        else {
            panic!("fixture inspection failed")
        };
        snapshot.inspection.unwrap()
    };
    let main_snapshot = snapshot(&primary);
    let linked_snapshot = snapshot(&linked);
    let other_snapshot = snapshot(&independent);
    assert_eq!(
        main_snapshot.worktree.common_dir,
        linked_snapshot.worktree.common_dir
    );
    assert_ne!(
        main_snapshot.worktree.git_dir,
        linked_snapshot.worktree.git_dir
    );
    let draft = || {
        let expected = main_snapshot.status.clone();
        let whole = expected.changes.clone();
        let attribution = repositories
            .commit_attribution(&primary, &expected, false, &token)
            .unwrap();
        let basis = repositories
            .capture_commit(&primary, &expected, &whole, &token)
            .unwrap();
        LocalRequest {
            expected,
            action: LocalAction::Commit(CommitIntent {
                attribution: Some(attribution),
                summary: "One intended commit".into(),
                body: String::new(),
                coauthors: Vec::new(),
                sign_off: false,
                amend: false,
                allow_empty: false,
                selection: CommitSelection::Working {
                    whole,
                    basis: Some(basis),
                    partial: Vec::new(),
                    index: desktop_core::WorkingIndex::Clean,
                },
            }),
        }
    };
    let first = draft();
    let duplicate = draft();
    let sibling_tip = cli(&sibling, &["rev-parse", "HEAD"]);
    let foreign_lock = linked_snapshot.worktree.git_dir.join("index.lock");
    fs::write(&foreign_lock, b"foreign sibling lock").unwrap();
    thread::scope(|scope| {
        let writer = scope.spawn(|| repositories.mutate_local(&primary, first, &token));
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        let duplicate = repositories.mutate_local(&primary, duplicate, &token);
        assert!(matches!(duplicate, LocalOutcome::Refused(message) if message.contains("busy")));
        let linked_write = repositories.mutate_local(
            &linked,
            LocalRequest {
                expected: linked_snapshot.status.clone(),
                action: LocalAction::CreateBranch {
                    name: "linked-write".into(),
                    start: linked_snapshot.status.head.clone().unwrap(),
                },
            },
            &token,
        );
        assert!(matches!(linked_write, LocalOutcome::Refused(message) if message.contains("busy")));
        cli(&sibling, &["branch", "external-sibling", "HEAD"]);
        let reader_cancel = CancelToken::default();
        let (sent, received) = mpsc::channel();
        let reader_token = reader_cancel.clone();
        let service = &repositories;
        let registration = &linked;
        scope.spawn(move || {
            let result = service.load(registration.id, Some(registration), reader_token);
            sent.send(result).unwrap();
        });
        let unrelated_write = repositories.mutate_local(
            &independent,
            LocalRequest {
                expected: other_snapshot.status.clone(),
                action: LocalAction::CreateBranch {
                    name: "independent-write".into(),
                    start: other_snapshot.status.head.clone().unwrap(),
                },
            },
            &token,
        );
        assert!(
            matches!(unrelated_write, LocalOutcome::Applied(_)),
            "{unrelated_write:?}"
        );
        assert!(received.try_recv().is_err());
        reader_cancel.cancel();
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)).unwrap(),
            SessionOutcome::Cancelled
        );
        continue_commit.send(()).unwrap();
        let result = writer.join().unwrap();
        assert!(matches!(result, LocalOutcome::Applied(_)), "{result:?}");
    });
    assert_eq!(cli(&main, &["rev-list", "--count", "HEAD"]), b"2\n");
    assert_eq!(cli(&sibling, &["rev-list", "--count", "HEAD"]), b"1\n");
    assert_eq!(
        cli(&sibling, &["rev-parse", "refs/heads/external-sibling"]),
        sibling_tip
    );
    assert_eq!(
        fs::read(sibling.join("tracked.txt")).unwrap(),
        b"sibling work\n"
    );
    assert_eq!(fs::read(&foreign_lock).unwrap(), b"foreign sibling lock");
    fs::remove_file(foreign_lock).unwrap();
    let snapshot = snapshot(&primary);
    let sibling_branch = snapshot
        .refs
        .iter()
        .find(|reference| reference.name == "refs/heads/sibling")
        .unwrap()
        .clone();
    let refused = repositories.mutate_local(
        &primary,
        LocalRequest {
            expected: snapshot.status.clone(),
            action: LocalAction::SwitchBranch {
                branch: sibling_branch,
                carry_changes: true,
            },
        },
        &token,
    );
    assert!(
        matches!(refused, LocalOutcome::Inspect(message) if message.contains("already checked out"))
    );
    cli(
        &main,
        &["commit", "--allow-empty", "-m", "External tip movement"],
    );
    let refused = repositories.mutate_local(
        &primary,
        LocalRequest {
            expected: snapshot.status.clone(),
            action: LocalAction::UndoCommit,
        },
        &token,
    );
    assert!(matches!(refused, LocalOutcome::Refused(_)), "{refused:?}");
    assert_eq!(cli(&main, &["rev-list", "--count", "HEAD"]), b"3\n");
    let saved_index = fs::read(sibling.join(".git")).unwrap();
    let record = linked_snapshot
        .worktree
        .git_dir
        .join("desktop-native-index-recovery");
    fs::write(&record, b"recovery sentinel").unwrap();
    repositories.forget(&linked).unwrap();
    let saved = Store::open(&profile).unwrap().registrations().unwrap();
    assert!(saved.iter().any(|entry| entry.id == primary.id));
    assert!(saved.iter().any(|entry| entry.id == independent.id));
    assert!(saved.iter().all(|entry| entry.id != linked.id));
    assert_eq!(fs::read(sibling.join(".git")).unwrap(), saved_index);
    assert_eq!(fs::read(&record).unwrap(), b"recovery sentinel");
    assert_eq!(
        fs::read(sibling.join("tracked.txt")).unwrap(),
        b"sibling work\n"
    );
    assert_eq!(repositories.open(&main, &token).unwrap().id, primary.id);
}

/// Architecture review, recommendation 6: a stall was once seen while the pull request panel
/// waited on one remote read and another ran. Reads take the common-directory lease shared, so
/// a read holding it must not hold back other reads, and reads running alongside each other
/// must finish well inside Git's 15-second command timeout.
#[test]
fn concurrent_reads_share_the_lease_and_finish_together() {
    const STALL: Duration = Duration::from_secs(10);
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let repo = root.join("repository");
    let bare = root.join("remote.git");
    let profile = root.join("profile");
    fs::create_dir(&profile).unwrap();
    let executable = resolve_git(None, root).unwrap().path;
    let cli = |args: &[&str]| {
        let output = Command::new(&executable)
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let repo_arg = repo.to_str().unwrap();
    cli(&["init", "--initial-branch=main", repo_arg]);
    fs::write(repo.join("tracked.txt"), "tracked\n").unwrap();
    cli(&["-C", repo_arg, "add", "tracked.txt"]);
    cli(&[
        "-C",
        repo_arg,
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-m",
        "Tracked",
    ]);
    cli(&["init", "--bare", bare.to_str().unwrap()]);
    cli(&[
        "-C",
        repo_arg,
        "remote",
        "add",
        "origin",
        bare.to_str().unwrap(),
    ]);
    cli(&["-C", repo_arg, "push", "-u", "origin", "main"]);
    fs::write(repo.join("untracked.txt"), "untracked\n").unwrap();

    let service = Arc::new(GitRepositories {
        git: Git::new(executable.clone(), Arc::new(NativeProcess)),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    });
    let registration = service.open(&repo, &CancelToken::default()).unwrap();

    // The three reads Desktop runs around the pull request panel: the inspection and both
    // remote reads.
    let read = |service: &GitRepositories, registration: &Registration, kind: usize| {
        let cancel = CancelToken::default();
        match kind {
            0 => assert!(matches!(
                service.load(registration.id, Some(registration), cancel),
                SessionOutcome::Ready(_)
            )),
            1 => {
                // Only hosted remotes count as collaboration remotes; a local one reads as none.
                service
                    .collaboration_remotes(registration, &cancel)
                    .unwrap();
            }
            _ => {
                let inventory = service.remote_inventory(registration, &cancel).unwrap();
                assert_eq!(inventory.upstream.as_deref(), Some("origin/main"));
            }
        }
    };

    // A read holding the lease does not hold back the others.
    let (entered, holding) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let holder = {
        let (service, registration) = (service.clone(), registration.clone());
        thread::spawn(move || {
            service.read_worktree(&registration, &CancelToken::default(), |_| {
                entered.send(()).unwrap();
                released.recv().unwrap();
                Ok::<_, Error>(())
            })
        })
    };
    holding.recv().unwrap();
    let (done, finished) = mpsc::channel();
    for kind in 0..3 {
        let (service, registration, done) = (service.clone(), registration.clone(), done.clone());
        thread::spawn(move || {
            read(&service, &registration, kind);
            done.send(kind).unwrap();
        });
    }
    for _ in 0..3 {
        finished
            .recv_timeout(STALL)
            .expect("a read waited on another read's lease");
    }
    release.send(()).unwrap();
    holder.join().unwrap().unwrap();

    // Reads running alongside each other keep within the stall bound.
    let readers: Vec<_> = (0..3)
        .map(|kind| {
            let (service, registration) = (service.clone(), registration.clone());
            thread::spawn(move || {
                (0..4)
                    .map(|_| {
                        let started = std::time::Instant::now();
                        read(&service, &registration, kind);
                        started.elapsed()
                    })
                    .max()
                    .unwrap()
            })
        })
        .collect();
    for (kind, reader) in readers.into_iter().enumerate() {
        let slowest = reader.join().unwrap();
        assert!(
            slowest < STALL,
            "read {kind} took {slowest:?} alongside the others"
        );
    }
}

/// Records, for every Git process, whether a writer could have taken the lease meanwhile.
#[derive(Default)]
struct WatchLease {
    lease: Mutex<Option<Arc<RwLock<()>>>>,
    unprotected: Mutex<Vec<bool>>,
}

impl ProcessExecutor for WatchLease {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError> {
        if let Some(lease) = self.lease.lock().unwrap().as_ref() {
            let free = lease.try_write().is_ok();
            self.unprotected.lock().unwrap().push(free);
        }
        NativeProcess.run(spec, cancel)
    }
}

#[test]
fn reads_find_the_worktree_under_the_lease() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let repo = root.join("repository");
    let profile = root.join("profile");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&profile).unwrap();
    let executable = resolve_git(None, root).unwrap().path;
    assert!(
        Command::new(&executable)
            .current_dir(&repo)
            .args(["init", "-b", "main"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let watch = Arc::new(WatchLease::default());
    let service = GitRepositories {
        git: Git::new(executable, watch.clone()),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: None,
    };
    let cancel = CancelToken::default();
    let registration = service.open(&repo, &cancel).unwrap();
    let common = registration.location.as_ref().unwrap().common_identity;
    *watch.lease.lock().unwrap() = Some(service.ownership.group(common).unwrap());
    let read = |registration: &Registration| {
        watch.unprotected.lock().unwrap().clear();
        service
            .read_worktree(registration, &cancel, |_| Ok::<_, Error>(()))
            .unwrap();
        watch.unprotected.lock().unwrap().clone()
    };
    // The only discovery runs with writers kept out.
    let located = read(&registration);
    assert!(
        !located.is_empty() && !located.contains(&true),
        "{located:?}"
    );
    // Without a saved location the lease is not known yet, so the worktree is found again.
    let unlocated = read(&Registration {
        location: None,
        ..registration
    });
    assert_eq!(unlocated.first(), Some(&true));
    assert_eq!(unlocated.last(), Some(&false));
    assert_eq!(unlocated.len(), 2 * located.len());
}

#[test]
fn linked_worktrees_share_a_branch_graph_whose_read_does_not_block_writes() {
    use desktop_core::{GraphPhase, GraphRequest, GraphRun, GraphState, GraphView, run_graph};
    let scratch = tempfile::tempdir().unwrap();
    let main = scratch.path().join("main");
    let linked = scratch.path().join("linked");
    let profile = scratch.path().join("profile");
    for directory in [&main, &profile] {
        fs::create_dir(directory).unwrap();
    }
    let executable = resolve_git(None, scratch.path()).unwrap().path;
    let cli = |args: &[&str]| {
        let output = Command::new(&executable)
            .current_dir(&main)
            .args(["-c", "user.name=Mona", "-c", "user.email=mona@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
    };
    cli(&["init", "-b", "main"]);
    cli(&["commit", "--allow-empty", "-m", "Base"]);
    cli(&["commit", "--allow-empty", "-m", "Next"]);
    cli(&["worktree", "add", "-b", "topic", linked.to_str().unwrap()]);
    let service = GitRepositories {
        git: Git::new(executable.clone(), Arc::new(NativeProcess)),
        store: Arc::new(Mutex::new(Store::open(&profile).unwrap())),
        ownership: Ownership::default(),
        graphs: Some(desktop_storage::GraphFiles::new(
            scratch.path().join("graphs"),
        )),
    };
    let cancel = CancelToken::default();
    let primary = service.open(&main, &cancel).unwrap();
    let sibling = service.open(&linked, &cancel).unwrap();
    let group = service
        .ownership
        .group(primary.location.as_ref().unwrap().common_identity)
        .unwrap();
    let run = |registration: &Registration| {
        let (mut reads, mut rows) = (0, 0);
        let phase = run_graph(
            GraphRun {
                service: &service,
                registration,
                cancel: &cancel,
                view: &GraphView::default,
                pause: usize::MAX,
                publish: &mut |update| {
                    if update.phase == GraphPhase::Reading && update.reached.is_some() {
                        // A commit or a checkout can take the repository meanwhile.
                        assert!(group.try_write().is_ok());
                        reads += 1;
                    }
                    rows = update.layout.map_or(rows, |layout| layout.len());
                },
            },
            &mut GraphState::default(),
            GraphRequest::Refresh,
        );
        assert_eq!(phase, Ok(GraphPhase::Complete));
        (reads, rows)
    };
    assert_eq!(run(&primary), (1, 2));
    // The sibling reads nothing: the file already has its commits.
    assert_eq!(run(&sibling), (0, 2));
    service.forget(&primary).unwrap();
    assert_eq!(run(&sibling), (1, 2));
}
