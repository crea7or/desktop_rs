use super::*;
use crate::controls::{Octicon, change_status_icon, checkbox, metrics, octicon, path_label};
use desktop_core::{
    ChangeFilter, Commit, ComparisonSide, ConflictSide, DiffQuery, GitPath, HistoryPage,
    HistoryReadError, Inspection,
};
use gpui::{KeyDownEvent, Modifiers, Point, ScrollHandle, ScrollStrategy, UniformListScrollHandle};
use std::collections::BTreeSet;

const MAX_SELECTED_COMMITS: usize = 500;
const MAX_HISTORY_FILES: usize = 100;

#[derive(Clone)]
struct DraggedCommits {
    repository: RepositoryId,
    tip: ObjectId,
    commits: Vec<ObjectId>,
    parent: Option<ObjectId>,
    colors: Palette,
}

impl Render for DraggedCommits {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(self.colors.surface)
            .border_1()
            .border_color(self.colors.accent)
            .rounded_md()
            .px_2()
            .py_1()
            .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
            .child(if self.commits.len() == 1 {
                format!("Commit {}", self.commits[0].short())
            } else {
                format!("{} commits", self.commits.len())
            })
    }
}

/// Bounds of History's resizable changed-file list.
pub(super) const COMMIT_FILES_MIN: f32 = 160.;
pub(super) const COMMIT_FILES_MAX: f32 = 600.;

pub(super) struct InspectionLists {
    changes: FocusHandle,
    commits: FocusHandle,
    files: FocusHandle,
    change_scroll: UniformListScrollHandle,
    commit_scroll: UniformListScrollHandle,
    file_scroll: ScrollHandle,
}

impl InspectionLists {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        Self {
            changes: cx.focus_handle(),
            commits: cx.focus_handle(),
            files: cx.focus_handle(),
            change_scroll: UniformListScrollHandle::new(),
            commit_scroll: UniformListScrollHandle::new(),
            file_scroll: ScrollHandle::new(),
        }
    }
}

#[derive(Clone)]
enum RowMenuTarget {
    Changes,
    /// Desktop's menu on the changes list header: discard or stash everything.
    ChangesHeader,
    Commits,
    HistoryFile(GitPath),
}

pub(super) struct RowMenu {
    target: RowMenuTarget,
    pub(super) position: Point<Pixels>,
}

impl RowMenu {
    pub(super) fn title(&self) -> &'static str {
        match self.target {
            RowMenuTarget::Changes => "Changed file actions",
            RowMenuTarget::ChangesHeader => "Changes actions",
            RowMenuTarget::Commits => "Commit actions",
            RowMenuTarget::HistoryFile(_) => "Committed file actions",
        }
    }
}

fn navigation_row(key: &str, current: Option<usize>, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    match key {
        "up" => Some(current.map_or(last, |row| row.saturating_sub(1))),
        "down" => Some(current.map_or(0, |row| (row + 1).min(last))),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

fn wants_row_menu(event: &KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "menu" | "contextmenu")
        || (event.keystroke.key == "f10" && event.keystroke.modifiers.shift)
}

#[derive(Default)]
pub(super) struct HistoryNavigation {
    page: Option<HistoryPage>,
    error: Option<String>,
    task: Option<(Task<()>, CancelToken)>,
    selection: CommitSelection,
    show_metadata: bool,
    author_avatar: Option<(ObjectId, Arc<gpui::RenderImage>)>,
    avatar_read: Option<CancelToken>,
    /// Commit-list avatars by GitHub user id; `None` while loading or when unavailable.
    pub(super) avatars: std::collections::HashMap<u64, Option<Arc<gpui::RenderImage>>>,
    avatar_batch: Option<CancelToken>,
}

/// The GitHub user id in a numeric no-reply address (`123+login@users.noreply.github.com`).
/// Only such an address identifies an author without an email lookup that would send
/// repository data to a provider.
/// A commit author's avatar: the GitHub image when one is cached, otherwise the initial on a
/// colour derived from the email, as Desktop shows before an avatar loads.
pub(super) fn author_avatar(
    name: &str,
    email: &str,
    size: f32,
    image: Option<Arc<gpui::RenderImage>>,
) -> gpui::AnyElement {
    if let Some(image) = image {
        return gpui::img(image)
            .flex_none()
            .size(px(size))
            .rounded_full()
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element();
    }
    let initial = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let hue = email.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    }) % 360;
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size * 0.56).round()))
        .font_weight(gpui::FontWeight::BOLD)
        .bg(gpui::hsla(hue as f32 / 360., 0.45, 0.45, 1.))
        .text_color(gpui::white())
        .child(gpui::Text::new_inaccessible(initial.into()))
        .into_any_element()
}

/// Desktop's `getAvatarUsersForCommit`: the author, each `Co-authored-by` trailer, then the
/// committer when it is someone else and not GitHub's web-flow identity. One entry per email.
pub(super) fn avatar_users(commit: &desktop_core::Commit) -> Vec<(String, String)> {
    let mut people = vec![(commit.author.clone(), commit.author_email.clone())];
    for (key, value) in &commit.trailers {
        if !key.eq_ignore_ascii_case("Co-authored-by") {
            continue;
        }
        if let Some((name, rest)) = value.split_once('<')
            && let Some(email) = rest.strip_suffix('>')
        {
            people.push((name.trim().to_owned(), email.trim().to_owned()));
        }
    }
    if commit.committer_email != "noreply@github.com" {
        people.push((commit.committer.clone(), commit.committer_email.clone()));
    }
    let mut seen = std::collections::HashSet::new();
    people.retain(|(_, email)| seen.insert(email.to_lowercase()));
    people
}

/// Desktop's AvatarStack: up to three 16px avatars, each overlapping the previous by 11px,
/// with a ring in the background it sits on.
pub(super) fn avatar_stack(
    people: &[(String, String)],
    ring: gpui::Hsla,
    image: impl Fn(usize, &str) -> Option<Arc<gpui::RenderImage>>,
) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .children(
            people
                .iter()
                .take(3)
                .enumerate()
                .map(|(position, (name, email))| {
                    div()
                        .flex_none()
                        .rounded_full()
                        .when(position > 0, |avatar| {
                            avatar.ml(px(-11.)).border_1().border_color(ring)
                        })
                        .child(author_avatar(name, email, 16., image(position, email)))
                }),
        )
}

/// Desktop's CommitAttribution: one name, two names, or how many people.
pub(super) fn attribution(people: &[(String, String)]) -> String {
    match people {
        [(only, _)] => only.clone(),
        [(first, _), (second, _)] => format!("{first}, {second}"),
        _ => format!("{} people", people.len()),
    }
}

