//! History: the commit list, its selection and paging, the branch comparison, the selected
//! commits' changed files and the commit details, as its own entity.
//!
//! Shell passes a [`HistoryContext`] each frame and handles [`HistoryEvent`]s for what it owns:
//! notices, refreshes, the row menu, dialogs and Git actions. The commit details render
//! through [`CommitDetails`] so Shell can place them beside its sidebar.

use super::inspection::{
    RowMenuTarget, attribution, avatar_stack, avatar_users, navigation_row, noreply_user,
    wants_row_menu,
};
use super::review::DiffView;
use super::*;
use crate::controls::status;
use desktop_core::{
    BranchComparison, Commit, ComparisonRange, ComparisonSide, DiffQuery, GitPath, HistoryCursor,
    HistoryPage, HistoryReadError, Inspection,
};
use gpui::{
    EventEmitter, KeyDownEvent, Modifiers, Point, ScrollStrategy, UniformListScrollHandle,
    WeakEntity,
};
use std::collections::BTreeSet;

const MAX_SELECTED_COMMITS: usize = 500;

#[derive(Clone)]
struct DraggedCommits {
    repository: RepositoryId,
    tip: ObjectId,
    commits: Vec<ObjectId>,
    parent: Option<ObjectId>,
    colors: Palette,
}

impl Render for DraggedCommits {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::controls::drag_label(
            if self.commits.len() == 1 {
                format!("Commit {}", self.commits[0].short())
            } else {
                format!("{} commits", self.commits.len())
            },
            self.colors,
            cx,
        )
    }
}

/// The commits read so far: Git's pages as they arrived. Cloning it, as each frame's list
/// does, and adding a page share the loaded commits instead of copying them.
#[derive(Clone)]
pub(super) struct LoadedHistory {
    first: HistoryPage,
    more: Arc<Vec<Arc<HistoryPage>>>,
}

impl LoadedHistory {
    fn new(first: HistoryPage) -> Self {
        Self {
            first,
            more: Arc::default(),
        }
    }

    fn last(&self) -> &HistoryPage {
        self.more.last().map_or(&self.first, |page| page)
    }

    /// Where the first commit is in the whole history.
    pub(super) fn offset(&self) -> usize {
        self.first.offset
    }

    fn end(&self) -> usize {
        self.last().offset + self.last().commits.len()
    }

    fn len(&self) -> usize {
        self.end() - self.offset()
    }

    fn next(&self) -> Option<&HistoryCursor> {
        self.last().next.as_ref()
    }

    /// Adds the page that follows; any other page starts over from it.
    fn push(&mut self, page: HistoryPage) {
        if page.offset == self.end() {
            Arc::make_mut(&mut self.more).push(Arc::new(page));
        } else {
            *self = Self::new(page);
        }
    }

    /// The page holding a row, and the row's place in it.
    fn page(&self, row: usize) -> Option<(&HistoryPage, usize)> {
        if row < self.first.commits.len() {
            return Some((&self.first, row));
        }
        let absolute = self.offset() + row;
        let index = self
            .more
            .partition_point(|page| page.offset <= absolute)
            .checked_sub(1)?;
        let page = self.more[index].as_ref();
        let row = absolute - page.offset;
        (row < page.commits.len()).then_some((page, row))
    }

    fn get(&self, row: usize) -> Option<&Commit> {
        self.page(row).map(|(page, row)| &page.commits[row])
    }

    /// The commit at a place in the whole history.
    fn at(&self, absolute: usize) -> Option<&Commit> {
        self.get(absolute.checked_sub(self.offset())?)
    }

    fn pages(&self) -> impl Iterator<Item = &HistoryPage> {
        std::iter::once(&self.first).chain(self.more.iter().map(Arc::as_ref))
    }

    pub(super) fn commits(&self) -> impl Iterator<Item = &Commit> {
        self.pages().flat_map(|page| page.commits.iter())
    }

    /// The row's commit is on no remote branch.
    fn row_is_local(&self, row: usize) -> bool {
        self.page(row)
            .is_some_and(|(page, row)| page.local_only.contains(&page.commits[row].id))
    }

    pub(super) fn is_local(&self, id: &ObjectId) -> bool {
        self.pages().any(|page| page.local_only.contains(id))
    }
}

/// How many rows have had their authors' avatars asked for, and what that depended on.
struct AvatarScan {
    commits: Arc<[Commit]>,
    emails: bool,
    repository: Option<desktop_core::GitHubRepository>,
    rows: usize,
}

#[derive(Default)]
pub(super) struct HistoryNavigation {
    page: Option<LoadedHistory>,
    avatar_scan: Option<AvatarScan>,
    error: Option<String>,
    task: Option<(Task<()>, CancelToken)>,
    selection: CommitSelection,
    show_metadata: bool,
    author_avatar: Option<(ObjectId, Arc<gpui::RenderImage>)>,
    avatar_read: Option<CancelToken>,
    /// Commit-list avatars by their address (see [`avatar_source`]); `None` while loading
    /// or when unavailable.
    pub(super) avatars: Arc<HashMap<String, Option<Arc<gpui::RenderImage>>>>,
    avatar_batch: Option<CancelToken>,
}

#[derive(Clone, Default)]
struct CommitSelection {
    rows: BTreeSet<usize>,
    anchor: Option<usize>,
    cursor: Option<usize>,
}

impl CommitSelection {
    fn select(&mut self, row: usize, extend: bool, toggle: bool) -> bool {
        if extend && let Some(anchor) = self.anchor {
            if anchor.abs_diff(row) >= MAX_SELECTED_COMMITS {
                return false;
            }
            self.rows = (anchor.min(row)..=anchor.max(row)).collect();
            self.cursor = Some(row);
            return true;
        }
        if toggle && self.rows.len() >= MAX_SELECTED_COMMITS && !self.rows.contains(&row) {
            return false;
        }
        if !toggle {
            self.rows.clear();
        }
        if !self.rows.remove(&row) {
            self.rows.insert(row);
        }
        self.anchor = Some(row);
        self.cursor = Some(row);
        true
    }

    fn contiguous(&self) -> bool {
        self.rows
            .first()
            .zip(self.rows.last())
            .is_some_and(|(first, last)| last - first + 1 == self.rows.len())
    }
}

pub(super) struct Comparison {
    pub range: ComparisonRange,
    pub side: ComparisonSide,
    pub result: Option<BranchComparison>,
    error: Option<String>,
    task: Option<(Task<()>, CancelToken)>,
}

/// The window's state that History reads, pushed by Shell every frame.
#[derive(Clone)]
pub(super) struct HistoryContext {
    pub(super) tab: Tab,
    /// The main surfaces accept input.
    pub(super) active: bool,
    /// Rows may be selected and pages read: no dialog, folder picker or quit. Unlike
    /// `active`, a running write does not stop this.
    pub(super) selectable: bool,
    pub(super) quitting: bool,
    pub(super) overlay_open: bool,
    /// History's own commands (clear or switch the comparison) may run.
    pub(super) history_enabled: bool,
    /// The branch picker may open.
    pub(super) branches_enabled: bool,
    /// Retry (the Refresh command) may run.
    pub(super) refresh_enabled: bool,
    pub(super) repository: Option<RepositoryId>,
    pub(super) inspection: Option<Arc<Inspection>>,
    pub(super) registration: Option<Registration>,
    pub(super) service: Option<Arc<dyn desktop_core::RepositoryReads>>,
    pub(super) github: Option<Arc<dyn desktop_core::GitHubService>>,
    /// The repository on GitHub, when its preferred remote is there.
    pub(super) github_repository: Option<desktop_core::GitHubRepository>,
    /// Whether that has been found out yet.
    pub(super) github_repository_known: bool,
    /// Authors' pictures may be looked up on GitHub by email address.
    pub(super) author_avatars: bool,
    pub(super) colors: Palette,
    pub(super) date_style: Option<crate::time::DateStyle>,
    /// The sidebar's width, where keyboard-opened menus appear.
    pub(super) sidebar: f32,
    /// The width chosen for the changed files beside the diff.
    pub(super) commit_files: i32,
    /// The next commit's author, whose avatar the commit form shows.
    pub(super) author_email: Option<String>,
    pub(super) current_branch: String,
}

/// What History asks Shell to do.
pub(super) enum HistoryEvent {
    Notice(Option<SharedString>),
    Refresh,
    /// Run the Refresh command, as History's retry button does.
    Retry,
    RowMenu(RowMenuTarget, Point<Pixels>),
    CherryPick {
        commits: Vec<ObjectId>,
        base: Option<ObjectId>,
    },
    Edit(desktop_core::HistoryEdit),
    ToolsAtCommit(ObjectId),
    Detach(ObjectId),
    /// Open the branch picker for a comparison.
    ChooseBranch,
    /// Merge the compared branch into the current one.
    Merge,
}

pub(super) struct HistoryLists {
    pub(super) commits: FocusHandle,
    pub(super) files: FocusHandle,
    commit_scroll: UniformListScrollHandle,
    file_scroll: UniformListScrollHandle,
}

type TagsByCommit = (Arc<Inspection>, Arc<HashMap<ObjectId, Vec<String>>>);

pub(super) struct HistoryView {
    history: HistoryNavigation,
    pub(super) comparison: Option<Comparison>,
    commit_paths: Option<Result<Vec<Change>, String>>,
    /// Lines the selected commits add and delete, Desktop's `+N −N` by the byline.
    commit_lines: Option<(u64, u64)>,
    commit_task: Option<(Task<()>, CancelToken)>,
    /// The pointer x and width when a drag of the file-list splitter began.
    commit_files_drag: Option<(f32, f32)>,
    pub(super) lists: HistoryLists,
    /// The tags by commit, and the inspection they are from.
    tags: std::cell::RefCell<Option<TagsByCommit>>,
    diff: Entity<DiffView>,
    details: Entity<CommitDetails>,
    pub(super) context: HistoryContext,
}

impl EventEmitter<HistoryEvent> for HistoryView {}

/// The selected commits' details and files beside the diff. Renders through History.
pub(super) struct CommitDetails {
    history: WeakEntity<HistoryView>,
}

