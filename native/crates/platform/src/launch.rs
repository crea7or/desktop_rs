use desktop_core::{ExternalTool, TARGET_PATH};
use std::{
    ffi::OsString,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub fn launch_editor(tool: &ExternalTool, worktree: &Path, target: &Path) -> io::Result<()> {
    let executable = program(&tool.program)?;
    launch(
        Command::new(executable)
            .current_dir(worktree)
            .args(arguments(tool, target)),
    )
}

fn arguments(tool: &ExternalTool, target: &Path) -> Vec<OsString> {
    // Canonical Windows paths start with `\\?\`, which many programs don't understand.
    #[cfg(windows)]
    let target = dunce::simplified(target);
    tool.arguments
        .iter()
        .map(|argument| {
            if argument == TARGET_PATH {
                target.into()
            } else {
                argument
                    .replace(TARGET_PATH, &target.to_string_lossy())
                    .into()
            }
        })
        .collect()
}

#[cfg(windows)]
pub fn launch_copilot_app(
    executable: Option<&Path>,
    worktree: &Path,
    cancel: &desktop_core::CancelToken,
) -> io::Result<()> {
    use std::{
        os::windows::process::CommandExt,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let executable = executable.map_or_else(find_copilot_app, program)?;
    if cancel.is_cancelled() || !worktree.is_absolute() || !worktree.is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "The repository is no longer available.",
        ));
    }
    let worktree = dunce::simplified(worktree);
    let mut child = Command::new(executable)
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(worktree)
        .arg("open")
        .arg(worktree)
        .env_remove("DESKTOP_NATIVE_COPILOT_TOKEN")
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(
                    "GitHub Copilot did not accept the repository handoff.",
                ))
            };
        }
        if cancel.is_cancelled() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "Could not confirm the GitHub Copilot handoff.",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(not(windows))]
pub fn launch_copilot_app(
    _: Option<&Path>,
    _: &Path,
    _: &desktop_core::CancelToken,
) -> io::Result<()> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "Native Copilot app handoff is unavailable on this platform.",
    ))
}

#[cfg(windows)]
fn find_copilot_app() -> io::Result<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(key) = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\GitHub Copilot")
        && key
            .get_string("DisplayName")
            .is_ok_and(|name| name == "GitHub Copilot")
        && key
            .get_string("Publisher")
            .is_ok_and(|publisher| publisher == "GitHub Inc.")
        && let Ok(location) = key.get_string("InstallLocation")
    {
        let location = PathBuf::from(location.trim().trim_matches('"'));
        let name = key
            .get_string("MainBinaryName")
            .unwrap_or_else(|_| "github.exe".into());
        let name = Path::new(name.trim().trim_matches('"'));
        if name.file_name() == Some(name.as_os_str()) {
            candidates.push(location.join(name));
        }
    }
    if let Some(path) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(path).join(r"Programs\GitHub Copilot\github.exe"));
    }
    if let Some(path) = std::env::var_os("ProgramFiles") {
        candidates.push(PathBuf::from(path).join(r"GitHub Copilot\github.exe"));
    }
    candidates
        .iter()
        .find_map(|path| program(path).ok())
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::NotFound,
                "Install GitHub Copilot or set its executable in Preferences.",
            )
        })
}

pub fn launch_terminal(tool: Option<&ExternalTool>, worktree: &Path) -> io::Result<()> {
    let executable = tool.map_or_else(default_terminal, |tool| program(&tool.program))?;
    let mut command = Command::new(executable);
    command.current_dir(worktree);
    if let Some(tool) = tool {
        command.args(arguments(tool, worktree));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
        command.creation_flags(CREATE_NEW_CONSOLE);
        // Cygwin's shell takes the folder from here, so its name can't become part of a script.
        command.env(
            crate::tools::CYGWIN_FOLDER,
            dunce::simplified(worktree).as_os_str(),
        );
        // Command Prompt should start in the requested folder without user AutoRun commands.
        if command
            .get_program()
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with("\\cmd.exe")
        {
            command.arg("/D");
        }
    }
    // Terminals need their standard streams. Keep them attached to the host terminal.
    detach_and_reap(command.spawn()?);
    Ok(())
}

fn launch(command: &mut Command) -> io::Result<()> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    detach_and_reap(child);
    Ok(())
}

fn detach_and_reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

fn program(path: &Path) -> io::Result<PathBuf> {
    // Not `is_file`: the shortcuts of Store apps, such as Windows Terminal's, can't be followed.
    if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|found| !found.is_dir()) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Choose an absolute executable file.",
        ));
    }
    #[cfg(windows)]
    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Choose a Windows .exe file.",
        ));
    }
    Ok(path.canonicalize().unwrap_or_else(|_| path.into()))
}

#[cfg(windows)]
fn system_program(executable: &str) -> io::Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut path = [0; 32768];
    let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 || length >= path.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&path[..length])).join(executable))
}

#[cfg(windows)]
fn default_terminal() -> io::Result<PathBuf> {
    system_program("cmd.exe")
}

pub fn system_curl() -> Option<PathBuf> {
    #[cfg(windows)]
    let path = system_program("curl.exe").ok()?;
    #[cfg(not(windows))]
    let path = PathBuf::from("/usr/bin/curl");
    path.is_file().then_some(path)
}

#[cfg(not(windows))]
fn default_terminal() -> io::Result<PathBuf> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "Choose a terminal application's absolute path on this platform.",
    ))
}

#[cfg(test)]
mod argument_tests {
    use super::*;

    #[test]
    fn arguments_name_the_opened_path() {
        let folder = std::env::current_dir().unwrap();
        let tool = ExternalTool {
            name: String::new(),
            program: "editor".into(),
            arguments: ["--wait", TARGET_PATH, "--file=%TARGET_PATH%"]
                .map(String::from)
                .to_vec(),
        };
        let expected = [
            "--wait".into(),
            folder.clone().into_os_string(),
            format!("--file={}", folder.display()).into(),
        ];
        // Canonical, so on Windows it starts with a prefix that must not be passed on.
        #[cfg(windows)]
        assert_eq!(arguments(&tool, &folder.canonicalize().unwrap()), expected);
        assert_eq!(arguments(&tool, &folder), expected);
    }
}
