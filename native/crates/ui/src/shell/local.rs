use super::*;
use desktop_core::{
    ChangeKind, Coauthor, CommitIntent, CommitSelection, DiffQuery, DiscardSource, LocalAction,
    LocalOutcome, WorkingIndex,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CommitScope {
    Working,
    Staged,
    PreserveStaged,
}

pub(super) struct StashListing {
    id: ObjectId,
    files: Option<Result<Vec<desktop_core::StashFile>, String>>,
}

/// The new repository's folder: `name` inside `parent`, or for an existing folder without a
/// name, `parent` itself. A new folder's name is cleaned as Desktop cleans it
/// (`safeDirectoryName`); an existing folder's name is kept,
/// and refused when it would lead anywhere but directly inside `parent`.
pub(super) fn repository_destination(
    parent: &str,
    name: &str,
    existing: bool,
) -> Result<std::path::PathBuf, &'static str> {
    use std::path::{Component, Path};
    let parent = Path::new(parent);
    if !parent.is_absolute() {
        return Err("Choose an absolute local path.");
    }
    if name.is_empty() {
        return if existing {
            Ok(parent.to_owned())
        } else {
            Err("Enter a name for the repository.")
        };
    }
    let name = if existing || !cfg!(windows) {
        name.to_owned()
    } else {
        name.trim_end()
            .replace(['<', '>', ':', '"', '|', '?', '*'], "-")
    };
    let mut components = Path::new(&name).components();
    let single = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(only)), None) if only == name.as_str()
    );
    // Windows drops trailing periods, so such a name would mean another folder.
    if !single || name.trim_end_matches('.').is_empty() || (cfg!(windows) && name.ends_with('.')) {
        return Err("Enter a name that is a single folder inside the local path.");
    }
    Ok(parent.join(name))
}

pub(super) struct CreateExtras {
    name: Entity<InputState>,
    description: Entity<InputState>,
    ignore: Entity<TextareaState>,
    holder: Entity<InputState>,
    year: Entity<InputState>,
}

impl CreateExtras {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("repository name")),
            description: cx.new(|cx| InputState::new(window, cx)),
            ignore: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(2)
                    .placeholder("Optional .gitignore rules")
            }),
            holder: cx.new(|cx| InputState::new(window, cx).placeholder("Copyright holder")),
            year: cx.new(|cx| InputState::new(window, cx).placeholder("Year")),
        }
    }
}

#[derive(Clone, Copy)]
enum Tool {
    CreateBranch,
    SwitchBranch,
    CarryToBranch,
    RenameBranch,
    DeleteBranch,
    Detach,
    Tag,
    Stash,
    StashTracked,
    ApplyStash,
    Identity,
    ManagedIdentity,
    GitIdentity,
    Undo,
    Editor,
    Terminal,
}