impl Render for CommitDetails {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.history
            .update(cx, |history, cx| history.details_view(window, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sidebar_view(cx)
    }
}

impl HistoryView {
    pub(super) fn new(diff: Entity<DiffView>, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        Self {
            history: HistoryNavigation::default(),
            comparison: None,
            commit_paths: None,
            commit_lines: None,
            commit_task: None,
            commit_files_drag: None,
            lists: HistoryLists {
                commits: cx.focus_handle(),
                files: cx.focus_handle(),
                commit_scroll: UniformListScrollHandle::new(),
                file_scroll: UniformListScrollHandle::new(),
            },
            tags: std::cell::RefCell::default(),
            diff,
            details: cx.new(|_| CommitDetails { history: weak }),
            context: HistoryContext {
                tab: Tab::Changes,
                active: false,
                selectable: false,
                quitting: false,
                overlay_open: false,
                history_enabled: false,
                branches_enabled: false,
                refresh_enabled: false,
                repository: None,
                inspection: None,
                registration: None,
                service: None,
                github: None,
                github_repository: None,
                github_repository_known: false,
                author_avatars: false,
                colors: Palette::new(false, false),
                date_style: None,
                sidebar: 0.,
                commit_files: 0,
                author_email: None,
                current_branch: String::new(),
            },
        }
    }

    pub(super) fn details(&self) -> gpui::AnyElement {
        self.details.clone().into_any_element()
    }

    fn inspection(&self) -> Option<&Arc<Inspection>> {
        self.context.inspection.as_ref()
    }

    fn navigable(&self) -> bool {
        self.context.tab == Tab::History && self.context.active
    }

    fn date_style(&self) -> Option<crate::time::DateStyle> {
        self.context.date_style
    }

    /// The picture of the next commit's author, once read.
    pub(super) fn own_avatar(&self) -> Option<Arc<gpui::RenderImage>> {
        let (_, url) = self.own_avatar_source()?;
        self.history.avatars.get(&url).cloned().flatten()
    }

    /// Waits for the remotes to be read: until then an Enterprise repository looks like one
    /// that is not on GitHub, and its author's address must not go to GitHub.com.
    fn own_avatar_source(&self) -> Option<(String, String)> {
        if !self.context.github_repository_known {
            return None;
        }
        own_avatar_source(
            self.context.author_email.as_deref()?,
            self.context.author_avatars,
            self.context.github_repository.as_ref(),
        )
    }

    /// Where the picture for `email` is read, under this repository and preference.
    fn avatar_source(&self, email: &str) -> Option<(String, String)> {
        avatar_source(
            email,
            self.context.author_avatars,
            self.context.github_repository.as_ref(),
        )
    }

    /// The selected commit has no changed files.
    pub(super) fn empty_commit(&self) -> bool {
        matches!(&self.commit_paths, Some(Ok(paths)) if paths.is_empty())
    }

    /// The selected commits on the current page, newest first.
    pub(super) fn selected_commits(&self) -> Vec<Commit> {
        let Some(page) = self.current_history() else {
            return Vec::new();
        };
        self.history
            .selection
            .rows
            .iter()
            .filter_map(|row| page.at(*row).cloned())
            .collect()
    }

    fn review_query(&self, cx: &App) -> Option<DiffQuery> {
        self.diff.read(cx).state.query.clone()
    }

    fn review_view(&self) -> gpui::AnyElement {
        self.diff.clone().into_any_element()
    }

    /// Clears History's diff; the Changes diff is not History's to clear.
    fn clear_review(&mut self, cx: &mut Context<Self>) {
        if self.context.tab == Tab::History {
            self.diff.update(cx, |diff, cx| {
                diff.clear();
                cx.notify();
            });
        }
    }

    fn open_review(&mut self, query: DiffQuery, window: &mut Window, cx: &mut Context<Self>) {
        if self.context.quitting || self.context.overlay_open {
            return;
        }
        let (Some(registration), Some(service)) = (
            self.context.registration.clone(),
            self.context.service.clone(),
        ) else {
            return;
        };
        self.diff.update(cx, |diff, cx| {
            diff.open(query, registration, service, window, cx)
        });
        cx.notify();
    }

    /// The width a drag of the file-list splitter gives the list.
    pub(super) fn drag_files(
        &mut self,
        x: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<i32> {
        let (start, width) = self.commit_files_drag?;
        cx.notify();
        desktop_core::commit_files_width(
            (width + x - start).round() as i32,
            self.details_room(window),
        )
    }

    /// Returns whether the splitter was being dragged.
    pub(super) fn end_files_drag(&mut self) -> bool {
        self.commit_files_drag.take().is_some()
    }

    /// The width beside the sidebar, for the changed files and the diff.
    fn details_room(&self, window: &Window) -> i32 {
        super::window_width(window) - self.context.sidebar as i32
    }

    /// Selects the newest commit when nothing is selected, as Desktop does on opening History.
    /// Returns whether it selected one.
    pub(super) fn select_default(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.history.selection.rows.is_empty() {
            return false;
        }
        let Some(id) = self
            .current_history()
            .filter(|page| page.offset() == 0)
            .and_then(|page| page.get(0).map(|commit| commit.id.clone()))
        else {
            return false;
        };
        self.select_commit(0, &id, Modifiers::default(), window, cx);
        true
    }

    /// Shows one commit from outside the loaded pages, or none.
    fn show_commit(
        &mut self,
        commit: Option<&Commit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset_history(cx);
        if let Some(commit) = commit {
            self.history.page = Some(LoadedHistory::new(HistoryPage {
                commits: [commit.clone()].into(),
                ..HistoryPage::default()
            }));
            self.select_commit(0, &commit.id, Modifiers::default(), window, cx);
        }
        cx.notify();
    }

    fn sidebar_view(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let colors = self.context.colors;
        let active = self.context.active;
        let error = self
            .inspection()
            .and_then(|inspection| inspection.history_error.clone())
            .filter(|_| self.comparison.is_none());
        let list = match self.current_history().filter(|_| error.is_none()) {
            Some(page) => self.list_view(&page, active, colors, cx),
            None => div().into_any_element(),
        };
        // Desktop pads the compare form; the commit list runs edge to edge.
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p(px(5.))
                    .border_b_1()
                    .border_color(colors.border)
                    .child(self.comparison_controls(active, colors, cx))
                    .when_some(error, |panel, error| {
                        panel
                            .child(status("history-unavailable", error, true, colors))
                            .child(button(
                                "retry-history",
                                "Retry history",
                                self.context.refresh_enabled,
                                colors,
                                cx.listener(|_, _, _, cx| cx.emit(HistoryEvent::Retry)),
                            ))
                    }),
            )
            .child(list)
            .into_any_element()
    }

    fn details_view(&mut self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let colors = self.context.colors;
        let active = self.context.active;
        let unavailable = self
            .inspection()
            .is_some_and(|inspection| inspection.history_error.is_some())
            && self.comparison.is_none();
        match self.current_history().filter(|_| !unavailable) {
            Some(page) => self.commit_view(&page, active, colors, window, cx),
            None => div().into_any_element(),
        }
    }

    fn valid_history_drop(&self, dragged: &DraggedCommits, editing: bool) -> bool {
        self.navigable()
            && self.context.repository == Some(dragged.repository)
            && self.inspection().is_some_and(|inspection| {
                inspection.operation.is_none()
                    && inspection.status.head.as_ref() == Some(&dragged.tip)
                    && inspection.status.branch.is_some()
                    && inspection.status.changes.is_empty()
                    && (!editing || self.comparison.is_none())
            })
    }

    pub(super) fn restore_history_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context.tab == Tab::History
            && self.history.selection.rows.len() == 1
            && self.review_query(cx).is_none()
            && let Some(path) = self
                .commit_paths
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .and_then(|paths| paths.first())
                .map(|change| change.path.clone())
        {
            self.open_commit_path(path, window, cx);
        }
    }

    fn show_commit_menu(
        &mut self,
        row: usize,
        id: &ObjectId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.navigable() {
            return;
        }
        let Some(page) = self.current_history() else {
            return;
        };
        if page.get(row).is_none_or(|commit| &commit.id != id) {
            return;
        }
        let absolute = page.offset() + row;
        if self.history.selection.rows.contains(&absolute) {
            self.history.selection.cursor = Some(absolute);
        } else {
            self.select_commit(row, id, Modifiers::default(), window, cx);
        }
        window.focus(&self.lists.commits, cx);
        cx.emit(HistoryEvent::RowMenu(RowMenuTarget::Commits, position));
    }

