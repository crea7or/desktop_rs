//! The diff review: its own GPUI entity. `Shell` decides which diff to show and passes a
//! [`DiffContext`] each frame; the view loads, projects and renders the diff, keeps line
//! inclusion, text selection and find, and reports what Shell owns through [`DiffEvent`].

mod view;

use super::*;
use desktop_core::{
    ConflictSide, DiffError, DiffQuery, DiffReview, GitPath,
    diff::{Highlights, Kind, LineId, Row},
};
use gpui::EventEmitter;
use gpui_component::slider::{SliderEvent, SliderState, SliderValue};
use std::{collections::BTreeSet, ops::RangeInclusive};

#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewOptions {
    split: bool,
    expand: bool,
    hide_whitespace: bool,
    tab_width: usize,
    show_marks: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            split: false,
            expand: false,
            hide_whitespace: false,
            tab_width: 4,
            show_marks: true,
        }
    }
}

#[derive(Clone, Copy)]
enum ReviewOption {
    Layout,
    Context,
    Whitespace,
    TabWidth,
}

/// A diff row's height before wrapping: one line.
pub(super) const ROW_HEIGHT: f32 = 20.;

/// The diff's list state: rows of measured height, so long lines wrap as in Desktop.
pub(super) struct DiffScroll(gpui::ListState);

impl Default for DiffScroll {
    fn default() -> Self {
        Self(gpui::ListState::new(
            0,
            gpui::ListAlignment::Top,
            gpui::px(400.),
        ))
    }
}

impl std::ops::Deref for DiffScroll {
    type Target = gpui::ListState;

    fn deref(&self) -> &gpui::ListState {
        &self.0
    }
}

/// Desktop's hunk handle spans each run of changed rows: the run of every row and whether
/// the row starts it, and the lines of every run.
#[derive(Default)]
struct ChangedRuns {
    rows: Vec<Option<(usize, bool)>>,
    lines: Vec<Vec<LineId>>,
}

impl ChangedRuns {
    fn new(rows: &[Row], changed: impl Fn(LineId) -> bool) -> Self {
        let mut runs = Self {
            rows: Vec::with_capacity(rows.len()),
            lines: Vec::new(),
        };
        let mut inside = false;
        for row in rows {
            let mut lines = row_ids(row).filter(|id| changed(*id)).peekable();
            let first = !inside;
            inside = lines.peek().is_some();
            if !inside {
                runs.rows.push(None);
                continue;
            }
            if first {
                runs.lines.push(Vec::new());
            }
            let run = runs.lines.len() - 1;
            runs.lines[run].extend(lines);
            runs.rows.push(Some((run, first)));
        }
        runs
    }

    /// How many lines of each run are included.
    fn totals(&self, included: &BTreeSet<LineId>) -> Arc<[usize]> {
        self.lines
            .iter()
            .map(|lines| lines.iter().filter(|id| included.contains(id)).count())
            .collect()
    }
}

#[derive(Default)]
pub(super) struct ReviewState {
    pub query: Option<DiffQuery>,
    result: Option<Result<Arc<DiffReview>, DiffError>>,
    pending: Option<(Task<()>, CancelToken)>,
    stale: bool,
    expanded_limit: bool,
    options: [ViewOptions; 2],
    rows: Arc<[Row]>,
    /// Kept with `rows`, and their inclusion with `included`, so that drawing a row does
    /// not read the rest of the diff.
    runs: Arc<ChangedRuns>,
    run_totals: Arc<[usize]>,
    highlights: Arc<Highlights>,
    /// The changed characters of paired lines, Desktop's intra-line highlight.
    inner: Arc<std::collections::HashMap<LineId, std::ops::Range<usize>>>,
    /// Changed through [`ReviewState::include`].
    included: Arc<BTreeSet<LineId>>,
    include_anchor: Option<LineId>,
    /// A drag across the line gutter: where it started, whether it includes, and the
    /// inclusion before it began.
    line_drag: Option<(LineId, bool, BTreeSet<LineId>)>,
    text_rows: Option<RangeInclusive<usize>>,
    text_anchor: Option<usize>,
    matches: Vec<usize>,
    current_match: usize,
    scroll: DiffScroll,
    pub(super) notice: Option<&'static str>,
    options_open: bool,
    find_open: bool,
    /// Where Desktop's diff context menu was opened, while it is open.
    menu_at: Option<gpui::Point<gpui::Pixels>>,
    pub(super) images: image_review::ImageState,
}

