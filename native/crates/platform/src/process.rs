use desktop_core::{
    CancelToken, CommandOutput, CommandSpec, InputGate, ProcessError, ProcessExecutor,
};
use std::{
    env,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub struct NativeProcess;

impl ProcessExecutor for NativeProcess {
    fn run(&self, spec: &CommandSpec, cancel: &CancelToken) -> Result<CommandOutput, ProcessError> {
        self.execute(spec, cancel, None, None)
    }

    fn run_with_diagnostics(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        observe: &mut DiagnosticObserver<'_>,
    ) -> Result<CommandOutput, ProcessError> {
        self.execute(spec, cancel, None, Some(observe))
    }

    fn run_streaming(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        receive: &mut (dyn FnMut(&[u8]) -> bool + Send),
    ) -> Result<CommandOutput, ProcessError> {
        stream(spec, cancel, receive)
    }

    fn run_with_input_gate(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        gate: InputGate<'_>,
    ) -> Result<CommandOutput, ProcessError> {
        if spec.stdin.is_none() || gate.acknowledgment.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "A gated command needs initial input and an acknowledgment.",
            )
            .into());
        }
        self.execute(spec, cancel, Some(gate), None)
    }
}

type DiagnosticObserver<'a> = dyn FnMut(&[u8]) + Send + 'a;

impl NativeProcess {
    fn execute(
        &self,
        spec: &CommandSpec,
        cancel: &CancelToken,
        gate: Option<InputGate<'_>>,
        observe: Option<&mut DiagnosticObserver<'_>>,
    ) -> Result<CommandOutput, ProcessError> {
        if cancel.is_cancelled() {
            return Err(ProcessError::Cancelled);
        }
        let (mut child, group) = spawn(spec)?;
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        let stdin = child.stdin.take();
        thread::scope(|scope| {
            let (acknowledgment, finish) = match gate {
                Some(gate) => {
                    let (send, receive) = mpsc::channel();
                    (
                        Some((gate.acknowledgment, send)),
                        Some((receive, gate.finish)),
                    )
                }
                None => (None, None),
            };
            let input = stdin.zip(spec.stdin.as_deref()).map(|(mut pipe, bytes)| {
                scope.spawn(move || {
                    pipe.write_all(bytes)?;
                    if let Some((receive, finish)) = finish
                        && receive.recv().is_ok()
                        && !cancel.is_cancelled()
                    {
                        let input = finish();
                        if !cancel.is_cancelled() {
                            pipe.write_all(input)?;
                        }
                    }
                    Ok::<(), io::Error>(())
                })
            });
            let output = scope.spawn(|| {
                drain_gated(
                    stdout,
                    spec.output_limit,
                    spec.nul_output,
                    acknowledgment,
                    None,
                )
            });
            let diagnostics =
                scope.spawn(|| drain_gated(stderr, spec.diagnostic_limit, false, None, observe));
            let deadline = Instant::now() + spec.timeout;
            let result = loop {
                if cancel.is_cancelled() {
                    break Err(ProcessError::Cancelled);
                }
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Err(error) => break Err(error.into()),
                    Ok(None) => {}
                }
                if Instant::now() >= deadline {
                    break Err(ProcessError::Timeout);
                }
                thread::sleep(Duration::from_millis(12));
            };
            group.terminate();
            if result.is_err() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let stdout = output.join().expect("stdout drain panicked");
            let stderr = diagnostics.join().expect("stderr drain panicked");
            let stdin = input.map(|task| task.join().expect("stdin writer panicked"));
            let status = result?;
            let stdout = stdout?;
            let stderr = stderr?;
            if status.success()
                && let Some(write) = stdin
            {
                write?;
            }
            if stdout.truncated {
                return Err(ProcessError::OutputLimit);
            }
            Ok(CommandOutput {
                status,
                stdout: stdout.bytes,
                stderr: stderr.bytes,
                record_ends: stdout.record_ends,
            })
        })
    }
}

fn spawn(spec: &CommandSpec) -> Result<(Child, ProcessGroup), ProcessError> {
    let mut command = Command::new(&spec.program);
    command
        .current_dir(&spec.directory)
        .args(&spec.arguments)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, _) in env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with(spec.strip_environment_prefix)
        {
            command.env_remove(key);
        }
    }
    command.envs(spec.environment.iter().map(|(key, value)| (key, value)));
    configure(&mut command);
    let mut child = command.spawn().map_err(ProcessError::Spawn)?;
    match ProcessGroup::attach(&child) {
        Ok(group) => Ok((child, group)),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error.into())
        }
    }
}

