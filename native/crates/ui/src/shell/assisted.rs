use super::*;
use desktop_core::{
    AssistedCapture, AssistedCommitBatch, AssistedPlanDecision, AssistedPlanningMode,
    AssistedProposalInput, AssistedProposalSource, AssistedProposalUnit, AssistedSelectedPath,
    AssistedSelectionUnit, DiffQuery, LocalAction, MAX_ASSISTED_PATHS, ReviewableAssistedPlan,
    assisted_unit_id, validate_assisted_plan,
};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(1);

pub(super) struct AssistedConsent {
    registration: Registration,
    expected: desktop_core::Status,
    selection: Vec<AssistedSelectedPath>,
    sign_off: bool,
    source: Arc<dyn AssistedProposalSource>,
    snapshot_id: String,
}

impl Shell {
    pub(super) fn assisted_available(&self, cx: &Context<Self>) -> bool {
        !self.draft(cx).amend
            && self.draft(cx).coauthors.read(cx).value().trim().is_empty()
            && self.assisted_selection_available()
    }

    pub(super) fn assisted_selection_available(&self) -> bool {
        self.inspection().is_some_and(|inspection| {
            let selected = inspection
                .status
                .changes
                .iter()
                .filter(|change| self.changes.includes(change));
            let mut count = 0;
            let supported = selected.into_iter().all(|change| {
                count += 1;
                change.original.is_none() && change.submodule.is_none()
            });
            inspection.status.head.is_some()
                && supported
                && (1..=MAX_ASSISTED_PATHS).contains(&count)
        })
    }

