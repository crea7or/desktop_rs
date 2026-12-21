use super::{Result, arguments, checked, git_index_argument};
use crate::Git;
use desktop_core::{
    CancelToken, LocalOutcome, RemoteEdit, RemoteEditReview, RemoteEndpoint, Status, Worktree,
};
use sha2::{Digest, Sha256};

impl Git {
    pub fn review_remote_edit(
        &self,
        worktree: &Worktree,
        mut edit: RemoteEdit,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<RemoteEditReview> {
        self.expect_local(worktree, expected, cancel)?;
        let inventory = self
            .remote_inventory(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let read = |local| {
            let mode = if local { "--local" } else { "--includes" };
            let output = self
                .output(
                    &worktree.root,
                    "remote editing scope",
                    &[
                        "config",
                        mode,
                        "--null",
                        "--get-regexp",
                        r"^(remote\.|branch\.)",
                    ],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            if !output.status.success()
                && !(output.status.code() == Some(1)
                    && output.stdout.is_empty()
                    && output.stderr.is_empty())
            {
                return Err("Git could not read remote configuration for review.".to_owned());
            }
            Ok(output.stdout)
        };
        let effective = read(false)?;
        let local = read(true)?;
        let name = edit.name();
        let exists = inventory.remotes.iter().find(|remote| remote.name == name);
        let refs = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let candidate = match &edit {
            RemoteEdit::Add { name, .. } => Some(name.as_str()),
            RemoteEdit::Rename { new_name, .. } => Some(new_name.as_str()),
            _ => None,
        };
        if let Some(candidate) = candidate {
            let probe = format!("refs/remotes/{candidate}/check");
            if candidate.is_empty()
                || candidate.starts_with('-')
                || self
                    .read(
                        &worktree.root,
                        "remote name",
                        &["check-ref-format", &probe],
                        cancel,
                    )
                    .is_err()
            {
                return Err("Enter a valid remote name.".into());
            }
            if inventory
                .remotes
                .iter()
                .any(|remote| same_namespace(&remote.name, candidate))
                || refs.iter().any(|reference| {
                    reference
                        .name
                        .strip_prefix("refs/remotes/")
                        .is_some_and(|tracking| same_namespace(tracking, candidate))
                })
            {
                return Err("The new name already has a remote or tracking namespace.".into());
            }
        }
        let prefix = format!("refs/remotes/{name}/");
        let affected = |key: &[u8], value: &[u8]| {
            key.strip_prefix(b"remote.")
                .and_then(|rest| rest.rsplitn(2, |byte| *byte == b'.').nth(1))
                == Some(name.as_bytes())
                || key
                    .strip_prefix(b"branch.")
                    .and_then(|rest| rest.strip_suffix(b".remote"))
                    .is_some()
                    && value == name.as_bytes()
        };
        let scoped = |bytes: &[u8]| {
            bytes
                .split(|byte| *byte == 0)
                .filter_map(|entry| {
                    let split = entry.iter().position(|byte| *byte == b'\n')?;
                    affected(&entry[..split], &entry[split + 1..]).then(|| entry.to_vec())
                })
                .collect::<Vec<_>>()
        };
        let settings = scoped(&effective);
        let mut address = None;
        let mut exact_address = None;
        let mut address_count = None;
        if !matches!(edit, RemoteEdit::Add { .. }) {
            let remote = exists.ok_or("The remote is no longer configured.")?;
            if settings != scoped(&local) {
                return Err("This remote or its tracking branches use inherited settings. Edit those settings in Git.".into());
            }
            if let RemoteEdit::RemoveUrl { push, index, .. } = edit {
                let values = self.configured_remote_urls(worktree, name, push, cancel)?;
                if !push && values.len() <= 1 {
                    return Err("Keep at least one fetch URL. Remove the remote to remove its last fetch URL.".into());
                }
                let raw = values
                    .get(index)
                    .ok_or("The selected address is no longer configured.")?;
                let display = if push {
                    &remote.push_urls
                } else {
                    &remote.fetch_urls
                };
                if values.iter().filter(|value| *value == raw).count() != 1
                    || self.remote_endpoint(raw, Some(worktree), cancel).is_err()
                {
                    return Err("This address is duplicated, unavailable or contains unsupported data. Remove it with Git.".into());
                }
                address = display.get(index).cloned();
                exact_address = Some(raw.clone());
                address_count = Some(values.len() - 1);
            } else if let RemoteEdit::AppendUrl { push, .. } = edit {
                let values = self.configured_remote_urls(worktree, name, push, cancel)?;
                address_count = Some(values.len() + 1);
            } else if matches!(
                edit,
                RemoteEdit::SetFetch { .. } | RemoteEdit::SetPush { .. }
            ) {
                let push = matches!(edit, RemoteEdit::SetPush { .. });
                if !push && remote.fetch_urls.is_empty() {
                    return Err("Add a fetch URL to this remote first.".into());
                }
            }
        }
        if matches!(edit, RemoteEdit::Rename { .. } | RemoteEdit::Remove { .. }) {
            for entry in effective.split(|byte| *byte == 0) {
                let Some(split) = entry.iter().position(|byte| *byte == b'\n') else {
                    continue;
                };
                let key = &entry[..split];
                let value = &entry[split + 1..];
                if let Some(remote) = std::str::from_utf8(key)
                    .ok()
                    .and_then(|key| key.strip_prefix("remote.")?.strip_suffix(".fetch"))
                {
                    let standard = format!("+refs/heads/*:refs/remotes/{remote}/*");
                    if value != standard.as_bytes() {
                        return Err(
                            "Use Git to rename or remove remotes with custom fetch mappings."
                                .into(),
                        );
                    }
                }
                if value == name.as_bytes()
                    && (key == b"remote.pushdefault"
                        || key.starts_with(b"branch.") && key.ends_with(b".pushremote"))
                {
                    return Err("Review the configured push defaults in Git before renaming or removing this remote.".into());
                }
            }
        }
        let tracking_refs = refs
            .iter()
            .filter(|reference| reference.name.starts_with(&prefix))
            .count();
        let tracking_branches = settings
            .iter()
            .filter_map(|entry| {
                let split = entry.iter().position(|byte| *byte == b'\n')?;
                std::str::from_utf8(&entry[..split])
                    .ok()?
                    .strip_prefix("branch.")?
                    .strip_suffix(".remote")
                    .map(str::to_owned)
            })
            .collect();
        let mut hash = Sha256::new();
        hash.update(&effective);
        hash.update([0]);
        hash.update(&local);
        for reference in &refs {
            hash.update(reference.name.as_bytes());
            hash.update([0]);
            hash.update(reference.object.as_str().as_bytes());
            hash.update([0]);
            if let Some(target) = &reference.symbolic_target {
                hash.update(target.as_bytes());
            }
            hash.update([0]);
        }
        match &mut edit {
            RemoteEdit::Add { peer, .. }
            | RemoteEdit::SetFetch { peer, .. }
            | RemoteEdit::SetPush { peer, .. }
            | RemoteEdit::AppendUrl { peer, .. } => {
                *peer = match self.remote_endpoint(
                    peer.to_str().ok_or("Enter a valid remote address.")?,
                    Some(worktree),
                    cancel,
                )? {
                    RemoteEndpoint::Disk(path) => path,
                    RemoteEndpoint::Https(url) | RemoteEndpoint::Ssh(url) => url.into(),
                };
            }
            RemoteEdit::Rename { .. }
            | RemoteEdit::Remove { .. }
            | RemoteEdit::RemoveUrl { .. } => {}
        }
        self.expect_local(worktree, expected, cancel)?;
        Ok(RemoteEditReview {
            edit,
            basis: hash.finalize().into(),
            tracking_refs,
            tracking_branches,
            address,
            exact_address,
            address_count,
        })
    }

    pub(super) fn edit_remote(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &RemoteEditReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match self.review_remote_edit(worktree, review.edit.clone(), expected, cancel) {
            Ok(current) if current == *review => {}
            Ok(_) => {
                return LocalOutcome::Refused(
                    "Remote settings or refs changed. Review the edit again.".into(),
                );
            }
            Err(error) => return LocalOutcome::Refused(error),
        }
        let args = match &review.edit {
            RemoteEdit::Add { name, peer } => {
                let mut args = arguments(&["remote", "add", "--", name]);
                args.push(git_index_argument(peer));
                args
            }
            RemoteEdit::SetFetch { name, peer } => {
                let mut args = arguments(&["remote", "set-url", "--", name]);
                args.push(git_index_argument(peer));
                args
            }
            RemoteEdit::SetPush { name, peer } => {
                let mut args = arguments(&["remote", "set-url", "--push", "--", name]);
                args.push(git_index_argument(peer));
                args
            }
            RemoteEdit::AppendUrl { name, push, peer } => {
                let values = self.configured_remote_urls(worktree, name, *push, cancel);
                let value = git_index_argument(peer);
                if values
                    .as_ref()
                    .is_ok_and(|values| values.iter().any(|previous| value == previous.as_str()))
                {
                    return LocalOutcome::Refused("This address is already configured.".into());
                }
                if let Err(error) = values {
                    return LocalOutcome::Refused(error);
                }
                let mut args =
                    arguments(&["config", "--local", "--add", &remote_url_key(name, *push)]);
                args.push(value);
                args
            }
            RemoteEdit::RemoveUrl { name, push, .. } => {
                let Some(raw) = review.exact_address.as_deref() else {
                    return LocalOutcome::Refused(
                        "The selected address is no longer configured.".into(),
                    );
                };
                arguments(&[
                    "config",
                    "--local",
                    "--fixed-value",
                    "--unset",
                    &remote_url_key(name, *push),
                    raw,
                ])
            }
            RemoteEdit::Rename { name, new_name } => {
                arguments(&["remote", "rename", "--no-progress", "--", name, new_name])
            }
            RemoteEdit::Remove { name } => arguments(&["remote", "remove", "--", name]),
        };
        let result = self
            .local_command(&worktree.root, &args, None, None, cancel)
            .and_then(checked);
        let verify = CancelToken::default();
        let refreshed = self.remote_inventory(worktree, &verify);
        if result.is_err() || refreshed.is_err() {
            return LocalOutcome::Inspect("Git could not verify the remote edit. Inspect the refreshed configuration and tracking refs before trying again.".into());
        }
        let refreshed = refreshed.unwrap();
        let named = |name: &str| refreshed.remotes.iter().any(|remote| remote.name == name);
        let matches_endpoint = |name: &str, push, peer: &std::path::Path, last| {
            self.configured_remote_urls(worktree, name, push, &verify)
                .ok()
                .is_some_and(|values| {
                    let value = if last { values.last() } else { values.first() };
                    value.is_some_and(|value| git_index_argument(peer) == value.as_str())
                })
        };
        let observed = match &review.edit {
            RemoteEdit::Add { name, peer } | RemoteEdit::SetFetch { name, peer } => {
                matches_endpoint(name, false, peer, false)
            }
            RemoteEdit::SetPush { name, peer } => matches_endpoint(name, true, peer, false),
            RemoteEdit::AppendUrl { name, push, peer } => {
                matches_endpoint(name, *push, peer, true)
                    && self
                        .configured_remote_urls(worktree, name, *push, &verify)
                        .ok()
                        .map(|values| values.len())
                        == review.address_count
            }
            RemoteEdit::RemoveUrl { name, push, .. } => {
                self.configured_remote_urls(worktree, name, *push, &verify)
                    .ok()
                    .map(|values| values.len())
                    == review.address_count
            }
            RemoteEdit::Rename { name, new_name } => !named(name) && named(new_name),
            RemoteEdit::Remove { name } => !named(name),
        };
        if observed {
            LocalOutcome::Applied(match &review.edit {
                RemoteEdit::Add { name, .. } => format!("Added remote {name}."),
                RemoteEdit::SetFetch { name, .. } => format!("Updated the fetch URL for {name}."),
                RemoteEdit::SetPush { name, .. } => format!("Updated the push URL for {name}."),
                RemoteEdit::AppendUrl { name, .. } => format!("Added a URL for {name}."),
                RemoteEdit::RemoveUrl { name, .. } => {
                    format!("Removed the selected URL for {name}.")
                }
                RemoteEdit::Rename { name, new_name } => {
                    format!("Renamed remote {name} to {new_name}.")
                }
                RemoteEdit::Remove { name } => format!("Removed remote {name}."),
            })
        } else {
            LocalOutcome::Inspect(
                "Git finished the remote edit. The refreshed state needs inspection.".into(),
            )
        }
    }

    fn configured_remote_urls(
        &self,
        worktree: &Worktree,
        remote: &str,
        push: bool,
        cancel: &CancelToken,
    ) -> Result<Vec<String>> {
        let output = self
            .output(
                &worktree.root,
                "reviewed remote addresses",
                &[
                    "config",
                    "--local",
                    "--null",
                    "--get-all",
                    &remote_url_key(remote, push),
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if output.status.code() == Some(1) && output.stdout.is_empty() {
            return Ok(Vec::new());
        }
        if !output.status.success() {
            return Err("Git could not read the configured address list.".into());
        }
        output
            .stdout
            .strip_suffix(&[0])
            .ok_or("Git returned an incomplete address list.")?
            .split(|&byte| byte == 0)
            .map(|value| {
                std::str::from_utf8(value)
                    .map(str::to_owned)
                    .map_err(|_| "Git returned an address that can't be edited here.".into())
            })
            .collect()
    }
}

fn remote_url_key(name: &str, push: bool) -> String {
    let field = if push { "pushurl" } else { "url" };
    format!("remote.{name}.{field}")
}
fn same_namespace(first: &str, second: &str) -> bool {
    first == second
        || first
            .strip_prefix(second)
            .is_some_and(|suffix| suffix.starts_with('/'))
        || second
            .strip_prefix(first)
            .is_some_and(|suffix| suffix.starts_with('/'))
}
