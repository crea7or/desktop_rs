use anyhow::{Context, Result};
#[cfg(windows)]
pub mod check_toast;
#[cfg(windows)]
mod credentials;
#[cfg(windows)]
pub use credentials::{
    bind_credentials, credential_helper, delete_copilot_secret, delete_github_secret,
    read_copilot_secret, read_github_secret, write_copilot_secret, write_github_secret,
};
mod launch;
mod process;
#[cfg(windows)]
mod proxy;
#[cfg(windows)]
mod spelling;
mod tools;
mod trash;
mod watch;
use desktop_core::Activation;
pub use launch::{launch_copilot_app, launch_editor, launch_terminal, system_curl};
pub use process::{GitExecutable, NativeProcess, resolve_git};
#[cfg(windows)]
pub use proxy::system_proxy;
#[cfg(windows)]
pub use spelling::system_spelling;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
};
pub use tools::installed_tools;
pub use trash::recycle_file;
pub use watch::watch_worktree;
#[cfg(windows)]
pub use windows::process_exited;

pub fn directory_identity(path: &Path) -> std::io::Result<[u8; 16]> {
    let (volume, file) = host::directory_identity(path)?;
    let mut identity = [0; 16];
    identity[..8].copy_from_slice(&volume.to_le_bytes());
    identity[8..].copy_from_slice(&file.to_le_bytes());
    Ok(identity)
}

#[cfg(windows)]
mod windows;

#[cfg(unix)]
mod unix;

#[cfg(unix)]
use unix as host;
#[cfg(windows)]
use windows as host;

pub struct Paths {
    pub profile: PathBuf,
    pub cache: PathBuf,
    pub resources: PathBuf,
}

impl Paths {
    pub fn resolve(profile: Option<PathBuf>, executable: &Path) -> Result<Self> {
        let directories = directories::ProjectDirs::from("org", "DesktopNative", "Desktop Native")
            .context("No user application-data directory is available")?;
        let cache = profile
            .as_ref()
            .map(|path| path.join("cache"))
            .unwrap_or_else(|| directories.cache_dir().to_owned());
        let profile = profile.unwrap_or_else(|| directories.data_local_dir().to_owned());
        let resources = executable
            .parent()
            .context("Cannot find the native executable directory")?
            .join("resources");
        Ok(Self {
            profile,
            cache,
            resources,
        })
    }

    pub fn resource(&self, known_name: Resource) -> Result<Vec<u8>> {
        fs::read(self.resources.join(known_name.filename())).context(
            "A required native resource is missing or unreadable. Restore the resources folder next to the executable.",
        )
    }
}

#[derive(Clone, Copy)]
pub enum Resource {
    RefreshIcon,
}

impl Resource {
    pub fn filename(self) -> &'static str {
        match self {
            Self::RefreshIcon => "refresh.svg",
        }
    }
}

pub enum Instance {
    Owner(Owner),
    Forwarded,
}

pub struct Owner {
    // Release the receiver before the lease, including during unwind.
    receiver: host::Receiver,
    _lease: File,
}

fn open_profile_lease(profile: &Path) -> Result<File> {
    fs::create_dir_all(profile).context("Could not create the native profile directory")?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(profile.join("instance.lock"))
        .context("Could not open the native profile lease")
}

pub fn lock_profile_for_maintenance(profile: &Path) -> Result<File> {
    let lease = open_profile_lease(profile)?;
    match lease.try_lock() {
        Ok(()) => Ok(lease),
        Err(TryLockError::WouldBlock) => {
            anyhow::bail!("Quit Desktop Native before importing into this profile.")
        }
        Err(TryLockError::Error(error)) => Err(error).context("Could not lock the native profile"),
    }
}

impl Instance {
    pub fn elect(profile: &Path) -> Result<Self> {
        Self::elect_with(profile, Activation::ShowWindow)
    }

    pub fn elect_with(profile: &Path, activation: Activation) -> Result<Self> {
        if !matches!(activation, Activation::OpenRepository(_))
            && decode_activation(&activation_bytes(&activation)?).is_none()
        {
            anyhow::bail!("The native activation request is invalid.");
        }
        let lease = open_profile_lease(profile)?;
        let address = host::address(profile, &lease)?;
        match lease.try_lock() {
            Ok(()) => Ok(Self::Owner(Owner {
                receiver: host::Receiver::new(address)?,
                _lease: lease,
            })),
            Err(TryLockError::WouldBlock) => {
                host::forward(address, activation)?;
                Ok(Self::Forwarded)
            }
            Err(TryLockError::Error(error)) => {
                Err(error).context("Could not lock the native profile")
            }
        }
    }
}

impl Owner {
    pub fn poll(&mut self) -> Option<Activation> {
        self.receiver.poll()
    }
}

/// Whether the desktop's settings allow animations in application windows; `None` where they
/// can't be read.
pub fn animations_enabled() -> Option<bool> {
    host::animations_enabled()
}

