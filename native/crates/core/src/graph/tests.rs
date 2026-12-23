use super::*;
use crate::{CancelToken, Registration, RepositoryId, ServiceError};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

fn raw(name: &str) -> RawId {
    // Spread like real ids, readable in failures.
    let mut id = RawId::default();
    let hash = name.bytes().fold(17_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    });
    id[..8].copy_from_slice(&hash.to_le_bytes());
    id[8..8 + name.len().min(12)].copy_from_slice(&name.as_bytes()[..name.len().min(12)]);
    id
}

fn oid(name: &str) -> ObjectId {
    ObjectId::from_raw(&raw(name)[..20])
}

/// A repository in memory: commits as (name, parents), oldest last.
#[derive(Default)]
struct Fixture {
    commits: HashMap<RawId, (i64, Vec<RawId>)>,
    /// The order Git would list them in.
    listed: Vec<RawId>,
    tips: Option<GraphTips>,
    part: usize,
    /// Cancels the run after this many parts.
    stop_after: Option<usize>,
    cancel: Mutex<CancelToken>,
    read: AtomicUsize,
    file: Mutex<Option<Vec<u8>>>,
    fail: bool,
}

impl Fixture {
    fn new(commits: &[(&str, &[&str])], branches: &[(&str, &str)]) -> Self {
        let mut fixture = Self {
            part: 2,
            ..Self::default()
        };
        for (index, (name, parents)) in commits.iter().enumerate() {
            fixture.listed.push(raw(name));
            fixture.commits.insert(
                raw(name),
                (
                    (commits.len() - index) as i64,
                    parents.iter().map(|parent| raw(parent)).collect(),
                ),
            );
        }
        fixture.set_tips(branches);
        fixture
    }

    /// The first branch is the checked-out one; the default is `main`.
    fn set_tips(&mut self, branches: &[(&str, &str)]) {
        self.tips = Some(GraphTips {
            format: ObjectFormat::Sha1,
            head: branches.first().map(|(_, commit)| oid(commit)),
            branch: branches.first().map(|(name, _)| full(name)),
            default: Some("refs/heads/main".into()),
            branches: branches
                .iter()
                .map(|(name, commit)| (full(name), oid(commit)))
                .collect(),
            boundary: Vec::new(),
        });
    }

    fn reach(&self, from: &[ObjectId]) -> HashSet<RawId> {
        let mut reached = HashSet::new();
        let mut stack: Vec<_> = from.iter().map(ObjectId::raw).collect();
        while let Some(id) = stack.pop() {
            if let Some((_, parents)) = self.commits.get(&id)
                && reached.insert(id)
            {
                stack.extend(parents);
            }
        }
        reached
    }

    fn run(&self, state: &mut GraphState, request: GraphRequest, view: GraphView) -> Seen {
        self.run_paused(state, request, view, usize::MAX)
    }

    fn run_paused(
        &self,
        state: &mut GraphState,
        request: GraphRequest,
        view: GraphView,
        pause: usize,
    ) -> Seen {
        let cancel = CancelToken::default();
        *self.cancel.lock().unwrap() = cancel.clone();
        let mut updates = Vec::new();
        let phase = run_graph(
            GraphRun {
                service: self,
                registration: &registration(),
                cancel: &cancel,
                view: &|| view,
                pause,
                publish: &mut |update| updates.push(update),
            },
            state,
            request,
        );
        Seen { updates, phase }
    }

    fn fresh(&self, view: GraphView) -> String {
        self.run(&mut GraphState::default(), GraphRequest::Reload, view)
            .picture(self)
    }

    fn name(&self, id: &ObjectId) -> String {
        let raw = id.raw();
        String::from_utf8_lossy(&raw[8..])
            .trim_end_matches('\0')
            .to_owned()
    }
}

struct Seen {
    updates: Vec<GraphUpdate>,
    phase: Result<GraphPhase, ServiceError>,
}

impl Seen {
    fn layout(&self) -> &GraphLayout {
        self.updates
            .iter()
            .rev()
            .find_map(|update| update.layout.as_ref())
            .expect("a picture was published")
    }