impl Shell {
    pub(super) fn open_commit_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        let id = registration.id;
        self.dialog.identity_settings = None;
        self.notice = None;
        self.local_optional
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.open(Overlay::CommitIdentity, window, cx);
        let read = cx.background_spawn(async move { service.commit_identity(&registration) });
        cx.spawn_in(window, async move |weak, cx| {
            let mode = read.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                if shell.active == Some(id) && shell.overlay == Some(Overlay::CommitIdentity) {
                    if let Ok(
                        desktop_core::CommitIdentity::Managed(Some(person))
                        | desktop_core::CommitIdentity::AssignedGitHub { person, .. },
                    ) = &mode
                    {
                        shell.search.update(cx, |input, cx| {
                            input.set_value(person.name.clone(), window, cx)
                        });
                        shell.local_optional.update(cx, |input, cx| {
                            input.set_value(person.email.clone(), window, cx)
                        });
                    }
                    shell.dialog.identity_settings = Some(mode.map_err(String::from));
                    let focus = shell.search.focus_handle(cx);
                    window.focus(&focus, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn commit_identity_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        use desktop_core::CommitIdentity;
        let panel = div().flex().flex_col().gap_2();
        match &self.dialog.identity_settings {
            None => panel.child(crate::controls::loading(
                "identity-loading",
                "Loading commit identity…",
                colors,
            )),
            Some(Err(error)) => panel.child(status("identity-error", error.clone(), true, colors)),
            Some(Ok(mode)) => {
                let source = match mode {
                    CommitIdentity::Git => "Current source is Git configuration.",
                    CommitIdentity::Managed(Some(_)) => {
                        "Current source is the managed identity for this worktree."
                    }
                    CommitIdentity::AssignedGitHub { .. } => {
                        "Current source is the identity reviewed for the assigned GitHub account."
                    }
                    CommitIdentity::Managed(None) => {
                        "Managed identity is selected. Assign a name and email to enable commits."
                    }
                };
                let using_git = matches!(mode, CommitIdentity::Git);
                panel
                    .gap_3()
                    .child(crate::controls::banner(
                        "identity-source",
                        source,
                        crate::controls::BannerKind::Info,
                        colors,
                    ))
                    .when_some(self.notice.clone(), |panel, message| {
                        panel.child(crate::controls::banner(
                            "identity-form-error",
                            message,
                            crate::controls::BannerKind::Error,
                            colors,
                        ))
                    })
                    .child(crate::controls::section_heading(
                        "Git configuration",
                        colors,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(crate::controls::hint(
                                "Use the name and email from your Git configuration.",
                                colors,
                            ))
                            .child(button(
                                "use-git-identity",
                                "Use Git configuration…",
                                !using_git,
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    this.choose_local(Tool::GitIdentity, window, cx)
                                }),
                            )),
                    )
                    .child(crate::controls::section_heading("Managed identity", colors))
                    .child(crate::controls::hint(
                        "Use a name and email for this worktree only.",
                        colors,
                    ))
                    .child(
                        crate::controls::field("Managed name", colors).child(
                            crate::controls::text_input(&self.search, colors)
                                .aria_label("Managed commit name"),
                        ),
                    )
                    .child(
                        crate::controls::field("Managed email", colors).child(
                            crate::controls::text_input(&self.local_optional, colors)
                                .aria_label("Managed commit email"),
                        ),
                    )
            }
        }
        .into_any_element()
    }

    pub(super) fn open_recovery_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        let id = registration.id;
        self.dialog.recovery_review = None;
        self.open(Overlay::Recovery, window, cx);
        let read = cx.background_spawn(async move {
            service.recovery_review(&registration, &CancelToken::default())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let review = read.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if shell.active == Some(id) && shell.overlay == Some(Overlay::Recovery) {
                    shell.dialog.recovery_review = Some(review.map_err(String::from));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn recovery_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let panel = div().flex().flex_col().gap_2();
        match &self.dialog.recovery_review {
            None => panel.child(crate::controls::loading("recovery-loading", "Checking Git state…", colors)),
            Some(Err(error)) => panel.child(status("recovery-error", error.clone(), true, colors)),
            Some(Ok(review)) => {
                let format_tip = |tip: &Option<ObjectId>| tip.as_ref().map_or("No commits".to_owned(), |oid| oid.short().to_owned());
                let record = review.record.clone();
                let lock_record = record.clone();
                panel.child(text!(format!("{} on {}", review.action, review.branch)))
                    .child(text!(format!("Previous tip  {}\nCurrent tip  {}", format_tip(&review.old_tip), format_tip(&review.current_tip))))
                    .when_some(review.blocking_reason.as_ref(), |panel, reason| {
                        panel.child(status("recovery-blocked", reason.clone(), false, colors))
                    })
                    .when(review.can_release_lock, |panel| panel.child(button(
                        "release-stale-native-lock", "Release stale app lock…", true, colors,
                        cx.listener(move |this, _, window, cx| this.confirm_local(
                            LocalAction::ReleaseRecoveryLock(lock_record.clone()),
                            "Release this inactive native index reservation. The recovery record and your Git data will stay in place.".into(),
                            window, cx,
                        )),
                    )))
                    .when(review.can_rollback_assisted, |panel| {
                        let record = record.clone();
                        panel.child(button(
                            "rollback-interrupted-assisted", "Roll back interrupted commits…", true, colors,
                            cx.listener(move |this, _, window, cx| this.confirm_local(
                                LocalAction::RollbackAssisted(record.clone()),
                                "Move this branch back to its recorded starting commit. The working files and original index will stay in place.".into(),
                                window, cx,
                            )),
                        ))
                    })
                    .when(!review.hook_changes.is_empty(), |panel| {
                        const SHOWN: usize = 20;
                        let paths = &review.hook_changes;
                        let mut list = paths.iter().take(SHOWN).map(|path| path.to_string()).collect::<Vec<_>>().join("\n");
                        if paths.len() > SHOWN {
                            list.push_str(&format!("\nand {} more", paths.len() - SHOWN));
                        }
                        panel.child(text!(format!(
                            "The commit was made, but it differs from what you selected. A commit hook usually does this. Changed files:\n{list}"
                        )))
                    })
                    .when(review.blocking_reason.is_none(), |panel| panel
                        .child(text!(if review.hook_changes.is_empty() {
                            "Git history and the index are consistent with the recovery record."
                        } else {
                            "You can keep this commit. Its files will no longer show as staged, unless you had staged other changes."
                        }))
                        .child(button("acknowledge-recovery", "Clear resolved record…", true, colors,
                            cx.listener(move |this, _, window, cx| this.confirm_local(
                                LocalAction::ClearRecovery(record.clone()),
                                "Clear this native recovery record. Git history, the index and working files will stay in place.".into(),
                                window, cx,
                            )))))
            }
        }.into_any_element()
    }

    pub(super) fn launch_external_tool(
        &mut self,
        tool: desktop_core::ToolLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let access = &self.services.repositories;
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let service = access.service.clone();
        self.dismiss(window, cx);
        let worker = cx.background_spawn(async move {
            service.launch_tool(&registration, tool, &CancelToken::default())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if let Err(error) = result {
                    shell.notify_error(error);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn launch_local_path(
        &mut self,
        path: Option<desktop_core::GitPath>,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let access = &self.services.repositories;
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let service = access.service.clone();
        let worker = cx.background_spawn(async move {
            service.local_path(&registration, path.as_ref(), &CancelToken::default())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                match result {
                    Ok(path) if reveal => cx.reveal_path(&path),
                    Ok(path) => cx.open_with_system(&path),
                    Err(message) => shell.notify_error(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_create_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.local_optional
            .update(cx, |field, cx| field.set_value("main", window, cx));
        self.create_readme = false;
        self.create_in_existing = false;
        self.create_extras = CreateExtras::new(window, cx);
        self.open(Overlay::CreateLocal, window, cx);
        // Desktop focuses the name first.
        let name = self.create_extras.name.focus_handle(cx);
        window.focus(&name, cx);
    }

    /// Desktop's "Create a new repository" dialog (`app/src/ui/add-repository`): a name and
    /// the parent folder (Desktop's RepositoryPath), a description for the README, plus the
    /// port's initial branch and existing-folder option.
    pub(super) fn create_local_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        use crate::controls::{checkbox, field, hint};
        let option = |id: &'static str, label: &'static str, on: bool, flip: fn(&mut Self)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(checkbox(
                    id,
                    label,
                    if on { Toggled::True } else { Toggled::False },
                    true,
                    colors,
                    cx.listener(move |this, _, _, cx| {
                        flip(this);
                        cx.notify();
                    }),
                ))
                .child(gpui::Text::new_inaccessible(label.into()))
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                field("Name", colors)
                    .child(crate::controls::text_input(&self.create_extras.name, colors).aria_label("Name")),
            )
            .child(
                field("Local path", colors)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(crate::controls::text_input(&self.search, colors).aria_label("Local path")),
                            )
                            .child(crate::controls::button(
                                "create-choose-parent",
                                "Choose…",
                                true,
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    this.choose_create_parent(window, cx)
                                }),
                            )),
                    )
                    .child(
                        div()
                            .type_small()
                            .text_color(colors.muted)
                            .child(text!(match self.create_destination(cx) {
                            Ok(path) if self.create_in_existing => format!(
                                "The repository will be created in the existing folder {}. Its files stay in place.",
                                path.display()
                            ),
                            Ok(path) => {
                                format!("The repository will be created at {}.", path.display())
                            }
                            Err(message) => message.into(),
                        }))
                    ),
            )
            .child(
                field("Description", colors).child(
                    crate::controls::text_input(&self.create_extras.description, colors).aria_label("Description"),
                ),
            )
            .child(option(
                "create-in-existing",
                "Initialize an existing folder",
                self.create_in_existing,
                |this| this.create_in_existing = !this.create_in_existing,
            ))
            .child(
                field("Initial branch", colors)
                    .child(crate::controls::text_input(&self.local_optional, colors).aria_label("Initial branch")),
            )
            .child(option(
                "create-readme",
                "Initialize this repository with a README",
                self.create_readme,
                |this| this.create_readme = !this.create_readme,
            ))
            .child(
                field("Git ignore", colors).child(
                    crate::controls::text_area(&self.create_extras.ignore, colors).aria_label("Git ignore rules"),
                ),
            )
            .child(
                field("License (MIT)", colors)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div().flex_1().child(
                                    crate::controls::text_input(&self.create_extras.holder, colors)
                                        .aria_label("MIT copyright holder"),
                                ),
                            )
                            .child(
                                div().w(px(90.)).child(
                                    crate::controls::text_input(&self.create_extras.year, colors)
                                        .aria_label("MIT copyright year"),
                                ),
                            ),
                    )
                    .child(hint(
                        "Fill in the holder and year to add an MIT license; leave both empty for none.",
                        colors,
                    )),
            )
            .into_any_element()
    }

    /// Desktop's Choose… beside Local path: picks the parent folder.
    fn choose_create_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose the new repository's parent folder".into()),
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = result.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                if shell.overlay != Some(Overlay::CreateLocal) || shell.quitting {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            let path = path.to_string_lossy().into_owned();
                            shell
                                .search
                                .update(cx, |field, cx| field.set_value(path, window, cx));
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

    /// The folder the Create dialog's fields name.
    pub(super) fn create_destination(&self, cx: &App) -> Result<std::path::PathBuf, &'static str> {
        repository_destination(
            self.search.read(cx).value().trim(),
            self.create_extras.name.read(cx).value().trim(),
            self.create_in_existing,
        )
    }

    pub(super) fn create_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let access = &self.services.repositories;
        if self.activity().busy() || self.overlay != Some(Overlay::CreateLocal) {
            return;
        }
        let service = access.service.clone();
        let path = match self.create_destination(cx) {
            Ok(path) => path,
            Err(message) => {
                self.notice = Some(message.into());
                cx.notify();
                return;
            }
        };
        let holder = self.create_extras.holder.read(cx).value().trim().to_owned();
        let year = self.create_extras.year.read(cx).value().trim().to_owned();
        let license = if holder.is_empty() && year.is_empty() {
            None
        } else {
            let Ok(year) = year.parse::<u16>() else {
                self.dismiss(window, cx);
                self.notice = Some("Enter a four-digit copyright year for the MIT license.".into());
                cx.notify();
                return;
            };
            Some(desktop_core::LicenseTemplate::Mit { year, holder })
        };
        let request = desktop_core::CreateRepository {
            path,
            title: self.create_extras.name.read(cx).value().trim().to_owned(),
            branch: self.local_optional.read(cx).value().trim().into(),
            existing_folder: self.create_in_existing,
            readme: self.create_readme,
            description: self
                .create_extras
                .description
                .read(cx)
                .value()
                .trim()
                .to_owned(),
            ignore_rules: self.create_extras.ignore.read(cx).value().to_string(),
            license,
            initial_commit: !self.create_in_existing,
        };
        self.dismiss(window, cx);
        self.notice = Some("Creating local repository…".into());
        let worker =
            cx.background_spawn(
                async move { service.create_local(request, &CancelToken::default()) },
            );
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                match result {
                    Ok((registration, remaining)) => {
                        let id = registration.id;
                        shell.remember_registration(registration);
                        shell.load(id, window, cx);
                        shell.notice = Some(
                            remaining
                                .unwrap_or_else(|| "Created local repository.".into())
                                .into(),
                        );
                    }
                    Err(message) => shell.notify_error(message),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Desktop commits without a review step. The native review stays for amends, signed
    /// commits, questionable identities, commits that keep the index as it is, and when the
    /// "Review commits before committing" preference is on. A commit that takes `hidden`
    /// files, which the filter keeps out of sight, is confirmed unless that prompt is off.
    pub(super) fn commits_without_review(&self, action: &LocalAction, hidden: bool) -> bool {
        let LocalAction::Commit(intent) = action else {
            return false;
        };
        !matches!(self.settings.value(Key::ReviewCommits), Value::Toggle(true))
            && !(hidden && self.settings.value(Key::PromptFilteredCommit) == Value::Toggle(true))
            && !intent.amend
            && matches!(
                &intent.selection,
                CommitSelection::Working {
                    index: WorkingIndex::Clean,
                    ..
                }
            )
            && intent.attribution.as_ref().is_some_and(|review| {
                !review.sign && review.author.is_valid() && review.committer.is_valid()
            })
    }

    /// The commit button's label, worded as Desktop words it unless commits are reviewed.
    /// The commit button's label, and how many of its last bytes Desktop shows in bold (the
    /// branch in "Commit 2 files to **main**").
    pub(super) fn commit_button_label(&self, cx: &App) -> (String, usize) {
        let label = self.commit_button_text(cx);
        let strong = self
            .inspection()
            .and_then(|inspection| inspection.status.branch.as_deref())
            .filter(|branch| {
                (label.starts_with("Commit ") || label.starts_with("Committing "))
                    && label.ends_with(&format!(" to {branch}"))
            })
            .map_or(0, str::len);
        (label, strong)
    }

    fn commit_button_text(&self, cx: &App) -> String {
        let branch = self
            .inspection()
            .and_then(|inspection| inspection.status.branch.as_deref());
        let committing = self.running_work() == Some(&RunningWork::Committing);
        if !committing && matches!(self.settings.value(Key::ReviewCommits), Value::Toggle(true)) {
            return match (self.draft(cx).amend, branch) {
                (true, _) => "Review amend…".into(),
                (false, Some(branch)) => format!("Review commit to {branch}…"),
                (false, None) => "Review commit…".into(),
            };
        }
        if self.draft(cx).amend {
            return if committing {
                "Amending last commit…"
            } else {
                "Amend last commit"
            }
            .into();
        }
        if committing {
            return branch.map_or("Committing…".into(), |branch| {
                format!("Committing to {branch}")
            });
        }
        let files = self.inspection().map_or(0, |inspection| {
            inspection
                .status
                .changes
                .iter()
                .filter(|change| self.changes.includes(change))
                .count()
        });
        let files = match files {
            0 => String::new(),
            1 => "1 file ".into(),
            count => format!("{count} files "),
        };
        match branch {
            Some(branch) => format!("Commit {files}to {branch}"),
            None => "Commit".into(),
        }
    }

    /// Whether the commit form names this author. An amend keeps the commit's own author.
    pub(super) fn shows_author(
        &self,
        repository: RepositoryId,
        author: &desktop_core::IdentityPerson,
    ) -> bool {
        self.commit_author
            .as_ref()
            .is_some_and(|(id, person)| *id == repository && person.as_ref() == Some(author))
    }

    /// Reads who the next commit will be authored as, for the avatar beside the summary.
    pub(super) fn request_commit_author(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != Tab::Changes || self.commit_author_pending || self.activity().busy() {
            return;
        }
        let Some(id) = self.active else {
            return;
        };
        if self
            .commit_author
            .as_ref()
            .is_some_and(|(author, _)| *author == id)
            && !self.commit_author_stale
        {
            return;
        }
        let (Some(registration), Some(inspection)) =
            (self.registration(id).cloned(), self.inspection())
        else {
            return;
        };
        let access = &self.services.repositories;
        let expected = inspection.status.clone();
        let service = access.service.clone();
        self.commit_author_pending = true;
        self.commit_author_stale = false;
        let read = cx.background_spawn(async move {
            service.commit_attribution(&registration, &expected, false, &CancelToken::default())
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = read.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                shell.commit_author_pending = false;
                if shell.active == Some(id) {
                    shell.commit_author = Some((
                        id,
                        result
                            .ok()
                            .map(|review| review.author)
                            .filter(|person| person.is_valid()),
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn local_commit_available(&self) -> bool {
        self.inspection().is_some_and(|inspection| {
            inspection.operation.is_none()
                && inspection.status.branch.is_some()
                && !inspection.status.changes.iter().any(|change| {
                    change.kind == ChangeKind::Conflicted
                        || (change.kind != ChangeKind::Untracked && change.index != b'.')
                })
        })
    }

    /// The changes `included` accepts that the current filter hides.
    pub(super) fn hidden_changes(
        &self,
        included: impl Fn(&Change) -> bool,
        cx: &App,
    ) -> Vec<String> {
        let Some(inspection) = self.inspection() else {
            return Vec::new();
        };
        let changes = &inspection.status.changes;
        let filter = self.changes_filter.read(cx).value();
        let visible: std::collections::HashSet<usize> = self
            .changes
            .visible(changes, &filter)
            .rows
            .iter()
            .copied()
            .collect();
        changes
            .iter()
            .enumerate()
            .filter(|(row, change)| !visible.contains(row) && included(change))
            .map(|(_, change)| change.path.to_string())
            .collect()
    }

    /// Desktop's summary for a commit of one file, used while none is typed.
    pub(super) fn default_summary(&self) -> Option<String> {
        let tutorial = self
            .settings
            .github_tutorial
            .as_ref()
            .is_some_and(|tutorial| Some(tutorial.worktree) == self.active);
        if tutorial {
            return None;
        }
        let changes = &self.inspection()?.status.changes;
        let mut included = changes
            .iter()
            .filter(|change| self.changes.includes(change));
        let (Some(change), None) = (included.next(), included.next()) else {
            return None;
        };
        let either = |code| change.index == code || change.worktree == code;
        let verb = if change.kind == ChangeKind::Untracked {
            "Create"
        } else if either(b'D') {
            "Delete"
        } else if either(b'A') {
            "Create"
        } else {
            "Update"
        };
        let path = change.path.to_string();
        Some(format!(
            "{verb} {}",
            path.rsplit('/').next().unwrap_or(&path)
        ))
    }

    /// The summary a commit of the selected files gets.
    pub(super) fn effective_summary(&self, cx: &App) -> Option<String> {
        let typed = self.draft(cx).summary.read(cx).value();
        if typed.trim().is_empty() {
            self.default_summary()
        } else {
            Some(typed.to_string())
        }
    }

    pub(super) fn preview_local_commit(
        &mut self,
        scope: CommitScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inspection) = self.inspection() else {
            return;
        };
        if self.draft(cx).coauthors.read(cx).is_composing()
            || self.draft(cx).summary.read(cx).is_composing()
            || self.draft(cx).description.read(cx).is_composing()
        {
            return;
        }
        // The default names the selected file, which the staged commits may not hold.
        let summary = if scope == CommitScope::Working {
            self.effective_summary(cx)
        } else {
            let typed = self.draft(cx).summary.read(cx).value();
            (!typed.trim().is_empty()).then(|| typed.to_string())
        };
        let Some(summary) = summary else {
            return;
        };
        let body = self.draft(cx).description.read(cx).value().to_string();
        let authors = self.draft(cx).coauthors.read(cx).value().to_string();
        let mut coauthors = Vec::new();
        for entry in authors
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            let Some((name, email)) = entry
                .strip_suffix('>')
                .and_then(|entry| entry.rsplit_once('<'))
            else {
                self.notice =
                    Some("Use Name <email> for each coauthor, separated by commas.".into());
                cx.notify();
                return;
            };
            coauthors.push(Coauthor {
                name: name.trim().into(),
                email: email.trim().into(),
            });
        }
        let (selection, detail, hides) = if scope == CommitScope::Staged {
            let paths = inspection
                .status
                .changes
                .iter()
                .filter(|change| change.is_staged())
                .map(|change| match &change.original {
                    Some(original) => format!("{original} → {}", change.path),
                    None => change.path.to_string(),
                })
                .collect::<Vec<_>>();
            (
                CommitSelection::Staged { basis: None },
                format!(
                    "Commit all {} staged paths. Unstaged working edits stay in place.\n\n{}\n\n{}",
                    paths.len(),
                    summary.trim(),
                    paths.join("\n")
                ),
                false,
            )
        } else {
            let preserve = scope == CommitScope::PreserveStaged;
            let staged = inspection.status.staged_paths();
            let included = |change: &Change| {
                self.changes.includes(change)
                    && (!preserve || (!change.is_staged() && !staged.overlaps(&change.path)))
            };
            let partial: Vec<_> = self
                .active
                .and_then(|id| self.local_partials.get(&id))
                .into_iter()
                .flatten()
                .filter(|selection| match &selection.query {
                    DiffQuery::Worktree { change, .. } => {
                        included(change) && inspection.status.changes.contains(change)
                    }
                    _ => false,
                })
                .cloned()
                .collect();
            let whole: Vec<_> = inspection
                .status
                .changes
                .iter()
                .filter(|change| {
                    included(change)
                        && !partial
                            .iter()
                            .any(|selection| selection.query.change() == Some(*change))
                })
                .cloned()
                .collect();
            let hidden = self.hidden_changes(included, cx);
            let verb = if self.draft(cx).amend {
                "Amend the current local commit"
            } else {
                "Create a local commit"
            };
            let mut detail = format!(
                "{verb} with {} whole paths and {} selected lines.\n\n{}",
                whole.len(),
                partial
                    .iter()
                    .map(|selection| selection.lines.len())
                    .sum::<usize>(),
                summary.trim()
            );
            if !hidden.is_empty() {
                const LISTED: usize = 20;
                detail.push_str(&format!(
                    "\n\nYou have a filter applied. These hidden changes will also be committed:\n\n{}",
                    hidden[..hidden.len().min(LISTED)].join("\n")
                ));
                if hidden.len() > LISTED {
                    detail.push_str(&format!("\nand {} more", hidden.len() - LISTED));
                }
            }
            if preserve {
                let paths = whole
                    .iter()
                    .map(|change| &change.path)
                    .chain(partial.iter().map(|selection| selection.query.path()))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>();
                detail.push_str(&format!(
                    "\n\nExisting staged changes will stay staged.\n\n{}",
                    paths.join("\n")
                ));
            }
            (
                CommitSelection::Working {
                    whole,
                    partial,
                    basis: None,
                    index: if preserve {
                        WorkingIndex::Preserve(None)
                    } else {
                        WorkingIndex::Clean
                    },
                },
                detail,
                !hidden.is_empty(),
            )
        };
        let intent = CommitIntent {
            attribution: None,
            summary,
            body,
            coauthors,
            sign_off: self.draft(cx).sign_off,
            amend: scope == CommitScope::Working && self.draft(cx).amend,
            allow_empty: scope == CommitScope::Working && self.draft(cx).allow_empty,
            selection,
        };
        self.confirm_change(LocalAction::Commit(intent), detail, hides, window, cx);
    }

    pub(super) fn confirm_local(
        &mut self,
        action: LocalAction,
        detail: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_change(action, detail, false, window, cx);
    }

    /// `hides`: the action takes files that the current filter hides.
    fn confirm_change(
        &mut self,
        action: LocalAction,
        detail: String,
        hides: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activity().busy() {
            return;
        }
        let Some(inspection) = self.inspection() else {
            return;
        };
        if let Some(operation) = &inspection.operation
            && !matches!(
                action,
                LocalAction::ClearRecovery(_)
                    | LocalAction::RollbackAssisted(_)
                    | LocalAction::ReleaseRecoveryLock(_)
                    | LocalAction::AcknowledgeOperation(_)
                    | LocalAction::ResumeRecursivePull(_)
                    | LocalAction::DismissRecursivePull(_)
            )
        {
            self.notice = Some(
                format!(
                    "Finish {} in Changes before starting another Git action.",
                    operation.kind.label().to_lowercase()
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let request = LocalRequest {
            expected: inspection.status.clone(),
            action,
        };
        if matches!(
            request.action,
            LocalAction::Commit(_)
                | LocalAction::DiscardFiles { .. }
                | LocalAction::StashFiles { .. }
        ) {
            let access = &self.services.repositories;
            let service = access.service.clone();
            self.notice = Some("Checking selected files…".into());
            let worker = cx.background_spawn(async move {
                let mut request = request;
                let token = CancelToken::default();
                let capture = |paths: &[Change]| {
                    service.capture_commit(&registration, &request.expected, paths, &token)
                };
                let result = match &mut request.action {
                    LocalAction::Commit(intent) => match &mut intent.selection {
                        CommitSelection::Working {
                            whole,
                            basis,
                            index,
                            ..
                        } => capture(whole).and_then(|snapshot| {
                            *basis = Some(snapshot);
                            if let WorkingIndex::Preserve(index_basis) = index {
                                *index_basis = Some(service.capture_index(
                                    &registration,
                                    &request.expected,
                                    &token,
                                )?);
                            }
                            Ok(())
                        }),
                        CommitSelection::Staged { basis } => service
                            .capture_index(&registration, &request.expected, &token)
                            .map(|snapshot| *basis = Some(snapshot)),
                    }
                    .and_then(|()| {
                        service
                            .commit_attribution(
                                &registration,
                                &request.expected,
                                intent.amend,
                                &token,
                            )
                            .map(|review| intent.attribution = Some(review))
                    }),
                    LocalAction::DiscardFiles {
                        paths,
                        basis,
                        index,
                        ..
                    } => capture(paths).and_then(|snapshot| {
                        *basis = Some(snapshot);
                        service
                            .capture_index(&registration, &request.expected, &token)
                            .map(|snapshot| *index = Some(snapshot))
                    }),
                    LocalAction::StashFiles { paths, basis } => {
                        capture(paths).map(|snapshot| *basis = Some(snapshot))
                    }
                    _ => unreachable!(),
                };
                (registration, result.map(|()| request))
            });
            self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
                let (registration, result) = worker.await;
                let _ = weak.update_in(cx, |shell, window, cx| {
                    shell.local_task.take();
                    match result {
                        Ok(request) => {
                            let mut detail = detail;
                            if let LocalAction::Commit(intent) = &request.action
                                && let Some(review) = &intent.attribution
                            {
                                let mode = match review.identity {
                                    desktop_core::CommitIdentity::Git => "Git configuration",
                                    desktop_core::CommitIdentity::Managed(_) => "Managed identity",
                                    desktop_core::CommitIdentity::AssignedGitHub { .. } => "Assigned GitHub account",
                                };
                                detail.push_str(&format!("\n\n{mode}\nAuthor  {} <{}>\nCommitter  {} <{}>",
                                    review.author.name, review.author.email, review.committer.name, review.committer.email));
                                if review.sign {
                                    detail.push_str("\nGit will sign this commit with the configured signer.");
                                }
                                if [&review.author, &review.committer].iter().any(|person| !person.is_valid()) {
                                    detail.push_str("\nCheck the author and committer email addresses before proceeding.");
                                }
                            }
                            shell.notice = None;
                            // The form promised an author. Another one needs a look first.
                            let mut promised = true;
                            if let LocalAction::Commit(intent) = &request.action
                                && !intent.amend
                                && let Some(review) = &intent.attribution
                            {
                                promised = shell.shows_author(registration.id, &review.author);
                                if !promised {
                                    if shell.commit_author.as_ref().is_some_and(|(_, person)| person.is_some()) {
                                        detail.push_str("\n\nThe author changed since the form showed it. Check it before committing.");
                                    }
                                    shell.commit_author = Some((
                                        registration.id,
                                        Some(review.author.clone()).filter(|person| person.is_valid()),
                                    ));
                                }
                            }
                            if promised && shell.commits_without_review(&request.action, hides) {
                                shell.execute_local_request(registration, request, window, cx);
                            } else {
                                shell.show_local_confirmation(
                                    registration,
                                    request,
                                    detail,
                                    window,
                                    cx,
                                );
                            }
                        }
                        Err(message) => {
                            shell.notify_error(message);
                            shell.refresh(window, cx);
                        }
                    }
                    cx.notify();
                });
            }));
            cx.notify();
            return;
        }
        self.show_local_confirmation(registration, request, detail, window, cx);
    }

    pub(super) fn preview_discard_files(
        &mut self,
        source: DiscardSource,
        all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inspection) = self.inspection() else {
            return;
        };
        let paths = if all {
            inspection.status.changes.clone()
        } else {
            self.selected_visible_changes(cx)
        };
        if paths.is_empty() {
            return;
        }
        if let Some(unsupported) = paths.iter().find(|change| !source.supports(change)) {
            self.notice = Some(
                format!(
                    "{} requires separate handling. No files were discarded.",
                    unsupported.path
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let listed = paths
            .iter()
            .map(|change| match &change.original {
                Some(original) if source == DiscardSource::Head && change.index == b'R' => {
                    format!("{} → {original}", change.path)
                }
                _ => change.path.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let scope = match source {
            DiscardSource::Index => {
                "Discard unstaged changes. Tracked files are restored from the index and staged content stays staged."
            }
            DiscardSource::Head => {
                "Discard staged and working changes to the selected paths. The selected paths are restored to HEAD. A staged rename restores its original path only if that path is vacant. The current staged tree is saved under a local recovery ref."
            }
        };
        let detail = if all {
            format!(
                "Discard all {} changed paths, including paths hidden by filters. Ignored files are left in place.\n\n{scope}",
                paths.len()
            )
        } else {
            scope.into()
        };
        let detail = format!(
            "{detail}\n\nRegular files go to the Recycle Bin and have recovery copies in Git metadata. Symbolic links are moved to Git metadata without following their targets.\n\n{listed}"
        );
        self.confirm_local(
            LocalAction::DiscardFiles {
                paths,
                basis: None,
                index: None,
                source,
            },
            detail,
            window,
            cx,
        );
    }

    pub(super) fn show_local_confirmation(
        &mut self,
        registration: Registration,
        request: LocalRequest,
        detail: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(Overlay::ConfirmLocal, window, cx);
        self.dialog.local_confirmation = Some((registration, request, detail));
        cx.notify();
    }

    pub(super) fn local_confirmation_view(&self) -> gpui::AnyElement {
        div()
            .when_some(
                self.dialog.local_confirmation.as_ref(),
                |panel, (_, _, detail)| panel.child(text!(detail.clone())),
            )
            .into_any_element()
    }

    pub(super) fn execute_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((registration, request, _)) = self.dialog.local_confirmation.take() else {
            return;
        };
        self.execute_local_request(registration, request, window, cx);
    }

    pub(super) fn execute_local_request(
        &mut self,
        registration: Registration,
        request: LocalRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let access = &self.services.repositories;
        let service = access.service.clone();
        let github = self.services.github.clone();
        let tutorial = self
            .settings
            .github_tutorial
            .as_ref()
            .filter(|state| state.worktree == registration.id && state.completed_pull.is_none())
            .cloned();
        let tutorial_identity = self.dialog.tutorial_identity_review.take().filter(|(id, email)| {
            *id == registration.id && matches!(&request.action, LocalAction::SetCommitIdentity(desktop_core::CommitIdentity::AssignedGitHub { person, .. }) if &person.email == email)
        });
        let commit = matches!(request.action, LocalAction::Commit(_));
        let assisted = match &request.action {
            LocalAction::ApplyAssisted(batch) => Some(
                batch
                    .selection
                    .iter()
                    .map(|entry| entry.change.path.clone())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        };
        let operation = match &request.action {
            LocalAction::Synchronize(review) => Some(review.kind),
            LocalAction::ChangeRemoteRef(_) => Some(desktop_core::SyncKind::Push),
            LocalAction::CheckoutPullRequest(_) => Some(desktop_core::SyncKind::Fetch),
            _ => None,
        };
        let can_publish = commit || assisted.is_some();
        let cancel = if operation.is_some() {
            CancelToken::tracking_transfer()
        } else if can_publish {
            CancelToken::tracking_background_transfer()
        } else {
            CancelToken::default()
        };
        // Work started without a dialog of its own leaves the focus, and any other dialog, alone.
        if operation.is_none() || self.overlay == Some(Overlay::ConfirmLocal) {
            self.dismiss(window, cx);
        }
        self.assisted_apply_cancel = assisted.as_ref().map(|_| cancel.clone());
        self.sync_operation = operation.map(|kind| (kind, cancel.clone()));
        self.running = match &request.action {
            LocalAction::Commit(_) => Some(RunningWork::Committing),
            LocalAction::SwitchBranch { branch, .. } | LocalAction::StashAndSwitch(branch) => {
                Some(RunningWork::SwitchingTo(
                    branch
                        .name
                        .strip_prefix("refs/heads/")
                        .unwrap_or(&branch.name)
                        .to_owned(),
                ))
            }
            LocalAction::Replay(review) if review.kind == desktop_core::ReplayKind::Revert => {
                Some(RunningWork::Reverting)
            }
            _ => None,
        };
        self.commit_publication = can_publish.then(|| cancel.clone());
        if operation.is_some() || can_publish {
            self.watch_transfer(cancel.clone(), window, cx);
        }
        self.notice = Some(
            match operation {
                Some(desktop_core::SyncKind::Fetch) => "Fetching remote branches…",
                Some(desktop_core::SyncKind::FetchPrune) => {
                    "Fetching and pruning remote-tracking branches…"
                }
                Some(desktop_core::SyncKind::Pull) => "Pulling the upstream commits…",
                Some(desktop_core::SyncKind::Push | desktop_core::SyncKind::PushTo) => {
                    "Pushing the local commits…"
                }
                Some(desktop_core::SyncKind::ForcePush) => {
                    "Publishing the reviewed history with a lease…"
                }
                None => match &request.action {
                    LocalAction::ApplyAssisted(_) => "Applying the reviewed commits…",
                    LocalAction::ApplyConflictSuggestions(_) => {
                        "Applying the reviewed conflict suggestion…"
                    }
                    LocalAction::Merge(_) => "Merging the reviewed branch…",
                    LocalAction::Rebase { .. } => "Rebasing the reviewed commits…",
                    LocalAction::EditHistory { .. } => "Rewriting the reviewed commits…",
                    LocalAction::CherryPickTo { .. } => "Cherry-picking onto the reviewed branch…",
                    LocalAction::Replay(review) => match review.kind {
                        desktop_core::ReplayKind::CherryPick => {
                            "Cherry-picking the reviewed commits…"
                        }
                        desktop_core::ReplayKind::Revert => "Reverting the reviewed commit…",
                        desktop_core::ReplayKind::Rebase => "Rebasing the reviewed commits…",
                    },
                    LocalAction::ResumeOperation(review) => match review.step {
                        desktop_core::OperationStep::Stage(_) => "Staging the reviewed resolution…",
                        desktop_core::OperationStep::Continue => "Continuing the Git operation…",
                        desktop_core::OperationStep::Skip => "Skipping the reviewed commit…",
                        desktop_core::OperationStep::Abort => "Aborting the Git operation…",
                    },
                    _ => "Running local Git action…",
                },
            }
            .into(),
        );
        let interaction = cancel.clone();
        let repository = registration.id;
        let worker = cx.background_spawn(async move {
            if tutorial.is_some() && matches!(request.action, LocalAction::ChangeRemoteRef(_)) {
                return LocalOutcome::Refused(
                    "Practice publishing is limited to its reviewed branches.".into(),
                );
            }
            if let (Some(tutorial), LocalAction::Synchronize(review)) = (&tutorial, &request.action)
                && review.kind.is_push()
            {
                let Some(github) = &github else {
                    return LocalOutcome::Refused(
                        "GitHub is unavailable for this practice push.".into(),
                    );
                };
                if review.kind == desktop_core::SyncKind::ForcePush
                    || tutorial.address.as_deref() != Some(review.peer.display().as_ref())
                    || !request.expected.branch.as_ref().is_some_and(|branch| {
                        review
                            .branch
                            .as_ref()
                            .is_some_and(|route| route.remote_ref == format!("refs/heads/{branch}"))
                    })
                {
                    return LocalOutcome::Refused(
                        "The tutorial publishes only to the reviewed private origin.".into(),
                    );
                }
                match super::tutorial::practice_push_token(
                    service.as_ref(),
                    github.as_ref(),
                    &registration,
                    tutorial,
                    &review.remote,
                    &request.expected,
                    &cancel,
                ) {
                    Ok(token) => return service.mutate_local(&registration, request, &token),
                    Err(error) => return LocalOutcome::Refused(error),
                }
            }
            if let LocalAction::CheckoutPullRequest(review) = &request.action {
                let Some(github) = github else {
                    return LocalOutcome::Refused("GitHub is unavailable.".into());
                };
                match github.read_pull(
                    &review.remote.repository,
                    review.number,
                    review.account.as_ref(),
                    &cancel,
                ) {
                    Ok(pull)
                        if pull.open
                            && pull.head.repository_id.is_some()
                            && pull.head.tip == review.tip => {}
                    Ok(_) => return LocalOutcome::Refused(
                        "The pull request closed or its head changed. Refresh before checking out."
                            .into(),
                    ),
                    Err(message) => return LocalOutcome::Refused(message),
                }
            }
            service.mutate_local(&registration, request, &cancel)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                // Any local action may change the identity; read the author again.
                shell.commit_author = None;
                shell.assisted_apply_cancel.take();
                shell.sync_operation.take();
                shell.running.take();
                shell.commit_publication.take();
                shell.transfer_watch.take();
                shell.finish_credential_prompt(window, cx);
                let succeeded = matches!(
                    result,
                    LocalOutcome::Applied(_) | LocalOutcome::Undone { .. }
                );
                shell.notice = Some(
                    match result {
                        LocalOutcome::Applied(message) => {
                            if let Some((id, email)) = tutorial_identity
                                && let Some(state) = &mut shell.settings.github_tutorial
                                && state.worktree == id
                            {
                                state.commit_email = Some(email);
                                shell.queue_save(window, cx);
                            }
                            if commit {
                                let fresh = CommitDraft::new(window, cx);
                                shell.replace_draft(fresh, cx);
                                if let Some(id) = shell.active {
                                    shell.local_partials.remove(&id);
                                }
                            }
                            if let Some(paths) = assisted
                                && let Some(partials) = shell.local_partials.get_mut(&repository)
                            {
                                partials.retain(|entry| {
                                    !paths.iter().any(|path| path == entry.query.path())
                                });
                            }
                            message
                        }
                        LocalOutcome::Undone {
                            message,
                            summary,
                            body,
                            coauthors,
                        } => {
                            let fresh = CommitDraft::new(window, cx);
                            shell.replace_draft(fresh, cx);
                            shell
                                .draft(cx)
                                .summary
                                .clone()
                                .update(cx, |input, cx| input.set_value(summary, window, cx));
                            shell
                                .draft(cx)
                                .description
                                .clone()
                                .update(cx, |input, cx| input.set_value(body, window, cx));
                            shell.draft(cx).coauthors.clone().update(cx, |input, cx| {
                                input.set_value(coauthors.join(", "), window, cx)
                            });
                            message
                        }
                        LocalOutcome::PushRejected { policy, committed } => {
                            let message = policy.kind.message();
                            shell.remember_push_rejection(repository, policy);
                            if let Some(local) = committed {
                                if let Some(paths) = &assisted {
                                    if let Some(partials) =
                                        shell.local_partials.get_mut(&repository)
                                    {
                                        partials.retain(|entry| {
                                            !paths.iter().any(|path| path == entry.query.path())
                                        });
                                    }
                                } else if commit {
                                    let fresh = CommitDraft::new(window, cx);
                                    shell.replace_draft(fresh, cx);
                                    shell.local_partials.remove(&repository);
                                }
                                format!("{local} {message}")
                            } else {
                                message.into()
                            }
                        }
                        LocalOutcome::Refused(message) | LocalOutcome::Inspect(message) => message,
                        LocalOutcome::ReviewPullRebase(selected) => {
                            if shell.active == Some(repository) && !shell.quitting {
                                let order = (1..=selected.review.commits.len())
                                    .map(|number| number.to_string())
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                shell.open_history_destination(
                                    super::operations::HistoryDestination::PullRebase {
                                        repository,
                                        selected,
                                    },
                                    window,
                                    cx,
                                );
                                shell
                                    .search
                                    .update(cx, |input, cx| input.set_value(order, window, cx));
                            }
                            shell.refresh_pending = false;
                            shell.refresh(window, cx);
                            return;
                        }
                    }
                    .into(),
                );
                if let Some(detail) = interaction
                    .credentials()
                    .and_then(|interaction| interaction.take_notice())
                {
                    let result = shell.notice.take().unwrap_or_default();
                    shell.notice = Some(format!("{result} {detail}").into());
                }
                shell.success_notice = succeeded.then(|| shell.notice.clone()).flatten();
                shell.refresh_pending = false;
                shell.refresh(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn open_local_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.local_optional
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.open(Overlay::LocalTools, window, cx);
    }

    pub(super) fn start_recovery_branch(
        &mut self,
        tip: &ObjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_local_tools(window, cx);
        self.local_optional.update(cx, |input, cx| {
            input.set_value(tip.as_str().to_owned(), window, cx)
        });
    }

    pub(super) fn open_tools_at_commit(
        &mut self,
        id: &ObjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_local_tools(window, cx);
        self.local_optional.update(cx, |field, cx| {
            field.set_value(id.as_str().to_owned(), window, cx)
        });
    }

    pub(super) fn preview_switch(
        &mut self,
        branch: desktop_core::Reference,
        carry_changes: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = branch
            .name
            .strip_prefix("refs/heads/")
            .unwrap_or(&branch.name);
        let detail = if carry_changes {
            format!("Switch to {name} and carry working changes if Git can keep them.")
        } else {
            format!("Switch to {name} with a clean working tree.")
        };
        self.confirm_local(
            LocalAction::SwitchBranch {
                branch,
                carry_changes,
            },
            detail,
            window,
            cx,
        );
    }

    pub(super) fn preview_stash_switch(
        &mut self,
        branch: desktop_core::Reference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = branch
            .name
            .strip_prefix("refs/heads/")
            .unwrap_or(&branch.name);
        let detail = format!(
            "Stash tracked changes and untracked files, then switch to {name}. The stash will stay available even if the switch fails."
        );
        self.confirm_local(LocalAction::StashAndSwitch(branch), detail, window, cx);
    }

    pub(super) fn preview_undo_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(head) = self
            .inspection()
            .and_then(|inspection| inspection.status.head.as_ref())
        {
            let detail = format!(
                "Undo commit {} and restore its message to the draft. Working files will stay in place. The current draft will be replaced on success.",
                head.short()
            );
            self.confirm_local(LocalAction::UndoCommit, detail, window, cx);
        }
    }

    /// Desktop's file checkbox: including or excluding a path takes every line of it, and
    /// a diff showing that path follows.
    pub(super) fn set_change_inclusion(
        &mut self,
        key: desktop_core::ChangeKey,
        include: bool,
        cx: &mut Context<Self>,
    ) {
        self.changes.include(key.clone(), include);
        self.forget_partial(&key);
        if self.review_query(cx).is_some_and(
            |query| matches!(query, DiffQuery::Worktree { change, .. } if change.key() == key),
        ) {
            self.seed_review_inclusion(cx);
        }
    }

    /// Lines chosen for a change that is gone go with it. When the change is another one now,
    /// or the branch moved, the lines mean nothing any more: the file stays out of the commit
    /// until they are chosen again.
    pub(super) fn reconcile_partials(
        &mut self,
        repository: RepositoryId,
        status: &desktop_core::Status,
    ) {
        let Some(partials) = self.local_partials.get_mut(&repository) else {
            return;
        };
        let mut outdated = Vec::new();
        partials.retain(|partial| {
            let DiffQuery::Worktree { head, change, .. } = &partial.query else {
                return false;
            };
            if status.changes.contains(change) && *head == status.head {
                return true;
            }
            let key = change.key();
            if status.changes.iter().any(|change| change.key() == key) {
                outdated.push(key);
            }
            false
        });
        if partials.is_empty() {
            self.local_partials.remove(&repository);
        }
        if let Some(first) = outdated.first() {
            self.notice = Some(
                if outdated.len() == 1 {
                    format!(
                        "{} changed after you chose lines of it, so it is not included. Choose its lines again.",
                        first.path
                    )
                } else {
                    format!(
                        "{} files changed after you chose lines of them, so they are not included. Choose their lines again.",
                        outdated.len()
                    )
                }
                .into(),
            );
        }
        for key in outdated {
            self.changes.include(key, false);
        }
    }

    fn forget_partial(&mut self, key: &desktop_core::ChangeKey) {
        if let Some(id) = self.active
            && let Some(partials) = self.local_partials.get_mut(&id)
        {
            partials.retain(|prior| {
                prior
                    .query
                    .change()
                    .is_none_or(|change| change.key() != *key)
            });
            if partials.is_empty() {
                self.local_partials.remove(&id);
            }
        }
    }

    /// The diff's line inclusion as Desktop shows it: the file's chosen lines, every
    /// changed line of an included file, or none.
    pub(super) fn seed_review_inclusion(&mut self, cx: &mut Context<Self>) {
        let (query, review) = {
            let diff = &self.diff.read(cx).state;
            (diff.query.clone(), diff.selectable())
        };
        let Some(DiffQuery::Worktree { change, .. }) = query else {
            return;
        };
        let Some(review) = review else {
            return;
        };
        let mut notice = None;
        let partial = self
            .active
            .and_then(|id| self.local_partials.get(&id))
            .and_then(|partials| {
                partials.iter().find(|partial| {
                    partial
                        .query
                        .change()
                        .is_some_and(|chosen| chosen.key() == change.key())
                })
            })
            .map(|partial| {
                (partial.reviewed_patch == review.document.raw()).then(|| partial.lines.clone())
            });
        let included = match partial {
            Some(Some(lines)) => lines,
            Some(None) => {
                // The file changed since its lines were chosen. Taking the whole file instead
                // would commit lines nobody chose.
                self.forget_partial(&change.key());
                self.changes.include(change.key(), false);
                notice = Some(
                    "This file changed after you chose lines of it. Choose them again to include it.",
                );
                std::collections::BTreeSet::new()
            }
            None if self.changes.includes(&change) => review.document.changed_lines().collect(),
            None => Default::default(),
        };
        self.diff.update(cx, |diff, cx| {
            diff.state.include(included);
            if notice.is_some() {
                diff.state.notice = notice;
            }
            cx.notify();
        });
    }

    /// Desktop commits what the diff gutter shows: a file with every line included is
    /// included whole, one with none is excluded, and any other keeps its chosen lines.
    pub(super) fn sync_review_inclusion(&mut self, cx: &mut Context<Self>) {
        let (query, review, included, selection) = {
            let diff = &self.diff.read(cx).state;
            (
                diff.query.clone(),
                diff.selectable(),
                diff.included().clone(),
                diff.partial_selection(),
            )
        };
        let Some(DiffQuery::Worktree { change, .. }) = query else {
            return;
        };
        let Some(review) = review else {
            return;
        };
        self.forget_partial(&change.key());
        let included = &included;
        self.changes.include(change.key(), !included.is_empty());
        if !included.is_empty()
            && review
                .document
                .changed_lines()
                .any(|line| !included.contains(&line))
            && let (Some(id), Some(selection)) = (self.active, selection)
        {
            self.local_partials.entry(id).or_default().push(selection);
        }
    }

    /// Whether only some lines of the path go into the next commit.
    pub(super) fn has_partial(&self, key: &desktop_core::ChangeKey) -> bool {
        self.active
            .and_then(|id| self.local_partials.get(&id))
            .is_some_and(|partials| {
                partials.iter().any(|partial| {
                    partial
                        .query
                        .change()
                        .is_some_and(|change| change.key() == *key)
                })
            })
    }

    pub(super) fn confirm_discard_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.diff.read(cx).state.partial_selection();
        if let Some(selection) = selection {
            let detail = format!(
                "Discard {} selected changed lines from {}. A copy of the original file will be kept in the repository's Git metadata.",
                selection.lines.len(),
                selection.query.path()
            );
            self.confirm_local(LocalAction::DiscardLines(selection), detail, window, cx);
        }
    }

    pub(super) fn local_tools(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let enabled = self
            .inspection()
            .is_some_and(|inspection| inspection.operation.is_none());
        let groups = [
            (
                "Branches",
                &[
                    ("new-branch", "Create branch", Tool::CreateBranch),
                    ("switch-branch", "Switch to branch", Tool::SwitchBranch),
                    (
                        "carry-switch",
                        "Switch and carry changes",
                        Tool::CarryToBranch,
                    ),
                    ("rename-branch", "Rename current branch", Tool::RenameBranch),
                    ("delete-branch", "Delete merged branch", Tool::DeleteBranch),
                ][..],
            ),
            (
                "Commits and tags",
                &[
                    ("detach-at", "Detach at commit", Tool::Detach),
                    ("new-tag", "Create local tag", Tool::Tag),
                    ("undo-local", "Undo latest local commit", Tool::Undo),
                    ("apply-stash", "Apply stash by ID", Tool::ApplyStash),
                ][..],
            ),
            (
                "Identity and tools",
                &[
                    ("local-identity", "Save local Git identity", Tool::Identity),
                    ("open-local-editor", "Open with custom editor", Tool::Editor),
                    (
                        "open-custom-terminal",
                        "Open with custom terminal",
                        Tool::Terminal,
                    ),
                ][..],
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(crate::controls::field("Name or object ID", colors).child(
                crate::controls::text_input(&self.search, colors).aria_label("Name or object ID"),
            ))
            .child(crate::controls::field("Starting point or email", colors).child(
                crate::controls::text_input(&self.local_optional, colors)
                    .aria_label("Optional starting commit or identity email"),
            ))
            .child(crate::controls::hint(
                "Use a branch or tag name, or a full commit or stash ID. For identity, enter the name and email in the two fields. For an external tool, enter its absolute executable path in the first field.",
                colors,
            ))
            .children(groups.into_iter().map(|(heading, tools)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(crate::controls::section_heading(heading, colors))
                    .child(div().flex().flex_wrap().gap_2().children(tools.iter().map(
                        |&(id, label, tool)| {
                            button(
                                id,
                                label,
                                enabled,
                                colors,
                                cx.listener(move |this, _, window, cx| {
                                    this.choose_local(tool, window, cx)
                                }),
                            )
                        },
                    )))
            }))
            .into_any_element()
    }

    pub(super) fn stash_list_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let enabled = self.inspection().is_some_and(|inspection| {
            inspection.operation.is_none()
                && inspection.status.head.is_some()
                && !inspection.status.changes.is_empty()
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(crate::controls::section_heading("Stash changes", colors))
            .child(
                div().flex().flex_wrap().gap_2().children(
                    [
                        ("stash-all", "Stash tracked and new files", Tool::Stash),
                        ("stash-tracked", "Stash tracked files", Tool::StashTracked),
                    ]
                    .map(|(id, label, tool)| {
                        button(
                            id,
                            label,
                            enabled,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.choose_local(tool, window, cx)
                            }),
                        )
                    }),
                ),
            )
            .when_some(self.inspection(), |panel, inspection| {
                let desktop_count = inspection
                    .stashes
                    .iter()
                    .filter(|entry| entry.desktop_marker.is_some())
                    .count();
                let rows = inspection
                    .stashes
                    .iter()
                    .take(20)
                    .enumerate()
                    .map(|(index, entry)| {
                        let id = entry.id.clone();
                        let description: String = entry.description.chars().take(120).collect();
                        let origin = entry
                            .native_origin
                            .as_ref()
                            .or(entry.desktop_marker.as_ref());
                        let label = origin.map_or(description.clone(), |branch| {
                            format!("{branch} · {description}")
                        });
                        let short = id.short().to_string();
                        crate::controls::list_row(
                            ("local-stash", index),
                            format!("Inspect {short} · {label}…"),
                            false,
                            true,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.open_stash_files(id.clone(), window, cx);
                            }),
                        )
                        .border_b_1()
                        .border_color(colors.border)
                        .child(crate::controls::octicon(
                            crate::controls::Octicon::ARCHIVE,
                            colors.muted,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .child(gpui::Text::new_inaccessible(description.into())),
                                )
                                .when_some(origin.cloned(), |column, branch| {
                                    column.child(crate::controls::hint(
                                        format!("On {branch}"),
                                        colors,
                                    ))
                                }),
                        )
                        .child(crate::controls::hint(short, colors).flex_none())
                    });
                panel
                    .child(crate::controls::section_heading("Stashes", colors))
                    .child(crate::controls::hint(
                        format!(
                            "{} stashes · {desktop_count} with a GitHub Desktop marker",
                            inspection.stashes.len()
                        ),
                        colors,
                    ))
                    .when(!inspection.stashes.is_empty(), |panel| {
                        panel.child(
                            crate::controls::list_box("stash-list", "Stashes", colors)
                                .children(rows),
                        )
                    })
            })
            .into_any_element()
    }

    fn open_stash_files(&mut self, stash: ObjectId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = access.service.clone();
        let repository = registration.id;
        self.dialog.stash_listing = Some(StashListing {
            id: stash.clone(),
            files: None,
        });
        self.open(Overlay::StashFiles, window, cx);
        let worker = cx.background_spawn(async move {
            let files = service.stash_files(&registration, &stash, &CancelToken::default());
            (stash, files)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let (stash, files) = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if shell.active == Some(repository)
                    && shell.overlay == Some(Overlay::StashFiles)
                    && let Some(listing) = shell
                        .dialog
                        .stash_listing
                        .as_mut()
                        .filter(|listing| listing.id == stash)
                {
                    listing.files = Some(files.map_err(String::from));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn stash_files_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        use desktop_core::StashPart;
        let Some(listing) = &self.dialog.stash_listing else {
            return div().into_any_element();
        };
        let stash = listing.id.clone();
        let drop_candidate = listing.id.clone();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(crate::controls::section_heading("Stashed changes", colors))
            .child(crate::controls::hint(
                format!("Stash {}", stash.short()),
                colors,
            ));
        match &listing.files {
            None => {
                panel = panel.child(crate::controls::loading(
                    "stash-loading",
                    "Loading stashed files…",
                    colors,
                ))
            }
            Some(Err(error)) => {
                panel = panel.child(status("stash-files-error", error.clone(), true, colors))
            }
            Some(Ok(files)) => {
                let enabled = self
                    .inspection()
                    .is_some_and(|inspection| inspection.operation.is_none());
                panel = panel.child(crate::controls::primary_button("apply-inspected-stash", "Apply stash…", enabled, colors,
                    cx.listener(move |this, _, window, cx| this.confirm_local(LocalAction::ApplyStash(stash.clone()),
                        format!("Apply stash {} to a clean working tree. The source entry will be retained.", stash.short()), window, cx))));
                let unambiguous_native = self.inspection().is_some_and(|inspection| {
                    let mut occurrences = inspection
                        .stashes
                        .iter()
                        .filter(|entry| entry.id == drop_candidate);
                    occurrences
                        .next()
                        .is_some_and(|entry| entry.native_origin.is_some())
                        && occurrences.next().is_none()
                });
                panel = panel.when(unambiguous_native, |panel| panel.child(crate::controls::danger_button(
                    "drop-native-stash", "Drop native stash…", enabled, colors,
                    cx.listener(move |this, _, window, cx| this.confirm_local(
                        LocalAction::DropStash(drop_candidate.clone()),
                        format!("Remove stash {} from the stash list. The object will stay reachable through a local recovery ref.", drop_candidate.short()),
                        window, cx,
                    )),
                )));
                for (part, label) in [
                    (StashPart::Staged, "Staged"),
                    (StashPart::Working, "Working tree"),
                    (StashPart::Untracked, "Untracked"),
                ] {
                    let entries: Vec<_> = files
                        .iter()
                        .enumerate()
                        .filter(|(_, file)| file.part == part)
                        .collect();
                    if entries.is_empty() {
                        continue;
                    }
                    panel = panel
                        .child(crate::controls::hint(
                            format!("{label} · {} files", entries.len()),
                            colors,
                        ))
                        .child(
                            crate::controls::list_box(
                                ("stash-file-list", part as usize),
                                "Stashed files",
                                colors,
                            )
                            .children(
                                entries.into_iter().take(250).map(|(index, file)| {
                                    let query = file.diff.clone();
                                    let path = file.change.path.to_string();
                                    crate::controls::list_row(
                                        ("stash-file", index),
                                        format!(
                                            "{} · {}",
                                            file.change.description(),
                                            file.change.path
                                        ),
                                        false,
                                        true,
                                        colors,
                                        cx.listener(move |this, _, window, cx| {
                                            this.dismiss(window, cx);
                                            this.tab = Tab::History;
                                            this.open_review(query.clone(), window, cx);
                                        }),
                                    )
                                    .min_h(px(29.))
                                    .child(crate::controls::path_label(&path, colors).flex_1())
                                    .child(
                                        crate::controls::change_status_icon(&file.change, colors),
                                    )
                                }),
                            ),
                        );
                }
            }
        }
        panel.into_any_element()
    }

    /// Desktop's Ignore commands: adds rules for `paths` to the root `.gitignore`.
    pub(super) fn ignore_changes(
        &mut self,
        paths: Vec<desktop_core::GitPath>,
        scope: desktop_core::IgnoreScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activity().busy() || paths.is_empty() {
            return;
        }
        let Some(expected) = self
            .inspection()
            .filter(|inspection| inspection.operation.is_none())
            .map(|inspection| inspection.status.clone())
        else {
            return;
        };
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let request = LocalRequest {
            expected,
            action: LocalAction::Ignore { paths, scope },
        };
        self.execute_local_request(registration, request, window, cx);
    }

    pub(super) fn assign_managed_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_local(Tool::ManagedIdentity, window, cx);
    }

    fn choose_local(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inspection) = self.inspection() else {
            return;
        };
        let value = self.search.read(cx).value().trim().to_owned();
        if matches!(tool, Tool::Editor | Tool::Terminal) {
            let custom = |arguments| desktop_core::ExternalTool {
                name: String::new(),
                program: value.into(),
                arguments,
            };
            let tool = if matches!(tool, Tool::Editor) {
                desktop_core::ToolLaunch::Editor {
                    tool: custom(vec![desktop_core::TARGET_PATH.into()]),
                    file: self.changes.focused.as_ref().map(|key| key.path.clone()),
                }
            } else {
                desktop_core::ToolLaunch::Terminal(Some(custom(Vec::new())))
            };
            self.launch_external_tool(tool, window, cx);
            return;
        }
        let secondary = self.local_optional.read(cx).value().trim().to_owned();
        let status = &inspection.status;
        let branch = |value: &str| {
            inspection
                .refs
                .iter()
                .find(|reference| reference.name.strip_prefix("refs/heads/") == Some(value))
                .cloned()
        };
        let id = |value: &str| ObjectId::parse(value.as_bytes(), inspection.worktree.object_format);
        let start = || {
            if secondary.is_empty() {
                status.head.clone()
            } else {
                id(&secondary)
            }
        };
        let choice: Option<(LocalAction, String)> = match tool {
            Tool::CreateBranch => start().map(|start| (LocalAction::CreateBranch { name: value.clone(), start }, format!("Create local branch {value}."))),
            Tool::SwitchBranch | Tool::CarryToBranch => branch(&value).map(|branch| {
                let carry_changes = matches!(tool, Tool::CarryToBranch);
                let detail = if carry_changes { format!("Switch to {value} and carry working changes if Git can keep them.") } else { format!("Switch to {value} with a clean working tree.") };
                (LocalAction::SwitchBranch { branch, carry_changes }, detail)
            }),
            Tool::RenameBranch => status.branch.as_deref().and_then(branch).map(|branch|
                (LocalAction::RenameBranch { branch, name: value.clone() }, format!("Rename the current branch to {value}."))),
            Tool::DeleteBranch => branch(&value).map(|branch| (LocalAction::DeleteBranch(branch), format!("Delete local branch {value} if Git confirms it is merged and unused."))),
            Tool::Detach => id(&value).map(|commit| (LocalAction::Detach(commit), format!("Detach HEAD at {value}. Create a branch to keep subsequent commits reachable."))),
            Tool::Tag => start().map(|commit| (LocalAction::CreateTag { name: value.clone(), commit }, format!("Create local tag {value}."))),
            Tool::Stash | Tool::StashTracked => {
                let include_untracked = matches!(tool, Tool::Stash);
                let detail = if include_untracked { "Stash tracked working changes and untracked files." } else { "Stash tracked working changes. Untracked files stay in place." };
                Some((LocalAction::Stash { include_untracked }, detail.into()))
            },
            Tool::ApplyStash => id(&value).map(|id| (LocalAction::ApplyStash(id), format!("Apply stash {value} to a clean working tree. The source stash stays in Git."))),
            Tool::Identity => Some((LocalAction::SetIdentity { name: value.clone(), email: secondary.clone() }, format!("Set the repository-local Git identity to {value} <{secondary}>."))),
            Tool::ManagedIdentity => {
                let person = desktop_core::IdentityPerson { name: value, email: secondary };
                if person.name.is_empty() && person.email.is_empty() {
                    Some((LocalAction::SetCommitIdentity(desktop_core::CommitIdentity::Managed(None)), "Use managed identity for this worktree. Commits will be blocked until a name and email are assigned.".into()))
                } else if person.is_valid() {
                    let detail = format!("Use {} <{}> for native commits in this worktree. Git configuration stays in place.", person.name, person.email);
                    Some((LocalAction::SetCommitIdentity(desktop_core::CommitIdentity::Managed(Some(person))), detail))
                } else {
                    self.notice = Some("Enter a valid managed commit name and email.".into());
                    cx.notify();
                    return;
                }
            }
            Tool::GitIdentity => Some((LocalAction::SetCommitIdentity(desktop_core::CommitIdentity::Git), "Use the Git-configured commit identity for this worktree.".into())),
            Tool::Undo => status.head.as_ref().map(|head| (LocalAction::UndoCommit, format!("Undo commit {} and restore its message to the draft. Working files will stay in place. The current draft will be replaced on success.", head.short()))),
            Tool::Editor | Tool::Terminal => unreachable!(),
        };
        if let Some((action, detail)) = choice {
            self.confirm_local(action, detail, window, cx);
        } else {
            self.dismiss(window, cx);
            self.notice = Some(
                "Choose an existing local branch, or enter the required full object ID.".into(),
            );
            cx.notify();
        }
    }
}
