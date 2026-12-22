//! The commit form: summary, description, co-authors, commit options and the commit button,
//! as its own entity.
//!
//! The form owns the draft and its options menu. Shell passes a [`CommitFormContext`] each
//! frame (what is enabled, the button label, the author) and handles [`CommitEvent`]s: the
//! commit itself, reviews, the identity dialog and the assisted tools.

use super::local::CommitScope;
use super::*;
use gpui::{EventEmitter, Point};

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
    pub(super) github: bool,
    /// Whether "Propose commits" is offered, and if so whether it is available.
    pub(super) assisted: Option<bool>,
    /// Whether "Suggest commit message" is offered, and if so whether it is available.
    pub(super) suggestions: Option<bool>,
    pub(super) label: String,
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
            .overflow_y_scroll()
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
                Input::new(&self.draft.summary)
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
                                    gpui_component::tooltip::Tooltip::new(SUMMARY_HINT)
                                        .build(window, cx)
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
                    .bg(colors.background)
                    .child(
                        Textarea::new(&self.draft.description)
                            .aria_label("Commit description")
                            .appearance(false)
                            .disabled(!active),
                    )
                    // Desktop's action bar: 10px padding, 18×17 buttons and a separator.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .p(px(10.))
                            .rounded_b(px(crate::controls::metrics::BUTTON_RADIUS))
                            .bg(colors.surface)
                            .child(crate::controls::icon_button(
                                "toggle-commit-coauthors",
                                "Add co-authors",
                                crate::controls::Octicon::PERSON_ADD,
                                active,
                                show_coauthors,
                                colors,
                                cx.listener(|this, _, _, cx| {
                                    this.draft.show_coauthors = !this.draft.show_coauthors;
                                    cx.notify();
                                }),
                            )
                            .w(px(18.))
                            .h(px(17.)))
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(px(15.))
                                    .mx(px(5.))
                                    .bg(colors.border_strong),
                            )
                            .child(crate::controls::icon_button(
                                "toggle-commit-options",
                                "Commit options",
                                crate::controls::Octicon::GEAR,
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
                            .h(px(17.))
                            .aria_label("Configure commit options")),
                    ),
            )
            .when(show_coauthors, |form| {
                form.child(
                    Input::new(&self.draft.coauthors)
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
                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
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
            .child(crate::controls::primary_button(
                "commit-local",
                context.label.clone(),
                enabled && !self.draft.summary.read(cx).value().trim().is_empty(),
                colors,
                cx.listener(|_, _, _, cx| cx.emit(CommitEvent::Commit)),
            ).justify_center().truncate())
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
        .tooltip(move |window, cx| {
            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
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
            inspection.status.changes.iter().any(|change| {
                self.changes.includes(change)
                    && !change.is_staged()
                    && !inspection.status.overlaps_staging(&change.path)
            })
        });
        let author = self
            .commit_author
            .as_ref()
            .filter(|(id, _)| Some(*id) == self.active)
            .and_then(|(_, person)| person.clone());
        let author_image = author
            .as_ref()
            .and_then(|person| super::inspection::noreply_user(&person.email))
            .and_then(|user| self.history.read(cx).avatar(user));
        CommitFormContext {
            active,
            available: self.local_commit_available(),
            staged: inspection
                .is_some_and(|inspection| inspection.status.changes.iter().any(Change::is_staged)),
            staged_ready,
            preserve_ready,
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
            label: self.commit_button_label(cx),
            busy: self.activity().busy(),
            author,
            author_image,
            colors,
        }
    }

    /// Gives the commit form this frame's state.
    pub(super) fn push_commit_context(&mut self, colors: Palette, cx: &mut Context<Self>) {
        let context = self.commit_form_context(colors, cx);
        self.commit.update(cx, |form, _| form.set_context(context));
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