    fn commits_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.navigable() || !self.lists.commits.is_focused(window) {
            return;
        }
        let Some(page) = self.current_history() else {
            return;
        };
        let count = page.len();
        let current = self
            .history
            .selection
            .cursor
            .and_then(|row| row.checked_sub(page.offset()))
            .filter(|row| *row < count);
        let key = &event.keystroke;
        if wants_row_menu(event) {
            let row = current.unwrap_or(0);
            if let Some(commit) = page.get(row) {
                let id = commit.id.clone();
                self.show_commit_menu(row, &id, point(px(18.), px(145.)), window, cx);
            }
        } else if matches!(key.key.as_str(), "enter" | "space")
            && let row = current.unwrap_or(0)
            && let Some(commit) = page.get(row)
        {
            let id = commit.id.clone();
            self.select_commit(row, &id, key.modifiers, window, cx);
            self.lists
                .commit_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        } else if let Some(row) = navigation_row(key.key.as_str(), current, count).or_else(|| {
            const SCREEN: usize = 10;
            match key.key.as_str() {
                "pagedown" if count > 0 => {
                    Some(current.map_or(0, |row| (row + SCREEN).min(count - 1)))
                }
                "pageup" if count > 0 => Some(current.map_or(0, |row| row.saturating_sub(SCREEN))),
                _ => None,
            }
        }) {
            if !key.modifiers.shift && (key.modifiers.control || key.modifiers.platform) {
                self.history.selection.cursor = Some(page.offset() + row);
                cx.notify();
            } else if let Some(commit) = page.get(row) {
                let id = commit.id.clone();
                self.select_commit(row, &id, key.modifiers, window, cx);
            }
            self.lists
                .commit_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn history_files_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.navigable() || !self.lists.files.is_focused(window) {
            return;
        }
        let Some(Ok(paths)) = &self.commit_paths else {
            return;
        };
        let count = paths.len();
        let shown = self.review_query(cx);
        let current = shown
            .as_ref()
            .and_then(|query| paths.iter().position(|change| &change.path == query.path()));
        if wants_row_menu(event) {
            if let Some(change) = paths.get(current.unwrap_or(0)) {
                let path = change.path.clone();
                cx.emit(HistoryEvent::RowMenu(
                    RowMenuTarget::HistoryFile(path),
                    point(px(self.context.sidebar + 12.), px(190.)),
                ));
            }
        } else if !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
            && let Some(row) =
                navigation_row(event.keystroke.key.as_str(), current, count).or_else(|| {
                    (event.keystroke.key == "enter" && count > 0).then_some(current.unwrap_or(0))
                })
        {
            let path = paths[row].path.clone();
            self.open_commit_path(path, window, cx);
            self.lists
                .file_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn commit_file_rows(
        &self,
        range: std::ops::Range<usize>,
        active: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some(Ok(paths)) = &self.commit_paths else {
            return Vec::new();
        };
        let colors = self.context.colors;
        let files_focused = self.lists.files.contains_focused(window, cx);
        let reviewed_query = self.review_query(cx);
        let reviewed_path = reviewed_query.as_ref().map(DiffQuery::path);
        range
            .filter_map(|index| Some((index, paths.get(index)?)))
            .map(|(index, change)| {
                let path = change.path.to_string();
                let label = format!("{} · {}", change.description(), path);
                let active_path = reviewed_path == Some(&change.path);
                let review_path = change.path.clone();
                let menu_path = change.path.clone();
                // Desktop's committed-file row: path and status icon, selected
                // in blue while the list has focus. Copy and compare live in
                // the row's context menu.
                let selected_focused = active_path && files_focused;
                let row_colors = if selected_focused {
                    colors.on_active_row()
                } else {
                    colors
                };
                crate::controls::row_frame(
                    ("review-history-path", index),
                    label,
                    active,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        window.focus(&this.lists.files, cx);
                        this.open_commit_path(review_path.clone(), window, cx);
                    }),
                )
                .tab_stop(false)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        if active && this.navigable() {
                            window.focus(&this.lists.files, cx);
                            this.open_commit_path(menu_path.clone(), window, cx);
                            cx.emit(HistoryEvent::RowMenu(
                                RowMenuTarget::HistoryFile(menu_path.clone()),
                                event.position,
                            ));
                        }
                    }),
                )
                .role(Role::ListItem)
                .aria_selected(active_path)
                .w_full()
                .min_w_0()
                .flex_none()
                .h(px(crate::controls::metrics::LIST_ROW_HEIGHT))
                .px(px(10.))
                .py_0()
                .gap(px(8.))
                .rounded_none()
                .border_0()
                .bg(if selected_focused {
                    colors.button
                } else if active_path {
                    colors.selected
                } else {
                    gpui::transparent_black()
                })
                .text_color(row_colors.text)
                .when(!active_path, |row| {
                    row.hover(|style| style.bg(colors.hover))
                })
                .child(
                    crate::controls::path_label(&path, row_colors)
                        .flex_1()
                        .min_w_0(),
                )
                .child(crate::controls::change_status_icon(change, row_colors))
                .into_any_element()
            })
            .collect()
    }

    pub(super) fn cancel_commit_details(&mut self, cx: &mut Context<Self>) {
        self.history.selection = CommitSelection::default();
        self.history.show_metadata = false;
        self.cancel_commit_paths(cx);
    }

    fn cancel_commit_paths(&mut self, cx: &mut Context<Self>) {
        if self.context.tab == Tab::History {
            self.clear_review(cx);
        }
        if let Some((_, cancel)) = self.commit_task.take() {
            cancel.cancel();
        }
        self.commit_paths = None;
        self.commit_lines = None;
        if let Some(token) = self.history.avatar_read.take() {
            token.cancel();
        }
        self.history.author_avatar = None;
    }

    pub(super) fn open_commit_path(
        &mut self,
        path: GitPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.context.tab != Tab::History || !self.context.selectable {
            return;
        }
        if !self.commit_paths.as_ref().is_some_and(|result| {
            result
                .as_ref()
                .is_ok_and(|paths| paths.iter().any(|change| change.path == path))
        }) {
            return;
        }
        let Some(page) = self.current_history() else {
            return;
        };
        let commits: Vec<_> = self
            .history
            .selection
            .rows
            .iter()
            .filter_map(|row| page.at(*row))
            .collect();
        let query = match commits.as_slice() {
            [commit] => DiffQuery::Commit {
                id: commit.id.clone(),
                first_parent: commit.parents.first().cloned(),
                path,
            },
            [tip, .., oldest]
                if commits
                    .windows(2)
                    .all(|pair| pair[0].parents.first() == Some(&pair[1].id)) =>
            {
                DiffQuery::Revisions {
                    base: oldest.parents.first().cloned(),
                    tip: tip.id.clone(),
                    path,
                }
            }
            _ => {
                cx.emit(HistoryEvent::Notice(Some(
                    "Select one commit or a consecutive first-parent range to review a file diff."
                        .into(),
                )));
                cx.notify();
                return;
            }
        };
        self.open_review(query, window, cx);
    }

    pub(super) fn reset_history(&mut self, cx: &mut Context<Self>) {
        if let Some((_, cancel)) = self.history.task.take() {
            cancel.cancel();
        }
        if let Some(batch) = self.history.avatar_batch.take() {
            batch.cancel();
        }
        // Avatars outlive the page they were read for; unfinished reads are retried.
        let mut avatars = std::mem::take(&mut self.history.avatars);
        Arc::make_mut(&mut avatars).retain(|_, image| image.is_some());
        self.history = HistoryNavigation {
            avatars,
            ..HistoryNavigation::default()
        };
        self.cancel_commit_details(cx);
        if self.context.tab == Tab::History {
            self.clear_review(cx);
        }
    }

    /// Reads the avatars of the visible page's authors, as Desktop's commit list shows them.
    pub(super) fn request_history_avatars(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        const BATCH: usize = 24;
        if self.history.avatar_batch.is_some() {
            return;
        }
        let Some(service) = self.context.github.clone() else {
            return;
        };
        let author = self.own_avatar_source();
        let history = if self.context.tab == Tab::History {
            self.current_history()
        } else {
            None
        };
        // Every frame asks, so rows already looked at are passed over.
        let emails = self.context.author_avatars;
        let repository = &self.context.github_repository;
        let scanned = history.as_ref().map_or(0, |history| {
            self.history
                .avatar_scan
                .as_ref()
                .filter(|scan| {
                    Arc::ptr_eq(&scan.commits, &history.first.commits)
                        && scan.emails == emails
                        && &scan.repository == repository
                })
                .map_or(0, |scan| scan.rows)
        });
        let mut wanted: Vec<(String, String)> = Vec::new();
        let mut reached = scanned;
        let rows = history.as_ref().map_or(0, LoadedHistory::len);
        for (next, source) in
            author
                .map(|source| (scanned, source))
                .into_iter()
                .chain((scanned..rows).filter_map(|row| {
                    let commit = history.as_ref()?.get(row)?;
                    Some((row + 1, self.avatar_source(&commit.author_email)?))
                }))
        {
            reached = next;
            if !self.history.avatars.contains_key(&source.1)
                && !wanted.iter().any(|(_, url)| *url == source.1)
            {
                wanted.push(source);
                if wanted.len() == BATCH {
                    break;
                }
            }
        }
        // After a full batch the next call goes on from there.
        if wanted.len() < BATCH {
            reached = rows;
        }
        if let Some(history) = &history
            && scanned < reached
        {
            self.history.avatar_scan = Some(AvatarScan {
                commits: Arc::clone(&history.first.commits),
                emails,
                repository: repository.clone(),
                rows: reached,
            });
        }
        if wanted.is_empty() {
            return;
        }
        let avatars = Arc::make_mut(&mut self.history.avatars);
        for (_, url) in &wanted {
            avatars.insert(url.clone(), None);
        }
        let token = CancelToken::default();
        let read = token.clone();
        self.history.avatar_batch = Some(token.clone());
        let worker = cx.background_spawn(async move {
            wanted
                .into_iter()
                .map(|(origin, url)| {
                    if read.is_cancelled() {
                        return (url, None);
                    }
                    let image = service
                        .avatar(&origin, &url, &read)
                        .ok()
                        .and_then(super::image_review::decode_avatar);
                    (url, image)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |weak, cx| {
            let results = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if token.is_cancelled() {
                    return;
                }
                shell.history.avatar_batch = None;
                Arc::make_mut(&mut shell.history.avatars).extend(results);
                cx.notify();
            });
        })
        .detach();
    }

    fn first_history(&self) -> Option<&HistoryPage> {
        if let Some(comparison) = &self.comparison {
            return comparison
                .result
                .as_ref()
                .map(|result| &result.side(comparison.side).1);
        }
        self.inspection().map(|inspection| &inspection.history)
    }

    pub(super) fn current_history(&self) -> Option<LoadedHistory> {
        self.history
            .page
            .clone()
            .or_else(|| self.first_history().cloned().map(LoadedHistory::new))
    }

    /// Appends the next batch of commits, as Desktop's history list does near its end.
    fn load_more_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.context.selectable || self.history.task.is_some() {
            return;
        }
        let cursor = self.current_history().and_then(|page| page.next().cloned());
        let registration = self.context.registration.clone();
        let service = self.context.service.clone();
        let (Some(cursor), Some(registration), Some(service)) = (cursor, registration, service)
        else {
            return;
        };
        self.history.error = None;
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let worker_cursor = cursor.clone();
        let comparison = self
            .comparison
            .as_ref()
            .map(|context| (context.range.clone(), context.side));
        let worker = cx.background_spawn(async move {
            if let Some((range, side)) = comparison {
                service.comparison_page(&registration, &range, side, &worker_cursor, &worker_cancel)
            } else {
                service.history_page(&registration, &worker_cursor, &worker_cancel)
            }
        });
        let completion_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            if completion_cancel.is_cancelled() {
                return;
            }
            let _ = weak.update_in(cx, |shell, _, cx| {
                shell.history.task.take();
                match result {
                    Ok(page) => {
                        // Taken out so that a page is added in place.
                        let loaded = match shell.history.page.take() {
                            Some(loaded) => Some(loaded),
                            None => shell.first_history().cloned().map(LoadedHistory::new),
                        };
                        shell.history.page = Some(match loaded {
                            Some(mut loaded) => {
                                loaded.push(page);
                                loaded
                            }
                            None => LoadedHistory::new(page),
                        });
                        shell.discard_unavailable_selection(cx);
                    }
                    Err(HistoryReadError::Stale) => {
                        if shell.comparison.is_some() {
                            shell.invalidate_comparison(cx);
                        } else {
                            shell.reset_history(cx);
                            cx.emit(HistoryEvent::Notice(Some(
                                "History changed. Returning to the first page.".into(),
                            )));
                        }
                        cx.emit(HistoryEvent::Refresh);
                    }
                    Err(HistoryReadError::Failed(error)) => shell.history.error = Some(error),
                }
                cx.notify();
            });
        });
        self.history.task = Some((task, cancel));
        cx.notify();
    }

    fn discard_unavailable_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.current_history()
            && self
                .history
                .selection
                .rows
                .iter()
                .any(|row| page.at(*row).is_none())
        {
            self.cancel_commit_details(cx);
        }
    }

    fn select_commit(
        &mut self,
        row: usize,
        id: &ObjectId,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.context.selectable {
            return;
        }
        let current = self
            .current_history()
            .filter(|page| page.get(row).is_some_and(|commit| &commit.id == id));
        let registration = self.context.registration.clone();
        let service = self.context.service.clone();
        let (Some(current), Some(registration), Some(service)) = (current, registration, service)
        else {
            return;
        };
        let previous = self.history.selection.clone();
        let selected = self.history.selection.select(
            current.offset() + row,
            modifiers.shift,
            modifiers.control || modifiers.platform,
        );
        let commits = selected
            .then(|| {
                self.history
                    .selection
                    .rows
                    .iter()
                    .map(|index| current.at(*index).cloned())
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        let Some(commits) = commits else {
            self.history.selection = previous;
            cx.emit(HistoryEvent::Notice(Some(
                "Select up to 500 commits from nearby History pages.".into(),
            )));
            cx.notify();
            return;
        };
        cx.emit(HistoryEvent::Notice(None));
        self.history.show_metadata = false;
        self.cancel_commit_paths(cx);
        if let [commit] = commits.as_slice() {
            self.load_history_author_avatar(commit, window, cx);
        }
        if !self.history.selection.contiguous() {
            cx.notify();
            return;
        }
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let worker = cx.background_spawn(async move {
            service.changed_paths_and_lines(&registration, &commits, &worker_cancel)
        });
        let completion_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            if completion_cancel.is_cancelled() {
                return;
            }
            let _ = weak.update_in(cx, |shell, window, cx| {
                let (paths, lines) = match result {
                    Ok((paths, lines)) => (Ok(paths), lines),
                    Err(error) => (Err(String::from(error)), None),
                };
                shell.commit_paths = Some(paths);
                shell.commit_lines = lines;
                shell.commit_task.take();
                shell.restore_history_review(window, cx);
                cx.notify();
            });
        });
        self.commit_task = Some((task, cancel));
        cx.notify();
    }

    fn load_history_author_avatar(
        &mut self,
        commit: &Commit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A GitHub no-reply address names its user; any other address is looked up on the
        // repository's GitHub host while the preference allows it, as Desktop does.
        let Some((origin, source)) = self.avatar_source(&commit.author_email) else {
            return;
        };
        let Some(service) = self.context.github.clone() else {
            return;
        };
        let key = commit.id.clone();
        let token = CancelToken::default();
        let read = token.clone();
        self.history.avatar_read = Some(token.clone());
        let worker = cx.background_spawn(async move {
            let bytes = service.avatar(&origin, &source, &read).ok()?;
            super::image_review::decode_avatar(bytes)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if !token.is_cancelled() {
                    shell.history.avatar_read.take();
                    shell.history.author_avatar = result.map(|image| (key, image));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Tag names by the commit they point at.
    fn tags(&self) -> Arc<HashMap<ObjectId, Vec<String>>> {
        let Some(inspection) = self.inspection() else {
            return Arc::default();
        };
        let mut kept = self.tags.borrow_mut();
        if let Some((from, tags)) = &*kept
            && Arc::ptr_eq(from, inspection)
        {
            return Arc::clone(tags);
        }
        let mut tags = HashMap::<ObjectId, Vec<String>>::new();
        for reference in &inspection.refs {
            if let (Some(commit), Some(tag)) = (
                &reference.tag_commit,
                reference.name.strip_prefix("refs/tags/"),
            ) {
                tags.entry(commit.clone()).or_default().push(tag.to_owned());
            }
        }
        let tags = Arc::new(tags);
        *kept = Some((Arc::clone(inspection), Arc::clone(&tags)));
        tags
    }

    /// The commit list; with no commits the details pane says why.
    fn list_view(
        &self,
        page: &LoadedHistory,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let count = page.len();
        if count == 0 {
            return div().into_any_element();
        }
        // Drop targets show only during a drag, so they take no room otherwise.
        let dragging = cx.has_active_drag();
        let selected = self.history.selection.rows.clone();
        let tags = self.tags();
        let can_navigate = active && self.history.task.is_none();
        let list_id = match self.comparison.as_ref().map(|comparison| comparison.side) {
            Some(ComparisonSide::Ahead) => "ahead-history",
            Some(ComparisonSide::Behind) => "behind-history",
            None => "real-history",
        };
        let weak = cx.weak_entity();
        let drag_context =
            self.context
                .repository
                .zip(self.inspection())
                .and_then(|(repository, inspection)| {
                    let status = &inspection.status;
                    (can_navigate
                        && inspection.operation.is_none()
                        && status.changes.is_empty()
                        && status.branch.is_some())
                    .then_some((repository, status.head.clone()?))
                });
        let can_edit_drop = drag_context.is_some() && self.comparison.is_none();
        let selected_commits: Vec<_> = selected
            .iter()
            .rev()
            .filter_map(|row| page.at(*row))
            .cloned()
            .collect();
        let list = div()
            .id("commit-list")
            .role(Role::List)
            .aria_label("Commits")
            .track_focus(&self.lists.commits)
            .tab_stop(active)
            .on_key_down(cx.listener(Self::commits_key))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            // Desktop has no drop row; it appears only while commits are dragged.
            .when(drag_context.is_some() && dragging, |list| list.child(
                div().id("history-cherry-pick-drop").flex_none().px_2().py_1()
                    .type_small().text_color(colors.muted)
                    .role(Role::Group).aria_label("Cherry-pick drop target")
                    .drag_over::<DraggedCommits>(move |style, _, _, _| style.bg(colors.accent.opacity(0.18)))
                    .on_drop(cx.listener(|this, dragged: &DraggedCommits, _, cx| {
                        if this.valid_history_drop(dragged, false) {
                            cx.emit(HistoryEvent::CherryPick {
                                commits: dragged.commits.clone(), base: dragged.parent.clone(),
                            });
                        }
                    }))
                    .child("Drop commits here to cherry-pick"),
            ))
            .child(
                uniform_list((list_id, page.offset()), count, {
                    let load_more = weak.clone();
                    let wants_more = can_navigate
                        && page.next().is_some()
                        && self.history.error.is_none();
                    let rows = selected.clone();
                    let history = page.clone();
                    let tags = Arc::clone(&tags);
                    let offset = page.offset();
                    let cursor = self.history.selection.cursor;
                    let commits_focus = self.lists.commits.clone();
                    let avatars = Arc::clone(&self.history.avatars);
                    let avatar_rule = (
                        self.context.author_avatars,
                        self.context.github_repository.clone(),
                    );
                    let absolute_dates = self.date_style();
                    move |range, window, cx| {
                        // Desktop loads the next batch when the last rows come into view.
                        if wants_more && range.end + 20 >= count {
                            let load_more = load_more.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = load_more.update(cx, |shell, cx| {
                                    shell.load_more_history(window, cx)
                                });
                            });
                        }
                        range
                            .filter_map(|index| {
                                let commit = history.get(index)?;
                                let selected = rows.contains(&(offset + index));
                                let mut name =
                                    format!("{} · {}", commit.id.short(), commit.summary);
                                if let Some(tags) = tags.get(&commit.id) {
                                    name.push_str(&format!(" · {}", tags.join(", ")));
                                }
                                let local = if history.row_is_local(index) {
                                    " · Local only"
                                } else {
                                    ""
                                };
                                name.push_str(local);
                                let id = commit.id.clone();
                                let drop_target = id.clone();
                                let reorder_target = id.clone();
                                let menu_id = id.clone();
                                let menu_weak = weak.clone();
                                let click_weak = weak.clone();
                                let squash_weak = weak.clone();
                                let reorder_weak = weak.clone();
                                let dragged = drag_context.as_ref().and_then(|(repository, tip)| {
                                    let sources = if selected { selected_commits.as_slice() } else { std::slice::from_ref(commit) };
                                    (!sources.is_empty() && sources.len() <= 32 && sources.iter().all(|item| item.parents.len() == 1))
                                        .then(|| DraggedCommits {
                                            repository: *repository, tip: tip.clone(),
                                            commits: sources.iter().map(|item| item.id.clone()).collect(),
                                            parent: sources[0].parents.first().cloned(), colors,
                                        })
                                });
                                let focused = commits_focus.contains_focused(window, cx);
                                let active_row = selected && focused;
                                let (text_color, muted_color) = if active_row {
                                    (colors.button_text, colors.button_text.opacity(0.85))
                                } else {
                                    (colors.text, colors.muted)
                                };
                                let (badge_fill, badge_text) = if active_row {
                                    (colors.badge_active, colors.badge_active_text)
                                } else if selected {
                                    (colors.badge_selected, colors.badge_selected_text)
                                } else {
                                    (colors.badge, colors.badge_text)
                                };
                                let badge = |content: gpui::AnyElement| {
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .h(px(16.))
                                        .px(px(5.))
                                        .rounded(px(8.))
                                        .type_small()
                                        .bg(badge_fill)
                                        .text_color(badge_text)
                                        .child(content)
                                };
                                let people = avatar_users(commit);
                                let avatar = avatar_stack(("avatars", index), &people, colors.background, |_, email| {
                                    avatar_source(email, avatar_rule.0, avatar_rule.1.as_ref())
                                        .and_then(|(_, url)| avatars.get(&url).cloned().flatten())
                                });
                                let attribution = attribution(&people);
                                let when = crate::time::display(&commit.authored_at, absolute_dates);
                                let commit_tags = tags.get(&commit.id).cloned().unwrap_or_default();
                                let unpushed = !local.is_empty();
                                let row = crate::controls::row_frame(
                                    ("commit", index),
                                    name,
                                    active,
                                    colors,
                                    move |event, window, cx| {
                                        let _ = click_weak.update(cx, |shell, cx| {
                                            window.focus(&shell.lists.commits, cx);
                                            shell.select_commit(
                                                index,
                                                &id,
                                                event.modifiers(),
                                                window,
                                                cx,
                                            )
                                        });
                                    },
                                )
                                .tab_stop(false)
                                .when_some(dragged, |row, dragged| {
                                    row.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                                })
                                .when(can_edit_drop && !selected, |row| {
                                    row.drag_over::<DraggedCommits>(move |style, _, _, _| style.bg(colors.accent.opacity(0.18)))
                                        .on_drop(move |dragged: &DraggedCommits, _, cx| {
                                            let _ = squash_weak.update(cx, |this, cx| {
                                                if this.valid_history_drop(dragged, true) && !dragged.commits.contains(&drop_target) {
                                                    cx.emit(HistoryEvent::Edit(desktop_core::HistoryEdit::Squash {
                                                        commits: dragged.commits.clone(), onto: drop_target.clone(),
                                                    }));
                                                }
                                            });
                                        })
                                })
                                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                                    if active {
                                        let _ = menu_weak.update(cx, |shell, cx| {
                                            shell.show_commit_menu(
                                                index,
                                                &menu_id,
                                                event.position,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                })
                                // Desktop's commit row: 50px, summary over an avatar and byline,
                                // tag and unpushed badges on the right.
                                .h(px(50.))
                                .w_full()
                                .min_w_0()
                                .pl(px(10.))
                                .pr(px(15.))
                                .py_0()
                                .gap(px(10.))
                                .rounded_none()
                                .border_0()
                                .border_b_1()
                                .border_color(colors.border)
                                .role(Role::ListItem)
                                .aria_selected(selected)
                                .text_color(text_color)
                                .bg(if active_row {
                                    colors.button
                                } else if selected {
                                    colors.selected
                                } else if cursor == Some(offset + index) {
                                    colors.hover
                                } else {
                                    colors.background
                                })
                                .when(active && !selected, |row| row.hover(|s| s.bg(colors.hover)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(3.))
                                        .child(
                                            div()
                                                .truncate()
                                                .type_strong()
                                                .when(commit.summary.trim().is_empty(), |el| el.text_color(muted_color))
                                                .child(gpui::Text::new_inaccessible(
                                                    if commit.summary.trim().is_empty() {
                                                        "Empty commit message".into()
                                                    } else {
                                                        commit.summary.clone().into()
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(5.))
                                                .min_w_0()
                                                .type_small()
                                                .text_color(muted_color)
                                                .child(avatar)
                                                .child(
                                                    div().min_w_0().truncate().child(gpui::Text::new_inaccessible(
                                                        format!("{attribution} • {when}").into(),
                                                    )),
                                                ),
                                        ),
                                )
                                .when(!commit_tags.is_empty() || unpushed, |row| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .max_w(gpui::relative(0.5))
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .when_some(commit_tags.first().cloned(), |indicators, tag| {
                                                indicators.child(badge(
                                                    div()
                                                        .max_w(px(120.))
                                                        .truncate()
                                                        .child(gpui::Text::new_inaccessible(
                                                            if commit_tags.len() > 1 {
                                                                format!("{tag} +{}", commit_tags.len() - 1)
                                                            } else {
                                                                tag
                                                            }
                                                            .into(),
                                                        ))
                                                        .into_any_element(),
                                                ))
                                            })
                                            .when(unpushed, |indicators| {
                                                indicators.child(badge(
                                                    crate::controls::octicon(crate::controls::Octicon::ARROW_UP, badge_text)
                                                        .size(px(12.))
                                                        .into_any_element(),
                                                ))
                                            }),
                                    )
                                });
                                // The reorder target lies over the row's lower edge while commits are
                                // dragged, as Desktop's drop indicator does; rows keep Desktop's 50px.
                                Some(div().id(("history-commit-row", index)).relative().w_full().min_w_0().overflow_hidden().flex().flex_col().child(row)
                                    .when(can_edit_drop && dragging, |row| row.child(
                                        div().id(("reorder-drop", index)).absolute().left_0().right_0().bottom_0().h(px(6.))
                                            .drag_over::<DraggedCommits>(move |style, _, _, _| style.bg(colors.accent.opacity(0.55)))
                                            .on_drop(move |dragged: &DraggedCommits, _, cx| {
                                                let _ = reorder_weak.update(cx, |this, cx| {
                                                    if this.valid_history_drop(dragged, true) && !dragged.commits.contains(&reorder_target) {
                                                        cx.emit(HistoryEvent::Edit(desktop_core::HistoryEdit::Reorder {
                                                            commits: dragged.commits.clone(), before: Some(reorder_target.clone()),
                                                        }));
                                                    }
                                                });
                                            }),
                                    )))
                            })
                            .collect()
                    }
                })
                .track_scroll(&self.lists.commit_scroll)
                .vertical_only()
                .flex_1()
                .w_full()
                .min_h_0(),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .child(list)
            .when(self.history.task.is_some(), |panel| {
                panel.child(crate::controls::loading(
                    "history-loading",
                    "Loading more commits…",
                    colors,
                ))
            })
            .when_some(self.history.error.as_ref(), |panel, message| {
                panel.child(status("history-page-error", message.clone(), true, colors))
            })
            .into_any_element()
    }

    fn commit_view(
        &self,
        page: &LoadedHistory,
        active: bool,
        colors: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let count = page.len();
        if count == 0 {
            let empty = match self.comparison.as_ref().map(|comparison| comparison.side) {
                Some(ComparisonSide::Ahead) => "HEAD has no commits absent from this branch.",
                Some(ComparisonSide::Behind) => "This branch has no commits absent from HEAD.",
                None => "This repository has no commits yet.",
            };
            return div()
                .flex_1()
                .p_4()
                .text_color(colors.muted)
                .child(text!(empty))
                .into_any_element();
        }
        let selected = self.history.selection.rows.clone();
        let selected_count = selected.len();
        let details = selected
            .first()
            .filter(|_| selected_count == 1)
            .and_then(|row| page.at(*row));
        let tags = self.tags();
        let summary = div()
            .id("commit-details")
            .role(Role::Group)
            .aria_label("Commit details")
            .flex()
            .flex_col()
            .min_w_0()
            .max_h(gpui::relative(0.4))
            .scroll_y()
            .gap_2()
            .p_3()
            .bg(colors.surface)
            .border_b_1()
            .border_color(colors.border)
            .when(selected_count == 0, |panel| {
                panel.child(crate::controls::blankslate(
                    "no-commit-selected",
                    crate::illustrations::empty_no_commit(),
                    "No commit selected",
                    Some("Select a commit or Shift-select a range."),
                    colors,
                ))
            })
            .when(selected_count > 1, |panel| {
                let ids = selected
                    .iter()
                    .filter_map(|row| page.at(*row))
                    .map(|commit| commit.id.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().type_title().child(text!(format!(
                            "Showing changes from {selected_count} commits"
                        ))))
                        .child(crate::controls::icon_button(
                            "copy-selected-shas",
                            "Copy SHAs",
                            crate::controls::Octicon::COPY,
                            active,
                            false,
                            colors,
                            move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(ids.clone()));
                            },
                        )),
                )
            })
            .when_some(details, |panel, commit| {
                let expanded = self.history.show_metadata;
                let summary = if commit.summary.trim().is_empty() {
                    "Empty commit message".to_owned()
                } else {
                    commit.summary.clone()
                };
                let sha = commit.id.as_str().to_owned();
                let people = avatar_users(commit);
                let author_image = self
                    .history
                    .author_avatar
                    .as_ref()
                    .filter(|(id, _)| id == &commit.id)
                    .map(|(_, image)| image.clone());
                let people_avatars = avatar_stack(
                    "commit-avatars",
                    &people,
                    colors.background,
                    |position, email| {
                        (position == 0)
                            .then(|| author_image.clone())
                            .flatten()
                            .or_else(|| {
                                self.avatar_source(email).and_then(|(_, url)| {
                                    self.history.avatars.get(&url).cloned().flatten()
                                })
                            })
                    },
                );
                let meta = |id: &'static str| {
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .min_w_0()
                        .type_small()
                        .text_color(colors.muted)
                };
                panel
                    // Desktop's ecs-title: the summary, then the expand toggle beside it.
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(10.))
                            .child(
                                div()
                                    .min_w_0()
                                    .type_title()
                                    .when(!expanded, |title| title.truncate())
                                    .when(commit.summary.trim().is_empty(), |title| {
                                        title.text_color(colors.muted)
                                    })
                                    .child(summary_text(
                                        summary,
                                        self.context.github_repository.clone(),
                                        colors,
                                    )),
                            )
                            .child(
                                crate::controls::icon_button(
                                    "toggle-commit-metadata",
                                    if expanded { "Collapse" } else { "Expand" },
                                    if expanded {
                                        crate::controls::Octicon::FOLD
                                    } else {
                                        crate::controls::Octicon::UNFOLD
                                    },
                                    active,
                                    false,
                                    colors,
                                    cx.listener(|this, _, _, cx| {
                                        this.history.show_metadata = !this.history.show_metadata;
                                        cx.notify();
                                    }),
                                )
                                .aria_expanded(expanded)
                                .aria_label(if expanded {
                                    "Collapse commit details"
                                } else {
                                    "Expand commit details"
                                }),
                            ),
                    )
                    .when(!commit.body.trim().is_empty(), |panel| {
                        panel.child(
                            // Desktop's ecs-description: monospace text on the alternate box
                            // background, at most 80px tall until expanded.
                            div()
                                .id("commit-description")
                                .when(!expanded, |body| body.max_h(px(80.)))
                                .scroll_y()
                                .p(px(5.))
                                .bg(colors.surface_alt)
                                .font_family(crate::controls::MONOSPACE_FAMILY)
                                .type_small()
                                .child(text!(commit.body.trim().to_owned())),
                        )
                    })
                    // Desktop's ecs-meta: authors, commit ref and tags.
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(12.))
                            .gap_y(px(4.))
                            // Desktop's authors: the avatar stack and attribution, or each
                            // author in full while expanded.
                            .child(meta("commit-authors").child(people_avatars).child(
                                div().truncate().child(text!(if expanded {
                                    people
                                        .iter()
                                        .map(|(name, email)| format!("{name} <{email}>"))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                } else {
                                    attribution(&people)
                                })),
                            ))
                            .child(
                                meta("commit-ref")
                                    .child(crate::controls::octicon(
                                        crate::controls::Octicon::GIT_COMMIT,
                                        colors.muted,
                                    ))
                                    .child(text!(if expanded {
                                        sha.clone()
                                    } else {
                                        commit.id.short().to_string()
                                    }))
                                    .child({
                                        let sha = sha.clone();
                                        crate::controls::icon_button(
                                            "copy-commit-sha",
                                            "Copy the full SHA",
                                            crate::controls::Octicon::COPY,
                                            active,
                                            false,
                                            colors,
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(
                                                    gpui::ClipboardItem::new_string(sha.clone()),
                                                );
                                            },
                                        )
                                        .size(px(20.))
                                    }),
                            )
                            .when_some(tags.get(&commit.id), |row, tags| {
                                row.child(
                                    meta("commit-tags")
                                        .child(crate::controls::octicon(
                                            crate::controls::Octicon::TAG,
                                            colors.muted,
                                        ))
                                        .child(text!(tags.join(", "))),
                                )
                            })
                            // Desktop's lines-added and lines-deleted, at the row's end.
                            .when_some(
                                self.commit_lines
                                    .filter(|(added, deleted)| added + deleted > 0),
                                |row, (added, deleted)| {
                                    row.child(
                                        meta("commit-lines")
                                            .ml_auto()
                                            .tooltip(move |window, cx| {
                                                crate::controls::tooltip(format!(
                                                    "{added} lines added\n{deleted} lines deleted"
                                                ), window, cx)
                                            })
                                            .child(
                                                div()
                                                    .text_color(colors.status_new)
                                                    .child(text!(format!("+{added}"))),
                                            )
                                            .child(
                                                div()
                                                    .text_color(colors.status_deleted)
                                                    .child(text!(format!("−{deleted}"))),
                                            ),
                                    )
                                },
                            ),
                    )
                    .when(expanded, |panel| {
                        let start = commit.id.clone();
                        let detach = commit.id.clone();
                        let when = crate::time::display(&commit.authored_at, self.date_style());
                        panel.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .type_small()
                                .text_color(colors.muted)
                                .child(text!(format!("Authored {when}")))
                                .when(commit.committer_email != commit.author_email, |group| {
                                    group.child(text!(format!(
                                        "Committed by {} <{}>",
                                        commit.committer, commit.committer_email
                                    )))
                                })
                                .when(!commit.parents.is_empty(), |group| {
                                    group.child(text!(format!(
                                        "Parents {}",
                                        commit
                                            .parents
                                            .iter()
                                            .map(ObjectId::short)
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    )))
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .pt_1()
                                        .child(button(
                                            "create-at-commit",
                                            "Create branch or tag here…",
                                            active,
                                            colors,
                                            cx.listener(move |_, _, _, cx| {
                                                cx.emit(HistoryEvent::ToolsAtCommit(start.clone()))
                                            }),
                                        ))
                                        .child(button(
                                            "detach-at-commit",
                                            "Detach here…",
                                            active,
                                            colors,
                                            cx.listener(move |_, _, _, cx| {
                                                cx.emit(HistoryEvent::Detach(detach.clone()))
                                            }),
                                        )),
                                ),
                        )
                    })
            });
        let show_files = self.history.selection.contiguous();
        let room = self.details_room(window);
        let files_width = desktop_core::commit_files_width(self.context.commit_files, room);
        let wide = files_width.is_some();
        let files = div()
            .id("commit-files")
            .role(Role::List)
            .aria_label("Changed files in selected commits")
            .flex_none()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .border_color(colors.border)
            .when_some(files_width, |files, width| {
                files.w(px(width as f32)).border_r_1()
            })
            .when(!wide, |files| files.max_h(px(116.)).border_b_1())
            // Desktop drops the count header when the commit has no files.
            .when(
                !matches!(&self.commit_paths, Some(Ok(paths)) if paths.is_empty()),
                |files| {
                    // Desktop's file-list-header: 30px, the count centred. A merge's files
                    // are relative to its first parent, which the tooltip says.
                    let merge = details.is_some_and(|commit| commit.parents.len() > 1);
                    files.child(
                        div()
                            .id("commit-files-header")
                            .flex_none()
                            .h(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(10.))
                            .border_b_1()
                            .border_color(colors.border)
                            .bg(colors.surface_alt)
                            .when(merge, |header| {
                                header.tooltip(|window, cx| {
                                    crate::controls::tooltip(
                                        "Changes relative to the first parent",
                                        window,
                                        cx,
                                    )
                                })
                            })
                            .child(text!(match &self.commit_paths {
                                Some(Ok(paths)) if paths.len() == 1 => "1 changed file".to_owned(),
                                Some(Ok(paths)) => format!("{} changed files", paths.len()),
                                _ => "Changed files".to_owned(),
                            })),
                    )
                },
            )
            .child(match &self.commit_paths {
                None => div()
                    .p(px(10.))
                    .child(crate::controls::loading(
                        "loading-commit-paths",
                        "Loading changed files…",
                        colors,
                    ))
                    .into_any_element(),
                Some(Err(error)) => div()
                    .p(px(10.))
                    .child(status("commit-path-error", error.clone(), true, colors))
                    .into_any_element(),
                Some(Ok(paths)) if paths.is_empty() => div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(10.))
                    .child(text!("No files in commit"))
                    .into_any_element(),
                Some(Ok(paths)) => uniform_list(
                    "commit-file-rows",
                    paths.len(),
                    cx.processor(move |history, range: std::ops::Range<usize>, window, cx| {
                        history.commit_file_rows(range, active, window, cx)
                    }),
                )
                .with_sizing_behavior(gpui::ListSizingBehavior::Infer)
                .min_h_0()
                .track_scroll(&self.lists.file_scroll)
                .track_focus(&self.lists.files)
                .tab_stop(active)
                .on_key_down(cx.listener(Self::history_files_key))
                .into_any_element(),
            });
        let details = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(summary)
            .when(selected_count > 1 && !show_files, |panel| {
                panel.child(div().p_3().child(text!(
                    "Select consecutive commits to inspect their changed files."
                )))
            })
            .when(show_files, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .when(!wide, |panel| panel.flex_col())
                        .child(files)
                        .when_some(files_width, |panel, width| {
                            panel.child(
                                div()
                                    .id("commit-files-splitter")
                                    .role(Role::Slider)
                                    .aria_label("Changed files width")
                                    .aria_orientation(gpui::Orientation::Horizontal)
                                    .aria_numeric_value(width as f64)
                                    .aria_min_numeric_value(desktop_core::COMMIT_FILES_MIN as f64)
                                    .aria_max_numeric_value(
                                        (room - desktop_core::COMMIT_DIFF_MIN) as f64,
                                    )
                                    // Desktop's 5px resize handle lies over the list's
                                    // 1px right border.
                                    .w(px(5.))
                                    .ml(px(-5.))
                                    .flex_none()
                                    .cursor_col_resize()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, event: &gpui::MouseDownEvent, _, cx| {
                                                this.commit_files_drag = Some((
                                                    f32::from(event.position.x),
                                                    width as f32,
                                                ));
                                                cx.stop_propagation();
                                            },
                                        ),
                                    ),
                            )
                        })
                        .child(self.review_view()),
                )
            });
        details.into_any_element()
    }

    pub(super) fn reset_comparison(&mut self, cx: &mut Context<Self>) {
        if let Some(comparison) = self.comparison.take()
            && let Some((_, cancel)) = comparison.task
        {
            cancel.cancel();
        }
        self.reset_history(cx);
    }

    pub(super) fn comparison_changed(&self, inspection: &Inspection) -> bool {
        self.comparison.as_ref().is_some_and(|comparison| {
            inspection.status.head.as_ref() != Some(&comparison.range.head)
                || !inspection.refs.iter().any(|reference| {
                    reference.name == comparison.range.branch
                        && reference.object == comparison.range.base
                })
        })
    }

    pub(super) fn invalidate_comparison(&mut self, cx: &mut Context<Self>) {
        self.reset_comparison(cx);
        cx.emit(HistoryEvent::Notice(Some(
            "The branch comparison changed. Choose a branch to compare again.".into(),
        )));
    }

    pub(super) fn start_comparison(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.context.quitting {
            return;
        }
        let Some(inspection) = self.inspection() else {
            return;
        };
        let (Some(head), Some(reference)) = (
            inspection.status.head.as_ref(),
            inspection
                .refs
                .iter()
                .find(|reference| reference.name == name),
        ) else {
            return;
        };
        let range = ComparisonRange {
            head: head.clone(),
            branch: name.into(),
            base: reference.object.clone(),
        };
        let (Some(registration), Some(service)) = (
            self.context.registration.clone(),
            self.context.service.clone(),
        ) else {
            return;
        };
        self.reset_comparison(cx);
        cx.emit(HistoryEvent::Notice(None));
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let worker_range = range.clone();
        let worker = cx.background_spawn(async move {
            service.compare(&registration, &worker_range, &worker_cancel)
        });
        let task_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            if task_cancel.is_cancelled() {
                return;
            }
            let _ = weak.update_in(cx, |shell, _, cx| {
                let Some(comparison) = &mut shell.comparison else {
                    return;
                };
                comparison.task.take();
                match result {
                    Ok(result) => {
                        // Desktop opens on Behind, the side its merge call to action uses,
                        // unless only the Ahead side has commits.
                        if result.behind.0 == 0 && result.ahead.0 > 0 {
                            comparison.side = ComparisonSide::Ahead;
                        }
                        comparison.result = Some(result);
                    }
                    Err(HistoryReadError::Failed(message)) => comparison.error = Some(message),
                    Err(HistoryReadError::Stale) => {
                        shell.invalidate_comparison(cx);
                        cx.emit(HistoryEvent::Refresh);
                    }
                }
                cx.notify();
            });
        });
        self.comparison = Some(Comparison {
            range,
            side: ComparisonSide::Behind,
            result: None,
            error: None,
            task: Some((task, cancel)),
        });
        cx.notify();
    }

    pub(super) fn comparison_controls(
        &self,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let ready = self
            .inspection()
            .is_some_and(|inspection| inspection.status.head.is_some());
        let compared = self.comparison.as_ref().map(|comparison| {
            let branch = comparison.range.branch.as_str();
            branch
                .strip_prefix("refs/heads/")
                .or_else(|| branch.strip_prefix("refs/remotes/"))
                .unwrap_or(branch)
                .to_owned()
        });
        let enabled = active && ready;
        // Desktop's compare field: a branch icon and "Select branch to compare...", or the
        // compared branch with a button that clears it.
        let field = div()
            .flex()
            .items_center()
            .h(px(crate::controls::metrics::CONTROL_HEIGHT + 2.))
            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .child(
                crate::controls::plain_button_frame(
                    "choose-comparison-branch",
                    match &compared {
                        Some(branch) => format!("Compared with {branch}"),
                        None => "Select branch to compare…".to_owned(),
                    },
                    enabled,
                    colors,
                    cx.listener(|this, _, _, cx| {
                        if this.context.branches_enabled {
                            cx.emit(HistoryEvent::ChooseBranch);
                        }
                    }),
                )
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(6.))
                .gap(px(6.))
                .border_0()
                .bg(gpui::transparent_black())
                .child(crate::controls::octicon(
                    crate::controls::Octicon::GIT_BRANCH,
                    colors.muted,
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(if compared.is_some() {
                            colors.text
                        } else {
                            colors.muted
                        })
                        .child(gpui::Text::new_inaccessible(
                            compared
                                .clone()
                                .unwrap_or_else(|| "Select branch to compare…".to_owned())
                                .into(),
                        )),
                ),
            )
            .when(compared.is_some(), |field| {
                field.child(
                    crate::controls::icon_button(
                        "close-comparison",
                        "Clear comparison",
                        crate::controls::Octicon::X,
                        active,
                        false,
                        colors,
                        cx.listener(|this, _, _, cx| {
                            if this.context.history_enabled {
                                this.reset_comparison(cx);
                                cx.notify();
                            }
                        }),
                    )
                    .mr(px(2.)),
                )
            });
        let Some(comparison) = &self.comparison else {
            return field.into_any_element();
        };
        let current = self.context.current_branch.clone();
        let branch = compared.clone().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(field)
            .when(comparison.task.is_some(), |panel| {
                panel.child(crate::controls::loading(
                    "loading-comparison",
                    "Comparing branches…",
                    colors,
                ))
            })
            .when_some(comparison.error.as_ref(), |panel, message| {
                panel.child(status("comparison-error", message.clone(), true, colors))
            })
            .when_some(comparison.result.as_ref(), |panel, result| {
                // Desktop's compare TabBar: "Behind (n)" then "Ahead (n)", underlined.
                let tabs = [
                    ("comparison-behind", "Behind", ComparisonSide::Behind),
                    ("comparison-ahead", "Ahead", ComparisonSide::Ahead),
                ]
                .map(|(id, name, side)| {
                    let label = format!("{name} ({})", result.side(side).0);
                    let selected = comparison.side == side;
                    crate::controls::plain_button_frame(
                        id,
                        label.clone(),
                        active,
                        colors,
                        cx.listener(move |this, _, _, cx| {
                            if this.context.history_enabled
                                && let Some(comparison) = &mut this.comparison
                                && comparison.side != side
                            {
                                comparison.side = side;
                                this.reset_history(cx);
                                cx.notify();
                            }
                        }),
                    )
                    .role(Role::Tab)
                    .aria_selected(selected)
                    .flex_1()
                    .justify_center()
                    .h(px(crate::controls::metrics::TAB_BAR_HEIGHT))
                    .rounded_none()
                    .bg(gpui::transparent_black())
                    .border_0()
                    .border_b_2()
                    .border_color(if selected {
                        colors.tab_active
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |tab| tab.type_strong())
                    .hover(|s| s.bg(colors.hover))
                    .child(gpui::Text::new_inaccessible(label.into()))
                });
                let behind = result.behind.0;
                panel
                    .child(
                        div()
                            .id("comparison-tabs")
                            .role(Role::TabList)
                            .flex()
                            .border_b_1()
                            .border_color(colors.border)
                            .children(tabs),
                    )
                    .when(comparison.side == ComparisonSide::Behind && behind > 0, |panel| {
                        // Desktop's merge call to action under the Behind tab.
                        let commits = if behind == 1 { "commit" } else { "commits" };
                        panel.child(
                            div()
                                .id("merge-call-to-action")
                                .flex()
                                .flex_col()
                                .gap_2()
                                .pt_1()
                                .child(
                                    div()
                                        .type_small()
                                        .child(text!(format!(
                                            "This will merge {behind} {commits} from {branch} into {current}"
                                        ))),
                                )
                                .child(
                                    crate::controls::primary_button(
                                        "merge-compared-branch",
                                        format!("Merge into {current}"),
                                        active && !self.context.overlay_open,
                                        colors,
                                        cx.listener(|_, _, _, cx| cx.emit(HistoryEvent::Merge)),
                                    )
                                    .w_full()
                                    .justify_center(),
                                ),
                        )
                    })
            })
            .into_any_element()
    }
}

