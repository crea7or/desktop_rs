use super::*;
use desktop_core::GitHubContributor;

impl Shell {
    pub(in crate::shell) fn open_github_coauthors(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pull_requests(window, cx);
        if let Some(state) = &mut self.dialog.github {
            state.pick_coauthors = true;
        }
    }

    pub(in crate::shell) fn request_github_avatars(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        let origin = remote.repository.origin.clone();
        let query = self
            .search
            .read(cx)
            .value()
            .trim()
            .trim_start_matches('@')
            .to_ascii_lowercase();
        let mut sources = state
            .contributors
            .iter()
            .flatten()
            .filter(|row| contributor_matches(row, &query))
            .filter_map(|row| row.avatar.clone())
            .take(8)
            .collect::<Vec<_>>();
        if let Some(author) = state
            .detail
            .as_ref()
            .and_then(|detail| detail.pull.author_avatar.clone())
        {
            sources.push(author);
        }
        let identities = if let Some(detail) = &state.detail {
            detail
                .commits
                .iter()
                .filter_map(|commit| commit.author_avatar.clone())
                .take(8)
                .collect::<Vec<_>>()
        } else if let Some(issues) = &state.issues {
            issues
                .iter()
                .filter(|issue| issue.title.to_lowercase().contains(&query))
                .filter_map(|issue| issue.author_avatar.clone())
                .take(8)
                .collect()
        } else {
            state
                .list
                .iter()
                .filter(|pull| pull.title.to_lowercase().contains(&query))
                .filter_map(|pull| pull.author_avatar.clone())
                .take(8)
                .collect()
        };
        sources.extend(identities);
        for source in sources {
            if state.avatars.len() >= 64 || state.avatars.contains_key(&source) {
                continue;
            }
            state.avatars.insert(source.clone(), None);
            let token = state.avatar_reads.clone();
            let cancel = token.clone();
            let provider = service.clone();
            let provider_origin = origin.clone();
            let address = source.clone();
            let worker = cx.background_spawn(async move {
                let bytes = provider.avatar(&provider_origin, &address, &cancel).ok()?;
                super::super::image_review::decode_avatar(bytes)
            });
            cx.spawn_in(window, async move |weak, cx| {
                let Some(image) = worker.await else {
                    return;
                };
                let _ = weak.update_in(cx, |shell, _, cx| {
                    if !token.is_cancelled()
                        && let Some(state) = &mut shell.dialog.github
                        && let Some(slot) = state.avatars.get_mut(&source)
                    {
                        *slot = Some(image);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn github_avatar(
        &self,
        login: &str,
        source: Option<&str>,
        colors: Palette,
    ) -> gpui::AnyElement {
        let image = self
            .dialog
            .github
            .as_ref()
            .and_then(|state| state.avatars.get(source?))
            .and_then(|value| value.clone());
        if let Some(image) = image {
            return gpui::img(image)
                .size_6()
                .rounded_full()
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element();
        }
        div()
            .rounded_full()
            .size_6()
            .bg(colors.surface)
            .flex()
            .items_center()
            .justify_center()
            .child(text!(
                login
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_ascii_uppercase()
                    .to_string()
            ))
            .into_any_element()
    }
    pub(super) fn load_github_contributors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        if state.task.is_some() {
            return;
        }
        let repository = remote.repository.clone();
        let account = state.assignments.get(&repository.origin).cloned();
        let token = CancelToken::default();
        let read = token.clone();
        state.task = Some(token.clone());
        state.error = None;
        state.repository_info = None;
        state.managed_repositories = None;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        let worker = cx.background_spawn(async move {
            service.contributors(&repository, account.as_ref(), &read)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                if !token.is_cancelled()
                    && let Some(state) = &mut shell.dialog.github
                {
                    state.task.take();
                    match result {
                        Ok(rows) => state.contributors = Some(rows),
                        Err(error) => state.error = Some(error),
                    }
                    shell.request_github_avatars(window, cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn github_contributors_view(
        &self,
        contributors: &[GitHubContributor],
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let query = self
            .search
            .read(cx)
            .value()
            .trim()
            .trim_start_matches('@')
            .to_ascii_lowercase();
        let matching = contributors
            .iter()
            .filter(|row| contributor_matches(row, &query))
            .take(40);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                crate::controls::text_input(&self.search, colors)
                    .aria_label("Filter people by login or name"),
            )
            .child(button(
                "close-github-contributors",
                "Back to pull requests",
                true,
                colors,
                cx.listener(|shell, _, _, cx| {
                    if let Some(state) = &mut shell.dialog.github {
                        state.contributors = None;
                    }
                    cx.notify();
                }),
            ))
            .when(matching.clone().next().is_none(), |view| {
                view.child(text!("No matching contributor."))
            })
            .children(matching.enumerate().map(|(index, row)| {
                let login = row.login.clone();
                let coauthor = row.coauthor.clone();
                // Rows need their own id: text! nodes are keyed by source location.
                div()
                    .id(("github-contributor-row", index))
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(self.github_avatar(&row.login, row.avatar.as_deref(), colors))
                    .child(button(
                        ("open-contributor-profile", index),
                        format!("@{}", row.login),
                        true,
                        colors,
                        cx.listener(move |shell, _, _, cx| {
                            shell.open_github_page(GitHubPage::Profile(&login), cx)
                        }),
                    ))
                    .when_some(row.name.as_deref(), |view, name| {
                        view.child(text!(name.to_owned()))
                    })
                    .when_some(coauthor, |view, coauthor| {
                        view.child(button(
                            ("add-contributor-coauthor", index),
                            "Add to commit draft",
                            true,
                            colors,
                            cx.listener(move |shell, _, window, cx| {
                                shell.draft(cx).coauthors.clone().update(cx, |field, cx| {
                                    let existing = field.value().to_string();
                                    if existing
                                        .split(',')
                                        .any(|item| item.trim().eq_ignore_ascii_case(&coauthor))
                                    {
                                        return;
                                    }
                                    let value = if existing.trim().is_empty() {
                                        coauthor.clone()
                                    } else {
                                        format!("{existing}, {coauthor}")
                                    };
                                    field.set_value(value, window, cx);
                                });
                                shell.dismiss(window, cx);
                                shell.run(Command::Changes, window, cx);
                            }),
                        ))
                    })
            }))
            .into_any_element()
    }
}

fn contributor_matches(row: &GitHubContributor, query: &str) -> bool {
    row.login.to_ascii_lowercase().contains(query)
        || row
            .name
            .as_ref()
            .is_some_and(|name| name.to_lowercase().contains(query))
}
