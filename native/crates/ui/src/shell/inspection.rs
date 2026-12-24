use super::*;
use crate::controls::{Octicon, change_status_icon, checkbox, metrics, octicon, path_label};
use desktop_core::{ChangeFilter, ChangeKey, ConflictSide, DiffQuery, GitPath, Inspection};
use gpui::{KeyDownEvent, Modifiers, Point, ScrollStrategy, UniformListScrollHandle};
use std::{collections::HashSet, rc::Rc};

/// The changed files the list shows, and what they came from.
pub(super) struct ChangedRows {
    rows: Arc<[usize]>,
    included: Arc<[bool]>,
    /// Only some lines of the file are chosen.
    partial: Arc<[bool]>,
    hidden_included: usize,
    inspection: Arc<Inspection>,
    query: String,
    filters: HashSet<ChangeFilter>,
    revision: u64,
    partials: HashSet<ChangeKey>,
}

pub(super) struct InspectionLists {
    changes: FocusHandle,
    change_scroll: UniformListScrollHandle,
}

impl InspectionLists {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        Self {
            changes: cx.focus_handle(),
            change_scroll: UniformListScrollHandle::new(),
        }
    }
}

#[derive(Clone)]
pub(super) enum RowMenuTarget {
    Changes,
    /// Desktop's menu on the changes list header: discard or stash everything.
    ChangesHeader,
    Commits,
    HistoryFile(GitPath),
}

