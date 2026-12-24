//! The Graph tab: the repository's branches as vertical lines, as its own entity.
//!
//! A run belongs to its repository, not to the tab: it goes on while another tab is shown.
//! Shell passes a [`GraphContext`] each frame and handles [`GraphEvent`]s; the selected
//! commit's details render through a second [`super::history::HistoryView`].

mod draw;

use super::inspection::navigation_row;
use super::*;
use crate::controls::{Octicon, metrics, octicon};
use desktop_core::{
    Commit, GRAPH_PAUSE, GraphLayout, GraphLine, GraphPhase, GraphRequest, GraphRow, GraphRun,
    GraphScope, GraphState, GraphTips, GraphUpdate, GraphView, Inspection, LineOrigin,
    ServiceError, run_graph,
};
use draw::RowDrawing;
use gpui::{EventEmitter, KeyDownEvent, ScrollStrategy, UniformListScrollHandle};
use std::rc::Rc;
use std::{
    ops::Range,
    sync::Mutex,
    time::{Duration, Instant},
};

const ROW: f32 = metrics::LIST_ROW_HEIGHT;
/// A run this short shows no progress.
const QUICK: Duration = Duration::from_millis(300);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
/// How many rows' texts one request reads, and how many are kept.
const DETAILS_BATCH: usize = 200;
const DETAILS_KEPT: usize = 5_000;
const SCREEN: usize = 10;

/// The window's state that the graph reads, pushed by Shell every frame.
#[derive(Clone)]
pub(super) struct GraphContext {
    pub(super) shown: bool,
    pub(super) active: bool,
    pub(super) selectable: bool,
    pub(super) registration: Option<Registration>,
    pub(super) inspection: Option<Arc<Inspection>>,
    pub(super) colors: Palette,
    pub(super) date_style: Option<crate::time::DateStyle>,
}

pub(super) enum GraphEvent {
    /// Show this commit's details, or none.
    Show(Option<Arc<Commit>>),
    /// A run ended.
    Ended,
}

struct Running {
    cancel: CancelToken,
    started: Instant,
    _task: Task<()>,
}

/// One repository's graph and its run.
#[derive(Default)]
struct RepositoryGraph {
    /// The commits read so far; the run has them while it goes on.
    state: Option<GraphState>,
    run: Option<Running>,
    /// What to do when the run ends.
    queued: Option<GraphRequest>,
    /// The run was stopped for another repository, not by the user.
    interrupted: bool,
    /// The repository as it was when the last run started.
    seen: Option<Arc<Inspection>>,
    layout: GraphLayout,
    tips: Option<Arc<GraphTips>>,
    /// What `layout` shows.
    view: GraphView,
    phase: Option<GraphPhase>,
    error: Option<String>,
    commits: usize,
    /// The progress text and when it last changed.
    progress: Option<(String, Instant)>,
    /// Commits' texts, `None` when Git could not give one.
    details: HashMap<ObjectId, Option<Arc<Commit>>>,
    details_read: Option<CancelToken>,
    /// The last read failed. The next refresh or selection tries again, not every frame.
    details_failed: bool,
    /// Merges whose message names a line the pointer is on.
    asked: Vec<ObjectId>,
    visible: Range<usize>,
    selected: Option<ObjectId>,
    cursor: Option<usize>,
    /// How far the lines are scrolled sideways.
    sideways: f32,
    scroll: UniformListScrollHandle,
}

impl Drop for RepositoryGraph {
    fn drop(&mut self) {
        if let Some(run) = &self.run {
            run.cancel.cancel();
        }
        if let Some(read) = &self.details_read {
            read.cancel();
        }
    }
}

pub(super) struct GraphPane {
    service: Arc<dyn RepositoryService>,
    graphs: HashMap<RepositoryId, RepositoryGraph>,
    /// The repository whose graph was opened last.
    current: Option<RepositoryId>,
    /// The view the user chose. A run follows it.
    wanted: Arc<Mutex<GraphView>>,
    scope_open: bool,
    /// The window is closing: nothing starts any more.
    closing: bool,
    /// The commit whose details were asked for last; the outer `None` asks again.
    shown: Option<Option<ObjectId>>,
    /// The line under the pointer.
    hovered: Option<Hovered>,
    list: FocusHandle,
    labels: std::cell::RefCell<Option<KeptLabels>>,
    pub(super) context: GraphContext,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Hovered {
    row: usize,
    /// The line's number, when the pointer is on one.
    line: Option<u32>,
}

/// The labels, and what they came from.
struct KeptLabels {
    inspection: Arc<Inspection>,
    default: Option<String>,
    labels: Rc<HashMap<ObjectId, Vec<Label>>>,
}

impl EventEmitter<GraphEvent> for GraphPane {}

impl Focusable for GraphPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list.clone()
    }
}

/// Branches and tags on a commit, the most telling first.
struct Label {
    name: String,
    icon: Octicon,
}

fn short_name(reference: &str) -> &str {
    ["refs/heads/", "refs/remotes/", "refs/tags/"]
        .into_iter()
        .find_map(|prefix| reference.strip_prefix(prefix))
        .unwrap_or(reference)
}

/// The branch a merge message names: "Merge branch 'x'", "Merge remote-tracking branch
/// 'origin/x'" or "Merge pull request #1 from owner/x".
fn merged_branch(summary: &str) -> Option<&str> {
    let rest = summary.strip_prefix("Merge ")?;
    if let Some(rest) = rest.strip_prefix("pull request #") {
        let (number, branch) = rest.split_once(" from ")?;
        return (number.bytes().all(|byte| byte.is_ascii_digit()) && !branch.is_empty())
            .then(|| branch.split_whitespace().next())
            .flatten();
    }
    let rest = rest.strip_prefix("remote-tracking ").unwrap_or(rest);
    let (branch, _) = rest.strip_prefix("branch '")?.split_once('\'')?;
    (!branch.is_empty()).then_some(branch)
}

