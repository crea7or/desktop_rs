use super::{Result, arguments};
use crate::Git;
use desktop_core::{CancelToken, LfsSetup, Worktree};
use std::io::ErrorKind;

impl Git {
    #[cfg(windows)]
    pub(super) fn download_clone_lfs(
        &self,
        worktree: &Worktree,
        address: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        let list = self.read(&worktree.root, "cloned Git LFS files", &["lfs", "ls-files", "--name-only"], cancel)
            .map_err(|_| "Git could not inspect LFS pointers in the prepared clone. Check that Git LFS is installed.")?;
        if list.is_empty() {
            return Ok(());
        }
        self.configure_lfs(worktree, LfsSetup::Filters, cancel)?;
        let endpoint = format!("{}/info/lfs", address.trim_end_matches('/'));
        let mut args = arguments(&[
            "-c",
            &format!("lfs.url={endpoint}"),
            "-c",
            "lfs.basictransfersonly=true",
            "-c",
            "lfs.standalonetransferagent=",
            "-c",
            "credential.interactive=false",
            "-c",
            "http.sslVerify=true",
            "-c",
            &format!("http.{endpoint}.sslVerify=true"),
        ]);
        let binding = if cancel.native_clone_credentials() {
            let broker_name = tempfile::Builder::new()
                .prefix("desktop-native-peer-")
                .rand_bytes(20)
                .tempdir()
                .map_err(|_| "Could not prepare scoped LFS credentials.")?;
            let nonce = broker_name
                .path()
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("Could not identify the LFS credential request.")?;
            Some(self
                .credentials
                .ok_or("The native credential broker is unavailable.")?(
                address, nonce, cancel,
            )?)
        } else {
            None
        };
        if let Some(binding) = &binding {
            args.extend(super::sync::credential_helper_arguments(
                binding.as_ref(),
                &endpoint,
            ));
        }
        args.extend(arguments(&["lfs", "pull", "origin"]));
        let mut spec = self.local_spec(&worktree.root, &args, None, None, &[]);
        if let Some(binding) = &binding {
            spec.environment.push((
                "GIT_DESKTOP_NATIVE_CREDENTIAL_PIPE".into(),
                binding.pipe_name().into(),
            ));
        }
        spec.timeout = std::time::Duration::from_secs(900);
        spec.environment.extend([
            ("GIT_ASKPASS".into(), "".into()),
            ("GCM_INTERACTIVE".into(), "Never".into()),
        ]);
        let output = self.process.run(&spec, cancel).map_err(|error| {
            if cancel.is_cancelled() {
                "Clone cancelled during LFS download. The destination was left untouched.".into()
            } else {
                super::local_process_error(error)
            }
        })?;
        if output.status.success() {
            return Ok(());
        }
        Err(super::sync::transport_failure(
            &output,
            "Git LFS did not finish downloading objects. The clone was not published. Check access to the repository's LFS endpoint.",
        ))
    }

    pub(super) fn configure_lfs(
        &self,
        worktree: &Worktree,
        setup: LfsSetup,
        cancel: &CancelToken,
    ) -> Result<String> {
        if !self
            .read(
                &worktree.root,
                "Git LFS availability",
                &["lfs", "version"],
                cancel,
            )
            .is_ok_and(|version| version.starts_with(b"git-lfs/"))
        {
            return Err("Git LFS is unavailable for the selected Git executable.".into());
        }
        let (args, success) = match setup {
            LfsSetup::Filters => (
                arguments(&["lfs", "install", "--local", "--skip-repo"]),
                "Installed Git LFS filters in this repository's configuration.",
            ),
            LfsSetup::Hooks => {
                if self
                    .sync_config(worktree, "core.hooksPath", false, cancel)?
                    .is_some()
                {
                    return Err("This repository uses a custom hooks directory. Review its LFS hook integration in Git.".into());
                }
                let hooks = worktree.common_dir.join("hooks");
                match hooks.symlink_metadata() {
                    Ok(metadata)
                        if metadata.is_dir()
                            && hooks.canonicalize().ok().as_ref() == Some(&hooks) => {}
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    _ => {
                        return Err("Git could not verify the repository's hooks directory.".into());
                    }
                }
                for name in ["pre-push", "post-checkout", "post-commit", "post-merge"] {
                    match hooks.join(name).symlink_metadata() {
                        Ok(metadata)
                            if metadata.is_file() && !metadata.file_type().is_symlink() => {}
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        _ => {
                            return Err(
                                "A Git LFS hook points outside the expected file layout.".into()
                            );
                        }
                    }
                }
                (
                    arguments(&["lfs", "update"]),
                    "Updated the repository's Git LFS hooks.",
                )
            }
        };
        let output = self.local_command(&worktree.root, &args, None, None, cancel)?;
        if output.status.success() {
            return Ok(success.into());
        }
        Err(match setup {
            LfsSetup::Filters => "Git LFS could not verify the filter setup. Check existing repository filter settings.",
            LfsSetup::Hooks => "Git LFS could not finish the hook upgrade. Check for custom or partially updated hooks. Git LFS provides manual integration instructions.",
        }.into())
    }
}