pub(super) struct RowMenu {
    target: RowMenuTarget,
    pub(super) position: Point<Pixels>,
    /// The committed file is still in the working folder.
    on_disk: bool,
    /// The changed file's folders are listed beside "Ignore folder".
    folders_open: bool,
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

pub(super) fn navigation_row(key: &str, current: Option<usize>, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    match key {
        "up" => Some(current.map_or(last, |row| row.saturating_sub(1))),
        "down" => Some(current.map_or(0, |row| (row + 1).min(last))),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

/// Desktop doesn't open these with their default program, which would run them
/// (`app/src/ui/lib/default-file-action.ts`).
fn runs_when_opened(path: &GitPath) -> bool {
    let name = path.to_string().to_lowercase();
    if cfg!(windows) {
        [".cmd", ".exe", ".bat", ".sh", ".lnk"]
            .iter()
            .any(|extension| name.ends_with(extension))
    } else {
        cfg!(target_os = "macos") && name.ends_with(".terminal")
    }
}

/// The name after the last slash.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The extension with its dot, as in ignore patterns; names such as `.env` have none.
fn dotted_extension(path: &str) -> Option<&str> {
    let name = file_name(path);
    let dot = name.rfind('.').filter(|dot| *dot > 0)?;
    (dot + 1 < name.len()).then(|| &name[dot..])
}

/// The folders holding a file, nearest first, as Desktop's Ignore folder menu lists them.
fn parent_folders(path: &str) -> Vec<String> {
    path.rmatch_indices('/')
        .map(|(end, _)| format!("/{}", &path[..end]))
        .collect()
}

pub(super) fn wants_row_menu(event: &KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "menu" | "contextmenu")
        || (event.keystroke.key == "f10" && event.keystroke.modifiers.shift)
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
/// with a ring in the background it sits on. Under the pointer they spread out and show the
/// rest.
pub(super) fn avatar_stack(
    id: impl Into<ElementId>,
    people: &[(String, String)],
    ring: gpui::Hsla,
    image: impl Fn(usize, &str) -> Option<Arc<gpui::RenderImage>>,
) -> AvatarStack {
    AvatarStack {
        id: id.into(),
        avatars: people
            .iter()
            .enumerate()
            .map(|(position, (name, email))| {
                author_avatar(name, email, 16., image(position, email))
            })
            .collect(),
        ring,
    }
}

#[derive(IntoElement)]
pub(super) struct AvatarStack {
    id: ElementId,
    avatars: Vec<gpui::AnyElement>,
    ring: gpui::Hsla,
}

impl gpui::RenderOnce for AvatarStack {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use crate::motion::{self, Motion};
        const SPREAD: Motion = Motion::new(100, motion::EASE_IN_OUT);
        const OVERLAP: f32 = -11.;
        const GAP: f32 = 3.;
        let Self { id, avatars, ring } = self;
        let stack = div().flex().flex_none().items_center();
        // A single avatar, as most commits have, has nothing to spread.
        if avatars.len() < 2 {
            return stack.children(avatars).into_any_element();
        }
        let (hovered, on_hover) = motion::hovered(id.clone(), window, cx);
        let spread = if hovered { 1. } else { 0. };
        div()
            .id(id)
            .flex_none()
            .on_hover(on_hover)
            .child(motion::follow(
                "spread",
                spread,
                spread,
                SPREAD,
                move |spread| {
                    let shown = if spread > 0. { avatars.len() } else { 3 };
                    stack.children(avatars.into_iter().take(shown).enumerate().map(
                        |(position, avatar)| {
                            div()
                                .flex_none()
                                .rounded_full()
                                .when(position > 0, |frame| {
                                    frame
                                        .ml(px(OVERLAP + (GAP - OVERLAP) * spread))
                                        .border_1()
                                        .border_color(ring)
                                })
                                .child(avatar)
                        },
                    ))
                },
            ))
            .into_any_element()
    }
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

impl Shell {
    pub(super) fn selected_visible_changes(&self, cx: &App) -> Vec<Change> {
        let Some(inspection) = self.inspection() else {
            return Vec::new();
        };
        let query = self.changes_filter.read(cx).value().to_lowercase();
        let mut selected = Vec::new();
        let mut focused = None;
        for change in &inspection.status.changes {
            if self.changes.matches(change, &query) {
                if self.changes.highlighted.contains(&change.key()) {
                    selected.push(change.clone());
                }
                if self.changes.focused.as_ref() == Some(&change.key()) {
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
            .any(|change| !self.changes.includes(change) || self.has_partial(&change.key()));
        for change in changes {
            self.set_change_inclusion(change.key(), include, cx);
        }
        cx.notify();
    }

    pub(super) fn row_menu_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let Some(menu) = &self.dialog.row_menu else {
            return div().into_any_element();
        };
        let Some(inspection) = self.inspection() else {
            return div().into_any_element();
        };
        let active = self.activity().interactive();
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
                    .find(|change| self.changes.focused.as_ref() == Some(&change.key()))
                {
                    self.change_file_actions(inspection, change, active, colors, cx)
                } else {
                    panel
                        .child("The selected file is unavailable.")
                        .into_any_element()
                }
            }
            RowMenuTarget::Commits => {
                let history = self.history.read(cx);
                let commits = history.selected_commits();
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
                let can_edit = can_replay && history.comparison.is_none();
                let reorder_targets: Vec<_> = history
                    .current_history()
                    .map(|page| {
                        page.commits()
                            .take(32usize.saturating_sub(page.offset()))
                            .filter(|commit| {
                                !reorder.contains(&commit.id) && commit.parents.len() == 1
                            })
                            .map(|commit| (commit.id.clone(), commit.summary.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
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
                            && history.current_history().is_some_and(|page| page.is_local(id));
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
                self.committed_file_actions(path, menu.on_disk, active, colors, cx)
            }
        }
    }

    /// Desktop's menu on a commit's file (`app/src/ui/history/selected-commits.tsx`).
    fn committed_file_actions(
        &self,
        path: &GitPath,
        on_disk: bool,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let panel = div().flex().flex_col().min_w_0();
        if !on_disk {
            return panel
                .child(self.inspection_action(
                    "menu-file-missing",
                    "File does not exist on disk",
                    false,
                    colors,
                    |_, _, _| {},
                ))
                .into_any_element();
        }
        let history = self.commit_view().read(cx);
        let commits = history.selected_commits();
        let published = match commits.as_slice() {
            [commit] => !history
                .current_history()
                .is_some_and(|page| page.is_local(&commit.id)),
            _ => false,
        };
        let page = published
            .then(|| {
                let file = std::str::from_utf8(path.bytes()).ok()?.to_owned();
                Some((commits[0].id.clone(), file))
            })
            .flatten();
        panel
            .children(self.open_file_actions(path, active, colors, cx))
            .child(crate::controls::menu_separator(colors))
            .children(self.copy_path_actions(std::slice::from_ref(path), active, colors, cx))
            .child(crate::controls::menu_separator(colors))
            .child(self.inspection_action(
                "menu-file-on-github",
                "View on GitHub",
                active && page.is_some() && self.github_page_available(),
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.dismiss_row_menu(window, cx);
                    if let Some((commit, file)) = &page {
                        this.open_github_page(desktop_core::GitHubPage::File(commit, file), cx);
                    }
                }),
            ))
            .into_any_element()
    }

    /// Show in Explorer, then the editor and the default program, as both file menus list them.
    fn open_file_actions(
        &self,
        path: &GitPath,
        enabled: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> [gpui::AnyElement; 3] {
        let (reveal, edit, open) = (path.clone(), path.clone(), path.clone());
        [
            self.inspection_action(
                "menu-reveal-file",
                if cfg!(windows) {
                    "Show in Explorer"
                } else if cfg!(target_os = "macos") {
                    "Reveal in Finder"
                } else {
                    "Show in your File Manager"
                },
                enabled,
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.dismiss_row_menu(window, cx);
                    this.launch_local_path(Some(reveal.clone()), true, window, cx);
                }),
            )
            .into_any_element(),
            self.inspection_action(
                "menu-edit-file",
                self.editor_label(),
                enabled,
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.dismiss_row_menu(window, cx);
                    this.launch_editor(Some(edit.clone()), window, cx);
                }),
            )
            .into_any_element(),
            self.inspection_action(
                "menu-open-file",
                "Open with default program",
                enabled && !runs_when_opened(path),
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.dismiss_row_menu(window, cx);
                    this.launch_local_path(Some(open.clone()), false, window, cx);
                }),
            )
            .into_any_element(),
        ]
    }

