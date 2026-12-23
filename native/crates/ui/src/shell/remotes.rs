use super::*;
use crate::controls::{Octicon, octicon, toolbar_action_button};
use desktop_core::{
    LfsSetup, LocalAction, RemoteEdit, RemoteRefEdit, Status, SyncKind, TransportTool,
};

fn primary_sync(status: &Status) -> SyncKind {
    if status.branch.is_none() {
        return SyncKind::Fetch;
    }
    match (&status.upstream, status.divergence) {
        (None, _) if status.head.is_some() => SyncKind::Push,
        (Some(_), Some((_, behind))) if behind > 0 => SyncKind::Pull,
        (Some(_), Some((ahead, 0))) if ahead > 0 => SyncKind::Push,
        _ => SyncKind::Fetch,
    }
}

fn sync_action_id(kind: SyncKind) -> &'static str {
    match kind {
        SyncKind::Pull => "pull-upstream",
        SyncKind::Push => "push-upstream",
        SyncKind::ForcePush => "force-push-upstream",
        _ => "fetch-remote",
    }
}

#[cfg(test)]
#[test]
fn primary_sync_follows_branch_tracking() {
    let mut branch = Status {
        branch: Some("main".into()),
        head: ObjectId::parse(
            b"0123456789abcdef0123456789abcdef01234567",
            desktop_core::ObjectFormat::Sha1,
        ),
        upstream: Some("origin/main".into()),
        divergence: None,
        changes: Vec::new(),
    };
    for (divergence, expected) in [
        (None, SyncKind::Fetch),
        (Some((0, 0)), SyncKind::Fetch),
        (Some((2, 0)), SyncKind::Push),
        (Some((0, 3)), SyncKind::Pull),
        (Some((2, 3)), SyncKind::Pull),
    ] {
        branch.divergence = divergence;
        assert_eq!(primary_sync(&branch), expected);
    }
    branch.upstream = None;
    branch.divergence = None;
    assert_eq!(primary_sync(&branch), SyncKind::Push);
    branch.branch = None;
    assert_eq!(primary_sync(&branch), SyncKind::Fetch);
    branch.branch = Some("main".into());
    branch.head = None;
    assert_eq!(primary_sync(&branch), SyncKind::Fetch);
}

#[derive(Clone)]
pub(super) enum RemoteEditor {
    Add,
    Fetch(String),
    Push(String),
    Append(String, bool),
    TrustSsh(String, bool),
    Rename(String),
}