impl ReviewState {
    pub(super) fn partial_selection(&self) -> Option<desktop_core::PartialSelection> {
        let query = self.query.as_ref()?;
        if self.included.is_empty() || !matches!(query, DiffQuery::Worktree { .. }) {
            return None;
        }
        let review = self.ready()?.as_ref();
        if review.selection_unavailable.is_some() {
            return None;
        }
        Some(desktop_core::PartialSelection {
            query: query.clone(),
            reviewed_patch: review.document.raw().to_vec(),
            lines: self.included.as_ref().clone(),
        })
    }

    pub(super) fn included(&self) -> &BTreeSet<LineId> {
        &self.included
    }

    pub(super) fn include(&mut self, lines: BTreeSet<LineId>) {
        self.included = Arc::new(lines);
        self.run_totals = self.runs.totals(&self.included);
    }

    fn stop(&mut self) {
        if let Some((_, token)) = self.pending.take() {
            token.cancel();
        }
    }

    /// The loaded diff, when its lines can be chosen.
    pub(super) fn selectable(&self) -> Option<Arc<DiffReview>> {
        self.ready()
            .filter(|review| review.selection_unavailable.is_none())
            .cloned()
    }

    fn ready(&self) -> Option<&Arc<DiffReview>> {
        if self.stale {
            return None;
        }
        self.result.as_ref()?.as_ref().ok()
    }

    fn project(&mut self, mode: ViewOptions) {
        let mut reveal = false;
        let anchor = self
            .text_anchor
            .and_then(|index| self.rows.get(index))
            .and_then(row_line);
        let rows = self
            .ready()
            .map(|review| {
                review
                    .document
                    .rows(mode.split, mode.expand, mode.hide_whitespace)
            })
            .unwrap_or_default();
        if let Some(anchor) = anchor
            && let Some(index) = rows.iter().position(|row| row_has(row, anchor))
        {
            reveal = true;
            self.text_anchor = Some(index);
            // Only a highlighted selection stays highlighted; a placed anchor stays plain.
            self.text_rows = self.text_rows.is_some().then_some(index..=index);
        } else {
            self.text_rows = None;
            self.text_anchor = None;
        }
        self.runs = Arc::new(ChangedRuns::new(&rows, |id| {
            self.ready()
                .and_then(|review| review.document.line(id))
                .is_some_and(|line| line.kind != Kind::Context)
        }));
        self.run_totals = self.runs.totals(&self.included);
        self.rows = rows.into();
        // Rows wrap, so their heights are measured; start from one line each and keep the
        // row at the top where it was, as the fixed-height list kept its offset.
        let top = self.scroll.logical_scroll_top();
        self.scroll
            .reset_with_uniform_height(self.rows.len(), gpui::px(ROW_HEIGHT));
        if top.item_ix < self.rows.len() {
            self.scroll.scroll_to(top);
        }
        if let Some(index) = self.text_anchor.filter(|_| reveal) {
            self.scroll.scroll_to_reveal_item(index);
        }
    }
}

/// What the diff needs from the rest of the window, passed by Shell each frame.
#[derive(Clone, Copy)]
pub(super) struct DiffContext {
    pub(super) tab: Tab,
    /// Controls accept input.
    pub(super) active: bool,
    pub(super) overlay_open: bool,
    pub(super) repository: Option<RepositoryId>,
    pub(super) hide_whitespace: bool,
    pub(super) show_marks: bool,
    pub(super) tab_width: usize,
    /// The selected commit has no files: History shows no "No file selected" beside its
    /// "No files in commit".
    pub(super) empty_commit: bool,
    pub(super) rebasing: bool,
    /// The repository's operation accepts native conflict actions.
    pub(super) native_actions: bool,
    pub(super) suggestions: bool,
    pub(super) colors: Palette,
}

