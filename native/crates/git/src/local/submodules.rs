use super::{Result, arguments, checked, local_process_error, sync::transport_failure};
use crate::Git;
use desktop_core::{CancelToken, RemoteEndpoint, Worktree};
use std::{collections::BTreeMap, io::ErrorKind, time::Duration};

impl Git {
    pub(super) fn initialize_clone_submodules(
        &self,
        worktree: &Worktree,
        address: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        let root = &worktree.root;
        match root.join(".gitmodules").symlink_metadata() {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            _ => return Err("The prepared clone has an unsupported submodule manifest.".into()),
        }
        let base = url::Url::parse(&format!("{}/", address.trim_end_matches('/')))
            .map_err(|_| "The parent repository URL is invalid.")?;
        let config = self
            .output(
                root,
                "clone submodule manifest",
                &[
                    "config",
                    "--no-includes",
                    "--file",
                    ".gitmodules",
                    "--null",
                    "--get-regexp",
                    r"^submodule\..+\.(path|url)$",
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if config.status.code() == Some(1) && config.stdout.is_empty() && config.stderr.is_empty() {
            return Ok(());
        }
        if !config.status.success() {
            return Err("Git could not read the submodule manifest in the prepared clone.".into());
        }
        let mut submodules = BTreeMap::new();
        for entry in config
            .stdout
            .split(|&byte| byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let (key, value) = std::str::from_utf8(entry)
                .ok()
                .and_then(|entry| entry.split_once('\n'))
                .filter(|(_, value)| !value.is_empty() && !value.chars().any(char::is_control))
                .ok_or("Git returned an unsupported submodule configuration.")?;
            let (name, field) = key
                .strip_prefix("submodule.")
                .and_then(|key| key.rsplit_once('.'))
                .filter(|(name, _)| {
                    !name.is_empty() && !name.contains('=') && !name.chars().any(char::is_control)
                })
                .ok_or("The prepared clone contains an invalid submodule name.")?;
            let (path, url) = submodules.entry(name).or_insert((None, None));
            let value_slot = if field == "path" { path } else { url };
            if value_slot.replace(value).is_some() {
                return Err("The prepared clone contains duplicate submodule settings.".into());
            }
        }
        let mut args = arguments(&[
            "--literal-pathspecs",
            "-c",
            "credential.interactive=false",
            "-c",
            "submodule.recurse=false",
        ]);
        let mut paths = Vec::new();
        for (name, (path, url)) in submodules {
            let path = path
                .filter(|path| path.split('/').all(desktop_core::valid_clone_folder_name))
                .ok_or("A submodule path is invalid for this clone.")?;
            let entry = self
                .read(
                    root,
                    "submodule index entry",
                    &[
                        "--literal-pathspecs",
                        "ls-files",
                        "--stage",
                        "-z",
                        "--",
                        path,
                    ],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            if !entry.starts_with(b"160000 ")
                || entry.iter().filter(|&&byte| byte == 0).count() != 1
            {
                return Err("A submodule path is not a single pinned Git link.".into());
            }
            let url = url.ok_or("A submodule has no source URL.")?;
            let candidate = if url.starts_with("./") || url.starts_with("../") {
                base.join(url)
            } else {
                url::Url::parse(url)
            }
            .ok()
            .filter(|candidate| candidate.origin() == base.origin())
            .ok_or(
                "Clone can initialize submodules only from the parent repository's HTTPS origin.",
            )?;
            let RemoteEndpoint::Https(candidate) =
                self.remote_endpoint(candidate.as_str(), None, cancel)?
            else {
                return Err("A submodule has a source this clone cannot use.".into());
            };
            checked(self.local_command(
                root,
                &arguments(&[
                    "config",
                    "--local",
                    &format!("submodule.{name}.url"),
                    &candidate,
                ]),
                None,
                None,
                cancel,
            )?)?;
            args.extend(arguments(&[
                "-c",
                &format!("http.{candidate}.sslVerify=true"),
                "-c",
                &format!("http.{candidate}.followRedirects=false"),
            ]));
            paths.push(path);
        }
        if paths.is_empty() {
            return Ok(());
        }
        args.extend(arguments(&[
            "submodule",
            "update",
            "--init",
            "--checkout",
            "--jobs",
            "1",
            "--",
        ]));
        args.extend(paths.iter().copied().map(std::ffi::OsString::from));
        let mut spec = self.local_spec(root, &args, None, None, &[]);
        spec.timeout = Duration::from_secs(900);
        for (key, value) in &mut spec.environment {
            if key == "GIT_ALLOW_PROTOCOL" {
                *value = "https".into();
            }
        }
        spec.environment.extend([
            ("GIT_LFS_SKIP_SMUDGE".into(), "1".into()),
            ("GIT_ASKPASS".into(), "".into()),
            ("GCM_INTERACTIVE".into(), "Never".into()),
        ]);
        let result = self.process.run(&spec, cancel).map_err(|error| {
            if cancel.is_cancelled() {
                "Clone cancelled while initializing submodules. The destination was left untouched."
                    .into()
            } else {
                local_process_error(error)
            }
        })?;
        if !result.status.success() {
            return Err(transport_failure(
                &result,
                "Git could not initialize the submodules. The clone was not published.",
            ));
        }
        let mut status = vec!["--literal-pathspecs", "submodule", "status", "--"];
        status.extend(paths);
        let verified = self
            .read(root, "cloned submodule status", &status, cancel)
            .map_err(|error| error.to_string())?;
        if verified.is_empty()
            || verified
                .split(|&byte| byte == b'\n')
                .filter(|line| !line.is_empty())
                .any(|line| !line.starts_with(b" "))
        {
            return Err(
                "Git could not verify the cloned submodules against their pinned commits.".into(),
            );
        }
        Ok(())
    }
}