    fn picture(&self, fixture: &Fixture) -> String {
        picture(self.layout(), fixture)
    }
}

/// One line per commit: its name, column and what happens there.
fn picture(layout: &GraphLayout, fixture: &Fixture) -> String {
    layout
        .lines(0..layout.len())
        .iter()
        .enumerate()
        .map(|(row, line)| {
            let columns = |lanes: &[(u32, std::sync::Arc<GraphLine>)]| {
                lanes
                    .iter()
                    .map(|(column, _)| column.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let mut text = format!(
                "{} @{}",
                fixture.name(&layout.id(row).unwrap()),
                line.column
            );
            if !line.through.is_empty() {
                text += &format!(" |{}", columns(&line.through));
            }
            if !line.joins.is_empty() {
                text += &format!(" <{}", columns(&line.joins));
            }
            for (column, _, starts) in &line.merges {
                text += &format!(" {}{column}", if *starts { "+" } else { "=" });
            }
            if line.cut {
                text += " cut";
            }
            text + "\n"
        })
        .collect()
}

fn full(name: &str) -> String {
    if name.contains('/') {
        format!("refs/remotes/{name}")
    } else {
        format!("refs/heads/{name}")
    }
}

fn registration() -> Registration {
    Registration {
        id: RepositoryId(1),
        path: "repository".into(),
        alias: None,
        git_dir: None,
        location: None,
    }
}

impl HistoryGraph for Fixture {
    fn graph_tips(&self, _: &Registration, _: &CancelToken) -> Result<GraphTips, ServiceError> {
        Ok(self.tips.clone().unwrap())
    }

    fn stream_graph(
        &self,
        _: &Registration,
        from: &[ObjectId],
        without: &[ObjectId],
        cancel: &CancelToken,
        send: &mut (dyn FnMut(GraphPart) -> bool + Send),
    ) -> Result<(), ServiceError> {
        let (wanted, known) = (self.reach(from), self.reach(without));
        let mut parts = 0;
        let mut part = GraphPart::default();
        for id in &self.listed {
            if !wanted.contains(id) || known.contains(id) {
                continue;
            }
            self.read.fetch_add(1, Ordering::Relaxed);
            let (time, parents) = &self.commits[id];
            part.push(*time, *id, parents.iter().copied());
            if part.len() == self.part {
                parts += 1;
                if self.stop_after == Some(parts) {
                    cancel.cancel();
                }
                if !send(std::mem::take(&mut part)) || cancel.is_cancelled() {
                    return Ok(());
                }
                if self.fail {
                    return Err("Git failed.".into());
                }
            }
        }
        if !part.is_empty() {
            send(part);
        }
        Ok(())
    }

    fn load_graph(&self, _: &Registration) -> Option<Vec<u8>> {
        self.file.lock().unwrap().clone()
    }

    fn save_graph(&self, _: &Registration, bytes: &[u8]) {
        *self.file.lock().unwrap() = Some(bytes.to_vec());
    }
}

const LOCAL: GraphView = GraphView {
    scope: GraphScope::Local,
    hide_merged: false,
};

fn drawn(commits: &[(&str, &[&str])], branches: &[(&str, &str)]) -> String {
    Fixture::new(commits, branches).fresh(LOCAL)
}

#[test]
fn a_straight_line_stays_in_one_column() {
    assert_eq!(
        drawn(
            &[("c", &["b"]), ("b", &["a"]), ("a", &[])],
            &[("main", "c")]
        ),
        "c @0\nb @0\na @0\n"
    );
}

#[test]
fn a_branch_splits_off_and_is_merged() {
    assert_eq!(
        drawn(
            &[
                ("d", &["c", "f2"]),
                ("f2", &["f1"]),
                ("c", &["a"]),
                ("f1", &["a"]),
                ("a", &[]),
            ],
            &[("main", "d")],
        ),
        "d @0 +1\nf2 @1 |0\nc @0 |1\nf1 @1 |0\na @0 <1\n"
    );
}

#[test]
fn a_merge_of_three_parents_starts_two_lines() {
    assert_eq!(
        drawn(
            &[
                ("m", &["a", "b", "c"]),
                ("a", &["r"]),
                ("b", &["r"]),
                ("c", &["r"]),
                ("r", &[]),
            ],
            &[("main", "m")],
        ),
        "m @0 +1 +2\na @0 |1,2\nb @1 |0,2\nc @2 |0,1\nr @0 <1,2\n"
    );
}

#[test]
fn unrelated_histories_reuse_a_free_column() {
    assert_eq!(
        drawn(
            &[("m", &[]), ("y", &["x"]), ("x", &[]), ("q", &[])],
            &[("main", "m"), ("other", "y"), ("third", "q")],
        ),
        "m @0\ny @0\nx @0\nq @0\n"
    );
}

#[test]
fn crossing_branches_meet_lines_already_there() {
    // Each branch merged the other.
    assert_eq!(
        drawn(
            &[
                ("m2", &["m1", "f1"]),
                ("f2", &["f1", "m1"]),
                ("m1", &["r"]),
                ("f1", &["r"]),
                ("r", &[]),
            ],
            &[("main", "m2"), ("feature", "f2")],
        ),
        "m2 @0 +1\nf2 @2 |0,1 =0\nm1 @0 |1,2\nf1 @1 |0 <2\nr @0 <1\n"
    );
}

#[test]
fn the_default_and_current_branches_keep_the_first_columns() {
    let fixture = Fixture::new(
        &[("o", &["r"]), ("f", &["m"]), ("m", &["r"]), ("r", &[])],
        &[("feature", "f"), ("main", "m"), ("old", "o")],
    );
    let seen = fixture.run(&mut GraphState::default(), GraphRequest::Refresh, LOCAL);
    assert_eq!(
        seen.picture(&fixture),
        "o @2\nf @1 |2\nm @0 |2 <1\nr @0 <2\n"
    );
    let lines = seen.layout().lines(0..4);
    assert_eq!(lines[2].line.color, 0);
    assert_eq!(lines[0].line.branch(), Some("refs/heads/old"));
    assert!(!lines[0].enters && lines[0].leaves);
}

#[test]
fn a_commit_listed_after_its_parent_is_put_right_at_the_end() {
    let mut fixture = Fixture::new(
        &[("c", &["b"]), ("a", &[]), ("b", &["a"])],
        &[("main", "c")],
    );
    fixture.part = 1;
    let seen = fixture.run(&mut GraphState::default(), GraphRequest::Refresh, LOCAL);
    assert_eq!(seen.picture(&fixture), "c @0\nb @0\na @0\n");
    // Rows appear while reading, and none is lost for being early.
    assert!(seen.updates.len() >= 2);
    let mut store = GraphStore::new(ObjectFormat::Sha1);
    let tips = fixture.tips.clone().unwrap();
    let mut layouter = GraphLayouter::new(&mut store, &tips, LOCAL);
    let mut part = GraphPart::default();
    part.push(2, raw("a"), []);
    part.push(3, raw("c"), [raw("b"), raw("a")]);
    part.push(1, raw("b"), [raw("a")]);
    store.add(&part);
    layouter.extend(&store);
    // `a` waited for `c`; `b` came after it.
    assert_eq!(
        picture(&layouter.snapshot(), &fixture),
        "c @0 +1\na @1 |0\nb @0 cut\n"
    );
}

#[test]
fn hiding_merged_branches_follows_first_parents() {
    let fixture = Fixture::new(
        &[
            ("w", &["d"]),
            ("d", &["c", "f"]),
            ("f", &["a"]),
            ("c", &["a"]),
            ("a", &[]),
        ],
        &[("main", "d"), ("feature", "f"), ("work", "w")],
    );
    let view = GraphView {
        hide_merged: true,
        ..LOCAL
    };
    assert_eq!(fixture.fresh(view), "w @1\nd @0 <1\nc @0\na @0\n");
}

/// Commits with random parents, and a generator to vary them.
fn random(seed: &mut u64, count: usize) -> Vec<(String, Vec<String>)> {
    let mut next = |limit: usize| {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed % limit as u64) as usize
    };
    (0..count)
        .map(|index| {
            let older = count - index - 1;
            let parents = [0, 1, 1, 1, 1, 2, 2, 3][next(8)].min(older);
            let mut names = Vec::new();
            for _ in 0..parents {
                let name = format!("c{}", index + 1 + next(older.min(12)));
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            (format!("c{index}"), names)
        })
        .collect()
}

/// Follows every drawn line down and checks it ends at the right commit.
fn check_lines(layout: &GraphLayout, fixture: &Fixture, view: GraphView) {
    let rows = layout.lines(0..layout.len());
    let at: HashMap<RawId, usize> = (0..layout.len())
        .map(|row| (layout.id(row).unwrap().raw(), row))
        .collect();
    assert_eq!(at.len(), layout.len(), "a commit is drawn twice");
    let end = |mut row: usize, column: u32| loop {
        row += 1;
        let line = &rows[row];
        if line.column == column || line.joins.iter().any(|(joined, _)| *joined == column) {
            assert!(line.column != column || line.enters);
            return row;
        }
        assert!(line.through.iter().any(|(through, _)| *through == column));
    };
    for (row, line) in rows.iter().enumerate() {
        let id = layout.id(row).unwrap().raw();
        let parents = &fixture.commits[&id].1;
        let shown = if view.hide_merged { 1 } else { usize::MAX };
        let mut drawn = Vec::new();
        if line.leaves {
            drawn.push(end(row, line.column));
        }
        drawn.extend(line.merges.iter().map(|(column, _, _)| end(row, *column)));
        let expected: Vec<_> = parents.iter().take(shown).map(|id| at[id]).collect();
        assert_eq!(drawn, expected);
        assert!(!line.cut);
        // Any window gives the same rows as the whole.
        assert_eq!(layout.lines(row..row + 1)[0], *line);
    }
}

#[test]
fn random_histories_connect_every_commit_to_its_parents() {
    let mut seed = 0x2545_f491_4f6c_dd1d;
    for round in 0..60 {
        let commits = random(&mut seed, 20 + round * 10);
        let borrowed: Vec<(&str, Vec<&str>)> = commits
            .iter()
            .map(|(name, parents)| (name.as_str(), parents.iter().map(String::as_str).collect()))
            .collect();
        let slices: Vec<(&str, &[&str])> = borrowed
            .iter()
            .map(|(name, parents)| (*name, parents.as_slice()))
            .collect();
        let branches = [("topic", "c3"), ("main", "c1"), ("a", "c0"), ("b", "c9")];
        let mut fixture = Fixture::new(&slices, &branches);
        for hide_merged in [false, true] {
            let view = GraphView {
                hide_merged,
                ..LOCAL
            };
            fixture.part = 1_000_000;
            let whole = fixture.fresh(view);
            fixture.part = 1 + round % 7;
            let seen = fixture.run(&mut GraphState::default(), GraphRequest::Reload, view);
            assert_eq!(seen.picture(&fixture), whole);
            check_lines(seen.layout(), &fixture, view);

            // Stopping and continuing gives the same picture, also through the saved file.
            fixture.stop_after = Some(2);
            let mut state = GraphState::default();
            *fixture.file.lock().unwrap() = None;
            fixture.run(&mut state, GraphRequest::Refresh, view);
            fixture.stop_after = None;
            let mut reopened = GraphState::default();
            for state in [&mut state, &mut reopened] {
                let seen = fixture.run(state, GraphRequest::Continue, view);
                assert_eq!(seen.phase, Ok(GraphPhase::Complete));
                assert_eq!(seen.picture(&fixture), whole);
            }
        }
    }
}

const HISTORY: &[(&str, &[&str])] = &[
    ("n2", &["n1"]),
    ("n1", &["d"]),
    ("g", &["c"]),
    ("d", &["c", "f"]),
    ("f", &["a"]),
    ("c", &["b"]),
    ("b", &["a"]),
    ("a", &[]),
];

#[test]
fn a_refresh_reads_only_new_commits_and_equals_a_fresh_graph() {
    let mut fixture = Fixture::new(HISTORY, &[("main", "d")]);
    let mut state = GraphState::default();
    let seen = fixture.run(&mut state, GraphRequest::Refresh, LOCAL);
    assert_eq!(seen.phase, Ok(GraphPhase::Complete));
    assert_eq!(fixture.read.swap(0, Ordering::Relaxed), 5);

    // Nothing changed: nothing is read, and the picture on screen holds.
    let seen = fixture.run(&mut state, GraphRequest::Refresh, LOCAL);
    assert_eq!(fixture.read.load(Ordering::Relaxed), 0);
    assert!(seen.updates.iter().all(|update| update.layout.is_none()));

    // From the file: shown at once.
    let mut state = GraphState::default();
    let seen = fixture.run(&mut state, GraphRequest::Refresh, LOCAL);
    assert_eq!(fixture.read.load(Ordering::Relaxed), 0);
    assert_eq!(seen.layout().len(), 5);

    for (branches, reads) in [
        // New commits, and a new branch.
        (&[("main", "n2"), ("g", "g")][..], 3),
        // The branch is deleted.
        (&[("main", "n2")], 0),
        // A force push drops commits.
        (&[("main", "c")], 0),
        // The dropped commits come back.
        (&[("main", "n1"), ("x/y", "g")], 3),
    ] {
        fixture.set_tips(branches);
        fixture.read.store(0, Ordering::Relaxed);
        let seen = fixture.run(&mut state, GraphRequest::Refresh, LOCAL);
        assert_eq!(fixture.read.load(Ordering::Relaxed), reads, "{branches:?}");
        assert_eq!(seen.phase, Ok(GraphPhase::Complete));
        let refreshed = seen.picture(&fixture);
        let saved = fixture.file.lock().unwrap().clone();
        assert_eq!(refreshed, fixture.fresh(LOCAL));
        *fixture.file.lock().unwrap() = saved;
        let reopened = fixture.run(&mut GraphState::default(), GraphRequest::Refresh, LOCAL);
        assert_eq!(reopened.picture(&fixture), refreshed);
    }

    // Another view reads only what it adds.
    fixture.read.store(0, Ordering::Relaxed);
    let all = GraphView {
        scope: GraphScope::All,
        hide_merged: false,
    };
    let seen = fixture.run(&mut state, GraphRequest::Refresh, all);
    assert_eq!(fixture.read.load(Ordering::Relaxed), 1);
    assert_eq!(seen.picture(&fixture), fixture.fresh(all));
}

#[test]
fn a_stopped_graph_takes_new_commits_but_not_older_history() {
    let mut fixture = Fixture::new(HISTORY, &[("main", "d")]);
    fixture.stop_after = Some(1);
    let mut state = GraphState::default();
    let seen = fixture.run(&mut state, GraphRequest::Refresh, LOCAL);
    assert_eq!(seen.phase, Ok(GraphPhase::Stopped));
    assert_eq!(seen.updates.last().unwrap().phase, GraphPhase::Stopped);
    assert_eq!(seen.layout().len(), 2);

    fixture.stop_after = None;
    fixture.set_tips(&[("main", "n2")]);
    let seen = fixture.run(&mut state, GraphRequest::Refresh, LOCAL);
    assert_eq!(seen.phase, Ok(GraphPhase::Stopped));
    assert!(
        seen.picture(&fixture)
            .starts_with("n2 @0\nn1 @0\nd @0 +1\n")
    );
    assert_eq!(seen.layout().len(), 4);

    let seen = fixture.run(&mut state, GraphRequest::Continue, LOCAL);
    assert_eq!(seen.phase, Ok(GraphPhase::Complete));
    assert_eq!(seen.picture(&fixture), fixture.fresh(LOCAL));
}

#[test]
fn a_run_pauses_at_its_limit_and_keeps_what_it_read_after_an_error() {
    let mut fixture = Fixture::new(HISTORY, &[("main", "n2")]);
    let mut state = GraphState::default();
    let seen = fixture.run_paused(&mut state, GraphRequest::Refresh, LOCAL, 4);
    assert_eq!(seen.phase, Ok(GraphPhase::Paused));
    let seen = fixture.run(&mut state, GraphRequest::Continue, LOCAL);
    assert_eq!(seen.phase, Ok(GraphPhase::Complete));

    fixture.fail = true;
    *fixture.file.lock().unwrap() = None;
    let mut state = GraphState::default();
    let seen = fixture.run(&mut state, GraphRequest::Refresh, LOCAL);
    assert_eq!(seen.phase, Err("Git failed.".into()));
    assert_eq!(seen.layout().len(), 2);
    fixture.fail = false;
    let seen = fixture.run(&mut state, GraphRequest::Continue, LOCAL);
    assert_eq!(seen.phase, Ok(GraphPhase::Complete));
    assert_eq!(seen.picture(&fixture), fixture.fresh(LOCAL));
}

#[test]
fn a_view_changed_during_a_run_is_followed() {
    let fixture = Fixture::new(HISTORY, &[("main", "d"), ("x/y", "n2"), ("x/g", "g")]);
    let all = GraphView {
        scope: GraphScope::All,
        hide_merged: false,
    };
    let asked = AtomicUsize::new(0);
    let mut updates = Vec::new();
    run_graph(
        GraphRun {
            service: &fixture,
            registration: &registration(),
            cancel: &CancelToken::default(),
            view: &|| {
                if asked.fetch_add(1, Ordering::Relaxed) < 2 {
                    LOCAL
                } else {
                    all
                }
            },
            pause: usize::MAX,
            publish: &mut |update| updates.push(update),
        },
        &mut GraphState::default(),
        GraphRequest::Refresh,
    )
    .unwrap();
    let last = updates.last().unwrap();
    assert_eq!((last.view, last.phase), (all, GraphPhase::Complete));
    assert_eq!(
        picture(last.layout.as_ref().unwrap(), &fixture),
        fixture.fresh(all)
    );
}

#[test]
fn a_damaged_or_foreign_file_is_not_read() {
    let fixture = Fixture::new(HISTORY, &[("main", "n2")]);
    fixture.fresh(LOCAL);
    let bytes = fixture.file.lock().unwrap().clone().unwrap();
    let (store, boundary) = GraphStore::decode(&bytes).unwrap();
    assert!(store.format() == ObjectFormat::Sha1 && boundary.is_empty());
    for length in 0..bytes.len() {
        assert!(GraphStore::decode(&bytes[..length]).is_none());
    }
    // Any single changed byte is refused or read without a panic; the file's checksum is what
    // detects changed ids and dates.
    for index in 0..bytes.len() {
        let mut damaged = bytes.clone();
        damaged[index] ^= 0xff;
        if let Some((mut store, _)) = GraphStore::decode(&damaged) {
            store.sort();
            let tips = fixture.tips.clone().unwrap();
            GraphLayouter::new(&mut store, &tips, LOCAL).extend(&store);
        }
    }
}

#[test]
fn a_file_saved_with_another_boundary_is_read_anew() {
    let mut fixture = Fixture::new(HISTORY, &[("main", "n2")]);
    let read = |fixture: &Fixture| {
        fixture.read.store(0, Ordering::Relaxed);
        fixture.run(&mut GraphState::default(), GraphRequest::Refresh, LOCAL);
        fixture.read.load(Ordering::Relaxed)
    };
    assert!(read(&fixture) > 0);
    assert_eq!(read(&fixture), 0);
    fixture.tips.as_mut().unwrap().boundary = b"shallow".to_vec();
    assert!(read(&fixture) > 0);
    assert_eq!(read(&fixture), 0);
}
