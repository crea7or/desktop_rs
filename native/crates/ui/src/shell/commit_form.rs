//! The commit form: summary, description, co-authors, commit options and the commit button,
//! as its own entity.
//!
//! The form owns the draft and its options menu. Shell passes a [`CommitFormContext`] each
//! frame (what is enabled, the button label, the author) and handles [`CommitEvent`]s: the
//! commit itself, reviews, the identity dialog and the assisted tools.

use super::local::CommitScope;
use super::*;
use desktop_core::Inspection;
use gpui::{EventEmitter, Point};
use gpui_component::Sizable as _;

const SUMMARY_HINT: &str = "Great commit summaries contain fewer than 50 characters. Place extra information in the description field.";

/// The window's state that the commit form reads, pushed by Shell every frame.
#[derive(Clone)]
pub(super) struct CommitFormContext {
    /// The main surfaces accept input.
    pub(super) active: bool,
    /// The repository can take a commit from the working tree.
    pub(super) available: bool,
    /// Some changes are staged outside Desktop.
    pub(super) staged: bool,
    /// A staged commit is possible: no operation, a branch and no conflicts.
    pub(super) staged_ready: bool,
    /// Some included unstaged change does not overlap the index.
    pub(super) preserve_ready: bool,
    /// Desktop's hint for summaries over 50 characters is on.
    pub(super) summary_hint: bool,
    /// The commit has a summary, typed or Desktop's for a single file.
    pub(super) summarized: bool,
    pub(super) github: bool,
    /// Whether "Propose commits" is offered, and if so whether it is available.
    pub(super) assisted: Option<bool>,
    /// Whether "Suggest commit message" is offered, and if so whether it is available.
    pub(super) suggestions: Option<bool>,
    /// The button's commit is running.
    pub(super) committing: bool,
    pub(super) label: String,
    /// How many of the label's last bytes are bold.
    pub(super) label_strong: usize,
    /// A local write is running.
    pub(super) busy: bool,
    pub(super) author: Option<desktop_core::IdentityPerson>,
    pub(super) author_image: Option<Arc<gpui::RenderImage>>,
    pub(super) colors: Palette,
}

/// What the commit form asks Shell to do.
pub(super) enum CommitEvent {
    /// Commit the working selection, as the Submit command does.
    Commit,
    Review(CommitScope),
    Identity,
    GitHubCoauthors,
    Assisted,
    SuggestMessage,
}

/// Desktop's `min-height` of the description above its action bar.
const DESCRIPTION_HEIGHT: f32 = 80.;
/// The icons of the description's action bar.
const ACTION_ICON_SIZE: f32 = 13.;
const SMALL_BUTTON_HEIGHT: f32 = 21.;

pub(super) struct CommitForm {
    pub(super) draft: CommitDraft,
    /// Where the commit options menu is open.
    commit_options_at: Option<Point<Pixels>>,
    context: Option<CommitFormContext>,
}

impl EventEmitter<CommitEvent> for CommitForm {}

impl Render for CommitForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.context {
            Some(context) => self.form_view(context, cx),
            None => div().into_any_element(),
        }
    }
}

impl CommitForm {
    pub(super) fn new(draft: CommitDraft) -> Self {
        Self {
            draft,
            commit_options_at: None,
            context: None,
        }
    }

    pub(super) fn set_context(&mut self, context: CommitFormContext) {
        self.context = Some(context);
    }