/// What the diff asks of Shell.
pub(super) enum DiffEvent {
    /// A different diff loaded: seed its line inclusion from the commit draft.
    Loaded,
    /// The user changed which lines go into the commit.
    InclusionChanged,
    /// A diff preference changed: store and save it.
    Setting(Key, Value),
    DiscardLines,
    Refresh,
    MarkResolved(GitPath),
    SuggestResolution(GitPath),
}

pub(super) struct DiffView {
    pub(super) state: ReviewState,
    find: Entity<InputState>,
    pub(super) image_amount: Entity<SliderState>,
    menu_focus: FocusHandle,
    root_focus: FocusHandle,
    pub(super) context: DiffContext,
    /// Where the last diff came from, so the view can load it again (another conflict
    /// side, a larger limit, a retry).
    source: Option<(Registration, Arc<dyn desktop_core::RepositoryReads>)>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<DiffEvent> for DiffView {}

impl Render for DiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.review_view(cx)
    }
}

impl DiffView {
    pub(super) fn new(
        root_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find in diff"));
        let image_amount = cx.new(|_| SliderState::new().default_value(50.0));
        let subscriptions = [
            cx.subscribe_in(&find, window, |this, _, _: &InputEvent, _, cx| {
                this.update_search(cx);
            }),
            cx.subscribe_in(
                &image_amount,
                window,
                |this, _, event: &SliderEvent, window, cx| {
                    if let SliderEvent::Release(SliderValue::Single(amount)) = event {
                        this.compose_image(*amount, window, cx);
                    }
                },
            ),
        ];
        Self {
            state: ReviewState::default(),
            find,
            image_amount,
            menu_focus: cx.focus_handle(),
            root_focus,
            context: DiffContext {
                tab: Tab::Changes,
                active: false,
                overlay_open: false,
                repository: None,
                hide_whitespace: false,
                show_marks: true,
                tab_width: 4,
                empty_commit: false,
                rebasing: false,
                native_actions: false,
                suggestions: false,
                colors: Palette::new(false, false),
            },
            source: None,
            _subscriptions: subscriptions,
        }
    }

    /// Takes the window's current state; a change to the view preferences reprojects the
    /// rows.
    pub(super) fn set_context(&mut self, context: DiffContext, cx: &mut Context<Self>) {
        let before = self.options();
        self.context = context;
        if self.options() != before {
            self.refresh_options(cx);
        }
    }

