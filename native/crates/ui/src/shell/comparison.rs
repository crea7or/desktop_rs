use super::*;
use desktop_core::{
    BranchComparison, ComparisonRange, ComparisonSide, HistoryReadError, Inspection,
};

pub(super) struct Comparison {
    pub range: ComparisonRange,
    pub side: ComparisonSide,
    pub result: Option<BranchComparison>,
    error: Option<String>,
    task: Option<(Task<()>, CancelToken)>,
}

impl Shell {
    pub(super) fn reset_comparison(&mut self, cx: &mut App) {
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

    pub(super) fn invalidate_comparison(&mut self, cx: &mut App) {
        self.reset_comparison(cx);
        self.notice =
            Some("The branch comparison changed. Choose a branch to compare again.".into());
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
        let registration = self.active.and_then(|id| self.registration(id)).cloned();
        let service = self
            .services
            .repositories
            .as_ref()
            .map(|access| Arc::clone(&access.service));
        let (Some(registration), Some(service)) = (registration, service) else {
            return;
        };
        self.reset_comparison(cx);
        self.notice = None;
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
            let _ = weak.update_in(cx, |shell, window, cx| {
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
                        shell.refresh(window, cx);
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
                    cx.listener(|this, _, window, cx| {
                        if this.overlay.is_none() && this.command_enabled(Command::Branches) {
                            this.open(Overlay::CompareBranches, window, cx);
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
                            if this.overlay.is_none() && this.command_enabled(Command::History) {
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
        let current = self.current_branch_label();
        let branch = compared.clone().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(field)
            .when(comparison.task.is_some(), |panel| {
                panel.child(status(
                    "loading-comparison",
                    "Comparing branches…",
                    false,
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
                            if this.overlay.is_none()
                                && this.command_enabled(Command::History)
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
                    .when(selected, |tab| tab.font_weight(gpui::FontWeight::SEMIBOLD))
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
                                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                        .child(text!(format!(
                                            "This will merge {behind} {commits} from {branch} into {current}"
                                        ))),
                                )
                                .child(
                                    crate::controls::primary_button(
                                        "merge-compared-branch",
                                        format!("Merge into {current}"),
                                        active && self.overlay.is_none(),
                                        colors,
                                        cx.listener(|this, _, window, cx| {
                                            this.merge_compared_branch(window, cx)
                                        }),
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
