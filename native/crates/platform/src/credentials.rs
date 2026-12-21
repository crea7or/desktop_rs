use crate::windows::{current_sid, peek, user_pipe};
use desktop_core::{CancelToken, Credential, CredentialBinding, Secret};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING},
    Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW,
        CredFree, CredReadW, CredWriteW,
    },
    System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe},
};

const PREFIX: &str = r"\\.\pipe\desktop-native-credential-";
const BUFFER: usize = 8192;
const POLL: Duration = Duration::from_millis(20);

struct Binding {
    name: String,
    helper: PathBuf,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl CredentialBinding for Binding {
    fn pipe_name(&self) -> &str {
        &self.name
    }
    fn helper_program(&self) -> &Path {
        &self.helper
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn bind_credentials(
    endpoint: &str,
    nonce: &str,
    cancel: &CancelToken,
) -> Result<Box<dyn CredentialBinding>, String> {
    let scope = Scope::parse(endpoint).ok_or("The HTTPS credential scope is invalid.")?;
    let suffix = nonce
        .strip_prefix("desktop-native-peer-")
        .filter(|suffix| {
            (16..=64).contains(&suffix.len())
                && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .ok_or("Could not identify the Git credential request.")?;
    let name = format!("{PREFIX}{suffix}");
    let helper =
        std::env::current_exe().map_err(|_| "Could not locate the Git credential helper.")?;
    let sid = current_sid().map_err(|_| "Could not identify the current Windows account.")?;
    let pipe = user_pipe(&name, &sid, BUFFER as u32)
        .map_err(|_| "Could not start the Git credential broker.")?;
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = cancel.clone();
    let worker = thread::spawn({
        let stop = Arc::clone(&stop);
        move || {
            serve(pipe, scope, &cancel, || {
                stop.load(Ordering::Acquire) || cancel.is_cancelled()
            })
        }
    });
    Ok(Box::new(Binding {
        name,
        helper,
        stop,
        worker: Some(worker),
    }))
}

fn serve(mut pipe: File, scope: Scope, cancel: &CancelToken, stop: impl Fn() -> bool) {
    let mut offered = None;
    while !stop() {
        let connected = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), null_mut()) };
        if connected == 0 {
            match io::Error::last_os_error()
                .raw_os_error()
                .map(|code| code as u32)
            {
                Some(ERROR_PIPE_CONNECTED) => {}
                Some(ERROR_PIPE_LISTENING | ERROR_NO_DATA) => {
                    thread::sleep(POLL);
                    continue;
                }
                _ => break,
            }
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        while !stop() && Instant::now() < deadline {
            match peek(&pipe) {
                Ok(0) => thread::sleep(POLL),
                Ok(available) if available as usize <= BUFFER => {
                    let mut bytes = [0; BUFFER];
                    if let Ok(length) = pipe.read(&mut bytes) {
                        handle(
                            &mut pipe,
                            &scope,
                            &bytes[..length],
                            cancel,
                            &stop,
                            &mut offered,
                        );
                        bytes.fill(0);
                        std::hint::black_box(&bytes);
                        // The client acknowledges receipt by closing its handle.
                        let deadline = Instant::now() + Duration::from_millis(300);
                        while !stop() && Instant::now() < deadline && peek(&pipe).is_ok() {
                            thread::sleep(POLL);
                        }
                    }
                    break;
                }
                _ => break,
            }
        }
        unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
    }
}

fn handle(
    pipe: &mut File,
    scope: &Scope,
    bytes: &[u8],
    cancel: &CancelToken,
    stop: &impl Fn() -> bool,
    offered: &mut Option<Credential>,
) {
    let Some(request) = Request::parse(bytes).filter(|request| scope.matches(request)) else {
        let _ = pipe.write_all(b"quit=true\n\n");
        return;
    };
    let interaction = cancel.credentials();
    if let Some((endpoint, fixed)) = cancel.pinned_credential() {
        if request.action == "get"
            && endpoint.trim_end_matches('/') == scope.endpoint
            && request.path.trim_end_matches('/') == scope.path
            && request
                .account
                .is_none_or(|account| account.eq_ignore_ascii_case(&fixed.account))
            && fixed.is_valid()
            && !stop()
        {
            let mut reply = format!("username={}\npassword=", fixed.account).into_bytes();
            reply.extend_from_slice(fixed.password.bytes());
            reply.extend_from_slice(b"\n\n");
            let _ = pipe.write_all(Secret::new(reply).bytes());
        } else if matches!(request.action, "store" | "erase") {
            let _ = pipe.write_all(b"\n");
        } else {
            let _ = pipe.write_all(b"quit=true\n\n");
        }
        return;
    }
    match request.action {
        "get" => {
            let credential = if offered.is_some()
                || interaction.is_some_and(|interaction| interaction.rejected(&scope.endpoint))
            {
                None
            } else {
                interaction
                    .and_then(|interaction| interaction.cached(&scope.endpoint, request.account))
                    .or_else(|| read_vault(scope, request.account))
                    .or_else(|| {
                        cancel.is_foreground_transfer().then_some(())?;
                        interaction?.request(&scope.endpoint, request.account, stop)
                    })
            };
            if let Some(credential) = credential.filter(|credential| credential.is_valid()) {
                let mut response =
                    format!("username={}\npassword=", credential.account).into_bytes();
                response.extend_from_slice(credential.password.bytes());
                response.extend_from_slice(b"\n\n");
                let response = Secret::new(response);
                if !stop() && pipe.write_all(response.bytes()).is_ok() {
                    *offered = Some(credential);
                }
            } else {
                let _ = pipe.write_all(b"quit=true\n\n");
            }
        }
        "store" | "erase" => {
            if let Some(credential) = offered.take().filter(|offered| {
                request.account == Some(offered.account.as_str())
                    && request.password == Some(offered.password.bytes())
            }) {
                if request.action == "store" {
                    if credential.remember
                        && !write_vault(scope, &credential)
                        && let Some(interaction) = interaction
                    {
                        interaction.set_notice("Windows Credential Manager could not save this password. It was used only for this operation.".into());
                    }
                    if let Some(interaction) = interaction {
                        interaction.cache(&scope.endpoint, credential);
                    }
                } else {
                    if let Some(interaction) = interaction {
                        interaction.reject(&scope.endpoint);
                    }
                    if read_vault(scope, Some(&credential.account))
                        .is_some_and(|saved| saved.password.bytes() == credential.password.bytes())
                    {
                        unsafe {
                            CredDeleteW(
                                target(scope, &credential.account).as_ptr(),
                                CRED_TYPE_GENERIC,
                                0,
                            )
                        };
                    }
                }
            }
            let _ = pipe.write_all(b"\n");
        }
        _ => {
            let _ = pipe.write_all(b"quit=true\n\n");
        }
    }
}

struct Scope {
    endpoint: String,
    host: String,
    path: String,
}

impl Scope {
    fn parse(endpoint: &str) -> Option<Self> {
        let (host, path) = endpoint.strip_prefix("https://")?.split_once('/')?;
        let path = path.trim_end_matches('/');
        // Git passes decoded paths. Restrict the native helper to unambiguous URL paths.
        if host.is_empty()
            || host.contains('@')
            || path.is_empty()
            || path.contains('%')
            || endpoint.len() > 1600
            || endpoint.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self {
            endpoint: endpoint.trim_end_matches('/').into(),
            host: host.into(),
            path: path.into(),
        })
    }

    fn matches(&self, request: &Request<'_>) -> bool {
        let path = request.path.trim_end_matches('/');
        request.protocol == "https"
            && request.host.eq_ignore_ascii_case(&self.host)
            && (path == self.path
                || path.strip_prefix(&self.path).is_some_and(|suffix| {
                    suffix == "/info/lfs" || suffix.starts_with("/info/lfs/")
                }))
    }
}

struct Request<'a> {
    action: &'a str,
    protocol: &'a str,
    host: &'a str,
    path: &'a str,
    account: Option<&'a str>,
    password: Option<&'a [u8]>,
}

impl<'a> Request<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let (action, fields) = text.split_once('\n')?;
        let mut protocol = None;
        let mut host = None;
        let mut path = None;
        let mut account = None;
        let mut password = None;
        for line in fields.lines().take_while(|line| !line.is_empty()) {
            let (key, value) = line.split_once('=')?;
            let slot = match key {
                "protocol" => &mut protocol,
                "host" => &mut host,
                "path" => &mut path,
                "username" => &mut account,
                "password" => &mut password,
                _ => continue,
            };
            if value.chars().any(char::is_control) || slot.replace(value).is_some() {
                return None;
            }
        }
        Some(Self {
            action,
            protocol: protocol?,
            host: host?,
            path: path?,
            account,
            password: password.map(str::as_bytes),
        })
    }
}

