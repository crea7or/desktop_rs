use super::*;
use gpui::{AppContext, EntityInputHandler, TestAppContext, VisualTestContext};

#[gpui::test]
async fn component_dropdown_and_dialog_use_the_same_form_and_restore_selection(
    cx: &mut TestAppContext,
) {
    use gpui_component::{
        IndexPath, WindowExt,
        select::{Select, SelectState},
    };

    let (shell, mut view) = open(cx).await;
    let selected = shell.update_in(&mut view, |shell, window, cx| {
        let selected = cx.new(|cx| {
            SelectState::new(
                crate::demo::BRANCHES.to_vec(),
                Some(IndexPath::default()),
                window,
                cx,
            )
            .searchable(true)
        });
        let summary = shell.draft(cx).summary.clone();
        let description = shell.draft(cx).description.clone();
        window.open_dialog(cx, {
            let selected = selected.clone();
            move |dialog, _, _| {
                dialog.title("Choose a branch").child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(Select::new(&selected))
                        .child(
                            gpui_component::input::Input::new(&summary)
                                .aria_label("Commit summary"),
                        )
                        .child(
                            gpui_component::input::Textarea::new(&description)
                                .aria_label("Commit description"),
                        ),
                )
            }
        });
        selected
    });
    view.run_until_parked();
    shell.update_in(&mut view, |_, window, cx| {
        assert!(window.has_active_dialog(cx));
        assert_eq!(selected.read(cx).selected_value(), Some(&"main"));
        selected.update(cx, |control, cx| {
            control.set_selected_index(Some(IndexPath::default().row(1)), window, cx);
        });
        assert_eq!(selected.read(cx).selected_value(), Some(&"integration"));
        window.close_dialog(cx);
    });
    view.run_until_parked();
    shell.update_in(&mut view, |shell, window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert!(shell.overlay.is_none());
    });
}

pub(super) async fn open(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    open_at(cx, Onboarding::Ready).await
}

async fn open_at(
    cx: &mut TestAppContext,
    onboarding: Onboarding,
) -> (Entity<Shell>, VisualTestContext) {
    let window = cx
        .update(|cx| {
            crate::init_components(cx);
            bindings(cx);
            // Tests see everything at rest; `motion` and the tests of an animation turn it on.
            cx.set_reduce_motion(true);
            cx.open_window(Default::default(), move |window, cx| {
                let demo = Arc::new(crate::demo::DemoRepositories::new(false));
                let mut settings = Preferences::default();
                settings.onboarding = onboarding;
                let services = ShellServices {
                    sessions: demo.clone(),
                    repositories: RepositoryAccess {
                        service: demo,
                        registrations: crate::demo::registrations(),
                        initial: None,
                        tool_label: String::new(),
                    },
                    github: None,
                    github_check_poll_interval: None,
                    github_toast: None,
                    assisted: None,
                    managed_copilot: None,
                    save: Arc::new(|_| Ok(())),
                    capabilities: Capabilities::default(),
                    spelling: None,
                    tools: None,
                };
                let shell = cx.new(|cx| Shell::new(settings, services, window, cx));
                crate::component_root(shell, window, cx)
            })
        })
        .await
        .unwrap();
    cx.run_until_parked();
    let shell = cx.update(|cx| {
        window
            .update(cx, |root, _, _| {
                root.view().clone().downcast::<Shell>().unwrap()
            })
            .unwrap()
    });
    (shell, VisualTestContext::from_window(*window, cx))
}

#[gpui::test]
async fn picker_keyboard_focus_restores_and_blocks_background_actions(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    let before = shell.update_in(&mut window, |_, window, cx| window.focused(cx));
    window.dispatch_action(OpenRepositories);
    window.run_until_parked();
    shell.update_in(&mut window, |shell, window, cx| {
        assert_eq!(shell.overlay, Some(Overlay::Repositories));
        assert!(shell.search.focus_handle(cx).is_focused(window));
    });
    window.simulate_input("second");
    let (changes, history) = if cfg!(target_os = "macos") {
        ("cmd-1", "cmd-2")
    } else {
        ("ctrl-1", "ctrl-2")
    };
    window.simulate_keystrokes(history);
    shell.update_in(&mut window, |shell, _, cx| {
        assert!(shell.tab == Tab::Changes);
        assert_eq!(shell.search.read(cx).value().as_str(), "second");
    });
    window.dispatch_action(CancelOverlay);
    shell.update_in(&mut window, |shell, window, cx| {
        assert!(shell.overlay.is_none());
        assert_eq!(window.focused(cx).as_ref(), before.as_ref());
        assert_eq!(shell.active, None);
    });
    window.simulate_keystrokes(history);
    shell.update_in(&mut window, |shell, _, _| {
        assert!(shell.tab == Tab::History)
    });
    window.simulate_keystrokes(changes);
    shell.update_in(&mut window, |shell, _, _| {
        assert!(shell.tab == Tab::Changes)
    });
    window.dispatch_action(OpenRepositories);
    shell.update_in(&mut window, |shell, _, cx| {
        assert!(shell.search.read(cx).value().is_empty());
    });
}

