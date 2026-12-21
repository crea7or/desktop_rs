use super::Result;
#[cfg(windows)]
use super::sync::transport_failure;
#[cfg(windows)]
use super::{arguments, checked, git_index_argument};
use crate::Git;
use desktop_core::{CancelToken, CloneRepository};
use std::path::Path;
#[cfg(windows)]
use {desktop_core::RemoteEndpoint, std::io};

impl Git {
    #[cfg(windows)]
    pub fn clone_repository(
        &self,
        target: &Path,
        request: &CloneRepository,
        cancel: &CancelToken,
    ) -> Result<()> {
        if cancel.is_cancelled() {
            return Err("Clone cancelled before creating a repository.".into());
        }
        let parent = target
            .parent()
            .filter(|_| target.is_absolute())
            .ok_or("Choose a new absolute folder inside an existing directory.")?;
        target
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| desktop_core::valid_clone_folder_name(name))
            .ok_or("Enter a valid name for the new clone folder.")?;
        if !target
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return Err("Choose a new clone destination. The existing path was preserved.".into());
        }
        let peer = self.remote_endpoint(
            request
                .source
                .to_str()
                .ok_or("Enter a valid clone source.")?,
            None,
            cancel,
        )?;
        if let RemoteEndpoint::Disk(path) = &peer
            && target.starts_with(path)
        {
            return Err("Choose a clone directory outside the source repository.".into());
        }
        if (request.download_lfs || request.initialize_submodules)
            && !matches!(peer, RemoteEndpoint::Https(_))
        {
            return Err("These clone options require a direct HTTPS source.".into());
        }
        let rewrites = self
            .output(
                parent,
                "clone URL configuration",
                &[
                    "config",
                    "--includes",
                    "--null",
                    "--get-regexp",
                    r"^url\..+\.(insteadof|pushinsteadof)$",
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if rewrites.status.code() != Some(1)
            || !rewrites.stdout.is_empty()
            || !rewrites.stderr.is_empty()
        {
            return Err(
                "This preview requires a direct clone source without URL rewrite rules.".into(),
            );
        }
        let staging = tempfile::Builder::new()
            .prefix("desktop-native-clone-")
            .tempdir_in(parent)
            .map_err(|_| "Could not create a private clone directory.")?;
        let mut args = arguments(&[
            "clone",
            "--progress",
            "--no-local",
            "--no-tags",
            "--no-recurse-submodules",
            "--template=",
            "--origin",
            "origin",
        ]);
        if let Some(branch) = &request.branch {
            let reference = format!("refs/heads/{branch}");
            if branch.is_empty()
                || branch.starts_with('-')
                || self
                    .read(
                        parent,
                        "clone branch format",
                        &["check-ref-format", &reference],
                        cancel,
                    )
                    .is_err()
            {
                return Err("Enter an existing branch name for the clone.".into());
            }
            args.extend(arguments(&["--branch", branch]));
        }
        let destination = git_index_argument(staging.path());
        let result = self
            .transport_command(parent, (&peer, None), &args, &[destination], None, cancel)
            .map_err(|error| {
                if cancel.is_cancelled() {
                    "Clone cancelled. The destination was left untouched.".into()
                } else {
                    error
                }
            })?;
        if !result.status.success() {
            return Err(transport_failure(
                &result,
                "Git could not clone the selected repository. Verify the source and branch and try again.",
            ));
        }
        let mut restore_route = arguments(&["config", "--local", "remote.origin.url"]);
        restore_route.push(match &peer {
            RemoteEndpoint::Disk(path) => git_index_argument(path),
            RemoteEndpoint::Https(url) | RemoteEndpoint::Ssh(url) => url.into(),
        });
        checked(self.local_command(staging.path(), &restore_route, None, None, cancel)?)?;
        if cancel.native_clone_credentials() && matches!(&peer, RemoteEndpoint::Https(_)) {
            checked(self.local_command(
                staging.path(),
                &arguments(&[
                    "config",
                    "--local",
                    "desktop-native.credentialHelper",
                    "native",
                ]),
                None,
                None,
                cancel,
            )?)?;
        }
        let worktree = self
            .discover(staging.path(), cancel)
            .map_err(|error| error.to_string())?;
        let status = self
            .status(&worktree, cancel)
            .map_err(|error| error.to_string())?;
        if cancel.is_cancelled()
            || request
                .branch
                .as_ref()
                .is_some_and(|branch| status.branch.as_ref() != Some(branch))
        {
            return Err(
                "The cloned branch could not be verified. No repository was published.".into(),
            );
        }
        if request.download_lfs
            && let RemoteEndpoint::Https(address) = &peer
        {
            self.download_clone_lfs(&worktree, address, cancel)?;
        }
        if request.initialize_submodules
            && let RemoteEndpoint::Https(address) = &peer
        {
            self.initialize_clone_submodules(&worktree, address, cancel)?;
        }
        if cancel.is_cancelled() {
            return Err("Clone cancelled. The destination was left untouched.".into());
        }
        if parent.canonicalize().ok().as_deref() != Some(parent) {
            return Err(
                "The destination directory moved before the clone could be published.".into(),
            );
        }
        // Windows directory rename refuses an existing destination. The prepared
        // clone is on the same volume, so no file-by-file publication is needed.
        std::fs::rename(staging.path(), target)
            .map_err(|_| "Could not publish the clone without replacing the destination.")?;
        let _ = staging.keep();
        Ok(())
    }

    #[cfg(not(windows))]
    pub fn clone_repository(
        &self,
        _target: &Path,
        _request: &CloneRepository,
        _cancel: &CancelToken,
    ) -> Result<()> {
        Err("Local clone publication is available on Windows in this preview.".into())
    }
}
