use super::store::StoreSignature;
use super::{GraphLayout, GraphLayouter, GraphPart, GraphStore, GraphTips, GraphView, RawId};
use crate::{CancelToken, Commit, ObjectId, Registration, ServiceError};
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

/// A run pauses after this many commits.
pub const GRAPH_PAUSE: usize = 500_000;
/// While reading, the picture is renewed at most this often.
const PUBLISH_INTERVAL: Duration = Duration::from_millis(100);
/// How many commits already known are laid out before the first picture.
const FIRST_ROWS: usize = 5_000;

/// What the branch graph reads and keeps.
pub trait HistoryGraph: Send + Sync {
    fn graph_tips(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Result<GraphTips, ServiceError> {
        Err(ServiceError::unavailable(
            "The branch graph is unavailable.",
        ))
    }

    /// Lists the commits `from` reaches and `without` does not, newest first, in parts as Git
    /// finds them. Ids Git does not have are ignored. Ends early when `part` returns false.
    fn stream_graph(
        &self,
        _registration: &Registration,
        _from: &[ObjectId],
        _without: &[ObjectId],
        _cancel: &CancelToken,
        _part: &mut (dyn FnMut(GraphPart) -> bool + Send),
    ) -> Result<(), ServiceError> {
        Err(ServiceError::unavailable(
            "The branch graph is unavailable.",
        ))
    }

    /// The given commits with their messages and authors, in the order given.
    fn graph_commits(
        &self,
        _registration: &Registration,
        _ids: &[ObjectId],
        _cancel: &CancelToken,
    ) -> Result<Vec<Commit>, ServiceError> {
        Err(ServiceError::unavailable(
            "The branch graph is unavailable.",
        ))
    }

    /// The bytes last saved for this repository, when they are intact.
    fn load_graph(&self, _registration: &Registration) -> Option<Vec<u8>> {
        None
    }

    /// Keeps bytes for this repository. Failing to only costs time later.
    fn save_graph(&self, _registration: &Registration, _bytes: &[u8]) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphRequest {
    /// Reads what is missing: everything at first, later the new commits. A stopped graph stays
    /// stopped.
    Refresh,
    /// Also reads the history a stopped run left out.
    Continue,
    /// Forgets what is known and reads everything again.
    Reload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphPhase {
    Reading,
    Complete,
    /// Older history is not shown, because the user stopped the run.
    Stopped,
    /// Older history is not shown, because the run reached its limit.
    Paused,
}

#[derive(Clone)]
pub struct GraphUpdate {
    /// `None` while the picture on screen still holds.
    pub layout: Option<GraphLayout>,
    pub tips: Arc<GraphTips>,
    pub view: GraphView,
    pub phase: GraphPhase,
    /// How many commits are known, shown or not.
    pub commits: usize,
    /// The date the current read has reached.
    pub reached: Option<i64>,
}

/// What a repository's runs share: the commits read so far.
#[derive(Default)]
pub struct GraphState {
    store: Option<GraphStore>,
    boundary: Vec<u8>,
    /// The store when it was last saved or loaded.
    saved: Option<StoreSignature>,
    /// What the last picture was made from.
    shown: Option<(Arc<GraphTips>, GraphView)>,
}

pub struct GraphRun<'a> {
    pub service: &'a dyn HistoryGraph,
    pub registration: &'a Registration,
    pub cancel: &'a CancelToken,
    /// The view wanted now; it may change during the run.
    pub view: &'a (dyn Fn() -> GraphView + Sync),
    pub pause: usize,
    pub publish: &'a mut (dyn FnMut(GraphUpdate) + Send),
}

/// Reads and lays out a repository's graph. Cancelling keeps what was read: that is how a run is
/// stopped. An error keeps it too.
pub fn run_graph(
    run: GraphRun<'_>,
    state: &mut GraphState,
    request: GraphRequest,
) -> Result<GraphPhase, ServiceError> {
    if request == GraphRequest::Reload {
        *state = GraphState::default();
    }
    let load = || {
        let bytes = run.service.load_graph(run.registration)?;
        GraphStore::decode(&bytes)
    };
    // The file is read while Git lists the branches.
    let (tips, file) = thread::scope(|scope| {
        let file =
            (state.store.is_none() && request != GraphRequest::Reload).then(|| scope.spawn(load));
        let tips = run.service.graph_tips(run.registration, run.cancel);
        (tips, file.and_then(|file| file.join().ok().flatten()))
    });
    let tips = Arc::new(tips?);
    if let Some((store, boundary)) = file {
        state.saved = Some(store.signature());
        state.store = Some(store);
        state.boundary = boundary;
    }
    if state.boundary != tips.boundary
        || state
            .store
            .as_ref()
            .is_some_and(|store| store.format() != tips.format)
    {
        *state = GraphState::default();
    }
    state.boundary.clone_from(&tips.boundary);
    let mut store = state
        .store
        .take()
        .unwrap_or_else(|| GraphStore::new(tips.format));
    let mut reader = Reader {
        started: store.len(),
        run,
        tips: tips.clone(),
        published: None,
        paused: false,
        shown: state
            .shown
            .take()
            .filter(|(shown, _)| *shown == tips)
            .map(|(_, view)| view),
    };
    let result = reader.read(&mut store, request);
    let paused = reader.paused;
    let run = reader.run;
    if result.is_ok() {
        state.shown = reader.shown.map(|view| (tips.clone(), view));
    }
    // Branches this view leaves out keep what was read for them.
    let wanted = tips.selected((run.view)().scope);
    store.prune(
        tips.roots()
            .chain(wanted.iter().map(|(_, id)| id.raw()))
            .collect::<Vec<_>>(),
    );
    let signature = store.signature();
    if result.is_ok() && !store.is_empty() && state.saved.as_ref() != Some(&signature) {
        run.service
            .save_graph(run.registration, &store.encode(&tips.boundary));
        state.saved = Some(signature);
    }
    let phase = match (store.stopped(), paused) {
        (false, _) => GraphPhase::Complete,
        (true, true) => GraphPhase::Paused,
        (true, false) => GraphPhase::Stopped,
    };
    state.store = Some(store);
    result.map(|()| phase)
}

struct Reader<'a> {
    run: GraphRun<'a>,
    tips: Arc<GraphTips>,
    /// How many commits were known before.
    started: usize,
    published: Option<Instant>,
    paused: bool,
    /// The view on screen, when it shows these tips.
    shown: Option<GraphView>,
}

impl Reader<'_> {
    fn read(&mut self, store: &mut GraphStore, request: GraphRequest) -> Result<(), ServiceError> {
        let mut resume = request == GraphRequest::Continue;
        loop {
            let view = (self.run.view)();
            let wanted: Vec<_> = self
                .tips
                .selected(view.scope)
                .into_iter()
                .map(|(_, id)| id.raw())
                .collect();
            // In a stopped graph, a tip that is named but not read belongs to the older history
            // the user did not want.
            let missing: Vec<_> = wanted
                .iter()
                .filter(|id| match store.number(id) {
                    Some(number) => !store.is_read(number) && !store.stopped(),
                    None => true,
                })
                .copied()
                .collect();
            let fresh = store.is_empty();
            let resumes = resume && store.stopped();
            resume = false;
            let mut layouter = GraphLayouter::new(store, &self.tips, view);
            let mut finished = true;
            if missing.is_empty() && !resumes {
                let shown = self.shown == Some(view);
                if !shown {
                    self.lay_out(store, &mut layouter, view);
                }
                self.publish(
                    store,
                    (!shown).then_some(&layouter),
                    view,
                    self.phase(store),
                );
            } else {
                if !fresh {
                    self.lay_out(store, &mut layouter, view);
                    if self.shown.is_none() {
                        // What is known already is worth showing before anything is read.
                        self.publish(store, Some(&layouter), view, GraphPhase::Reading);
                    }
                }
                if !missing.is_empty() {
                    // Everything the known heads reach is read or was left out on purpose.
                    let known = store.heads();
                    let growing = fresh.then_some(&mut layouter);
                    let was_stopped = store.stopped();
                    finished = self.stream(store, growing, view, &missing, &known)?;
                    if finished && !was_stopped {
                        store.set_complete();
                    }
                }
                if finished && resumes {
                    if !missing.is_empty() {
                        store.sort();
                        layouter = GraphLayouter::new(store, &self.tips, view);
                        layouter.extend(store);
                    }
                    let (unread, complete) = (store.unread(), store.complete());
                    finished = self.stream(store, Some(&mut layouter), view, &unread, &complete)?;
                    if finished {
                        store.set_complete();
                    }
                }
                // Commits on screen must not move because the user pressed Stop.
                if finished || !(fresh || (resumes && missing.is_empty())) {
                    store.sort();
                    layouter = GraphLayouter::new(store, &self.tips, view);
                    layouter.extend(store);
                }
                self.publish(store, Some(&layouter), view, self.phase(store));
            }
            self.shown = Some(view);
            if !finished || (self.run.view)() == view {
                return Ok(());
            }
        }
    }

