use super::*;
use desktop_core::diff::Syntax;

/// The diff options button's width; the popover's right edge lines up with its own.
const OPTIONS_BUTTON_WIDTH: f32 = 42.;
const MONOSPACE: &str = crate::controls::MONOSPACE_FAMILY;

impl DiffView {
    /// Desktop's diff context menu: Copy, Select all, expanding the whole file and, where
    /// line selection applies, discarding the selected lines.
    #[allow(clippy::too_many_arguments)]
    fn diff_context_menu(
        &self,
        at: gpui::Point<gpui::Pixels>,
        active: bool,
        eligible: bool,
        expanded: bool,
        count: usize,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        type MenuAction = Box<dyn Fn(&mut DiffView, &mut Window, &mut Context<DiffView>)>;
        let item = |id: &'static str, label: &'static str, enabled: bool, action: MenuAction| {
            crate::controls::menu_item(
                id,
                label,
                enabled,
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.state.menu_at = None;
                    action(this, window, cx);
                    cx.notify();
                }),
            )
        };
        let menu = div()
            .id("diff-context-menu")
            .track_focus(&self.menu_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.state.menu_at = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .role(Role::Menu)
            .aria_label("Diff actions")
            .occlude()
            .w(px(230.))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.state.menu_at = None;
                cx.notify();
            }))
            .child(item(
                "diff-menu-copy",
                "Copy",
                active && self.state.text_rows.is_some(),
                Box::new(|this, _, cx| this.copy_text(cx)),
            ))
            .child(item(
                "diff-menu-select-all",
                "Select all",
                active && count > 0,
                Box::new(move |this, _, _| {
                    if count > 0 {
                        this.state.text_rows = Some(0..=count - 1);
                        this.state.text_anchor = Some(0);
                    }
                }),
            ))
            .child(crate::controls::menu_separator(colors))
            .child(item(
                "diff-menu-expand",
                if expanded {
                    "Collapse expanded lines"
                } else {
                    "Expand whole file"
                },
                active,
                Box::new(|this, _, cx| this.review_option(ReviewOption::Context, cx)),
            ))
            .when(eligible, |menu| {
                menu.child(crate::controls::menu_separator(colors)).child(
                    item(
                        "diff-menu-discard",
                        "Discard selected lines…",
                        active && !self.state.included.is_empty(),
                        Box::new(|_, _, cx| cx.emit(DiffEvent::DiscardLines)),
                    )
                    .text_color(colors.alert),
                )
            });
        gpui::deferred(
            gpui::anchored()
                .position(at)
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
        .with_priority(1)
    }

    /// Desktop's diff options control: a gear and triangle that opens the Diff Options
    /// popover under it, aligned to its right edge.
    fn diff_options_button(
        &self,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let open = self.state.options_open;
        let button = crate::controls::plain_button_frame(
            "diff-options",
            "Diff Options",
            active,
            colors,
            cx.listener(|this, _, _, cx| {
                this.state.options_open = !this.state.options_open;
                cx.notify();
            }),
        )
        .aria_expanded(open)
        // Assistive technology opens and closes the popover by expanding the button.
        .on_a11y_action(gpui::accesskit::Action::Expand, {
            let shell = cx.weak_entity();
            move |_, _, cx| {
                shell
                    .update(cx, |this, cx| {
                        this.state.options_open = true;
                        cx.notify();
                    })
                    .ok();
            }
        })
        .on_a11y_action(gpui::accesskit::Action::Collapse, {
            let shell = cx.weak_entity();
            move |_, _, cx| {
                shell
                    .update(cx, |this, cx| {
                        this.state.options_open = false;
                        cx.notify();
                    })
                    .ok();
            }
        })
        .tooltip(|window, cx| {
            gpui_component::tooltip::Tooltip::new("Diff Options").build(window, cx)
        })
        .h(px(crate::controls::metrics::CONTROL_HEIGHT))
        .w(px(OPTIONS_BUTTON_WIDTH))
        .justify_center()
        .px_0()
        .gap(px(2.))
        .border_0()
        .bg(if open {
            colors.selected
        } else {
            gpui::transparent_black()
        })
        .when(active, |el| el.hover(|s| s.bg(colors.hover)))
        .child(crate::controls::octicon(
            crate::controls::Octicon::GEAR,
            colors.muted,
        ))
        .child(
            crate::controls::octicon(crate::controls::Octicon::TRIANGLE_DOWN, colors.muted)
                .size(px(12.)),
        );
        div()
            .relative()
            .flex_none()
            .child(button)
            .when(open, |wrapper| {
                wrapper.child(
                    gpui::deferred(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopRight)
                            .position_mode(gpui::AnchoredPositionMode::Local)
                            .position(gpui::point(
                                px(OPTIONS_BUTTON_WIDTH),
                                px(crate::controls::metrics::CONTROL_HEIGHT + 4.),
                            ))
                            .snap_to_window_with_margin(px(8.))
                            .child(self.diff_options_popover(active, colors, cx)),
                    )
                    .with_priority(1),
                )
            })
    }

    /// Desktop's Diff Options popover: Whitespace and Diff display, followed by this port's
    /// line tools.
    fn diff_options_popover(
        &self,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(review) = self.state.ready() else {
            return div().into_any_element();
        };
        let legend = |text: &'static str| {
            div()
                .id(text)
                .role(Role::Heading)
                .aria_level(4)
                .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(colors.muted)
                .child(text)
        };
        let mode = self.options();
        let eligible = review.selection_unavailable.is_none() && !mode.hide_whitespace;
        let mut controls = div()
            .id("diff-options-panel")
            .flex()
            .flex_wrap()
            .flex_none()
            .gap_1();
        controls = controls.child(
            button(
                "diff-context",
                "Expand context",
                active,
                colors,
                cx.listener(|this, _, _, cx| this.review_option(ReviewOption::Context, cx)),
            )
            .aria_toggled(if mode.expand {
                Toggled::True
            } else {
                Toggled::False
            }),
        );
        controls = controls.child(button(
            "copy-diff-lines",
            "Copy lines",
            active && self.state.text_rows.is_some(),
            colors,
            cx.listener(|this, _, _, cx| this.copy_text(cx)),
        ));
        controls = controls.child(button(
            "diff-tab-width",
            format!("Tab width {}", mode.tab_width),
            active,
            colors,
            cx.listener(|this, _, _, cx| this.review_option(ReviewOption::TabWidth, cx)),
        ));
        if eligible {
            controls = controls
                .child(button(
                    "include-all-diff",
                    "Include all lines",
                    active,
                    colors,
                    cx.listener(|this, _, _, cx| {
                        if let Some(review) = this.state.selectable() {
                            this.set_included(review.document.changed_lines().collect(), cx);
                        }
                    }),
                ))
                .child(button(
                    "exclude-all-diff",
                    "Exclude all lines",
                    active,
                    colors,
                    cx.listener(|this, _, _, cx| this.set_included(BTreeSet::new(), cx)),
                ));
            for (id, label, reverse) in [
                ("copy-selected-patch", "Copy patch", false),
                ("copy-reverse-patch", "Copy reverse patch", true),
            ] {
                controls = controls.child(button(
                    id,
                    label,
                    active && !self.state.included.is_empty(),
                    colors,
                    cx.listener(move |this, _, _, cx| this.copy_selected_patch(reverse, cx)),
                ));
            }
            let selected = active && !self.state.included.is_empty();
            controls = controls.child(button(
                "discard-diff-lines",
                "Discard selected lines…",
                selected,
                colors,
                cx.listener(|_, _, _, cx| cx.emit(DiffEvent::DiscardLines)),
            ));
        }
        let interactive = review.selection_unavailable.is_none();
        div()
            .id("diff-options-popover")
            .role(Role::Dialog)
            .aria_label("Diff Options")
            .occlude()
            .w(px(320.))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .text_color(colors.text)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.state.options_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("diff-options-heading")
                    .role(Role::Heading)
                    .aria_level(3)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Diff Options"),
            )
            .child(
                div()
                    .id("diff-options-whitespace")
                    .role(Role::Group)
                    .aria_label("Whitespace")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(legend("Whitespace"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(crate::controls::checkbox(
                                "diff-whitespace",
                                "Hide whitespace changes",
                                if mode.hide_whitespace {
                                    Toggled::True
                                } else {
                                    Toggled::False
                                },
                                active,
                                colors,
                                cx.listener(|this, _, _, cx| {
                                    this.review_option(ReviewOption::Whitespace, cx)
                                }),
                            ))
                            .child(gpui::Text::new_inaccessible(
                                "Hide whitespace changes".into(),
                            )),
                    )
                    .when(interactive, |group| {
                        group.child(
                            div()
                                .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                .text_color(colors.muted)
                                .child(
                                    "Interacting with individual lines or hunks will be disabled \
                                     while hiding whitespace.",
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .id("diff-options-display")
                    .role(Role::RadioGroup)
                    .aria_label("Diff display")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(legend("Diff display"))
                    .children(
                        [
                            ("diff-unified", "Unified", false),
                            ("diff-split", "Split", true),
                        ]
                        .map(|(id, label, split)| {
                            crate::controls::radio(
                                id,
                                label,
                                mode.split == split,
                                active,
                                colors,
                                cx.listener(move |this, _, _, cx| {
                                    if this.options().split != split {
                                        this.review_option(ReviewOption::Layout, cx)
                                    }
                                }),
                            )
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(legend("Lines"))
                    .child(controls),
            )
            .into_any_element()
    }

    pub(super) fn review_view(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let DiffContext { active, colors, .. } = self.context;
        let panel = div()
            .id("file-review")
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p_2()
            .border_color(colors.border)
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    if !active
                        || this.state.ready().is_none()
                        || this.find.focus_handle(cx).is_focused(window)
                    {
                        return;
                    }
                    let count = this.state.rows.len();
                    if count == 0 {
                        return;
                    }
                    let previous = this
                        .state
                        .text_rows
                        .as_ref()
                        .map(|range| *range.end())
                        .or(this.state.text_anchor)
                        .unwrap_or(0);
                    let index = match event.keystroke.key.as_str() {
                        "up" => previous.saturating_sub(1),
                        "down" => (previous + 1).min(count - 1),
                        _ => return,
                    };
                    this.select_text(index, event.keystroke.modifiers.shift, true, cx);
                    cx.stop_propagation();
                }),
            );
        let Some(query) = &self.state.query else {
            // Desktop's History diff blankslate is plain text, and empty for a commit with
            // no files, so the two empty messages never show together.
            if self.context.tab == Tab::History {
                let empty_commit = self.context.empty_commit;
                return panel
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!empty_commit, |blank| {
                                blank.child(text!("No file selected"))
                            }),
                    )
                    .into_any_element();
            }
            return panel
                .child(
                    div().flex_1().flex().items_center().justify_center().child(
                        crate::controls::blankslate(
                            "no-file-selected",
                            crate::illustrations::empty_no_file_selected(),
                            "No file selected",
                            Some("Select a changed file to review its diff."),
                            colors,
                        )
                        .w(px(360.)),
                    ),
                )
                .into_any_element();
        };
        let conflicted = matches!(query, DiffQuery::Worktree { change, .. } if change.kind == desktop_core::ChangeKind::Conflicted);
        let submodule = match query {
            DiffQuery::Worktree { change, .. } | DiffQuery::Staged { change, .. } => {
                change.submodule
            }
            _ => None,
        };
        let ready = self.state.ready();
        let status_change = match query {
            DiffQuery::Worktree { change, .. } | DiffQuery::Staged { change, .. } => Some(change),
            _ => None,
        };
        // Desktop's diff header: the path, the diff options, and the file's status.
        let mut panel = panel.child(
            div()
                .id("diff-header")
                .flex()
                .items_center()
                .gap_2()
                .flex_none()
                .pb_2()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                        .truncate()
                        .child(text!(query.path().to_string())),
                )
                .when(ready.is_some(), |header| {
                    header.child(self.diff_options_button(active, colors, cx))
                })
                .when_some(status_change, |header, change| {
                    header.child(crate::controls::change_status_icon(change, colors))
                }),
        );
        if let Some([_, commit, modified, untracked]) = submodule {
            let mut details = vec!["Submodule"];
            if commit == b'C' {
                details.push("Checkout commit changed");
            }
            if modified == b'M' {
                details.push("Modified files inside");
            }
            if untracked == b'U' {
                details.push("Untracked files inside");
            }
            panel = panel.child(
                div()
                    .border_b_1()
                    .border_color(colors.border)
                    .py_1()
                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                    .text_color(colors.muted)
                    .child(text!(details.join(" · "))),
            );
        }
        if conflicted {
            let mut sides = div().flex().flex_wrap().gap_1();
            let rebasing = self.context.rebasing;
            for (id, label, side) in [
                ("conflict-base", "Base", ConflictSide::Base),
                (
                    "conflict-ours",
                    if rebasing { "Rebased branch" } else { "Ours" },
                    ConflictSide::Ours,
                ),
                (
                    "conflict-theirs",
                    if rebasing {
                        "Replayed commit"
                    } else {
                        "Theirs"
                    },
                    ConflictSide::Theirs,
                ),
            ] {
                let selected =
                    matches!(query, DiffQuery::Worktree { conflict, .. } if *conflict == side);
                sides = sides.child(
                    button(
                        id,
                        label,
                        active,
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(DiffQuery::Worktree { head, change, .. }) =
                                this.state.query.clone()
                            {
                                this.reopen(
                                    DiffQuery::Worktree {
                                        head,
                                        change,
                                        conflict: side,
                                    },
                                    window,
                                    cx,
                                );
                            }
                        }),
                    )
                    .aria_toggled(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    }),
                );
            }
            if self.context.native_actions
                && let DiffQuery::Worktree { change, .. } = query
                && change.submodule.is_none()
            {
                let path = change.path.clone();
                if self.context.suggestions {
                    let path = path.clone();
                    sides = sides.child(button(
                        "suggest-conflict-resolution",
                        "Suggest resolution…",
                        active,
                        colors,
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(DiffEvent::SuggestResolution(path.clone()))
                        }),
                    ));
                }
                sides = sides.child(button(
                    "stage-operation-resolution",
                    "Mark as resolved…",
                    active,
                    colors,
                    cx.listener(move |_, _, _, cx| {
                        cx.emit(DiffEvent::MarkResolved(path.clone()));
                    }),
                ));
            }
            panel = panel.child(sides);
        }
        if self.state.stale {
            return panel
                .child(status("diff-loading", "Loading file diff…", false, colors))
                .into_any_element();
        }
        let review = match &self.state.result {
            Some(Ok(review)) => review,
            Some(Err(error)) => {
                let label = match error {
                    DiffError::Changed => {
                        "The file changed while Git read it. Refresh and review again.".to_owned()
                    }
                    DiffError::Large => "This diff exceeds the preview limit.".to_owned(),
                    DiffError::Unavailable(message) => message.clone(),
                };
                return panel
                    .child(status("diff-unavailable", label, true, colors))
                    .when(
                        matches!(error, DiffError::Large) && !self.state.expanded_limit,
                        |panel| {
                            panel.child(button(
                                "load-large-diff",
                                "Load larger diff",
                                active,
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    if let Some(query) = this.state.query.clone() {
                                        this.state.expanded_limit = true;
                                        this.reopen(query, window, cx);
                                    }
                                }),
                            ))
                        },
                    )
                    .child(button(
                        "retry-file-diff",
                        "Retry diff",
                        active,
                        colors,
                        cx.listener(|this, _, window, cx| {
                            if this.context.tab == Tab::Changes {
                                cx.emit(DiffEvent::Refresh);
                            } else if let Some(query) = this.state.query.clone() {
                                this.reopen(query, window, cx);
                            }
                        }),
                    ))
                    .into_any_element();
            }
            None => return panel.into_any_element(),
        };
        if review.document.files.is_empty() {
            return panel
                .child(text!("There are no content differences."))
                .into_any_element();
        }
        if let Some(images) = self.image_review_view(active, colors, cx) {
            return panel.child(images).into_any_element();
        }
        let mode = self.options();
        let eligible = review.selection_unavailable.is_none() && !mode.hide_whitespace;
        // Two 50px line-number columns, or one per side in split view, after Desktop's
        // hunk handle when lines can be chosen.
        let handle_width: f32 = if eligible { 20. } else { 0. };
        let gutter_width: f32 = handle_width + if mode.split { 50. } else { 100. };
        // Desktop's hunk handle spans each run of changed rows: the run of every row, and
        // the lines of every run.
        let (row_runs, run_lines) = {
            let mut row_runs: Vec<Option<(usize, bool)>> =
                Vec::with_capacity(self.state.rows.len());
            let mut run_lines: Vec<Vec<LineId>> = Vec::new();
            let mut previous = false;
            for row in self.state.rows.iter() {
                let changed: Vec<LineId> = match row {
                    Row::Lines { left, right } => (*left)
                        .into_iter()
                        .chain(right.filter(|id| Some(*id) != *left))
                        .filter(|id| {
                            review
                                .document
                                .line(*id)
                                .is_some_and(|line| line.kind != Kind::Context)
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                if changed.is_empty() {
                    previous = false;
                    row_runs.push(None);
                } else {
                    let first = !previous;
                    if first {
                        run_lines.push(Vec::new());
                    }
                    let run = run_lines.len() - 1;
                    run_lines[run].extend(changed);
                    row_runs.push(Some((run, first)));
                    previous = true;
                }
            }
            let row_runs: Arc<[Option<(usize, bool)>]> = row_runs.into();
            let run_lines: Arc<[Vec<LineId>]> = run_lines.into();
            (row_runs, run_lines)
        };
        let rows = Arc::clone(&self.state.rows);
        let count = rows.len();
        let weak = cx.weak_entity();
        let included = self.state.included.clone();
        let selected = self.state.text_rows.clone();
        let found: Arc<[usize]> = self.state.matches.clone().into();
        let current = found.get(self.state.current_match).copied();
        let data = Arc::clone(review);
        let highlights = Arc::clone(&self.state.highlights);
        let inner = Arc::clone(&self.state.inner);
        panel
            // Desktop gives a commit's diff no notice: it is read-only by nature.
            .when_some(
                review
                    .selection_unavailable
                    .filter(|_| self.context.tab != Tab::History),
                |panel, message| {
                panel.child(
                    div()
                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                        .text_color(colors.muted)
                        .child(text!(message)),
                )
            },
            )
            .when(
                mode.hide_whitespace && review.selection_unavailable.is_none(),
                |panel| {
                    panel.child(text!(
                        "Show whitespace changes to edit line inclusion or copy a patch."
                    ))
                },
            )
            .when_some(self.state.notice, |panel, message| {
                panel.child(status("diff-selection-notice", message, false, colors))
            })
            .when(self.state.find_open, |panel| {
                panel.child(
                    div()
                        .id("diff-find-bar")
                        .flex()
                        .flex_wrap()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .child(
                            div().min_w_0().flex_1().child(
                                Input::new(&self.find)
                                    .aria_label("Find in diff")
                                    .disabled(!active),
                            ),
                        )
                        .child(
                            button(
                                "diff-find-previous",
                                "↑",
                                active && current.is_some(),
                                colors,
                                cx.listener(|this, _, _, cx| this.move_match(false, cx)),
                            )
                            .aria_label("Previous match"),
                        )
                        .child(
                            button(
                                "diff-find-next",
                                "↓",
                                active && current.is_some(),
                                colors,
                                cx.listener(|this, _, _, cx| this.move_match(true, cx)),
                            )
                            .aria_label("Next match"),
                        )
                        .when(!self.find.read(cx).value().is_empty(), |bar| {
                            bar.child(text!(if found.is_empty() {
                                "No matches".to_owned()
                            } else {
                                format!("{} of {}", self.state.current_match + 1, found.len())
                            }))
                        })
                        .child(
                            button(
                                "close-diff-find",
                                "×",
                                active,
                                colors,
                                cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                            )
                            .aria_label("Close find"),
                        ),
                )
            })
            .when_some(self.state.menu_at, |panel, at| {
                panel.child(self.diff_context_menu(at, active, eligible, mode.expand, count, colors, cx))
            })
            .child(
                div()
                    .id("file-diff-rows")
                    .role(Role::List)
                    .aria_label("Diff lines")
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            if active {
                                this.state.menu_at = Some(event.position);
                                window.focus(&this.menu_focus, cx);
                                cx.notify();
                            }
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    // Desktop wraps long lines: rows have measured heights and no
                    // horizontal scrolling.
                    .child(
                        div().size_full().child(
                            gpui::list((*self.state.scroll).clone(), move |index, _, _| {
                                {
                                        let row = &rows[index];
                                        let weak = weak.clone();
                                        let style = div()
                                            .id(("diff-row", index))
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .text_size(px(crate::controls::metrics::FONT_SIZE));
                                        let marked = selected
                                            .as_ref()
                                            .is_some_and(|range| range.contains(&index))
                                            || found.binary_search(&index).is_ok();
                                        let style = style.when(marked, |row| {
                                            row.bg(colors.accent.opacity(0.17))
                                        });
                                        match row {
                                            Row::Metadata { file, entry } => style
                                                .h(px(ROW_HEIGHT))
                                                .px_2()
                                                .gap_2()
                                                .bg(colors.surface_alt)
                                                .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                                .text_color(colors.muted)
                                                .child(
                                                    crate::controls::octicon(crate::controls::Octicon::INFO, colors.muted)
                                                        .size(px(12.)),
                                                )
                                                .child(text!(
                                                    String::from_utf8_lossy(
                                                        data.document.metadata(*file, *entry)
                                                    )
                                                    .into_owned()
                                                )),
                                            Row::Hunk { file, hunk } => {
                                                let (file, hunk) = (*file, *hunk);
                                                style
                                                    .h(px(ROW_HEIGHT))
                                                    .pr_2()
                                                    .bg(colors.diff_hunk)
                                                    .text_color(colors.diff_hunk_text)
                                                    .font_family(MONOSPACE)
                                                    // Desktop's hunk header gutter: the
                                                    // expansion handle's place, empty here.
                                                    .child(
                                                        div()
                                                            .w(px(gutter_width))
                                                            .h_full()
                                                            .flex_none()
                                                            .mr_2()
                                                            .border_r_1()
                                                            .border_color(colors.border),
                                                    )
                                                    .child(
                                                        div().flex_1().min_w_0().truncate().child(
                                                            text!(
                                                                String::from_utf8_lossy(
                                                                    data.document
                                                                        .hunk_title(file, hunk)
                                                                )
                                                                .into_owned()
                                                            ),
                                                        ),
                                                    )
                                            }
                                            Row::Section { hidden, header, .. } => {
                                                let (count, header) = (*hidden, *header);
                                                let fold_weak = weak.clone();
                                                let label = format!("Expand {count} hidden lines");
                                                style
                                                    .h(px(ROW_HEIGHT))
                                                    .pr_2()
                                                    .bg(colors.diff_hunk)
                                                    .text_color(colors.diff_hunk_text)
                                                    .font_family(MONOSPACE)
                                                    // Desktop's expand handle sits in the gutter
                                                    // only where lines are folded away.
                                                    .when(count == 0, |row| {
                                                        row.child(
                                                            div()
                                                                .w(px(gutter_width))
                                                                .h_full()
                                                                .flex_none()
                                                                .mr_2()
                                                                .border_r_1()
                                                                .border_color(colors.border),
                                                        )
                                                    })
                                                    .when(count > 0, |row| row.child(
                                                        crate::controls::plain_button_frame(
                                                            ("diff-expand-fold", index),
                                                            label.clone(),
                                                            active,
                                                            colors,
                                                            move |_, _, cx| {
                                                                let _ = fold_weak.update(
                                                                    cx,
                                                                    |shell, cx| {
                                                                        shell.review_option(ReviewOption::Context, cx)
                                                                    },
                                                                );
                                                            },
                                                        )
                                                        .tooltip(move |window, cx| {
                                                            gpui_component::tooltip::Tooltip::new(
                                                                label.clone(),
                                                            )
                                                            .build(window, cx)
                                                        })
                                                        .w(px(gutter_width))
                                                        .h_full()
                                                        .min_h(px(0.))
                                                        .flex_none()
                                                        .justify_center()
                                                        .p_0()
                                                        .mr_2()
                                                        .border_0()
                                                        .border_r_1()
                                                        .border_color(colors.border)
                                                        .rounded_none()
                                                        .bg(gpui::transparent_black())
                                                        .hover(|style| style.bg(colors.diff_selected))
                                                        .child(crate::controls::octicon(
                                                            crate::controls::Octicon::UNFOLD,
                                                            colors.diff_hunk_text,
                                                        )),
                                                    ))
                                                    .child(
                                                        div().flex_1().min_w_0().truncate().child(
                                                            text!(header
                                                                .map(|header| header.to_string())
                                                                .unwrap_or_default()),
                                                        ),
                                                    )
                                            }
                                            Row::Lines { left, right } => {
                                                // A wrapped line makes the row taller; its
                                                // gutters and handle stretch to match.
                                                let style = style.min_h(px(ROW_HEIGHT)).items_stretch();
                                                let pane = |id: Option<LineId>, side| {
                                                    let mut pane = div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .items_stretch()
                                                        .when(mode.split && side == 1, |pane| {
                                                            pane.border_l_1()
                                                                .border_color(colors.border)
                                                        });
                                                    if let Some(id) = id
                                                        && let Some(line) = data.document.line(id)
                                                    {
                                                        let glyph = match line.kind {
                                                            Kind::Added if mode.show_marks => "+",
                                                            Kind::Removed if mode.show_marks => "−",
                                                            _ => " ",
                                                        };
                                                        let source = data.document.content(line);
                                                        let decoded = String::from_utf8_lossy(
                                                            source.get(..4096).unwrap_or(source),
                                                        );
                                                        let text = decoded.replace(
                                                            '\t',
                                                            &" ".repeat(mode.tab_width),
                                                        );
                                                        let old = line
                                                            .old
                                                            .map(|value| value.to_string())
                                                            .unwrap_or_default();
                                                        let new = line
                                                            .new
                                                            .map(|value| value.to_string())
                                                            .unwrap_or_default();
                                                        let label = format!(
                                                            "{text}{}",
                                                            if source.len() > 4096 {
                                                                "…"
                                                            } else {
                                                                ""
                                                            }
                                                        );
                                                        let accessible = format!(
                                                            "{} {old} {new} {text}{}",
                                                            match line.kind {
                                                                Kind::Added => "Added",
                                                                Kind::Removed => "Removed",
                                                                Kind::Context => "Context",
                                                            },
                                                            if line.no_newline {
                                                                " · No final newline"
                                                            } else {
                                                                ""
                                                            }
                                                        );
                                                        let text_weak = weak.clone();
                                                        let new_side = if mode.split {
                                                            side == 1
                                                        } else {
                                                            line.kind != Kind::Removed
                                                        };
                                                        let offset = |point: usize| {
                                                            point
                                                                + source[..point]
                                                                    .iter()
                                                                    .filter(|&&byte| byte == b'\t')
                                                                    .count()
                                                                    * (mode.tab_width - 1)
                                                        };
                                                        let spans = highlights
                                                            .spans(id, new_side)
                                                            .iter()
                                                            .filter(|(range, _)| {
                                                                range.end <= source.len().min(4096)
                                                                    && decoded
                                                                        .is_char_boundary(range.end)
                                                            })
                                                            .map(|(range, syntax)| {
                                                                let color = match syntax {
                                                                    Syntax::Comment => colors.syntax_comment,
                                                                    Syntax::String => colors.syntax_string,
                                                                    Syntax::Number => colors.syntax_number,
                                                                    Syntax::Keyword => colors.syntax_keyword,
                                                                    Syntax::Type => colors.syntax_type,
                                                                };
                                                                (
                                                                    offset(range.start)
                                                                        ..offset(range.end),
                                                                    gpui::HighlightStyle {
                                                                        color: Some(color),
                                                                        ..Default::default()
                                                                    },
                                                                )
                                                            });
                                                        // Desktop's intra-line highlight behind the
                                                        // changed characters of a paired line.
                                                        let changed = inner
                                                            .get(&id)
                                                            .filter(|range| {
                                                                !range.is_empty()
                                                                    && line.kind != Kind::Context
                                                                    && std::str::from_utf8(source).is_ok()
                                                            })
                                                            .map(|range| {
                                                                (
                                                                    offset(range.start)..offset(range.end),
                                                                    gpui::HighlightStyle {
                                                                        background_color: Some(
                                                                            if line.kind == Kind::Added {
                                                                                colors.diff_add_inner
                                                                            } else {
                                                                                colors.diff_delete_inner
                                                                            },
                                                                        ),
                                                                        ..Default::default()
                                                                    },
                                                                )
                                                            });
                                                        let spans = gpui::combine_highlights(
                                                            spans.collect::<Vec<_>>(),
                                                            changed,
                                                        )
                                                        .collect::<Vec<_>>();
                                                        let styled = gpui::StyledText::new(label)
                                                            .with_highlights(spans);
                                                        let gutter_bg = match line.kind {
                                                            Kind::Added => colors.diff_add_gutter,
                                                            Kind::Removed => colors.diff_delete_gutter,
                                                            Kind::Context => colors.diff_gutter,
                                                        };
                                                        // Desktop marks an included line with
                                                        // a check before its numbers.
                                                        let gutter = |number: String, selected: bool, check: bool| {
                                                            div()
                                                                .w(px(50.))
                                                                .flex()
                                                                .items_start()
                                                                .justify_end()
                                                                .flex_none()
                                                                .pl(px(6.))
                                                                .pr_2()
                                                                .when(check, |gutter| {
                                                                    gutter.justify_between().child(
                                                                        crate::controls::octicon(
                                                                            crate::controls::Octicon::CHECK,
                                                                            colors.diff_selected_text,
                                                                        )
                                                                        .size(px(12.)),
                                                                    )
                                                                })
                                                                .truncate()
                                                                .bg(if selected {
                                                                    colors.diff_selected
                                                                } else {
                                                                    gutter_bg
                                                                })
                                                                .border_r_1()
                                                                .border_color(colors.border)
                                                                .font_family(MONOSPACE)
                                                                .text_color(if selected {
                                                                    colors.diff_selected_text
                                                                } else {
                                                                    colors.diff_line_number
                                                                })
                                                                .child(
                                                                    gpui::Text::new_inaccessible(
                                                                        number.into(),
                                                                    ),
                                                                )
                                                        };
                                                        pane = pane
                                                            .when(
                                                                line.kind == Kind::Added,
                                                                |pane| pane.bg(colors.diff_add),
                                                            )
                                                            .when(
                                                                line.kind == Kind::Removed,
                                                                |pane| pane.bg(colors.diff_delete),
                                                            );
                                                        let interactive =
                                                            eligible && line.kind != Kind::Context;
                                                        let on = interactive && included.contains(&id);
                                                        let numbers = div()
                                                            .flex()
                                                            .flex_none()
                                                            .when(!mode.split || side == 0, |numbers| {
                                                                numbers.child(gutter(old, on, on))
                                                            })
                                                            .when(!mode.split || side == 1, |numbers| {
                                                                numbers.child(gutter(new, on, on && mode.split))
                                                            });
                                                        if interactive {
                                                            // Desktop's line gutter is the inclusion
                                                            // toggle: press to flip a line, drag to
                                                            // give the lines passed the same state.
                                                            let key_weak = weak.clone();
                                                            let down_weak = weak.clone();
                                                            let move_weak = weak.clone();
                                                            pane = pane.child(
                                                                crate::controls::plain_button_frame(
                                                                    ("diff-include", index * 2 + side),
                                                                    "",
                                                                    active,
                                                                    colors,
                                                                    move |event, _, cx| {
                                                                        // Pointer presses act on
                                                                        // mouse-down below.
                                                                        if event.is_keyboard() {
                                                                            let _ = key_weak.update(
                                                                                cx,
                                                                                |shell, cx| {
                                                                                    shell.include_line(
                                                                                        id, false, cx,
                                                                                    )
                                                                                },
                                                                            );
                                                                        }
                                                                    },
                                                                )
                                                                .aria_label(format!(
                                                                    "Include {} line {}",
                                                                    if line.kind == Kind::Added {
                                                                        "added"
                                                                    } else {
                                                                        "removed"
                                                                    },
                                                                    line.new
                                                                        .or(line.old)
                                                                        .unwrap_or_default()
                                                                ))
                                                                .role(Role::CheckBox)
                                                                .aria_toggled(if on {
                                                                    Toggled::True
                                                                } else {
                                                                    Toggled::False
                                                                })
                                                                .flex_none()
                                                                .min_h(px(0.))
                                                                .items_stretch()
                                                                .p_0()
                                                                .gap_0()
                                                                .border_0()
                                                                .rounded_none()
                                                                .bg(gpui::transparent_black())
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    move |event: &gpui::MouseDownEvent, _, cx| {
                                                                        let _ = down_weak.update(
                                                                            cx,
                                                                            |shell, cx| {
                                                                                shell.start_line_drag(
                                                                                    id,
                                                                                    event.modifiers.shift,
                                                                                    cx,
                                                                                )
                                                                            },
                                                                        );
                                                                    },
                                                                )
                                                                .on_mouse_move(
                                                                    move |event: &gpui::MouseMoveEvent, _, cx| {
                                                                        if event.pressed_button
                                                                            == Some(MouseButton::Left)
                                                                        {
                                                                            let _ = move_weak.update(
                                                                                cx,
                                                                                |shell, cx| {
                                                                                    shell.extend_line_drag(
                                                                                        id, cx,
                                                                                    )
                                                                                },
                                                                            );
                                                                        }
                                                                    },
                                                                )
                                                                .child(numbers),
                                                            );
                                                        } else {
                                                            pane = pane.child(numbers);
                                                        }
                                                        pane = pane
                                                            .child(
                                                                div()
                                                                    .w(px(16.))
                                                                    .flex_none()
                                                                    .text_center()
                                                                    .font_family(MONOSPACE)
                                                                    .text_color(colors.diff_line_number)
                                                                    .child(glyph),
                                                            )
                                                            .child(
                                                                crate::controls::row_frame(
                                                                    ("diff-text", index * 2 + side),
                                                                    accessible,
                                                                    active,
                                                                    colors,
                                                                    move |event, _, cx| {
                                                                        let _ = text_weak.update(
                                                                            cx,
                                                                            |shell, cx| {
                                                                                shell
                                                                                .select_text(
                                                                                    index,
                                                                                    event
                                                                                        .modifiers()
                                                                                        .shift,
                                                                                    false,
                                                                                    cx,
                                                                                )
                                                                            },
                                                                        );
                                                                    },
                                                                )
                                                                // The text needs a width of its own to wrap
                                                                // inside the button's flex row.
                                                                .child(div().flex_1().min_w_0().child(styled))
                                                                .flex_1()
                                                                .min_w_0()
                                                                .min_h(px(0.))
                                                                .items_start()
                                                                .whitespace_normal()
                                                                .p_0()
                                                                .border_0()
                                                                .rounded_none()
                                                                .bg(gpui::transparent_black())
                                                                .font_family(MONOSPACE)
                                                                .when(marked, |row| {
                                                                    row.bg(colors.accent.opacity(
                                                                        if current == Some(index) {
                                                                            0.22
                                                                        } else {
                                                                            0.13
                                                                        },
                                                                    ))
                                                                }),
                                                            );
                                                    }
                                                    pane
                                                };
                                                let style = if eligible {
                                                    style.child(hunk_handle(
                                                        index,
                                                        row_runs[index].map(|(run, first)| {
                                                            (Arc::clone(&run_lines), run, first)
                                                        }),
                                                        &included,
                                                        active,
                                                        colors,
                                                        weak.clone(),
                                                    ))
                                                } else {
                                                    style
                                                };
                                                if mode.split {
                                                    style
                                                        .child(pane(*left, 0))
                                                        .child(pane(*right, 1))
                                                } else {
                                                    style.child(pane(left.or(*right), 0))
                                                }
                                            }
                                        }
                                        .role(Role::ListItem)
                                        .into_any_element()
                                }
                            })
                            .size_full(),
                        ),
                    ),
            )
            .into_any_element()
    }
}