#[gpui::test]
async fn composition_prevents_submit_and_cjk_emoji_survive_undo(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        shell.load(RepositoryId(2), window, cx)
    });
    window.run_until_parked();
    shell.update_in(&mut window, |shell, window, cx| {
        assert!(matches!(shell.session.state(), SessionState::Active(..)));
        shell
            .draft(cx)
            .summary
            .clone()
            .update(cx, |state, cx| state.set_value("Fix 🧑‍💻", window, cx));
        shell.draft(cx).description.clone().update(cx, |state, cx| {
            state.set_value("First line\n", window, cx);
            state.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            assert!(state.is_composing());
        });
        window.focus(&shell.draft(cx).description.focus_handle(cx), cx);
    });
    window.dispatch_action(SubmitDraft);
    shell.update_in(&mut window, |shell, window, cx| {
        assert!(shell.overlay.is_none());
        shell.draft(cx).description.clone().update(cx, |state, cx| {
            state.replace_text_in_range(None, "你好", window, cx);
            assert!(!state.is_composing());
            assert!(state.value().contains("你好"));
        });
    });
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    window.simulate_keystrokes(undo);
    shell.update_in(&mut window, |shell, _, cx| {
        assert_eq!(
            shell.draft(cx).description.read(cx).value().as_str(),
            "First line\n"
        );
        assert_eq!(shell.draft(cx).summary.read(cx).value().as_str(), "Fix 🧑‍💻");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("行\n👩‍💻 cafe\u{301}".into()));
    });
    let paste = if cfg!(target_os = "macos") {
        "cmd-a cmd-v"
    } else {
        "ctrl-a ctrl-v"
    };
    window.simulate_keystrokes(paste);
    shell.update_in(&mut window, |shell, _, cx| {
        assert_eq!(
            shell.draft(cx).description.read(cx).value().as_str(),
            "行\n👩‍💻 cafe\u{301}"
        );
    });
    window.simulate_keystrokes("backspace");
    shell.update_in(&mut window, |shell, _, cx| {
        assert_eq!(
            shell.draft(cx).description.read(cx).value().as_str(),
            "行\n👩‍💻 caf"
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("👩‍💻".into()));
    });
    window.simulate_keystrokes(paste);
    window.simulate_keystrokes("backspace");
    shell.update_in(&mut window, |shell, _, cx| {
        assert!(shell.draft(cx).description.read(cx).value().is_empty());
    });
    // Once nothing is composing, Submit reaches the commit; the demo cannot capture a selection, so the
    // draft survives for another try.
    window.dispatch_action(SubmitDraft);
    window.run_until_parked();
    shell.update_in(&mut window, |shell, _, cx| {
        assert_eq!(
            shell.notice.as_deref(),
            Some("The commit selection could not be captured.")
        );
        assert_eq!(shell.draft(cx).summary.read(cx).value().as_str(), "Fix 🧑‍💻");
    });
}

#[gpui::test]
async fn draft_follows_repository_and_survives_refresh(cx: &mut TestAppContext) {
    let (shell, mut view) = open(cx).await;
    shell.update_in(&mut view, |shell, window, cx| {
        let first = RepositoryId(1);
        let second = RepositoryId(2);
        shell.load(first, window, cx);
        let first_editor = shell.draft(cx).summary.clone();
        first_editor.update(cx, |editor, cx| editor.set_value("First draft", window, cx));
        shell.load(first, window, cx);
        assert_eq!(shell.draft(cx).summary, first_editor);

        shell.load(second, window, cx);
        assert!(shell.draft(cx).summary.read(cx).value().is_empty());
        shell
            .draft(cx)
            .description
            .clone()
            .update(cx, |editor, cx| {
                editor.set_value("Second draft", window, cx);
            });

        shell.load(first, window, cx);
        assert_eq!(shell.draft(cx).summary, first_editor);
        assert_eq!(
            shell.draft(cx).summary.read(cx).value().as_str(),
            "First draft"
        );
        assert!(shell.draft(cx).description.read(cx).value().is_empty());
        shell.load(second, window, cx);
        assert_eq!(
            shell.draft(cx).description.read(cx).value().as_str(),
            "Second draft"
        );
    });
}

#[gpui::test]
async fn folder_command_distinguishes_cancel_from_selection(cx: &mut TestAppContext) {
    let (shell, mut view) = open(cx).await;
    view.dispatch_action(OpenFolder);
    view.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    shell.update_in(&mut view, |shell, _, _| {
        assert!(!shell.command_enabled(Command::Browse));
    });
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories);
        assert!(!options.files && !options.multiple);
        None
    });
    view.run_until_parked();
    shell.update_in(&mut view, |shell, _, _| {
        assert!(shell.command_enabled(Command::Browse));
        assert!(shell.notice.is_none());
    });

    view.dispatch_action(OpenFolder);
    view.run_until_parked();
    cx.simulate_path_prompt_response(|_| Some(vec![std::env::temp_dir().join("fixture")]));
    view.run_until_parked();
    shell.update_in(&mut view, |shell, _, _| {
        assert!(shell.command_enabled(Command::Browse));
        // The chosen folder reaches the repository service, which the demo refuses.
        assert!(shell.notice.is_none());
        assert_eq!(
            shell.error.as_deref(),
            Some("Adding a repository is unavailable in the demo.")
        );
        assert_eq!(shell.active, None);
    });
}

