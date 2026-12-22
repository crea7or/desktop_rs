use anyhow::{Context, Result, bail, ensure};
use desktop_core::{
    CancelToken, Key, Preferences, Registration, RegistrationLocation, RepositoryId, Theme, Value,
};
use desktop_git::Git;
use desktop_platform::{
    NativeProcess, Paths, directory_identity, lock_profile_for_maintenance, resolve_git,
};
use desktop_storage::Store;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Seek, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const LIMIT: u64 = 8 * 1024 * 1024;
const LIMIT_ROWS: usize = 2_000;
const LATEST_INDEXED_DB: u32 = 110;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    format: u32,
    source: String,
    indexed_db_version: u32,
    last_selected: Option<u64>,
    repositories: Vec<LegacyRepository>,
    settings: LegacySettings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyRepository {
    id: u64,
    path: PathBuf,
    alias: Option<String>,
    missing: bool,
    git_dir: Option<PathBuf>,
    main_path: Option<PathBuf>,
    has_association: bool,
    has_workflow_state: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySettings {
    theme: Option<String>,
    tab_size: Option<String>,
}

#[derive(Serialize)]
struct Report {
    action: &'static str,
    indexed_db_version: u32,
    source_entries: usize,
    registrations: usize,
    missing_registrations: usize,
    imported_settings: bool,
    existing_or_duplicate: Vec<u64>,
    unavailable: Vec<u64>,
    deferred_network: Vec<u64>,
    stale_worktree_hints: Vec<u64>,
    omitted_associations: usize,
    omitted_workflow_state: usize,
    omitted_aliases: usize,
    omitted_setting_values: usize,
    kept_native_settings: bool,
}

fn assert_native_destination(profile: &Path) -> Result<()> {
    for directory in profile.ancestors() {
        for marker in ["IndexedDB", "Local Storage", "Local State"] {
            ensure!(
                !directory.join(marker).try_exists()?,
                "Choose a separate native profile and save the report outside the Electron profile."
            );
        }
    }
    Ok(())
}

fn local_path(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_)))
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn prepare(
    git: &Git,
    mut source: Export,
    existing: Vec<Registration>,
    saved_settings: bool,
    apply: bool,
) -> Result<(Vec<Registration>, Option<Preferences>, Report)> {
    let mut report = Report {
        action: if apply { "import" } else { "preview" },
        indexed_db_version: source.indexed_db_version,
        source_entries: source.repositories.len(),
        registrations: 0,
        missing_registrations: 0,
        imported_settings: false,
        existing_or_duplicate: Vec::new(),
        unavailable: Vec::new(),
        deferred_network: Vec::new(),
        stale_worktree_hints: Vec::new(),
        omitted_associations: 0,
        omitted_workflow_state: 0,
        omitted_aliases: 0,
        omitted_setting_values: 0,
        kept_native_settings: saved_settings,
    };
    let mut ids = HashSet::new();
    ensure!(
        source
            .repositories
            .iter()
            .all(|entry| entry.id > 0 && ids.insert(entry.id)),
        "The legacy export contains invalid or duplicate record IDs."
    );
    let mut paths = HashSet::new();
    let mut identities = HashSet::new();
    for entry in existing {
        paths.insert(path_key(&entry.path));
        if let Some(location) = entry.location {
            identities.insert(location.git_identity);
        } else if let Some(dir) = entry.git_dir
            && let Ok(identity) = directory_identity(&dir)
        {
            identities.insert(identity);
        }
    }

    let cancel = CancelToken::default();
    let mut additions = Vec::new();
    source
        .repositories
        .sort_by_key(|entry| (Some(entry.id) != source.last_selected, entry.id));
    for entry in source.repositories {
        report.omitted_associations += usize::from(entry.has_association);
        report.omitted_workflow_state += usize::from(entry.has_workflow_state);
        if !local_path(&entry.path) {
            if entry.path.is_absolute() {
                report.deferred_network.push(entry.id);
            } else {
                report.unavailable.push(entry.id);
            }
            continue;
        }
        if paths.contains(&path_key(&entry.path)) {
            report.existing_or_duplicate.push(entry.id);
            continue;
        }

        let discovered = (|| {
            let worktree = git.discover(&entry.path, &cancel).ok()?;
            let git_identity = directory_identity(&worktree.git_dir).ok()?;
            let common_identity = directory_identity(&worktree.common_dir).ok()?;
            let main_path = git.main_worktree(&worktree, &cancel).ok()?;
            Some((
                worktree,
                RegistrationLocation {
                    git_identity,
                    common_identity,
                    main_path,
                },
            ))
        })();

        let (path, git_dir, location) = if let Some((worktree, location)) = discovered {
            if fs::canonicalize(&entry.path).ok() != fs::canonicalize(&worktree.root).ok() {
                report.unavailable.push(entry.id);
                continue;
            }
            if entry
                .git_dir
                .as_ref()
                .is_some_and(|p| path_key(p) != path_key(&worktree.git_dir))
                || entry.main_path.as_ref().is_some_and(|p| {
                    location
                        .main_path
                        .as_ref()
                        .is_none_or(|main| path_key(p) != path_key(main))
                })
            {
                report.stale_worktree_hints.push(entry.id);
            }
            if paths.contains(&path_key(&worktree.root))
                || !identities.insert(location.git_identity)
            {
                report.existing_or_duplicate.push(entry.id);
                continue;
            }
            (worktree.root, Some(worktree.git_dir), Some(location))
        } else if entry.missing
            && matches!(fs::symlink_metadata(&entry.path), Err(error) if error.kind() == ErrorKind::NotFound)
        {
            report.missing_registrations += 1;
            if entry.git_dir.is_some() || entry.main_path.is_some() {
                report.stale_worktree_hints.push(entry.id);
            }
            (entry.path, None, None)
        } else {
            report.unavailable.push(entry.id);
            continue;
        };
        paths.insert(path_key(&path));
        let had_alias = entry.alias.is_some();
        let alias = entry.alias.filter(|name| {
            !name.trim().is_empty()
                && name.chars().count() <= 255
                && !name.chars().any(char::is_control)
        });
        report.omitted_aliases += usize::from(had_alias && alias.is_none());
        additions.push(Registration {
            id: RepositoryId(0),
            path,
            alias,
            git_dir,
            location,
        });
    }

    let mut preferences = Preferences::default();
    let mut mapped = false;
    if let Some(theme) = source.settings.theme {
        let value = match theme.as_str() {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            "system" => Some(Theme::System),
            _ => None,
        };
        if let Some(value) = value {
            mapped |= preferences.set(Key::Theme, Value::Theme(value));
        } else {
            report.omitted_setting_values += 1;
        }
    }
    if let Some(tabs) = source.settings.tab_size {
        if tabs
            .parse()
            .is_ok_and(|size| preferences.set(Key::TabSize, Value::TabSize(size)))
        {
            mapped = true;
        } else {
            report.omitted_setting_values += 1;
        }
    }
    report.imported_settings = mapped && !saved_settings;
    report.registrations = additions.len();
    Ok((
        additions,
        report.imported_settings.then_some(preferences),
        report,
    ))
}