fn stream(
    spec: &CommandSpec,
    cancel: &CancelToken,
    receive: &mut (dyn FnMut(&[u8]) -> bool + Send),
) -> Result<CommandOutput, ProcessError> {
    if cancel.is_cancelled() {
        return Err(ProcessError::Cancelled);
    }
    let (mut child, group) = spawn(spec)?;
    let mut stdout = child.stdout.take().expect("stdout was piped");
    let stderr = child.stderr.take().expect("stderr was piped");
    let stdin = child.stdin.take();
    // When the command last wrote; `None` while the receiver is at work.
    let heard = Mutex::new(Some(Instant::now()));
    let set_heard = |value| *heard.lock().expect("no holder panics") = value;
    let enough = AtomicBool::new(false);
    thread::scope(|scope| {
        let input = stdin
            .zip(spec.stdin.as_deref())
            .map(|(mut pipe, bytes)| scope.spawn(move || pipe.write_all(bytes)));
        let (set_heard, stop) = (&set_heard, &enough);
        let output = scope.spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => return Ok(()),
                    Ok(size) => {
                        set_heard(None);
                        if cancel.is_cancelled() || !receive(&buffer[..size]) {
                            stop.store(true, Ordering::Release);
                            return Ok(());
                        }
                        set_heard(Some(Instant::now()));
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
        });
        let diagnostics =
            scope.spawn(|| drain_gated(stderr, spec.diagnostic_limit, false, None, None));
        let result = loop {
            if cancel.is_cancelled() {
                break Err(ProcessError::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Err(error) => break Err(error.into()),
                Ok(None) => {}
            }
            if enough.load(Ordering::Acquire) {
                let _ = child.kill();
                break child.wait().map_err(Into::into);
            }
            let silent = heard
                .lock()
                .expect("no holder panics")
                .is_some_and(|heard| heard.elapsed() >= spec.timeout);
            if silent {
                break Err(ProcessError::Timeout);
            }
            thread::sleep(Duration::from_millis(12));
        };
        group.terminate();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let read = output.join().expect("the stream receiver panicked");
        let stderr = diagnostics.join().expect("stderr drain panicked");
        let written = input.map(|task| task.join().expect("stdin writer panicked"));
        let status = result?;
        read?;
        if status.success()
            && let Some(written) = written
        {
            written?;
        }
        Ok(CommandOutput {
            status,
            stdout: Vec::new(),
            stderr: stderr?.bytes,
            record_ends: None,
        })
    })
}

struct Capture {
    bytes: Vec<u8>,
    record_ends: Option<Vec<usize>>,
    truncated: bool,
}

fn drain_gated(
    mut pipe: impl Read,
    limit: usize,
    nul_output: bool,
    mut acknowledgment: Option<(&[u8], mpsc::Sender<()>)>,
    mut observe: Option<&mut DiagnosticObserver<'_>>,
) -> io::Result<Capture> {
    const RECORD_LIMIT: usize = 2_000_000;
    let mut capture = Capture {
        bytes: Vec::new(),
        record_ends: nul_output.then(Vec::new),
        truncated: false,
    };
    let mut buffer = [0; 8192];
    loop {
        let size = match pipe.read(&mut buffer) {
            Ok(0) => return Ok(capture),
            Ok(size) => size,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if let Some(observer) = &mut observe {
            observer(&buffer[..size]);
        }
        let take = size.min(limit.saturating_sub(capture.bytes.len()));
        if let Some(ends) = &mut capture.record_ends
            && !capture.truncated
        {
            for (offset, byte) in buffer[..take].iter().enumerate() {
                if *byte == 0 {
                    if ends.len() == RECORD_LIMIT {
                        capture.truncated = true;
                        break;
                    }
                    ends.push(capture.bytes.len() + offset);
                }
            }
        }
        capture.bytes.extend_from_slice(&buffer[..take]);
        capture.truncated |= take < size;
        if let Some((expected, send)) = acknowledgment.take() {
            if capture.bytes.starts_with(expected) {
                let _ = send.send(());
            } else if !capture.truncated && expected.starts_with(&capture.bytes) {
                acknowledgment = Some((expected, send));
            }
        }
    }
}

pub struct GitExecutable {
    pub path: PathBuf,
    pub origin: &'static str,
    /// Directories Git's own launcher would put first on `PATH`, when the launcher is skipped.
    pub search_path: Vec<PathBuf>,
}

/// Git for Windows' `cmd\git.exe` is a launcher: it puts the distribution's tool directories
/// first on `PATH` and starts `<arch>\bin\git.exe`, a second process for every Git command.
/// Start that binary directly and keep the launcher's `PATH` order.
fn direct_git(path: PathBuf, origin: &'static str) -> GitExecutable {
    let launcher = GitExecutable {
        path,
        origin,
        search_path: Vec::new(),
    };
    if !cfg!(windows) {
        return launcher;
    }
    let Some(root) = launcher
        .path
        .parent()
        .filter(|directory| {
            directory
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("cmd"))
        })
        .and_then(Path::parent)
    else {
        return launcher;
    };
    let tools = root.join("usr").join("bin");
    ["mingw64", "clangarm64", "mingw32"]
        .into_iter()
        .map(|architecture| root.join(architecture).join("bin"))
        .find(|bin| bin.join("git.exe").is_file())
        .and_then(|bin| {
            Some(GitExecutable {
                path: bin.join("git.exe").canonicalize().ok()?,
                origin,
                search_path: vec![bin, tools],
            })
        })
        .unwrap_or(launcher)
}

