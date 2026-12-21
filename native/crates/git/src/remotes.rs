use crate::{Error, Git};
use desktop_core::{CancelToken, ConfiguredRemote, RemoteInventory, Worktree};
use std::collections::BTreeMap;
use url::Url;

impl Git {
    pub fn remote_inventory(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<RemoteInventory, Error> {
        let output = self.output(
            &worktree.root,
            "remote configuration",
            &[
                "config",
                "--includes",
                "--null",
                "--get-regexp",
                r"^(remote\..+\.[^.]+|url\..+\.(insteadof|pushinsteadof))$",
            ],
            cancel,
        )?;
        if !output.status.success()
            && !(output.status.code() == Some(1)
                && output.stdout.is_empty()
                && output.stderr.is_empty())
        {
            return Err(Error::Git("remote configuration", output.status.code()));
        }
        let mut remotes = BTreeMap::new();
        let mut has_rewrites = false;
        for record in output
            .nul_records()
            .ok_or(Error::Malformed("remote configuration"))?
        {
            // Git writes key<LF>value<NUL>. A later LF belongs to the value.
            let (key, value) = record
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or((record, None), |split| {
                    (&record[..split], Some(&record[split + 1..]))
                });
            if key.starts_with(b"url.") {
                has_rewrites = true;
                continue;
            }
            let Some((name, field)) = std::str::from_utf8(key)
                .ok()
                .and_then(|key| key.strip_prefix("remote."))
                .and_then(|key| key.rsplit_once('.'))
                .filter(|(name, _)| {
                    !name.is_empty()
                        && display_safe(name)
                        && !name.contains([':', '?', '#', '\\'])
                        && !name.chars().any(char::is_whitespace)
                })
            else {
                return Err(Error::Malformed("remote configuration"));
            };
            let remote = remotes.entry(name).or_insert_with(|| ConfiguredRemote {
                name: name.into(),
                ..ConfiguredRemote::default()
            });
            let urls = match field {
                "url" => &mut remote.fetch_urls,
                "pushurl" => &mut remote.push_urls,
                _ => continue,
            };
            match value {
                Some([]) => urls.clear(),
                Some(value) => urls.push(display_endpoint(value)),
                None => return Err(Error::Malformed("remote URL configuration")),
            }
        }
        if !remotes.is_empty() {
            for reference in self.refs(worktree, cancel)? {
                let Some(name) = reference
                    .name
                    .strip_prefix("refs/remotes/")
                    .and_then(|name| name.strip_suffix("/HEAD"))
                else {
                    continue;
                };
                let Some(remote) = remotes.get_mut(name) else {
                    continue;
                };
                let prefix = format!("refs/remotes/{name}/");
                remote.default_branch = reference
                    .symbolic_target
                    .as_deref()
                    .and_then(|target| target.strip_prefix(&prefix))
                    .filter(|branch| *branch != "HEAD" && display_safe(branch))
                    .map(str::to_owned);
            }
        }
        let status = self.status(worktree, cancel)?;
        Ok(RemoteInventory {
            remotes: remotes.into_values().collect(),
            has_rewrites,
            branch: status.branch,
            upstream: status.upstream,
            divergence: status.divergence,
        })
    }
}

fn display_safe(text: &str) -> bool {
    !text.chars().any(|character| {
        character.is_control()
            || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn display_endpoint(bytes: &[u8]) -> String {
    const UNAVAILABLE: &str = "Address unavailable for display";
    let Some(raw) = std::str::from_utf8(bytes)
        .ok()
        .filter(|raw| display_safe(raw) && raw.trim() == *raw)
    else {
        return UNAVAILABLE.into();
    };

    if raw.contains("://") {
        if raw.contains('\\') || raw.chars().any(char::is_whitespace) {
            return UNAVAILABLE.into();
        }
        let Ok(mut url) = Url::parse(raw) else {
            return UNAVAILABLE.into();
        };
        if !matches!(url.scheme(), "http" | "https" | "ssh" | "git" | "file")
            || (url.scheme() != "file" && url.host_str().is_none())
        {
            return UNAVAILABLE.into();
        }
        if url.password().is_some() && url.set_password(None).is_err() {
            return UNAVAILABLE.into();
        }
        if !url.username().is_empty() && url.set_username("").is_err() {
            return UNAVAILABLE.into();
        }
        url.set_query(None);
        url.set_fragment(None);
        return url.into();
    }
    if raw.contains("::") && !raw.contains("]:") {
        return UNAVAILABLE.into();
    }
    let windows_drive =
        matches!(raw.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    if windows_drive {
        return raw.into();
    }
    // Git interprets a colon ahead of the first path separator as scp-style SSH.
    let scp = raw
        .split_once("]:")
        .map(|(authority, path)| (format!("{authority}]"), path))
        .filter(|(authority, _)| authority.contains('[') && !authority.contains(['/', '\\']))
        .or_else(|| {
            raw.split_once(':')
                .map(|(authority, path)| (authority.into(), path))
        });
    if let Some((authority, path)) = scp
        && !authority.contains(['/', '\\'])
    {
        // Parse the authority independently. Never show the SSH username.
        let host = authority.rsplit('@').next().unwrap_or_default();
        if path.is_empty()
            || path.starts_with(':')
            || host.contains(['?', '#', ' '])
            || path
                .split('/')
                .next()
                .is_some_and(|part| part.contains('@'))
        {
            return UNAVAILABLE.into();
        }
        let Ok(host) = url::Host::parse(host) else {
            return UNAVAILABLE.into();
        };
        let shown = path.split(['?', '#']).next().unwrap_or_default();
        if shown.is_empty() {
            return UNAVAILABLE.into();
        }
        return format!("{host}:{shown}");
    }
    raw.into()
}