    pub(super) fn show_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.context.overlay_open
            && self
                .state
                .ready()
                .is_some_and(|review| review.images.is_none())
            && !self.state.rows.is_empty()
        {
            self.state.find_open = true;
            window.focus(&self.find.focus_handle(cx), cx);
            cx.notify();
        }
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.find_open {
            self.state.find_open = false;
            self.find
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.update_search(cx);
            window.focus(&self.root_focus, cx);
            cx.notify();
        }
    }

    /// Closes the context menu or the options popover, whichever is open.
    pub(super) fn dismiss_popup(&mut self, cx: &mut Context<Self>) -> bool {
        if self.state.menu_at.take().is_some() || std::mem::take(&mut self.state.options_open) {
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn clear(&mut self) {
        self.state.stop();
        self.state = ReviewState {
            options: self.state.options,
            images: self.state.images.without_sources(),
            ..Default::default()
        };
    }

    pub(super) fn invalidate_worktree(&mut self) {
        if matches!(
            self.state.query,
            Some(DiffQuery::Worktree { .. } | DiffQuery::Staged { .. })
        ) {
            self.state.stop();
            self.state.stale = true;
        }
    }

    /// The shown diff is out of date and nothing is reading it again, as after a refresh
    /// behind an open menu.
    pub(super) fn needs_reload(&self) -> bool {
        self.state.query.is_some() && self.state.stale && self.state.pending.is_none()
    }

    pub(super) fn open(
        &mut self,
        query: DiffQuery,
        registration: Registration,
        service: Arc<dyn desktop_core::RepositoryReads>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.source = Some((registration.clone(), Arc::clone(&service)));
        let repository = registration.id;
        // Results are checked against the context's repository: this one, from now on.
        self.context.repository = Some(repository);
        let same = self.state.query.as_ref() == Some(&query);
        if !same {
            self.clear();
            self.find
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.state.stop();
        self.state.stale = true;
        self.state.query = Some(query.clone());
        let expanded_limit = self.state.expanded_limit;
        let cancel = CancelToken::default();
        let token = cancel.clone();
        let worker_query = query.clone();
        // Dropped with the task when another diff takes its place, so it is what is shown.
        let previous = self
            .state
            .result
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .cloned();
        let worker = cx.background_spawn(async move {
            let started = std::time::Instant::now();
            let result = service.diff(&registration, &worker_query, expanded_limit, &token);
            if std::env::var_os("DESKTOP_NATIVE_GIT_TIMINGS").is_some() {
                eprintln!(
                    "review load {} ms, {} bytes",
                    started.elapsed().as_millis(),
                    result
                        .as_ref()
                        .map_or(0, |review| review.document.raw().len())
                );
            }
            if let (Some(a), Ok(b)) = (&previous, &result)
                && a.document.raw() == b.document.raw()
                && a.selection_unavailable == b.selection_unavailable
                && a.images == b.images
            {
                return (result, None);
            }
            let images = result
                .as_ref()
                .ok()
                .and_then(|review| review.images.as_ref())
                .map(|sources| {
                    sources
                        .as_ref()
                        .map_err(Clone::clone)
                        .and_then(image_review::decode)
                });
            let highlights = result
                .as_ref()
                .map(|review| {
                    review
                        .document
                        .highlights(worker_query.path().bytes(), || token.is_cancelled())
                })
                .unwrap_or_default();
            let inner = result
                .as_ref()
                .map(|review| review.document.inner_changes())
                .unwrap_or_default();
            (
                result,
                Some((images, Arc::new(highlights), Arc::new(inner))),
            )
        });
        let token = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let (result, changed) = worker.await;
            let result = result.map(Arc::new);
            if token.is_cancelled() {
                return;
            }
            let _ = weak.update_in(cx, |view, window, cx| {
                if view.context.repository != Some(repository)
                    || view.state.query.as_ref() != Some(&query)
                {
                    return;
                }
                view.state.result = Some(result);
                view.state.stale = false;
                view.state.pending.take();
                // The same diff keeps its rows, the match on screen and the scroll position.
                if let Some((images, highlights, inner)) = changed {
                    view.state.highlights = highlights;
                    view.state.inner = inner;
                    view.state.notice = None;
                    view.state.include(BTreeSet::new());
                    view.state.include_anchor = None;
                    view.state.text_rows = None;
                    view.state.text_anchor = None;
                    view.state.images.set_sources(images);
                    view.compose_image(view.state.images.amount, window, cx);
                    view.refresh_options(cx);
                    cx.emit(DiffEvent::Loaded);
                }
                cx.notify();
            });
        });
        self.state.pending = Some((task, cancel));
        cx.notify();
    }

    /// Loads the shown diff again from where it came.
    fn reopen(&mut self, query: DiffQuery, window: &mut Window, cx: &mut Context<Self>) {
        if self.context.overlay_open {
            return;
        }
        if let Some((registration, service)) = self.source.clone() {
            self.open(query, registration, service, window, cx);
        }
    }

    fn update_search(&mut self, cx: &mut Context<Self>) {
        let query = self.find.read(cx).value().to_lowercase();
        self.state.matches = self
            .state
            .ready()
            .filter(|_| !query.is_empty())
            .map_or_else(Vec::new, |review| {
                self.state
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(index, row)| {
                        row_ids(row)
                            .any(|id| {
                                review.document.line(id).is_some_and(|line| {
                                    String::from_utf8_lossy(review.document.content(line))
                                        .to_lowercase()
                                        .contains(&query)
                                })
                            })
                            .then_some(index)
                    })
                    .collect()
            });
        self.state.current_match = 0;
        if let Some(&index) = self.state.matches.first() {
            self.state.scroll.scroll_to_reveal_item(index);
        }
        cx.notify();
    }

    fn whitespace_key(&self) -> Key {
        if self.context.tab == Tab::Changes {
            Key::ChangesWhitespace
        } else {
            Key::HistoryWhitespace
        }
    }

    fn options(&self) -> ViewOptions {
        let mut mode = self.state.options[usize::from(self.context.tab == Tab::History)];
        mode.hide_whitespace = self.context.hide_whitespace;
        mode.show_marks = self.context.show_marks;
        mode.tab_width = self.context.tab_width;
        mode
    }

    fn refresh_options(&mut self, cx: &mut Context<Self>) {
        self.state.project(self.options());
        self.update_search(cx);
    }

    fn review_option(&mut self, option: ReviewOption, cx: &mut Context<Self>) {
        if self.context.overlay_open || self.state.ready().is_none() {
            return;
        }
        let index = usize::from(self.context.tab == Tab::History);
        let mode = self.options();
        match option {
            ReviewOption::Layout => self.state.options[index].split = !mode.split,
            ReviewOption::Context => self.state.options[index].expand = !mode.expand,
            // The preference is Shell's; apply it here at once so the rows follow without
            // waiting for the next frame's context.
            ReviewOption::Whitespace => {
                self.context.hide_whitespace = !mode.hide_whitespace;
                cx.emit(DiffEvent::Setting(
                    self.whitespace_key(),
                    Value::Toggle(!mode.hide_whitespace),
                ));
            }
            ReviewOption::TabWidth => {
                let width: u8 = match mode.tab_width {
                    2 => 4,
                    4 => 8,
                    _ => 2,
                };
                self.context.tab_width = usize::from(width);
                cx.emit(DiffEvent::Setting(Key::TabSize, Value::TabSize(width)));
            }
        }
        self.refresh_options(cx);
    }

    fn move_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.state.matches.len();
        if count == 0 {
            return;
        }
        let step = if forward { 1 } else { count - 1 };
        self.state.current_match = (self.state.current_match + step) % count;
        self.state
            .scroll
            .scroll_to_reveal_item(self.state.matches[self.state.current_match]);
        cx.notify();
    }

    fn set_included(&mut self, included: BTreeSet<LineId>, cx: &mut Context<Self>) {
        self.state.include(included);
        cx.emit(DiffEvent::InclusionChanged);
        cx.notify();
    }

    fn include_line(&mut self, id: LineId, extend: bool, cx: &mut Context<Self>) {
        let Some(review) = self.state.selectable() else {
            return;
        };
        let include = !self.state.included.contains(&id);
        let first = self.state.include_anchor.filter(|_| extend).unwrap_or(id);
        let range = first.min(id)..=first.max(id);
        let mut included = self.state.included().clone();
        for id in review
            .document
            .changed_lines()
            .filter(|id| range.contains(id))
        {
            if include {
                included.insert(id);
            } else {
                included.remove(&id);
            }
        }
        self.state.include_anchor = Some(id);
        self.set_included(included, cx);
    }

    /// Desktop's gutter press: flips the pressed line (or the range from the anchor with
    /// Shift) and starts a drag that gives every line passed the same state.
    fn start_line_drag(&mut self, id: LineId, extend: bool, cx: &mut Context<Self>) {
        if self.state.selectable().is_none() {
            return;
        }
        let include = !self.state.included.contains(&id);
        let anchor = self.state.include_anchor.filter(|_| extend).unwrap_or(id);
        self.state.line_drag = Some((anchor, include, self.state.included().clone()));
        self.apply_line_drag(id, cx);
    }

    fn extend_line_drag(&mut self, id: LineId, cx: &mut Context<Self>) {
        if self.state.line_drag.is_some() {
            self.apply_line_drag(id, cx);
        }
    }

    pub(super) fn end_line_drag(&mut self) {
        self.state.line_drag = None;
    }

    fn apply_line_drag(&mut self, id: LineId, cx: &mut Context<Self>) {
        let (Some(review), Some((anchor, include, before))) =
            (self.state.ready().cloned(), self.state.line_drag.clone())
        else {
            return;
        };
        let range = anchor.min(id)..=anchor.max(id);
        let mut included = before;
        for line in review
            .document
            .changed_lines()
            .filter(|line| range.contains(line))
        {
            if include {
                included.insert(line);
            } else {
                included.remove(&line);
            }
        }
        self.state.include_anchor = Some(anchor);
        if &included != self.state.included() {
            self.set_included(included, cx);
        }
    }

    /// Desktop's hunk handle: includes a run of changed lines, or excludes it when every
    /// line of it is already included.
    fn include_run(&mut self, ids: &[LineId], cx: &mut Context<Self>) {
        if self.state.selectable().is_none() {
            return;
        }
        let mut included = self.state.included().clone();
        if ids.iter().all(|id| included.contains(id)) {
            for id in ids {
                included.remove(id);
            }
        } else {
            included.extend(ids.iter().copied());
        }
        self.set_included(included, cx);
    }

    /// Selects rows from the anchor to `index` with `extend` (Shift), or moves the anchor.
    /// A plain click only places the anchor, as a click places Desktop's caret: no row is
    /// highlighted until a range is chosen. The keyboard marks the row it moves to.
    fn select_text(&mut self, index: usize, extend: bool, mark: bool, cx: &mut Context<Self>) {
        let anchor = self.state.text_anchor.filter(|_| extend).unwrap_or(index);
        self.state.text_anchor = Some(anchor);
        self.state.text_rows = (extend || mark).then(|| anchor.min(index)..=anchor.max(index));
        self.state.scroll.scroll_to_reveal_item(index);
        cx.notify();
    }

    fn copy_text(&mut self, cx: &mut Context<Self>) {
        let Some(review) = self.state.ready() else {
            return;
        };
        let Some(range) = &self.state.text_rows else {
            return;
        };
        let mut copy = Vec::new();
        for row in &self.state.rows[range.clone()] {
            for id in row_ids(row) {
                if let Some(line) = review.document.line(id) {
                    copy.extend_from_slice(review.document.content(line));
                    if !line.no_newline {
                        copy.push(b'\n');
                    }
                }
            }
        }
        if let Ok(copy) = String::from_utf8(copy) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy));
        } else {
            self.state.notice = Some("The selected lines cannot be copied as Unicode text.");
        }
        cx.notify();
    }

    fn copy_selected_patch(&mut self, reverse: bool, cx: &mut Context<Self>) {
        let Some(review) = self.state.selectable() else {
            return;
        };
        match review.document.selected_patch(&self.state.included) {
            Ok(Some(patch)) => {
                if let Ok(copy) = String::from_utf8(if reverse {
                    patch.reverse
                } else {
                    patch.forward
                }) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy));
                    self.state.notice = None;
                } else {
                    self.state.notice =
                        Some("The patch contains bytes that cannot be copied as Unicode text.");
                }
            }
            Ok(None) => (),
            Err(_) => {
                self.state.notice = Some(
                    "This selection cannot form a complete patch. Include the full change at the end of the file.",
                )
            }
        }
        cx.notify();
    }
}