pub(super) fn noreply_user(email: &str) -> Option<u64> {
    let (id, login) = email
        .strip_suffix("@users.noreply.github.com")?
        .split_once('+')?;
    let id = id.parse::<u64>().ok().filter(|id| *id > 0)?;
    (!login.is_empty()
        && login
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
    .then_some(id)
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

impl HistoryNavigation {
    fn commit_at<'a>(&'a self, current: &'a HistoryPage, index: usize) -> Option<&'a Commit> {
        index
            .checked_sub(current.offset)
            .and_then(|row| current.commits.get(row))
    }
}

impl Shell {
    fn valid_history_drop(&self, dragged: &DraggedCommits, editing: bool) -> bool {
        self.can_navigate_inspection(Tab::History)
            && self.active == Some(dragged.repository)
            && self.inspection().is_some_and(|inspection| {
                inspection.operation.is_none()
                    && inspection.status.head.as_ref() == Some(&dragged.tip)
                    && inspection.status.branch.is_some()
                    && inspection.status.changes.is_empty()
                    && (!editing || self.comparison.is_none())
            })
    }

    pub(super) fn selected_visible_changes(&self, cx: &App) -> Vec<Change> {
        let Some(inspection) = self.inspection() else {
            return Vec::new();
        };
        let query = self.changes_filter.read(cx).value().to_lowercase();
        let mut selected = Vec::new();
        let mut focused = None;
        for change in &inspection.status.changes {
            if self.changes.matches(change, &query) {
                if self.changes.highlighted.contains(&change.path) {
                    selected.push(change.clone());
                }
                if self.changes.focused.as_ref() == Some(&change.path) {
                    focused = Some(change);
                }
            }
        }
        if selected.is_empty()
            && let Some(focused) = focused
            && self.changes.highlighted.is_empty()
        {
            selected.push(focused.clone());
        }
        selected
    }

    fn toggle_selected_change_inclusion(&mut self, changes: &[Change], cx: &mut Context<Self>) {
        let include = changes
            .iter()
            .any(|change| !self.changes.includes(change) || self.has_partial(&change.path));
        for change in changes {
            self.set_change_inclusion(change.path.clone(), include);
        }
        cx.notify();
    }

    pub(super) fn restore_history_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::History
            && self.history.selection.rows.len() == 1
            && self.review.query.is_none()
            && let Some(path) = self
                .commit_paths
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .and_then(|paths| paths.first())
                .map(|change| change.path.clone())
        {
            self.open_commit_path(path, false, window, cx);
        }
    }

    pub(super) fn row_menu_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let Some(menu) = &self.row_menu else {
            return div().into_any_element();
        };
        let Some(inspection) = self.inspection() else {
            return div().into_any_element();
        };
        let active = self.local_task.is_none() && self.folder_prompt.is_none() && !self.quitting;
        let panel = div().flex().flex_col().min_w_0();
        match &menu.target {
            RowMenuTarget::ChangesHeader => {
                let has_changes = !inspection.status.changes.is_empty();
                let clean_state = inspection.operation.is_none();
                panel
                    .when(cfg!(windows), |panel| {
                        panel.child(self.inspection_action(
                            "discard-all-changes",
                            "Discard all changes…",
                            active && has_changes && clean_state,
                            colors,
                            cx.listener(|this, _, window, cx| {
                                let source = if this.inspection().is_some_and(|inspection| {
                                    inspection.status.changes.iter().any(Change::is_staged)
                                }) {
                                    desktop_core::DiscardSource::Head
                                } else {
                                    desktop_core::DiscardSource::Index
                                };
                                this.dismiss_row_menu(window, cx);
                                this.preview_discard_files(source, true, window, cx);
                            }),
                        ))
                    })
                    .child(self.inspection_action(
                        "stash-all-changes",
                        "Stash all changes…",
                        active && has_changes && clean_state && inspection.status.branch.is_some(),
                        colors,
                        cx.listener(|this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.open_local_tools(window, cx);
                        }),
                    ))
                    .into_any_element()
            }
            RowMenuTarget::Changes => {
                if let Some(change) = inspection
                    .status
                    .changes
                    .iter()
                    .find(|change| self.changes.focused.as_ref() == Some(&change.path))
                {
                    self.change_file_actions(inspection, change, active, colors, cx)
                } else {
                    panel
                        .child("The selected file is unavailable.")
                        .into_any_element()
                }
            }
            RowMenuTarget::Commits => {
                let commits: Vec<_> = self
                    .current_history()
                    .into_iter()
                    .flat_map(|page| {
                        self.history
                            .selection
                            .rows
                            .iter()
                            .filter_map(|row| self.history.commit_at(page, *row))
                    })
                    .collect();
                if commits.is_empty() {
                    return panel
                        .child("The selected commits are unavailable.")
                        .into_any_element();
                }
                let hashes = commits
                    .iter()
                    .map(|commit| commit.id.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let summaries = commits
                    .iter()
                    .map(|commit| commit.summary.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let single = commits.len() == 1;
                let can_replay = active
                    && inspection.operation.is_none()
                    && inspection.status.branch.is_some()
                    && inspection.status.changes.is_empty()
                    && commits.len() <= 32;
                let ordered: Vec<_> = commits
                    .iter()
                    .rev()
                    .map(|commit| commit.id.clone())
                    .collect();
                let cherry_pick = ordered.clone();
                let reorder = ordered.clone();
                let squash = ordered;
                let base = commits
                    .last()
                    .and_then(|commit| commit.parents.first())
                    .cloned();
                let can_edit = can_replay && self.comparison.is_none();
                let reorder_targets: Vec<_> = self
                    .current_history()
                    .into_iter()
                    .flat_map(|page| {
                        page.commits
                            .iter()
                            .take(32usize.saturating_sub(page.offset))
                    })
                    .filter(|commit| !reorder.contains(&commit.id) && commit.parents.len() == 1)
                    .map(|commit| (commit.id.clone(), commit.summary.clone()))
                    .collect();
                let revert = commits[0].id.clone();
                panel
                    .child(self.inspection_action(
                        "menu-copy-commits", if single { "Copy SHA" } else { "Copy SHAs" }, active, colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(hashes.clone()));
                        }),
                    ))
                    .child(self.inspection_action(
                        "menu-copy-commit-summaries", if single { "Copy commit summary" } else { "Copy commit summaries" }, active, colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(summaries.clone()));
                        }),
                    ))
                    .child(self.inspection_action(
                        "menu-cherry-pick", "Cherry-pick commits…", can_replay, colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.open_history_destination(super::operations::HistoryDestination::CherryPick {
                                commits: cherry_pick.clone(), base: base.clone(),
                            }, window, cx);
                        }),
                    ))
                    .child(self.inspection_action(
                        "menu-reorder-commits", "Reorder commits…", can_edit, colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.open_history_destination(super::operations::HistoryDestination::Reorder {
                                commits: reorder.clone(), targets: reorder_targets.clone(),
                            }, window, cx);
                        }),
                    ))
                    .when(!single, |panel| panel.child(self.inspection_action(
                        "menu-squash-commits", "Squash selected commits…", can_edit, colors,
                        cx.listener(move |this, _, window, cx| {
                            let mut commits = squash.clone();
                            let Some(onto) = commits.pop() else { return };
                            this.dismiss_row_menu(window, cx);
                            this.preview_history_edit(desktop_core::HistoryEdit::Squash { commits, onto }, window, cx);
                        }),
                    )))
                    .when(single, |panel| panel.child(self.inspection_action(
                        "menu-revert-commit", "Revert changes in commit…", can_replay, colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.preview_replay(desktop_core::ReplayKind::Revert, vec![revert.clone()], window, cx);
                        }),
                    )))
                    .when(single, |panel| {
                        let id = &commits[0].id;
                        let at_head = inspection.status.head.as_ref() == Some(id);
                        let can_write = active && inspection.operation.is_none();
                        let can_undo = at_head
                            && inspection.status.branch.is_some()
                            && commits[0].parents.len() <= 1
                            && inspection.status.changes.iter().all(|change| !change.is_staged())
                            && self.current_history().is_some_and(|page| page.local_only.contains(id));
                        let start = id.clone();
                        let detach = id.clone();
                        let reset = id.clone();
                        panel
                            .child(self.inspection_action(
                                "menu-create-at-commit", "Create branch or tag here…", can_write, colors,
                                cx.listener(move |this, _, window, cx| {
                                    this.dismiss_row_menu(window, cx);
                                    this.open_tools_at_commit(&start, window, cx);
                                }),
                            ))
                            .when(!at_head, |menu| menu.child(self.inspection_action(
                                "menu-checkout-commit", "Checkout commit…", can_write, colors,
                                cx.listener(move |this, _, window, cx| {
                                    this.dismiss_row_menu(window, cx);
                                    this.confirm_local(
                                        desktop_core::LocalAction::Detach(detach.clone()),
                                        format!("Detach HEAD at {}. Create a branch to keep subsequent commits reachable.", detach.short()),
                                        window,
                                        cx,
                                    );
                                }),
                            )))
                            .when(can_undo, |menu| menu.child(self.inspection_action(
                                "menu-undo-commit", "Undo latest local commit…", can_write, colors,
                                cx.listener(|this, _, window, cx| {
                                    this.dismiss_row_menu(window, cx);
                                    this.preview_undo_commit(window, cx);
                                }),
                            )))
                            .when(!at_head && inspection.status.upstream.is_none(), |menu| menu.child(self.inspection_action(
                                "menu-reset-commit", "Reset to commit…",
                                can_write && inspection.status.branch.is_some() && inspection.status.changes.iter().all(|change| !change.is_staged()),
                                colors,
                                cx.listener(move |this, _, window, cx| {
                                    this.dismiss_row_menu(window, cx);
                                    this.preview_reset(reset.clone(), window, cx);
                                }),
                            )))
                    })
                    .into_any_element()
            }
            RowMenuTarget::HistoryFile(path) => {
                let open = path.clone();
                let reveal = path.clone();
                let compare = path.clone();
                let relative = std::str::from_utf8(path.bytes()).ok().map(str::to_owned);
                panel
                    .when(self.comparison.is_some(), |menu| {
                        menu.child(self.inspection_action(
                            "menu-compare-committed-file",
                            "Compare file",
                            active,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.dismiss_row_menu(window, cx);
                                this.open_commit_path(compare.clone(), true, window, cx);
                            }),
                        ))
                    })
                    .child(self.inspection_action(
                        "menu-open-committed-file",
                        "Open working file",
                        active,
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.launch_local_path(Some(open.clone()), false, window, cx);
                        }),
                    ))
                    .child(self.inspection_action(
                        "menu-reveal-committed-file",
                        "Reveal working file",
                        active,
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.launch_local_path(Some(reveal.clone()), true, window, cx);
                        }),
                    ))
                    .when_some(relative, |menu, relative| {
                        let absolute = inspection
                            .worktree
                            .root
                            .join(&relative)
                            .to_string_lossy()
                            .into_owned();
                        menu.child(self.inspection_action(
                            "menu-copy-committed-file-path",
                            "Copy relative path",
                            active,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.dismiss_row_menu(window, cx);
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    relative.clone(),
                                ));
                            }),
                        ))
                        .child(self.inspection_action(
                            "menu-copy-committed-file-absolute",
                            "Copy absolute path",
                            active,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.dismiss_row_menu(window, cx);
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    absolute.clone(),
                                ));
                            }),
                        ))
                    })
                    .into_any_element()
            }
        }
    }

    fn can_navigate_inspection(&self, tab: Tab) -> bool {
        self.tab == tab
            && self.overlay.is_none()
            && self.folder_prompt.is_none()
            && self.local_task.is_none()
            && !self.quitting
    }

    fn show_row_menu(
        &mut self,
        target: RowMenuTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.row_menu = Some(RowMenu { target, position });
        self.open(Overlay::RowMenu, window, cx);
        cx.defer_in(window, |this, window, cx| {
            if this.overlay == Some(Overlay::RowMenu) {
                window.focus(&this.overlay_focus, cx);
            }
        });
    }

    fn dismiss_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay == Some(Overlay::RowMenu) {
            self.dismiss(window, cx);
        }
    }

    fn select_change(
        &mut self,
        path: &GitPath,
        modifiers: Modifiers,
        context: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_navigate_inspection(Tab::Changes) {
            return;
        }
        let Some(inspection) = self.inspection().cloned() else {
            return;
        };
        let query = self.changes_filter.read(cx).value().to_lowercase();
        let Some(change) = inspection
            .status
            .changes
            .iter()
            .find(|change| change.path == *path && self.changes.matches(change, &query))
        else {
            return;
        };
        let already_focused = self.changes.focused.as_ref() == Some(path);
        if context.is_some() && self.changes.highlighted.contains(path) {
            self.changes.focused = Some(path.clone());
        } else {
            let visible = if modifiers.shift {
                inspection
                    .status
                    .changes
                    .iter()
                    .filter(|change| self.changes.matches(change, &query))
                    .map(|change| change.path.clone())
                    .collect()
            } else {
                Vec::new()
            };
            self.changes.highlight(
                path,
                &visible,
                modifiers.shift,
                modifiers.control || modifiers.platform,
            );
        }
        window.focus(&self.inspection_lists.changes, cx);
        if !already_focused || self.review.query.is_none() {
            self.open_review(
                DiffQuery::Worktree {
                    head: inspection.status.head.clone(),
                    change: change.clone(),
                    conflict: ConflictSide::default(),
                },
                window,
                cx,
            );
        }
        if let Some(position) = context {
            self.show_row_menu(RowMenuTarget::Changes, position, window, cx);
        }
        cx.notify();
    }

    fn changes_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_navigate_inspection(Tab::Changes)
            || !self.inspection_lists.changes.is_focused(window)
        {
            return;
        }
        let Some(inspection) = self.inspection().cloned() else {
            return;
        };
        let query = self.changes_filter.read(cx).value();
        let rows = self
            .changes
            .visible(&inspection.status.changes, &query)
            .rows;
        let current = rows.iter().position(|index| {
            self.changes.focused.as_ref() == Some(&inspection.status.changes[*index].path)
        });
        let key = &event.keystroke;
        if wants_row_menu(event) {
            if let Some(index) = current.or_else(|| (!rows.is_empty()).then_some(0)) {
                self.select_change(
                    &inspection.status.changes[rows[index]].path,
                    Modifiers::default(),
                    Some(point(px(18.), px(145.))),
                    window,
                    cx,
                );
            }
        } else if key.key == "space" && (key.modifiers.control || key.modifiers.platform) {
            if let Some(row) = current {
                self.select_change(
                    &inspection.status.changes[rows[row]].path,
                    key.modifiers,
                    None,
                    window,
                    cx,
                );
            }
        } else if key.key == "space" && !rows.is_empty() {
            let selected = self.selected_visible_changes(cx);
            let selected = if selected.is_empty() {
                if current.is_some() {
                    return;
                }
                let first = &inspection.status.changes[rows[0]];
                self.select_change(&first.path, Modifiers::default(), None, window, cx);
                vec![first.clone()]
            } else {
                selected
            };
            self.toggle_selected_change_inclusion(&selected, cx);
        } else if key.key == "a"
            && (key.modifiers.control || key.modifiers.platform)
            && !rows.is_empty()
        {
            let first = &inspection.status.changes[rows[current.unwrap_or(0)]].path;
            self.select_change(first, Modifiers::default(), None, window, cx);
            self.changes.highlighted = rows
                .iter()
                .map(|index| inspection.status.changes[*index].path.clone())
                .collect();
            cx.notify();
        } else if let Some(row) = navigation_row(key.key.as_str(), current, rows.len())
            .or_else(|| (key.key == "enter" && !rows.is_empty()).then_some(current.unwrap_or(0)))
        {
            let change = &inspection.status.changes[rows[row]];
            if key.key != "enter"
                && !key.modifiers.shift
                && (key.modifiers.control || key.modifiers.platform)
            {
                self.changes.focused = Some(change.path.clone());
                self.open_review(
                    DiffQuery::Worktree {
                        head: inspection.status.head.clone(),
                        change: change.clone(),
                        conflict: ConflictSide::default(),
                    },
                    window,
                    cx,
                );
            } else {
                self.select_change(&change.path, key.modifiers, None, window, cx);
            }
            self.inspection_lists
                .change_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn show_commit_menu(
        &mut self,
        row: usize,
        id: &ObjectId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_navigate_inspection(Tab::History) {
            return;
        }
        let Some(page) = self.current_history() else {
            return;
        };
        if page.commits.get(row).is_none_or(|commit| &commit.id != id) {
            return;
        }
        let absolute = page.offset + row;
        if self.history.selection.rows.contains(&absolute) {
            self.history.selection.cursor = Some(absolute);
        } else {
            self.select_commit(row, id, Modifiers::default(), window, cx);
        }
        window.focus(&self.inspection_lists.commits, cx);
        self.show_row_menu(RowMenuTarget::Commits, position, window, cx);
    }

    fn commits_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_navigate_inspection(Tab::History)
            || !self.inspection_lists.commits.is_focused(window)
        {
            return;
        }
        let Some(page) = self.current_history() else {
            return;
        };
        let count = page.commits.len();
        let current = self
            .history
            .selection
            .cursor
            .and_then(|row| row.checked_sub(page.offset))
            .filter(|row| *row < count);
        let key = &event.keystroke;
        if wants_row_menu(event) {
            let row = current.unwrap_or(0);
            if let Some(commit) = page.commits.get(row) {
                let id = commit.id.clone();
                self.show_commit_menu(row, &id, point(px(18.), px(145.)), window, cx);
            }
        } else if matches!(key.key.as_str(), "enter" | "space") && count > 0 {
            let row = current.unwrap_or(0);
            let id = page.commits[row].id.clone();
            self.select_commit(row, &id, key.modifiers, window, cx);
            self.inspection_lists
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
                self.history.selection.cursor = Some(page.offset + row);
                cx.notify();
            } else {
                let id = page.commits[row].id.clone();
                self.select_commit(row, &id, key.modifiers, window, cx);
            }
            self.inspection_lists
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
        if !self.can_navigate_inspection(Tab::History)
            || !self.inspection_lists.files.is_focused(window)
        {
            return;
        }
        let Some(Ok(paths)) = &self.commit_paths else {
            return;
        };
        let count = paths.len().min(MAX_HISTORY_FILES);
        let current = self.review.query.as_ref().and_then(|query| {
            paths
                .iter()
                .take(count)
                .position(|change| &change.path == query.path())
        });
        if wants_row_menu(event) {
            if let Some(change) = paths.get(current.unwrap_or(0)) {
                let path = change.path.clone();
                self.show_row_menu(
                    RowMenuTarget::HistoryFile(path),
                    point(px(self.settings.sidebar as f32 + 12.), px(190.)),
                    window,
                    cx,
                );
            }
        } else if !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.platform
            && let Some(row) =
                navigation_row(event.keystroke.key.as_str(), current, count).or_else(|| {
                    (event.keystroke.key == "enter" && count > 0).then_some(current.unwrap_or(0))
                })
        {
            let path = paths[row].path.clone();
            self.open_commit_path(path, false, window, cx);
            self.inspection_lists.file_scroll.scroll_to_item(row);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    pub(super) fn registration(&self, id: RepositoryId) -> Option<&Registration> {
        self.services
            .repositories
            .as_ref()?
            .registrations
            .iter()
            .find(|registration| registration.id == id)
    }

    pub(super) fn inspection(&self) -> Option<&Arc<Inspection>> {
        match self.session.state() {
            SessionState::Active(_, snapshot) => snapshot.inspection.as_ref(),
            _ => None,
        }
    }

    pub(super) fn current_branch_label(&self) -> String {
        let Some(inspection) = self.inspection() else {
            return if self.services.repositories.is_some() {
                "References".into()
            } else {
                self.branch.into()
            };
        };
        match (&inspection.status.branch, &inspection.status.head) {
            (Some(branch), Some(_)) => branch.clone(),
            (Some(branch), None) => format!("{branch} (unborn)"),
            (None, Some(head)) => format!("Detached HEAD · {}", head.short()),
            (None, None) => "HEAD".into(),
        }
    }

    pub(super) fn cancel_commit_details(&mut self) {
        self.history.selection = CommitSelection::default();
        self.history.show_metadata = false;
        self.cancel_commit_paths();
    }

    fn cancel_commit_paths(&mut self) {
        if self.tab == Tab::History {
            self.clear_review();
        }
        if let Some((_, cancel)) = self.commit_task.take() {
            cancel.cancel();
        }
        self.commit_paths = None;
        if let Some(token) = self.history.avatar_read.take() {
            token.cancel();
        }
        self.history.author_avatar = None;
    }

    fn open_commit_path(
        &mut self,
        path: GitPath,
        merge_base: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tab != Tab::History || self.overlay.is_some() || self.folder_prompt.is_some() {
            return;
        }
        if !self.commit_paths.as_ref().is_some_and(|result| {
            result
                .as_ref()
                .is_ok_and(|paths| paths.iter().any(|change| change.path == path))
        }) {
            return;
        }
        let query = if merge_base {
            let Some(comparison) = &self.comparison else {
                return;
            };
            let range = &comparison.range;
            let (base, tip) = match comparison.side {
                ComparisonSide::Ahead => (&range.base, &range.head),
                ComparisonSide::Behind => (&range.head, &range.base),
            };
            DiffQuery::MergeBase {
                base: base.clone(),
                tip: tip.clone(),
                path,
            }
        } else {
            let Some(page) = self.current_history() else {
                return;
            };
            let commits: Vec<_> = self
                .history
                .selection
                .rows
                .iter()
                .filter_map(|row| self.history.commit_at(page, *row))
                .collect();
            match commits.as_slice() {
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
                    self.notice = Some("Select one commit or a consecutive first-parent range to review a file diff.".into());
                    cx.notify();
                    return;
                }
            }
        };
        self.open_review(query, window, cx);
    }

    pub(super) fn reset_history(&mut self) {
        if let Some((_, cancel)) = self.history.task.take() {
            cancel.cancel();
        }
        if let Some(batch) = self.history.avatar_batch.take() {
            batch.cancel();
        }
        // Avatars outlive the page they were read for; unfinished reads are retried.
        let mut avatars = std::mem::take(&mut self.history.avatars);
        avatars.retain(|_, image| image.is_some());
        self.history = HistoryNavigation {
            avatars,
            ..HistoryNavigation::default()
        };
        self.cancel_commit_details();
        if self.tab == Tab::History {
            self.clear_review();
        }
    }

    /// Reads the avatars of the visible page's authors, as Desktop's commit list shows them.
    pub(super) fn request_history_avatars(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        const BATCH: usize = 24;
        if self.history.avatar_batch.is_some() {
            return;
        }
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let author = self
            .commit_author
            .as_ref()
            .and_then(|(_, person)| person.as_ref())
            .and_then(|person| noreply_user(&person.email));
        let history = if self.tab == Tab::History {
            self.current_history()
        } else {
            None
        };
        let mut wanted = Vec::new();
        for id in author.into_iter().chain(
            history
                .into_iter()
                .flat_map(|page| page.commits.iter())
                .filter_map(|commit| noreply_user(&commit.author_email)),
        ) {
            if !self.history.avatars.contains_key(&id) && !wanted.contains(&id) {
                wanted.push(id);
                if wanted.len() == BATCH {
                    break;
                }
            }
        }
        if wanted.is_empty() {
            return;
        }
        for id in &wanted {
            self.history.avatars.insert(*id, None);
        }
        let token = CancelToken::default();
        let read = token.clone();
        self.history.avatar_batch = Some(token.clone());
        let worker = cx.background_spawn(async move {
            wanted
                .into_iter()
                .map(|id| {
                    if read.is_cancelled() {
                        return (id, None);
                    }
                    let source = format!("https://avatars.githubusercontent.com/u/{id}");
                    let image = service
                        .avatar("https://github.com", &source, &read)
                        .ok()
                        .and_then(super::image_review::decode_avatar);
                    (id, image)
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
                shell.history.avatars.extend(results);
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

    fn current_history(&self) -> Option<&HistoryPage> {
        self.history.page.as_ref().or_else(|| self.first_history())
    }

    /// Appends the next batch of commits, as Desktop's history list does near its end.
    fn load_more_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some()
            || self.folder_prompt.is_some()
            || self.quitting
            || self.history.task.is_some()
        {
            return;
        }
        let cursor = self.current_history().and_then(|page| page.next.clone());
        let registration = self
            .active
            .and_then(|repository| self.registration(repository))
            .cloned();
        let service = self
            .services
            .repositories
            .as_ref()
            .map(|access| Arc::clone(&access.service));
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
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.history.task.take();
                match result {
                    Ok(page) => {
                        let previous = shell.current_history().cloned();
                        shell.history.page = Some(match previous {
                            Some(previous)
                                if previous.offset + previous.commits.len() == page.offset =>
                            {
                                let mut local_only = previous.local_only;
                                local_only.extend(page.local_only);
                                HistoryPage {
                                    commits: previous
                                        .commits
                                        .iter()
                                        .chain(page.commits.iter())
                                        .cloned()
                                        .collect(),
                                    offset: previous.offset,
                                    next: page.next,
                                    local_only,
                                }
                            }
                            _ => page,
                        });
                        shell.discard_unavailable_selection();
                    }
                    Err(HistoryReadError::Stale) => {
                        if shell.comparison.is_some() {
                            shell.invalidate_comparison();
                        } else {
                            shell.reset_history();
                            shell.notice =
                                Some("History changed. Returning to the first page.".into());
                        }
                        shell.refresh(window, cx);
                    }
                    Err(HistoryReadError::Failed(error)) => shell.history.error = Some(error),
                }
                cx.notify();
            });
        });
        self.history.task = Some((task, cancel));
        cx.notify();
    }

    fn discard_unavailable_selection(&mut self) {
        if let Some(page) = self.current_history()
            && self
                .history
                .selection
                .rows
                .iter()
                .any(|row| self.history.commit_at(page, *row).is_none())
        {
            self.cancel_commit_details();
        }
    }

    /// Desktop opens Changes on the first changed file and History on the newest commit.
    /// Selecting them here keeps keyboard focus where it was.
    pub(super) fn select_default_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || self.folder_prompt.is_some() || self.quitting {
            return;
        }
        let focus = window.focused(cx);
        match self.tab {
            Tab::Changes => {
                if self.changes.focused.is_some() || self.review.query.is_some() {
                    return;
                }
                let query = self.changes_filter.read(cx).value().to_lowercase();
                let Some(path) = self.inspection().and_then(|inspection| {
                    inspection
                        .status
                        .changes
                        .iter()
                        .find(|change| self.changes.matches(change, &query))
                        .map(|change| change.path.clone())
                }) else {
                    return;
                };
                self.select_change(&path, Modifiers::default(), None, window, cx);
            }
            Tab::History => {
                if !self.history.selection.rows.is_empty() {
                    return;
                }
                let Some(id) = self
                    .current_history()
                    .filter(|page| page.offset == 0)
                    .and_then(|page| page.commits.first())
                    .map(|commit| commit.id.clone())
                else {
                    return;
                };
                self.select_commit(0, &id, Modifiers::default(), window, cx);
            }
        }
        match focus {
            Some(focus) => window.focus(&focus, cx),
            None => window.focus(&self.root_focus, cx),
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
        if self.overlay.is_some() || self.folder_prompt.is_some() || self.quitting {
            return;
        }
        let current = self
            .current_history()
            .filter(|page| page.commits.get(row).is_some_and(|commit| &commit.id == id))
            .cloned();
        let registration = self
            .active
            .and_then(|repository| self.registration(repository))
            .cloned();
        let service = self
            .services
            .repositories
            .as_ref()
            .map(|access| Arc::clone(&access.service));
        let (Some(current), Some(registration), Some(service)) = (current, registration, service)
        else {
            return;
        };
        let previous = self.history.selection.clone();
        let selected = self.history.selection.select(
            current.offset + row,
            modifiers.shift,
            modifiers.control || modifiers.platform,
        );
        let commits = selected
            .then(|| {
                self.history
                    .selection
                    .rows
                    .iter()
                    .map(|index| self.history.commit_at(&current, *index).cloned())
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        let Some(commits) = commits else {
            self.history.selection = previous;
            self.notice = Some("Select up to 500 commits from nearby History pages.".into());
            cx.notify();
            return;
        };
        self.notice = None;
        self.history.show_metadata = false;
        self.cancel_commit_paths();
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
            service.changed_paths(&registration, &commits, &worker_cancel)
        });
        let completion_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            if completion_cancel.is_cancelled() {
                return;
            }
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.commit_paths = Some(result);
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
        // Only an explicit GitHub numeric no-reply address can identify a local author
        // without making an email lookup that sends repository data to a provider.
        let Some(id) = noreply_user(&commit.author_email) else {
            return;
        };
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let key = commit.id.clone();
        let source = format!("https://avatars.githubusercontent.com/u/{id}");
        let token = CancelToken::default();
        let read = token.clone();
        self.history.avatar_read = Some(token.clone());
        let worker = cx.background_spawn(async move {
            let bytes = service.avatar("https://github.com", &source, &read).ok()?;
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

    pub(super) fn inspect_view(
        &self,
        inspection: &Arc<Inspection>,
        colors: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let active = self.overlay.is_none()
            && self.folder_prompt.is_none()
            && !self.quitting
            && self.local_task.is_none();
        let (sidebar, detail) = match self.tab {
            Tab::Changes => {
                let files = self.change_view(inspection, active, colors, cx);
                let review = if inspection.status.changes.is_empty() {
                    self.no_changes_view(inspection, active, colors, cx)
                } else {
                    self.review_view(active, colors, cx)
                };
                let sidebar = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(files)
                    .child(self.local_commit_form(active, colors, cx))
                    .into_any_element();
                (sidebar, review)
            }
            Tab::History => {
                let error = inspection
                    .history_error
                    .as_ref()
                    .filter(|_| self.comparison.is_none());
                let (list, details) = match self.current_history().filter(|_| error.is_none()) {
                    Some(page) => self.history_view(page, active, colors, window, cx),
                    None => (div().into_any_element(), div().into_any_element()),
                };
                // Desktop pads the compare form; the commit list runs edge to edge.
                let sidebar = div()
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
                                    .child(status(
                                        "history-unavailable",
                                        error.clone(),
                                        true,
                                        colors,
                                    ))
                                    .child(self.command_button(
                                        "retry-history",
                                        "Retry history",
                                        Command::Refresh,
                                        colors,
                                        cx,
                                    ))
                            }),
                    )
                    .child(list)
                    .into_any_element();
                (sidebar, details)
            }
        };
        div()
            .id("inspection")
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .when_some(inspection.operation.as_ref(), |panel, operation| {
                use desktop_core::OperationPhase::*;
                let title = operation.kind.label();
                let message = match operation.phase {
                    InProgress => format!("{title} in progress"),
                    Conflicts => format!("{title} has {} unresolved paths", operation.conflicts),
                    AwaitingContinuation if operation.native_actions => {
                        format!("{title} is ready to continue")
                    }
                    AwaitingContinuation => format!("{title} is awaiting continuation in Git"),
                    Uncertain => format!("{title} needs inspection"),
                };
                panel
                    .child(status("in-progress-operation", message, false, colors).p_2())
                    .when_some(operation.recursive_pull.clone(), |panel, record| {
                        let resume = record.clone();
                        panel.child(div().flex().gap_2()
                            .child(button("resume-recursive-pull", "Resume recursive pull…", active, colors,
                                cx.listener(move |this, _, window, cx| this.confirm_local(
                                    desktop_core::LocalAction::ResumeRecursivePull(resume.clone()),
                                    "Verify the current branch and resume the reviewed submodule checkouts.".into(), window, cx))))
                            .child(button("dismiss-recursive-pull", "Clear pull record…", active, colors,
                                cx.listener(move |this, _, window, cx| this.confirm_local(
                                    desktop_core::LocalAction::DismissRecursivePull(record.clone()),
                                    "Discard the record of pending steps. Current Git commits and checkouts stay in place.".into(),
                                    window, cx))))
                        )
                    })
                    .when_some(operation.records.clone(), |panel, records| {
                        panel.child(button(
                            "acknowledge-operation", "Clear operation record…", active, colors,
                            cx.listener(move |this, _, window, cx| {
                                this.confirm_local(
                                    desktop_core::LocalAction::AcknowledgeOperation(records.clone()),
                                    "Git has no active operation. Clear the app’s record after reviewing the current branch and Changes. This leaves commits, working files and recovery refs in place.".into(),
                                    window, cx,
                                );
                            }),
                        ))
                    })
                    .when_some(operation.progress, |panel, (current, total)| {
                        panel.child(text!(format!("Step {current} of {total}")))
                    })
                    .when_some(operation.onto.as_ref(), |panel, onto| {
                        panel.child(text!(format!("Rebasing onto {}", onto.short())))
                    })
                    .when(operation.native_actions, |panel| {
                        panel.child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .px_2()
                                .pb_2()
                                .when(
                                    operation.phase == Conflicts
                                        && operation.conflicts > 1
                                        && self.copilot_suggestions_available(),
                                    |actions| actions.child(button(
                                        "suggest-all-conflicts",
                                        "Suggest conflict resolutions…",
                                        active,
                                        colors,
                                        cx.listener(|shell, _, window, cx| {
                                            shell.open_conflict_suggestion(None, window, cx)
                                        }),
                                    )),
                                )
                                .when(operation.phase == Conflicts, |actions| {
                                    actions.child(button(
                                        "review-merge-conflicts",
                                        "Review conflicts",
                                        active,
                                        colors,
                                        cx.listener(|this, _, window, cx| {
                                            let path = this.inspection().and_then(|inspection| {
                                                inspection
                                                    .status
                                                    .changes
                                                    .iter()
                                                    .find(|change| {
                                                        change.kind
                                                            == desktop_core::ChangeKind::Conflicted
                                                    })
                                                    .map(|change| change.path.clone())
                                            });
                                            if let Some(path) = path {
                                                this.run(Command::Changes, window, cx);
                                                this.changes.filters.clear();
                                                this.changes_filter.update(cx, |input, cx| {
                                                    input.set_value("", window, cx)
                                                });
                                                this.select_change(
                                                    &path,
                                                    Modifiers::default(),
                                                    None,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        }),
                                    ))
                                })
                                .when(
                                    operation.phase == AwaitingContinuation
                                        && !operation.skip_available,
                                    |actions| {
                                        actions.child(button(
                                            "continue-operation",
                                            format!("Continue {}…", title.to_lowercase()),
                                            active,
                                            colors,
                                            cx.listener(|this, _, window, cx| {
                                                this.preview_operation_step(
                                                    desktop_core::OperationStep::Continue,
                                                    window,
                                                    cx,
                                                )
                                            }),
                                        ))
                                    },
                                )
                                .when(operation.skip_available, |actions| {
                                    actions.child(button(
                                        "skip-operation-commit",
                                        "Skip current commit…",
                                        active,
                                        colors,
                                        cx.listener(|this, _, window, cx| {
                                            this.preview_operation_step(
                                                desktop_core::OperationStep::Skip,
                                                window,
                                                cx,
                                            )
                                        }),
                                    ))
                                })
                                .when(operation.abort_available, |actions| {
                                    actions.child(button(
                                        "abort-operation",
                                        format!("Abort {}…", title.to_lowercase()),
                                        active,
                                        colors,
                                        cx.listener(|this, _, window, cx| {
                                            this.preview_operation_step(
                                                desktop_core::OperationStep::Abort,
                                                window,
                                                cx,
                                            )
                                        }),
                                    ))
                                }),
                        )
                    })
            })
            .when(
                inspection.operation.as_ref().is_some_and(|operation| {
                    operation.kind == desktop_core::OperationKind::IndexRecovery
                }),
                |panel| {
                    panel.child(button(
                        "review-interrupted-write",
                        "Review interrupted write…",
                        active,
                        colors,
                        cx.listener(|this, _, window, cx| this.open_recovery_review(window, cx)),
                    ))
                },
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        div()
                            .id("sidebar")
                            .w(px(self.settings.sidebar as f32))
                            .flex_none()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(colors.border)
                            .bg(colors.surface)
                            .child(self.repository_tabs(
                                self.overlay.is_none() && !self.quitting,
                                colors,
                                cx,
                            ))
                            .child(sidebar),
                    )
                    .child(self.sidebar_splitter(self.overlay.is_none(), colors, window, cx))
                    .child(detail),
            )
            .into_any_element()
    }

    fn change_view(
        &self,
        inspection: &Arc<Inspection>,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let changes = &inspection.status.changes;
        let query = self.changes_filter.read(cx).value();
        let view = self.changes.visible(changes, &query);
        let hidden_included = view.hidden_included;
        let filtered: Arc<[usize]> = view.rows.into();
        let selected = self.changes.focused.clone();
        let count = filtered.len();
        let total = changes.len();
        let highlighted = self.changes.highlighted.clone();
        let included: Arc<[bool]> = filtered
            .iter()
            .map(|index| self.changes.includes(&changes[*index]))
            .collect();
        // Paths with only some lines chosen show Desktop's mixed box.
        let partial_rows: Vec<bool> = filtered
            .iter()
            .map(|index| self.has_partial(&changes[*index].path))
            .collect();
        let all_included = count > 0
            && included.iter().all(|included| *included)
            && !partial_rows.iter().any(|partial| *partial);
        let inclusion = if all_included {
            ("✓", Toggled::True)
        } else if included.iter().any(|included| *included) {
            ("−", Toggled::Mixed)
        } else {
            (" ", Toggled::False)
        };
        let weak = cx.weak_entity();
        let list = div()
            .id("changed-paths")
            .role(Role::List)
            .aria_label("Changed files")
            .track_focus(&self.inspection_lists.changes)
            .tab_stop(active)
            .focus(|style| style.border_1().border_color(colors.accent))
            .on_key_down(cx.listener(Self::changes_key))
            .flex_1()
            .min_h(px(36.))
            .child(
                uniform_list("real-changes", count, {
                    let inspection = inspection.clone();
                    move |range, _, _| {
                        range
                            .map(|row| {
                                let index = filtered[row];
                                let change = &inspection.status.changes[index];
                                let path = change.path.clone();
                                let is_selected = highlighted.contains(&path);
                                let is_current = selected.as_ref() == Some(&path);
                                let label = format!("{} · {}", change.description(), path);
                                let check_path = path.clone();
                                let check_weak = weak.clone();
                                // Desktop's mixed box: only some lines go into the commit.
                                let partial = included[row] && partial_rows[row];
                                let checked = included[row] && !partial;
                                let inclusion = checkbox(
                                    ("include-change", index),
                                    format!("Include {path} in commit"),
                                    if partial {
                                        Toggled::Mixed
                                    } else if checked {
                                        Toggled::True
                                    } else {
                                        Toggled::False
                                    },
                                    active,
                                    colors,
                                    move |_, _, cx| {
                                        let _ = check_weak.update(cx, |this, cx| {
                                            if this.overlay.is_none()
                                                && this.command_enabled(Command::Changes)
                                            {
                                                this.set_change_inclusion(
                                                    check_path.clone(),
                                                    !checked,
                                                );
                                                cx.notify();
                                            }
                                        });
                                    },
                                )
                                .tab_stop(false);
                                let menu_path = path.clone();
                                let menu_weak = weak.clone();
                                let click_weak = weak.clone();
                                let review = crate::controls::plain_button_frame(
                                    ("change", index),
                                    label,
                                    active,
                                    colors,
                                    move |event, window, cx| {
                                        let _ = click_weak.update(cx, |this, cx| {
                                            this.select_change(
                                                &path,
                                                event.modifiers(),
                                                None,
                                                window,
                                                cx,
                                            );
                                        });
                                    },
                                )
                                .tab_stop(false)
                                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                                    if active {
                                        let _ = menu_weak.update(cx, |this, cx| {
                                            this.select_change(
                                                &menu_path,
                                                Modifiers::default(),
                                                Some(event.position),
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .items_center()
                                .gap_2()
                                .px_1()
                                .rounded_none()
                                .border_0()
                                .bg(gpui::transparent_black())
                                .role(Role::ListItem)
                                .aria_selected(is_selected)
                                .child(path_label(&change.path.to_string(), colors).flex_1())
                                .child(change_status_icon(change, colors));
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .pl(px(10.))
                                    .pr(px(6.))
                                    .h(px(metrics::LIST_ROW_HEIGHT))
                                    .border_b_1()
                                    .border_color(colors.border)
                                    .when(is_selected || is_current, |row| {
                                        row.bg(if is_current {
                                            colors.selected
                                        } else {
                                            colors.selected.opacity(0.6)
                                        })
                                    })
                                    .when(!is_selected && !is_current, |row| {
                                        row.hover(|s| s.bg(colors.hover))
                                    })
                                    .child(inclusion)
                                    .child(review)
                            })
                            .collect()
                    }
                })
                .track_scroll(&self.inspection_lists.change_scroll)
                .size_full(),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .p_2()
            // Desktop's filter row: the filter options button, then the path filter.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(self.change_filter_button(active, colors, cx))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.changes_filter)
                                .aria_label("Filter changed paths")
                                .disabled(!active),
                        ),
                    ),
            )
            .child(
                div()
                    .id("changes-header")
                    .flex()
                    .items_center()
                    .gap_2()
                    // Desktop's header menu: discard or stash all changes.
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                            if this.can_navigate_inspection(Tab::Changes) {
                                this.show_row_menu(
                                    RowMenuTarget::ChangesHeader,
                                    event.position,
                                    window,
                                    cx,
                                );
                            }
                        }),
                    )
                    .child(checkbox(
                        "include-visible",
                        "Include visible files in commit",
                        inclusion.1,
                        active && count > 0,
                        colors,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(inspection) = this.inspection().cloned() {
                                let filter = this.changes_filter.read(cx).value();
                                for row in this
                                    .changes
                                    .visible(&inspection.status.changes, &filter)
                                    .rows
                                {
                                    this.set_change_inclusion(
                                        inspection.status.changes[row].path.clone(),
                                        !all_included,
                                    );
                                }
                                cx.notify();
                            }
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                            .text_color(colors.muted)
                            .child(text!({
                                let number = |value: usize| self.format_count(value);
                                if total == 1 && count == 1 {
                                    "1 changed file".into()
                                } else if count == total {
                                    format!("{} changed files", number(total))
                                } else {
                                    format!("{} of {} changed files", number(count), number(total))
                                }
                            })),
                    ),
            )
            .when(hidden_included > 0, |panel| {
                panel.child(status(
                    "hidden-included",
                    format!("{hidden_included} included paths hidden by filters"),
                    false,
                    colors,
                ))
            })
            .when(total > 0 && count == 0, |panel| {
                panel.child(text!("No paths match."))
            })
            .when(count > 0, |panel| panel.child(list))
            .into_any_element()
    }

    fn inspection_action(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        enabled: bool,
        colors: Palette,
        click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        if self.overlay == Some(Overlay::RowMenu) {
            // A context menu: compact items, like the native menus Desktop shows.
            crate::controls::menu_item(id, label, enabled, colors, click)
                .min_h(px(26.))
                .pl(px(12.))
                .rounded(px(3.))
        } else {
            button(id, label, enabled, colors, click)
        }
    }

    fn change_file_actions(
        &self,
        inspection: &Inspection,
        change: &Change,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let changes = &inspection.status.changes;
        let menu = self.overlay == Some(Overlay::RowMenu);
        let panel = div()
            .flex()
            .gap_1()
            .bg(colors.surface)
            .when(menu, |panel| panel.flex_col().gap_0().bg(colors.background))
            .when(!menu, |panel| panel.flex_wrap().items_center().p_2());
        let file_to_open = change.path.clone();
        let file_to_reveal = change.path.clone();
        let details = change.original.as_ref().map_or_else(
            || change.path.to_string(),
            |original| format!("{original} → {}", change.path),
        );
        let submodule = if change.submodule.is_some() {
            " · Submodule"
        } else {
            ""
        };
        let selected = self.selected_visible_changes(cx);
        let included = selected.iter().all(|change| self.changes.includes(change));
        let single = selected.len() == 1 && selected[0].path == change.path;
        panel
            .when(!menu, |panel| panel.child(
                div()
                    .id("selected-path")
                    .role(Role::Status)
                    .truncate()
                    .child(format!("{details} · {}{submodule}", change.description())),
            ))
            .when(change.is_staged() && change.kind != desktop_core::ChangeKind::Conflicted, |panel| {
                let staged = matches!(&self.review.query, Some(DiffQuery::Staged { change: previous, .. }) if previous.path == change.path);
                let head = inspection.status.head.clone();
                let file = change.clone();
                panel.child(self.inspection_action("toggle-staged-review", if staged { "Review working diff" } else { "Review staged diff" },
                    active, colors, cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                        let query = if staged {
                            DiffQuery::Worktree { head: head.clone(), change: file.clone(), conflict: ConflictSide::default() }
                        } else {
                            DiffQuery::Staged { head: head.clone(), change: file.clone() }
                        };
                        this.open_review(query, window, cx);
                    })))
            })
            .child(self.inspection_action(
                "toggle-path-inclusion",
                if included {
                    "Exclude from selection"
                } else {
                    "Include in selection"
                },
                active && !selected.is_empty(),
                colors,
                cx.listener(|this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                    if this.overlay.is_some() || !this.command_enabled(Command::Changes) {
                        return;
                    }
                    let selected = this.selected_visible_changes(cx);
                    this.toggle_selected_change_inclusion(&selected, cx);
                }),
            ))
            .child(self.inspection_action(
                "copy-changed-path",
                if single { "Copy relative path" } else { "Copy selected paths" },
                active && !selected.is_empty(),
                colors,
                cx.listener(|this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                    let paths = this.selected_visible_changes(cx)
                        .iter()
                        .map(|change| change.path.to_string())
                        .collect::<Vec<_>>();
                    if !paths.is_empty() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            paths.join("\n"),
                        ));
                    }
                }),
            ))
            .when_some(
                (menu && single).then(|| std::str::from_utf8(change.path.bytes()).ok()).flatten(),
                |panel, relative| {
                    let absolute = inspection.worktree.root.join(relative).to_string_lossy().into_owned();
                    panel.child(self.inspection_action(
                        "copy-changed-absolute-path", "Copy absolute path", active, colors,
                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(absolute.clone()));
                        }),
                    ))
                },
            )
            .when(
                single && change.worktree != b'D' && change.submodule.is_none(),
                |panel| {
                    panel.child(
                        div()
                            .flex()
                            .when(menu, |group| group.flex_col()).when(!menu, |group| group.flex_wrap())
                            .gap_1()
                            .child(self.inspection_action(
                                "open-selected-local",
                                "Open file",
                                active,
                                colors,
                                cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                                    this.launch_local_path(
                                        Some(file_to_open.clone()),
                                        false,
                                        window,
                                        cx,
                                    )
                                }),
                            ))
                            .child(self.inspection_action(
                                "reveal-selected-local",
                                "Reveal file",
                                active,
                                colors,
                                cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                                    this.launch_local_path(
                                        Some(file_to_reveal.clone()),
                                        true,
                                        window,
                                        cx,
                                    )
                                }),
                            )),
                    )
                },
            )
            .when(
                cfg!(windows)
                    && inspection.operation.is_none()
                    && !selected.is_empty()
                    && selected.iter().all(|change| desktop_core::DiscardSource::Index.supports(change)),
                |panel| {
                    panel.child(self.inspection_action(
                        "discard-selected-files",
                        "Discard unstaged changes…",
                        active,
                        colors,
                        cx.listener(|this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.preview_discard_files(desktop_core::DiscardSource::Index, false, window, cx)
                        }),
                    ))
                },
            )
            .when(
                cfg!(windows) && inspection.operation.is_none()
                    && selected.iter().any(Change::is_staged)
                    && selected.iter().all(|change| desktop_core::DiscardSource::Head.supports(change)),
                |panel| panel.child(self.inspection_action(
                    "discard-staged-files",
                    "Discard staged and working changes…",
                    active,
                    colors,
                    cx.listener(|this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                        this.preview_discard_files(desktop_core::DiscardSource::Head, false, window, cx)
                    }),
                )),
            )
            .when(
                !selected.is_empty()
                    && inspection.operation.is_none()
                    && selected.iter().all(|change| matches!(
                        change.kind,
                        desktop_core::ChangeKind::Untracked | desktop_core::ChangeKind::Tracked
                    ) && change.submodule.is_none())
                    && changes.iter().all(|change| change.index == b'.'),
                |panel| {
                    panel.child(self.inspection_action(
                        "stash-selected-files",
                        "Stash selected files…",
                        active,
                        colors,
                        cx.listener(|this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                            this.preview_stash_files(window, cx)
                        }),
                    ))
                },
            )
            .when(
                single && change.kind == desktop_core::ChangeKind::Untracked,
                |panel| {
                    panel.child(
                        div().flex().when(menu, |group| group.flex_col()).when(!menu, |group| group.flex_wrap()).gap_1().children(
                            [
                                (
                                    "ignore-path",
                                    "Ignore path…",
                                    desktop_core::IgnoreScope::Path,
                                ),
                                (
                                    "ignore-parent",
                                    "Ignore folder…",
                                    desktop_core::IgnoreScope::Parent,
                                ),
                                (
                                    "ignore-extension",
                                    "Ignore extension…",
                                    desktop_core::IgnoreScope::Extension,
                                ),
                            ]
                            .map(
                                |(id, label, scope)| {
                                    self.inspection_action(
                                        id,
                                        label,
                                        active,
                                        colors,
                                        cx.listener(move |this, _, window, cx| {
                            this.dismiss_row_menu(window, cx);
                                            this.preview_ignore(scope, window, cx)
                                        }),
                                    )
                                },
                            ),
                        ),
                    )
                },
            )
            .into_any_element()
    }

    /// Desktop's filter options button: a filter icon and a caret, with a dot while any
    /// option applies.
    fn change_filter_button(
        &self,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let applied = self.changes.filters.len();
        let expanded = self.overlay == Some(Overlay::ChangeListOptions);
        let label = if applied > 0 {
            format!("Filter Options ({applied} applied)")
        } else {
            "Filter Options".to_owned()
        };
        crate::controls::plain_button_frame(
            "change-filter-options",
            label.clone(),
            active,
            colors,
            cx.listener(|this, _, window, cx| {
                if this.overlay == Some(Overlay::ChangeListOptions) {
                    this.dismiss(window, cx);
                } else {
                    this.open(Overlay::ChangeListOptions, window, cx);
                }
            }),
        )
        .aria_expanded(expanded)
        // Screen readers open and close the popover with Expand and Collapse.
        .on_a11y_action(gpui::accesskit::Action::Expand, {
            let shell = cx.weak_entity();
            move |_, window, cx| {
                shell
                    .update(cx, |this, cx| {
                        if this.overlay.is_none() {
                            this.open(Overlay::ChangeListOptions, window, cx);
                        }
                    })
                    .ok();
            }
        })
        .on_a11y_action(gpui::accesskit::Action::Collapse, {
            let shell = cx.weak_entity();
            move |_, window, cx| {
                shell
                    .update(cx, |this, cx| {
                        if this.overlay == Some(Overlay::ChangeListOptions) {
                            this.dismiss(window, cx);
                        }
                    })
                    .ok();
            }
        })
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .h(px(metrics::CONTROL_HEIGHT))
        .px(px(6.))
        .rounded(px(metrics::BUTTON_RADIUS))
        .border_1()
        .border_color(colors.border_strong)
        .bg(colors.surface)
        .when(active, |button| button.hover(|s| s.bg(colors.hover)))
        .child(
            div()
                .relative()
                .child(octicon(Octicon::FILTER, colors.text))
                .when(applied > 0, |icon| {
                    icon.child(
                        div()
                            .absolute()
                            .top(px(-2.))
                            .right(px(-3.))
                            .size(px(7.))
                            .rounded_full()
                            .border_1()
                            .border_color(colors.surface)
                            .bg(colors.accent),
                    )
                }),
        )
        .child(octicon(Octicon::TRIANGLE_DOWN, colors.text).size(px(12.)))
    }

    /// Desktop's Filter Options popover: a header with a close button, one checkbox per
    /// option with how many files it matches, and Clear filters while any applies.
    pub(super) fn change_list_options(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(inspection) = self.inspection() else {
            return div().into_any_element();
        };
        let changes = &inspection.status.changes;
        let active = self.local_task.is_none() && !self.quitting;
        let options = [
            (
                "filter-included",
                "Included in commit",
                ChangeFilter::Included,
            ),
            (
                "filter-excluded",
                "Excluded from commit",
                ChangeFilter::Excluded,
            ),
            ("filter-new", "New files", ChangeFilter::New),
            ("filter-modified", "Modified files", ChangeFilter::Modified),
            ("filter-deleted", "Deleted files", ChangeFilter::Deleted),
        ];
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id("change-filters-heading")
                            .flex_1()
                            .role(Role::Heading)
                            .aria_level(3)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(text!("Filter Options")),
                    )
                    .child(
                        crate::controls::icon_button(
                            "close-change-filters",
                            "Close",
                            Octicon::X,
                            true,
                            false,
                            colors,
                            cx.listener(|this, _, window, cx| this.dismiss(window, cx)),
                        )
                        .size(px(22.)),
                    ),
            )
            .children(options.map(|(id, label, filter)| {
                let on = self.changes.filters.contains(&filter);
                let label = format!("{label} ({})", self.changes.count(changes, filter));
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(checkbox(
                        id,
                        label.clone(),
                        if on { Toggled::True } else { Toggled::False },
                        active,
                        colors,
                        cx.listener(move |this, _, _, cx| {
                            if this.overlay == Some(Overlay::ChangeListOptions) && !this.quitting {
                                if !this.changes.filters.remove(&filter) {
                                    this.changes.filters.insert(filter);
                                }
                                cx.notify();
                            }
                        }),
                    ))
                    .child(gpui::Text::new_inaccessible(label.into()))
            }))
            .when(!self.changes.filters.is_empty(), |panel| {
                panel.child(
                    div()
                        .flex()
                        .pt_2()
                        .border_t_1()
                        .border_color(colors.border)
                        .child(button(
                            "clear-change-filters",
                            "Clear filters",
                            active,
                            colors,
                            cx.listener(|this, _, _, cx| {
                                if this.overlay == Some(Overlay::ChangeListOptions)
                                    && !this.quitting
                                {
                                    this.changes.filters.clear();
                                    cx.notify();
                                }
                            }),
                        )),
                )
            })
            .into_any_element()
    }

    fn history_view(
        &self,
        page: &HistoryPage,
        active: bool,
        colors: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> (gpui::AnyElement, gpui::AnyElement) {
        let count = page.commits.len();
        if count == 0 {
            let empty = match self.comparison.as_ref().map(|comparison| comparison.side) {
                Some(ComparisonSide::Ahead) => "HEAD has no commits absent from this branch.",
                Some(ComparisonSide::Behind) => "This branch has no commits absent from HEAD.",
                None => "This repository has no commits yet.",
            };
            return (
                div().into_any_element(),
                div()
                    .flex_1()
                    .p_4()
                    .text_color(colors.muted)
                    .child(text!(empty))
                    .into_any_element(),
            );
        }
        let selected = self.history.selection.rows.clone();
        let selected_count = selected.len();
        let details = selected
            .first()
            .filter(|_| selected_count == 1)
            .and_then(|row| self.history.commit_at(page, *row));
        let mut tags = HashMap::<ObjectId, Vec<String>>::new();
        if let Some(inspection) = self.inspection() {
            for reference in &inspection.refs {
                if let (Some(commit), Some(tag)) = (
                    &reference.tag_commit,
                    reference.name.strip_prefix("refs/tags/"),
                ) {
                    tags.entry(commit.clone()).or_default().push(tag.to_owned());
                }
            }
        }
        let tags = Arc::new(tags);
        let can_navigate = active && self.history.task.is_none();
        let list_id = match self.comparison.as_ref().map(|comparison| comparison.side) {
            Some(ComparisonSide::Ahead) => "ahead-history",
            Some(ComparisonSide::Behind) => "behind-history",
            None => "real-history",
        };
        let weak = cx.weak_entity();
        let drag_context =
            self.active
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
            .filter_map(|row| self.history.commit_at(page, *row))
            .cloned()
            .collect();
        let list = div()
            .id("commit-list")
            .role(Role::List)
            .aria_label("Commits")
            .track_focus(&self.inspection_lists.commits)
            .tab_stop(active)
            .focus(|style| style.border_1().border_color(colors.accent))
            .on_key_down(cx.listener(Self::commits_key))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(drag_context.is_some(), |list| list.child(
                div().id("history-cherry-pick-drop").flex_none().px_2().py_1()
                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM)).text_color(colors.muted)
                    .role(Role::Group).aria_label("Cherry-pick drop target")
                    .drag_over::<DraggedCommits>(move |style, _, _, _| style.bg(colors.accent.opacity(0.18)))
                    .on_drop(cx.listener(|this, dragged: &DraggedCommits, window, cx| {
                        if this.valid_history_drop(dragged, false) {
                            this.open_history_destination(super::operations::HistoryDestination::CherryPick {
                                commits: dragged.commits.clone(), base: dragged.parent.clone(),
                            }, window, cx);
                        }
                    }))
                    .child("Drop commits here to cherry-pick"),
            ))
            .child(
                uniform_list((list_id, page.offset), count, {
                    let load_more = weak.clone();
                    let wants_more = can_navigate
                        && page.next.is_some()
                        && self.history.error.is_none();
                    let rows = selected.clone();
                    let commits = page.commits.clone();
                    let local_only = page.local_only.clone();
                    let tags = Arc::clone(&tags);
                    let offset = page.offset;
                    let cursor = self.history.selection.cursor;
                    let commits_focus = self.inspection_lists.commits.clone();
                    let avatars: std::collections::HashMap<u64, Arc<gpui::RenderImage>> = self
                        .history
                        .avatars
                        .iter()
                        .filter_map(|(id, image)| Some((*id, image.clone()?)))
                        .collect();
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
                            .map(|index| {
                                let commit = &commits[index];
                                let selected = rows.contains(&(offset + index));
                                let mut name =
                                    format!("{} · {}", commit.id.short(), commit.summary);
                                if let Some(tags) = tags.get(&commit.id) {
                                    name.push_str(&format!(" · {}", tags.join(", ")));
                                }
                                let local = if local_only.contains(&commit.id) {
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
                                let badge = |content: gpui::AnyElement| {
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .h(px(16.))
                                        .px(px(5.))
                                        .rounded(px(8.))
                                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                        .bg(if active_row {
                                            colors.button_text.opacity(0.25)
                                        } else {
                                            colors.surface_alt
                                        })
                                        .text_color(muted_color)
                                        .child(content)
                                };
                                let people = avatar_users(commit);
                                let avatar = avatar_stack(&people, colors.background, |_, email| {
                                    noreply_user(email).and_then(|user| avatars.get(&user).cloned())
                                });
                                let attribution = attribution(&people);
                                let when = crate::time::display(&commit.authored_at, absolute_dates);
                                let commit_tags = tags.get(&commit.id).cloned().unwrap_or_default();
                                let unpushed = !local.is_empty();
                                let row = crate::controls::plain_button_frame(
                                    ("commit", index),
                                    name,
                                    active,
                                    colors,
                                    move |event, window, cx| {
                                        let _ = click_weak.update(cx, |shell, cx| {
                                            window.focus(&shell.inspection_lists.commits, cx);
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
                                        .on_drop(move |dragged: &DraggedCommits, window, cx| {
                                            let _ = squash_weak.update(cx, |this, cx| {
                                                if this.valid_history_drop(dragged, true) && !dragged.commits.contains(&drop_target) {
                                                    this.preview_history_edit(desktop_core::HistoryEdit::Squash {
                                                        commits: dragged.commits.clone(), onto: drop_target.clone(),
                                                    }, window, cx);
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
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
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
                                                .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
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
                                                    crate::controls::octicon(crate::controls::Octicon::ARROW_UP, muted_color)
                                                        .size(px(12.))
                                                        .into_any_element(),
                                                ))
                                            }),
                                    )
                                });
                                div().id(("history-commit-row", index)).w_full().min_w_0().overflow_hidden().flex().flex_col().child(row)
                                    .when(can_edit_drop, |row| row.child(
                                        div().id(("reorder-drop", index)).h(px(6.))
                                            .drag_over::<DraggedCommits>(move |style, _, _, _| style.bg(colors.accent.opacity(0.55)))
                                            .on_drop(move |dragged: &DraggedCommits, window, cx| {
                                                let _ = reorder_weak.update(cx, |this, cx| {
                                                    if this.valid_history_drop(dragged, true) && !dragged.commits.contains(&reorder_target) {
                                                        this.preview_history_edit(desktop_core::HistoryEdit::Reorder {
                                                            commits: dragged.commits.clone(), before: Some(reorder_target.clone()),
                                                        }, window, cx);
                                                    }
                                                });
                                            }),
                                    ))
                            })
                            .collect()
                    }
                })
                .track_scroll(&self.inspection_lists.commit_scroll)
                .flex_1()
                .w_full()
                .min_h_0(),
            );
        let summary = div()
            .id("commit-details")
            .role(Role::Group)
            .aria_label("Commit details")
            .flex()
            .flex_col()
            .min_w_0()
            .max_h(gpui::relative(0.4))
            .overflow_y_scroll()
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
                    .filter_map(|row| self.history.commit_at(page, *row))
                    .map(|commit| commit.id.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(crate::controls::metrics::FONT_SIZE_MD))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(text!(format!("Showing changes from {selected_count} commits"))),
                        )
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
                let people_avatars = avatar_stack(&people, colors.background, |position, email| {
                    (position == 0)
                        .then(|| author_image.clone())
                        .flatten()
                        .or_else(|| {
                            noreply_user(email)
                                .and_then(|user| self.history.avatars.get(&user).cloned().flatten())
                        })
                });
                let meta = |id: &'static str| {
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .min_w_0()
                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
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
                                    .text_size(px(crate::controls::metrics::FONT_SIZE_MD))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .when(!expanded, |title| title.truncate())
                                    .when(commit.summary.trim().is_empty(), |title| {
                                        title.text_color(colors.muted)
                                    })
                                    .child(text!(summary)),
                            )
                            .child(crate::controls::icon_button(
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
                            })),
                    )
                    .when(!commit.body.trim().is_empty(), |panel| {
                        panel.child(
                            // Desktop's ecs-description: monospace text on the alternate box
                            // background, at most 80px tall until expanded.
                            div()
                                .id("commit-description")
                                .when(!expanded, |body| body.max_h(px(80.)))
                                .overflow_y_scroll()
                                .p(px(5.))
                                .bg(colors.surface_alt)
                                .font_family(crate::controls::MONOSPACE_FAMILY)
                                .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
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
                            .child(meta("commit-authors").child(people_avatars).child(div().truncate().child(
                                text!(if expanded {
                                    people
                                        .iter()
                                        .map(|(name, email)| format!("{name} <{email}>"))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                } else {
                                    attribution(&people)
                                }),
                            )))
                            .child(
                                meta("commit-ref")
                                    .child(crate::controls::octicon(crate::controls::Octicon::GIT_COMMIT, colors.muted))
                                    .child(text!(if expanded { sha.clone() } else { commit.id.short().to_string() }))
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
                                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(sha.clone()));
                                            },
                                        )
                                        .size(px(20.))
                                    }),
                            )
                            .when_some(tags.get(&commit.id), |row, tags| {
                                row.child(
                                    meta("commit-tags")
                                        .child(crate::controls::octicon(crate::controls::Octicon::TAG, colors.muted))
                                        .child(text!(tags.join(", "))),
                                )
                            }),
                    )
                    .when(expanded, |panel| {
                        let start = commit.id.clone();
                        let detach = commit.id.clone();
                        let when = crate::time::display(&commit.authored_at, self.date_style());
                        panel.child(
                            div().flex().flex_col().gap_1()
                                .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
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
                                        commit.parents.iter().map(ObjectId::short).collect::<Vec<_>>().join(", ")
                                    )))
                                })
                                .child(
                                    div().flex().flex_wrap().gap_1().pt_1()
                                        .child(button(
                                            "create-at-commit", "Create branch or tag here…", active, colors,
                                            cx.listener(move |this, _, window, cx| this.open_tools_at_commit(&start, window, cx)),
                                        ))
                                        .child(button(
                                            "detach-at-commit", "Detach here…", active, colors,
                                            cx.listener(move |this, _, window, cx| {
                                                let detail = format!("Detach HEAD at {}. Create a branch to keep subsequent commits reachable.", detach.short());
                                                this.confirm_local(desktop_core::LocalAction::Detach(detach.clone()), detail, window, cx);
                                            }),
                                        )),
                                ),
                        )
                    })
            });
        let show_files = self.history.selection.contiguous();
        let wide = window.viewport_size().width >= px(self.settings.sidebar as f32 + 620.);
        let reviewed_path = self.review.query.as_ref().map(DiffQuery::path);
        let files_focused = self.inspection_lists.files.contains_focused(window, cx);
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
            .when(wide, |files| files.w(px(self.commit_files_width)))
            .when(!wide, |files| files.max_h(px(116.)).border_b_1())
            // Desktop drops the count header when the commit has no files.
            .when(
                !matches!(&self.commit_paths, Some(Ok(paths)) if paths.is_empty()),
                |files| {
                    files.child(
                        div()
                            .flex_none()
                            .px(px(10.))
                            .py(px(6.))
                            .border_b_1()
                            .border_color(colors.border)
                            .bg(colors.surface_alt)
                            .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                            .text_color(colors.muted)
                            .child(text!(match &self.commit_paths {
                                Some(Ok(paths)) if paths.len() == 1 => "1 changed file".to_owned(),
                                Some(Ok(paths)) => format!("{} changed files", paths.len()),
                                _ => "Changed files".to_owned(),
                            })),
                    )
                },
            )
            .when(
                details.is_some_and(|commit| commit.parents.len() > 1),
                |files| {
                    files.child(
                        div()
                            .px(px(10.))
                            .pt_1()
                            .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                            .text_color(colors.muted)
                            .child("Relative to first parent"),
                    )
                },
            )
            .child(match &self.commit_paths {
                None => div()
                    .p(px(10.))
                    .child(status(
                        "loading-commit-paths",
                        "Loading changed files…",
                        false,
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
                Some(Ok(paths)) => div()
                    .id("commit-file-rows")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.inspection_lists.file_scroll)
                    .track_focus(&self.inspection_lists.files)
                    .tab_stop(active)
                    .on_key_down(cx.listener(Self::history_files_key))
                    .children(paths.iter().take(MAX_HISTORY_FILES).enumerate().map(
                        |(index, change)| {
                            let path = change.path.to_string();
                            let label = format!("{} · {}", change.description(), path);
                            let active_path = reviewed_path == Some(&change.path);
                            let review_path = change.path.clone();
                            let menu_path = change.path.clone();
                            // Desktop's committed-file row: path and status icon, selected
                            // in blue while the list has focus. Copy and compare live in
                            // the row's context menu.
                            let selected_focused = active_path && files_focused;
                            crate::controls::plain_button_frame(
                                ("review-history-path", index),
                                label,
                                active,
                                colors,
                                cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.inspection_lists.files, cx);
                                    this.open_commit_path(review_path.clone(), false, window, cx);
                                }),
                            )
                            .tab_stop(false)
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                                        if active && this.can_navigate_inspection(Tab::History) {
                                            window.focus(&this.inspection_lists.files, cx);
                                            this.open_commit_path(
                                                menu_path.clone(),
                                                false,
                                                window,
                                                cx,
                                            );
                                            this.show_row_menu(
                                                RowMenuTarget::HistoryFile(menu_path.clone()),
                                                event.position,
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                ),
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
                            .text_color(if selected_focused {
                                colors.button_text
                            } else {
                                colors.text
                            })
                            .when(!active_path, |row| {
                                row.hover(|style| style.bg(colors.hover))
                            })
                            .child(
                                crate::controls::path_label(&path, colors)
                                    .flex_1()
                                    .min_w_0(),
                            )
                            .child(crate::controls::change_status_icon(change, colors))
                        },
                    ))
                    .when(paths.len() > MAX_HISTORY_FILES, |panel| {
                        panel.child(text!(format!(
                            "Showing {MAX_HISTORY_FILES} of {} files",
                            paths.len()
                        )))
                    })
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
                        .when(wide, |panel| {
                            let width = self.commit_files_width;
                            panel.child(
                                div()
                                    .id("commit-files-splitter")
                                    .role(Role::Slider)
                                    .aria_label("Changed files width")
                                    .aria_orientation(gpui::Orientation::Horizontal)
                                    .aria_numeric_value(width as f64)
                                    .aria_min_numeric_value(COMMIT_FILES_MIN as f64)
                                    .aria_max_numeric_value(COMMIT_FILES_MAX as f64)
                                    .w(px(4.))
                                    .flex_none()
                                    .bg(colors.border)
                                    .cursor_col_resize()
                                    .hover(|splitter| splitter.bg(colors.accent))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, event: &gpui::MouseDownEvent, _, cx| {
                                                this.commit_files_drag =
                                                    Some((f32::from(event.position.x), width));
                                                cx.stop_propagation();
                                            },
                                        ),
                                    ),
                            )
                        })
                        .child(self.review_view(active, colors, cx)),
                )
            });
        let commits = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_1()
            .child(list)
            .when(self.history.task.is_some(), |panel| {
                panel.child(status(
                    "history-loading",
                    "Loading more commits…",
                    false,
                    colors,
                ))
            })
            .when_some(self.history.error.as_ref(), |panel, message| {
                panel.child(status("history-page-error", message.clone(), true, colors))
            })
            .into_any_element();
        (commits, details.into_any_element())
    }
}