impl Shell {
    /// History's view of the window. Off-frame callers keep the last frame's colors.
    pub(super) fn history_context(&self, colors: Option<Palette>, cx: &App) -> HistoryContext {
        let activity = self.activity();
        HistoryContext {
            // The graph's commit is another view's; this one is out of sight then.
            tab: match self.tab {
                Tab::Graph => Tab::Changes,
                tab => tab,
            },
            active: activity.navigable(),
            selectable: self.overlay.is_none() && self.folder_prompt.is_none() && !self.quitting,
            quitting: self.quitting,
            overlay_open: self.overlay.is_some(),
            history_enabled: self.overlay.is_none() && self.command_enabled(Command::History),
            branches_enabled: self.overlay.is_none() && self.command_enabled(Command::Branches),
            refresh_enabled: self.command_enabled(Command::Refresh)
                && (self.overlay.is_none() || self.overlay == Some(Overlay::Menu)),
            repository: self.active,
            inspection: self.inspection().cloned(),
            registration: self.active.and_then(|id| self.registration(id)).cloned(),
            service: Some(self.services.repositories.service.clone()
                as Arc<dyn desktop_core::RepositoryReads>),
            github: self.services.github.clone(),
            github_repository: self.github_repository.clone(),
            github_repository_known: self.github_repository_known,
            author_avatars: self.settings.value(desktop_core::Key::AuthorAvatars)
                == desktop_core::Value::Toggle(true),
            colors: colors.unwrap_or_else(|| self.history.read(cx).context.colors),
            date_style: self.date_style(),
            sidebar: self.sidebar() as f32,
            commit_files: self.settings.commit_files,
            author_email: self
                .commit_author
                .as_ref()
                .filter(|(id, _)| Some(*id) == self.active)
                .and_then(|(_, person)| person.as_ref())
                .map(|person| person.email.clone()),
            current_branch: self.current_branch_label(),
        }
    }

