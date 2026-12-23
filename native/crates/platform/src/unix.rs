use crate::{ACCEPTED, ACTIVATION_LIMIT, FORWARD_TIMEOUT, activation_bytes, decode_activation};
use anyhow::{Context, Result, bail};
use desktop_core::Activation;
use std::{
    fs::{self, DirBuilder, File},
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub struct Address(PathBuf);

pub fn address(profile: &Path, _: &File) -> Result<Address> {
    let path = profile.join("activation");
    match DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(error).context("Could not create the private activation directory");
        }
    }
    let metadata = fs::symlink_metadata(&path)?;
    // geteuid refers to the process identity used by filesystem access checks.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        bail!("The activation directory must be private to the current user");
    }
    Ok(Address(path.canonicalize()?.join("socket")))
}

pub struct Receiver {
    listener: UnixListener,
    path: PathBuf,
    peer: Option<(UnixStream, Instant, Vec<u8>)>,
}

impl Receiver {
    pub fn new(Address(path): Address) -> Result<Self> {
        // Only the holder of the profile lease may remove an abandoned socket.
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).context("Could not remove the abandoned activation socket");
            }
        }
        let listener =
            UnixListener::bind(&path).context("Could not bind the private activation socket")?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            path,
            peer: None,
        })
    }

    pub fn poll(&mut self) -> Option<Activation> {
        if self.peer.is_none() {
            let (stream, _) = self.listener.accept().ok()?;
            stream.set_nonblocking(true).ok()?;
            self.peer = Some((
                stream,
                Instant::now() + Duration::from_millis(500),
                Vec::new(),
            ));
        }
        let (mut stream, deadline, mut payload) = self.peer.take()?;
        let mut bytes = [0; 4096];
        loop {
            match stream.read(&mut bytes) {
                Ok(0) => return None,
                Ok(length) if payload.len() + length <= ACTIVATION_LIMIT => {
                    payload.extend_from_slice(&bytes[..length]);
                    if payload.contains(&b'\n') {
                        let activation = decode_activation(&payload)?;
                        let _ = stream.write_all(&[ACCEPTED]);
                        return Some(activation);
                    }
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    self.peer = Some((stream, deadline, payload));
                    return None;
                }
                _ => return None,
            }
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn forward(Address(path): Address, activation: Activation) -> Result<()> {
    let deadline = Instant::now() + FORWARD_TIMEOUT;
    let mut stream = loop {
        match UnixStream::connect(&path) {
            Ok(stream) => break stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(20))
            }
            Err(error) => {
                return Err(error).context("The native profile owner could not receive activation");
            }
        }
    };
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    stream.set_read_timeout(Some(remaining))?;
    stream.set_write_timeout(Some(remaining))?;
    stream.write_all(&activation_bytes(&activation)?)?;
    let mut byte = [0];
    stream
        .read_exact(&mut byte)
        .context("The native profile owner did not acknowledge activation")?;
    if byte != [ACCEPTED] {
        bail!("The native profile owner returned an invalid activation response");
    }
    Ok(())
}

pub fn animations_enabled() -> Option<bool> {
    None
}

pub fn is_remote_session() -> Option<bool> {
    None
}

pub fn report_startup_error(_: &str, _: &str) {}
pub(crate) fn directory_identity(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}