/// Shell's side: which diff to show, the context it runs in, and what its events do.
impl Shell {
    pub(super) fn diff_context(&self, colors: Palette, cx: &App) -> DiffContext {
        let operation = self
            .inspection()
            .and_then(|inspection| inspection.operation.as_ref());
        let whitespace = if self.tab == Tab::Changes {
            Key::ChangesWhitespace
        } else {
            Key::HistoryWhitespace
        };
        DiffContext {
            tab: self.tab.for_commits(),
            active: self.activity().navigable(),
            overlay_open: self.overlay.is_some(),
            repository: self.active,
            hide_whitespace: matches!(self.settings.value(whitespace), Value::Toggle(true)),
            show_marks: matches!(self.settings.value(Key::DiffMarks), Value::Toggle(true)),
            tab_width: match self.settings.value(Key::TabSize) {
                Value::TabSize(size) => usize::from(size),
                _ => 4,
            },
            empty_commit: self.commit_view().read(cx).empty_commit(),
            rebasing: operation
                .is_some_and(|operation| operation.kind == desktop_core::OperationKind::Rebase),
            native_actions: operation.is_some_and(|operation| operation.native_actions),
            suggestions: self.copilot_suggestions_available(),
            colors,
        }
    }

    pub(super) fn push_diff_context(&mut self, colors: Palette, cx: &mut Context<Self>) {
        let context = self.diff_context(colors, cx);
        self.diff
            .update(cx, |diff, cx| diff.set_context(context, cx));
    }