fn path_key(path: &Path) -> String {
    let name = path.to_string_lossy();
    #[cfg(windows)]
    return name.replace('/', "\\").to_lowercase();
    #[cfg(not(windows))]
    name.into_owned()
}

pub fn run(apply: bool, mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let source_path = super::Options::absolute_path(args.next(), "the legacy migration action")?;
    let mut profile = None;
    let mut report_path = None;
    let mut git = None;
    while let Some(arg) = args.next() {
        let target = match arg.to_str() {
            Some("--profile") if profile.is_none() => &mut profile,
            Some("--report") if report_path.is_none() => &mut report_path,
            Some("--git") if git.is_none() => &mut git,
            _ => {
                bail!("Use --profile, --report and optionally --git after the legacy export path.")
            }
        };
        *target = Some(super::Options::absolute_path(
            args.next(),
            &arg.to_string_lossy(),
        )?);
    }
    let profile = profile.context("Choose a separate native profile with --profile.")?;
    let report_path = report_path.context("Choose a new report file with --report.")?;
    let report_directory = report_path
        .parent()
        .context("Choose a report file.")?
        .canonicalize()?;
    assert_native_destination(&report_directory)?;
    assert_native_destination(&profile)?;
    if profile.try_exists()? {
        assert_native_destination(&profile.canonicalize()?)?;
        if !profile.join("desktop-native.sqlite3").try_exists()? {
            for entry in fs::read_dir(&profile)? {
                ensure!(
                    entry?.file_name() == "instance.lock",
                    "Choose an empty or existing native profile."
                );
            }
        }
    }
    for path in [
        profile.join("instance.lock"),
        profile.join("desktop-native.sqlite3"),
    ] {
        if let Ok(info) = fs::symlink_metadata(path) {
            ensure!(
                info.is_file() && !info.file_type().is_symlink(),
                "The native database and profile lease must be regular files."
            );
        }
    }
    let mut bytes = Vec::new();
    File::open(&source_path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
        "The legacy export exceeds 8 MiB."
    );
    let source: Export = serde_json::from_slice(&bytes).map_err(|error| {
        anyhow::anyhow!(
            "Invalid legacy export at line {}, column {}.",
            error.line(),
            error.column()
        )
    })?;
    ensure!(
        source.format == 1
            && source.source == "github-desktop"
            && (10..=LATEST_INDEXED_DB).contains(&source.indexed_db_version)
            && source.indexed_db_version.is_multiple_of(10),
        "The legacy export format or Electron database version is unsupported."
    );
    ensure!(
        source.repositories.len() <= LIMIT_ROWS,
        "The legacy export contains more than 2000 repositories."
    );

    let paths = Paths::resolve(Some(profile), &std::env::current_exe()?)?;
    let resolved = resolve_git(git.as_deref(), &paths.resources)?;
    let git =
        Git::new(resolved.path, Arc::new(NativeProcess)).with_search_path(resolved.search_path);
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(report_path)
        .context("Choose a report path that does not already exist.")?;
    let result: Result<()> = (|| {
        let _lease = if apply {
            Some(lock_profile_for_maintenance(&paths.profile)?)
        } else {
            None
        };
        let snapshot = Store::read_profile(&paths.profile)?;
        let existing = snapshot
            .as_ref()
            .map(Store::registrations)
            .transpose()?
            .unwrap_or_default();
        let saved = snapshot
            .as_ref()
            .map(Store::has_saved_preferences)
            .transpose()?
            .unwrap_or_default();
        drop(snapshot);
        let version = source.indexed_db_version;
        let (registrations, preferences, mut report) =
            prepare(&git, source, existing, saved, apply)?;
        let mut write_report = |report: &Report| -> Result<()> {
            serde_json::to_writer_pretty(&mut output, report)?;
            output.write_all(b"\n")?;
            output.sync_all()?;
            Ok(())
        };
        if apply && (!registrations.is_empty() || preferences.is_some()) {
            let mut store = Store::open(&paths.profile)?;
            store.import_registrations(
                &registrations,
                preferences.as_ref(),
                version,
                |added, settings| {
                    report.registrations = added;
                    report.imported_settings = settings;
                    write_report(&report)
                },
            )
        } else {
            write_report(&report)
        }
    })();
    if let Err(error) = &result {
        // The command has no GUI error dialog. Keep a local, path-free diagnostic.
        if output.set_len(0).is_ok() && output.rewind().is_ok() {
            let _ = serde_json::to_writer(
                &mut output,
                &serde_json::json!({
                    "action": if apply { "import" } else { "preview" },
                    "error": error.to_string(),
                }),
            );
        }
    }
    result
}