    /// Lays out what is known, and shows the first rows of a long history at once.
    fn lay_out(&mut self, store: &GraphStore, layouter: &mut GraphLayouter, view: GraphView) {
        if layouter.extend_by(store, FIRST_ROWS) {
            if self.shown.is_none() {
                self.send(store, Some(layouter), view, GraphPhase::Reading, None);
            }
            layouter.extend(store);
        }
    }

    fn phase(&self, store: &GraphStore) -> GraphPhase {
        match (store.stopped(), self.paused) {
            (false, _) => GraphPhase::Complete,
            (true, true) => GraphPhase::Paused,
            (true, false) => GraphPhase::Stopped,
        }
    }

    /// Reads into the store, and into the picture when that only grows at the bottom. Returns
    /// whether Git reached the end.
    fn stream(
        &mut self,
        store: &mut GraphStore,
        mut layouter: Option<&mut GraphLayouter>,
        mut view: GraphView,
        from: &[RawId],
        without: &[RawId],
    ) -> Result<bool, ServiceError> {
        let width = store.format().width();
        let ids = |raw: &[RawId]| -> Vec<_> {
            raw.iter()
                .map(|id| ObjectId::from_raw(&id[..width]))
                .collect()
        };
        let (from, without) = (ids(from), ids(without));
        let (service, registration, cancel) =
            (self.run.service, self.run.registration, self.run.cancel);
        let mut result = {
            let mut part = |part: GraphPart| {
                store.add(&part);
                let reached = part.commits().last().map(|(time, _, _)| time);
                let wanted = (self.run.view)();
                if let Some(layouter) = layouter.as_deref_mut() {
                    if wanted != view {
                        view = wanted;
                        *layouter = GraphLayouter::new(store, &self.tips, view);
                    }
                    layouter.extend(store);
                }
                self.publish_part(store, layouter.as_deref(), view, reached);
                self.paused = store.len() - self.started >= self.run.pause;
                !self.paused
            };
            service.stream_graph(registration, &from, &without, cancel, &mut part)
        };
        if result.as_ref().is_err_and(|error| error.is_cancelled()) || cancel.is_cancelled() {
            result = Ok(());
            store.set_stopped();
        } else if self.paused || result.is_err() {
            store.set_stopped();
        }
        result.map(|()| !self.paused && !cancel.is_cancelled())
    }

    fn publish_part(
        &mut self,
        store: &GraphStore,
        layouter: Option<&GraphLayouter>,
        view: GraphView,
        reached: Option<i64>,
    ) {
        if self
            .published
            .is_none_or(|published| published.elapsed() >= PUBLISH_INTERVAL)
        {
            self.send(store, layouter, view, GraphPhase::Reading, reached);
        }
    }

    fn publish(
        &mut self,
        store: &GraphStore,
        layouter: Option<&GraphLayouter>,
        view: GraphView,
        phase: GraphPhase,
    ) {
        self.send(store, layouter, view, phase, None);
        // The next part shows at once.
        self.published = None;
    }

    fn send(
        &mut self,
        store: &GraphStore,
        layouter: Option<&GraphLayouter>,
        view: GraphView,
        phase: GraphPhase,
        reached: Option<i64>,
    ) {
        self.published = Some(Instant::now());
        (self.run.publish)(GraphUpdate {
            layout: layouter.map(GraphLayouter::snapshot),
            tips: self.tips.clone(),
            view,
            phase,
            commits: store.len(),
            reached,
        });
    }
}