    pub(super) fn on_diff_event(
        &mut self,
        _: &Entity<DiffView>,
        event: &DiffEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DiffEvent::Loaded => {
                self.startup_milestone("diff_shown");
                self.seed_review_inclusion(cx)
            }
            DiffEvent::InclusionChanged => self.sync_review_inclusion(cx),
            DiffEvent::Setting(key, value) => {
                self.settings.set(*key, value.clone());
                self.queue_save(window, cx);
            }
            DiffEvent::DiscardLines => self.confirm_discard_lines(window, cx),
            DiffEvent::Refresh => self.refresh(window, cx),
            DiffEvent::MarkResolved(path) => self.preview_operation_step(
                desktop_core::OperationStep::Stage(path.clone()),
                window,
                cx,
            ),
            DiffEvent::SuggestResolution(path) => {
                self.open_conflict_suggestion(Some(path.clone()), window, cx)
            }
        }
        cx.notify();
    }

    /// The query of the diff on show.
    pub(super) fn review_query(&self, cx: &App) -> Option<DiffQuery> {
        self.diff.read(cx).state.query.clone()
    }

    pub(super) fn review_view(&self) -> gpui::AnyElement {
        self.diff.clone().into_any_element()
    }

    pub(super) fn show_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.show_find(window, cx));
    }

    pub(super) fn close_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.close_find(window, cx));
    }

    pub(super) fn end_line_drag(&mut self, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, _| diff.end_line_drag());
    }

    pub(super) fn clear_review(&mut self, cx: &mut App) {
        self.diff.update(cx, |diff, cx| {
            diff.clear();
            cx.notify();
        });
    }

    pub(super) fn invalidate_worktree_review(&mut self, cx: &mut App) {
        self.diff.update(cx, |diff, _| diff.invalidate_worktree());
    }

    pub(super) fn sync_worktree_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != Tab::Changes || self.quitting {
            return;
        }
        let Some(inspection) = self.inspection() else {
            self.clear_review(cx);
            return;
        };
        let shown = self.review_query(cx);
        let previous = shown.as_ref().and_then(|query| match query {
            DiffQuery::Worktree {
                change, conflict, ..
            } => Some((change, *conflict)),
            _ => None,
        });
        let selected = self.changes.focused.as_ref();
        let mut available = inspection
            .status
            .changes
            .iter()
            .filter(|change| Some(&change.key()) == selected);
        let change = previous
            .and_then(|(old, _)| available.clone().find(|change| change.kind == old.kind))
            .or_else(|| available.next());
        let Some(change) = change else {
            self.clear_review(cx);
            return;
        };
        let conflict = previous
            .filter(|(old, _)| old.path == change.path)
            .map_or(ConflictSide::default(), |(_, side)| side);
        let query = if change.is_staged()
            && change.kind != desktop_core::ChangeKind::Conflicted
            && matches!(&shown, Some(DiffQuery::Staged { change: old, .. }) if change.path == old.path)
        {
            DiffQuery::Staged {
                head: inspection.status.head.clone(),
                change: change.clone(),
            }
        } else {
            DiffQuery::Worktree {
                head: inspection.status.head.clone(),
                change: change.clone(),
                conflict,
            }
        };
        self.open_review(query, window, cx);
    }

    pub(super) fn open_review(
        &mut self,
        query: DiffQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.overlay.is_some() {
            return;
        }
        let registration = self.active.and_then(|id| self.registration(id)).cloned();
        let service = Arc::clone(&self.services.repositories.service);
        let Some(registration) = registration else {
            return;
        };
        self.diff.update(cx, |diff, cx| {
            diff.open(query, registration, service, window, cx)
        });
        cx.notify();
    }
}