#[gpui::test]
async fn splitter_shortcuts_are_local_to_the_splitter(cx: &mut TestAppContext) {
    let (shell, mut view) = open(cx).await;
    // The splitter belongs to the sidebar, which Desktop hides until a repository is open.
    shell.update_in(&mut view, |shell, window, cx| {
        shell.load(RepositoryId(2), window, cx)
    });
    view.run_until_parked();
    let original_width = shell.update_in(&mut view, |shell, window, cx| {
        window.focus(&shell.splitter_focus, cx);
        shell.settings.sidebar
    });
    view.run_until_parked();
    view.simulate_keystrokes("left");
    let width = shell.update_in(&mut view, |shell, _, _| shell.settings.sidebar);
    assert_eq!(width, original_width - 16);
    view.dispatch_action(OpenRepositories);
    view.run_until_parked();
    view.simulate_input("second");
    view.simulate_keystrokes("left");
    shell.update_in(&mut view, |shell, _, _| {
        assert_eq!(shell.settings.sidebar, width);
    });
}

#[gpui::test]
async fn commits_skip_review_like_desktop_unless_a_safeguard_applies(cx: &mut TestAppContext) {
    use desktop_core::{
        CommitAttribution, CommitIdentity, CommitIntent, CommitSelection, IdentityPerson,
        LocalAction, WorkingIndex,
    };
    let person = || IdentityPerson {
        name: "Mona".into(),
        email: "mona@example.com".into(),
    };
    let commit = |amend: bool, sign: bool, index: WorkingIndex| {
        LocalAction::Commit(CommitIntent {
            attribution: Some(CommitAttribution {
                identity: CommitIdentity::Git,
                author: person(),
                committer: person(),
                sign,
            }),
            summary: "Fix".into(),
            body: String::new(),
            coauthors: Vec::new(),
            sign_off: false,
            amend,
            allow_empty: false,
            selection: CommitSelection::Working {
                whole: Vec::new(),
                partial: Vec::new(),
                basis: None,
                index,
            },
        })
    };
    let (shell, mut view) = open(cx).await;
    shell.update_in(&mut view, |shell, _, _| {
        assert!(shell.commits_without_review(&commit(false, false, WorkingIndex::Clean), false));
        assert!(!shell.commits_without_review(&commit(true, false, WorkingIndex::Clean), false));
        assert!(!shell.commits_without_review(&commit(false, true, WorkingIndex::Clean), false));
        assert!(
            !shell
                .commits_without_review(&commit(false, false, WorkingIndex::Preserve(None)), false)
        );
        // Hidden files are confirmed, unless that prompt is off.
        let plain = commit(false, false, WorkingIndex::Clean);
        assert!(!shell.commits_without_review(&plain, true));
        shell
            .settings
            .set(Key::PromptFilteredCommit, Value::Toggle(false));
        assert!(shell.commits_without_review(&plain, true));
        shell.settings.set(Key::ReviewCommits, Value::Toggle(true));
        assert!(!shell.commits_without_review(&commit(false, false, WorkingIndex::Clean), false));
    });
}

#[gpui::test]
async fn dialogs_offer_desktops_default_and_cancel_buttons(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, _, cx| {
        // Desktop's choose-branch dialogs name their operation and wait for a branch.
        for (overlay, label) in [
            (Overlay::MergeBranches, "Create a merge commit"),
            (Overlay::SquashBranches, "Squash and merge"),
            (Overlay::RebaseBranches, "Rebase"),
        ] {
            let action = shell.dialog_action(overlay, cx).expect("a default button");
            assert_eq!(action.label, label);
            assert!(!action.enabled, "{label} needs a chosen branch");
            assert!(!views::primary_free(overlay));
        }
        let remove = shell
            .dialog_action(Overlay::ForgetLocal, cx)
            .expect("Remove");
        assert_eq!(remove.label, "Remove");
        assert!(!remove.enabled, "nothing to remove without a repository");
        // Repository settings save .gitignore from the footer, once the file is read.
        shell.settings_tab = super::repository_settings::SettingsTab::Remote;
        assert!(
            shell.dialog_action(Overlay::Remotes, cx).is_none(),
            "Remote: only Close"
        );
        shell.settings_tab = super::repository_settings::SettingsTab::IgnoredFiles;
        let save = shell.dialog_action(Overlay::Remotes, cx).expect("Save");
        assert_eq!(save.label, "Save");
        assert!(!save.enabled, ".gitignore has not been read");
        assert!(!views::primary_free(Overlay::Remotes));
        shell.settings_tab = super::repository_settings::SettingsTab::Remote;
        // Desktop's Options dialog has Save and Cancel.
        let save = shell.dialog_action(Overlay::Preferences, cx).expect("Save");
        assert_eq!(save.label, "Save");
        assert!(save.enabled);
        assert!(!views::primary_free(Overlay::Preferences));
        // About and errors close with a single Close button.
        for overlay in [Overlay::About, Overlay::Error] {
            assert!(
                shell.dialog_action(overlay, cx).is_none() || views::primary_free(overlay),
                "only Close for {overlay:?}"
            );
        }
        assert!(views::primary_free(Overlay::Error));
    });
}

#[gpui::test]
async fn merge_dialog_switches_operation_from_its_dropdown(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        shell.open(Overlay::MergeBranches, window, cx);
        // Desktop's DropdownSelectButton: the arrow opens the operations, choosing one
        // switches the dialog and closes the list.
        shell.dialog.merge_options_open = true;
        shell.switch_merge_operation(Overlay::SquashBranches, window, cx);
        assert_eq!(shell.overlay, Some(Overlay::SquashBranches));
        assert!(!shell.dialog.merge_options_open);
        assert_eq!(
            shell
                .dialog_action(Overlay::SquashBranches, cx)
                .map(|action| action.label),
            Some("Squash and merge")
        );
        shell.dialog.merge_options_open = true;
        shell.switch_merge_operation(Overlay::SquashBranches, window, cx);
        assert_eq!(shell.overlay, Some(Overlay::SquashBranches));
        assert!(!shell.dialog.merge_options_open);
        // Opening a dialog starts with the list closed.
        shell.dialog.merge_options_open = true;
        shell.open(Overlay::RebaseBranches, window, cx);
        assert!(!shell.dialog.merge_options_open);
    });
}