/// Every run's lines, the run of this row, and whether this row starts it.
type HunkRun = (Arc<[Vec<LineId>]>, usize, bool);

/// Desktop's hunk handle: a column beside the line numbers, blue while any line of its run
/// is included, whose first row shows a check (all included) or a dash (some), and which
/// includes or excludes the whole run when pressed.
fn hunk_handle(
    index: usize,
    run: Option<HunkRun>,
    included: &BTreeSet<LineId>,
    active: bool,
    colors: Palette,
    weak: gpui::WeakEntity<DiffView>,
) -> gpui::AnyElement {
    let frame = div().w(px(20.)).flex_none();
    let Some((runs, run, first)) = run else {
        return frame.into_any_element();
    };
    let lines = &runs[run];
    let chosen = lines.iter().filter(|id| included.contains(id)).count();
    let any = chosen > 0;
    let all = chosen == lines.len();
    let press = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
        let _ = weak.update(cx, |shell, cx| shell.include_run(&runs[run], cx));
    };
    crate::controls::plain_button_frame(
        ("diff-hunk-handle", index),
        if first {
            "Include these lines in commit"
        } else {
            ""
        },
        active,
        colors,
        press,
    )
    .when(first, |handle| {
        handle
            .aria_toggled(if all {
                Toggled::True
            } else if any {
                Toggled::Mixed
            } else {
                Toggled::False
            })
            .role(Role::CheckBox)
    })
    .w(px(20.))
    .min_h(px(0.))
    .flex_none()
    .p_0()
    .gap_0()
    .justify_center()
    .border_0()
    .border_r_1()
    .border_color(colors.border)
    .rounded_none()
    .bg(if any {
        colors.diff_selected
    } else {
        colors.diff_gutter
    })
    .hover(|style| style.bg(colors.accent))
    .when(first && any, |handle| {
        handle.child(
            crate::controls::octicon(
                if all {
                    crate::controls::Octicon::CHECK
                } else {
                    crate::controls::Octicon::DASH
                },
                colors.diff_selected_text,
            )
            .size(px(12.)),
        )
    })
    .into_any_element()
}