fn row_ids(row: &Row) -> impl Iterator<Item = LineId> {
    let (left, right) = match *row {
        Row::Lines { left, right } => (left, right),
        _ => (None, None),
    };
    left.into_iter().chain(right.filter(|id| Some(*id) != left))
}

fn row_line(row: &Row) -> Option<LineId> {
    row_ids(row).next()
}

fn row_has(row: &Row, id: LineId) -> bool {
    row_ids(row).any(|candidate| candidate == id)
}

#[cfg(test)]
mod changed_runs_tests {
    use super::*;

    #[test]
    fn runs_and_totals_follow_the_projection() {
        let document = desktop_core::diff::Document::parse(
            b"diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,4 +1,5 @@\n one\n-two\n+2\n+2b\n three\n-four\n+4\n"
                .to_vec(),
        )
        .unwrap();
        let lines: Vec<_> = document.changed_lines().collect();
        for split in [false, true] {
            let rows = document.rows(split, false, false);
            let runs = ChangedRuns::new(&rows, |id| lines.contains(&id));
            assert_eq!(runs.rows.len(), rows.len());
            let sizes: Vec<_> = runs.lines.iter().map(Vec::len).collect();
            assert_eq!(sizes, [3, 2]);
            let starts = runs.rows.iter().flatten().filter(|(_, first)| *first);
            assert_eq!(starts.count(), 2);
            assert_eq!(*runs.totals(&BTreeSet::new()), [0, 0]);
            assert_eq!(*runs.totals(&lines[..4].iter().copied().collect()), [3, 1]);
            assert_eq!(*runs.totals(&lines[3..].iter().copied().collect()), [0, 2]);
        }
    }
}