#[gpui::test]
async fn options_keep_changes_only_on_save(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        let original = shell.settings.value(Key::ChangesWhitespace);
        let flipped = match original {
            Value::Toggle(on) => Value::Toggle(!on),
            ref other => panic!("unexpected {other:?}"),
        };
        // Cancel, Escape and the close button all dismiss: the change is put back.
        shell.open(Overlay::Preferences, window, cx);
        shell.set_preference(Key::ChangesWhitespace, flipped.clone(), window, cx);
        assert_eq!(shell.settings.value(Key::ChangesWhitespace), flipped);
        shell.dismiss(window, cx);
        assert_eq!(shell.settings.value(Key::ChangesWhitespace), original);
        // Save keeps it.
        shell.open(Overlay::Preferences, window, cx);
        shell.set_preference(Key::ChangesWhitespace, flipped.clone(), window, cx);
        shell.confirm_dialog(window, cx);
        assert_eq!(shell.overlay, None);
        assert_eq!(shell.settings.value(Key::ChangesWhitespace), flipped);
    });
}

#[gpui::test]
async fn welcome_skips_to_configure_git_and_saves_the_global_identity(cx: &mut TestAppContext) {
    let (shell, mut window) = open_at(cx, Onboarding::Welcome).await;
    shell.update_in(&mut window, |shell, window, cx| {
        shell.welcome_step(Onboarding::Identity, window, cx);
    });
    window.run_until_parked();
    shell.update_in(&mut window, |shell, window, cx| {
        assert_eq!(shell.settings.onboarding, Onboarding::Identity);
        // Cancel returns to the start; an unchanged, empty identity finishes without saving.
        shell.welcome_step(Onboarding::Welcome, window, cx);
        shell.welcome_step(Onboarding::Identity, window, cx);
        for (field, value) in shell.onboarding_identity.iter().zip(["Mona Lisa", "nope"]) {
            field.update(cx, |field, cx| field.set_value(value, window, cx));
        }
        shell.finish_welcome(window, cx);
    });
    window.run_until_parked();
    shell.update_in(&mut window, |shell, window, cx| {
        // An invalid email stays on the step with the service's message.
        assert_eq!(shell.settings.onboarding, Onboarding::Identity);
        assert!(shell.welcome.error.is_some());
        shell.onboarding_identity[1].update(cx, |field, cx| {
            field.set_value("mona@example.com", window, cx)
        });
        shell.finish_welcome(window, cx);
    });
    window.run_until_parked();
    shell.update_in(&mut window, |shell, _, cx| {
        assert_eq!(shell.settings.onboarding, Onboarding::Ready);
        assert!(shell.onboarding_identity[0].read(cx).value().is_empty());
        let saved = shell
            .services
            .repositories
            .service
            .global_identity(&CancelToken::default())
            .unwrap();
        assert_eq!(
            saved,
            ("Mona Lisa".to_owned(), "mona@example.com".to_owned())
        );
    });
}

#[gpui::test]
async fn selecting_a_repository_remembers_it_for_the_next_start(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    let second = crate::demo::registrations()[1].id;
    shell.update_in(&mut window, |shell, window, cx| {
        assert_eq!(shell.settings.last_repository, None);
        shell.load(second, window, cx);
        assert_eq!(shell.settings.last_repository, Some(second));
    });
}

#[gpui::test]
async fn a_filter_reports_the_included_changes_it_hides(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        shell.load(RepositoryId(1), window, cx)
    });
    window.run_until_parked();
    shell.update_in(&mut window, |shell, window, cx| {
        assert!(shell.hidden_changes(|_| true, cx).is_empty());
        shell.changes_filter.update(cx, |filter, cx| {
            filter.set_value("fixture-0001", window, cx)
        });
        let hidden = shell.hidden_changes(|_| true, cx);
        assert_eq!(hidden.len(), crate::demo::CHANGES - 1);
        assert!(!hidden.contains(&"fixture-0001.txt".to_owned()));
        // Excluded files are not part of the commit, hidden or not.
        assert!(shell.hidden_changes(|_| false, cx).is_empty());
    });
}

#[gpui::test]
async fn options_reach_the_profile_only_through_save(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    let saved = Arc::new(std::sync::Mutex::new(Vec::new()));
    let last = || saved.lock().unwrap().last().cloned();
    let (key, on) = (Key::ChangesWhitespace, Value::Toggle(true));
    shell.update_in(&mut window, |shell, window, cx| {
        let log = Arc::clone(&saved);
        shell.services.save = Arc::new(move |settings: Preferences| {
            log.lock().unwrap().push(settings);
            Ok(())
        });
        shell.settings.set(key, Value::Toggle(false));
        shell.open(Overlay::Preferences, window, cx);
        shell.set_preference(key, on.clone(), window, cx);
        shell.settings.sidebar += 10;
        // What quitting writes while Options is open.
        shell.queue_save(window, cx);
    });
    window.run_until_parked();
    let written: Preferences = last().unwrap();
    assert_eq!(written.value(key), Value::Toggle(false));
    shell.update_in(&mut window, |shell, window, cx| {
        assert_eq!(shell.settings.sidebar, written.sidebar + 10);
        // Another dialog over Options drops the preview.
        shell.open(Overlay::About, window, cx);
        assert_eq!(shell.settings.value(key), Value::Toggle(false));
        assert_eq!(shell.settings.sidebar, written.sidebar);
        shell.dismiss(window, cx);
        shell.open(Overlay::Preferences, window, cx);
        shell.set_preference(key, on.clone(), window, cx);
        shell.confirm_dialog(window, cx);
    });
    window.run_until_parked();
    assert_eq!(last().unwrap().value(key), on);
}

