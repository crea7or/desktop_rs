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
    pub(super) fn reset_comparison(&mut self) {
        if let Some(comparison) = self.comparison.take()
            && let Some((_, cancel)) = comparison.task
        {
            cancel.cancel();
        }
        self.reset_history();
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

    pub(super) fn invalidate_comparison(&mut self) {
        self.reset_comparison();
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
        self.reset_comparison();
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
                        if result.ahead.0 == 0 && result.behind.0 > 0 {
                            comparison.side = ComparisonSide::Behind;
                        }
                        comparison.result = Some(result);
                    }
                    Err(HistoryReadError::Failed(message)) => comparison.error = Some(message),
                    Err(HistoryReadError::Stale) => {
                        shell.invalidate_comparison();
                        shell.refresh(window, cx);
                    }
                }
                cx.notify();
            });
        });
        self.comparison = Some(Comparison {
            range,
            side: ComparisonSide::Ahead,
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
        let choose = button(
            "choose-comparison-branch",
            "Compare branch…",
            active && ready,
            colors,
            cx.listener(|this, _, window, cx| {
                if this.overlay.is_none() && this.command_enabled(Command::Branches) {
                    this.open(Overlay::CompareBranches, window, cx);
                }
            }),
        );
        let Some(comparison) = &self.comparison else {
            return choose.into_any_element();
        };
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(choose)
            .child(button(
                "close-comparison",
                "Back to history",
                active,
                colors,
                cx.listener(|this, _, _, cx| {
                    if this.overlay.is_none() && this.command_enabled(Command::History) {
                        this.reset_comparison();
                        cx.notify();
                    }
                }),
            ));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row)
            .child(text!(format!(
                "HEAD compared with {}",
                comparison.range.branch
            )))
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
                let mut row = div().flex().gap_2();
                for (id, name, side) in [
                    ("comparison-ahead", "Ahead", ComparisonSide::Ahead),
                    ("comparison-behind", "Behind", ComparisonSide::Behind),
                ] {
                    let label = format!("{name} {}", result.side(side).0);
                    let selected = comparison.side == side;
                    row = row.child(
                        button(
                            id,
                            label,
                            active,
                            colors,
                            cx.listener(move |this, _, _, cx| {
                                if this.overlay.is_none()
                                    && this.command_enabled(Command::History)
                                    && let Some(comparison) = &mut this.comparison
                                    && comparison.side != side
                                {
                                    comparison.side = side;
                                    this.reset_history();
                                    cx.notify();
                                }
                            }),
                        )
                        .when(selected, |button| button.border_color(colors.accent))
                        .aria_toggled(if selected {
                            Toggled::True
                        } else {
                            Toggled::False
                        }),
                    );
                }
                panel.child(row)
            })
            .into_any_element()
    }
}
