//! The branch graph against real repositories.

use desktop_core::{
    CancelToken, Commit, GraphLayout, GraphPart, GraphPhase, GraphRequest, GraphRun, GraphScope,
    GraphState, GraphTips, GraphUpdate, GraphView, HistoryGraph, ObjectId, Registration,
    RepositoryId, ServiceError, run_graph,
};
use desktop_git::Git;
use desktop_platform::{NativeProcess, resolve_git};
use std::{
    collections::HashMap,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

struct Fixture {
    scratch: TempDir,
    executable: PathBuf,
    git: Git,
    file: Mutex<Option<Vec<u8>>>,
    /// How many commits Git listed.
    read: Mutex<usize>,
}

impl HistoryGraph for Fixture {
    fn graph_tips(
        &self,
        at: &Registration,
        cancel: &CancelToken,
    ) -> Result<GraphTips, ServiceError> {
        let worktree = self.git.discover(&at.path, cancel)?;
        Ok(self.git.graph_tips(&worktree, cancel)?)
    }

    fn stream_graph(
        &self,
        at: &Registration,
        from: &[ObjectId],
        without: &[ObjectId],
        cancel: &CancelToken,
        send: &mut (dyn FnMut(GraphPart) -> bool + Send),
    ) -> Result<(), ServiceError> {
        let worktree = self.git.discover(&at.path, cancel)?;
        self.git
            .stream_graph(&worktree, from, without, cancel, &mut |part| {
                *self.read.lock().unwrap() += part.len();
                send(part)
            })?;
        Ok(())
    }

    fn load_graph(&self, _: &Registration) -> Option<Vec<u8>> {
        self.file.lock().unwrap().clone()
    }

    fn save_graph(&self, _: &Registration, bytes: &[u8]) {
        *self.file.lock().unwrap() = Some(bytes.to_vec());
    }
}

const ALL: GraphView = GraphView {
    scope: GraphScope::All,
    hide_merged: false,
};

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let executable = resolve_git(None, scratch.path()).unwrap().path;
        Self {
            git: Git::new(executable.clone(), Arc::new(NativeProcess)),
            scratch,
            executable,
            file: Mutex::default(),
            read: Mutex::default(),
        }
    }

    fn command(&self, directory: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(&self.executable);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().to_uppercase().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        command
            .current_dir(directory)
            .env("HOME", self.scratch.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=Mona", "-c", "user.email=mona@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args);
        command
    }

    fn run(&self, directory: &Path, args: &[&str]) -> String {
        let output = self.command(directory, args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn init(&self, name: &str, format: &str) -> PathBuf {
        let path = self.scratch.path().join(name);
        fs::create_dir(&path).unwrap();
        self.run(
            &path,
            &["init", "-b", "main", &format!("--object-format={format}")],
        );
        path
    }

    /// `count` commits on main; every tenth merges a branch of two commits made beside it.
    fn import(&self, path: &Path, count: usize) {
        let mut input = String::new();
        let mut mark = 0;
        let mut commit = |input: &mut String, branch: &str, from: &[usize]| {
            mark += 1;
            let summary = format!("Commit {mark}");
            writeln!(input, "commit refs/heads/{branch}\nmark :{mark}").unwrap();
            writeln!(
                input,
                "committer Mona <mona@example.com> {} +0000\ndata {}\n{summary}",
                1_700_000_000 + mark * 60,
                summary.len()
            )
            .unwrap();
            for (index, from) in from.iter().enumerate() {
                let kind = if index == 0 { "from" } else { "merge" };
                writeln!(input, "{kind} :{from}").unwrap();
            }
            mark
        };
        let mut main = commit(&mut input, "main", &[]);
        while main < count {
            if main % 10 == 0 {
                let side = commit(&mut input, "side", &[main]);
                let side = commit(&mut input, "side", &[side]);
                main = commit(&mut input, "main", &[main]);
                main = commit(&mut input, "main", &[main, side]);
            } else {
                main = commit(&mut input, "main", &[main]);
            }
        }
        commit(&mut input, "topic", &[main - 3]);
        let mut child = self
            .command(path, &["fast-import", "--quiet", "--force"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
    }

    fn graph(&self, path: &Path, state: &mut GraphState, request: GraphRequest) -> Seen {
        self.graph_until(path, state, request, |_| false)
    }

    /// Cancels the run once `stop` says so.
    fn graph_until(
        &self,
        path: &Path,
        state: &mut GraphState,
        request: GraphRequest,
        stop: impl Fn(&GraphUpdate) -> bool + Sync,
    ) -> Seen {
        *self.read.lock().unwrap() = 0;
        let cancel = CancelToken::default();
        let mut updates = Vec::new();
        let phase = run_graph(
            GraphRun {
                service: self,
                registration: &registration(path),
                cancel: &cancel,
                view: &|| ALL,
                pause: usize::MAX,
                publish: &mut |update: GraphUpdate| {
                    if stop(&update) {
                        cancel.cancel();
                    }
                    updates.push(update);
                },
            },
            state,
            request,
        )
        .unwrap();
        Seen {
            phase,
            updates,
            read: *self.read.lock().unwrap(),
        }
    }

    /// Compares the graph with the commits and parents Git lists.
    fn check(&self, path: &Path, seen: &Seen) {
        let layout = seen.layout();
        let listed = self.run(path, &["rev-list", "--parents", "--branches", "--remotes"]);
        let listed: HashMap<&str, Vec<&str>> = listed
            .lines()
            .map(|line| {
                let mut ids = line.split(' ');
                (ids.next().unwrap(), ids.collect())
            })
            .collect();
        assert_eq!(layout.len(), listed.len());
        let at: HashMap<String, usize> = (0..layout.len())
            .map(|row| (layout.id(row).unwrap().as_str().to_owned(), row))
            .collect();
        for (row, line) in layout.lines(0..layout.len()).iter().enumerate() {
            let parents = &listed[layout.id(row).unwrap().as_str()];
            assert!(parents.iter().all(|parent| at[*parent] > row));
            assert_eq!(line.leaves, !parents.is_empty());
            assert_eq!(line.merges.len(), parents.len().saturating_sub(1));
            assert!(!line.cut);
        }
    }
}

struct Seen {
    phase: GraphPhase,
    updates: Vec<GraphUpdate>,
    read: usize,
}

impl Seen {
    fn layout(&self) -> &GraphLayout {
        self.updates
            .iter()
            .rev()
            .find_map(|update| update.layout.as_ref())
            .unwrap()
    }

    fn rows(&self) -> Vec<(ObjectId, u32)> {
        let layout = self.layout();
        layout
            .lines(0..layout.len())
            .iter()
            .enumerate()
            .map(|(row, line)| (layout.id(row).unwrap(), line.column))
            .collect()
    }
}

fn registration(path: &Path) -> Registration {
    Registration {
        id: RepositoryId(1),
        path: path.into(),
        alias: None,
        git_dir: None,
        location: None,
    }
}

#[test]
fn a_large_history_arrives_in_parts_and_can_be_stopped_and_continued() {
    let fixture = Fixture::new();
    let repository = fixture.init("large", "sha1");
    fixture.import(&repository, 30_000);
    let whole = fixture.graph(
        &repository,
        &mut GraphState::default(),
        GraphRequest::Reload,
    );
    assert_eq!(whole.phase, GraphPhase::Complete);
    fixture.check(&repository, &whole);
    let first = whole.updates[0].layout.as_ref().unwrap().len();
    assert!((1..=2_000).contains(&first), "{first}");

    *fixture.file.lock().unwrap() = None;
    let mut state = GraphState::default();
    let stopped = fixture.graph_until(&repository, &mut state, GraphRequest::Refresh, |update| {
        update.commits > 0
    });
    assert_eq!(stopped.phase, GraphPhase::Stopped);
    assert!(stopped.layout().len() < whole.layout().len());
    // Continue here, and in a new session from the saved file.
    let saved = fixture.file.lock().unwrap().clone();
    for state in [&mut state, &mut GraphState::default()] {
        fixture.file.lock().unwrap().clone_from(&saved);
        let continued = fixture.graph(&repository, state, GraphRequest::Continue);
        assert_eq!(continued.phase, GraphPhase::Complete);
        assert_eq!(continued.rows(), whole.rows());
    }
}

#[test]
fn a_refresh_reads_what_changed_and_equals_a_fresh_graph() {
    let fixture = Fixture::new();
    let repository = fixture.init("changing", "sha1");
    fixture.import(&repository, 300);
    let mut state = GraphState::default();
    fixture.graph(&repository, &mut state, GraphRequest::Refresh);
    fixture.run(&repository, &["reset", "--hard", "--quiet"]);
    let steps: &[(&[&[&str]], usize)] = &[
        (&[&["commit", "--allow-empty", "-m", "New"]], 1),
        (&[&["branch", "-D", "topic"]], 0),
        // A force push or a rebase.
        (
            &[
                &["reset", "--hard", "--quiet", "HEAD~5"],
                &["commit", "--allow-empty", "-m", "Other"],
            ],
            1,
        ),
        // An unrelated history, and HEAD on no branch.
        (
            &[
                &["checkout", "--quiet", "--orphan", "alone"],
                &["commit", "--allow-empty", "-m", "Alone"],
                &["checkout", "--quiet", "--detach"],
            ],
            1,
        ),
    ];
    for (commands, reads) in steps {
        for command in *commands {
            fixture.run(&repository, command);
        }
        let refreshed = fixture.graph(&repository, &mut state, GraphRequest::Refresh);
        assert_eq!(refreshed.read, *reads, "{commands:?}");
        fixture.check(&repository, &refreshed);
        let reopened = fixture.graph(
            &repository,
            &mut GraphState::default(),
            GraphRequest::Refresh,
        );
        assert_eq!((reopened.read, reopened.rows()), (0, refreshed.rows()));
        let fresh = fixture.graph(
            &repository,
            &mut GraphState::default(),
            GraphRequest::Reload,
        );
        assert_eq!(refreshed.rows(), fresh.rows());
    }

    // The previous tip is gone from the repository, so it cannot be excluded.
    fixture.run(&repository, &["checkout", "--quiet", "main"]);
    let mut state = GraphState::default();
    fixture.graph(&repository, &mut state, GraphRequest::Refresh);
    fixture.run(
        &repository,
        &["commit", "--amend", "--allow-empty", "-m", "Amended"],
    );
    fixture.run(&repository, &["reflog", "expire", "--expire=now", "--all"]);
    fixture.run(&repository, &["gc", "--quiet", "--prune=now"]);
    let refreshed = fixture.graph(&repository, &mut state, GraphRequest::Refresh);
    assert_eq!(refreshed.phase, GraphPhase::Complete);
    fixture.check(&repository, &refreshed);
}

#[test]
fn shallow_sha256_and_empty_repositories_have_graphs() {
    let fixture = Fixture::new();
    let source = fixture.init("source", "sha256");
    let empty = fixture.graph(&source, &mut GraphState::default(), GraphRequest::Refresh);
    assert_eq!(
        (empty.phase, empty.layout().len()),
        (GraphPhase::Complete, 0)
    );

    fixture.import(&source, 60);
    let mut state = GraphState::default();
    let seen = fixture.graph(&source, &mut state, GraphRequest::Refresh);
    fixture.check(&source, &seen);

    // Details come back in the order asked for.
    let cancel = CancelToken::default();
    let worktree = fixture.git.discover(&source, &cancel).unwrap();
    let ids: Vec<_> = [40, 2, 17]
        .iter()
        .map(|row| seen.layout().id(*row).unwrap())
        .collect();
    let commits: Vec<Commit> = fixture.git.graph_commits(&worktree, &ids, &cancel).unwrap();
    assert_eq!(
        commits.iter().map(|commit| &commit.id).collect::<Vec<_>>(),
        ids.iter().collect::<Vec<_>>()
    );
    assert!(
        commits
            .iter()
            .all(|commit| commit.summary.starts_with("Commit ") && commit.author == "Mona")
    );

    let clone = fixture.scratch.path().join("shallow");
    let url = format!("file://{}", source.to_str().unwrap().replace('\\', "/"));
    let clone_name = clone.to_str().unwrap();
    fixture.run(
        &source,
        &["clone", "--quiet", "--depth=5", &url, clone_name],
    );
    *fixture.file.lock().unwrap() = None;
    let mut state = GraphState::default();
    let shallow = fixture.graph(&clone, &mut state, GraphRequest::Refresh);
    fixture.check(&clone, &shallow);
    assert!(shallow.layout().len() < seen.layout().len());
    // Commits at the old boundary get their parents back.
    fixture.run(&clone, &["fetch", "--quiet", "--unshallow"]);
    let deepened = fixture.graph(&clone, &mut state, GraphRequest::Refresh);
    fixture.check(&clone, &deepened);
    assert!(deepened.layout().len() > shallow.layout().len());
}

/// Prints how long the graph of the repository in `GRAPH_REPOSITORY` takes:
/// `cargo test --release -p desktop-git --test graph -- --ignored --nocapture measure`.
/// Only reads the repository.
#[test]
#[ignore = "needs a repository in GRAPH_REPOSITORY"]
fn measure_a_repository() {
    use std::time::{Duration, Instant};
    let path = PathBuf::from(std::env::var_os("GRAPH_REPOSITORY").expect("GRAPH_REPOSITORY"));
    let fixture = Fixture::new();
    let at = Registration {
        id: RepositoryId(1),
        path,
        alias: None,
        git_dir: None,
        location: None,
    };
    let run = |name: &str, state: &mut GraphState, request, stop_after: Option<Duration>| {
        let cancel = CancelToken::default();
        let started = Instant::now();
        let mut first = None;
        let mut updates = 0;
        let mut last = GraphLayout::default();
        let mut commits = 0;
        std::thread::scope(|scope| {
            if let Some(after) = stop_after {
                let cancel = &cancel;
                scope.spawn(move || {
                    std::thread::sleep(after);
                    cancel.cancel();
                });
            }
            let phase = run_graph(
                GraphRun {
                    service: &fixture,
                    registration: &at,
                    cancel: &cancel,
                    view: &|| ALL,
                    pause: usize::MAX,
                    publish: &mut |update: GraphUpdate| {
                        updates += 1;
                        commits = update.commits;
                        if let Some(layout) = update.layout {
                            if !layout.is_empty() {
                                first.get_or_insert_with(|| started.elapsed());
                            }
                            last = layout;
                        }
                    },
                },
                state,
                request,
            );
            println!(
                "{name}: {phase:?}, first rows {first:?}, end {:?}, {commits} commits, \
                 {} columns, {updates} updates",
                started.elapsed(),
                last.columns(),
            );
        });
        last
    };
    let mut state = GraphState::default();
    let layout = run("read", &mut state, GraphRequest::Refresh, None);
    run("refresh", &mut state, GraphRequest::Refresh, None);
    let middle = layout.len() / 2;
    let started = Instant::now();
    let rows = layout.lines(middle..middle + 60);
    println!("60 rows drawn from {:?}: {}", started.elapsed(), rows.len());
    let started = Instant::now();
    let found = layout.id(middle).and_then(|id| layout.find(&id));
    println!("found {found:?} in {:?}", started.elapsed());
    println!(
        "file {} MB",
        fixture.file.lock().unwrap().as_ref().map_or(0, Vec::len) >> 20
    );
    run(
        "cached",
        &mut GraphState::default(),
        GraphRequest::Refresh,
        None,
    );
    *fixture.file.lock().unwrap() = None;
    let stop = Some(Duration::from_millis(700));
    run(
        "stop at 0.7 s",
        &mut GraphState::default(),
        GraphRequest::Refresh,
        stop,
    );
}