#[test]
fn a_new_repository_stays_directly_inside_its_parent() {
    use super::local::repository_destination;
    let parent = std::env::temp_dir();
    let base = parent.to_str().unwrap();
    let new = |name| repository_destination(base, name, false);
    let existing = |name| repository_destination(base, name, true);
    assert_eq!(new("tools"), Ok(parent.join("tools")));
    // Only an existing folder needs no name of its own.
    assert!(new("").is_err());
    assert_eq!(existing(""), Ok(parent.clone()));
    // Desktop keeps spaces and other alphabets, and on Windows replaces what a folder's name
    // cannot hold.
    for name in ["Field Notes", "Café", "Заметки"] {
        assert_eq!(new(name), Ok(parent.join(name)));
    }
    #[cfg(windows)]
    assert_eq!(new("what? <a|b> *"), Ok(parent.join("what- -a-b- -")));
    for name in ["../out", "/out", "a/b"] {
        assert!(new(name).is_err(), "{name}");
    }
    // An existing folder's name is used as it is, or not at all.
    assert_eq!(existing("My tools"), Ok(parent.join("My tools")));
    for name in ["../out", "/out", "a/b", "a/"] {
        assert!(existing(name).is_err(), "{name}");
    }
    for name in [".", "..", "..."] {
        assert!(new(name).is_err() && existing(name).is_err(), "{name}");
    }
    #[cfg(windows)]
    for name in ["C:\\out", "C:out", "\\out", "\\\\server\\share", "tools."] {
        assert!(existing(name).is_err(), "{name}");
    }
    assert!(repository_destination("relative", "tools", false).is_err());
}

/// Draws frames `millis` apart until none is asked for, and returns how many there were.
fn settle(window: &mut VisualTestContext, millis: u64) -> usize {
    for frames in 0..200 {
        window
            .executor()
            .advance_clock(std::time::Duration::from_millis(millis));
        if window.update(|window, cx| window.simulate_next_frame(cx)) == 0 {
            return frames;
        }
        window.run_until_parked();
    }
    panic!("the window never comes to rest");
}

#[gpui::test]
async fn running_sync_is_named_and_weighted(cx: &mut TestAppContext) {
    use desktop_core::{SyncKind, TransferStage};
    let part = |kind, stage, percent| remotes::transfer_fraction(kind, Some((stage, percent)));
    assert_eq!(remotes::transfer_fraction(SyncKind::Fetch, None), 0.);
    for (kind, stages) in [
        (
            SyncKind::Fetch,
            &[
                TransferStage::Counting,
                TransferStage::Compressing,
                TransferStage::Receiving,
                TransferStage::Resolving,
            ][..],
        ),
        (
            SyncKind::Pull,
            &[
                TransferStage::Compressing,
                TransferStage::Receiving,
                TransferStage::Resolving,
                TransferStage::CheckingOut,
            ],
        ),
        (
            SyncKind::Push,
            &[
                TransferStage::Counting,
                TransferStage::Compressing,
                TransferStage::Sending,
                TransferStage::Resolving,
            ],
        ),
    ] {
        // The fill only moves forward through a transfer, and ends full.
        let seen: Vec<f32> = stages
            .iter()
            .flat_map(|stage| [0, 50, 100].map(|percent| part(kind, *stage, percent)))
            .collect();
        assert!(
            seen.windows(2).all(|pair| pair[0] <= pair[1] + 0.0001),
            "{seen:?}"
        );
        assert!((seen.last().unwrap() - 1.).abs() < 0.0001);
    }

    assert_eq!(remotes::clone_percent((TransferStage::Receiving, 50)), 40);
    assert_eq!(
        remotes::clone_percent((TransferStage::CheckingOut, 100)),
        100
    );

    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        shell.load(RepositoryId(1), window, cx)
    });
    window.run_until_parked();
    window.update(|_, cx| cx.set_reduce_motion(false));
    settle(&mut window, 100);
    shell.update(&mut window, |shell, cx| {
        shell.local_task = Some(Task::ready(()));
        shell.running = Some(RunningWork::ReviewingSync(SyncKind::Fetch));
        assert_eq!(
            shell.running_work(),
            Some(&RunningWork::ReviewingSync(SyncKind::Fetch))
        );
        // The button reports progress; the strip under the toolbar only what follows it.
        for (notice, shown) in [
            ("Checking remote and branch…", false),
            ("Receiving objects… 45%", false),
            ("Fetched 1 branch from origin.", true),
        ] {
            shell.notice = Some(notice.into());
            assert_eq!(shell.shown_notice().is_some(), shown, "{notice}");
        }
        cx.notify();
    });
    window.run_until_parked();
    // The icon turns in the painted scene, so waiting on a remote draws no frames.
    assert!(settle(&mut window, 100) <= 10);
    shell.update(&mut window, |shell, _| {
        // Work that ended is never shown, even if its name is still there.
        shell.local_task = None;
        assert_eq!(shell.running_work(), None);
    });
}