    /// Gives History this frame's state; render calls it before anything reads History.
    pub(super) fn push_history_context(&mut self, colors: Palette, cx: &mut Context<Self>) {
        let context = self.history_context(Some(colors), cx);
        let graph = self.graph_commit_context(&context);
        self.history
            .update(cx, |history, _| history.context = context);
        self.graph_commit
            .update(cx, |history, _| history.context = graph);
    }

    fn graph_commit_context(&self, history: &HistoryContext) -> HistoryContext {
        HistoryContext {
            tab: if self.tab == Tab::Graph {
                Tab::History
            } else {
                Tab::Changes
            },
            // History reads the next commit's author picture already.
            author_email: None,
            ..history.clone()
        }
    }

    /// The view showing a commit's files: the graph's while it is open, else History.
    pub(super) fn commit_view(&self) -> &Entity<HistoryView> {
        if self.tab == Tab::Graph {
            &self.graph_commit
        } else {
            &self.history
        }
    }

    /// Runs `action` on the view showing a commit's files.
    fn with_commit_view<R>(
        &mut self,
        cx: &mut App,
        action: impl FnOnce(&mut HistoryView, &mut Context<HistoryView>) -> R,
    ) -> R {
        if self.tab != Tab::Graph {
            return self.with_history(cx, action);
        }
        let context = self.graph_commit_context(&self.history_context(None, cx));
        self.graph_commit.update(cx, |history, cx| {
            history.context = context;
            action(history, cx)
        })
    }