impl Shell {
    fn open_pending_tags(&mut self, remote: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        self.dismiss(window, cx);
        self.open(Overlay::PendingTags, window, cx);
        let cancel = CancelToken::default();
        let work_token = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let id = registration.id;
            let (remote, result) = cx
                .background_spawn(async move {
                    let result = service.pending_tags(&registration, &remote, &work_token);
                    (remote, result)
                })
                .await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if shell.overlay == Some(Overlay::PendingTags) && shell.active == Some(id) {
                    shell.dialog.pending_tags = Some((remote, result.map_err(String::from)));
                    shell.dialog.remote_task.take();
                    cx.notify();
                }
            });
        });
        self.dialog.remote_task = Some((task, cancel));
    }

    pub(super) fn pending_tags_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let panel = div().flex().flex_col().gap_2();
        let Some((remote, result)) = self.dialog.pending_tags.as_ref() else {
            return panel
                .child(text!("Checking the remote's tags…"))
                .into_any_element();
        };
        match result {
            Err(message) => panel.child(text!(message.clone())).into_any_element(),
            Ok(tags) => panel
                .when(tags.is_empty(), |panel| {
                    panel.child(text!("All local tags match this destination."))
                })
                .children(tags.iter().enumerate().map(|(index, pending)| {
                    let name = pending.tag.name.trim_start_matches("refs/tags/");
                    let tag = pending.tag.clone();
                    let remote = remote.clone();
                    div()
                        .child(text!(format!("{name} · {}", tag.object.short())))
                        .when_some(pending.remote_tip.as_ref(), |row, tip| {
                            row.child(text!(format!(
                                "Destination already points to {}",
                                tip.short()
                            )))
                        })
                        .when(pending.remote_tip.is_none(), |row| {
                            row.child(button(
                                ("publish-pending-tag", index),
                                "Publish tag…",
                                self.activity().idle(),
                                colors,
                                cx.listener(move |shell, _, window, cx| {
                                    shell.preview_remote_ref(
                                        RemoteRefEdit::PublishTag {
                                            tag: tag.clone(),
                                            remote: Some(remote.clone()),
                                        },
                                        window,
                                        cx,
                                    )
                                }),
                            ))
                        })
                }))
                .into_any_element(),
        }
    }

    pub(super) fn preview_remote_ref(
        &mut self,
        edit: RemoteRefEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.activity().quiet() {
            return;
        }
        let Some(expected) = self
            .inspection()
            .map(|inspection| inspection.status.clone())
        else {
            return;
        };
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        self.dismiss(window, cx);
        self.notice = Some("Reviewing the destination…".into());
        let worker = cx.background_spawn(async move {
            let result =
                service.review_remote_ref(&registration, edit, &expected, &CancelToken::default());
            (registration, expected, result)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (registration, expected, result) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                if shell.active != Some(registration.id) || shell.quitting {
                    return;
                }
                match result {
                    Ok(review) => {
                        let scope = match &review.edit {
                            RemoteRefEdit::DeleteBranch(branch) => format!("Delete the remote branch at {}. Local branches will stay in place.", branch.object.short()),
                            RemoteRefEdit::PublishTag { tag, .. } => format!("Publish the tag at {}. An existing remote tag will be preserved.", tag.object.short()),
                        };
                        let detail = format!("{}\n{}\n{}\n\n{scope}", review.remote, review.peer.display(), review.reference);
                        shell.notice = None;
                        shell.show_local_confirmation(registration,
                            LocalRequest { expected, action: LocalAction::ChangeRemoteRef(review) },
                            detail, window, cx);
                    }
                    Err(error) => shell.notify_error(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn open_remote_editor(
        &mut self,
        editor: RemoteEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.local_optional
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dialog.remote_editor = Some(editor);
        self.open(Overlay::RemoteEditor, window, cx);
    }

    pub(super) fn remote_editor_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(editor) = &self.dialog.remote_editor else {
            return div().into_any_element();
        };
        let (title, input_label) = match editor {
            RemoteEditor::Add => ("Add remote".into(), "Remote name"),
            RemoteEditor::Fetch(name) => (
                format!("Change fetch URL for {name}"),
                "New fetch URL or bare repository path",
            ),
            RemoteEditor::Push(name) => (
                format!("Change push URL for {name}"),
                "New push URL or bare repository path",
            ),
            RemoteEditor::Append(name, push) => (
                format!(
                    "Add {} URL for {name}",
                    if *push { "push" } else { "fetch" }
                ),
                "URL or bare repository path",
            ),
            RemoteEditor::TrustSsh(name, push) => (
                format!(
                    "Approve SSH key for {name} ({})",
                    if *push { "push" } else { "fetch" }
                ),
                "Verified OpenSSH public host key",
            ),
            RemoteEditor::Rename(name) => (format!("Rename {name}"), "New remote name"),
        };
        let add = matches!(editor, RemoteEditor::Add);
        let editor = editor.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(text!(title))
            .child(text!(input_label))
            .child(crate::controls::text_input(&self.search, colors).aria_label(input_label))
            .when(add, |panel| {
                panel.child(text!("URL or bare repository path")).child(
                    crate::controls::text_input(&self.local_optional, colors)
                        .aria_label("URL or bare repository path"),
                )
            })
            .child(crate::controls::primary_button(
                "review-remote-edit",
                "Review remote edit",
                self.activity().idle()
                    && !self.search.read(cx).value().trim().is_empty()
                    && (!add || !self.local_optional.read(cx).value().trim().is_empty()),
                colors,
                cx.listener(move |this, _, window, cx| {
                    let value = this.search.read(cx).value().trim().to_owned();
                    let edit = match &editor {
                        RemoteEditor::TrustSsh(name, push) => {
                            this.preview_ssh_host(name.clone(), *push, value, window, cx);
                            return;
                        }
                        RemoteEditor::Add => RemoteEdit::Add {
                            name: value,
                            peer: this.local_optional.read(cx).value().trim().into(),
                        },
                        RemoteEditor::Fetch(name) => RemoteEdit::SetFetch {
                            name: name.clone(),
                            peer: value.into(),
                        },
                        RemoteEditor::Push(name) => RemoteEdit::SetPush {
                            name: name.clone(),
                            peer: value.into(),
                        },
                        RemoteEditor::Append(name, push) => RemoteEdit::AppendUrl {
                            name: name.clone(),
                            push: *push,
                            peer: value.into(),
                        },
                        RemoteEditor::Rename(name) => RemoteEdit::Rename {
                            name: name.clone(),
                            new_name: value,
                        },
                    };
                    this.preview_remote_edit(edit, window, cx);
                }),
            ))
            .into_any_element()
    }

    fn preview_ssh_host(
        &mut self,
        remote: String,
        push: bool,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(expected) = self
            .inspection()
            .map(|inspection| inspection.status.clone())
        else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        self.dismiss(window, cx);
        let worker = cx.background_spawn(async move {
            let result = service.review_ssh_host(
                &registration,
                &remote,
                push,
                &key,
                &expected,
                &CancelToken::default(),
            );
            (registration, expected, result)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (registration, expected, result) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                if shell.active != Some(registration.id) || shell.quitting { return; }
                match result {
                    Ok(review) => {
                        let detail = format!("Trust {} for this repository\n{}\n\nCompare the fingerprint with your Git server administrator before confirming.", review.host, review.fingerprint);
                        shell.show_local_confirmation(registration, LocalRequest {
                            expected, action: LocalAction::TrustSshHost(review),
                        }, detail, window, cx);
                    }
                    Err(error) => shell.notify_error(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn preview_remote_edit(
        &mut self,
        edit: RemoteEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activity().busy() {
            return;
        }
        let Some(expected) = self
            .inspection()
            .map(|inspection| inspection.status.clone())
        else {
            return;
        };
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        self.dismiss(window, cx);
        self.notice = Some("Checking remote configuration…".into());
        let worker = cx.background_spawn(async move {
            let result =
                service.review_remote_edit(&registration, edit, &expected, &CancelToken::default());
            (registration, expected, result)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (registration, expected, result) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                if shell.active != Some(registration.id) || shell.quitting {
                    return;
                }
                match result {
                    Ok(review) => {
                        let name = review.edit.name();
                        let detail = match &review.edit {
                            RemoteEdit::Add { peer, .. }
                            | RemoteEdit::SetFetch { peer, .. }
                            | RemoteEdit::SetPush { peer, .. }
                            | RemoteEdit::AppendUrl { peer, .. } =>
                                format!("{} {name}\n{}", review.edit.label(), peer.display()),
                            RemoteEdit::RemoveUrl { push, .. } => {
                                let detail = if *push && review.address_count == Some(0) {
                                    "\nGit will use the fetch URL for pushes when there is no explicit push URL."
                                } else { "" };
                                format!("{} for {name}\n{}{detail}", review.edit.label(), review.address.as_deref().unwrap_or_default())
                            }
                            RemoteEdit::Rename { new_name, .. } => format!(
                                "Rename {name} to {new_name}\n{} tracking refs\nUpstreams affected: {}",
                                review.tracking_refs,
                                review.tracking_branches.join(", "),
                            ),
                            RemoteEdit::Remove { .. } => format!(
                                "Remove {name} from this repository\n{} tracking refs\nUpstreams affected: {}",
                                review.tracking_refs,
                                review.tracking_branches.join(", "),
                            ),
                        };
                        shell.notice = None;
                        shell.show_local_confirmation(
                            registration,
                            LocalRequest { expected, action: LocalAction::EditRemote(review) },
                            detail,
                            window,
                            cx,
                        );
                    }
                    Err(error) => shell.notify_error(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn open_clone_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clone_replacing = None;
        self.clone_lfs = false;
        self.clone_submodules = false;
        self.clone_credentials = false;
        self.notice = None;
        self.local_optional
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.clone_branch
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.open(Overlay::CloneLocal, window, cx);
    }

    pub(super) fn open_reclone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(missing) = self.missing_registration().cloned() else {
            return;
        };
        self.open_clone_local(window, cx);
        self.local_optional.update(cx, |input, cx| {
            input.set_value(missing.path.to_string_lossy().into_owned(), window, cx)
        });
        self.clone_replacing = Some(missing);
    }

    fn choose_clone_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.search.read(cx).value().trim().to_owned();
        let Some(name) = desktop_core::clone_folder_name(&source).map(str::to_owned) else {
            self.notice = Some(
                "Enter a source with a valid folder name or type the destination directly.".into(),
            );
            cx.notify();
            return;
        };
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the clone's parent folder".into()),
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = result.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                if shell.overlay != Some(Overlay::CloneLocal) || shell.quitting {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            shell.local_optional.update(cx, |field, cx| {
                                field.set_value(
                                    path.join(&name).to_string_lossy().into_owned(),
                                    window,
                                    cx,
                                )
                            });
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => shell.notice = Some("The folder picker could not be opened.".into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Desktop's Clone dialog (`app/src/ui/clone-repository`): GitHub and URL tabs, the URL
    /// tab holding the repository URL and the local path with Choose….
    pub(super) fn clone_local_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        use crate::controls::{checkbox, field, hint};
        let idle = self.activity().idle();
        let tab = |id: &'static str, label: &'static str, github: bool| {
            let selected = self.clone_github_tab == github;
            crate::controls::plain_button_frame(
                id,
                label,
                idle,
                colors,
                cx.listener(move |this, _, _, cx| {
                    this.clone_github_tab = github;
                    cx.notify();
                }),
            )
            .child(gpui::Text::new_inaccessible(label.into()))
            .role(Role::Tab)
            .aria_selected(selected)
            .flex_1()
            .justify_center()
            .h(px(crate::controls::metrics::TAB_BAR_HEIGHT))
            .rounded_none()
            .border_0()
            .border_b_2()
            .border_color(if selected {
                colors.tab_active
            } else {
                gpui::transparent_black()
            })
            .when(selected, |tab| tab.type_strong())
            .hover(|s| s.bg(colors.hover))
        };
        let option = |id: &'static str, label: &'static str, on: bool, flip: fn(&mut Self)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(checkbox(
                    id,
                    label,
                    if on { Toggled::True } else { Toggled::False },
                    idle,
                    colors,
                    cx.listener(move |this, _, _, cx| {
                        flip(this);
                        cx.notify();
                    }),
                ))
                .child(gpui::Text::new_inaccessible(label.into()))
        };
        let tabs = div()
            .id("clone-tabs")
            .role(Role::TabList)
            .aria_label("Clone source")
            .flex()
            // Desktop's TabBar spans the dialog under its header, outside the content padding.
            .mx(px(-16.))
            .mt(px(-16.))
            .border_b_1()
            .border_color(colors.border)
            .child(tab("clone-tab-github", "GitHub", true))
            .child(tab("clone-tab-url", "URL", false));
        let body = if self.clone_github_tab {
            div().flex().flex_col().gap_2().child(hint(
                "Your GitHub.com repositories are listed in the pull request list: sign in there, then choose Browse repositories…. Switch to URL to clone by address.",
                colors,
            ))
        } else {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    field("Repository URL or path to a bare repository", colors).child(
                        crate::controls::text_input(&self.search, colors)
                            .aria_label("Repository URL or path to a bare repository"),
                    ),
                )
                .child(
                    field("Local path", colors).child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(crate::controls::text_input(&self.local_optional, colors).aria_label("Local path")),
                            )
                            .child(button(
                                "clone-choose-parent",
                                "Choose…",
                                idle,
                                colors,
                                cx.listener(|this, _, window, cx| this.choose_clone_parent(window, cx)),
                            )),
                    ),
                )
                .child(
                    field("Branch (optional)", colors)
                        .child(crate::controls::text_input(&self.clone_branch, colors).aria_label("Branch (optional)")),
                )
                .when(self.search.read(cx).value().trim().starts_with("https://"), |panel| {
                    panel
                        .child(option("clone-download-lfs", "Download Git LFS files", self.clone_lfs, |this| this.clone_lfs = !this.clone_lfs))
                        .child(option("clone-submodules", "Initialize submodules from the same origin", self.clone_submodules, |this| this.clone_submodules = !this.clone_submodules))
                        .child(option("clone-native-sign-in", "Sign in over HTTPS from this app", self.clone_credentials, |this| this.clone_credentials = !this.clone_credentials))
                })
                .when(self.clone_replacing.is_some(), |panel| {
                    panel.child(hint(
                        "This replaces the missing registration and resets its commit identity and synchronization preferences.",
                        colors,
                    ))
                })
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(tabs)
            .when_some(self.notice.clone(), |panel, notice| {
                panel.child(status("clone-notice", notice, true, colors))
            })
            .child(div().id("clone-tab-panel").role(Role::TabPanel).child(body))
            .into_any_element()
    }

    pub(super) fn clone_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity().busy() || self.overlay != Some(Overlay::CloneLocal) {
            return;
        }
        let access = &self.services.repositories;
        let service = access.service.clone();
        let branch = self.clone_branch.read(cx).value().trim().to_owned();
        let source = self.search.read(cx).value().trim().to_owned();
        let destination = self.local_optional.read(cx).value().trim().to_owned();
        let replacing = self.clone_replacing.clone();
        self.dismiss(window, cx);
        let cancel = CancelToken::tracking_transfer().with_native_clone_credentials(
            self.clone_credentials && source.starts_with("https://"),
        );
        self.clone_cancel = Some(cancel.clone());
        self.watch_transfer(cancel.clone(), window, cx);
        self.notice = Some("Cloning repository…".into());
        let worker = cx.background_spawn({
            let request = desktop_core::CloneRepository {
                source: source.clone().into(),
                destination: destination.clone().into(),
                branch: (!branch.is_empty()).then(|| branch.clone()),
                download_lfs: source.starts_with("https://") && self.clone_lfs,
                initialize_submodules: source.starts_with("https://") && self.clone_submodules,
            };
            let replacing = replacing.clone();
            async move {
                if let Some(previous) = replacing {
                    service.reclone_missing(&previous, request, &cancel)
                } else {
                    service.clone_local(request, &cancel)
                }
            }
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                shell.clone_cancel.take();
                shell.transfer_watch.take();
                shell.finish_credential_prompt(window, cx);
                match result {
                    Ok(registration) => {
                        let id = registration.id;
                        shell.remember_registration(registration);
                        if replacing.is_some() {
                            shell.clear_repository(cx);
                        }
                        shell.load(id, window, cx);
                        shell.notice = Some("Cloned repository.".into());
                    }
                    Err(error) if !shell.quitting => {
                        shell.open(Overlay::CloneLocal, window, cx);
                        shell
                            .search
                            .update(cx, |input, cx| input.set_value(source, window, cx));
                        shell
                            .local_optional
                            .update(cx, |input, cx| input.set_value(destination, window, cx));
                        shell
                            .clone_branch
                            .update(cx, |input, cx| input.set_value(branch, window, cx));
                        shell.notify_error(error);
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn watch_transfer(
        &mut self,
        cancel: CancelToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        self.transfer_watch = Some(cx.spawn_in(window, async move |weak, cx| {
            let mut previous = None;
            loop {
                executor.timer(std::time::Duration::from_millis(150)).await;
                if cancel.is_cancelled() {
                    break;
                }
                let pending = cancel
                    .credentials()
                    .and_then(|interaction| interaction.pending());
                let progress = cancel.transfer_progress();
                if weak
                    .update_in(cx, |shell, window, cx| {
                        shell.update_credential_prompt(&cancel, pending, window, cx);
                        if progress == previous {
                            return;
                        }
                        previous = progress;
                        let Some((stage, percent)) = progress else {
                            return;
                        };
                        shell.notice = Some(
                            if stage == desktop_core::TransferStage::Publishing {
                                format!("{}…", stage.label())
                            } else {
                                format!("{}… {percent}%", stage.label())
                            }
                            .into(),
                        );
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Redraws while a background fetch's progress moves.
    pub(super) fn watch_background_transfer(
        &self,
        transfer: CancelToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |weak, cx| {
            let mut previous = None;
            loop {
                executor.timer(std::time::Duration::from_millis(150)).await;
                let progress = transfer.transfer_progress();
                let current = weak.update(cx, |shell, cx| {
                    if progress != previous {
                        cx.notify();
                    }
                    shell.background_transfer.is_some()
                });
                previous = progress;
                if transfer.is_cancelled() || !matches!(current, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// What `local_task` is doing, when a control shows it.
    pub(super) fn running_work(&self) -> Option<&RunningWork> {
        self.running.as_ref().filter(|_| self.local_task.is_some())
    }

    /// The synchronization the toolbar button shows, with its last reported progress.
    fn running_sync(&self) -> Option<(SyncKind, Option<(desktop_core::TransferStage, u8)>)> {
        if let Some((kind, token)) = &self.sync_operation {
            return Some((*kind, token.transfer_progress()));
        }
        if let Some(RunningWork::ReviewingSync(kind)) = self.running_work() {
            return Some((*kind, None));
        }
        self.background_transfer
            .as_ref()
            .map(|token| (SyncKind::Fetch, token.transfer_progress()))
    }

    /// The message under the toolbar. While the sync button shows how a synchronization goes,
    /// a second report would only move the window's content down, so it waits for the end.
    pub(super) fn shown_notice(&self) -> Option<&SharedString> {
        let on_button = match (&self.sync_operation, self.running_work()) {
            (Some((_, token)), _) => !token.is_cancelled(),
            (None, Some(RunningWork::ReviewingSync(_) | RunningWork::Reverting)) => true,
            _ => false,
        };
        self.notice.as_ref().filter(|notice| {
            use crate::controls::AppBannerKind;
            !(on_button && AppBannerKind::of_notice(notice, false) == AppBannerKind::Progress)
        })
    }

    pub(super) fn sync_controls(
        &self,
        enabled: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(inspection) = self.inspection() else {
            return div().into_any_element();
        };
        let active = enabled && self.activity().quiet() && inspection.operation.is_none();
        // Desktop offers to publish a repository without remotes in place of push/pull.
        if self.services.github.is_some()
            && self.active_remote_facts().is_some_and(|facts| !facts.any)
        {
            return div()
                .id("sync-controls")
                .flex()
                .items_center()
                .h_full()
                .min_w_0()
                .flex_shrink(1.)
                .child(toolbar_action_button(
                    "publish-repository",
                    Octicon::UPLOAD,
                    "Publish repository",
                    "Publish this repository to GitHub",
                    active,
                    false,
                    None,
                    colors,
                    cx.listener(|this, _, window, cx| this.open_github_publication(window, cx)),
                ))
                .into_any_element();
        }
        let kind = primary_sync(&inspection.status);
        // Desktop's push/pull button: the verb and remote, then when the remote was last
        // fetched, and the ahead/behind counts.
        let remote = inspection
            .status
            .upstream
            .as_deref()
            .and_then(|upstream| upstream.split_once('/'))
            .map_or("origin", |(remote, _)| remote);
        let title = match kind {
            SyncKind::Push | SyncKind::PushTo if inspection.status.upstream.is_none() => {
                "Publish branch".to_owned()
            }
            SyncKind::Pull => format!("Pull {remote}"),
            SyncKind::Push | SyncKind::PushTo => format!("Push {remote}"),
            SyncKind::ForcePush => format!("Force push {remote}"),
            SyncKind::Fetch | SyncKind::FetchPrune => format!("Fetch {remote}"),
        };
        let fetched = std::fs::metadata(inspection.worktree.common_dir.join("FETCH_HEAD"))
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|since| since.as_secs() as i64);
        let last_fetched = match fetched {
            Some(then) => format!(
                "Last fetched {}",
                crate::time::relative(then, crate::time::now())
            ),
            None => "Never fetched".to_owned(),
        };
        let (ahead, behind) = inspection.status.divergence.unwrap_or((0, 0));
        // While a transfer runs Desktop names it ("Pushing origin"), shows the Git stage
        // below, and fills the button from the left as it progresses.
        let running = self.running_sync();
        let (title, last_fetched) = match running {
            Some((running, progress)) => {
                let verb = match running {
                    SyncKind::Pull => "Pulling",
                    SyncKind::Push | SyncKind::PushTo | SyncKind::ForcePush
                        if inspection.status.upstream.is_none() =>
                    {
                        "Publishing"
                    }
                    SyncKind::Push | SyncKind::PushTo | SyncKind::ForcePush => "Pushing",
                    SyncKind::Fetch | SyncKind::FetchPrune => "Fetching",
                };
                let detail = match progress {
                    Some((stage, percent)) if stage != desktop_core::TransferStage::Publishing => {
                        format!("{} {percent}%", stage.label())
                    }
                    Some((stage, _)) => stage.label().to_owned(),
                    None => "Hang on…".to_owned(),
                };
                let title = if verb == "Publishing" {
                    "Publishing branch".to_owned()
                } else {
                    format!("{verb} {remote}")
                };
                (title, detail)
            }
            None => (title, last_fetched),
        };
        let busy = running.map(|(kind, progress)| transfer_fraction(kind, progress));
        // Desktop puts its revert progress in place of this button.
        let (title, last_fetched, busy) = match self.running_work() {
            Some(RunningWork::Reverting) => {
                ("Reverting…".to_owned(), "Hang on…".to_owned(), Some(0.))
            }
            _ => (title, last_fetched, busy),
        };
        let tracking = match (&inspection.status.upstream, inspection.status.divergence) {
            (Some(upstream), Some((0, 0))) => format!("Up to date with {upstream}"),
            (Some(_), Some((ahead, 0))) => format!("{ahead} ahead"),
            (Some(_), Some((0, behind))) => format!("{behind} behind"),
            (Some(_), Some((ahead, behind))) => format!("{ahead} ahead · {behind} behind"),
            (Some(upstream), None) => format!("{upstream} · unavailable"),
            (None, _) if inspection.status.branch.is_some() => "No upstream".into(),
            _ => "Detached HEAD".into(),
        };
        let icon = match kind {
            SyncKind::Pull => Octicon::ARROW_DOWN,
            SyncKind::Push | SyncKind::PushTo | SyncKind::ForcePush
                if inspection.status.upstream.is_none() =>
            {
                Octicon::UPLOAD
            }
            SyncKind::Push | SyncKind::PushTo | SyncKind::ForcePush => Octicon::ARROW_UP,
            SyncKind::Fetch | SyncKind::FetchPrune => Octicon::SYNC,
        };
        let expanded = self.overlay == Some(Overlay::SyncActions);
        div()
            .id("sync-controls")
            .flex()
            .items_center()
            .h_full()
            .min_w_0()
            .flex_shrink(1.)
            .child(
                toolbar_action_button(
                    sync_action_id(kind),
                    icon,
                    &title,
                    &last_fetched,
                    active,
                    false,
                    busy,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        this.preview_sync(kind, None, window, cx);
                    }),
                )
                .when(busy.is_none() && (ahead > 0 || behind > 0), |button| {
                    button.child(
                        div()
                            .id("ahead-behind")
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .px(px(6.))
                            .py(px(1.))
                            .rounded_full()
                            .bg(colors.toolbar_hover)
                            .type_small()
                            .when(behind > 0, |pill| {
                                pill.child(text!(behind.to_string())).child(
                                    octicon(Octicon::ARROW_DOWN, colors.toolbar_text).size(px(12.)),
                                )
                            })
                            .when(ahead > 0, |pill| {
                                pill.child(text!(ahead.to_string())).child(
                                    octicon(Octicon::ARROW_UP, colors.toolbar_text).size(px(12.)),
                                )
                            }),
                    )
                })
                .aria_description(tracking)
                .w(px(230.))
                .flex_shrink(1.),
            )
            // Desktop tells screen readers which transfer runs, in a live region off the screen.
            .children(busy.map(|_| {
                div()
                    .absolute()
                    .size_0()
                    .overflow_hidden()
                    .child(crate::controls::status(
                        "sync-status",
                        title.clone(),
                        false,
                        colors,
                    ))
            }))
            .child(
                crate::controls::plain_button_frame(
                    "sync-actions",
                    "Remote actions",
                    active,
                    colors,
                    cx.listener(|this, _, window, cx| {
                        this.open(Overlay::SyncActions, window, cx);
                    }),
                )
                .h_full()
                .w(px(30.))
                .flex_none()
                .justify_center()
                .rounded_none()
                .border_0()
                .border_r_1()
                .border_color(colors.toolbar_border)
                .bg(if expanded {
                    colors.toolbar_active
                } else {
                    colors.toolbar
                })
                .when(active && !expanded, |el| {
                    el.hover(|s| s.bg(colors.toolbar_hover))
                })
                .child(octicon(
                    Octicon::TRIANGLE_DOWN,
                    if expanded {
                        colors.toolbar_active_text
                    } else {
                        colors.toolbar_text
                    },
                )),
            )
            .when_some(self.sync_operation.as_ref(), |panel, (_, token)| {
                panel.child(button(
                    "cancel-sync",
                    "Cancel sync",
                    enabled && !token.is_cancelled(),
                    colors,
                    cx.listener(|this, _, _, cx| {
                        if let Some((_, token)) = &this.sync_operation {
                            token.cancel();
                            this.notice = Some("Cancelling synchronization…".into());
                            cx.notify();
                        }
                    }),
                ))
            })
            .into_any_element()
    }

    pub(super) fn sync_actions(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let Some(inspection) = self.inspection() else {
            return div().into_any_element();
        };
        let active = self.activity().quiet() && inspection.operation.is_none();
        let status = &inspection.status;
        let tracked = status.branch.is_some() && status.upstream.is_some();
        let can_review_rewrite = tracked && status.divergence.is_some_and(|(_, behind)| behind > 0);
        let publish = status.branch.is_some() && status.upstream.is_none() && status.head.is_some();
        use crate::controls::{menu_item, menu_separator};
        div()
            .flex()
            .flex_col()
            .py_1()
            .children(
                [
                    (SyncKind::Fetch, true),
                    (SyncKind::Pull, tracked),
                    (SyncKind::Push, tracked || publish),
                ]
                .map(|(kind, available)| {
                    menu_item(
                        SharedString::from(format!("remote-action-{}", sync_action_id(kind))),
                        if kind == SyncKind::Push && publish {
                            "Publish branch…"
                        } else {
                            kind.label()
                        },
                        active && available,
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            this.preview_sync(kind, None, window, cx);
                        }),
                    )
                }),
            )
            .when(can_review_rewrite, |panel| {
                panel.child(menu_item(
                    "remote-action-force-push-upstream",
                    "Force push with lease…",
                    active,
                    colors,
                    cx.listener(|this, _, window, cx| {
                        this.preview_sync(SyncKind::ForcePush, None, window, cx)
                    }),
                ))
            })
            .child(menu_separator(colors))
            .child(menu_item(
                "manage-remotes",
                "Manage remotes…",
                self.activity().idle(),
                colors,
                cx.listener(|this, _, window, cx| this.open_remotes(window, cx)),
            ))
            .into_any_element()
    }

    pub(super) fn preview_sync(
        &mut self,
        kind: SyncKind,
        remote: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.activity().quiet() {
            return;
        }
        let Some(inspection) = self.inspection() else {
            return;
        };
        let expected = inspection.status.clone();
        if kind.is_push() {
            self.push_recovery = None;
        }
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        if matches!(
            self.overlay,
            Some(Overlay::Remotes | Overlay::SyncActions | Overlay::PullRequests)
        ) {
            self.dismiss(window, cx);
        }
        self.notice = Some("Checking remote and branch…".into());
        self.running = Some(RunningWork::ReviewingSync(kind));
        let tutorial = self
            .settings
            .github_tutorial
            .as_ref()
            .filter(|state| {
                state.worktree == registration.id
                    && state.completed_pull.is_none()
                    && kind.is_push()
            })
            .cloned();
        let github = self.services.github.clone();
        let worker = cx.background_spawn(async move {
            let result = (|| {
                let cancel = CancelToken::default();
                if let Some(tutorial) = &tutorial {
                    let github = github
                        .as_ref()
                        .ok_or("GitHub is unavailable for this practice push.")?;
                    if kind == SyncKind::ForcePush {
                        return Err("Force push is unavailable for the practice repository.".into());
                    }
                    let scoped = super::tutorial::practice_push_token(
                        service.as_ref(),
                        github.as_ref(),
                        &registration,
                        tutorial,
                        remote.as_deref().unwrap_or("origin"),
                        &expected,
                        &cancel,
                    )?;
                    service.review_sync(&registration, kind, Some("origin"), &expected, &scoped)
                } else {
                    service.review_sync(&registration, kind, remote.as_deref(), &expected, &cancel)
                }
            })();
            (registration, expected, result)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (registration, expected, result) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                shell.running.take();
                if shell.active != Some(registration.id) || shell.quitting {
                    return;
                }
                match result {
                    Ok(review) => {
                        let scope = match &review.branch {
                            Some(branch) => format!(
                                "Branch {}",
                                branch
                                    .remote_ref
                                    .strip_prefix("refs/heads/")
                                    .unwrap_or(&branch.remote_ref)
                            ),
                            None if review.peer.is_online() => {
                                "Branches advertised by the endpoint".into()
                            }
                            None => format!("{} remote-tracking branches", review.fetch_refs.len()),
                        };
                        let effect = match kind {
                            SyncKind::Fetch => "Update local tracking refs.",
                            SyncKind::FetchPrune => "Update local tracking refs and prune refs for branches absent from this remote.",
                            SyncKind::Pull => review.pull_strategy.map_or(
                                "Review the upstream integration policy.",
                                desktop_core::PullStrategy::description,
                            ),
                            SyncKind::Push
                                if review.branch.as_ref().is_some_and(|branch| branch.publish) =>
                            {
                                "Create the remote branch and assign it as the upstream."
                            }
                            SyncKind::Push => "Publish the reviewed commit to the upstream branch.",
                            SyncKind::PushTo => "Push the reviewed commit to the same branch name on this remote. The current upstream will stay assigned.",
                            SyncKind::ForcePush => "Replace the upstream branch only if it still points at the reviewed remote commit.",
                        };
                        let impact = review.rewrite.as_ref().and_then(|impact| {
                            let previous = review.branch.as_ref()?.remote_tip.as_ref()?;
                            let next = expected.head.as_ref()?;
                            Some(format!("\n\n{} → {}\n{} commits will be removed from the upstream branch and {} will be added.",
                                previous.short(), next.short(), impact.incoming, impact.outgoing))
                        }).unwrap_or_default();
                        let online = if review.peer.is_online() {
                            "\nGit connects after confirmation using your configured credentials."
                        } else {
                            ""
                        };
                        let detail = format!(
                            "{} {}\n{}\n{scope}\n\n{effect}{impact}{online}",
                            review.label(),
                            review.remote,
                            review.peer.display()
                        );
                        shell.notice = None;
                        shell.show_local_confirmation(
                            registration,
                            LocalRequest {
                                expected,
                                action: LocalAction::Synchronize(review),
                            },
                            detail,
                            window,
                            cx,
                        );
                    }
                    Err(error) => shell.notify_error(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn open_remotes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        let repository = registration.id;
        if let Some((_, cancel)) = self.dialog.remote_task.take() {
            cancel.cancel();
        }
        self.dialog.remote_inventory = None;
        self.remote_preferences = None;
        if self.overlay != Some(Overlay::Remotes) {
            self.settings_tab = repository_settings::SettingsTab::Remote;
            self.ignore.original = None;
        }
        self.open(Overlay::Remotes, window, cx);
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    let preferences = service.sync_preferences(&registration).ok();
                    (
                        service.remote_inventory(&registration, &worker_cancel),
                        preferences,
                    )
                })
                .await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if shell.active == Some(repository) && shell.overlay == Some(Overlay::Remotes) {
                    shell.dialog.remote_inventory = Some(result.0.map_err(String::from));
                    shell.remote_preferences = result.1;
                    shell.dialog.remote_task.take();
                    cx.notify();
                }
            });
        });
        self.dialog.remote_task = Some((task, cancel));
    }

    pub(super) fn remotes_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        use crate::controls::{hint, section_heading};
        let panel = div().flex().flex_col().gap_3();
        let refresh = crate::controls::link_button(
            "refresh-remotes",
            "Refresh remotes",
            self.dialog.remote_task.is_none(),
            colors,
            cx.listener(|this, _, window, cx| this.open_remotes(window, cx)),
        );
        let inventory = match &self.dialog.remote_inventory {
            Some(Ok(inventory)) => inventory,
            Some(Err(error)) => {
                return panel
                    .child(status("remotes-error", error.clone(), true, colors))
                    .child(refresh)
                    .into_any_element();
            }
            None => {
                return panel
                    .child(crate::controls::loading(
                        "remotes-loading",
                        "Reading remote configuration…",
                        colors,
                    ))
                    .into_any_element();
            }
        };
        let tracking = match (&inventory.branch, &inventory.upstream, inventory.divergence) {
            (Some(branch), Some(upstream), Some((ahead, behind))) => {
                format!("{branch} tracks {upstream} · {ahead} ahead · {behind} behind")
            }
            (Some(branch), Some(upstream), None) => {
                format!("{branch} tracks {upstream} · upstream unavailable")
            }
            (Some(branch), None, _) => format!("{branch} has no upstream"),
            (None, _, _) => "Detached HEAD".into(),
        };
        let can_publish = inventory.branch.is_some()
            && inventory.upstream.is_none()
            && self
                .inspection()
                .is_some_and(|inspection| inspection.status.head.is_some());
        let sync_option = |id: &'static str, label: &'static str, on: bool, click: ClickHandler| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(crate::controls::checkbox(
                    id,
                    label,
                    if on { Toggled::True } else { Toggled::False },
                    self.activity().idle(),
                    colors,
                    click,
                ))
                .child(gpui::Text::new_inaccessible(label.into()))
        };
        panel
            .child(section_heading("Tracking", colors))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().min_w_0().child(text!(tracking)))
                    .child(refresh),
            )
            .when_some(self.remote_preferences, |panel, preferences| {
                panel.child(section_heading("Sync", colors)).child(div().flex().flex_col().gap_2()
                    .child(sync_option(
                        "push-after-commit",
                        "Push after commit",
                        preferences.push_after_commit,
                        Box::new(cx.listener(move |shell, _, window, cx| shell.confirm_local(
                            LocalAction::SetSyncPreferences(desktop_core::SyncPreferences { push_after_commit: !preferences.push_after_commit, ..preferences }),
                            if preferences.push_after_commit { "Turn off push after commit for this repository." } else {
                                "After a new commit succeeds, push the accepted commit to this repository's configured upstream."
                            }.into(), window, cx,
                        ))),
                    ))
                    .child(sync_option(
                        "background-fetch",
                        "Fetch in the background",
                        preferences.background_fetch,
                        Box::new(cx.listener(move |shell, _, window, cx| shell.confirm_local(
                            LocalAction::SetSyncPreferences(desktop_core::SyncPreferences { background_fetch: !preferences.background_fetch, ..preferences }),
                            if preferences.background_fetch { "Turn off background fetch for this repository." } else {
                                "Fetch the active repository's tracking branches in the background every five minutes when the window is idle."
                            }.into(), window, cx,
                        ))),
                    )))
            })
            .child(section_heading("Authentication", colors))
            .child(div().flex().flex_wrap().gap_2().children([
                ("use-configured-helpers", "Use configured credential helpers", TransportTool::ConfiguredCredentials,
                    "Use your Git-configured credential helpers for this repository."),
                ("use-configured-askpass", "Use configured askpass…", TransportTool::ConfiguredAskpass,
                    "Let foreground HTTPS and SSH processes prompt through the configured core.askPass executable."),
                ("use-native-credentials", "Use native HTTPS sign-in…", TransportTool::NativeCredentials,
                    "Use Desktop Native's sign-in prompt and Windows Credential Manager for this repository's HTTPS requests."),
                ("use-credential-manager", "Use Git Credential Manager…", TransportTool::CredentialManager,
                    "Use Git Credential Manager for HTTPS in this repository. Foreground requests may open its sign-in flow."),
                ("use-default-ssh", "Use default OpenSSH", TransportTool::SshDefault,
                    "Use the Git executable's default OpenSSH client and known hosts."),
                ("use-windows-ssh", "Use Windows OpenSSH…", TransportTool::SshWindows,
                    "Use Windows OpenSSH and its existing agent and trusted hosts for this repository."),
            ].into_iter().filter(|(_, _, tool, _)| cfg!(windows) || !matches!(tool, TransportTool::SshWindows | TransportTool::NativeCredentials))
                .map(|(id, label, tool, detail)| button(id, label, self.activity().idle(), colors,
                    cx.listener(move |this, _, window, cx| this.confirm_local(
                        LocalAction::SetTransportTool(tool), detail.into(), window, cx,
                    )),
                ))))
            .child(section_heading("Git LFS", colors))
            .child(div().flex().flex_wrap().gap_2().children([
                ("lfs-install-filters", "Install Git LFS filters…", LfsSetup::Filters,
                    "Install Git LFS filters in this repository's Git configuration."),
                ("lfs-repair-hooks", "Update Git LFS hooks…", LfsSetup::Hooks,
                    "Install or update the standard Git LFS hooks in this repository. Custom hooks require manual integration."),
            ].into_iter().map(|(id, label, setup, detail)| button(id, label, self.activity().idle(), colors,
                cx.listener(move |this, _, window, cx| this.confirm_local(
                    LocalAction::ConfigureLfs(setup), detail.into(), window, cx,
                )),
            ))))
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap_2()
                    .child(section_heading("Remotes", colors).flex_1())
                    .child(button(
                        "add-remote",
                        "Add remote…",
                        self.activity().idle(),
                        colors,
                        cx.listener(|this, _, window, cx| {
                            this.open_remote_editor(RemoteEditor::Add, window, cx)
                        }),
                    )),
            )
            .when(inventory.has_rewrites, |panel| {
                panel.child(crate::controls::banner(
                    "remote-rewrites",
                    "Git may rewrite these configured URLs.",
                    crate::controls::BannerKind::Info,
                    colors,
                ))
            })
            .when(inventory.remotes.is_empty(), |panel| {
                panel.child(hint("No remotes configured.", colors))
            })
            .children(inventory.remotes.iter().enumerate().map(|(index, remote)| {
                let name = remote.name.clone();
                let prune_remote = name.clone();
                let push_remote = name.clone();
                let publish_remote = name.clone();
                let remove_remote = name.clone();
                let tags_remote = name.clone();
                let fetch = if remote.fetch_urls.is_empty() {
                    "No fetch URL configured".into()
                } else {
                    remote.fetch_urls.join("\n")
                };
                let push = if remote.push_urls.is_empty() {
                    if remote.fetch_urls.is_empty() {
                        "No push URL configured".into()
                    } else {
                        "No separate push URL configured".into()
                    }
                } else {
                    remote.push_urls.join("\n")
                };
                let url = |id: &'static str, label: &'static str, value: String| {
                    crate::controls::field(label, colors).id((id, index)).child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                            .bg(colors.surface_alt)
                            .font_family(if cfg!(windows) { "Consolas" } else { "Menlo" })
                            .type_small()
                            .child(text!(value)),
                    )
                };
                div()
                    .id(("remote-card", index))
                    .p_3()
                    .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.surface)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(crate::controls::octicon(crate::controls::Octicon::GLOBE, colors.muted))
                            .child(
                                div()
                                    .type_strong()
                                    .child(text!(remote.name.clone())),
                            )
                            .when_some(remote.default_branch.as_ref(), |row, branch| {
                                row.child(hint(format!("Default branch {branch}"), colors))
                            }),
                    )
                    .child(url("remote-fetch-url", "Fetch URL", fetch))
                    .child(url("remote-push-url", "Push URL", push))
                    .children([(false, &remote.fetch_urls), (true, &remote.push_urls)].into_iter().flat_map(|(push, urls)| {
                        let name = name.clone();
                        urls.iter().enumerate().filter(move |_| push || urls.len() > 1).map(move |(address, value)| {
                            let name = name.clone();
                            button(
                                format!("remove-remote-address-{index}-{push}-{address}"),
                                format!("Remove {} URL {}…", if push { "push" } else { "fetch" }, address + 1),
                                self.activity().idle(), colors,
                                cx.listener(move |this, _, window, cx| this.preview_remote_edit(
                                    RemoteEdit::RemoveUrl { name: name.clone(), push, index: address }, window, cx)),
                            ).aria_description(value.clone())
                        })
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .children(
                                [
                                    (
                                        "change-fetch-url",
                                        "Change fetch URL…",
                                        RemoteEditor::Fetch(name.clone()),
                                    ),
                                    (
                                        "change-push-url",
                                        "Change push URL…",
                                        RemoteEditor::Push(name.clone()),
                                    ),
                                    (
                                        "append-fetch-url",
                                        "Add fetch URL…",
                                        RemoteEditor::Append(name.clone(), false),
                                    ),
                                    (
                                        "append-push-url",
                                        "Add push URL…",
                                        RemoteEditor::Append(name.clone(), true),
                                    ),
                                    (
                                        "trust-fetch-host",
                                        "Approve SSH fetch host…",
                                        RemoteEditor::TrustSsh(name.clone(), false),
                                    ),
                                    (
                                        "trust-push-host",
                                        "Approve SSH push host…",
                                        RemoteEditor::TrustSsh(name.clone(), true),
                                    ),
                                    (
                                        "rename-remote",
                                        "Rename remote…",
                                        RemoteEditor::Rename(name.clone()),
                                    ),
                                ]
                                .map(|(id, label, editor)| {
                                    button(
                                        (id, index),
                                        label,
                                        self.activity().idle(),
                                        colors,
                                        cx.listener(move |this, _, window, cx| {
                                            this.open_remote_editor(editor.clone(), window, cx)
                                        }),
                                    )
                                }),
                            )
                            .child(button(
                                ("remove-remote", index),
                                "Remove remote…",
                                self.activity().idle(),
                                colors,
                                cx.listener(move |this, _, window, cx| {
                                    this.preview_remote_edit(
                                        RemoteEdit::Remove {
                                            name: remove_remote.clone(),
                                        },
                                        window,
                                        cx,
                                    )
                                }),
                            )),
                    )
                    .child(button(
                        ("fetch-configured-remote", index),
                        "Fetch this remote…",
                        self.activity().idle(),
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            this.preview_sync(SyncKind::Fetch, Some(name.clone()), window, cx)
                        }),
                    ))
                    .child(button(
                        ("review-pending-tags", index), "Review pending tags…", self.activity().idle(), colors,
                        cx.listener(move |this, _, window, cx| this.open_pending_tags(tags_remote.clone(), window, cx)),
                    ))
                    .child(button(
                        ("fetch-prune-remote", index),
                        "Fetch and prune…",
                        self.activity().idle(),
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            this.preview_sync(SyncKind::FetchPrune, Some(prune_remote.clone()), window, cx)
                        }),
                    ))
                    .when(inventory.branch.is_some() && self.inspection().is_some_and(|inspection| inspection.status.head.is_some()), |row| {
                        row.child(button(("push-to-remote", index), "Push branch to this remote…",
                            self.activity().idle(), colors,
                            cx.listener(move |this, _, window, cx| {
                                this.preview_sync(SyncKind::PushTo, Some(push_remote.clone()), window, cx)
                            }),
                        ))
                    })
                    .when(can_publish, |row| {
                        row.child(button(
                            ("publish-configured-remote", index),
                            "Publish to this remote…",
                            self.activity().idle(),
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.preview_sync(
                                    SyncKind::Push,
                                    Some(publish_remote.clone()),
                                    window,
                                    cx,
                                )
                            }),
                        ))
                    })
            }))
            .into_any_element()
    }
}

type ClickHandler = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;

/// How much of a transfer is done, from 0 to 1, with the weights of Desktop's progress parsers
/// (`app/src/lib/progress`). Git's stages each count to 100%, so on their own they would send
/// the button's fill back to the start.
pub(super) fn transfer_fraction(
    kind: SyncKind,
    progress: Option<(desktop_core::TransferStage, u8)>,
) -> f32 {
    use desktop_core::TransferStage::*;
    let steps: &[_] = match kind {
        SyncKind::Fetch | SyncKind::FetchPrune => {
            &[(Compressing, 0.1), (Receiving, 0.7), (Resolving, 0.2)]
        }
        SyncKind::Pull => &[
            (Compressing, 0.1),
            (Receiving, 0.7),
            (Resolving, 0.15),
            (CheckingOut, 0.15),
        ],
        SyncKind::Push | SyncKind::PushTo | SyncKind::ForcePush => {
            &[(Compressing, 0.2), (Sending, 0.7), (Resolving, 0.1)]
        }
    };
    weighted(steps, progress)
}

/// [`transfer_fraction`] for a clone, in percent.
pub(super) fn clone_percent(progress: (desktop_core::TransferStage, u8)) -> u8 {
    use desktop_core::TransferStage::*;
    let steps = [
        (Compressing, 0.1),
        (Receiving, 0.6),
        (Resolving, 0.1),
        (CheckingOut, 0.2),
    ];
    (weighted(&steps, Some(progress)) * 100.).round() as u8
}

fn weighted(
    steps: &[(desktop_core::TransferStage, f32)],
    progress: Option<(desktop_core::TransferStage, u8)>,
) -> f32 {
    let Some((stage, percent)) = progress else {
        return 0.;
    };
    let Some(step) = steps.iter().position(|(known, _)| *known == stage) else {
        return 0.;
    };
    let total: f32 = steps.iter().map(|(_, weight)| weight).sum();
    let before: f32 = steps[..step].iter().map(|(_, weight)| weight).sum();
    (before + steps[step].1 * f32::from(percent.min(100)) / 100.) / total
}