#[gpui::test]
async fn dialogs_fade_in_and_come_to_rest(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    window.update(|_, cx| cx.set_reduce_motion(false));
    settle(&mut window, 100);
    shell.update_in(&mut window, |shell, window, cx| {
        shell.open(Overlay::About, window, cx)
    });
    window.run_until_parked();
    let frames = settle(&mut window, 50);
    assert!((5..=8).contains(&frames), "{frames} frames over 250ms");
    shell.update_in(&mut window, |shell, window, cx| shell.dismiss(window, cx));
    window.run_until_parked();
    // The backdrop outlives the dialog for its 100ms.
    assert!((1..=4).contains(&settle(&mut window, 50)));
}

#[gpui::test]
async fn welcome_slides_out_before_the_app_shows(cx: &mut TestAppContext) {
    let (shell, mut window) = open_at(cx, Onboarding::Identity).await;
    window.update(|_, cx| cx.set_reduce_motion(false));
    shell.update_in(&mut window, |shell, window, cx| {
        shell.welcome_step(Onboarding::Ready, window, cx);
        assert_eq!(shell.settings.onboarding, Onboarding::Identity);
    });
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(260));
    window.run_until_parked();
    shell.update(&mut window, |shell, _| {
        assert_eq!(shell.settings.onboarding, Onboarding::Ready);
    });
}

#[gpui::test]
fn a_sideways_wheel_does_not_move_a_vertical_list(cx: &mut gpui::TestAppContext) {
    struct Rows(gpui::UniformListScrollHandle);
    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                uniform_list("rows", 1_000, |range, _, _| {
                    range.map(|_| div().h(px(29.))).collect::<Vec<_>>()
                })
                .track_scroll(&self.0)
                .vertical_only()
                .size_full(),
            )
        }
    }

    let scroll = gpui::UniformListScrollHandle::new();
    let handle = scroll.clone();
    let window = cx.add_window(move |_, _| Rows(handle));
    let mut window = VisualTestContext::from_window(window.into(), cx);
    let mut wheel = |x: f32, y: f32| {
        window.simulate_event(gpui::ScrollEvent {
            position: point(px(20.), px(20.)),
            delta: gpui::ScrollDelta::Lines(point(x, y)),
            ..Default::default()
        });
        window.run_until_parked();
        scroll.0.borrow().base_handle.offset().y
    };
    let scrolled = wheel(0., -9.);
    assert!(scrolled < px(0.));
    // A wheel tilted to the left, which GPUI alone would turn into scrolling up.
    assert_eq!(wheel(3., 0.), scrolled);
}

#[gpui::test]
async fn only_a_force_push_asks_first(cx: &mut TestAppContext) {
    use desktop_core::{RemoteEndpoint, SyncKind, SyncReview};
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        shell.load(RepositoryId(1), window, cx)
    });
    window.run_until_parked();
    let start = |shell: &mut Shell, kind, window: &mut Window, cx: &mut Context<Shell>| {
        let registration = shell.registration(RepositoryId(1)).unwrap().clone();
        let expected = shell.inspection().unwrap().status.clone();
        let review = SyncReview {
            kind,
            remote: "origin".into(),
            peer: RemoteEndpoint::Https("https://example.invalid/demo.git".into()),
            branch: None,
            fetch_refs: Vec::new(),
            pull_strategy: None,
            rewrite: None,
        };
        shell.start_sync(registration, expected, review, window, cx);
    };
    let running = |shell: &Shell| shell.sync_operation.as_ref().map(|(kind, _)| *kind);
    for kind in [
        SyncKind::Fetch,
        SyncKind::FetchPrune,
        SyncKind::Pull,
        SyncKind::Push,
        SyncKind::PushTo,
    ] {
        shell.update_in(&mut window, |shell, window, cx| {
            let summary = shell.draft(cx).summary.clone();
            summary.update(cx, |field, cx| field.focus(window, cx));
            start(shell, kind, window, cx);
            assert_eq!(shell.overlay, None, "{kind:?}");
            assert_eq!(running(shell), Some(kind));
            // Typing a message goes on while the transfer runs.
            assert!(summary.focus_handle(cx).is_focused(window), "{kind:?}");
        });
        window.run_until_parked();
    }

    shell.update_in(&mut window, |shell, window, cx| {
        start(shell, SyncKind::ForcePush, window, cx);
        assert_eq!(shell.overlay, Some(Overlay::ConfirmLocal));
        assert_eq!(running(shell), None);
        shell.dismiss(window, cx);
        shell.set_preference(Key::PromptForcePush, Value::Toggle(false), window, cx);
        start(shell, SyncKind::ForcePush, window, cx);
        assert_eq!(shell.overlay, None);
        assert_eq!(running(shell), Some(SyncKind::ForcePush));
    });
    window.run_until_parked();
}

/// The first demo repository, open on Changes.
async fn loaded(cx: &mut TestAppContext) -> (Entity<Shell>, VisualTestContext) {
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        shell.load(RepositoryId(1), window, cx)
    });
    window.run_until_parked();
    (shell, window)
}