    pub(super) fn open_assisted_consent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.services.assisted.clone() else {
            return;
        };
        if self.activity().busy()
            || self.copilot_settings.busy
            || !self.local_commit_available()
            || !self.assisted_available(cx)
        {
            return;
        }
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(inspection) = self.inspection() else {
            return;
        };
        let selection = self.selected_assisted_paths(registration.id, &inspection.status);
        self.dialog.assisted_consent = Some(AssistedConsent {
            registration,
            expected: inspection.status.clone(),
            selection,
            sign_off: self.draft(cx).sign_off,
            source,
            snapshot_id: next_assisted_snapshot(),
        });
        self.open(Overlay::AssistedConsent, window, cx);
    }

    pub(super) fn selected_assisted_paths(
        &self,
        repository: RepositoryId,
        status: &desktop_core::Status,
    ) -> Vec<AssistedSelectedPath> {
        let partials = self.local_partials.get(&repository);
        status.changes.iter().filter(|change| self.changes.includes(change)).map(|change| {
            let partial = partials.and_then(|selections| {
                selections.iter().find(|selection| {
                    matches!(&selection.query, DiffQuery::Worktree { change: selected, .. } if selected.path == change.path)
                })
            }).cloned();
            AssistedSelectedPath { change: change.clone(), partial }
        }).collect()
    }

    pub(super) fn assisted_consent_view(&self, colors: Palette) -> gpui::AnyElement {
        if self.dialog.assisted_cancel.is_some() {
            return div()
                .child(status(
                    "assisted-working",
                    "Preparing the commit proposal…",
                    false,
                    colors,
                ))
                .into_any_element();
        }
        let Some(consent) = &self.dialog.assisted_consent else {
            return div().into_any_element();
        };
        let listed = consent
            .selection
            .iter()
            .map(selection_label)
            .collect::<Vec<_>>()
            .join("\n");
        let sharing = if consent.source.sends_content() {
            "Send selected changed text from the listed paths to the displayed provider. Other lines and files stay local. Binary and large changes contribute only their change type."
        } else {
            "Send one opaque identifier per included path to the local fixture."
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(text!(format!(
                "Provider: {}\n{sharing}\nReview the ordered commits before applying them.",
                consent.source.label()
            )))
            .child(text!(listed))
            .into_any_element()
    }

    pub(super) fn request_assisted_proposal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(access) = self.services.repositories.as_ref() else {
            return;
        };
        if self.activity().busy() || self.overlay != Some(Overlay::AssistedConsent) {
            return;
        }
        let Some(AssistedConsent {
            registration,
            expected,
            selection,
            sign_off,
            source,
            snapshot_id,
        }) = self.dialog.assisted_consent.take()
        else {
            return;
        };
        let service = access.service.clone();
        let cancel = CancelToken::default();
        self.dialog.assisted_cancel = Some(cancel.clone());
        let request_cancel = cancel.clone();
        let worker = cx.background_spawn(async move {
            let result = (|| -> Result<_, String> {
                let AssistedCapture { units, index, basis, split_candidates, context } = if source.sends_content() {
                    service.capture_assisted_content(&registration, &expected, &selection, &request_cancel)?
                } else {
                    let paths = selection.iter().map(|path| path.change.clone()).collect::<Vec<_>>();
                    AssistedCapture {
                        index: service.capture_assisted_index(&registration, &expected, &request_cancel)?,
                        basis: service.capture_commit(&registration, &expected, &paths, &request_cancel)?,
                        split_candidates: Vec::new(),
                        context: None,
                        units: (0..selection.len()).map(|position| AssistedProposalUnit {
                            id: assisted_unit_id(position), change: String::new(), selected_diff: None, changed_lines: None,
                        }).collect(),
                    }
                };
                let attribution = service.commit_attribution(&registration, &expected, false, &request_cancel)?;
                let input = AssistedProposalInput {
                    snapshot_id,
                    units,
                };
                let units = input.units.iter().map(|unit| AssistedSelectionUnit { id: &unit.id, changed_lines: unit.changed_lines }).collect::<Vec<_>>();
                if request_cancel.is_cancelled() {
                    return Err("Proposal request cancelled.".into());
                }
                let response = source.propose(&input, &request_cancel)?;
                let decision = validate_assisted_plan(&input.snapshot_id, &units, AssistedPlanningMode::Split, &response)
                    .map_err(|error| error.to_string())?;
                let (plan, guidance) = match decision {
                    AssistedPlanDecision::Review(plan) => (plan, ""),
                    AssistedPlanDecision::Uncertain(message) => (
                        ReviewableAssistedPlan::single_commit(input.snapshot_id.clone(), input.units.iter().map(|unit| unit.id.clone()).collect(), message)
                            .map_err(|error| error.to_string())?,
                        "\nCopilot could not separate the changes reliably. Review one commit covering the selection.",
                    ),
                };
                let paths = selection.iter().map(|path| path.change.clone()).collect::<Vec<_>>();
                if service.capture_assisted_index(&registration, &expected, &request_cancel)? != index
                    || service.capture_commit(&registration, &expected, &paths, &request_cancel)? != basis
                {
                    return Err("The reviewed selection changed during planning. Request a new proposal.".into());
                }
                let groups = plan.groups().iter().enumerate().map(|(order, group)| {
                    let paths = input.units.iter().zip(&selection)
                        .filter_map(|(unit, path)| {
                            if group.whole_changes.contains(&unit.id) {
                                return Some(selection_label(path));
                            }
                            let partial = group.partial_changes.iter().find(|partial| partial.change_id == unit.id)?;
                            let ranges = partial.line_ranges.iter().map(|range| {
                                if range.from == range.to { range.from.to_string() } else { format!("{}–{}", range.from, range.to) }
                            }).collect::<Vec<_>>().join(", ");
                            Some(format!("{} (changed lines {ranges})", path.change.path))
                        }).collect::<Vec<_>>().join("\n");
                    format!("{}. {}\n{}\n{}", order + 1, group.message.title, group.message.description.as_deref().unwrap_or(""), paths)
                }).collect::<Vec<_>>().join("\n\n");
                let detail = format!(
                    "{} → {}\nLocal commits on the reviewed branch\nAuthor {} <{}>\nCommitter {} <{}>{}{guidance}\n\n{groups}",
                    source.label(), expected.branch.as_deref().unwrap_or_default(),
                    attribution.author.name, attribution.author.email,
                    attribution.committer.name, attribution.committer.email,
                    if attribution.sign { "\nGit will sign these commits." } else { "" }
                );
                Ok((LocalRequest {
                    expected,
                    action: LocalAction::ApplyAssisted(AssistedCommitBatch { attribution, sign_off, selection, basis, index, plan, split_candidates, context }),
                }, detail))
            })();
            (registration, result)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (registration, result) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                shell.dialog.assisted_cancel = None;
                if std::mem::take(&mut shell.refresh_pending) {
                    shell.refresh(window, cx);
                }
                if cancel.is_cancelled()
                    || shell.overlay != Some(Overlay::AssistedConsent)
                    || shell.active != Some(registration.id)
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((request, detail)) => {
                        shell.show_local_confirmation(registration, request, detail, window, cx);
                    }
                    Err(error) => {
                        shell.dismiss(window, cx);
                        shell.notice = Some(error.into());
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }
}

pub(super) fn selection_label(path: &AssistedSelectedPath) -> String {
    match &path.partial {
        Some(selection) => format!(
            "{} ({} selected lines)",
            path.change.path,
            selection.lines.len()
        ),
        None => path.change.path.to_string(),
    }
}

pub(super) fn next_assisted_snapshot() -> String {
    NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed).to_string()
}