    /// Shows the details of the commit selected in the graph.
    pub(super) fn show_graph_commit(
        &mut self,
        commit: Option<&Commit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_commit_view(cx, |history, cx| history.show_commit(commit, window, cx));
    }

    /// Runs `action` on History with the window's current state.
    pub(super) fn with_history<R>(
        &mut self,
        cx: &mut App,
        action: impl FnOnce(&mut HistoryView, &mut Context<HistoryView>) -> R,
    ) -> R {
        let context = self.history_context(None, cx);
        self.history.update(cx, |history, cx| {
            history.context = context;
            action(history, cx)
        })
    }

    pub(super) fn on_history_event(
        &mut self,
        _: &Entity<HistoryView>,
        event: &HistoryEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            HistoryEvent::Notice(notice) => self.notice = notice.clone(),
            HistoryEvent::Refresh => self.refresh(window, cx),
            HistoryEvent::Retry => self.run(Command::Refresh, window, cx),
            HistoryEvent::RowMenu(target, position) => {
                self.show_row_menu(target.clone(), *position, window, cx)
            }
            HistoryEvent::CherryPick { commits, base } => self.open_history_destination(
                super::operations::HistoryDestination::CherryPick {
                    commits: commits.clone(),
                    base: base.clone(),
                },
                window,
                cx,
            ),
            HistoryEvent::Edit(edit) => self.preview_history_edit(edit.clone(), window, cx),
            HistoryEvent::ToolsAtCommit(id) => self.open_tools_at_commit(id, window, cx),
            HistoryEvent::Detach(id) => {
                let detail = format!(
                    "Detach HEAD at {}. Create a branch to keep subsequent commits reachable.",
                    id.short()
                );
                self.confirm_local(
                    desktop_core::LocalAction::Detach(id.clone()),
                    detail,
                    window,
                    cx,
                );
            }
            HistoryEvent::ChooseBranch => {
                if self.overlay.is_none() && self.command_enabled(Command::Branches) {
                    self.open(Overlay::CompareBranches, window, cx);
                }
            }
            HistoryEvent::Merge => self.merge_compared_branch(window, cx),
        }
        cx.notify();
    }

    pub(super) fn reset_comparison(&mut self, cx: &mut App) {
        self.with_history(cx, |history, cx| history.reset_comparison(cx));
    }

    pub(super) fn reset_history(&mut self, cx: &mut App) {
        self.with_history(cx, |history, cx| history.reset_history(cx));
    }

    pub(super) fn invalidate_comparison(&mut self, cx: &mut App) {
        self.with_history(cx, |history, cx| history.invalidate_comparison(cx));
    }

    pub(super) fn comparison_changed(&self, inspection: &Inspection, cx: &App) -> bool {
        self.history.read(cx).comparison_changed(inspection)
    }

    pub(super) fn comparing(&self, cx: &App) -> bool {
        self.history.read(cx).comparison.is_some()
    }

    /// The compared branch's full reference name.
    pub(super) fn compared_branch(&self, cx: &App) -> Option<String> {
        self.history
            .read(cx)
            .comparison
            .as_ref()
            .map(|comparison| comparison.range.branch.clone())
    }

    pub(super) fn start_comparison(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay != Some(Overlay::CompareBranches) || self.quitting {
            return;
        }
        self.dismiss(window, cx);
        self.with_history(cx, |history, cx| history.start_comparison(name, window, cx));
    }

    pub(super) fn restore_history_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_commit_view(cx, |history, cx| history.restore_history_review(window, cx));
    }

    pub(super) fn request_history_avatars(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for view in [&self.history, &self.graph_commit] {
            view.update(cx, |history, cx| {
                history.request_history_avatars(window, cx)
            });
        }
    }

    pub(super) fn history_view(&self) -> gpui::AnyElement {
        self.history.clone().into_any_element()
    }

    pub(super) fn commit_details_view(&self, cx: &App) -> gpui::AnyElement {
        self.commit_view().read(cx).details()
    }
}