#[gpui::test]
async fn lines_chosen_from_a_changed_file_are_not_committed(cx: &mut TestAppContext) {
    let (shell, mut window) = loaded(cx).await;
    shell.update_in(&mut window, |shell, _, _| {
        let id = RepositoryId(1);
        let mut status = shell.inspection().unwrap().status.clone();
        let choose = |change: &Change| desktop_core::PartialSelection {
            query: desktop_core::DiffQuery::Worktree {
                head: status.head.clone(),
                change: change.clone(),
                conflict: Default::default(),
            },
            reviewed_patch: Vec::new(),
            lines: Default::default(),
        };
        let (gone, kept) = (status.changes[0].clone(), status.changes[1].clone());
        let partials = vec![choose(&gone), choose(&kept)];
        shell.local_partials.insert(id, partials);

        // A file restored elsewhere takes its lines with it.
        status.changes.remove(0);
        shell.notice = None;
        shell.reconcile_partials(id, &status);
        assert!(!shell.has_partial(&gone.key()) && shell.has_partial(&kept.key()));
        assert!(shell.notice.is_none() && shell.changes.includes(&kept));

        // On another commit the lines mean nothing: the file stays out until chosen again.
        status.head = None;
        shell.reconcile_partials(id, &status);
        assert!(shell.local_partials.is_empty());
        assert!(!shell.changes.includes(&kept));
        assert!(shell.notice.as_ref().unwrap().contains("fixture-0001.txt"));
    });
}

#[gpui::test]
async fn a_single_file_has_a_default_summary(cx: &mut TestAppContext) {
    let (shell, mut window) = loaded(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        let changes = shell.inspection().unwrap().status.changes.clone();
        assert_eq!(shell.effective_summary(cx), None);
        for change in &changes[1..] {
            shell.changes.include(change.key(), false);
        }
        assert_eq!(
            shell.effective_summary(cx).as_deref(),
            Some("Create fixture-0000.txt")
        );
        let summary = shell.draft(cx).summary.clone();
        summary.update(cx, |field, cx| field.set_value("Mine", window, cx));
        assert_eq!(shell.effective_summary(cx).as_deref(), Some("Mine"));
        summary.update(cx, |field, cx| field.set_value("  ", window, cx));
        shell.changes.include(changes[1].key(), true);
        assert_eq!(shell.effective_summary(cx), None);
    });
}

#[gpui::test]
async fn only_the_displayed_author_commits_at_once(cx: &mut TestAppContext) {
    let (shell, mut window) = loaded(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        let person = |email: &str| desktop_core::IdentityPerson {
            name: "Mona".into(),
            email: email.into(),
        };
        let id = RepositoryId(1);
        shell.commit_author = None;
        assert!(!shell.shows_author(id, &person("mona@example.com")));
        shell.commit_author = Some((id, Some(person("mona@example.com"))));
        assert!(shell.shows_author(id, &person("mona@example.com")));
        assert!(!shell.shows_author(id, &person("work@example.com")));
        assert!(!shell.shows_author(RepositoryId(2), &person("mona@example.com")));
        shell.refresh(window, cx);
    });
    window.run_until_parked();
    // The refresh asked again, and the demo names no author.
    shell.update_in(&mut window, |shell, _, _| {
        assert_eq!(shell.commit_author, Some((RepositoryId(1), None)));
    });
}

#[gpui::test]
async fn a_refresh_behind_a_menu_reloads_the_diff_when_it_closes(cx: &mut TestAppContext) {
    let (shell, mut window) = loaded(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        let key = shell.inspection().unwrap().status.changes[0].key();
        shell.changes.focused = Some(key);
        shell.sync_worktree_review(window, cx);
    });
    window.run_until_parked();
    shell.update_in(&mut window, |shell, window, cx| {
        assert!(shell.review_query(cx).is_some());
        assert!(!shell.diff.read(cx).needs_reload());
        shell.open(Overlay::Menu, window, cx);
        shell.refresh(window, cx);
    });
    window.run_until_parked();
    shell.update_in(&mut window, |shell, window, cx| {
        assert!(shell.diff.read(cx).needs_reload());
        shell.dismiss(window, cx);
        assert!(!shell.diff.read(cx).needs_reload());
    });
}

#[gpui::test]
async fn dialogs_show_only_notices_raised_since_they_opened(cx: &mut TestAppContext) {
    let (shell, mut window) = open(cx).await;
    shell.update_in(&mut window, |shell, window, cx| {
        let overlay = Overlay::About;
        shell.notice = Some("Pull failed.".to_owned().into());
        shell.open(overlay, window, cx);
        assert_eq!(shell.dialog_notice(overlay), None);
        // The same text is news once something else was shown.
        shell.follow_notice();
        assert_eq!(shell.dialog_notice(overlay), None);
        shell.notice = Some("Working…".into());
        shell.follow_notice();
        shell.notice = Some("Pull failed.".to_owned().into());
        assert!(shell.dialog_notice(overlay).is_some());
    });
}

#[test]
fn cancelling_options_restores_the_copilot_app() {
    let mut saved = Preferences::default();
    saved.copilot_app_executable = Some("C:/tools/copilot.exe".into());
    let mut edited = saved.clone();
    edited.copilot_app_executable = Some("C:/other/copilot.exe".into());
    restore_options(&mut edited, &saved);
    assert_eq!(edited.copilot_app_executable, saved.copilot_app_executable);
}