    /// Copies the files' full paths, or their paths in the repository, one to a line.
    fn copy_path_actions(
        &self,
        paths: &[GitPath],
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> [gpui::AnyElement; 2] {
        let root = self
            .inspection()
            .map(|inspection| inspection.worktree.root.to_string_lossy().into_owned())
            .unwrap_or_default();
        let root = root.strip_prefix(r"\\?\").unwrap_or(&root);
        let relative = paths
            .iter()
            .map(|path| path.to_string().replace('/', std::path::MAIN_SEPARATOR_STR))
            .collect::<Vec<_>>();
        let full = relative
            .iter()
            .map(|path| {
                std::path::Path::new(root)
                    .join(path)
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        let line = if cfg!(windows) { "\r\n" } else { "\n" };
        let labels = if paths.len() == 1 {
            ["Copy file path", "Copy relative file path"]
        } else {
            ["Copy paths", "Copy relative paths"]
        };
        [
            ("menu-copy-path", labels[0], full.join(line)),
            ("menu-copy-relative-path", labels[1], relative.join(line)),
        ]
        .map(|(id, label, text)| {
            self.inspection_action(
                id,
                label,
                active && !paths.is_empty(),
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.dismiss_row_menu(window, cx);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                }),
            )
            .into_any_element()
        })
    }

    fn can_navigate_inspection(&self, tab: Tab) -> bool {
        self.tab == tab && self.activity().navigable()
    }

    pub(super) fn show_row_menu(
        &mut self,
        target: RowMenuTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let RowMenuTarget::HistoryFile(path) = &target
            && let Some(inspection) = self.inspection()
        {
            let path = path.clone();
            let file = std::str::from_utf8(path.bytes())
                .ok()
                .map(|path| inspection.worktree.root.join(path));
            let worker = cx.background_spawn(async move { file.is_some_and(|file| file.exists()) });
            cx.spawn(async move |weak, cx| {
                let exists = worker.await;
                let _ = weak.update(cx, |shell, cx| {
                    if let Some(menu) = &mut shell.dialog.row_menu
                        && matches!(&menu.target, RowMenuTarget::HistoryFile(shown) if *shown == path)
                    {
                        menu.on_disk = exists;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.dialog.row_menu = Some(RowMenu {
            target,
            position,
            // Until the disk answers.
            on_disk: true,
            folders_open: false,
        });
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
        key: &ChangeKey,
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
            .find(|change| change.key() == *key && self.changes.matches(change, &query))
        else {
            return;
        };
        let already_focused = self.changes.focused.as_ref() == Some(key);
        if context.is_some() && self.changes.highlighted.contains(key) {
            self.changes.focused = Some(key.clone());
        } else {
            let visible = if modifiers.shift {
                inspection
                    .status
                    .changes
                    .iter()
                    .filter(|change| self.changes.matches(change, &query))
                    .map(Change::key)
                    .collect()
            } else {
                Vec::new()
            };
            self.changes.highlight(
                key,
                &visible,
                modifiers.shift,
                modifiers.control || modifiers.platform,
            );
        }
        window.focus(&self.inspection_lists.changes, cx);
        if self.changes.focused.as_ref() != Some(key) {
            // The click took this row out of the selection.
            self.sync_worktree_review(window, cx);
        } else if !already_focused
            || self.review_query(cx).is_none()
            || self.diff.read(cx).needs_reload()
        {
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
            self.changes.focused.as_ref() == Some(&inspection.status.changes[*index].key())
        });
        let key = &event.keystroke;
        if wants_row_menu(event) {
            if let Some(index) = current.or_else(|| (!rows.is_empty()).then_some(0)) {
                self.select_change(
                    &inspection.status.changes[rows[index]].key(),
                    Modifiers::default(),
                    Some(point(px(18.), px(145.))),
                    window,
                    cx,
                );
            }
        } else if key.key == "space" && (key.modifiers.control || key.modifiers.platform) {
            if let Some(row) = current {
                self.select_change(
                    &inspection.status.changes[rows[row]].key(),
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
                self.select_change(&first.key(), Modifiers::default(), None, window, cx);
                vec![first.clone()]
            } else {
                selected
            };
            self.toggle_selected_change_inclusion(&selected, cx);
        } else if key.key == "a"
            && (key.modifiers.control || key.modifiers.platform)
            && !rows.is_empty()
        {
            let first = &inspection.status.changes[rows[current.unwrap_or(0)]].key();
            self.select_change(first, Modifiers::default(), None, window, cx);
            self.changes.highlighted = rows
                .iter()
                .map(|index| inspection.status.changes[*index].key())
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
                self.changes.focused = Some(change.key());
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
                self.select_change(&change.key(), key.modifiers, None, window, cx);
            }
            self.inspection_lists
                .change_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    pub(super) fn registration(&self, id: RepositoryId) -> Option<&Registration> {
        self.services
            .repositories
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
            return "References".into();
        };
        match (&inspection.status.branch, &inspection.status.head) {
            (Some(branch), Some(_)) => branch.clone(),
            (Some(branch), None) => format!("{branch} (unborn)"),
            (None, Some(head)) => format!("Detached HEAD · {}", head.short()),
            (None, None) => "HEAD".into(),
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
                if self.changes.focused.is_some() || self.review_query(cx).is_some() {
                    return;
                }
                let query = self.changes_filter.read(cx).value().to_lowercase();
                let Some(key) = self.inspection().and_then(|inspection| {
                    inspection
                        .status
                        .changes
                        .iter()
                        .find(|change| self.changes.matches(change, &query))
                        .map(Change::key)
                }) else {
                    return;
                };
                self.select_change(&key, Modifiers::default(), None, window, cx);
            }
            Tab::History => {
                if !self.with_history(cx, |history, cx| history.select_default(window, cx)) {
                    return;
                }
            }
            // The graph selects its own.
            Tab::Graph => return,
        }
        match focus {
            Some(focus) => window.focus(&focus, cx),
            None => window.focus(&self.root_focus, cx),
        }
    }

    pub(super) fn inspect_view(
        &self,
        inspection: &Arc<Inspection>,
        colors: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let active = self.activity().navigable();
        let (sidebar, detail) = match self.tab {
            Tab::Changes => {
                let files = self.change_view(inspection, active, colors, cx);
                let review = if inspection.status.changes.is_empty() {
                    self.no_changes_view(inspection, active, colors, cx)
                } else if self.changes.highlighted.len() > 1 {
                    // Desktop shows no diff while several files are selected.
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            crate::controls::blankslate(
                                "multiple-files-selected",
                                crate::illustrations::paper_stack(),
                                format!(
                                    "{} files selected",
                                    self.format_count(self.changes.highlighted.len())
                                ),
                                None,
                                colors,
                            )
                            .w(px(360.)),
                        )
                        .into_any_element()
                } else {
                    self.review_view()
                };
                let sidebar = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(files)
                    .child(self.commit_form_view())
                    .child(self.undo_commit_bar(inspection, active, colors, cx))
                    .into_any_element();
                (sidebar, review)
            }
            Tab::History => (self.history_view(), self.commit_details_view(cx)),
            Tab::Graph => (
                self.graph.clone().into_any_element(),
                self.commit_details_view(cx),
            ),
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
                                            let key = this.inspection().and_then(|inspection| {
                                                inspection
                                                    .status
                                                    .changes
                                                    .iter()
                                                    .find(|change| {
                                                        change.kind
                                                            == desktop_core::ChangeKind::Conflicted
                                                    })
                                                    .map(Change::key)
                                            });
                                            if let Some(key) = key {
                                                this.run(Command::Changes, window, cx);
                                                this.changes.filters.clear();
                                                this.changes_filter.update(cx, |input, cx| {
                                                    input.set_value("", window, cx)
                                                });
                                                this.select_change(
                                                    &key,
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
                            .bg(colors.background)
                            .child(self.repository_tabs(
                                self.overlay.is_none() && !self.quitting,
                                colors,
                                cx,
                            ))
                            .child(sidebar),
                    )
                    .child(self.sidebar_splitter(self.overlay.is_none(), window, cx))
                    .child(detail),
            )
            .into_any_element()
    }

    /// The rows the filter shows. Drawing takes them again until something they come from
    /// changes.
    fn changed_rows(&self, inspection: &Arc<Inspection>, query: &str) -> Rc<ChangedRows> {
        let partials: HashSet<ChangeKey> = self
            .active
            .and_then(|id| self.local_partials.get(&id))
            .into_iter()
            .flatten()
            .filter_map(|partial| partial.query.change().map(Change::key))
            .collect();
        let mut kept = self.changed_rows.borrow_mut();
        if let Some(rows) = &*kept
            && Arc::ptr_eq(&rows.inspection, inspection)
            && rows.query == query
            && rows.filters == self.changes.filters
            && rows.revision == self.changes.revision()
            && rows.partials == partials
        {
            return Rc::clone(rows);
        }
        let changes = &inspection.status.changes;
        let view = self.changes.visible(changes, query);
        let rows = Rc::new(ChangedRows {
            included: view
                .rows
                .iter()
                .map(|index| self.changes.includes(&changes[*index]))
                .collect(),
            partial: view
                .rows
                .iter()
                .map(|index| !partials.is_empty() && partials.contains(&changes[*index].key()))
                .collect(),
            hidden_included: view.hidden_included,
            rows: view.rows.into(),
            inspection: Arc::clone(inspection),
            query: query.to_owned(),
            filters: self.changes.filters.clone(),
            revision: self.changes.revision(),
            partials,
        });
        *kept = Some(Rc::clone(&rows));
        rows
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
        let view = self.changed_rows(inspection, &query);
        let hidden_included = view.hidden_included;
        let filtered = Arc::clone(&view.rows);
        let selected = self.changes.focused.clone();
        let count = filtered.len();
        let total = changes.len();
        let highlighted = self.changes.highlighted.clone();
        let included = Arc::clone(&view.included);
        // Paths with only some lines chosen show Desktop's mixed box.
        let partial_rows = Arc::clone(&view.partial);
        // As in Desktop, no changes count as all of them.
        let all_included = (count > 0 || total == 0)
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
        let list_focus = self.inspection_lists.changes.clone();
        let list = div()
            .id("changed-paths")
            .role(Role::List)
            .aria_label("Changed files")
            .track_focus(&self.inspection_lists.changes)
            .tab_stop(active)
            .on_key_down(cx.listener(Self::changes_key))
            .flex_1()
            .min_h(px(36.))
            .child(
                uniform_list("real-changes", count, {
                    let inspection = inspection.clone();
                    move |range, window, cx| {
                        let focused = list_focus.contains_focused(window, cx);
                        range
                            .map(|row| {
                                let index = filtered[row];
                                let change = &inspection.status.changes[index];
                                let path = change.path.clone();
                                let key = change.key();
                                let is_selected =
                                    highlighted.contains(&key) || selected.as_ref() == Some(&key);
                                // Desktop's selected row is blue while the list has focus.
                                let is_active = is_selected && focused;
                                let row_colors = if is_active {
                                    colors.on_active_row()
                                } else {
                                    colors
                                };
                                let label = format!("{} · {}", change.description(), path);
                                let check_key = key.clone();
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
                                                    check_key.clone(),
                                                    !checked,
                                                    cx,
                                                );
                                                cx.notify();
                                            }
                                        });
                                    },
                                )
                                .tab_stop(false)
                                .when(is_active, |el| el.border_color(colors.button_text));
                                let menu_key = key.clone();
                                let menu_weak = weak.clone();
                                let click_weak = weak.clone();
                                let review = crate::controls::row_frame(
                                    ("change", index),
                                    label,
                                    active,
                                    colors,
                                    move |event, window, cx| {
                                        let _ = click_weak.update(cx, |this, cx| {
                                            this.select_change(
                                                &key,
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
                                                &menu_key,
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
                                .gap(px(5.))
                                .px_0()
                                .rounded_none()
                                .border_0()
                                .bg(gpui::transparent_black())
                                .role(Role::ListItem)
                                .aria_selected(is_selected)
                                .child(path_label(&change.path.to_string(), row_colors).flex_1())
                                .child(change_status_icon(change, row_colors));
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .px(px(10.))
                                    .h(px(metrics::LIST_ROW_HEIGHT))
                                    .border_b_1()
                                    .border_color(colors.border)
                                    .when(is_selected, |row| {
                                        row.bg(if is_active {
                                            colors.button
                                        } else {
                                            colors.selected
                                        })
                                    })
                                    .when(!is_selected, |row| row.hover(|s| s.bg(colors.hover)))
                                    .child(inclusion)
                                    .child(review)
                            })
                            .collect()
                    }
                })
                .track_scroll(&self.inspection_lists.change_scroll)
                .vertical_only()
                .size_full(),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            // Desktop's `.header`: the filter options button joined to the path filter, above
            // the "include all" row.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .px(px(10.))
                    .py(px(5.))
                    .border_b_1()
                    .border_color(colors.border)
                    .bg(colors.surface_alt)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(self.change_filter_button(active, colors, cx))
                            .child(
                                div().flex_1().min_w_0().child(
                                    crate::controls::text_input(&self.changes_filter, colors)
                                        .aria_label("Filter changed paths")
                                        .rounded_l_none()
                                        .disabled(!active),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("changes-header")
                            .flex()
                            .items_center()
                            .gap(px(6.))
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
                                                inspection.status.changes[row].key(),
                                                !all_included,
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(div().flex_1().min_w_0().child(text!({
                                let number = |value: usize| self.format_count(value);
                                if total == 1 && count == 1 {
                                    "1 changed file".into()
                                } else if count == total {
                                    format!("{} changed files", number(total))
                                } else {
                                    format!("{} of {} changed files", number(count), number(total))
                                }
                            }))),
                    ),
            )
            .when(total > 0 && count == 0, |panel| {
                panel.child(
                    div()
                        .flex_1()
                        .p(px(15.))
                        .text_center()
                        .type_strong()
                        .child(text!("No files match your current filters")),
                )
            })
            .when(count > 0, |panel| panel.child(list))
            .when(count == 0 && total == 0, |panel| {
                panel.child(div().flex_1())
            })
            // Desktop's `.hidden-changes-warning`, right above the commit form.
            .when(hidden_included > 0, |panel| {
                panel.child(
                    status(
                        "hidden-included",
                        format!("{hidden_included} included paths hidden by filters"),
                        false,
                        colors,
                    )
                    .px(px(10.))
                    .py(px(5.)),
                )
            })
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
        // A context menu: compact items, like the native menus Desktop shows.
        crate::controls::menu_item(id, label, enabled, colors, click)
            .min_h(px(26.))
            .pl(px(12.))
            .rounded(px(3.))
    }

    /// Desktop's menu on a changed file (`app/src/ui/changes/filter-changes-list.tsx`).
    fn change_file_actions(
        &self,
        inspection: &Inspection,
        change: &Change,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        use crate::controls::menu_separator;
        let selected = self.selected_visible_changes(cx);
        let paths = selected
            .iter()
            .map(|change| change.path.clone())
            .collect::<Vec<_>>();
        let count = selected.len();
        let writable = active && count > 0 && inspection.operation.is_none();
        // Restoring what is staged takes the version before it was staged.
        let source = if selected.iter().any(Change::is_staged) {
            desktop_core::DiscardSource::Head
        } else {
            desktop_core::DiscardSource::Index
        };
        let deleted = change.worktree == b'D' || (change.index == b'D' && change.worktree == b'.');
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .when(cfg!(windows), |menu| {
                menu.child(self.inspection_action(
                    "discard-selected-files",
                    if count > 1 {
                        format!("Discard {count} selected changes…")
                    } else {
                        "Discard changes…".into()
                    },
                    writable && selected.iter().all(|change| source.supports(change)),
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        this.dismiss_row_menu(window, cx);
                        this.preview_discard_files(source, false, window, cx)
                    }),
                ))
                .child(menu_separator(colors))
            })
            .children(self.ignore_actions(&paths, writable, colors, cx))
            .child(menu_separator(colors))
            .when(count > 1, |menu| {
                menu.children(
                    [
                        ("include-selected-files", "Include selected files", true),
                        ("exclude-selected-files", "Exclude selected files", false),
                    ]
                    .map(|(id, label, include)| {
                        let keys = selected.iter().map(Change::key).collect::<Vec<_>>();
                        self.inspection_action(
                            id,
                            label,
                            active,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.dismiss_row_menu(window, cx);
                                if this.overlay.is_some() || !this.command_enabled(Command::Changes)
                                {
                                    return;
                                }
                                for key in &keys {
                                    this.set_change_inclusion(key.clone(), include, cx);
                                }
                                cx.notify();
                            }),
                        )
                    }),
                )
                .child(menu_separator(colors))
            })
            .children(self.copy_path_actions(&paths, active, colors, cx))
            .child(menu_separator(colors))
            .children(self.open_file_actions(&change.path, active && !deleted, colors, cx))
            .when(
                change.is_staged() && change.kind != desktop_core::ChangeKind::Conflicted,
                |menu| {
                    menu.child(menu_separator(colors))
                        .child(self.staged_review_action(inspection, change, active, colors, cx))
                },
            )
            .into_any_element()
    }

    /// Desktop has no staging, so its menu has nothing like this: what another Git client staged
    /// can be told apart here.
    fn staged_review_action(
        &self,
        inspection: &Inspection,
        change: &Change,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let staged = matches!(
            &self.review_query(cx),
            Some(DiffQuery::Staged { change: previous, .. }) if previous.path == change.path
        );
        let head = inspection.status.head.clone();
        let file = change.clone();
        self.inspection_action(
            "toggle-staged-review",
            if staged {
                "Review working diff"
            } else {
                "Review staged diff"
            },
            active,
            colors,
            cx.listener(move |this, _, window, cx| {
                this.dismiss_row_menu(window, cx);
                let query = if staged {
                    DiffQuery::Worktree {
                        head: head.clone(),
                        change: file.clone(),
                        conflict: ConflictSide::default(),
                    }
                } else {
                    DiffQuery::Staged {
                        head: head.clone(),
                        change: file.clone(),
                    }
                };
                this.open_review(query, window, cx);
            }),
        )
    }

    /// The commands that add to `.gitignore`: the files, one file's folders, and up to five
    /// of the extensions.
    fn ignore_actions(
        &self,
        paths: &[GitPath],
        enabled: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        use desktop_core::IgnoreScope;
        let names = paths.iter().map(ToString::to_string).collect::<Vec<_>>();
        let ignorable = names.iter().any(|name| file_name(name) != ".gitignore");
        let ignore = |id: ElementId,
                      label: SharedString,
                      enabled: bool,
                      paths: Vec<GitPath>,
                      scope: IgnoreScope| {
            self.inspection_action(
                id,
                label,
                enabled,
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.dismiss_row_menu(window, cx);
                    this.ignore_changes(paths.clone(), scope, window, cx);
                }),
            )
        };
        let mut items = vec![
            ignore(
                "ignore-path".into(),
                if paths.len() > 1 {
                    format!("Ignore {} selected files (add to .gitignore)", paths.len()).into()
                } else {
                    "Ignore file (add to .gitignore)".into()
                },
                enabled && ignorable,
                paths.to_vec(),
                IgnoreScope::Path,
            )
            .into_any_element(),
        ];
        if let [name] = names.as_slice()
            && name.contains('/')
        {
            let enabled = enabled && ignorable;
            let open = self
                .dialog
                .row_menu
                .as_ref()
                .is_some_and(|menu| menu.folders_open);
            let shell = cx.weak_entity();
            let show = std::rc::Rc::new(move |cx: &mut App| {
                let _ = shell.update(cx, |this, cx| {
                    if let Some(menu) = &mut this.dialog.row_menu
                        && !menu.folders_open
                    {
                        menu.folders_open = true;
                        cx.notify();
                    }
                });
            });
            let hovered = show.clone();
            let folders = parent_folders(name)
                .into_iter()
                .enumerate()
                .map(|(up, folder)| {
                    ignore(
                        ("ignore-folder", up).into(),
                        folder.into(),
                        enabled,
                        paths.to_vec(),
                        IgnoreScope::Folder { up },
                    )
                    .into_any_element()
                })
                .collect::<Vec<_>>();
            items.push(
                div()
                    .relative()
                    .child(
                        self.inspection_action(
                            "ignore-folders",
                            "Ignore folder (add to .gitignore)",
                            enabled,
                            colors,
                            move |_, _, cx| show(cx),
                        )
                        .aria_expanded(open)
                        .when(enabled, |item| {
                            item.on_hover(move |inside, _, cx| {
                                if *inside {
                                    hovered(cx)
                                }
                            })
                        })
                        .child(octicon(Octicon::CHEVRON_RIGHT, colors.muted).size(px(12.))),
                    )
                    .when(open && enabled, |item| {
                        item.child(
                            gpui::deferred(
                                gpui::anchored()
                                    .position_mode(gpui::AnchoredPositionMode::Local)
                                    .position(point(px(276.), px(-5.)))
                                    .snap_to_window_with_margin(px(8.))
                                    .child(
                                        div()
                                            .id("ignore-folder-list")
                                            .role(Role::Menu)
                                            .aria_label("Ignore folder")
                                            .occlude()
                                            .min_w(px(140.))
                                            .max_w(px(360.))
                                            .p_1()
                                            .flex()
                                            .flex_col()
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(colors.border_strong)
                                            .bg(colors.background)
                                            .shadow_lg()
                                            .children(folders),
                                    ),
                            )
                            .with_priority(1),
                        )
                    })
                    .into_any_element(),
            );
        }
        let mut extensions: Vec<&str> = Vec::new();
        for extension in names.iter().filter_map(|name| dotted_extension(name)) {
            if !extensions.contains(&extension) {
                extensions.push(extension);
            }
        }
        for (index, extension) in extensions.into_iter().take(5).enumerate() {
            let matching = paths
                .iter()
                .zip(&names)
                .filter(|(_, name)| dotted_extension(name) == Some(extension))
                .map(|(path, _)| path.clone())
                .collect();
            items.push(
                ignore(
                    ("ignore-extension", index).into(),
                    format!("Ignore all {extension} files (add to .gitignore)").into(),
                    enabled,
                    matching,
                    IgnoreScope::Extension,
                )
                .into_any_element(),
            );
        }
        items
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
        .gap(px(4.))
        .h(px(metrics::CONTROL_HEIGHT))
        .pl(px(10.))
        .pr(px(5.))
        .rounded(px(metrics::BUTTON_RADIUS))
        .rounded_r_none()
        .border_1()
        .border_r_0()
        .border_color(colors.border_strong)
        .bg(colors.secondary)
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
        let active = self.activity().accepts_writes();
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
                            .type_strong()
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
    use super::navigation_row;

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

    #[test]
    fn ignore_commands_name_folders_and_extensions() {
        assert_eq!(super::parent_folders("a/b/c.txt"), ["/a/b", "/a"]);
        assert!(super::parent_folders("c.txt").is_empty());
        assert_eq!(super::dotted_extension("a.b/page.tar.gz"), Some(".gz"));
        for name in [".env", "a.b/Makefile", "ends."] {
            assert_eq!(super::dotted_extension(name), None, "{name}");
        }
    }
}