pub fn resolve_git(explicit: Option<&Path>, resources: &Path) -> io::Result<GitExecutable> {
    let file = if cfg!(windows) { "git.exe" } else { "git" };
    if let Some(explicit) = explicit {
        if !explicit.is_absolute() || !explicit.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Pass an absolute path to the Git executable with --git.",
            ));
        }
        return Ok(GitExecutable {
            path: explicit.canonicalize()?,
            origin: "developer override",
            search_path: Vec::new(),
        });
    }
    let bundled = resources
        .join("git")
        .join(if cfg!(windows) { "cmd" } else { "bin" })
        .join(file);
    if bundled.is_file() {
        return Ok(direct_git(bundled.canonicalize()?, "application resources"));
    }
    if let Some(path) = env::var_os("PATH")
        .into_iter()
        .flat_map(|value| env::split_paths(&value).collect::<Vec<_>>())
        .filter(|path| path.is_absolute())
        .map(|directory| directory.join(file))
        .find(|path| path.is_file())
    {
        return Ok(direct_git(path.canonicalize()?, "PATH"));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Git is unavailable. Install a supported Git CLI or pass --git with an absolute path.",
    ))
}

#[cfg(windows)]
fn configure(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
}

#[cfg(windows)]
struct ProcessGroup(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl ProcessGroup {
    fn attach(child: &Child) -> io::Result<Self> {
        use std::{
            mem::size_of_val,
            os::windows::io::{AsRawHandle, FromRawHandle},
            ptr::null,
        };
        use windows_sys::Win32::System::JobObjects::*;
        // Own the job handle and keep it alive through pipe draining.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if unsafe { AssignProcessToJobObject(handle.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        resume(child)?;
        Ok(Self(handle))
    }

    fn terminate(self) {
        drop(self.0);
    }
}

#[cfg(windows)]
fn resume(child: &Child) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtResumeProcess(process: *mut std::ffi::c_void) -> i32;
    }
    // std::process::Command does not expose the primary thread handle. Resume through the
    // process handle it keeps: finding the thread instead takes a snapshot of every thread on
    // the system, which cost about 27 ms per Git process and grew with concurrent readers.
    let status = unsafe { NtResumeProcess(child.as_raw_handle()) };
    if status < 0 {
        return Err(io::Error::other(format!(
            "The suspended child could not be resumed (0x{status:08X})"
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn configure(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(unix)]
struct ProcessGroup(u32);

#[cfg(unix)]
impl ProcessGroup {
    fn attach(child: &Child) -> io::Result<Self> {
        Ok(Self(child.id()))
    }

    fn terminate(self) {
        // The spawned process has its own group. Signal that group to close inherited pipes.
        unsafe {
            libc::killpg(self.0 as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_child() {
        let Some(mode) = env::var_os("DESKTOP_NATIVE_PROCESS_FIXTURE") else {
            return;
        };
        if mode == "wait" {
            let ready = env::var_os("DESKTOP_NATIVE_PROCESS_READY").unwrap();
            let child = Command::new(env::current_exe().unwrap())
                .args(["--exact", "process::tests::fixture_child", "--nocapture"])
                .env("DESKTOP_NATIVE_PROCESS_FIXTURE", "descendant")
                .spawn()
                .unwrap();
            std::fs::write(ready, child.id().to_string()).unwrap();
            // During the cancellation case only the job or process group can complete this wait.
            let _ = child.wait_with_output();
            std::process::exit(0);
        }
        if mode == "descendant" {
            thread::sleep(Duration::from_secs(20));
            std::process::exit(0);
        }
        if mode == "environment" {
            let mut out = io::stdout().lock();
            for key in ["GIT_INDEX_FILE", "GIT_AUTHOR_NAME"] {
                out.write_all(env::var(key).unwrap().as_bytes()).unwrap();
                out.write_all(b"\0").unwrap();
            }
            out.flush().unwrap();
            std::process::exit(0);
        }
        if mode == "silent" {
            println!("one line");
            thread::sleep(Duration::from_secs(20));
            std::process::exit(0);
        }
        if mode == "endless" {
            let mut out = io::stdout().lock();
            while out.write_all(&[b'x'; 4096]).is_ok() {}
            std::process::exit(0);
        }
        let mut stdin = Vec::new();
        io::stdin().read_to_end(&mut stdin).unwrap();
        io::stderr().write_all(&vec![b'e'; 128 * 1024]).unwrap();
        let mut out = io::stdout().lock();
        out.write_all(b"\0fixture\0").unwrap();
        out.flush().unwrap();
        thread::sleep(Duration::from_millis(20));
        out.write_all(&stdin).unwrap();
        out.flush().unwrap();
        std::process::exit(7);
    }

    #[test]
    fn runner_drains_pipes_preserves_binary_and_recovers_after_cancellation() -> anyhow::Result<()>
    {
        let scratch = tempfile::tempdir()?;
        let ready = scratch.path().join("ready");
        let mut command = CommandSpec {
            program: env::current_exe()?,
            directory: scratch.path().into(),
            arguments: ["--exact", "process::tests::fixture_child", "--nocapture"]
                .into_iter()
                .map(Into::into)
                .collect(),
            stdin: None,
            environment: vec![
                ("DESKTOP_NATIVE_PROCESS_FIXTURE".into(), "wait".into()),
                (
                    "DESKTOP_NATIVE_PROCESS_READY".into(),
                    ready.as_os_str().into(),
                ),
            ],
            strip_environment_prefix: "GIT_",
            timeout: Duration::from_secs(8),
            output_limit: 4 * 1024,
            diagnostic_limit: 1024,
            nul_output: true,
        };
        let cancel = CancelToken::default();
        let started_at = Instant::now();
        thread::scope(|scope| {
            let child = scope.spawn(|| NativeProcess.run(&command, &cancel));
            let deadline = Instant::now() + Duration::from_secs(4);
            while !ready.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            let started = ready.exists();
            cancel.cancel();
            assert!(matches!(
                child.join().unwrap(),
                Err(ProcessError::Cancelled)
            ));
            assert!(started);
        });
        assert!(
            started_at.elapsed() < Duration::from_secs(8),
            "A descendant retained the output pipes"
        );
        command.environment[0].1 = "stream".into();
        command.stdin = Some(b"path with a space\0\xff\0".to_vec());
        let output = NativeProcess
            .run(&command, &CancelToken::default())
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        assert_eq!(output.status.code(), Some(7));
        let fields: Vec<_> = output.nul_records().unwrap().collect();
        assert_eq!(
            &fields[fields.len() - 3..],
            &[b"fixture".as_slice(), b"path with a space", b"\xff"]
        );
        assert!(
            output
                .stdout
                .ends_with(b"\0fixture\0path with a space\0\xff\0")
        );
        assert_eq!(output.stderr, vec![b'e'; 1024]);
        command.stdin = None;
        command.environment = vec![
            (
                "DESKTOP_NATIVE_PROCESS_FIXTURE".into(),
                "environment".into(),
            ),
            ("GIT_INDEX_FILE".into(), "index one".into()),
            ("GIT_AUTHOR_NAME".into(), "Author One".into()),
        ];
        let mut other = CommandSpec {
            program: command.program.clone(),
            directory: command.directory.clone(),
            arguments: command.arguments.clone(),
            stdin: None,
            environment: command.environment.clone(),
            strip_environment_prefix: command.strip_environment_prefix,
            timeout: command.timeout,
            output_limit: command.output_limit,
            diagnostic_limit: command.diagnostic_limit,
            nul_output: true,
        };
        other.environment[1].1 = "index two".into();
        other.environment[2].1 = "Author Two".into();
        thread::scope(|scope| {
            let a = scope.spawn(|| {
                NativeProcess
                    .run(&command, &CancelToken::default())
                    .unwrap()
            });
            let b = scope.spawn(|| NativeProcess.run(&other, &CancelToken::default()).unwrap());
            assert!(
                a.join()
                    .unwrap()
                    .stdout
                    .ends_with(b"index one\0Author One\0")
            );
            assert!(
                b.join()
                    .unwrap()
                    .stdout
                    .ends_with(b"index two\0Author Two\0")
            );
        });
        Ok(())
    }

    #[test]
    fn streaming_hands_over_output_and_ends_when_told_silent_or_cancelled() {
        let run = |mode: &str, timeout, receive: &mut (dyn FnMut(&[u8]) -> bool + Send), cancel| {
            NativeProcess.run_streaming(
                &CommandSpec {
                    program: env::current_exe().unwrap(),
                    directory: env::temp_dir(),
                    arguments: ["--exact", "process::tests::fixture_child", "--nocapture"]
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                    stdin: Some(b"input".to_vec()),
                    environment: vec![("DESKTOP_NATIVE_PROCESS_FIXTURE".into(), mode.into())],
                    strip_environment_prefix: "GIT_",
                    timeout,
                    // Collected output would stop here; streamed output does not.
                    output_limit: 16,
                    diagnostic_limit: 1024,
                    nul_output: false,
                },
                cancel,
                receive,
            )
        };
        let long = Duration::from_secs(15);
        let never = CancelToken::default();
        let mut bytes = Vec::new();
        let output = run(
            "stream",
            long,
            &mut |part| {
                bytes.extend_from_slice(part);
                true
            },
            &never,
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(7));
        assert!(bytes.ends_with(b"\0fixture\0input"));

        let started = Instant::now();
        let mut size = 0;
        let output = run(
            "endless",
            long,
            &mut |part| {
                size += part.len();
                size < 1_000_000
            },
            &never,
        );
        assert!(output.is_ok() && size >= 1_000_000);
        let silent = run("silent", Duration::from_millis(700), &mut |_| true, &never);
        assert!(matches!(silent, Err(ProcessError::Timeout)));
        let cancel = CancelToken::default();
        let cancelled = run(
            "endless",
            long,
            &mut |_| {
                cancel.cancel();
                true
            },
            &cancel,
        );
        assert!(matches!(cancelled, Err(ProcessError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn explicit_git_precedes_the_executable_relative_resource_path() -> anyhow::Result<()> {
        let scratch = tempfile::tempdir()?;
        let bin = scratch
            .path()
            .join("git")
            .join(if cfg!(windows) { "cmd" } else { "bin" });
        std::fs::create_dir_all(&bin)?;
        let bundled = bin.join(if cfg!(windows) { "git.exe" } else { "git" });
        let override_path = scratch.path().join("developer-git");
        std::fs::write(&bundled, [])?;
        std::fs::write(&override_path, [])?;
        let resolved = resolve_git(None, scratch.path())?;
        assert_eq!(resolved.origin, "application resources");
        assert_eq!(resolved.path, bundled.canonicalize()?);
        let resolved = resolve_git(Some(&override_path), scratch.path())?;
        assert_eq!(resolved.origin, "developer override");
        assert_eq!(resolved.path, override_path.canonicalize()?);
        assert!(resolve_git(Some(Path::new("git")), scratch.path()).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn bundled_launcher_resolves_to_the_git_binary_with_its_path_order() -> anyhow::Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path().join("git");
        let launcher = root.join("cmd");
        std::fs::create_dir_all(&launcher)?;
        std::fs::write(launcher.join("git.exe"), [])?;
        // Without the distribution's binary the launcher stays.
        let resolved = resolve_git(None, scratch.path())?;
        assert_eq!(resolved.path, launcher.join("git.exe").canonicalize()?);
        assert!(resolved.search_path.is_empty());

        let bin = root.join("mingw64").join("bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::write(bin.join("git.exe"), [])?;
        let resolved = resolve_git(None, scratch.path())?;
        assert_eq!(resolved.origin, "application resources");
        assert_eq!(resolved.path, bin.join("git.exe").canonicalize()?);
        let root = root.canonicalize()?;
        assert_eq!(
            resolved.search_path,
            [
                root.join("mingw64").join("bin"),
                root.join("usr").join("bin")
            ]
        );
        Ok(())
    }
}
