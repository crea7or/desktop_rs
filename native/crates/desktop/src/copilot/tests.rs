use super::*;
use desktop_core::{
    AssistedPlanDecision, AssistedPlanningMode, AssistedSelectedPath, AssistedSelectionUnit,
    ConflictSide, DiffQuery, PartialSelection, validate_assisted_plan,
};
use std::{fs, process::Command};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};

#[test]
fn reviewed_git_content_is_the_only_payload_on_the_sdk_transport() {
    for unsafe_endpoint in [
        "http://provider.example.invalid/v1",
        "https://token@provider.example.invalid/v1",
        "https://provider.example.invalid/v1?token=value",
        "https://provider.example.invalid/v1#other",
    ] {
        assert!(validate_endpoint(unsafe_endpoint).is_err());
    }
    let scratch = tempfile::tempdir().unwrap();
    let repo = scratch.path().join("private-path-sentinel");
    let run = scratch.path().join("run");
    fs::create_dir(&repo).unwrap();
    fs::create_dir_all(run.join("work")).unwrap();
    fs::create_dir(run.join("state")).unwrap();
    let executable = desktop_platform::resolve_git(None, scratch.path())
        .unwrap()
        .path;
    let cmd = |args: &[&str]| {
        let output = Command::new(&executable)
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    cmd(&["init", "-b", "main"]);
    cmd(&["config", "--local", "core.autocrlf", "false"]);
    let context = "unchanged-context-sentinel\r\n".repeat(140);
    fs::write(
        repo.join("selected.txt"),
        format!("selected-before\r\n{context}excluded-before-sentinel\r\n"),
    )
    .unwrap();
    fs::write(repo.join("binary.dat"), b"\0binary-before-sentinel").unwrap();
    cmd(&["add", "--", "."]);
    cmd(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=fixture-no-hooks",
        "commit",
        "-m",
        "Base",
    ]);
    fs::write(
        repo.join("selected.txt"),
        format!("selected-after\r\n{context}excluded-after-sentinel\r\n"),
    )
    .unwrap();
    fs::write(repo.join("binary.dat"), b"\0binary-after-sentinel").unwrap();
    fs::write(repo.join("unselected.txt"), b"unselected-file-sentinel").unwrap();
    fs::write(repo.join("included.txt"), b"included-untracked-text\n").unwrap();
    let git = desktop_git::Git::new(executable, Arc::new(desktop_platform::NativeProcess));
    let cancel = CancelToken::default();
    let worktree = git.discover(&repo, &cancel).unwrap();
    let expected = git.status(&worktree, &cancel).unwrap();
    let selection = ["selected.txt", "binary.dat", "included.txt"].map(|path| {
        let change = expected
            .changes
            .iter()
            .find(|change| change.path.to_string() == path)
            .unwrap()
            .clone();
        let partial = (path == "selected.txt").then(|| {
            let query = DiffQuery::Worktree {
                head: expected.head.clone(),
                change: change.clone(),
                conflict: ConflictSide::Ours,
            };
            let review = git.diff_review(&worktree, &query, &cancel).unwrap();
            assert!(review.document.changed_lines().any(|id| id.hunk != 0));
            PartialSelection {
                query,
                reviewed_patch: review.document.raw().to_vec(),
                lines: review
                    .document
                    .changed_lines()
                    .filter(|id| id.hunk == 0)
                    .collect(),
            }
        });
        AssistedSelectedPath { change, partial }
    });
    let input = AssistedProposalInput {
        snapshot_id: "fixture-selection".into(),
        units: git
            .capture_assisted_content(&worktree, &expected, &selection, &cancel)
            .unwrap()
            .units,
    };
    assert_eq!(
        input.units[0].selected_diff.as_deref(),
        Some("-selected-before\r\n+selected-after\r\n")
    );
    assert!(input.units[1].selected_diff.is_none());
    assert_eq!(
        input.units[2].selected_diff.as_deref(),
        Some("+included-untracked-text\n")
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        for login in ["wrong-account", "fixture-account", "custom"] {
            let custom = login == "custom";
            let (outgoing, reader) = duplex(8192);
            let (mut writer, incoming) = duplex(8192);
            let client = Client::from_streams(ClientMode::Empty, incoming, outgoing, run.join("work")).unwrap();
            let peer = tokio::spawn(async move {
                let mut reader = BufReader::new(reader);
                let status = read_frame(&mut reader).await;
                assert_eq!(status["method"], "status.get");
                respond(&mut writer, &status, json!({"version": RUNTIME_VERSION, "protocolVersion": 4})).await;
                if !custom {
                    let auth = read_frame(&mut reader).await;
                    assert_eq!(auth["method"], "auth.getStatus");
                    respond(&mut writer, &auth, json!({
                        "isAuthenticated": true, "authType": "token", "host": "https://github.com", "login": login
                    })).await;
                    if login != "fixture-account" {
                        assert!(reader.fill_buf().await.unwrap().is_empty());
                        return;
                    }
                }
                let create = read_frame(&mut reader).await;
                assert_eq!(create["method"], "session.create");
                let params = &create["params"];
                if custom {
                    assert_eq!(params["github"]["capi"]["enabled"], false);
                    assert_eq!(params["inference"]["defaultProvider"], "desktop");
                    let wire = params.to_string();
                    assert!(wire.contains("https://provider.example.invalid/v1"));
                    assert!(wire.contains("controlled-custom-key"));
                    assert!(wire.contains("fixture-model"));
                }
                assert_eq!(params["tools"]["availableTools"], json!([]));
                assert_eq!(params["enableConfigDiscovery"], false);
                assert_eq!(params["hooks"]["enableRepositoryHooks"], false);
                assert_eq!(params["git"]["enableHostGitOperations"], false);
                let session_id = params["sessionId"].clone();
                respond(&mut writer, &create, json!({"sessionId": session_id})).await;
                let update = read_frame(&mut reader).await;
                assert_eq!(update["method"], "session.options.update");
                assert_eq!(update["params"]["instructions"]["skipCustomInstructions"], true);
                assert_eq!(update["params"]["tools"]["manageScheduleEnabled"], false);
                respond(&mut writer, &update, json!({"success":true})).await;
                let send = read_frame(&mut reader).await;
                assert_eq!(send["method"], "session.sendAndWait");
                assert_eq!(send["params"]["responseFormat"]["jsonSchema"]["schema"], response_schema());
                let wire = send.to_string();
                for excluded in [
                    "private-path-sentinel", "selected.txt", "binary.dat", "included.txt", "unselected.txt",
                    "unchanged-context-sentinel", "excluded-before-sentinel", "excluded-after-sentinel",
                    "binary-before-sentinel", "binary-after-sentinel", "unselected-file-sentinel",
                    "controlled-custom-key",
                ] {
                    assert!(!wire.contains(excluded), "Unexpected data in the model request: {excluded}");
                }
                let prompt = send["params"]["prompt"].as_str().unwrap();
                let (_, selection) = prompt.split_once("\n\n").unwrap();
                let payload: Value = serde_json::from_str(selection).unwrap();
                assert_eq!(payload, json!({"snapshotId":"fixture-selection","units":[
                    {"id":"change-1","change":"Modified","selectedDiff":"-selected-before\r\n+selected-after\r\n","changedLines":2},
                    {"id":"change-2","change":"Modified","selectedDiff":null},
                    {"id":"change-3","change":"Untracked","selectedDiff":"+included-untracked-text\n"}
                ]}));
                let proposal = json!({"result": {"kind":"plan","snapshotId":"fixture-selection","commits":[{
                    "title":"Update selected changes","description":"","changeIds":["change-1","change-2","change-3"]
                }]}});
                respond(&mut writer, &send, json!({"aborted":false,"messageId":"user-1","response":{
                    "type":"assistant.message","id":"assistant-event","timestamp":"2026-12-19T00:00:00Z",
                    "data":{"messageId":"assistant-1","originatingMessageId":"user-1","content":proposal.to_string()}
                }})).await;
                assert!(reader.fill_buf().await.unwrap().is_empty());
            });
            let provider = Copilot::new(&CopilotConfiguration {
                account: "fixture-account".into(),
                runtime: std::env::current_exe().unwrap(),
                model: custom.then(|| "fixture-model".into()),
                endpoint: custom.then(|| "https://provider.example.invalid/v1".into()),
            }, Secret::new(if custom { b"controlled-custom-key".to_vec() } else { b"controlled-token".to_vec() })).unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), request(&client, &run, &provider, plan_request(&input).unwrap()))
                .await.expect("controlled SDK request timed out");
            client.force_stop();
            if login == "fixture-account" || custom {
                let units = input.units.iter().map(|unit| AssistedSelectionUnit { id: &unit.id, changed_lines: None })
                    .collect::<Vec<_>>();
                assert!(matches!(validate_assisted_plan(&input.snapshot_id, &units, AssistedPlanningMode::Split,
                    &result.unwrap()).unwrap(), AssistedPlanDecision::Review(_)));
            } else {
                assert!(result.unwrap_err().contains("reviewed GitHub.com account"));
            }
            tokio::time::timeout(Duration::from_secs(5), peer).await.unwrap().unwrap();
        }
    });
}