pub(super) fn registration_label(registration: &Registration) -> String {
    registration
        .alias
        .clone()
        .or_else(|| {
            registration
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| registration.path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::{CommitSelection, MAX_SELECTED_COMMITS, navigation_row};

    #[test]
    fn navigation_stays_within_the_current_list() {
        assert_eq!(navigation_row("down", None, 3), Some(0));
        assert_eq!(navigation_row("up", None, 3), Some(2));
        assert_eq!(navigation_row("down", Some(2), 3), Some(2));
        assert_eq!(navigation_row("up", Some(0), 3), Some(0));
        assert_eq!(navigation_row("home", Some(2), 3), Some(0));
        assert_eq!(navigation_row("end", Some(0), 3), Some(2));
        assert_eq!(navigation_row("down", None, 0), None);
    }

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

    #[test]
    fn avatar_users_follow_desktop_attribution() {
        let id =
            desktop_core::ObjectId::parse(&[b'a'; 40], desktop_core::ObjectFormat::Sha1).unwrap();
        let mut commit = desktop_core::Commit {
            id,
            parents: Vec::new(),
            author: "Ann".into(),
            author_email: "ann@example.com".into(),
            authored_at: String::new(),
            committer: "GitHub".into(),
            committer_email: "noreply@github.com".into(),
            committed_at: String::new(),
            summary: String::new(),
            body: String::new(),
            trailers: vec![
                ("Co-authored-by".into(), "Bo <bo@example.com>".into()),
                (
                    "co-authored-by".into(),
                    "Ann again <ANN@example.com>".into(),
                ),
                ("Signed-off-by".into(), "Cy <cy@example.com>".into()),
            ],
        };
        let names = |commit: &desktop_core::Commit| {
            super::avatar_users(commit)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&commit), ["Ann", "Bo"]);
        commit.committer = "Dee".into();
        commit.committer_email = "dee@example.com".into();
        assert_eq!(names(&commit), ["Ann", "Bo", "Dee"]);
    }
}
