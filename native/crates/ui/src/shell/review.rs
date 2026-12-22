mod view;

use super::*;
use desktop_core::{
    ConflictSide, DiffError, DiffQuery, DiffReview,
    diff::{Highlights, Kind, LineId, Row},
};
use gpui::{ScrollStrategy, UniformListScrollHandle};
use std::{collections::BTreeSet, ops::RangeInclusive};

#[derive(Clone, Copy)]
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

#[derive(Default)]
pub(super) struct ReviewState {
    pub query: Option<DiffQuery>,
    result: Option<Result<Arc<DiffReview>, DiffError>>,
    pending: Option<(Task<()>, CancelToken)>,
    stale: bool,
    expanded_limit: bool,
    options: [ViewOptions; 2],
    rows: Arc<[Row]>,
    highlights: Arc<Highlights>,
    max_columns: usize,
    included: BTreeSet<LineId>,
    include_anchor: Option<LineId>,
    /// A drag across the line gutter: where it started, whether it includes, and the
    /// inclusion before it began.
    line_drag: Option<(LineId, bool, BTreeSet<LineId>)>,
    text_rows: Option<RangeInclusive<usize>>,
    text_anchor: Option<usize>,
    matches: Vec<usize>,
    current_match: usize,
    scroll: UniformListScrollHandle,
    notice: Option<&'static str>,
    line_totals: (usize, usize),
    pub(super) options_open: bool,
    file_actions_open: bool,
    find_open: bool,
    /// Where Desktop's diff context menu was opened, while it is open.
    pub(super) menu_at: Option<gpui::Point<gpui::Pixels>>,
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
            lines: self.included.clone(),
        })
    }

    fn stop(&mut self) {
        if let Some((_, token)) = self.pending.take() {
            token.cancel();
        }
    }

    fn ready(&self) -> Option<&Arc<DiffReview>> {
        if self.stale {
            return None;
        }
        self.result.as_ref()?.as_ref().ok()
    }

    fn project(&mut self, mode: ViewOptions) {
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
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            self.text_anchor = Some(index);
            self.text_rows = Some(index..=index);
        } else {
            self.text_rows = None;
            self.text_anchor = None;
        }
        self.rows = rows.into();
        self.max_columns = self.ready().map_or(0, |review| {
            self.rows
                .iter()
                .flat_map(row_ids)
                .filter_map(|id| review.document.line(id))
                .map(|line| review.document.content(line).len())
                .max()
                .unwrap_or(0)
                .min(4096)
        });
    }
}