#[cfg(test)]
mod tests {
    use super::{CommitSelection, MAX_SELECTED_COMMITS};

    #[test]
    fn commit_ranges_are_contiguous_in_both_directions() {
        let mut selection = CommitSelection::default();
        selection.select(3, false, false);
        selection.select(1, true, false);
        assert!(selection.contiguous());
        assert_eq!(selection.cursor, Some(1));
        assert_eq!(selection.anchor, Some(3));
        assert_eq!(
            selection.rows.iter().copied().collect::<Vec<_>>(),
            [1, 2, 3]
        );
        selection.select(4, true, false);
        assert_eq!(selection.rows.iter().copied().collect::<Vec<_>>(), [3, 4]);
        selection.select(1, false, true);
        assert!(!selection.contiguous());
        selection.select(1, false, true);
        assert!(selection.contiguous());
        assert!(!selection.select(3 + MAX_SELECTED_COMMITS, true, false));
        assert_eq!(selection.cursor, Some(1));
    }
}

/// `#N` references in a commit summary: the byte range of each and its number. A reference
/// stands alone: not inside a word or followed by one, as Desktop's issue link filter.
fn pull_references(text: &str) -> Vec<(std::ops::Range<usize>, u64)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    for (start, _) in text.match_indices('#') {
        if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'&') {
            continue;
        }
        let digits = bytes[start + 1..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        let end = start + 1 + digits;
        if digits == 0
            || bytes
                .get(end)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            continue;
        }
        if let Ok(number) = text[start + 1..end].parse::<u64>()
            && number > 0
        {
            found.push((start..end, number));
        }
    }
    found
}