    fn form_view(&self, context: &CommitFormContext, cx: &Context<Self>) -> gpui::AnyElement {
        let active = context.active;
        let colors = context.colors;
        let enabled = active && context.available;
        let staged = context.staged;
        let staged_enabled = active
            && !self.draft.amend
            && !self.draft.summary.read(cx).value().trim().is_empty()
            && context.staged_ready;
        let preserve_enabled = staged_enabled && context.preserve_ready;
        let show_coauthors =
            self.draft.show_coauthors || !self.draft.coauthors.read(cx).value().trim().is_empty();
        let options_changed = self.draft.sign_off || self.draft.allow_empty;
        // Desktop's IdealSummaryLength.
        let long_summary =
            context.summary_hint && self.draft.summary.read(cx).value().chars().count() > 50;
        div()
            .id("commit-composer")
            .p(px(10.))
            .max_h(gpui::relative(0.55))
            .scroll_y()
            .border_t_1()
            .border_color(colors.border)
            .bg(colors.surface_alt)
            .flex()
            .flex_col()
            // Desktop's --spacing between the summary, description and commit button.
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(self.commit_avatar(context, cx))
                    .child(
                div().flex_1().min_w_0().child(
                crate::controls::text_input(&self.draft.summary, colors)
                    .aria_label("Commit summary")
                    .disabled(!active)
                    .when(long_summary, |input| {
                        input.suffix(
                            div()
                                .id("summary-length-hint")
                                .role(Role::Image)
                                .aria_label(SUMMARY_HINT)
                                .child(crate::controls::octicon(
                                    crate::controls::Octicon::LIGHT_BULB,
                                    colors.status_modified,
                                ))
                                .tooltip(|window, cx| {
                                    crate::controls::tooltip(SUMMARY_HINT, window, cx)
                                }),
                        )
                    }),
                )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                    .border_1()
                    .border_color(colors.border_strong)
                    .bg(colors.surface)
                    .child(
                        // The toolkit pads the text by 4px at the sides at this size;
                        // Desktop by 5px all round.
                        div().px(px(1.)).py(px(5.)).child(
                            crate::controls::text_area(&self.draft.description, colors)
                                .with_size(gpui_component::Size::XSmall)
                                .aria_label("Commit description")
                                .appearance(false)
                                .h(px(DESCRIPTION_HEIGHT - 10.))
                                .disabled(!active),
                        ),
                    )
                    // Desktop's action bar: 10px padding, 18×17 buttons and a separator.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .p(px(10.))
                            .child(crate::controls::sized_icon_button(
                                "toggle-commit-coauthors",
                                "Add co-authors",
                                crate::controls::Octicon::ADD_AUTHOR,
(18., ACTION_ICON_SIZE),
                                active,
                                show_coauthors,
                                colors,
                                cx.listener(|this, _, _, cx| {
                                    this.draft.show_coauthors = !this.draft.show_coauthors;
                                    cx.notify();
                                }),
                            )
                            .w(px(18.))
                            .min_h_0()
                            .h(px(17.)))
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(px(15.))
                                    .mx(px(5.))
                                    .bg(colors.border_strong),
                            )
                            .child(crate::controls::sized_icon_button(
                                "toggle-commit-options",
                                "Commit options",
                                crate::controls::Octicon::GEAR,
(ACTION_ICON_SIZE, ACTION_ICON_SIZE),
                                active,
                                self.commit_options_at.is_some() || options_changed,
                                colors,
                                cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                                    this.commit_options_at = match this.commit_options_at {
                                        Some(_) => None,
                                        None => Some(event.position()),
                                    };
                                    cx.notify();
                                }),
                            )
                            .w(px(18.))
                            .min_h_0()
                            .h(px(17.))
                            .aria_label("Configure commit options")),
                    ),
            )
            .when(show_coauthors, |form| {
                form.child(
                    crate::controls::text_input(&self.draft.coauthors, colors)
                        .aria_label("Commit coauthors")
                        .disabled(!active),
                )
                .when(context.github, |form| {
                    form.child(button(
                        "find-commit-coauthors",
                        "Add GitHub coauthors…",
                        active,
                        colors,
                        cx.listener(|_, _, _, cx| cx.emit(CommitEvent::GitHubCoauthors)),
                    ))
                })
            })
            .when(self.draft.amend, |form| {
                form.child(
                    div()
                        .id("amend-notice")
                        .role(Role::Status)
                        .flex()
                        .items_start()
                        .gap(px(6.))
                        .p(px(8.))
                        .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                        .border_1()
                        .border_color(colors.border)
                        .bg(colors.background)
                        .type_small()
                        .child(crate::controls::octicon(crate::controls::Octicon::INFO, colors.accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(text!("Your changes will modify your most recent commit."))
                                .child(crate::controls::link_button(
                                    "stop-amending",
                                    "Stop amending",
                                    active,
                                    colors,
                                    cx.listener(|form, _, _, cx| {
                                        form.draft.amend = false;
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
            })
            .when(staged, |panel| {
                panel
                    .child(status(
                        "external-index",
                        "Choose which changes to commit. Paths that overlap the index are excluded from an unstaged commit.",
                        false,
                        colors,
                    ))
                    .child(button(
                        "review-staged-commit",
                        "Review staged commit…",
                        staged_enabled,
                        colors,
                        cx.listener(|_, _, _, cx| cx.emit(CommitEvent::Review(CommitScope::Staged))),
                    ))
                    .child(button(
                        "review-unstaged-commit",
                        "Review unstaged selection…",
                        preserve_enabled,
                        colors,
                        cx.listener(|_, _, _, cx| {
                            cx.emit(CommitEvent::Review(CommitScope::PreserveStaged))
                        }),
                    ))
            })
            .when_some(context.assisted, |form, available| {
                form.child(button(
                    "assisted-commit",
                    "Propose commits…",
                    enabled && available,
                    colors,
                    cx.listener(|_, _, _, cx| cx.emit(CommitEvent::Assisted)),
                ))
            })
            .when_some(context.suggestions, |form, available| {
                form.child(button(
                    "suggest-commit-message",
                    "Suggest commit message…",
                    enabled && available,
                    colors,
                    cx.listener(|_, _, _, cx| cx.emit(CommitEvent::SuggestMessage)),
                ))
            })
            .child(crate::controls::primary_button_frame(
                "commit-local",
                context.label.clone(),
                enabled && context.summarized,
                colors,
                cx.listener(|_, _, _, cx| cx.emit(CommitEvent::Commit)),
            )
            .when(context.committing, |button| {
                button.child(crate::controls::spinner(colors.button_text))
            })
            .child(crate::controls::strong_tail(context.label.clone(), context.label_strong))
            .justify_center()
            .truncate())
            .children(self.commit_options_menu(context, cx))
            .into_any_element()
    }

    fn commit_avatar(&self, context: &CommitFormContext, cx: &Context<Self>) -> gpui::AnyElement {
        let (active, colors) = (context.active, context.colors);
        let person = context.author.clone();
        let label: SharedString = match &person {
            Some(person) => format!("Committing as {} <{}>", person.name, person.email).into(),
            None => "No commit author is configured. Choose a commit identity.".into(),
        };
        let face = match &person {
            Some(person) => super::inspection::author_avatar(
                &person.name,
                &person.email,
                25.,
                context.author_image.clone(),
            ),
            None => div()
                .flex_none()
                .size(px(25.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(colors.surface_alt)
                .border_1()
                .border_color(colors.border_strong)
                .child(crate::controls::octicon(
                    crate::controls::Octicon::PERSON,
                    colors.muted,
                ))
                .into_any_element(),
        };
        let tip = label.clone();
        crate::controls::plain_button_frame(
            "commit-avatar",
            label,
            active,
            colors,
            cx.listener(|_, _, _, cx| cx.emit(CommitEvent::Identity)),
        )
        .tooltip(move |window, cx| crate::controls::tooltip(tip.clone(), window, cx))
        .flex_none()
        .p_0()
        .gap_0()
        .min_h_0()
        .border_0()
        .rounded_full()
        .bg(gpui::transparent_black())
        .child(face)
        .into_any_element()
    }

    /// Desktop's commit options menu, opened from the gear in the description's action bar.
    fn commit_options_menu(
        &self,
        context: &CommitFormContext,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let at = self.commit_options_at?;
        let (busy, colors) = (context.busy, context.colors);
        let item =
            |id: &'static str, label: &'static str, on: bool, toggle: fn(&mut CommitDraft)| {
                crate::controls::menu_item(
                    id,
                    label,
                    !busy,
                    colors,
                    cx.listener(move |form, _, _, cx| {
                        toggle(&mut form.draft);
                        form.commit_options_at = None;
                        cx.notify();
                    }),
                )
                .role(Role::MenuItemCheckBox)
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .pl(px(8.))
                // The check sits before the label.
                .flex_row_reverse()
                .child(div().flex_none().size(px(12.)).when(on, |el| {
                    el.child(crate::controls::octicon(
                        crate::controls::Octicon::CHECK,
                        colors.text,
                    ))
                }))
            };
        let menu = div()
            .id("commit-options-menu")
            .role(Role::Menu)
            .aria_label("Commit options")
            .occlude()
            .w(px(240.))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .text_color(colors.text)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|form, _, _, cx| {
                form.commit_options_at = None;
                cx.notify();
            }))
            .on_key_down(cx.listener(|form, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    form.commit_options_at = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(item(
                "commit-option-sign-off",
                "Add Signed-off-by trailer",
                self.draft.sign_off,
                |draft| draft.sign_off = !draft.sign_off,
            ))
            .child(item(
                "commit-option-empty",
                "Allow empty commit",
                self.draft.allow_empty,
                |draft| draft.allow_empty = !draft.allow_empty,
            ))
            .child(crate::controls::menu_separator(colors))
            .child(item(
                "commit-option-amend",
                "Amend last commit",
                self.draft.amend,
                |draft| draft.amend = !draft.amend,
            ));
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(at)
                    .anchor(gpui::Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

impl Shell {
    /// The commit draft, read through the form that owns it.
    pub(super) fn draft<'a>(&self, cx: &'a App) -> &'a CommitDraft {
        &self.commit.read(cx).draft
    }

    /// Puts `draft` in the form and returns the one it replaces.
    pub(super) fn replace_draft(&mut self, draft: CommitDraft, cx: &mut App) -> CommitDraft {
        self.commit.update(cx, |form, cx| {
            cx.notify();
            std::mem::replace(&mut form.draft, draft)
        })
    }

    fn commit_form_context(&self, colors: Palette, cx: &Context<Self>) -> CommitFormContext {
        let active = self.activity().navigable();
        let inspection = self.inspection();
        let staged_ready = inspection.is_some_and(|inspection| {
            inspection.operation.is_none()
                && inspection.status.branch.is_some()
                && !inspection
                    .status
                    .changes
                    .iter()
                    .any(|change| change.kind == desktop_core::ChangeKind::Conflicted)
        });
        let preserve_ready = inspection.is_some_and(|inspection| {
            // Offered only beside staged changes.
            let changes = &inspection.status.changes;
            changes.iter().any(Change::is_staged) && {
                let staged = inspection.status.staged_paths();
                changes.iter().any(|change| {
                    self.changes.includes(change)
                        && !change.is_staged()
                        && !staged.overlaps(&change.path)
                })
            }
        });
        let author = self
            .commit_author
            .as_ref()
            .filter(|(id, _)| Some(*id) == self.active)
            .and_then(|(_, person)| person.clone());
        let author_image = author
            .as_ref()
            .and_then(|_| self.history.read(cx).own_avatar());
        let label = self.commit_button_label(cx);
        CommitFormContext {
            active,
            // As Desktop, committing takes a selected file, unless the commit may be empty.
            available: self.local_commit_available()
                && (self.draft(cx).amend
                    || self.draft(cx).allow_empty
                    || inspection.is_some_and(|inspection| {
                        let changes = &inspection.status.changes;
                        changes.iter().any(|change| self.changes.includes(change))
                    })),
            staged: inspection
                .is_some_and(|inspection| inspection.status.changes.iter().any(Change::is_staged)),
            staged_ready,
            preserve_ready,
            summarized: self.effective_summary(cx).is_some(),
            summary_hint: matches!(self.settings.value(Key::CommitLength), Value::Toggle(true)),
            github: self.services.github.is_some(),
            assisted: self
                .services
                .assisted
                .is_some()
                .then(|| self.assisted_available(cx)),
            suggestions: self
                .copilot_suggestions_available()
                .then(|| self.assisted_selection_available()),
            committing: self.running_work() == Some(&RunningWork::Committing),
            label: label.0,
            label_strong: label.1,
            busy: self.activity().busy(),
            author,
            author_image,
            colors,
        }
    }

    /// Gives the commit form this frame's state.
    pub(super) fn push_commit_context(
        &mut self,
        colors: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = self.commit_form_context(colors, cx);
        let placeholder: SharedString = self
            .default_summary()
            .map_or_else(|| SUMMARY_PLACEHOLDER.into(), Into::into);
        self.commit.update(cx, |form, cx| {
            form.set_context(context);
            if form.draft.summary_placeholder != placeholder {
                form.draft.summary_placeholder = placeholder.clone();
                form.draft.summary.update(cx, |field, cx| {
                    field.set_placeholder(placeholder, window, cx)
                });
            }
        });
    }

    /// Desktop's undo bar under the commit button: the newest commit that is not on a remote,
    /// unless a tag points at it, an operation is in progress or the draft amends. It opens
    /// and closes as Desktop's does.
    pub(super) fn undo_commit_bar(
        &self,
        inspection: &Inspection,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        use crate::motion::{self, Motion, Phase};
        // `--undo-animation-duration`, over a height the bar never reaches.
        const OPEN: Motion = Motion::new(500, motion::EASE_IN);
        const CLOSE: Motion = Motion::new(500, motion::EASE_OUT);
        const MAX_HEIGHT: f32 = 200.;
        let shown = latest_local_commit(inspection)
            .filter(|_| inspection.operation.is_none() && !self.commit.read(cx).draft.amend)
            .map(|commit| {
                let enabled = active && !self.activity().busy();
                let undo = button(
                    "undo-commit-button",
                    "Undo",
                    enabled,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.undo_latest_commit(window, cx)),
                )
                // Desktop's `small-button`.
                .type_small()
                .px(px(5.))
                .min_h_0()
                .h(px(SMALL_BUTTON_HEIGHT))
                .when(!enabled, |button| {
                    button.tooltip(|window, cx| {
                        crate::controls::tooltip(
                            "Undo is disabled while the repository is being updated",
                            window,
                            cx,
                        )
                    })
                });
                let when: SharedString = format!(
                    "Committed {}",
                    crate::time::display(&commit.authored_at, None)
                )
                .into();
                let summary = SharedString::from(commit.summary.clone());
                let bar = undo_bar(when.clone(), summary.clone(), colors)
                    .id("undo-commit")
                    .role(Role::Group)
                    .aria_label("Undo commit")
                    .child(div().flex_none().p(px(10.)).pl_0().child(undo))
                    .into_any_element();
                ((when, summary), bar)
            });
        motion::presence(
            // Another repository's bar enters anew.
            SharedString::from(format!("undo-commit-{:?}", self.active)),
            shown,
            OPEN.total(),
            CLOSE.total(),
            move |(when, summary)| {
                undo_bar(when.clone(), summary.clone(), colors).into_any_element()
            },
            |bar, phase| {
                let height = match phase {
                    Phase::Entering(time) => OPEN.at(time),
                    Phase::Leaving(time) => 1. - CLOSE.at(time),
                };
                div()
                    .flex_none()
                    .when(height < 1., |frame| {
                        frame.max_h(px(MAX_HEIGHT * height)).overflow_hidden()
                    })
                    .child(bar)
            },
        )
    }

    /// Desktop's Undo: asks first for a merge commit, or when the working tree has changes
    /// and the "Undo commit" prompt is on; otherwise undoes at once.
    pub(super) fn undo_latest_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inspection) = self.inspection().cloned() else {
            return;
        };
        let Some(commit) = latest_local_commit(&inspection) else {
            return;
        };
        let merge = commit.parents.len() > 1;
        let dirty = !inspection.status.changes.is_empty();
        let prompt = matches!(
            self.settings.value(Key::PromptUndoCommit),
            Value::Toggle(true)
        );
        if merge || (dirty && prompt) {
            const MERGE: &str = "Undoing a merge commit will apply the changes from the merge into your working directory, and committing again will create an entirely new commit. This means you will lose the merge commit and, as a result, commits from the merged branch could disappear from this branch.";
            let detail = match (merge, dirty) {
                (false, _) => "You have changes in progress. Undoing the commit might result in some of these changes being lost. Do you want to continue anyway?".to_owned(),
                (true, false) => format!("{MERGE}\n\nDo you want to continue anyway?"),
                (true, true) => format!("You have changes in progress. Undoing the merge commit might result in some of these changes being lost.\n\n{MERGE}\n\nDo you want to continue anyway?"),
            };
            self.confirm_local(desktop_core::LocalAction::UndoCommit, detail, window, cx);
            return;
        }
        if self.activity().busy() || inspection.operation.is_some() {
            return;
        }
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let request = LocalRequest {
            expected: inspection.status.clone(),
            action: desktop_core::LocalAction::UndoCommit,
        };
        self.execute_local_request(registration, request, window, cx);
    }

    pub(super) fn commit_form_view(&self) -> gpui::AnyElement {
        self.commit.clone().into_any_element()
    }

    pub(super) fn on_commit_event(
        &mut self,
        _: &Entity<CommitForm>,
        event: &CommitEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            CommitEvent::Commit => self.run(Command::Submit, window, cx),
            CommitEvent::Review(scope) => self.preview_local_commit(*scope, window, cx),
            CommitEvent::Identity => self.open_commit_identity(window, cx),
            CommitEvent::GitHubCoauthors => self.open_github_coauthors(window, cx),
            CommitEvent::Assisted => self.open_assisted_consent(window, cx),
            CommitEvent::SuggestMessage => self.open_message_suggestion(window, cx),
        }
    }
}

/// The undo bar's frame and text.
fn undo_bar(when: SharedString, summary: SharedString, colors: Palette) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .justify_between()
        // As tall with its button as without, so that nothing jumps when the button goes.
        .min_h(px(SMALL_BUTTON_HEIGHT + 20.))
        .border_t_1()
        .border_color(colors.border)
        .bg(colors.surface_alt)
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .py(px(5.))
                .pl(px(10.))
                .mr(px(5.))
                .type_small()
                .child(div().truncate().text_color(colors.muted).child(when))
                .child(div().truncate().child(summary)),
        )
}

/// The commit Desktop's undo bar offers: HEAD, when it is the newest commit, is not on a
/// remote and no tag points at it.
fn latest_local_commit(inspection: &Inspection) -> Option<&desktop_core::Commit> {
    let head = inspection.status.head.as_ref()?;
    let commit = inspection
        .history
        .commits
        .first()
        .filter(|commit| inspection.history.offset == 0 && &commit.id == head)?;
    let tagged = inspection.refs.iter().any(|reference| {
        reference.name.starts_with("refs/tags/") && reference.tag_commit.as_ref() == Some(head)
    });
    (inspection.history.local_only.contains(head) && !tagged).then_some(commit)
}
