//! Finds the editors and shells Desktop knows, as `app/src/lib/editors/win32.ts` and
//! `app/src/lib/shells/win32.ts` do.

use desktop_core::InstalledTools;

#[cfg(windows)]
pub(crate) const CYGWIN_FOLDER: &str = "DESKTOP_NATIVE_OPEN_PATH";

#[cfg(not(windows))]
pub fn installed_tools() -> InstalledTools {
    InstalledTools::default()
}

#[cfg(windows)]
pub fn installed_tools() -> InstalledTools {
    InstalledTools {
        editors: windows::editors(&windows::installed_programs()),
        shells: windows::shells(),
    }
}

#[cfg(windows)]
mod windows {
    use desktop_core::{ExternalTool, TARGET_PATH};
    use std::{
        env,
        os::windows::process::CommandExt,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    use windows_registry::{CLASSES_ROOT, CURRENT_USER, Key, LOCAL_MACHINE};

    /// An entry of Windows' list of installed programs.
    #[derive(Default)]
    pub(super) struct Program {
        pub key: String,
        pub name: String,
        pub publisher: String,
        pub location: String,
        pub uninstall: String,
        pub icon: String,
    }

    /// Where an editor's executable is.
    enum Place {
        /// Under the install location.
        Location(&'static [&'static str]),
        /// Relative to the uninstaller.
        Uninstaller(&'static [&'static str]),
        /// The program's icon is taken from it.
        Icon,
    }

    struct Editor {
        name: &'static str,
        /// The registry keys it installs under, best first.
        keys: &'static [&'static str],
        names: &'static [&'static str],
        publishers: &'static [&'static str],
        place: Place,
    }

    const fn editor(
        name: &'static str,
        keys: &'static [&'static str],
        names: &'static [&'static str],
        publishers: &'static [&'static str],
        place: Place,
    ) -> Editor {
        Editor {
            name,
            keys,
            names,
            publishers,
            place,
        }
    }

    /// A JetBrains product installs under its name and version, such as "WebStorm 2026.1.2".
    const fn jetbrains(
        name: &'static str,
        keys: &'static [&'static str],
        names: &'static [&'static str],
        programs: &'static [&'static str],
    ) -> Editor {
        editor(name, keys, names, JETBRAINS, Place::Location(programs))
    }

    const JETBRAINS: &[&str] = &["JetBrains s.r.o."];

    use Place::{Icon, Location, Uninstaller};

    const EDITORS: &[Editor] = &[
        editor(
            "Visual Studio Code",
            &[
                "{771FD6B0-FA20-440A-A002-3B3BAC16DC50}_is1",
                "{D628A17A-9713-46BF-8D57-E671B46A741E}_is1",
                "{D9E514E7-1A56-452D-9337-2990C0DC4310}_is1",
                "{EA457B21-F73E-494C-ACAB-524FDE069978}_is1",
                "{F8A2A208-72B3-4D61-95FC-8A65D340689B}_is1",
                "{A5270FC5-65AD-483E-AC30-2C276B63D0AC}_is1",
            ],
            &["Microsoft Visual Studio Code"],
            &["Microsoft Corporation"],
            Location(&["code.exe"]),
        ),
        editor(
            "Visual Studio Code (Insiders)",
            &[
                "{217B4C08-948D-4276-BFBB-BEE930AE5A2C}_is1",
                "{26F4A15E-E392-4887-8C09-7BC55712FD5B}_is1",
                "{69BD8F7B-65EB-4C6F-A14E-44CFA83712C0}_is1",
                "{1287CAD5-7C8D-410D-88B9-0D1EE4A83FF2}_is1",
                "{C26E74D1-022E-4238-8B9D-1E7564A36CC9}_is1",
                "{0AEDB616-9614-463B-97D7-119DD86CCA64}_is1",
            ],
            &["Microsoft Visual Studio Code Insiders"],
            &["Microsoft Corporation"],
            Location(&["Code - Insiders.exe"]),
        ),
        editor(
            "VSCodium",
            &[
                "{2E1F05D1-C245-4562-81EE-28188DB6FD17}_is1",
                "{0FD05EB4-651E-4E78-A062-515204B47A3A}_is1",
                "{57FD70A5-1B8D-4875-9F40-C5553F094828}_is1",
                "{88DA3577-054F-4CA1-8122-7D820494CFFB}_is1",
                "{763CBF88-25C6-4B10-952F-326AE657F16B}_is1",
                "{67DEE444-3D04-4258-B92A-BC1F0FF2CAE4}_is1",
                "{C6065F05-9603-4FC4-8101-B9781A25D88E}}_is1",
                "{3AEBF0C8-F733-4AD4-BADE-FDB816D53D7B}_is1",
                "{D77B7E06-80BA-4137-BCF4-654B95CCEBC5}_is1",
                "{E34003BB-9E10-4501-8C11-BE3FAA83F23F}_is1",
                "{D1ACE434-89C5-48D1-88D3-E2991DF85475}_is1",
            ],
            &["VSCodium"],
            &["VSCodium", "Microsoft Corporation"],
            Location(&["VSCodium.exe"]),
        ),
        editor(
            "VSCodium (Insiders)",
            &[
                "{20F79D0D-A9AC-4220-9A81-CE675FFB6B41}_is1",
                "{ED2E5618-3E7E-4888-BF3C-A6CCC84F586F}_is1",
                "{2E362F92-14EA-455A-9ABD-3E656BBBFE71}_is1",
                "{B2E0DDB2-120E-4D34-9F7E-8C688FF839A2}_is1",
                "{EF35BB36-FA7E-4BB9-B7DA-D1E09F2DA9C9}_is1",
                "{44721278-64C6-4513-BC45-D48E07830599}_is1",
            ],
            &["VSCodium Insiders", "VSCodium (Insiders)"],
            &["VSCodium"],
            Location(&["VSCodium - Insiders.exe"]),
        ),
        editor(
            "Sublime Text",
            &["Sublime Text_is1", "Sublime Text 3_is1"],
            &["Sublime Text"],
            &["Sublime HQ Pty Ltd"],
            Location(&["subl.exe"]),
        ),
        editor(
            "Brackets",
            &["{4F3B6E8C-401B-4EDE-A423-6481C239D6FF}"],
            &["Brackets"],
            &["brackets.io"],
            Location(&["Brackets.exe"]),
        ),
        editor(
            "ColdFusion Builder",
            &[
                "Adobe ColdFusion Builder 3_is1",
                "Adobe ColdFusion Builder 2016",
            ],
            &["Adobe ColdFusion Builder"],
            &["Adobe Systems Incorporated"],
            Location(&["CFBuilder.exe"]),
        ),
        editor(
            "Typora",
            &["{37771A20-7167-44C0-B322-FD3E54C56156}_is1"],
            &["Typora"],
            &["typora.io"],
            Location(&["typora.exe"]),
        ),
        editor(
            "SlickEdit",
            &[
                "{18406187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{18006187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{18606187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{18206187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{15406187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{15006187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{10C06187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{10406187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{0DC06187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{0D406187-F49E-4822-CAF2-1D25C0C83BA2}",
                "{7CC0E567-ACD6-41E8-95DA-154CEEDB0A18}",
            ],
            &["SlickEdit"],
            &["SlickEdit Inc."],
            Location(&[r"win\vs.exe"]),
        ),
        editor(
            "Aptana Studio 3",
            &["{2D6C1116-78C6-469C-9923-3E549218773F}"],
            &["Aptana Studio"],
            &["Appcelerator"],
            Location(&["AptanaStudio3.exe"]),
        ),
        jetbrains(
            "JetBrains Webstorm",
            &["WebStorm #"],
            &["WebStorm"],
            &[r"bin\webstorm64.exe", r"bin\webstorm.exe"],
        ),
        jetbrains(
            "JetBrains PhpStorm",
            &["PhpStorm #"],
            &["PhpStorm"],
            &[r"bin\phpstorm64.exe", r"bin\phpstorm.exe"],
        ),
        editor(
            "Android Studio",
            &["Android Studio"],
            &["Android Studio"],
            &["Google LLC"],
            Uninstaller(&[r"bin\studio64.exe", r"bin\studio.exe"]),
        ),
        editor(
            "Notepad++",
            &["Notepad++"],
            &["Notepad++"],
            &["Notepad++ Team"],
            Icon,
        ),
        jetbrains(
            "JetBrains Rider",
            &["JetBrains Rider #"],
            &["JetBrains Rider"],
            &[r"bin\rider64.exe", r"bin\rider.exe"],
        ),
        editor(
            "RStudio",
            &["RStudio"],
            &["RStudio"],
            &["RStudio", "Posit Software"],
            Icon,
        ),
        jetbrains(
            "JetBrains IntelliJ Idea",
            &["IntelliJ IDEA #"],
            &["IntelliJ IDEA "],
            &[r"bin\idea64.exe", r"bin\idea.exe"],
        ),
        jetbrains(
            "JetBrains IntelliJ Idea Community Edition",
            &["IntelliJ IDEA Community Edition #"],
            &["IntelliJ IDEA Community Edition "],
            &[r"bin\idea64.exe", r"bin\idea.exe"],
        ),
        jetbrains(
            "JetBrains PyCharm",
            &["PyCharm #"],
            &["PyCharm "],
            &[r"bin\pycharm64.exe", r"bin\pycharm.exe"],
        ),
        jetbrains(
            "JetBrains PyCharm Community Edition",
            &["PyCharm Community Edition #"],
            &["PyCharm Community Edition"],
            &[r"bin\pycharm64.exe", r"bin\pycharm.exe"],
        ),
        jetbrains(
            "JetBrains CLion",
            &["CLion #"],
            &["CLion "],
            &[r"bin\clion64.exe", r"bin\clion.exe"],
        ),
        jetbrains(
            "JetBrains RubyMine",
            &["RubyMine #"],
            &["RubyMine "],
            &[r"bin\rubymine64.exe", r"bin\rubymine.exe"],
        ),
        jetbrains(
            "JetBrains GoLand",
            &["GoLand #"],
            &["GoLand "],
            &[r"bin\goland64.exe", r"bin\goland.exe"],
        ),
        editor("JetBrains Fleet", &["Fleet"], &["Fleet "], JETBRAINS, Icon),
        jetbrains(
            "JetBrains DataSpell",
            &["DataSpell #"],
            &["DataSpell "],
            &[r"bin\dataspell64.exe", r"bin\dataspell.exe"],
        ),
        jetbrains(
            "JetBrains RustRover",
            &["RustRover #"],
            &["RustRover "],
            &[r"bin\rustrover64.exe", r"bin\rustrover.exe"],
        ),
        editor(
            "Pulsar",
            &["0949b555-c22c-56b7-873a-a960bdefa81f"],
            &["Pulsar"],
            &["Pulsar-Edit"],
            Location(&[r"..\pulsar\Pulsar.exe"]),
        ),
        editor(
            "Cursor",
            &[
                "62625861-8486-5be9-9e46-1da50df5f8ff",
                "{DADADADA-ADAD-ADAD-ADAD-ADADADADADAD}}_is1",
                "{DBDBDBDB-BDBD-BDBD-BDBD-BDBDBDBDBDBD}}_is1",
            ],
            &["Cursor"],
            &["Cursor AI, Inc.", "Anysphere"],
            Icon,
        ),
        editor(
            "Windsurf",
            &["{5A8B7D94-9B5F-4D1F-93FC-5609F7159349}_is1"],
            &["Windsurf"],
            &["Codeium"],
            Icon,
        ),
        editor(
            "Zed",
            &["{2DB0DA96-CA55-49BB-AF4F-64AF36A86712}_is1"],
            &["Zed"],
            &["Zed Industries"],
            Icon,
        ),
    ];

    /// The version in a key that matches a pattern ending in `#`; other patterns match whole.
    fn matched(pattern: &str, key: &str) -> Option<Vec<u32>> {
        match pattern.strip_suffix('#') {
            Some(product) => key
                .strip_prefix(product)?
                .split('.')
                .map(|part| part.parse().ok())
                .collect(),
            None => key.eq_ignore_ascii_case(pattern).then(Vec::new),
        }
    }

    /// Whether something other than a folder is there. Windows Terminal's shortcut can be seen
    /// but not followed, so `is_file` would miss it.
    fn exists(path: &Path) -> bool {
        path.is_absolute() && path.symlink_metadata().is_ok_and(|found| !found.is_dir())
    }

    /// The executable in an icon value such as `"C:\App\app.exe",0`.
    fn icon_program(icon: &str) -> PathBuf {
        icon.split(',')
            .next()
            .unwrap_or_default()
            .replace('"', "")
            .into()
    }

    fn executable(place: &Place, program: &Program) -> Option<PathBuf> {
        let unquoted = |path: &str| PathBuf::from(path.trim().trim_matches('"'));
        let (folder, programs) = match place {
            Place::Icon => return Some(icon_program(&program.icon)).filter(|path| exists(path)),
            Place::Location(programs) => (unquoted(&program.location), programs),
            Place::Uninstaller(programs) => (
                unquoted(&program.uninstall).parent()?.to_path_buf(),
                programs,
            ),
        };
        programs
            .iter()
            .map(|program| folder.join(program))
            .find(|path| exists(path))
    }

    fn tool(name: &str, program: PathBuf, arguments: &[&str]) -> ExternalTool {
        ExternalTool {
            name: name.into(),
            program,
            arguments: arguments.iter().map(|&argument| argument.into()).collect(),
        }
    }

    pub(super) fn editors(installed: &[Program]) -> Vec<ExternalTool> {
        let mut found = Vec::new();
        for editor in EDITORS {
            let program = editor.keys.iter().find_map(|pattern| {
                let mut matches = installed
                    .iter()
                    .filter_map(|program| Some((matched(pattern, &program.key)?, program)))
                    .filter(|(_, program)| {
                        editor
                            .names
                            .iter()
                            .any(|name| program.name.starts_with(name))
                            && editor.publishers.contains(&program.publisher.as_str())
                    })
                    .collect::<Vec<_>>();
                // The newest version first.
                matches.sort_by(|(left, _), (right, _)| right.cmp(left));
                matches
                    .iter()
                    .find_map(|(_, program)| executable(&editor.place, program))
            });
            if let Some(program) = program {
                found.push(tool(editor.name, program, &[TARGET_PATH]));
            }
        }
        // What JetBrains Toolbox installs is named after the product and its channel.
        for program in installed {
            if program.key.starts_with("JetBrains Toolbox (")
                && !program.name.is_empty()
                && JETBRAINS.contains(&program.publisher.as_str())
                && let Some(end) = program.key.rfind(')')
                && let Some(path) = executable(&Place::Icon, program)
                && !found.iter().any(|tool| tool.name == program.key[..=end])
            {
                found.push(tool(&program.key[..=end], path, &[TARGET_PATH]));
            }
        }
        found
    }

    pub(super) fn installed_programs() -> Vec<Program> {
        const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
        const UNINSTALL_32: &str =
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
        let mut programs = Vec::new();
        for (root, path) in [
            (CURRENT_USER, UNINSTALL),
            (CURRENT_USER, UNINSTALL_32),
            (LOCAL_MACHINE, UNINSTALL),
            (LOCAL_MACHINE, UNINSTALL_32),
        ] {
            let Ok(list) = root.open(path) else {
                continue;
            };
            let Ok(keys) = list.keys() else {
                continue;
            };
            for key in keys {
                let Ok(entry) = list.open(&key) else {
                    continue;
                };
                let value = |name| entry.get_string(name).unwrap_or_default();
                programs.push(Program {
                    name: value("DisplayName"),
                    publisher: value("Publisher"),
                    location: value("InstallLocation"),
                    uninstall: value("UninstallString"),
                    icon: value("DisplayIcon"),
                    key,
                });
            }
        }
        programs
    }

    /// A value of a registry key as a path, when a file is there.
    fn registered(root: &Key, key: &str, value: &str) -> Option<PathBuf> {
        let text = root.open(key).ok()?.get_string(value).ok()?;
        let text = text.trim().trim_matches('"');
        let path = match text.get(..12) {
            Some(prefix) if prefix.eq_ignore_ascii_case("%SystemRoot%") => {
                system_root().join(text[12..].trim_start_matches('\\'))
            }
            _ => text.into(),
        };
        exists(&path).then_some(path)
    }

    fn system_root() -> PathBuf {
        env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from)
    }

    fn under(variable: &str, path: &str) -> Option<PathBuf> {
        Some(PathBuf::from(env::var_os(variable)?).join(path)).filter(|path| exists(path))
    }

    pub(super) fn shells() -> Vec<ExternalTool> {
        let app = |name: &str| {
            registered(
                LOCAL_MACHINE,
                &format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{name}"),
                "",
            )
        };
        let joined = |key: &str, value: &str, program: &str| {
            let folder = LOCAL_MACHINE.open(key).ok()?.get_string(value).ok()?;
            Some(PathBuf::from(folder).join(program)).filter(|path| exists(path))
        };
        let prompt = system_root().join(r"System32\cmd.exe");
        [
            (
                "Command Prompt",
                Some(prompt).filter(|path| exists(path)),
                &[][..],
            ),
            ("PowerShell", app("PowerShell.exe"), &[]),
            (
                "PowerShell Core",
                app("pwsh.exe"),
                &["-WorkingDirectory", TARGET_PATH],
            ),
            ("Hyper", hyper(), &[TARGET_PATH]),
            (
                "Git Bash",
                joined(r"SOFTWARE\GitForWindows", "InstallPath", "git-bash.exe"),
                &["--cd=%TARGET_PATH%"],
            ),
            (
                "Cygwin",
                [
                    r"SOFTWARE\Cygwin\setup",
                    r"SOFTWARE\WOW6432Node\Cygwin\setup",
                ]
                .iter()
                .find_map(|key| joined(key, "rootdir", r"bin\mintty.exe")),
                &[
                    "/bin/sh",
                    "-lc",
                    r#"cd -- "$(cygpath -- "$DESKTOP_NATIVE_OPEN_PATH")" && exec bash"#,
                ],
            ),
            (
                "Warp",
                warp(),
                &["warp://action/new_tab?path=%TARGET_PATH%"],
            ),
            ("WSL", wsl(), &[]),
            (
                "Alacritty",
                registered(
                    CLASSES_ROOT,
                    r"Directory\Background\shell\Open Alacritty here",
                    "Icon",
                ),
                &["--working-directory", TARGET_PATH],
            ),
            (
                "Windows Terminal",
                under("LOCALAPPDATA", r"Microsoft\WindowsApps\wt.exe"),
                &["-d", "."],
            ),
            (
                "Fluent Terminal",
                under("LOCALAPPDATA", r"Microsoft\WindowsApps\flute.exe"),
                &["new"],
            ),
        ]
        .into_iter()
        .filter_map(|(name, program, arguments)| Some(tool(name, program?, arguments)))
        .collect()
    }

    fn hyper() -> Option<PathBuf> {
        // `"…\app-x.x.x\Hyper.exe" "%V"`
        let command = CURRENT_USER
            .open(r"Software\Classes\Directory\Background\shell\Hyper\command")
            .ok()?
            .get_string("")
            .ok()?;
        match command.split('"').nth(1) {
            Some(path) => Some(PathBuf::from(path)).filter(|path| exists(path)),
            None => under("LOCALAPPDATA", r"hyper\Hyper.exe"),
        }
    }

    fn warp() -> Option<PathBuf> {
        const KEY: &str = r"Software\Warp.dev\Warp";
        CURRENT_USER.open(KEY).ok()?;
        registered(CURRENT_USER, KEY, "InstallationPath")
            .or_else(|| under("LOCALAPPDATA", r"warp\Warp\warp.exe"))
            .or_else(|| under("ProgramFiles", r"Warp\warp.exe"))
            .or_else(|| under("ProgramFiles(x86)", r"Warp\warp.exe"))
    }

    /// WSL is part of Windows; it counts once a distribution is installed.
    fn wsl() -> Option<PathBuf> {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let system = system_root().join("System32");
        let (program, config) = (system.join("wsl.exe"), system.join("wslconfig.exe"));
        if !exists(&program) || !exists(&config) {
            return None;
        }
        let mut list = Command::new(config)
            .arg("/list")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match list.try_wait() {
                Ok(Some(status)) => return status.success().then_some(program),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = list.kill();
                    let _ = list.wait();
                    return None;
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn editors_come_from_the_installed_programs() {
            let scratch = tempfile::tempdir().unwrap();
            let install = |folder: &str, program: &str| {
                let folder = scratch.path().join(folder);
                let program = folder.join(program);
                std::fs::create_dir_all(program.parent().unwrap()).unwrap();
                std::fs::write(&program, b"").unwrap();
                (folder.to_string_lossy().into_owned(), program)
            };
            let (sublime, subl) = install("Sublime Text", "subl.exe");
            let (old, _) = install("WebStorm 9", r"bin\webstorm64.exe");
            let (new, webstorm) = install("WebStorm 10", r"bin\webstorm64.exe");
            let (_, notepad) = install("Notepad", "notepad++.exe");
            let (_, toolbox) = install("Toolbox", "idea64.exe");
            let program = |key: &str, name: &str, publisher: &str| Program {
                key: key.into(),
                name: name.into(),
                publisher: publisher.into(),
                ..Default::default()
            };
            let installed = [
                Program {
                    location: old,
                    ..program("WebStorm 2025.3.9", "WebStorm 2025.3.9", "JetBrains s.r.o.")
                },
                Program {
                    location: new,
                    ..program(
                        "WebStorm 2025.3.10",
                        "WebStorm 2025.3.10",
                        "JetBrains s.r.o.",
                    )
                },
                Program {
                    location: sublime.clone(),
                    ..program("Sublime Text_is1", "Sublime Text", "Sublime HQ Pty Ltd")
                },
                // Someone else's program under an editor's name.
                Program {
                    location: sublime,
                    ..program("Brackets", "Brackets", "Unknown")
                },
                Program {
                    icon: format!("\"{}\",0", notepad.display()),
                    ..program("Notepad++", "Notepad++ (64-bit x64)", "Notepad++ Team")
                },
                Program {
                    icon: toolbox.to_string_lossy().into_owned(),
                    ..program(
                        "JetBrains Toolbox (IntelliJ IDEA) 1a2b",
                        "IntelliJ IDEA 2026.1",
                        "JetBrains s.r.o.",
                    )
                },
                // Uninstalled, but still listed.
                Program {
                    location: scratch.path().join("gone").to_string_lossy().into_owned(),
                    ..program("Android Studio", "Android Studio", "Google LLC")
                },
            ];
            let found = editors(&installed)
                .into_iter()
                .map(|tool| (tool.name, tool.program))
                .collect::<Vec<_>>();
            assert_eq!(
                found,
                [
                    ("Sublime Text".to_owned(), subl),
                    ("JetBrains Webstorm".to_owned(), webstorm),
                    ("Notepad++".to_owned(), notepad),
                    ("JetBrains Toolbox (IntelliJ IDEA)".to_owned(), toolbox),
                ]
            );
        }

        #[test]
        fn command_prompt_is_the_first_shell() {
            let shells = shells();
            assert_eq!(shells[0].name, "Command Prompt");
            assert!(shells.iter().all(|shell| exists(&shell.program)));
        }
    }
}