#[cfg(test)]
mod reload_tests {
    use super::*;
    use crate::shell::tests::open;

    #[gpui::test]
    async fn an_unchanged_diff_keeps_the_match_on_screen(cx: &mut gpui::TestAppContext) {
        const PATCH: &[u8] = b"diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -0,0 +1,3 @@\n+word 1\n+word 2\n+word 3\n";
        crate::demo::PATCH.set(Some(PATCH.to_vec()));
        let (shell, mut window) = open(cx).await;
        shell.update_in(&mut window, |shell, window, cx| {
            shell.load(RepositoryId(1), window, cx)
        });
        window.run_until_parked();
        shell.update_in(&mut window, |shell, window, cx| {
            let key = shell.inspection().unwrap().status.changes[0].key();
            shell.changes.focused = Some(key);
            shell.sync_worktree_review(window, cx);
        });
        window.run_until_parked();
        shell.update_in(&mut window, |shell, window, cx| {
            shell.diff.update(cx, |diff, cx| {
                diff.find
                    .update(cx, |field, cx| field.set_value("word", window, cx));
                diff.update_search(cx);
                assert_eq!(diff.state.matches.len(), 3);
                diff.move_match(true, cx);
                diff.move_match(true, cx);
            });
            shell.refresh(window, cx);
        });
        window.run_until_parked();
        let current = |shell: &Entity<Shell>, window: &mut gpui::VisualTestContext| {
            shell.update_in(window, |shell, _, cx| {
                let state = &shell.diff.read(cx).state;
                assert!(!state.stale);
                (state.matches.len(), state.current_match)
            })
        };
        assert_eq!(current(&shell, &mut window), (3, 2));

        // Another diff is searched from its start.
        let shorter = PATCH.strip_suffix(b"+word 3\n").unwrap().to_vec();
        let shorter = String::from_utf8(shorter).unwrap().replace("+1,3", "+1,2");
        crate::demo::PATCH.set(Some(shorter.into_bytes()));
        shell.update_in(&mut window, |shell, window, cx| shell.refresh(window, cx));
        window.run_until_parked();
        assert_eq!(current(&shell, &mut window), (2, 0));
        crate::demo::PATCH.set(None);
    }
}
