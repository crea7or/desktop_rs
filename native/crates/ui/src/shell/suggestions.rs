use super::{
    assisted::{next_assisted_snapshot, selection_label},
    *,
};
use desktop_core::{
    AssistedCommitMessage, AssistedProposalInput, AssistedSelectedPath, ConflictResolution,
    ConflictSuggestion, GitPath, LocalAction, MAX_CONFLICT_BATCH_BYTES, MAX_CONFLICT_FILES,
    ObjectId, OperationDetails, OperationKind, OperationPhase, Status, parse_commit_suggestion,
    validate_conflict_batch,
};

// Count and file contents can change while the same Git step is still in conflict.
#[derive(PartialEq, Eq)]
pub(super) struct ConflictStep {
    kind: OperationKind,
    head: Option<ObjectId>,
    original_head: Option<ObjectId>,
    onto: Option<ObjectId>,
    commits: Vec<ObjectId>,
    progress: Option<(u32, u32)>,
}

impl ConflictStep {
    fn new(status: &Status, operation: &OperationDetails) -> Self {
        Self {
            kind: operation.kind,
            head: status.head.clone(),
            original_head: operation.original_head.clone(),
            onto: operation.onto.clone(),
            commits: operation.commits.clone(),
            progress: operation.progress,
        }
    }
}

pub(super) enum SuggestionPanel {
    Consent(SuggestionRequest),
    Message(MessageReview),
    Conflicts(ConflictReview),
}

pub(super) struct SuggestionRequest {
    registration: Registration,
    expected: Status,
    kind: SuggestionKind,
}

enum SuggestionKind {
    Message {
        selection: Vec<AssistedSelectedPath>,
        draft: DraftText,
    },
    Conflict {
        paths: Vec<GitPath>,
        deferred: usize,
        operation: OperationDetails,
    },
}

#[derive(PartialEq, Eq)]
struct DraftText {
    summary: String,
    description: String,
}

pub(super) struct MessageReview {
    repository: RepositoryId,
    draft: DraftText,
    suggestion: AssistedCommitMessage,
}

#[allow(clippy::large_enum_variant)]
enum SuggestionResult {
    Message(MessageReview),
    Conflicts(ConflictReview),
}

pub(super) struct ConflictReview {
    registration: Registration,
    expected: Status,
    provider: String,
    operation: OperationDetails,
    entries: Vec<ConflictEntry>,
    focused: usize,
    deferred: usize,
}

struct ConflictEntry {
    path: GitPath,
    suggestion: Result<ConflictSuggestion, String>,
    included: bool,
}

impl Shell {
    pub(super) fn copilot_suggestions_available(&self) -> bool {
        self.copilot_conflict_account().is_some()
    }

    pub(super) fn copilot_conflict_account(&self) -> Option<&str> {
        self.services
            .assisted
            .as_ref()
            .filter(|source| source.sends_content())
            .map(|source| source.label())
    }

    pub(super) fn maybe_auto_suggest_conflicts(
        &mut self,
        repository: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != Some(repository) {
            return;
        }
        let Some(inspection) = self.inspection() else {
            return;
        };
        let Some(operation) = &inspection.operation else {
            self.auto_conflict_attempts.remove(&repository);
            return;
        };
        if self.settings.onboarding != Onboarding::Ready
            || self.overlay.is_some()
            || self.session_task.is_some()
            || self.local_task.is_some()
            || self.copilot_settings.busy
            || self.folder_prompt.is_some()
            || self.registration_edit
            || self.quitting
            || operation.phase != OperationPhase::Conflicts
            || !inspection.status.changes.iter().any(|change| {
                change.kind == desktop_core::ChangeKind::Conflicted && change.submodule.is_none()
            })
            || !self
                .copilot_conflict_account()
                .is_some_and(|account| self.settings.always_use_copilot_for_conflicts(account))
            || self.auto_conflict_attempts.get(&repository)
                == Some(&ConflictStep::new(&inspection.status, operation))
        {
            return;
        }
        self.open_conflict_suggestion(None, window, cx);
    }