async fn read_frame(reader: &mut BufReader<DuplexStream>) -> Value {
    let mut header = String::new();
    reader.read_line(&mut header).await.unwrap();
    let (_, size) = header
        .trim()
        .split_once(':')
        .expect("JSON-RPC Content-Length");
    let mut bytes = vec![0; size.trim().parse().unwrap()];
    header.clear();
    reader.read_line(&mut header).await.unwrap();
    assert!(header.trim().is_empty());
    reader.read_exact(&mut bytes).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn respond(writer: &mut DuplexStream, request: &Value, result: Value) {
    let bytes =
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":request["id"],"result":result})).unwrap();
    writer
        .write_all(format!("Content-Length: {}\r\n\r\n", bytes.len()).as_bytes())
        .await
        .unwrap();
    writer.write_all(&bytes).await.unwrap();
}

#[test]
fn reviewed_conflict_suggestions_recheck_and_change_only_the_selected_working_file() {
    use desktop_core::{
        ConflictResolution, LocalAction, LocalOutcome, LocalRequest, OperationStep,
    };
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let executable = desktop_platform::resolve_git(None, root).unwrap().path;
    let cli = |args: &[&str]| {
        Command::new(&executable)
            .current_dir(root)
            .args(args)
            .output()
            .unwrap()
    };
    let git = |args: &[&str]| {
        let output = cli(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.invalid"),
        ("core.autocrlf", "false"),
        ("core.hooksPath", "fixture-no-hooks"),
        ("commit.gpgsign", "false"),
        ("merge.conflictStyle", "diff3"),
    ] {
        git(&["config", "--local", key, value]);
    }
    let text = root.join("text.txt");
    let deleted = root.join("deleted.txt");
    let omitted = root.join("omitted.txt");
    fs::write(
        &text,
        "unchanged prefix sentinel\nbase text\nunchanged suffix sentinel\n",
    )
    .unwrap();
    fs::write(&deleted, "base deleted file\n").unwrap();
    fs::write(&omitted, "base omitted file\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "Base"]);
    git(&["branch", "incoming"]);
    fs::write(
        &text,
        "unchanged prefix sentinel\ncurrent text\nunchanged suffix sentinel\n",
    )
    .unwrap();
    fs::write(&deleted, "remaining side\n").unwrap();
    fs::write(&omitted, "ours omitted file\n").unwrap();
    git(&["commit", "-am", "Current side"]);
    git(&["switch", "incoming"]);
    fs::write(
        &text,
        "unchanged prefix sentinel\nincoming text\nunchanged suffix sentinel\n",
    )
    .unwrap();
    git(&["rm", "--", "deleted.txt"]);
    fs::write(&omitted, "incoming omitted file\n").unwrap();
    git(&["commit", "-am", "Incoming side"]);
    git(&["switch", "main"]);
    assert_eq!(cli(&["merge", "incoming"]).status.code(), Some(1));
    let service = desktop_git::Git::new(
        executable.clone(),
        Arc::new(desktop_platform::NativeProcess),
    );
    let cancel = CancelToken::default();
    let worktree = service.discover(root, &cancel).unwrap();
    let initial = service.inspect(worktree.clone(), &cancel).unwrap();
    let operation = initial.operation.unwrap();
    let status = initial.status;
    let path = |name| {
        status
            .changes
            .iter()
            .find(|change| change.path.to_string() == name)
            .unwrap()
            .path
            .clone()
    };
    let capture_as = |name, id: &str| {
        service
            .capture_conflict_suggestion(
                &worktree,
                &status,
                &operation,
                &path(name),
                id.into(),
                &cancel,
            )
            .unwrap()
    };
    let capture = |name| capture_as(name, "run");
    let bytes = fs::read(&text).unwrap();
    let index_path = root.join(".git/index");
    let index = fs::read(&index_path).unwrap();
    let snapshot = capture("text.txt");
    let model_input = serde_json::to_string(&snapshot.prompt).unwrap();
    assert!(
        model_input.contains("current text")
            && model_input.contains("base text")
            && model_input.contains("incoming text")
    );
    assert!(!model_input.contains("unchanged") && !model_input.contains("text.txt"));
    let response = |id, hunk| {
        json!({"snapshotId":id,"action":"resolve","reasoning":"Combined",
        "hunks":[{"id":hunk,"text":"combined\n"}]})
        .to_string()
    };
    assert!(
        capture("text.txt")
            .validate(response("old", 1).as_bytes())
            .is_err()
    );
    assert!(
        capture("text.txt")
            .validate(response("run", 2).as_bytes())
            .is_err()
    );
    assert!(
        capture("text.txt")
            .validate(
                br#"{"snapshotId":"run","action":"unresolved","reasoning":"Uncertain","hunks":[]}"#
            )
            .is_err()
    );
    assert_eq!(fs::read(&text).unwrap(), bytes);
    assert_eq!(fs::read(&index_path).unwrap(), index);
    let apply_batch = |suggestions| {
        service.mutate_local(
            &worktree,
            &LocalRequest {
                expected: status.clone(),
                action: LocalAction::ApplyConflictSuggestions(suggestions),
            },
            &cancel,
        )
    };
    let apply = |suggestion| apply_batch(vec![suggestion]);
    let stale = snapshot.validate(response("run", 1).as_bytes()).unwrap();
    fs::write(&text, b"external file edit\n").unwrap();
    assert!(matches!(apply(stale), LocalOutcome::Refused(_)));
    assert_eq!(fs::read(&text).unwrap(), b"external file edit\n");
    fs::write(&text, &bytes).unwrap();
    let review = capture("text.txt")
        .validate(response("run", 1).as_bytes())
        .unwrap();
    let attributes = root.join(".git/info/attributes");
    fs::write(&attributes, b"text.txt -diff\n").unwrap();
    assert!(matches!(apply(review), LocalOutcome::Refused(_)));
    assert_eq!(fs::read(&text).unwrap(), bytes);
    fs::remove_file(attributes).unwrap();
    let snapshot = capture("deleted.txt");
    assert_eq!(
        snapshot.prompt.deleted_side,
        Some(desktop_core::DeletedSide::Theirs)
    );
    let keep = snapshot
        .validate(
            br#"{"snapshotId":"run","action":"keep","reasoning":"Keep edited side","hunks":[]}"#,
        )
        .unwrap();
    assert_eq!(keep.resolution, ConflictResolution::Keep);
    assert!(matches!(apply(keep), LocalOutcome::Applied(_)));
    assert_eq!(fs::read_to_string(&deleted).unwrap(), "remaining side\n");
    let reply = json!({"resolutions":[
        {"snapshotId":"b","action":"resolve","reasoning":"Combined","hunks":[{"id":1,"text":"combined\n"}]},
        {"snapshotId":"a","action":"delete","reasoning":"Accept deletion","hunks":[]}
    ]});
    let captures = || {
        vec![
            capture_as("deleted.txt", "a"),
            capture_as("text.txt", "b"),
            capture_as("omitted.txt", "c"),
        ]
    };
    let mut unknown = reply.clone();
    unknown["resolutions"][0]["snapshotId"] = json!("other");
    assert!(
        desktop_core::validate_conflict_batch(captures(), &serde_json::to_vec(&unknown).unwrap())
            .is_err()
    );
    unknown["resolutions"][0]["snapshotId"] = json!("a");
    assert!(
        desktop_core::validate_conflict_batch(captures(), &serde_json::to_vec(&unknown).unwrap())
            .is_err()
    );
    let batch = || {
        let mut results =
            desktop_core::validate_conflict_batch(captures(), &serde_json::to_vec(&reply).unwrap())
                .unwrap()
                .into_iter();
        let deletion = results.next().unwrap().unwrap();
        let resolution = results.next().unwrap().unwrap();
        assert_eq!(deletion.resolution, ConflictResolution::Delete);
        assert!(results.next().unwrap().is_err());
        vec![deletion, resolution]
    };
    let reviewed = batch();
    fs::write(&text, b"external edit after batch review\n").unwrap();
    assert!(matches!(apply_batch(reviewed), LocalOutcome::Refused(_)));
    assert_eq!(fs::read_to_string(&deleted).unwrap(), "remaining side\n");
    assert_eq!(
        fs::read(&text).unwrap(),
        b"external edit after batch review\n"
    );
    fs::write(&text, bytes).unwrap();
    let reviewed = batch();
    fs::write(&omitted, b"manual edit in excluded conflict\n").unwrap();
    assert!(matches!(apply_batch(reviewed), LocalOutcome::Applied(_)));
    assert!(!deleted.exists());
    assert_eq!(
        fs::read(&omitted).unwrap(),
        b"manual edit in excluded conflict\n"
    );
    assert_eq!(
        fs::read_to_string(&text).unwrap(),
        "unchanged prefix sentinel\ncombined\nunchanged suffix sentinel\n"
    );
    assert_eq!(fs::read(&index_path).unwrap(), index);
    assert!(root.join(".git/MERGE_HEAD").exists());
    let refreshed = service.inspect(worktree.clone(), &cancel).unwrap();
    let stage = service
        .review_operation_step(
            &worktree,
            &OperationStep::Stage(path("text.txt")),
            refreshed.operation.as_ref().unwrap(),
            &refreshed.status,
            &cancel,
        )
        .unwrap();
    let outcome = service.mutate_local(
        &worktree,
        &LocalRequest {
            expected: refreshed.status,
            action: LocalAction::ResumeOperation(stage),
        },
        &cancel,
    );
    assert!(matches!(outcome, LocalOutcome::Applied(_)), "{outcome:?}");
}