#[gpui::test]
async fn the_sidebar_handle_does_not_drag_the_commit_under_it(cx: &mut TestAppContext) {
    let (shell, mut window) = loaded(cx).await;
    // Commits can be dragged only while nothing is changed.
    shell.update_in(&mut window, |shell, _, _| {
        let id = RepositoryId(1);
        let mut inspection = crate::demo::inspection(id);
        inspection.status.changes.clear();
        let (request, _) = shell.session.refresh(id);
        let clean = desktop_core::Snapshot {
            rows: 0,
            inspection: Some(Arc::new(inspection)),
        };
        assert!(
            shell
                .session
                .publish(request, desktop_core::SessionOutcome::Ready(clean))
        );
    });
    window.dispatch_action(ShowHistory);
    for _ in 0..2 {
        window.update(|window, cx| window.draw(cx).clear(cx));
        window.run_until_parked();
    }
    let sidebar = shell.update_in(&mut window, |shell, _, _| shell.settings.sidebar);
    let mut drag = |from: i32| {
        let at = |x: i32| gpui::point(px(x as f32), px(190.));
        window.simulate_mouse_down(at(from), MouseButton::Left, gpui::Modifiers::default());
        window.simulate_mouse_move(at(from + 30), MouseButton::Left, gpui::Modifiers::default());
        let dragged = window.update(|_, cx| cx.has_active_drag());
        window.simulate_mouse_up(at(from + 30), MouseButton::Left, gpui::Modifiers::default());
        let width = shell.update_in(&mut window, |shell, _, _| shell.settings.sidebar);
        (dragged, width)
    };
    // The row itself can be dragged; the handle over its edge only resizes.
    assert_eq!(drag(sidebar / 2), (true, sidebar));
    let (dragged, width) = drag(sidebar - 3);
    assert!(!dragged && width > sidebar, "{dragged} {width}");
}

#[gpui::test]
async fn pane_widths_are_kept_and_leave_room_for_the_diff(cx: &mut TestAppContext) {
    let (shell, mut window) = loaded(cx).await;
    let saved = Arc::new(std::sync::Mutex::new(Vec::<Preferences>::new()));
    let log = Arc::clone(&saved);
    shell.update_in(&mut window, |shell, _, _| {
        shell.services.save = Arc::new(move |settings: Preferences| {
            log.lock().unwrap().push(settings);
            Ok(())
        });
    });
    let last = || {
        let saved = saved.lock().unwrap();
        saved
            .last()
            .map(|saved| (saved.sidebar, saved.commit_files))
    };
    let draw = |window: &mut gpui::VisualTestContext, width: f32| {
        window.simulate_resize(gpui::size(px(width), px(800.)));
        for _ in 0..3 {
            window.update(|window, cx| window.draw(cx).clear(cx));
            window.run_until_parked();
        }
    };
    let drag = |window: &mut gpui::VisualTestContext, from: i32, to: i32| {
        let at = |x: i32| gpui::point(px(x as f32), px(400.));
        let none = gpui::Modifiers::default();
        window.simulate_mouse_down(at(from), MouseButton::Left, none);
        window.simulate_mouse_move(at((from + to) / 2), MouseButton::Left, none);
        window.simulate_mouse_move(at(to), MouseButton::Left, none);
        window.simulate_mouse_up(at(to), MouseButton::Left, none);
        window.run_until_parked();
    };
    window.dispatch_action(ShowHistory);
    draw(&mut window, 1600.);
    drag(&mut window, 260 - 3, 500 - 3);
    let (sidebar, files) = last().unwrap();
    assert!((495..=505).contains(&sidebar), "{sidebar}");
    assert_eq!(files, 300);
    draw(&mut window, 1600.);
    drag(&mut window, sidebar + 300 - 3, sidebar + 400 - 3);
    assert_eq!(last(), Some((sidebar, 400)));
    // As far as the diff allows.
    draw(&mut window, 1600.);
    drag(&mut window, sidebar + 400 - 3, 1590);
    let files = 1600 - sidebar - desktop_core::COMMIT_DIFF_MIN;
    assert_eq!(last(), Some((sidebar, files)));
    // A small window narrows both for the time being.
    draw(&mut window, 800.);
    shell.update_in(&mut window, |shell, window, cx| {
        assert_eq!(shell.sidebar(), 340);
        shell.queue_save(window, cx);
    });
    window.run_until_parked();
    assert_eq!(last(), Some((sidebar, files)));
    draw(&mut window, 1600.);
    shell.update_in(&mut window, |shell, _, _| {
        assert_eq!(shell.sidebar(), sidebar)
    });
}

#[gpui::test]
async fn a_running_sync_is_cancelled_from_its_button(cx: &mut TestAppContext) {
    let (shell, mut window) = loaded(cx).await;
    let draw = |window: &mut gpui::VisualTestContext| {
        window.update(|window, cx| window.draw(cx).clear(cx));
    };
    draw(&mut window);
    assert!(window.debug_bounds("cancel-sync").is_none());
    let token = CancelToken::default();
    let running = token.clone();
    shell.update_in(&mut window, |shell, _, cx| {
        shell.sync_operation = Some((desktop_core::SyncKind::Push, running));
        cx.notify();
    });
    draw(&mut window);
    let cancel = window.debug_bounds("cancel-sync").unwrap();
    let button = window.debug_bounds("sync-button").unwrap();
    assert_eq!(cancel.size.width, px(34.));
    assert_eq!(cancel.right(), button.right());
    assert_eq!(cancel.size.height, button.size.height);
    window.simulate_click(cancel.center(), gpui::Modifiers::default());
    assert!(token.is_cancelled());
}