fn thousands(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn commit_count(number: usize) -> String {
    if number == 1 {
        "1 commit".into()
    } else {
        format!("{} commits", thousands(number))
    }
}

/// The list row of a scroll position, and the position within it.
fn anchor(scroll: &UniformListScrollHandle) -> (usize, Pixels) {
    let top = -scroll.0.borrow().base_handle.offset().y;
    let row = (f32::from(top) / ROW).floor().max(0.);
    (row as usize, top - px(row * ROW))
}

impl RepositoryGraph {
    /// Puts a new picture on screen without moving what the user looks at.
    fn replace(&mut self, layout: GraphLayout, settled: bool) {
        let (top, within) = anchor(&self.scroll);
        // At the very top new commits come into view; anywhere else rows stay put.
        if (top > 0 || within > px(1.))
            && let Some(id) = self.layout.id(top)
            && layout.id(top).as_ref() != Some(&id)
            && let Some(row) = layout.find(&id)
        {
            let state = self.scroll.0.borrow();
            let mut offset = state.base_handle.offset();
            offset.y = -(px(row as f32 * ROW) + within);
            state.base_handle.set_offset(offset);
        }
        if let Some(id) = &self.selected {
            let same = |row: &usize| layout.id(*row).as_ref() == Some(id);
            self.cursor = self.cursor.filter(same).or_else(|| layout.find(id));
            // While a graph is being read, the commit may still be on its way.
            if self.cursor.is_none() && settled {
                self.selected = None;
            }
        }
        self.layout = layout;
    }

    fn reading(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.started.elapsed() >= QUICK)
    }

    /// Older history is missing at the end of the list.
    fn partial(&self) -> bool {
        self.run.is_none()
            && !self.layout.is_empty()
            && (self.error.is_some() || self.phase != Some(GraphPhase::Complete))
    }

    fn commit(&self, row: usize) -> Option<&Arc<Commit>> {
        self.details.get(&self.layout.id(row)?)?.as_ref()
    }

    /// A line's name, and whether only the merge message gives it.
    fn line_name(&self, line: &GraphLine) -> Option<(String, bool)> {
        match &line.origin {
            LineOrigin::Branch(name) => Some((short_name(name).to_owned(), false)),
            LineOrigin::Merge(row) => {
                Some((merged_branch(&self.commit(*row)?.summary)?.to_owned(), true))
            }
        }
    }

    /// What happens at a commit: the branches it merges and those that split off here.
    fn relations(&self, row: &GraphRow) -> Vec<String> {
        let name = |line: &GraphLine| {
            self.line_name(line)
                .map_or_else(|| "a branch".to_owned(), |(name, _)| name)
        };
        let mut relations: Vec<_> = row
            .merges
            .iter()
            .map(|(_, line, _)| match self.line_name(&row.line) {
                Some((into, _)) => format!("merges {} into {into}", name(line)),
                None => format!("merges {}", name(line)),
            })
            .collect();
        relations.extend(
            row.joins
                .iter()
                .map(|(_, line)| format!("{} splits off here", name(line))),
        );
        relations
    }

    /// The tooltip over a row's lines.
    fn line_text(&self, row: usize, line: Option<u32>) -> Option<String> {
        let drawn = self.layout.lines(row..row + 1).pop()?;
        let capital = |text: String| {
            let mut letters = text.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect::<String>())
        };
        let on_dot = line == Some(drawn.line.id);
        let relations = self.relations(&drawn);
        if on_dot && !relations.is_empty() {
            return Some(
                relations
                    .into_iter()
                    .filter_map(capital)
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        let found = drawn
            .through
            .iter()
            .chain(&drawn.joins)
            .map(|(_, line)| line)
            .chain(drawn.merges.iter().map(|(_, line, _)| line))
            .chain([&drawn.line])
            .find(|candidate| Some(candidate.id) == line)?;
        Some(match self.line_name(found) {
            Some((name, false)) => name,
            Some((name, true)) => format!("{name}, from the merge message"),
            None => "A merged branch".into(),
        })
    }

    /// Brings a row's column into view.
    fn show_column(&mut self, row: usize) {
        if let Some(row) = self.layout.lines(row..row + 1).first() {
            self.sideways = draw::reveal(self.sideways, row.column, self.layout.columns());
        }
    }
}

impl GraphPane {
    pub(super) fn new(service: Arc<dyn RepositoryService>, cx: &mut Context<Self>) -> Self {
        Self {
            service,
            graphs: HashMap::new(),
            current: None,
            wanted: Arc::default(),
            scope_open: false,
            closing: false,
            shown: None,
            hovered: None,
            list: cx.focus_handle(),
            labels: std::cell::RefCell::default(),
            context: GraphContext {
                shown: false,
                active: false,
                selectable: false,
                registration: None,
                inspection: None,
                colors: Palette::new(false, false),
                date_style: None,
            },
        }
    }

    fn wanted(&self) -> GraphView {
        *self.wanted.lock().expect("no holder panics")
    }

    fn graph(&self) -> Option<&RepositoryGraph> {
        self.graphs.get(&self.current?)
    }

    fn graph_mut(&mut self) -> Option<&mut RepositoryGraph> {
        self.graphs.get_mut(&self.current?)
    }

    /// Takes this frame's state. With the tab on screen, starts or refreshes the graph when
    /// the repository or its branches changed.
    pub(super) fn update(&mut self, context: GraphContext, cx: &mut Context<Self>) {
        let was_shown = std::mem::replace(&mut self.context, context).shown;
        if !self.context.shown {
            self.scope_open = false;
            return;
        }
        if !was_shown {
            self.shown = None;
        }
        let (Some(registration), Some(inspection)) = (
            self.context.registration.clone(),
            self.context.inspection.clone(),
        ) else {
            return;
        };
        let id = registration.id;
        if self.current != Some(id) {
            self.current = Some(id);
            self.shown = None;
            self.hovered = None;
            self.release_others(id);
        }
        let graph = self.graphs.entry(id).or_default();
        let request = match &graph.seen {
            None if graph.interrupted => Some(GraphRequest::Continue),
            None => Some(GraphRequest::Refresh),
            Some(seen) if Arc::ptr_eq(seen, &inspection) => None,
            Some(seen) => {
                let changed = seen.refs != inspection.refs
                    || seen.status.head != inspection.status.head
                    || seen.status.branch != inspection.status.branch
                    || seen.worktree != inspection.worktree;
                graph.seen = Some(inspection.clone());
                graph.details_failed = false;
                changed.then_some(GraphRequest::Refresh)
            }
        };
        if let Some(request) = request {
            graph.seen = Some(inspection);
            self.start(id, request, cx);
        }
        self.show_selected(cx);
    }

    /// Only one repository is read and kept at a time. The files bring the others back.
    fn release_others(&mut self, id: RepositoryId) {
        self.graphs.retain(|other, graph| {
            if *other == id {
                return true;
            }
            if let Some(run) = &graph.run {
                run.cancel.cancel();
                graph.interrupted = true;
                graph.queued = None;
            }
            graph.seen = None;
            // An interrupted run is remembered, to be continued.
            graph.interrupted
        });
    }

    fn start(&mut self, id: RepositoryId, request: GraphRequest, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let Some(registration) = self
            .context
            .registration
            .clone()
            .filter(|registration| registration.id == id)
        else {
            return;
        };
        let graph = self.graphs.entry(id).or_default();
        if graph.run.is_some() {
            graph.queued = Some(match (graph.queued, request) {
                (Some(GraphRequest::Reload), _) => GraphRequest::Reload,
                (Some(GraphRequest::Continue), GraphRequest::Refresh) => GraphRequest::Continue,
                (_, request) => request,
            });
            return;
        }
        let mut state = graph.state.take().unwrap_or_default();
        graph.interrupted = false;
        graph.error = None;
        graph.progress = None;
        let cancel = CancelToken::default();
        let service = self.service.clone();
        let wanted = self.wanted.clone();
        let (send, receive) = async_channel::unbounded();
        let worker = cx.background_spawn({
            let cancel = cancel.clone();
            async move {
                let result = run_graph(
                    GraphRun {
                        service: &*service,
                        registration: &registration,
                        cancel: &cancel,
                        view: &|| *wanted.lock().expect("no holder panics"),
                        pause: GRAPH_PAUSE,
                        publish: &mut |update| {
                            let _ = send.try_send(update);
                        },
                    },
                    &mut state,
                    request,
                );
                (state, result)
            }
        });
        let task = cx.spawn(async move |pane, cx| {
            while let Ok(mut update) = receive.recv().await {
                // The window draws the newest picture, not each one.
                while let Ok(mut next) = receive.try_recv() {
                    next.layout = next.layout.or(update.layout);
                    update = next;
                }
                let _ = pane.update(cx, |pane, cx| pane.apply(id, update, cx));
            }
            let (state, result) = worker.await;
            let _ = pane.update(cx, |pane, cx| pane.ended(id, state, result, cx));
        });
        graph.run = Some(Running {
            cancel,
            started: Instant::now(),
            _task: task,
        });
        // The progress strip appears without waiting for the next part.
        let timer = cx.background_executor().timer(QUICK);
        cx.spawn(async move |pane, cx| {
            timer.await;
            let _ = pane.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.notify();
    }

    fn apply(&mut self, id: RepositoryId, update: GraphUpdate, cx: &mut Context<Self>) {
        let Some(graph) = self.graphs.get_mut(&id) else {
            return;
        };
        graph.commits = update.commits;
        graph.tips = Some(update.tips);
        graph.view = update.view;
        graph.phase = Some(update.phase);
        if update.phase == GraphPhase::Reading
            && graph
                .progress
                .as_ref()
                .is_none_or(|(_, at)| at.elapsed() >= PROGRESS_INTERVAL)
        {
            // Two lines, to fit the narrowest sidebar.
            let mut text = format!("Read {}", commit_count(update.commits));
            if let Some(month) = update.reached.map(crate::time::month) {
                text += &format!(",\nback to {month}");
            }
            graph.progress = Some((text, Instant::now()));
        }
        if let Some(layout) = update.layout {
            graph.replace(layout, update.phase != GraphPhase::Reading);
            // Rows moved under the pointer.
            self.hovered = None;
        }
        self.show_selected(cx);
        cx.notify();
    }

    fn ended(
        &mut self,
        id: RepositoryId,
        state: GraphState,
        result: Result<GraphPhase, ServiceError>,
        cx: &mut Context<Self>,
    ) {
        let wanted = self.wanted();
        let current = self.current == Some(id);
        cx.emit(GraphEvent::Ended);
        cx.notify();
        let Some(graph) = self.graphs.get_mut(&id) else {
            return;
        };
        graph.run = None;
        if !current {
            // Another repository is shown now; this one's file has what was read.
            let mut kept = RepositoryGraph::default();
            kept.interrupted = graph.interrupted;
            kept.selected = graph.selected.take();
            *graph = kept;
            return;
        }
        graph.state = Some(state);
        let succeeded = result.is_ok();
        match result {
            Ok(phase) => graph.phase = Some(phase),
            Err(error) if error.is_cancelled() => graph.phase = Some(GraphPhase::Stopped),
            Err(error) => graph.error = Some(error.message),
        }
        if let Some(request) = graph.queued.take() {
            self.start(id, request, cx);
        } else if graph.interrupted {
            self.start(id, GraphRequest::Continue, cx);
        } else if succeeded && graph.view != wanted {
            self.start(id, GraphRequest::Refresh, cx);
        }
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(graph) = self.graph_mut() {
            graph.queued = None;
            if let Some(run) = &graph.run {
                run.cancel.cancel();
            }
        }
        cx.notify();
    }

    /// Ends every run, for quitting. Returns whether one still has to save what it read.
    pub(super) fn stop_all(&mut self) -> bool {
        self.closing = true;
        let mut running = false;
        for graph in self.graphs.values_mut() {
            graph.queued = None;
            graph.interrupted = false;
            if let Some(run) = &graph.run {
                run.cancel.cancel();
                running = true;
            }
        }
        running
    }

    pub(super) fn forget(&mut self, id: RepositoryId) {
        self.graphs.remove(&id);
        if self.current == Some(id) {
            self.current = None;
        }
    }

    pub(super) fn request(&mut self, request: GraphRequest, cx: &mut Context<Self>) {
        if let Some(id) = self.current {
            self.start(id, request, cx);
        }
    }

    fn set_view(&mut self, view: GraphView, cx: &mut Context<Self>) {
        self.scope_open = false;
        *self.wanted.lock().expect("no holder panics") = view;
        // A run in progress follows by itself.
        if self.graph().is_some_and(|graph| graph.run.is_none()) {
            self.request(GraphRequest::Refresh, cx);
        }
        cx.notify();
    }

    /// Closes the open branch filter. Returns whether there was one.
    pub(super) fn dismiss_popup(&mut self, cx: &mut Context<Self>) -> bool {
        let open = std::mem::take(&mut self.scope_open);
        if open {
            cx.notify();
        }
        open
    }

    /// Selects the checked-out or newest commit when nothing is selected, and asks for the
    /// selected commit's details once its text is there.
    fn show_selected(&mut self, cx: &mut Context<Self>) {
        if !self.context.shown || !self.context.selectable {
            return;
        }
        let head = self
            .context
            .inspection
            .as_ref()
            .and_then(|inspection| inspection.status.head.clone());
        let Some(graph) = self.graph_mut() else {
            return;
        };
        if graph.selected.is_none() && !graph.layout.is_empty() {
            let row = head
                .and_then(|head| graph.layout.find(&head))
                .filter(|row| *row < 2 * SCREEN)
                .unwrap_or(0);
            graph.cursor = Some(row);
            graph.selected = graph.layout.id(row);
        }
        let commit = match &graph.selected {
            Some(id) => match graph.details.get(id) {
                Some(commit) => commit.clone(),
                // Its text is on the way.
                None => {
                    let id = id.clone();
                    self.ask(id, cx);
                    return;
                }
            },
            None => None,
        };
        let id = commit.as_ref().map(|commit| commit.id.clone());
        if self.shown.as_ref() != Some(&id) {
            self.shown = Some(id);
            cx.emit(GraphEvent::Show(commit));
        }
    }

    fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        if !self.context.selectable {
            return;
        }
        let Some(graph) = self.graph_mut() else {
            return;
        };
        let Some(id) = graph.layout.id(row) else {
            return;
        };
        graph.cursor = Some(row);
        graph.selected = Some(id);
        graph.show_column(row);
        graph.details_failed = false;
        self.show_selected(cx);
        cx.notify();
    }

    /// Reads one commit's text beside the visible ones.
    fn ask(&mut self, id: ObjectId, cx: &mut Context<Self>) {
        if let Some(graph) = self.graph_mut()
            && !graph.details.contains_key(&id)
            && !graph.asked.contains(&id)
        {
            graph.asked.push(id);
        }
        self.read_details(cx);
    }

    /// Reads the texts missing on screen and one screen either way, one request at a time.
    fn read_details(&mut self, cx: &mut Context<Self>) {
        let service = self.service.clone();
        let registration = self.context.registration.clone();
        let Some((repository, graph)) = self
            .current
            .and_then(|id| Some((id, self.graphs.get_mut(&id)?)))
        else {
            return;
        };
        let Some(registration) = registration.filter(|registration| registration.id == repository)
        else {
            return;
        };
        if graph.details_read.is_some() || graph.details_failed {
            return;
        }
        let visible = graph.visible.clone();
        let screen = visible.len();
        let around =
            visible.start.saturating_sub(screen)..(visible.end + screen).min(graph.layout.len());
        if graph.details.len() > DETAILS_KEPT {
            let kept: HashSet<_> = around
                .clone()
                .filter_map(|row| graph.layout.id(row))
                .chain(graph.selected.clone())
                .collect();
            graph.details.retain(|id, _| kept.contains(id));
        }
        let ids: Vec<_> = std::mem::take(&mut graph.asked)
            .into_iter()
            .chain(visible.chain(around).filter_map(|row| graph.layout.id(row)))
            .filter(|id| !graph.details.contains_key(id))
            .take(2 * DETAILS_BATCH)
            .collect();
        let mut wanted = HashSet::new();
        let ids: Vec<_> = ids
            .into_iter()
            .filter(|id| wanted.insert(id.clone()))
            .take(DETAILS_BATCH)
            .collect();
        if ids.is_empty() {
            return;
        }
        let cancel = CancelToken::default();
        graph.details_read = Some(cancel.clone());
        let worker = cx.background_spawn({
            let ids = ids.clone();
            async move { service.graph_commits(&registration, &ids, &cancel) }
        });
        cx.spawn(async move |pane, cx| {
            let commits = worker.await;
            let _ = pane.update(cx, |pane, cx| {
                let Some(graph) = pane.graphs.get_mut(&repository) else {
                    return;
                };
                graph.details_read = None;
                let Ok(commits) = commits else {
                    graph.details_failed = true;
                    cx.notify();
                    return;
                };
                // What Git did not return is not asked for again.
                graph.details.extend(ids.into_iter().map(|id| (id, None)));
                graph.details.extend(
                    commits
                        .into_iter()
                        .map(|commit| (commit.id.clone(), Some(Arc::new(commit)))),
                );
                pane.show_selected(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.context.active || !self.list.is_focused(window) {
            return;
        }
        let Some(graph) = self.graph_mut() else {
            return;
        };
        let (count, current) = (graph.layout.len(), graph.cursor);
        let key = event.keystroke.key.as_str();
        let row = navigation_row(key, current, count).or_else(|| match key {
            _ if count == 0 => None,
            "pagedown" => Some(current.map_or(0, |row| (row + SCREEN).min(count - 1))),
            "pageup" => Some(current.map_or(0, |row| row.saturating_sub(SCREEN))),
            _ => None,
        });
        let Some(row) = row else {
            return;
        };
        graph.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        self.select(row, cx);
        cx.stop_propagation();
    }

    /// Branch and tag labels by commit.
    fn labels(&self) -> Rc<HashMap<ObjectId, Vec<Label>>> {
        let Some(inspection) = &self.context.inspection else {
            return Rc::default();
        };
        let default = self
            .graph()
            .and_then(|graph| graph.tips.as_ref())
            .and_then(|tips| tips.default.as_deref());
        let mut kept = self.labels.borrow_mut();
        if let Some(kept) = &*kept
            && Arc::ptr_eq(&kept.inspection, inspection)
            && kept.default.as_deref() == default
        {
            return Rc::clone(&kept.labels);
        }
        let mut labels = HashMap::<ObjectId, Vec<(u8, Label)>>::new();
        for reference in &inspection.refs {
            if reference.symbolic_target.is_some() {
                continue;
            }
            let name = short_name(&reference.name);
            let (rank, icon, commit) = if reference.name.starts_with("refs/heads/") {
                let rank = if inspection.status.branch.as_deref() == Some(name) {
                    0
                } else if default == Some(&reference.name) {
                    1
                } else {
                    2
                };
                (rank, Octicon::GIT_BRANCH, Some(&reference.object))
            } else if reference.name.starts_with("refs/tags/") {
                (3, Octicon::TAG, reference.tag_commit.as_ref())
            } else {
                (4, Octicon::GIT_BRANCH, Some(&reference.object))
            };
            if let Some(commit) = commit {
                labels.entry(commit.clone()).or_default().push((
                    rank,
                    Label {
                        name: name.to_owned(),
                        icon,
                    },
                ));
            }
        }
        let labels = Rc::new(
            labels
                .into_iter()
                .map(|(commit, mut labels)| {
                    labels.sort_by_key(|(rank, _)| *rank);
                    (commit, labels.into_iter().map(|(_, label)| label).collect())
                })
                .collect(),
        );
        *kept = Some(KeptLabels {
            inspection: Arc::clone(inspection),
            default: default.map(str::to_owned),
            labels: Rc::clone(&labels),
        });
        labels
    }

    fn filter_view(&self, cx: &Context<Self>) -> impl IntoElement {
        const SCOPES: [(GraphScope, &str); 3] = [
            (GraphScope::CurrentAndDefault, "Current and default"),
            (GraphScope::Local, "Local branches"),
            (GraphScope::All, "All branches"),
        ];
        let colors = self.context.colors;
        let active = self.context.active;
        let view = self.wanted();
        let shown = SCOPES
            .into_iter()
            .find(|(scope, _)| *scope == view.scope)
            .map_or("", |(_, text)| text);
        let pane = cx.weak_entity();
        let toggle: crate::controls::SelectToggle = std::rc::Rc::new(move |_, cx| {
            let _ = pane.update(cx, |pane, cx| {
                pane.scope_open = !pane.scope_open;
                cx.notify();
            });
        });
        let options = SCOPES.map(|(scope, text)| {
            let selected = scope == view.scope;
            crate::controls::plain_button_frame(
                ("graph-scope-option", scope as usize),
                format!("Branches: {text}"),
                active,
                colors,
                cx.listener(move |pane, _, _, cx| pane.set_view(GraphView { scope, ..view }, cx)),
            )
            .role(Role::ListBoxOption)
            .aria_selected(selected)
            .w_full()
            .min_h(px(24.))
            .px_2()
            .border_0()
            .rounded_none()
            .hover(|s| s.bg(colors.hover))
            .child(div().w(px(16.)).flex_none().when(selected, |mark| {
                mark.child(octicon(Octicon::CHECK, colors.text))
            }))
            .child(gpui::Text::new_inaccessible(text.into()))
            .into_any_element()
        });
        let hide = cx.listener(move |pane, _: &gpui::ClickEvent, _, cx| {
            let hide_merged = !view.hide_merged;
            pane.set_view(
                GraphView {
                    hide_merged,
                    ..view
                },
                cx,
            )
        });
        let hide = std::rc::Rc::new(hide);
        let label_click = hide.clone();
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x(px(10.))
            .gap_y(px(5.))
            .p(px(5.))
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .relative()
                    .flex()
                    .child(
                        crate::controls::select_box(
                            "graph-scope",
                            format!("Branches: {shown}"),
                            shown,
                            self.scope_open,
                            active,
                            colors,
                            toggle,
                        )
                        .min_w(px(150.)),
                    )
                    .when(self.scope_open, |select| {
                        select
                            .child(crate::controls::select_options(colors, options))
                            .on_mouse_down_out(cx.listener(|pane, _, _, cx| {
                                pane.dismiss_popup(cx);
                            }))
                    }),
            )
            .child(
                div()
                    .id("graph-hide-merged-label")
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .tooltip(|window, cx| {
                        crate::controls::tooltip(
                            "Follow first parents only, and leave out branches already merged",
                            window,
                            cx,
                        )
                    })
                    .child(crate::controls::checkbox(
                        "graph-hide-merged",
                        "Hide merged branches",
                        if view.hide_merged {
                            Toggled::True
                        } else {
                            Toggled::False
                        },
                        active,
                        colors,
                        move |event, window, cx| hide(event, window, cx),
                    ))
                    .child(
                        div()
                            .id("graph-hide-merged-text")
                            .when(active, |label| {
                                label.on_click(move |event, window, cx| {
                                    label_click(event, window, cx)
                                })
                            })
                            .child(gpui::Text::new_inaccessible("Hide merged branches".into())),
                    ),
            )
    }

    /// The strip under the tab bar: progress with Stop, or why the graph is not whole.
    fn strip_view(&self, graph: &RepositoryGraph, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let colors = self.context.colors;
        let active = self.context.active;
        let strip = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(10.))
                .py(px(5.))
                .type_small()
                .border_b_1()
                .border_color(colors.border)
        };
        if graph.reading() {
            let text = graph
                .progress
                .as_ref()
                .map_or_else(|| "Reading history…".to_owned(), |(text, _)| text.clone());
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .child(crate::controls::indeterminate_progress_bar(
                        "graph-progress",
                        "Reading history",
                        colors,
                    ))
                    .child(
                        strip()
                            // Announced once: the count beside it is not.
                            .child(
                                div()
                                    .id("graph-reading")
                                    .role(Role::Status)
                                    .aria_label("Reading history")
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .text_color(colors.muted)
                                    .children(text.lines().map(|line| {
                                        gpui::Text::new_inaccessible(line.to_owned().into())
                                    })),
                            )
                            .child(button(
                                "graph-stop",
                                "Stop",
                                true,
                                colors,
                                cx.listener(|pane, _, _, cx| pane.stop(cx)),
                            )),
                    )
                    .into_any_element(),
            );
        }
        if graph.run.is_some() {
            return None;
        }
        let (text, failed, action) = match (&graph.error, graph.phase) {
            (Some(error), _) => (error.clone(), true, "Try again"),
            (None, Some(GraphPhase::Stopped)) => (
                format!("Stopped at {}", commit_count(graph.commits)),
                false,
                "Continue",
            ),
            (None, Some(GraphPhase::Paused)) => (
                format!("Paused at {}", commit_count(graph.commits)),
                false,
                "Continue",
            ),
            _ => return None,
        };
        Some(
            strip()
                .child(
                    status("graph-status", text, failed, colors)
                        .flex_1()
                        .min_w_0(),
                )
                .child(button(
                    "graph-continue",
                    action,
                    active,
                    colors,
                    cx.listener(|pane, _, _, cx| pane.request(GraphRequest::Continue, cx)),
                ))
                .into_any_element(),
        )
    }

    fn rows(
        &mut self,
        range: Range<usize>,
        labels: &HashMap<ObjectId, Vec<Label>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let focused = self.list.contains_focused(window, cx);
        let count = match self.graph_mut() {
            Some(graph) => {
                // The list also asks for one row alone, to measure it.
                if range.len() > 1 || graph.layout.len() == 1 {
                    graph.visible = range.start..range.end.min(graph.layout.len());
                }
                graph.layout.len()
            }
            None => return Vec::new(),
        };
        if range.len() > 1 || count == 1 {
            self.read_details(cx);
        }
        let Some(graph) = self.graph() else {
            return Vec::new();
        };
        let lines = graph.layout.lines(range.clone());
        let first = range.start;
        range
            .map(|index| match lines.get(index - first) {
                Some(line) => self
                    .row(graph, index, line, labels, focused, cx)
                    .into_any_element(),
                None => div()
                    .id("graph-older-history")
                    .h(px(ROW))
                    .w_full()
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .text_color(self.context.colors.muted)
                    .child(text!("Older history is not shown."))
                    .into_any_element(),
            })
            .collect()
    }

    fn row(
        &self,
        graph: &RepositoryGraph,
        index: usize,
        line: &GraphRow,
        labels: &HashMap<ObjectId, Vec<Label>>,
        focused: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = self.context.colors;
        let active = self.context.active;
        let selected = graph.cursor == Some(index);
        let active_row = selected && focused;
        let id = graph.layout.id(index);
        let commit = graph.commit(index);
        let labels = id
            .as_ref()
            .and_then(|id| labels.get(id))
            .map_or(&[][..], Vec::as_slice);
        let summary: SharedString = match commit {
            Some(commit) if commit.summary.trim().is_empty() => "Empty commit message".into(),
            Some(commit) => commit.summary.clone().into(),
            None => id
                .as_ref()
                .filter(|id| graph.details.contains_key(id))
                .map_or_else(SharedString::default, |id| id.short().to_owned().into()),
        };
        let checked_out = id.as_ref()
            == self
                .context
                .inspection
                .as_ref()
                .and_then(|inspection| inspection.status.head.as_ref());
        let byline = commit.map(|commit| {
            format!(
                "{} • {}",
                commit.author,
                crate::time::display(&commit.authored_at, self.context.date_style)
            )
        });
        let names = labels
            .iter()
            .map(|label| label.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        // What a sighted user reads from the row, its lines included.
        let mut spoken = vec![summary.to_string()];
        if checked_out {
            spoken.push("checked out".into());
        }
        if !names.is_empty() {
            spoken.push(names.clone());
        }
        spoken.extend(commit.map(|commit| commit.author.clone()));
        if line.merge {
            spoken.push("Merge commit".into());
        }
        spoken.extend(graph.relations(line));
        let tooltip: SharedString = [summary.to_string()]
            .into_iter()
            .chain(byline)
            .chain((!names.is_empty()).then_some(names))
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let (badge_fill, badge_text) = if active_row {
            (colors.badge_active, colors.badge_active_text)
        } else if selected {
            (colors.badge_selected, colors.badge_selected_text)
        } else {
            (colors.badge, colors.badge_text)
        };
        let (text_color, muted) = if active_row {
            (colors.button_text, colors.button_text.opacity(0.85))
        } else {
            (colors.text, colors.muted)
        };
        let unwritten = commit.is_none_or(|commit| commit.summary.trim().is_empty());
        let background = if active_row {
            colors.button
        } else if selected {
            colors.selected
        } else {
            colors.background
        };
        let drawing = RowDrawing {
            row: line.clone(),
            sideways: graph.sideways,
            columns: graph.layout.columns(),
            checked_out,
            emphasized: self.hovered.and_then(|hovered| hovered.line),
            // On the blue row no line colour is certain to show.
            single: active_row.then_some(colors.button_text),
            colors: colors.graph,
            text: text_color,
            muted,
            background,
        };
        let width = draw::width(graph.layout.columns());
        let pane = cx.weak_entity();
        let line_under = self
            .hovered
            .filter(|hovered| hovered.row == index)
            .and_then(|hovered| hovered.line);
        let line_tooltip = tooltip.clone();
        let first_label = labels.first().map(|label| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.))
                .h(px(16.))
                .px(px(5.))
                .rounded(px(8.))
                .type_small()
                .bg(badge_fill)
                .text_color(badge_text)
                .child(octicon(label.icon, badge_text).size(px(10.)))
                .child(
                    div()
                        .max_w(px(110.))
                        .truncate()
                        .child(gpui::Text::new_inaccessible(label.name.clone().into())),
                )
                .when(labels.len() > 1, |badge| {
                    badge.child(gpui::Text::new_inaccessible(
                        format!("+{}", labels.len() - 1).into(),
                    ))
                })
        });
        crate::controls::row_frame(
            ("graph-row", index),
            spoken.join(", "),
            active,
            colors,
            cx.listener(move |pane, _, window, cx| {
                window.focus(&pane.list, cx);
                pane.select(index, cx);
            }),
        )
        .tab_stop(false)
        .role(Role::ListItem)
        .aria_selected(selected)
        .h(px(ROW))
        .min_h_0()
        .w_full()
        .min_w_0()
        .p_0()
        .gap(px(5.))
        .rounded_none()
        .border_0()
        .bg(background)
        .text_color(text_color)
        .when(active && !selected, |row| row.hover(|s| s.bg(colors.hover)))
        .child(
            div()
                .id(("graph-lines", index))
                .flex_none()
                .w(px(width))
                .h_full()
                .overflow_hidden()
                // Another line under the pointer is another element, with its own tooltip.
                .child(
                    div()
                        .id(("graph-line", line_under.map_or(0, |line| line as usize)))
                        .size_full()
                        .child(drawing.element())
                        .tooltip(move |window, cx| {
                            let text = pane.upgrade().and_then(|pane| {
                                pane.read(cx).graph()?.line_text(index, line_under)
                            });
                            let text = text.map_or(line_tooltip.clone(), SharedString::from);
                            crate::controls::tooltip(text, window, cx)
                        }),
                )
                .on_mouse_move(
                    cx.listener(move |pane, event: &gpui::MouseMoveEvent, _, cx| {
                        pane.hover(index, f32::from(event.position.x), cx);
                    }),
                )
                .on_hover(cx.listener(move |pane, over: &bool, _, cx| {
                    if !*over && pane.hovered.is_some_and(|hovered| hovered.row == index) {
                        pane.hovered = None;
                        cx.notify();
                    }
                })),
        )
        .child(
            div()
                .id(("graph-text", index))
                .flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                .gap(px(5.))
                .pr(px(10.))
                .children(first_label)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .when(unwritten, |text| text.text_color(muted))
                        .child(gpui::Text::new_inaccessible(summary)),
                )
                .tooltip(move |window, cx| crate::controls::tooltip(tooltip.clone(), window, cx)),
        )
    }

    /// Finds the line under the pointer. The lines start at the window's left edge.
    fn hover(&mut self, row: usize, x: f32, cx: &mut Context<Self>) {
        let Some(graph) = self.graph() else {
            return;
        };
        let line = graph
            .layout
            .lines(row..row + 1)
            .first()
            .and_then(|drawn| draw::line_at(drawn, x, graph.sideways, graph.layout.columns()))
            .cloned();
        let hovered = Some(Hovered {
            row,
            line: line.as_ref().map(|line| line.id),
        });
        if self.hovered == hovered {
            return;
        }
        // An unnamed line is named by its merge, which may be far away.
        let merge = line.and_then(|line| match line.origin {
            LineOrigin::Merge(row) => graph.layout.id(row),
            LineOrigin::Branch(_) => None,
        });
        self.hovered = hovered;
        if let Some(merge) = merge {
            self.ask(merge, cx);
        }
        cx.notify();
    }

    fn scroll_sideways(
        &mut self,
        event: &gpui::ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = event.delta.pixel_delta(window.line_height());
        let by = if event.modifiers.shift && delta.x == px(0.) {
            delta.y
        } else {
            delta.x
        };
        if by == px(0.) {
            return;
        }
        if let Some(graph) = self.graph_mut() {
            let sideways = draw::clamp(graph.sideways - f32::from(by), graph.layout.columns());
            if sideways != graph.sideways {
                graph.sideways = sideways;
                cx.notify();
            }
        }
    }
}