    pub(super) fn open_message_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.local_commit_available()
            || !self.assisted_selection_available()
            || self.draft.summary.read(cx).is_composing()
            || self.draft.description.read(cx).is_composing()
        {
            return;
        }
        let Some((registration, expected)) = self.suggestion_repository() else {
            return;
        };
        let selection = self.selected_assisted_paths(registration.id, &expected);
        let draft = self.draft_text(cx);
        self.copilot_suggestion = Some(SuggestionPanel::Consent(SuggestionRequest {
            registration,
            expected,
            kind: SuggestionKind::Message { selection, draft },
        }));
        self.open(Overlay::CopilotSuggestion, window, cx);
    }

    pub(super) fn open_conflict_suggestion(
        &mut self,
        path: Option<GitPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((registration, expected)) = self.suggestion_repository() else {
            return;
        };
        let Some(operation) = self
            .inspection()
            .and_then(|inspection| inspection.operation.as_ref())
            .filter(|operation| {
                operation.native_actions && operation.phase == OperationPhase::Conflicts
            })
            .cloned()
        else {
            return;
        };
        let mut paths = expected
            .changes
            .iter()
            .filter(|change| {
                change.kind == desktop_core::ChangeKind::Conflicted
                    && path
                        .as_ref()
                        .is_none_or(|path| change.path == *path && change.submodule.is_none())
            })
            .map(|change| change.path.clone())
            .collect::<Vec<_>>();
        if paths.is_empty() {
            return;
        }
        let deferred = paths.len().saturating_sub(MAX_CONFLICT_FILES);
        paths.truncate(MAX_CONFLICT_FILES);
        let opted_in = self
            .copilot_conflict_account()
            .is_some_and(|account| self.settings.always_use_copilot_for_conflicts(account));
        if opted_in {
            self.auto_conflict_attempts
                .insert(registration.id, ConflictStep::new(&expected, &operation));
        }
        self.copilot_suggestion = Some(SuggestionPanel::Consent(SuggestionRequest {
            registration,
            expected,
            kind: SuggestionKind::Conflict {
                paths,
                deferred,
                operation,
            },
        }));
        self.open(Overlay::CopilotSuggestion, window, cx);
        if opted_in {
            self.request_suggestion(window, cx);
        }
    }

    fn suggestion_repository(&self) -> Option<(Registration, Status)> {
        if self.local_task.is_some()
            || self.copilot_settings.busy
            || !self.copilot_suggestions_available()
        {
            return None;
        }
        let registration = self.active.and_then(|id| self.registration(id))?.clone();
        Some((registration, self.inspection()?.status.clone()))
    }

    pub(super) fn suggestion_title(&self) -> &'static str {
        match &self.copilot_suggestion {
            Some(SuggestionPanel::Message(_)) => "Review commit message",
            Some(SuggestionPanel::Conflicts(review)) if review.entries.len() == 1 => {
                "Review conflict suggestion"
            }
            Some(SuggestionPanel::Conflicts(_)) => "Review conflict suggestions",
            _ => "Request Copilot suggestion",
        }
    }

    pub(super) fn suggestion_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let panel = div().flex().flex_col().gap_2();
        match &self.copilot_suggestion {
            Some(SuggestionPanel::Consent(request)) => {
                let Some(source) = &self.services.assisted else {
                    return panel.into_any_element();
                };
                let scope = match &request.kind {
                    SuggestionKind::Message { selection, .. } => format!(
                        "Send selected changed text from these paths to generate a commit message. Your draft stays local.\n\n{}",
                        selection
                            .iter()
                            .map(selection_label)
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                    SuggestionKind::Conflict {
                        paths, deferred, ..
                    } => format!(
                        "Send unresolved blocks from these files to the displayed provider. For modify/delete conflicts, send the remaining side. Choose which suggestions to apply after review.\n\n{}{}",
                        paths
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join("\n"),
                        deferred_label(*deferred),
                    ),
                };
                panel
                    .child(text!(source.label().to_owned()))
                    .child(text!(scope))
                    .child(button(
                        "request-copilot-suggestion",
                        "Request suggestion",
                        true,
                        colors,
                        cx.listener(|shell, _, window, cx| shell.request_suggestion(window, cx)),
                    ))
                    .into_any_element()
            }
            Some(SuggestionPanel::Message(review)) => panel
                .child(text!(review.suggestion.title.clone()))
                .child(text!(
                    review.suggestion.description.clone().unwrap_or_default()
                ))
                .child(button(
                    "use-suggested-message",
                    "Use in draft",
                    self.active == Some(review.repository) && self.draft_text(cx) == review.draft,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.use_suggested_message(window, cx)),
                ))
                .into_any_element(),
            Some(SuggestionPanel::Conflicts(review)) => {
                self.conflict_review_view(review, colors, cx)
            }
            None => panel
                .child(status(
                    "copilot-suggestion-working",
                    "Preparing the suggestion…",
                    false,
                    colors,
                ))
                .into_any_element(),
        }
    }

    fn draft_text(&self, cx: &Context<Self>) -> DraftText {
        DraftText {
            summary: self.draft.summary.read(cx).value().to_string(),
            description: self.draft.description.read(cx).value().to_string(),
        }
    }

    fn use_suggested_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(SuggestionPanel::Message(review)) = &self.copilot_suggestion else {
            return;
        };
        if self.active != Some(review.repository) || self.draft_text(cx) != review.draft {
            self.dismiss(window, cx);
            self.notice = Some("The commit draft changed. Request a new suggestion.".into());
            cx.notify();
            return;
        }
        let Some(SuggestionPanel::Message(review)) = self.copilot_suggestion.take() else {
            return;
        };
        self.dismiss(window, cx);
        self.draft.summary.update(cx, |field, cx| {
            field.set_value(review.suggestion.title, window, cx)
        });
        self.draft.description.update(cx, |field, cx| {
            field.set_value(
                review.suggestion.description.unwrap_or_default(),
                window,
                cx,
            )
        });
        window.focus(&self.draft.summary.focus_handle(cx), cx);
        cx.notify();
    }

    fn request_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.local_task.is_some() || self.overlay != Some(Overlay::CopilotSuggestion) {
            return;
        }
        let (Some(source), Some(access)) = (
            self.services.assisted.clone(),
            self.services.repositories.as_ref(),
        ) else {
            return;
        };
        let Some(SuggestionPanel::Consent(request)) = self.copilot_suggestion.take() else {
            return;
        };
        let repository = request.registration.id;
        let service = access.service.clone();
        let cancel = CancelToken::default();
        self.assisted_cancel = Some(cancel.clone());
        let request_cancel = cancel.clone();
        let worker = cx.background_spawn(async move {
            generate_suggestion(service.as_ref(), source.as_ref(), request, &request_cancel)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                shell.assisted_cancel = None;
                if std::mem::take(&mut shell.refresh_pending) {
                    shell.refresh(window, cx);
                }
                if cancel.is_cancelled()
                    || shell.overlay != Some(Overlay::CopilotSuggestion)
                    || shell.active != Some(repository)
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(SuggestionResult::Message(review))
                        if shell.draft_text(cx) == review.draft =>
                    {
                        shell.copilot_suggestion = Some(SuggestionPanel::Message(review));
                    }
                    Ok(SuggestionResult::Message(_)) => {
                        shell.dismiss(window, cx);
                        shell.notice =
                            Some("The commit draft changed. Request a new suggestion.".into());
                    }
                    Ok(SuggestionResult::Conflicts(review)) => {
                        shell.copilot_suggestion = Some(SuggestionPanel::Conflicts(review));
                    }
                    Err(error) => {
                        shell.dismiss(window, cx);
                        shell.notice = Some(error.into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn conflict_review_view(
        &self,
        review: &ConflictReview,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(text!(review.provider.clone()))
            .when(!review.operation.commits.is_empty(), |panel| {
                panel.child(text!(format!(
                    "{} · {}",
                    review.operation.kind.label(),
                    review
                        .operation
                        .commits
                        .iter()
                        .map(ObjectId::short)
                        .collect::<Vec<_>>()
                        .join(", ")
                )))
            })
            .when_some(
                self.recent_pull_context
                    .as_ref()
                    .filter(|context| context.worktree == review.registration.id),
                |panel, context| {
                    panel.children(
                        context
                            .heads
                            .iter()
                            .filter(|(head, _)| review.operation.commits.contains(head))
                            .map(|(_, number)| {
                                text!(format!(
                                    "Pull request #{} · {}/{}",
                                    number, context.repository.owner, context.repository.name
                                ))
                            }),
                    )
                },
            )
            .child(text!(format!(
                "Choose which working files to update. Use Mark as resolved to stage them.{}",
                deferred_label(review.deferred)
            )));
        let mut files = div()
            .id("conflict-suggestion-files")
            .max_h(px(165.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (index, entry) in review.entries.iter().enumerate() {
            let path = entry.path.to_string();
            let (label, enabled) = match &entry.suggestion {
                Ok(_) => (format!("Apply {path}"), true),
                Err(_) => (format!("{path} · Unresolved"), false),
            };
            files = files.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        button(
                            ("include-conflict-suggestion", index),
                            label,
                            enabled,
                            colors,
                            cx.listener(move |shell, _, _, cx| {
                                if let Some(SuggestionPanel::Conflicts(review)) =
                                    &mut shell.copilot_suggestion
                                    && let Some(entry) = review.entries.get_mut(index)
                                    && entry.suggestion.is_ok()
                                {
                                    entry.included = !entry.included;
                                    cx.notify();
                                }
                            }),
                        )
                        .role(Role::CheckBox)
                        .aria_toggled(if entry.included {
                            Toggled::True
                        } else {
                            Toggled::False
                        }),
                    )
                    .child(
                        button(
                            ("preview-conflict-suggestion", index),
                            format!("Preview {path}"),
                            true,
                            colors,
                            cx.listener(move |shell, _, _, cx| {
                                if let Some(SuggestionPanel::Conflicts(review)) =
                                    &mut shell.copilot_suggestion
                                {
                                    review.focused = index;
                                    cx.notify();
                                }
                            }),
                        )
                        .when(review.focused == index, |preview| {
                            preview.aria_description("Showing this file")
                        }),
                    ),
            );
        }
        panel = panel.child(files);
        if let Some(entry) = review.entries.get(review.focused) {
            panel = panel.child(text!(entry.path.to_string()));
            panel = match &entry.suggestion {
                Ok(suggestion) => panel
                    .child(text!(suggestion.reasoning.clone()))
                    .child(text!(match &suggestion.resolution {
                        ConflictResolution::Text(text) =>
                            format!("Proposed file contents\n\n{text}"),
                        ConflictResolution::Keep => "Keep the remaining side of the file.".into(),
                        ConflictResolution::Delete =>
                            "Delete the file to accept the deleted side.".into(),
                    })),
                Err(error) => panel.child(text!(error.clone())),
            };
        }
        panel.into_any_element()
    }

    /// The label and availability of the conflict review's default action.
    pub(super) fn conflict_review_apply_action(&self) -> Option<(&'static str, bool)> {
        let Some(SuggestionPanel::Conflicts(review)) = &self.copilot_suggestion else {
            return None;
        };
        let available = self.active == Some(review.registration.id)
            && self.local_task.is_none()
            && review
                .entries
                .iter()
                .any(|entry| entry.included && entry.suggestion.is_ok());
        Some((
            if review.entries.len() == 1 {
                "Apply to working file"
            } else {
                "Apply selected resolutions"
            },
            available,
        ))
    }

    pub(super) fn apply_selected_conflicts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(SuggestionPanel::Conflicts(review)) = &self.copilot_suggestion else {
            return;
        };
        if self.active != Some(review.registration.id)
            || self.local_task.is_some()
            || !review
                .entries
                .iter()
                .any(|entry| entry.included && entry.suggestion.is_ok())
        {
            return;
        }
        let Some(SuggestionPanel::Conflicts(review)) = self.copilot_suggestion.take() else {
            return;
        };
        let selected = review
            .entries
            .into_iter()
            .filter(|entry| entry.included)
            .filter_map(|entry| entry.suggestion.ok())
            .collect();
        self.execute_local_request(
            review.registration,
            LocalRequest {
                expected: review.expected,
                action: LocalAction::ApplyConflictSuggestions(selected),
            },
            window,
            cx,
        );
    }
}

fn deferred_label(deferred: usize) -> String {
    if deferred == 0 {
        String::new()
    } else {
        format!("\n{deferred} more conflicts can be requested separately.")
    }
}

fn generate_suggestion(
    service: &dyn RepositoryService,
    source: &dyn desktop_core::AssistedProposalSource,
    request: SuggestionRequest,
    cancel: &CancelToken,
) -> Result<SuggestionResult, String> {
    let SuggestionRequest {
        registration,
        expected,
        kind,
    } = request;
    let snapshot = next_assisted_snapshot();
    match kind {
        SuggestionKind::Message { selection, draft } => {
            let capture =
                service.capture_assisted_content(&registration, &expected, &selection, cancel)?;
            let input = AssistedProposalInput {
                snapshot_id: snapshot,
                units: capture.units,
            };
            let response = source.suggest_message(&input, cancel)?;
            let suggestion = parse_commit_suggestion(&response)?;
            Ok(SuggestionResult::Message(MessageReview {
                repository: registration.id,
                draft,
                suggestion,
            }))
        }
        SuggestionKind::Conflict {
            paths,
            deferred,
            operation,
        } => {
            let mut captures = Vec::new();
            let mut captured_indices = Vec::new();
            let mut bytes = 0;
            let single = paths.len() == 1;
            let mut entries = Vec::with_capacity(paths.len());
            for (index, path) in paths.into_iter().enumerate() {
                if cancel.is_cancelled() {
                    return Err("Conflict suggestion cancelled.".into());
                }
                let entry = match service.capture_conflict_suggestion(
                    &registration,
                    &expected,
                    &operation,
                    &path,
                    format!("{snapshot}-{}", index + 1),
                    cancel,
                ) {
                    Ok(capture) if bytes + capture.contents.len() <= MAX_CONFLICT_BATCH_BYTES => {
                        bytes += capture.contents.len();
                        captured_indices.push(index);
                        captures.push(capture);
                        Err("Awaiting a suggestion.".into())
                    }
                    Ok(_) => Err(
                        "Request this conflict separately to stay within the content limit.".into(),
                    ),
                    Err(error) => Err(error),
                };
                entries.push(ConflictEntry {
                    path,
                    suggestion: entry,
                    included: false,
                });
            }
            if !captures.is_empty() {
                let prompts = captures
                    .iter()
                    .map(|capture| &capture.prompt)
                    .collect::<Vec<_>>();
                let response = source.suggest_conflicts(&prompts, cancel)?;
                let validated = validate_conflict_batch(captures, &response)?;
                for (index, suggestion) in captured_indices.into_iter().zip(validated) {
                    entries[index].included = single && suggestion.is_ok();
                    entries[index].suggestion = suggestion;
                }
            }
            let focused = entries
                .iter()
                .position(|entry| entry.suggestion.is_ok())
                .unwrap_or(0);
            Ok(SuggestionResult::Conflicts(ConflictReview {
                registration,
                expected,
                provider: source.label().into(),
                operation,
                entries,
                focused,
                deferred,
            }))
        }
    }
}