pub fn credential_helper(action: &str) -> io::Result<()> {
    if !matches!(action, "get" | "store" | "erase") {
        return Ok(());
    }
    let pipe = std::env::var("GIT_DESKTOP_NATIVE_CREDENTIAL_PIPE")
        .ok()
        .filter(|name| {
            name.strip_prefix(PREFIX).is_some_and(|id| {
                (16..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        })
        .ok_or_else(|| io::Error::other("No active Git credential request."))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut file = loop {
        match File::options().read(true).write(true).open(&pipe) {
            Ok(file) => break file,
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && Instant::now() < deadline =>
            {
                thread::sleep(POLL)
            }
            Err(error) => return Err(error),
        }
    };
    let mut request = format!("{action}\n").into_bytes();
    io::stdin().take(BUFFER as u64).read_to_end(&mut request)?;
    let request = Secret::new(request);
    if request.bytes().len() >= BUFFER {
        return Err(io::Error::other(
            "Git credential request exceeds its size limit.",
        ));
    }
    file.write_all(request.bytes())?;
    let mut response = [0; BUFFER];
    let size = file.read(&mut response)?;
    let result = io::stdout().write_all(&response[..size]);
    response.fill(0);
    std::hint::black_box(&response);
    result
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn vault_prefix(scope: &Scope) -> String {
    format!("DesktopNative:git:https:{}:", hex(&scope.endpoint))
}

fn target(scope: &Scope, account: &str) -> Vec<u16> {
    wide(&format!("{}{}", vault_prefix(scope), hex(account)))
}

fn hex(text: &str) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn read_vault(scope: &Scope, account: Option<&str>) -> Option<Credential> {
    if let Some(account) = account {
        let mut entry = null_mut();
        if unsafe {
            CredReadW(
                target(scope, account).as_ptr(),
                CRED_TYPE_GENERIC,
                0,
                &mut entry,
            )
        } == 0
        {
            return None;
        }
        let result = read_entry(entry).filter(|value| value.account == account);
        unsafe { CredFree(entry.cast()) };
        return result;
    }
    let filter = wide(&format!("{}*", vault_prefix(scope)));
    let mut count = 0;
    let mut entries = null_mut();
    if unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut entries) } == 0 {
        return None;
    }
    let result = (count == 1)
        .then(|| read_entry(unsafe { *entries }))
        .flatten();
    unsafe { CredFree(entries.cast()) };
    result
}

fn read_entry(entry: *const CREDENTIALW) -> Option<Credential> {
    let entry = unsafe { entry.as_ref()? };
    if entry.Type != CRED_TYPE_GENERIC
        || entry.UserName.is_null()
        || entry.CredentialBlob.is_null()
        || !(1..=2048).contains(&entry.CredentialBlobSize)
    {
        return None;
    }
    let count = (0..=256).find(|&index| unsafe { *entry.UserName.add(index) == 0 })?;
    let account =
        String::from_utf16(unsafe { std::slice::from_raw_parts(entry.UserName, count) }).ok()?;
    let blob = unsafe {
        std::slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize)
    };
    let result = Credential {
        account,
        password: Secret::new(blob.to_vec()),
        remember: false,
    };
    result.is_valid().then_some(result)
}

fn write_vault(scope: &Scope, credential: &Credential) -> bool {
    let mut name = target(scope, &credential.account);
    write_entry(&mut name, &credential.account, credential.password.bytes())
}

fn write_entry(name: &mut [u16], account: &str, contents: &[u8]) -> bool {
    let mut account = wide(account);
    let entry = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: name.as_mut_ptr(),
        CredentialBlobSize: contents.len() as u32,
        CredentialBlob: contents.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: account.as_mut_ptr(),
        ..CREDENTIALW::default()
    };
    unsafe { CredWriteW(&entry, 0) != 0 }
}