pub fn is_remote_session() -> Option<bool> {
    host::is_remote_session()
}

pub fn report_startup_error(title: &Path, message: &str) {
    host::report_startup_error(&title.to_string_lossy(), message);
}

const ACTIVATION_LIMIT: usize = 16 * 1024;
const ACCEPTED: u8 = 0x41;
const FORWARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn activation_bytes(activation: &Activation) -> Result<Vec<u8>> {
    let mut bytes =
        serde_json::to_vec(activation).context("Could not encode this native activation")?;
    if bytes.len() >= ACTIVATION_LIMIT {
        anyhow::bail!("The native activation exceeds the supported size.");
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn decode_activation(bytes: &[u8]) -> Option<Activation> {
    let payload = bytes.strip_suffix(b"\n")?;
    if payload.contains(&b'\n') {
        return None;
    }
    let activation = serde_json::from_slice(payload).ok()?;
    match &activation {
        Activation::ShowWindow => Some(activation),
        Activation::OpenRepository(path) if path.is_absolute() => Some(activation),
        Activation::OpenCheckNotice(tag) if desktop_core::valid_check_notice_tag(tag) => {
            Some(activation)
        }
        Activation::OpenGitHub(link)
            if link.valid_target()
                && link.repository.origin.starts_with("https://")
                && link.repository.origin.len() <= 1024
                && !link.repository.owner.is_empty()
                && !link.repository.name.is_empty() =>
        {
            Some(activation)
        }
        Activation::CloneRepository { url, branch }
            if !url.is_empty()
                && url.len() <= 4096
                && !url.chars().any(char::is_control)
                && branch.as_ref().is_none_or(|value| {
                    !value.is_empty()
                        && value.len() <= 512
                        && !value
                            .chars()
                            .any(|ch| ch.is_control() || ch.is_whitespace())
                }) =>
        {
            Some(activation)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn notification_activation_accepts_only_the_local_notice_tag() -> Result<()> {
        let activation = Activation::OpenCheckNotice("check-42-1234567890".into());
        assert_eq!(
            decode_activation(&activation_bytes(&activation)?),
            Some(activation)
        );
        for tag in [
            "check-42",
            "check-42-1?pr=9",
            "check-42-1/../other",
            "check--1",
        ] {
            assert!(
                decode_activation(&activation_bytes(&Activation::OpenCheckNotice(tag.into()))?)
                    .is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn forwards_once_while_owner_initializes_and_releases_after_drop() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let Instance::Owner(mut owner) = Instance::elect(profile.path())? else {
            anyhow::bail!("First invocation did not become owner");
        };
        let path = profile.path().to_owned();
        let client = thread::spawn(move || {
            Instance::elect(&path).map(|instance| matches!(instance, Instance::Forwarded))
        });
        thread::sleep(Duration::from_millis(80));
        let start = Instant::now();
        let mut delivered = 0;
        while !client.is_finished() && start.elapsed() < FORWARD_TIMEOUT {
            if owner.poll() == Some(Activation::ShowWindow) {
                delivered += 1;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(client.join().expect("client panicked")?);
        assert_eq!(delivered, 1);
        assert_eq!(owner.poll(), None);
        drop(owner);
        assert!(matches!(
            Instance::elect(profile.path())?,
            Instance::Owner(_)
        ));
        Ok(())
    }

    #[test]
    fn forwards_exact_repository_intent_and_rejects_unframed_requests() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let expected = Activation::OpenRepository(profile.path().join("folder with spaces"));
        let Instance::Owner(mut owner) = Instance::elect(profile.path())? else {
            anyhow::bail!("First invocation did not become owner");
        };
        let absolute = profile.path().to_owned();
        let request = expected.clone();
        let client = thread::spawn(move || Instance::elect_with(&absolute, request));
        let start = Instant::now();
        let mut result = None;
        while !client.is_finished() && start.elapsed() < FORWARD_TIMEOUT {
            if let Some(activation) = owner.poll() {
                assert!(result.replace(activation).is_none());
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            client.join().expect("client panicked")?,
            Instance::Forwarded
        ));
        assert_eq!(result, Some(expected));
        assert!(decode_activation(b"\"ShowWindow\"\n\"ShowWindow\"\n").is_none());
        assert!(
            decode_activation(&activation_bytes(&Activation::OpenRepository(
                "relative".into()
            ))?)
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn installed_resource_location_is_executable_relative() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let paths = Paths::resolve(
            Some(sandbox.path().join("profile")),
            &sandbox.path().join("app.exe"),
        )?;
        assert_eq!(paths.cache, paths.profile.join("cache"));
        assert!(paths.resource(Resource::RefreshIcon).is_err());
        fs::create_dir(&paths.resources)?;
        fs::write(
            paths.resources.join(Resource::RefreshIcon.filename()),
            b"test",
        )?;
        assert_eq!(paths.resource(Resource::RefreshIcon)?, b"test");
        Ok(())
    }
}