impl Render for GraphPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.context.colors;
        let active = self.context.active;
        let frame = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(self.filter_view(cx));
        let Some(graph) = self.graph() else {
            return frame;
        };
        let count = graph.layout.len() + usize::from(graph.partial());
        let empty = graph.layout.is_empty()
            && graph.run.is_none()
            && graph.phase == Some(GraphPhase::Complete)
            && graph.error.is_none();
        let labels = self.labels();
        frame
            .children(self.strip_view(graph, cx))
            .when(empty, |frame| {
                frame.child(crate::controls::blankslate(
                    "graph-empty",
                    crate::illustrations::empty_no_commit(),
                    "No commits yet",
                    Some("Branches appear here after the first commit."),
                    colors,
                ))
            })
            .when(count > 0, |frame| {
                frame.child(
                    div()
                        .id("graph-list")
                        .role(Role::List)
                        .aria_label("Branch graph")
                        .track_focus(&self.list)
                        .tab_stop(active)
                        .on_key_down(cx.listener(Self::list_key))
                        .on_scroll(cx.listener(Self::scroll_sideways))
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .child(
                            uniform_list(
                                "graph-rows",
                                count,
                                cx.processor(move |pane, range, window, cx| {
                                    pane.rows(range, &labels, window, cx)
                                }),
                            )
                            .track_scroll(&graph.scroll)
                            .vertical_only()
                            .flex_1()
                            .w_full()
                            .min_h_0(),
                        ),
                )
            })
    }
}