/// A commit summary whose `#N` references open the pull request or issue on GitHub, as in
/// Desktop; plain text when the repository is not on GitHub.
fn summary_text(
    summary: String,
    repository: Option<desktop_core::GitHubRepository>,
    colors: Palette,
) -> gpui::AnyElement {
    let references = pull_references(&summary);
    let Some(repository) = repository.filter(|_| !references.is_empty()) else {
        return text!(id = "commit-summary", summary).into_any_element();
    };
    let ranges = references
        .iter()
        .map(|(range, _)| range.clone())
        .collect::<Vec<_>>();
    let styled =
        gpui::StyledText::new(summary.clone()).with_highlights(ranges.iter().map(|range| {
            (
                range.clone(),
                gpui::HighlightStyle {
                    color: Some(colors.accent),
                    underline: Some(gpui::UnderlineStyle {
                        thickness: px(1.),
                        color: Some(colors.accent),
                        wavy: false,
                    }),
                    ..Default::default()
                },
            )
        }));
    div()
        .id("commit-summary")
        .role(Role::Label)
        .aria_label(summary)
        .cursor_pointer()
        .child(
            gpui::InteractiveText::new("commit-summary-links", styled).on_click(
                ranges,
                move |index, _, cx| {
                    let number = references[index].1;
                    // GitHub sends an issue number on to its pull request.
                    cx.open_url(&format!(
                        "{}/{}/{}/issues/{number}",
                        repository.origin, repository.owner, repository.name
                    ));
                },
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod summary_tests {
    use super::pull_references;

    #[test]
    fn pull_references_find_standalone_numbers() {
        let found = pull_references("Bump dugite (#23373) and fix #12, not a#3 or #4x or &#5;");
        assert_eq!(
            found.iter().map(|(_, number)| *number).collect::<Vec<_>>(),
            [23373, 12]
        );
        assert_eq!(found[0].0, 13..19);
    }
}

const GITHUB: &str = "https://github.com";
const AVATARS: &str = "https://avatars.githubusercontent.com";

/// Where an author's picture is read: the provider origin and the picture's address, which
/// also keys the cache. A GitHub no-reply address names its user. Any other address is looked
/// up by email (Desktop's `u/e?email=`) on the repository's GitHub host, when `by_email`.
pub(super) fn avatar_source(
    email: &str,
    by_email: bool,
    repository: Option<&desktop_core::GitHubRepository>,
) -> Option<(String, String)> {
    if let Some(id) = noreply_user(email) {
        return Some((GITHUB.to_owned(), format!("{AVATARS}/u/{id}")));
    }
    let repository = repository.filter(|_| by_email)?;
    let email = email.trim().to_lowercase();
    if email.is_empty() || !email.contains('@') {
        return None;
    }
    let mut encoded = String::new();
    for byte in email.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    let url = if repository.origin == GITHUB {
        format!("{AVATARS}/u/e?email={encoded}")
    } else {
        format!("{}/avatars/u/e?email={encoded}", repository.origin)
    };
    Some((repository.origin.clone(), url))
}

/// [`avatar_source`] for the user's own address, which GitHub.com is asked about when the
/// repository is not on GitHub, as Desktop does. Other people's addresses are not sent there.
fn own_avatar_source(
    email: &str,
    by_email: bool,
    repository: Option<&desktop_core::GitHubRepository>,
) -> Option<(String, String)> {
    let dotcom = desktop_core::GitHubRepository {
        origin: GITHUB.into(),
        owner: String::new(),
        name: String::new(),
    };
    avatar_source(email, by_email, Some(repository.unwrap_or(&dotcom)))
}

#[cfg(test)]
mod avatar_tests {
    use super::{avatar_source, own_avatar_source};

    #[test]
    fn the_commit_author_has_a_picture_in_any_repository() {
        let url = |by_email| own_avatar_source("mona@example.com", by_email, None).map(|s| s.1);
        assert_eq!(
            url(true),
            Some("https://avatars.githubusercontent.com/u/e?email=mona%40example.com".into())
        );
        assert_eq!(url(false), None);
        let enterprise = desktop_core::GitHubRepository {
            origin: "https://git.example.com".into(),
            owner: "o".into(),
            name: "r".into(),
        };
        assert_eq!(
            own_avatar_source("mona@example.com", true, Some(&enterprise)).map(|s| s.0),
            Some("https://git.example.com".into())
        );
    }

    #[test]
    fn avatar_sources_follow_the_host_and_the_preference() {
        let dotcom = desktop_core::GitHubRepository {
            origin: "https://github.com".into(),
            owner: "o".into(),
            name: "r".into(),
        };
        let enterprise = desktop_core::GitHubRepository {
            origin: "https://git.example.com".into(),
            ..dotcom.clone()
        };
        assert_eq!(
            avatar_source("1+me@users.noreply.github.com", false, None).map(|s| s.1),
            Some("https://avatars.githubusercontent.com/u/1".into())
        );
        assert_eq!(avatar_source("A+b@Example.com", true, None), None);
        assert_eq!(avatar_source("A+b@Example.com", false, Some(&dotcom)), None);
        assert_eq!(
            avatar_source("A+b@Example.com", true, Some(&dotcom)).map(|s| s.1),
            Some("https://avatars.githubusercontent.com/u/e?email=a%2Bb%40example.com".into())
        );
        assert_eq!(
            avatar_source("a@b.c", true, Some(&enterprise)),
            Some((
                "https://git.example.com".into(),
                "https://git.example.com/avatars/u/e?email=a%40b.c".into()
            ))
        );
    }
}

#[cfg(test)]
mod loaded_history_tests {
    use super::*;

    fn page(offset: usize, count: usize) -> HistoryPage {
        let commits: Vec<Commit> = (offset..offset + count)
            .map(|row| Commit {
                id: ObjectId::parse(
                    format!("{row:040x}").as_bytes(),
                    desktop_core::ObjectFormat::Sha1,
                )
                .unwrap(),
                parents: Vec::new(),
                author: String::new(),
                author_email: String::new(),
                authored_at: String::new(),
                committer: String::new(),
                committer_email: String::new(),
                committed_at: String::new(),
                summary: row.to_string(),
                body: String::new(),
                trailers: Vec::new(),
            })
            .collect();
        HistoryPage {
            local_only: Arc::new(commits.iter().take(1).map(|c| c.id.clone()).collect()),
            commits: commits.into(),
            offset,
            next: None,
        }
    }

    #[test]
    fn adding_pages_shares_the_commits_already_loaded() {
        let first = page(5, 3);
        let mut history = LoadedHistory::new(first.clone());
        history.push(page(8, 3));
        let drawn = history.clone();
        history.push(page(11, 2));
        assert_eq!((drawn.len(), history.len()), (6, 8));
        assert!(Arc::ptr_eq(&first.commits, &history.first.commits));
        assert!(Arc::ptr_eq(&drawn.more[0], &history.more[0]));
        for row in 0..8 {
            assert_eq!(history.get(row).unwrap().summary, (row + 5).to_string());
            assert_eq!(history.at(row + 5), history.get(row));
            assert_eq!(history.row_is_local(row), [0, 3, 6].contains(&row));
        }
        assert!(history.get(8).is_none() && history.at(4).is_none());
        assert_eq!(history.commits().count(), 8);
        assert!(history.is_local(&history.get(6).unwrap().id));
        // A page that does not follow starts over.
        history.push(page(0, 2));
        assert_eq!((history.offset(), history.len()), (0, 2));
    }
}

#[cfg(test)]
mod file_list_tests {
    use super::*;
    use crate::shell::tests::open;
    use desktop_core::ChangeKind;

    #[gpui::test]
    async fn the_keyboard_reaches_every_file_of_a_commit(cx: &mut gpui::TestAppContext) {
        let (shell, mut window) = open(cx).await;
        shell.update_in(&mut window, |shell, window, cx| {
            shell.load(RepositoryId(1), window, cx)
        });
        window.run_until_parked();
        window.dispatch_action(ShowHistory);
        window.update(|window, cx| window.draw(cx).clear(cx));
        window.run_until_parked();
        window.update(|window, cx| window.draw(cx).clear(cx));
        shell.update_in(&mut window, |shell, window, cx| {
            shell.history.update(cx, |history, cx| {
                history.history.selection.select(0, false, false);
                let files = (0..101).map(|index| Change {
                    path: GitPath::new(format!("file-{index:03}").into_bytes()),
                    original: None,
                    kind: ChangeKind::Tracked,
                    index: b'.',
                    worktree: b'M',
                    submodule: None,
                });
                history.commit_paths = Some(Ok(files.collect()));
                window.focus(&history.lists.files, cx);
                let end = KeyDownEvent {
                    keystroke: gpui::Keystroke::parse("end").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                history.history_files_key(&end, window, cx);
                let query = history.review_query(cx).unwrap();
                assert_eq!(query.path().bytes(), b"file-100");
            });
        });
        window.update(|window, cx| window.draw(cx).clear(cx));
    }
}