impl Shell {
    pub(super) fn show_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_none()
            && self
                .review
                .ready()
                .is_some_and(|review| review.images.is_none())
            && !self.review.rows.is_empty()
        {
            self.review.find_open = true;
            window.focus(&self.review_find.focus_handle(cx), cx);
            cx.notify();
        }
    }

    pub(super) fn close_diff_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review.find_open {
            self.review.find_open = false;
            self.review_find
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.update_review_search(cx);
            window.focus(&self.root_focus, cx);
            cx.notify();
        }
    }

    pub(super) fn clear_review(&mut self) {
        self.review.stop();
        self.review = ReviewState {
            options: self.review.options,
            images: self.review.images.without_sources(),
            ..Default::default()
        };
    }

    pub(super) fn invalidate_worktree_review(&mut self) {
        if matches!(
            self.review.query,
            Some(DiffQuery::Worktree { .. } | DiffQuery::Staged { .. })
        ) {
            self.review.stop();
            self.review.stale = true;
        }
    }

    pub(super) fn sync_worktree_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != Tab::Changes || self.quitting {
            return;
        }
        let Some(inspection) = self.inspection() else {
            self.clear_review();
            return;
        };
        let previous = self.review.query.as_ref().and_then(|query| match query {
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
            .filter(|change| Some(&change.path) == selected);
        let change = previous
            .and_then(|(old, _)| available.clone().find(|change| change.kind == old.kind))
            .or_else(|| available.next());
        let Some(change) = change else {
            self.clear_review();
            return;
        };
        let conflict = previous
            .filter(|(old, _)| old.path == change.path)
            .map_or(ConflictSide::default(), |(_, side)| side);
        let query = if change.is_staged()
            && change.kind != desktop_core::ChangeKind::Conflicted
            && matches!(&self.review.query, Some(DiffQuery::Staged { change: old, .. }) if change.path == old.path)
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
        let service = self
            .services
            .repositories
            .as_ref()
            .map(|access| Arc::clone(&access.service));
        let (Some(registration), Some(service)) = (registration, service) else {
            return;
        };
        let repository = registration.id;
        let same = self.review.query.as_ref() == Some(&query);
        if !same {
            self.clear_review();
            self.review_find
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.review.stop();
        self.review.stale = true;
        self.review.query = Some(query.clone());
        let expanded_limit = self.review.expanded_limit;
        let cancel = CancelToken::default();
        let token = cancel.clone();
        let worker_query = query.clone();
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
            (result, images, Arc::new(highlights))
        });
        let token = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let (result, images, highlights) = worker.await;
            let result = result.map(Arc::new);
            if token.is_cancelled() { return; }
            let _ = weak.update_in(cx, |shell, window, cx| {
                if shell.active != Some(repository) || shell.review.query.as_ref() != Some(&query) { return; }
                let unchanged = matches!((&shell.review.result, &result), (Some(Ok(a)), Ok(b))
                    if a.document.raw() == b.document.raw() && a.selection_unavailable == b.selection_unavailable
                        && a.images == b.images);
                if !unchanged {
                    shell.review.line_totals = result.as_ref().map_or((0, 0), |review| {
                        review.document.files.iter()
                            .flat_map(|file| &file.hunks)
                            .flat_map(|hunk| &hunk.lines)
                            .fold((0, 0), |(added, removed), line| match line.kind {
                                Kind::Added => (added + 1, removed),
                                Kind::Removed => (added, removed + 1),
                                Kind::Context => (added, removed),
                            })
                    });
                    shell.review.highlights = highlights;
                    shell.review.notice = (!shell.review.included.is_empty()).then_some("The diff changed. Review line inclusion again.");
                    shell.review.included.clear();
                    shell.review.include_anchor = None;
                    shell.review.text_rows = None;
                    shell.review.text_anchor = None;
                }
                shell.review.result = Some(result);
                shell.review.stale = false;
                shell.review.pending.take();
                if !unchanged {
                    shell.review.images.set_sources(images);
                    shell.compose_review_image(shell.review.images.amount, window, cx);
                }
                shell.refresh_review_options(cx);
            });
        });
        self.review.pending = Some((task, cancel));
        cx.notify();
    }

    pub(super) fn update_review_search(&mut self, cx: &mut Context<Self>) {
        let query = self.review_find.read(cx).value().to_lowercase();
        self.review.matches = self
            .review
            .ready()
            .filter(|_| !query.is_empty())
            .map_or_else(Vec::new, |review| {
                self.review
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
        self.review.current_match = 0;
        if let Some(&index) = self.review.matches.first() {
            self.review
                .scroll
                .scroll_to_item(index, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn whitespace_key(&self) -> Key {
        if self.tab == Tab::Changes {
            Key::ChangesWhitespace
        } else {
            Key::HistoryWhitespace
        }
    }

    fn review_options(&self) -> ViewOptions {
        let mut mode = self.review.options[usize::from(self.tab == Tab::History)];
        mode.hide_whitespace = matches!(
            self.settings.value(self.whitespace_key()),
            Value::Toggle(true)
        );
        mode.show_marks = matches!(self.settings.value(Key::DiffMarks), Value::Toggle(true));
        if let Value::TabSize(size) = self.settings.value(Key::TabSize) {
            mode.tab_width = usize::from(size);
        }
        mode
    }

    pub(super) fn refresh_review_options(&mut self, cx: &mut Context<Self>) {
        self.review.project(self.review_options());
        self.update_review_search(cx);
    }

    fn review_option(&mut self, option: ReviewOption, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || self.review.ready().is_none() {
            return;
        }
        let index = usize::from(self.tab == Tab::History);
        let mode = self.review_options();
        match option {
            ReviewOption::Layout => self.review.options[index].split = !mode.split,
            ReviewOption::Context => self.review.options[index].expand = !mode.expand,
            ReviewOption::Whitespace => {
                self.settings
                    .set(self.whitespace_key(), Value::Toggle(!mode.hide_whitespace));
                self.queue_save(window, cx);
            }
            ReviewOption::TabWidth => {
                let width = match mode.tab_width {
                    2 => 4,
                    4 => 8,
                    _ => 2,
                };
                self.settings.set(Key::TabSize, Value::TabSize(width));
                self.queue_save(window, cx);
            }
        }
        self.refresh_review_options(cx);
    }

    fn move_review_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.review.matches.len();
        if count == 0 {
            return;
        }
        let step = if forward { 1 } else { count - 1 };
        self.review.current_match = (self.review.current_match + step) % count;
        self.review.scroll.scroll_to_item(
            self.review.matches[self.review.current_match],
            ScrollStrategy::Nearest,
        );
        cx.notify();
    }

    fn include_line(&mut self, id: LineId, extend: bool, cx: &mut Context<Self>) {
        let Some(review) = self
            .review
            .ready()
            .filter(|review| review.selection_unavailable.is_none())
            .cloned()
        else {
            return;
        };
        let include = !self.review.included.contains(&id);
        let first = self.review.include_anchor.filter(|_| extend).unwrap_or(id);
        let range = first.min(id)..=first.max(id);
        for id in review
            .document
            .changed_lines()
            .filter(|id| range.contains(id))
        {
            if include {
                self.review.included.insert(id);
            } else {
                self.review.included.remove(&id);
            }
        }
        self.review.include_anchor = Some(id);
        cx.notify();
    }

    /// Desktop's gutter press: flips the pressed line (or the range from the anchor with
    /// Shift) and starts a drag that gives every line passed the same state.
    pub(super) fn start_line_drag(&mut self, id: LineId, extend: bool, cx: &mut Context<Self>) {
        if self
            .review
            .ready()
            .is_none_or(|review| review.selection_unavailable.is_some())
        {
            return;
        }
        let include = !self.review.included.contains(&id);
        let anchor = self.review.include_anchor.filter(|_| extend).unwrap_or(id);
        self.review.line_drag = Some((anchor, include, self.review.included.clone()));
        self.apply_line_drag(id, cx);
    }

    pub(super) fn extend_line_drag(&mut self, id: LineId, cx: &mut Context<Self>) {
        if self.review.line_drag.is_some() {
            self.apply_line_drag(id, cx);
        }
    }

    pub(super) fn end_line_drag(&mut self) {
        self.review.line_drag = None;
    }

    fn apply_line_drag(&mut self, id: LineId, cx: &mut Context<Self>) {
        let (Some(review), Some((anchor, include, before))) =
            (self.review.ready().cloned(), self.review.line_drag.clone())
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
        if included != self.review.included {
            self.review.included = included;
            cx.notify();
        }
        self.review.include_anchor = Some(anchor);
    }

    fn include_hunk(&mut self, file: usize, hunk: usize, cx: &mut Context<Self>) {
        let Some(review) = self
            .review
            .ready()
            .filter(|review| review.selection_unavailable.is_none())
            .cloned()
        else {
            return;
        };
        let ids: Vec<_> = review
            .document
            .changed_lines()
            .filter(|id| id.file == file && id.hunk == hunk)
            .collect();
        if ids.iter().all(|id| self.review.included.contains(id)) {
            for id in ids {
                self.review.included.remove(&id);
            }
        } else {
            self.review.included.extend(ids);
        }
        cx.notify();
    }

    fn select_review_text(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        let anchor = self.review.text_anchor.filter(|_| extend).unwrap_or(index);
        self.review.text_anchor = Some(anchor);
        self.review.text_rows = Some(anchor.min(index)..=anchor.max(index));
        self.review
            .scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn copy_review_text(&mut self, cx: &mut Context<Self>) {
        let Some(review) = self.review.ready() else {
            return;
        };
        let Some(range) = &self.review.text_rows else {
            return;
        };
        let mut copy = Vec::new();
        for row in &self.review.rows[range.clone()] {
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
            self.review.notice = Some("The selected lines cannot be copied as Unicode text.");
        }
        cx.notify();
    }

    fn copy_selected_patch(&mut self, reverse: bool, cx: &mut Context<Self>) {
        let Some(review) = self
            .review
            .ready()
            .filter(|review| review.selection_unavailable.is_none())
        else {
            return;
        };
        match review.document.selected_patch(&self.review.included) {
            Ok(Some(patch)) => {
                if let Ok(copy) = String::from_utf8(if reverse {
                    patch.reverse
                } else {
                    patch.forward
                }) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy));
                    self.review.notice = None;
                } else {
                    self.review.notice =
                        Some("The patch contains bytes that cannot be copied as Unicode text.");
                }
            }
            Ok(None) => (),
            Err(_) => {
                self.review.notice = Some(
                    "This selection cannot form a complete patch. Include the full change at the end of the file.",
                )
            }
        }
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