impl Shell {
    /// Gives the graph this frame's state; it starts and refreshes itself from that.
    pub(super) fn push_graph_context(&mut self, colors: Palette, cx: &mut Context<Self>) {
        let context = GraphContext {
            shown: self.tab == Tab::Graph && !self.quitting,
            active: self.activity().navigable(),
            selectable: self.overlay.is_none() && self.folder_prompt.is_none() && !self.quitting,
            registration: self.active.and_then(|id| self.registration(id)).cloned(),
            inspection: self.inspection().cloned(),
            colors,
            date_style: self.date_style(),
        };
        self.graph.update(cx, |graph, cx| graph.update(context, cx));
    }

    pub(super) fn on_graph_event(
        &mut self,
        _: &Entity<GraphPane>,
        event: &GraphEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            GraphEvent::Show(commit) => {
                if self.tab == Tab::Graph {
                    self.show_graph_commit(commit.as_deref(), window, cx);
                }
            }
            // Quitting waits for the run to save what it read.
            GraphEvent::Ended if self.quitting => self.save_next(window, cx),
            GraphEvent::Ended => (),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::shell::tests::open;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn draw(view: &mut VisualTestContext) {
        view.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    async fn opened(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
        let (shell, mut view) = open(cx).await;
        shell.update_in(&mut view, |shell, window, cx| {
            shell.load(RepositoryId(2), window, cx)
        });
        view.run_until_parked();
        shell.update_in(&mut view, |shell, _, cx| {
            // Nothing is read before the tab opens.
            assert!(shell.graph.read(cx).graphs.is_empty());
        });
        (shell, view)
    }

    #[track_caller]
    fn running(shell: &Entity<Shell>, view: &mut VisualTestContext, id: i64, expected: bool) {
        let running = shell.update_in(view, |shell, _, cx| {
            let graphs = &shell.graph.read(cx).graphs;
            graphs
                .get(&RepositoryId(id))
                .is_some_and(|graph| graph.run.is_some())
        });
        assert_eq!(running, expected);
    }

    fn saved(shell: &Entity<Shell>, view: &mut VisualTestContext, id: i64) -> bool {
        shell.update_in(view, |shell, _, _| {
            let registration = shell.registration(RepositoryId(id)).unwrap();
            let service = &shell.services.repositories.service;
            service.load_graph(registration).is_some()
        })
    }

    #[gpui::test]
    async fn opening_the_tab_reads_the_graph_and_shows_the_checked_out_commit(
        cx: &mut TestAppContext,
    ) {
        let (shell, mut view) = opened(cx).await;
        view.dispatch_action(ShowGraph);
        draw(&mut view);
        view.run_until_parked();
        draw(&mut view);
        view.run_until_parked();
        shell.update_in(&mut view, |shell, _, cx| {
            assert!(shell.tab == Tab::Graph);
            let pane = shell.graph.read(cx);
            let graph = pane.graph().unwrap();
            assert_eq!((graph.layout.len(), graph.layout.columns()), (4, 2));
            assert_eq!(graph.phase, Some(GraphPhase::Complete));
            assert!(!graph.partial() && graph.run.is_none());
            assert_eq!(graph.cursor, Some(1));
            assert_eq!(graph.commit(0).unwrap().summary, "Try the integration");
            let rows = graph.layout.lines(0..4);
            assert_eq!(graph.relations(&rows[2]), ["integration splits off here"]);
            let labels = pane.labels();
            let head = &labels[&graph.layout.id(1).unwrap()];
            assert_eq!(head[0].name, "main");
            // The details beside it are that commit's; History has its own.
            assert_eq!(
                shell.commit_view().read(cx).selected_commits()[0].summary,
                "Describe the example"
            );
        });
        shell.update_in(&mut view, |shell, window, cx| {
            shell.graph.update(cx, |graph, cx| {
                window.focus(&graph.list, cx);
            });
        });
        draw(&mut view);
        view.simulate_keystrokes("end");
        view.run_until_parked();
        shell.update_in(&mut view, |shell, _, cx| {
            assert_eq!(shell.graph.read(cx).graph().unwrap().cursor, Some(3));
            assert_eq!(
                shell.commit_view().read(cx).selected_commits()[0].summary,
                "Initial commit"
            );
        });
        assert!(saved(&shell, &mut view, 2));
    }

    #[gpui::test]
    async fn another_tab_leaves_the_run_alone(cx: &mut TestAppContext) {
        let (shell, mut view) = opened(cx).await;
        shell.update_in(&mut view, |shell, window, cx| {
            shell.run(Command::Graph, window, cx);
            shell.push_graph_context(Palette::new(false, false), cx);
            shell.run(Command::Changes, window, cx);
            shell.push_graph_context(Palette::new(false, false), cx);
            let graph = shell.graph.read(cx).graph().unwrap();
            assert!(!graph.run.as_ref().unwrap().cancel.is_cancelled());
        });
        view.run_until_parked();
        shell.update_in(&mut view, |shell, _, cx| {
            let graph = shell.graph.read(cx).graph().unwrap();
            assert!(graph.run.is_none() && graph.layout.len() == 4);
        });
    }

    #[gpui::test]
    async fn one_repository_is_read_at_a_time_and_continued_on_return(cx: &mut TestAppContext) {
        let (shell, mut view) = opened(cx).await;
        let colors = Palette::new(false, false);
        shell.update_in(&mut view, |shell, window, cx| {
            shell.run(Command::Graph, window, cx);
            shell.push_graph_context(colors, cx);
        });
        running(&shell, &mut view, 2, true);
        // The second repository becomes the active one while the first is read.
        shell.update_in(&mut view, |shell, _, cx| {
            let mut context = shell.graph.read(cx).context.clone();
            context.registration = shell.registration(RepositoryId(1)).cloned();
            shell.graph.update(cx, |graph, cx| {
                graph.update(context, cx);
                let first = &graph.graphs[&RepositoryId(2)];
                assert!(first.interrupted && first.run.as_ref().unwrap().cancel.is_cancelled());
                assert!(graph.graphs[&RepositoryId(1)].run.is_some());
            });
        });
        // Back before either has ended.
        shell.update_in(&mut view, |shell, _, cx| {
            shell.push_graph_context(colors, cx)
        });
        view.run_until_parked();
        shell.update_in(&mut view, |shell, _, cx| {
            let pane = shell.graph.read(cx);
            let graph = pane.graph().unwrap();
            assert_eq!(pane.current, Some(RepositoryId(2)));
            assert_eq!(graph.phase, Some(GraphPhase::Complete));
            assert_eq!(graph.layout.len(), 4);
            // The other one waits for its own return.
            let other = &pane.graphs[&RepositoryId(1)];
            assert!(other.interrupted && other.run.is_none() && other.layout.is_empty());
        });
    }

    #[gpui::test]
    async fn stopping_offers_to_continue_and_a_change_during_a_run_is_read_after_it(
        cx: &mut TestAppContext,
    ) {
        let (shell, mut view) = opened(cx).await;
        let colors = Palette::new(false, false);
        shell.update_in(&mut view, |shell, window, cx| {
            shell.run(Command::Graph, window, cx);
            shell.push_graph_context(colors, cx);
            // Refs changed meanwhile, twice: one more run, not two.
            shell.graph.update(cx, |graph, cx| {
                graph.request(GraphRequest::Refresh, cx);
                graph.request(GraphRequest::Refresh, cx);
                assert_eq!(graph.graph().unwrap().queued, Some(GraphRequest::Refresh));
                graph.stop(cx);
                assert_eq!(graph.graph().unwrap().queued, None);
            });
        });
        view.run_until_parked();
        shell.update_in(&mut view, |shell, _, cx| {
            shell.graph.update(cx, |pane, cx| {
                let graph = pane.graph().unwrap();
                assert!(graph.run.is_none() && graph.error.is_none());
                assert_eq!(graph.phase, Some(GraphPhase::Stopped));
                pane.request(GraphRequest::Continue, cx);
            });
        });
        view.run_until_parked();
        shell.update_in(&mut view, |shell, _, cx| {
            let graph = shell.graph.read(cx).graph().unwrap();
            assert_eq!(graph.phase, Some(GraphPhase::Complete));
            assert_eq!(graph.layout.len(), 4);
        });
    }

    #[gpui::test]
    async fn quitting_waits_for_the_run_to_save(cx: &mut TestAppContext) {
        let (shell, mut view) = opened(cx).await;
        shell.update_in(&mut view, |shell, window, cx| {
            shell.run(Command::Graph, window, cx);
            shell.push_graph_context(Palette::new(false, false), cx);
            shell.finish(window, cx);
        });
        let graph = shell.read_with(&view, |shell, _| shell.graph.clone());
        cx.run_until_parked();
        assert!(
            cx.windows().is_empty(),
            "the window closes once the run ended"
        );
        graph.read_with(cx, |graph, _| {
            assert!(graph.graphs.values().all(|graph| graph.run.is_none()));
        });
    }

    #[gpui::test]
    async fn pointing_at_a_line_names_it(cx: &mut TestAppContext) {
        let (shell, mut view) = opened(cx).await;
        view.dispatch_action(ShowGraph);
        for _ in 0..2 {
            draw(&mut view);
            view.run_until_parked();
        }
        // The rows' places come from the list itself.
        let top = shell.read_with(&view, |shell, cx| {
            let scroll = &shell.graph.read(cx).graph().unwrap().scroll;
            scroll.0.borrow().base_handle.bounds().origin.y
        });
        let middle = |row: usize| top + px((row as f32 + 0.5) * ROW);
        for (x, row, text) in [
            // Above its newest commit `main` has no line yet.
            (px(10.), 0, None),
            (px(22.), 0, Some("integration")),
            (px(10.), 1, Some("main")),
            (px(22.), 1, Some("integration")),
            (px(10.), 2, Some("Integration splits off here")),
        ] {
            for _ in 0..2 {
                view.simulate_mouse_move(gpui::point(x, middle(row)), None, Modifiers::default());
                draw(&mut view);
            }
            view.executor().advance_clock(Duration::from_secs(1));
            view.run_until_parked();
            draw(&mut view);
            shell.update_in(&mut view, |shell, _, cx| {
                let pane = shell.graph.read(cx);
                let hovered = pane.hovered.unwrap();
                assert_eq!(hovered.row, row);
                let found = pane.graph().unwrap().line_text(hovered.row, hovered.line);
                assert_eq!(found.as_deref(), text);
            });
        }
        view.simulate_mouse_move(gpui::point(px(150.), middle(1)), None, Modifiers::default());
        shell.update_in(&mut view, |shell, _, cx| {
            assert!(shell.graph.read(cx).hovered.is_none());
        });
    }

    #[test]
    fn merge_messages_name_their_branch() {
        for (summary, branch) in [
            ("Merge branch 'feature/x'", Some("feature/x")),
            ("Merge branch 'x' into release", Some("x")),
            ("Merge branch 'x' of https://example.com/r", Some("x")),
            ("Merge remote-tracking branch 'origin/x'", Some("origin/x")),
            ("Merge pull request #12 from mona/fix", Some("mona/fix")),
            ("Merge pull request #x from mona/fix", None),
            ("Merge branches 'a' and 'b'", None),
            ("Merge branch ''", None),
            ("Merged the thing", None),
        ] {
            assert_eq!(merged_branch(summary), branch, "{summary}");
        }
        assert_eq!(commit_count(1), "1 commit");
        assert_eq!(commit_count(1_234_567), "1,234,567 commits");
        assert_eq!(commit_count(999), "999 commits");
    }

    #[gpui::test]
    async fn commit_texts_are_read_again_after_a_failure(cx: &mut TestAppContext) {
        let (shell, mut view) = opened(cx).await;
        crate::demo::GRAPH_COMMITS_FAIL.set(true);
        view.dispatch_action(ShowGraph);
        for _ in 0..3 {
            draw(&mut view);
            view.run_until_parked();
        }
        let state = |shell: &Entity<Shell>, view: &mut VisualTestContext| {
            shell.update_in(view, |shell, _, cx| {
                let graph = shell.graph.read(cx).graph().unwrap();
                (graph.details_failed, graph.details.len())
            })
        };
        // Nothing is taken for missing, and frames do not ask again.
        assert_eq!(state(&shell, &mut view), (true, 0));
        crate::demo::GRAPH_COMMITS_FAIL.set(false);
        draw(&mut view);
        view.run_until_parked();
        assert_eq!(state(&shell, &mut view), (true, 0));
        shell.update_in(&mut view, |shell, window, cx| shell.refresh(window, cx));
        for _ in 0..3 {
            view.run_until_parked();
            draw(&mut view);
        }
        assert_eq!(state(&shell, &mut view), (false, 4));
    }
}
