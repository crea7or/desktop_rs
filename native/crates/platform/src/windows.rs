use crate::{ACCEPTED, ACTIVATION_LIMIT, FORWARD_TIMEOUT, activation_bytes, decode_activation};
use anyhow::{Context, Result, bail};
use desktop_core::Activation;
use std::{
    ffi::c_void,
    fs::File,
    io::{self, Read, Write},
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_LISTENING, INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_FIRST_PIPE_INSTANCE, GetFileInformationByHandle,
        PIPE_ACCESS_DUPLEX,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_NOWAIT,
            PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PeekNamedPipe,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
    UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_REMOTESESSION, SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    },
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn process_exited(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::ERROR_INVALID_PARAMETER,
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess returns an owned handle on success.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32);
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut exit_code = 0;
    // A recycled PID or an inaccessible process conservatively retains the private run.
    (unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut exit_code) } != 0)
        && exit_code != 259 // STILL_ACTIVE
}

pub struct Address {
    pipe: String,
    sid: String,
}

pub fn address(_: &Path, lease: &File) -> Result<Address> {
    let info = file_information(lease).context("Could not identify the native profile lease")?;
    let sid = current_sid()?;
    let pipe = format!(
        r"\\.\pipe\desktop-native-{sid}-{:x}-{:x}-{:x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    );
    Ok(Address { pipe, sid })
}

pub(super) fn current_sid() -> Result<String> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error()).context("Could not identify the current user");
    }
    // Successful OpenProcessToken transfers ownership of this handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut bytes = 0;
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes) };
    if bytes < size_of::<TOKEN_USER>() as u32 {
        bail!("Windows did not return a user SID");
    }
    let mut buffer = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("Could not read the current user SID");
    }
    // The buffer is aligned and Windows initialized the TOKEN_USER and its SID.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut text = null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error()).context("Could not format the current user SID");
    }
    // The returned allocation is a NUL-terminated Windows string.
    let count = (0..)
        .find(|&offset| unsafe { *text.add(offset) == 0 })
        .unwrap();
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, count) });
    unsafe { LocalFree(text.cast()) };
    Ok(sid)
}

enum Peer {
    Listening,
    Reading(Instant),
    Acknowledged(Instant),
}

pub struct Receiver {
    pipe: File,
    peer: Peer,
}

impl Receiver {
    pub fn new(address: Address) -> Result<Self> {
        Ok(Self {
            pipe: user_pipe(&address.pipe, &address.sid, ACTIVATION_LIMIT as u32)?,
            peer: Peer::Listening,
        })
    }
}

pub(super) fn user_pipe(name: &str, sid: &str, buffer: u32) -> Result<File> {
    let mut descriptor: *mut c_void = null_mut();
    let acl = wide(&format!("D:P(A;;GA;;;{sid})"));
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error())
            .context("Could not build the named pipe access policy");
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let handle = unsafe {
        CreateNamedPipeW(
            wide(name).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            buffer,
            buffer,
            0,
            &attributes,
        )
    };
    let result = if handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error()).context("Could not create the current-user named pipe")
    } else {
        // The pipe handle is an owned file-compatible handle.
        Ok(unsafe { File::from_raw_handle(handle) })
    };
    unsafe { LocalFree(descriptor) };
    result
}

impl Receiver {
    fn disconnect(&mut self) {
        unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
        self.peer = Peer::Listening;
    }

    pub fn poll(&mut self) -> Option<Activation> {
        let now = Instant::now();
        match self.peer {
            Peer::Listening => {
                let status = unsafe { ConnectNamedPipe(self.pipe.as_raw_handle(), null_mut()) };
                if status == 0 {
                    match io::Error::last_os_error()
                        .raw_os_error()
                        .map(|code| code as u32)
                    {
                        Some(ERROR_PIPE_CONNECTED) => {}
                        Some(ERROR_PIPE_LISTENING) => return None,
                        _ => {
                            self.disconnect();
                            return None;
                        }
                    }
                }
                self.peer = Peer::Reading(now);
            }
            Peer::Acknowledged(deadline) => {
                if now >= deadline || peek(&self.pipe).is_err() {
                    self.disconnect();
                }
                return None;
            }
            Peer::Reading(_) => {}
        }
        let mut bytes = [0; ACTIVATION_LIMIT];
        match self.pipe.read(&mut bytes) {
            Ok(length) => {
                let Some(activation) = decode_activation(&bytes[..length]) else {
                    self.disconnect();
                    return None;
                };
                if self.pipe.write_all(&[ACCEPTED]).is_err() {
                    self.disconnect();
                } else {
                    self.peer = Peer::Acknowledged(now + Duration::from_millis(500));
                }
                Some(activation)
            }
            Err(error)
                if error.raw_os_error().map(|code| code as u32) == Some(ERROR_NO_DATA)
                    && matches!(self.peer, Peer::Reading(start) if now.duration_since(start) < Duration::from_millis(500)) =>
            {
                None
            }
            _ => {
                self.disconnect();
                None
            }
        }
    }
}

pub(super) fn peek(file: &File) -> io::Result<u32> {
    let mut count = 0;
    // A null data buffer queries the available byte count without consuming data.
    if unsafe {
        PeekNamedPipe(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut count,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(count)
}

pub fn forward(address: Address, activation: Activation) -> Result<()> {
    let deadline = Instant::now() + FORWARD_TIMEOUT;
    let mut file = loop {
        match File::options().read(true).write(true).open(&address.pipe) {
            Ok(file) => break file,
            Err(error)
                if matches!(
                    error.raw_os_error().map(|code| code as u32),
                    Some(ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY)
                ) && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(20))
            }
            Err(error) => {
                return Err(error).context("The native profile owner could not receive activation");
            }
        }
    };
    file.write_all(&activation_bytes(&activation)?)?;
    while peek(&file).context("The native profile owner closed before acknowledging activation")?
        == 0
    {
        if Instant::now() >= deadline {
            bail!("The native profile owner did not acknowledge activation in time");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let mut byte = [0];
    file.read_exact(&mut byte)?;
    if byte != [ACCEPTED] {
        bail!("The native profile owner returned an invalid activation response");
    }
    Ok(())
}

/// Windows' "Animation effects" setting.
pub fn animations_enabled() -> Option<bool> {
    let mut enabled = 0i32;
    // SPI_GETCLIENTAREAANIMATION writes one BOOL.
    let read = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0)
    };
    (read != 0).then_some(enabled != 0)
}

pub fn is_remote_session() -> Option<bool> {
    // This query is local and does not allocate or receive external input.
    Some(unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0)
}

pub fn report_startup_error(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide(title).as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}
pub(crate) fn directory_identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };
    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let info = file_information(&directory)?;
    let file = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), file))
}

fn file_information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The caller keeps the handle open during the identity query.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(info)
}