fn github_target(profile: &[u8; 16], account: &desktop_core::GitHubAccount) -> Vec<u16> {
    let profile: String = profile.iter().map(|byte| format!("{byte:02x}")).collect();
    wide(&format!(
        "DesktopNative:github:{profile}:{}:{}",
        hex(&account.origin),
        account.id
    ))
}

pub fn read_github_secret(
    profile: &[u8; 16],
    account: &desktop_core::GitHubAccount,
) -> Option<Secret> {
    let mut entry = null_mut();
    if unsafe {
        CredReadW(
            github_target(profile, account).as_ptr(),
            CRED_TYPE_GENERIC,
            0,
            &mut entry,
        )
    } == 0
    {
        return None;
    }
    let credential = read_entry(entry);
    unsafe { CredFree(entry.cast()) };
    credential.map(|credential| credential.password)
}

pub fn write_github_secret(
    profile: &[u8; 16],
    account: &desktop_core::GitHubAccount,
    secret: &Secret,
) -> bool {
    (1..=2048).contains(&secret.bytes().len())
        && write_entry(
            &mut github_target(profile, account),
            &account.login,
            secret.bytes(),
        )
}

pub fn delete_github_secret(profile: &[u8; 16], account: &desktop_core::GitHubAccount) -> bool {
    delete_entry(&github_target(profile, account))
}

fn delete_entry(target: &[u16]) -> bool {
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0 {
        return true;
    }
    io::Error::last_os_error()
        .raw_os_error()
        .map(|code| code as u32)
        == Some(windows_sys::Win32::Foundation::ERROR_NOT_FOUND)
}

fn copilot_target(profile: &[u8; 16], account: &str) -> Vec<u16> {
    let profile: String = profile.iter().map(|byte| format!("{byte:02x}")).collect();
    wide(&format!("DesktopNative:copilot:{profile}:{}", hex(account)))
}

pub fn read_copilot_secret(profile: &[u8; 16], account: &str) -> Option<Secret> {
    let mut entry = null_mut();
    if unsafe {
        CredReadW(
            copilot_target(profile, account).as_ptr(),
            CRED_TYPE_GENERIC,
            0,
            &mut entry,
        )
    } == 0
    {
        return None;
    }
    let credential = read_entry(entry);
    unsafe { CredFree(entry.cast()) };
    credential.map(|credential| credential.password)
}

pub fn write_copilot_secret(profile: &[u8; 16], account: &str, secret: &Secret) -> bool {
    (1..=2048).contains(&secret.bytes().len())
        && write_entry(
            &mut copilot_target(profile, account),
            "Desktop Native Copilot",
            secret.bytes(),
        )
}

pub fn delete_copilot_secret(profile: &[u8; 16], account: &str) -> bool {
    delete_entry(&copilot_target(profile, account))
}
