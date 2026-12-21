use super::{Result, arguments, checked, local_process_error, read_limited};
use crate::Git;
use desktop_core::{CancelToken, InputGate, ObjectId, Status, Worktree};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

const STASH_LOG_LIMIT: u64 = 16 * 1024 * 1024;

impl Git {
    pub(super) fn drop_native_stash(
        &self,
        worktree: &Worktree,
        stash: &ObjectId,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<String> {
        let format = self
            .read(
                &worktree.root,
                "ref storage",
                &["rev-parse", "--show-ref-format"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if format != b"files\n" {
            return Err(
                "Dropping a native stash requires Git's files ref backend in this preview.".into(),
            );
        }
        let snapshot = self.review_stash_drop(worktree, stash, cancel)?;
        let recovery = format!("refs/desktop-native/dropped-stashes/{}", stash.as_str());
        let store = self
            .local_command(
                &worktree.root,
                &arguments(&["update-ref", "--no-deref", &recovery, stash.as_str(), ""]),
                None,
                None,
                cancel,
            )
            .and_then(checked);
        if let Err(error) = store {
            let existing = self
                .read(
                    &worktree.root,
                    "stash recovery ref",
                    &["rev-parse", "--verify", "--quiet", &recovery],
                    cancel,
                )
                .map_err(|_| error.clone())?;
            if existing.strip_suffix(b"\n") != Some(stash.as_str().as_bytes()) {
                return Err(
                    "The stash recovery ref already points elsewhere. The stash was kept.".into(),
                );
            }
        }
        self.expect_direct_ref(worktree, &recovery, cancel)?;
        if snapshot.next_tip.is_some() {
            self.drop_from_stack(worktree, stash, expected, &snapshot, &recovery, cancel)?;
            return Ok(format!(
                "Dropped native stash {}. Recovery ref: {recovery}.",
                stash.short()
            ));
        }

        // Check the reflog after Git has locked refs/stash. An object-ID check alone
        // would miss a reflog append that reused the same tip.
        let input = format!(
            "start\noption no-deref\nverify {recovery} {id}\noption no-deref\ndelete refs/stash {id}\nprepare\n",
            id = stash.as_str()
        );
        let mut spec = self.local_spec(
            &worktree.root,
            &arguments(&["update-ref", "--stdin"]),
            None,
            Some(input.into_bytes()),
            &[],
        );
        spec.timeout = Duration::from_secs(30);
        let mut decision = None;
        let output = self
            .process
            .run_with_input_gate(
                &spec,
                cancel,
                InputGate {
                    acknowledgment: b"start: ok\nprepare: ok\n",
                    finish: &mut || {
                        decision = Some(
                            self.expect_local(worktree, expected, cancel)
                                .and_then(|()| {
                                    self.review_stash_drop(worktree, stash, cancel)
                                        .and_then(|current| snapshot.require_match(&current))
                                })
                                .and_then(|()| self.expect_direct_ref(worktree, &recovery, cancel)),
                        );
                        if decision.as_ref().is_some_and(|decision| decision.is_ok()) {
                            b"commit\n"
                        } else {
                            b"abort\n"
                        }
                    },
                },
            )
            .map_err(local_process_error)
            .and_then(checked);
        if let Some(Err(error)) = decision {
            return Err(format!("{error} The reviewed stash was kept."));
        }
        let output = output.map_err(|error| {
            format!("{error} The stash object remains recoverable at {recovery}.")
        })?;
        if output.stdout != b"start: ok\nprepare: ok\ncommit: ok\n" {
            return Err(format!(
                "Git did not confirm the stash drop. Inspect the stash list. Its object is recoverable at {recovery}."
            ));
        }
        Ok(format!(
            "Dropped native stash {}. Recovery ref: {recovery}.",
            stash.short()
        ))
    }

    fn review_stash_drop(
        &self,
        worktree: &Worktree,
        stash: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<StashDrop> {
        self.expect_direct_ref(worktree, "refs/stash", cancel)?;
        let entries = self.stashes(worktree, cancel)?;
        let mut matches = entries.iter().filter(|entry| &entry.id == stash);
        if !matches
            .next()
            .is_some_and(|entry| entry.native_origin.is_some())
            || matches.next().is_some()
        {
            return Err(
                "Drop requires one unambiguous occurrence of a native-created stash.".into(),
            );
        }
        let path = worktree.common_dir.join("logs/refs/stash");
        let log =
            read_limited(&path, STASH_LOG_LIMIT)?.ok_or("The stash reflog is unavailable.")?;
        let lines = log
            .strip_suffix(b"\n")
            .ok_or("The stash reflog is incomplete.")?
            .split(|byte| *byte == b'\n')
            .collect::<Vec<_>>();
        let width = stash.as_str().len();
        let mut selected = None;
        if lines.len() != entries.len() {
            return Err("The stash reflog and Git's stash list differ.".into());
        }
        for (offset, (line, entry)) in lines.iter().zip(entries.iter().rev()).enumerate() {
            if line.get(width) != Some(&b' ')
                || line.get(width * 2 + 1) != Some(&b' ')
                || !line[..width].iter().all(u8::is_ascii_hexdigit)
                || &line[width + 1..width * 2 + 1] != entry.id.as_str().as_bytes()
            {
                return Err("The stash reflog and Git's stash list differ.".into());
            }
            if &entry.id == stash {
                selected = Some(offset);
            }
        }
        let selected = selected.ok_or("The reviewed stash is no longer listed.")?;
        let tip = entries[0].id.clone();
        let next_tip = match entries.len() {
            1 => None,
            _ if tip == *stash => Some(entries[1].id.clone()),
            _ => Some(tip.clone()),
        };
        Ok(StashDrop {
            log,
            selected,
            tip,
            next_tip,
        })
    }

    fn drop_from_stack(
        &self,
        worktree: &Worktree,
        stash: &ObjectId,
        expected: &Status,
        snapshot: &StashDrop,
        recovery: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        let reference = worktree.common_dir.join("refs/stash");
        let log = worktree.common_dir.join("logs/refs/stash");
        let recovery_ref = worktree.common_dir.join(recovery);
        // The files backend serializes both append and expiry with the ref lock.
        // Reserve the reflog lock too and keep both until publication or rollback.
        let _ref_lock = StashLock::acquire(&worktree.common_dir, &reference)?;
        let _log_lock = StashLock::acquire(&worktree.common_dir, &log)?;
        let _recovery_lock = StashLock::acquire(&worktree.common_dir, &recovery_ref)?;
        self.expect_local(worktree, expected, cancel)?;
        snapshot.require_match(&self.review_stash_drop(worktree, stash, cancel)?)?;
        self.expect_direct_ref(worktree, recovery, cancel)?;
        if !self.ref_matches(worktree, recovery, stash.as_str(), cancel)? {
            return Err("The stash recovery ref changed. The stash was kept.".into());
        }
        let old_ref = format!("{}\n", snapshot.tip.as_str());
        let loose_ref = read_limited(&reference, 256)?;
        if !self.ref_matches(worktree, "refs/stash", snapshot.tip.as_str(), cancel)?
            || loose_ref
                .as_deref()
                .is_some_and(|bytes| bytes != old_ref.as_bytes())
        {
            return Err("The stash tip changed. The stash was kept.".into());
        }
        let next_tip = snapshot
            .next_tip
            .as_ref()
            .ok_or("The stack has no remaining tip.")?;
        let projected = snapshot.without_selected();
        let new_log = prepare_replacement(&log, &projected)?;
        let verify_published = |tip: &ObjectId| -> Result<()> {
            if read_limited(&log, STASH_LOG_LIMIT)?.as_deref() != Some(projected.as_slice())
                || !self.ref_matches(
                    worktree,
                    "refs/stash",
                    tip.as_str(),
                    &CancelToken::default(),
                )?
            {
                return Err("The updated stash metadata could not be verified.".into());
            }
            Ok(())
        };
        if cancel.is_cancelled() {
            return Err("The stash drop was cancelled before publication.".into());
        }
        if snapshot.tip == *next_tip {
            publish_replacement(new_log, &log)?;
            return verify_published(&snapshot.tip).map_err(|error| {
                format!(
                    "{error} Inspect the stack. The removed object is recoverable at {recovery}."
                )
            });
        }

        let next_ref = format!("{}\n", next_tip.as_str());
        let new_ref = prepare_replacement(&reference, next_ref.as_bytes())?;
        let old_log = prepare_replacement(&log, &snapshot.log)?;
        // Save both original files before publishing either half of a tip drop.
        // If rollback fails or the app exits mid-write, leave these files for inspection.
        let journal = tempfile::Builder::new()
            .prefix("desktop-native-stash-drop-")
            .tempdir_in(&worktree.common_dir)
            .map_err(|_| "Could not prepare stash-drop recovery files.")?;
        let originals = [
            ("stash-reflog-before", snapshot.log.as_slice()),
            ("stash-ref-before", old_ref.as_bytes()),
            (
                "stash-ref-layout",
                if loose_ref.is_some() {
                    b"loose\n".as_slice()
                } else {
                    b"packed\n".as_slice()
                },
            ),
        ];
        for (name, data) in originals {
            File::create_new(journal.path().join(name))
                .and_then(|mut file| file.write_all(data).and_then(|()| file.sync_all()))
                .map_err(|_| "Could not save the original stash metadata.")?;
        }
        let journal = journal.keep();
        if let Err(error) = publish_replacement(new_log, &log) {
            return Err(format!(
                "{error} Original stash metadata: {}.",
                journal.display()
            ));
        }
        let ref_update = if loose_ref.is_some() {
            publish_replacement(new_ref, &reference)
        } else {
            // A loose override changes the effective tip without touching packed-refs.
            new_ref
                .persist_noclobber(&reference)
                .map(|_| ())
                .map_err(|_| "Could not publish a loose stash tip.".to_owned())
        };
        if let Err(error) = ref_update {
            if publish_replacement(old_log, &log).is_err() {
                return Err(format!(
                    "{error} The stash tip and list need inspection. Original stash metadata: {}.",
                    journal.display()
                ));
            }
            return Err(format!(
                "{error} Restored the original stash list. Original stash metadata: {}.",
                journal.display()
            ));
        }
        verify_published(next_tip).map_err(|error| {
            format!("{error} Original stash metadata: {}. The removed object is recoverable at {recovery}.", journal.display())
        })?;
        // Preserve the recovery files if cleanup is interrupted or denied.
        for (name, _) in originals {
            let _ = fs::remove_file(journal.join(name));
        }
        let _ = fs::remove_dir(journal);
        Ok(())
    }

    fn ref_matches(
        &self,
        worktree: &Worktree,
        reference: &str,
        oid: &str,
        cancel: &CancelToken,
    ) -> Result<bool> {
        let output = self
            .output(
                &worktree.root,
                "stash ref value",
                &["show-ref", "--verify", "--hash", reference],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        Ok(output.status.success() && output.stdout.strip_suffix(b"\n") == Some(oid.as_bytes()))
    }

    fn expect_direct_ref(
        &self,
        worktree: &Worktree,
        reference: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        let symbolic = self
            .output(
                &worktree.root,
                "stash ref type",
                &["symbolic-ref", "--quiet", reference],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if symbolic.status.code() != Some(1) {
            return Err("The stash or its recovery ref is symbolic or unavailable.".into());
        }
        Ok(())
    }
}

struct StashDrop {
    log: Vec<u8>,
    selected: usize,
    tip: ObjectId,
    next_tip: Option<ObjectId>,
}

impl StashDrop {
    fn require_match(&self, current: &Self) -> Result<()> {
        if self.log != current.log || self.tip != current.tip || self.selected != current.selected {
            return Err("The stash stack changed. Review the stash again.".into());
        }
        Ok(())
    }

    fn without_selected(&self) -> Vec<u8> {
        let mut rewritten = Vec::with_capacity(self.log.len());
        let width = self.tip.as_str().len();
        let mut removed = None;
        for (offset, line) in self.log.split_inclusive(|byte| *byte == b'\n').enumerate() {
            if offset == self.selected {
                removed = Some(line);
                continue;
            }
            if let Some(previous) = removed.take()
                && line[..width] == previous[width + 1..width * 2 + 1]
            {
                rewritten.extend_from_slice(&previous[..width]);
                rewritten.extend_from_slice(&line[width..]);
            } else {
                rewritten.extend_from_slice(line);
            }
        }
        rewritten
    }
}

struct StashLock {
    path: PathBuf,
    token: Vec<u8>,
}

impl StashLock {
    fn acquire(common: &Path, target: &Path) -> Result<Self> {
        let parent = target.parent().ok_or("Invalid stash metadata path.")?;
        let relative = parent
            .strip_prefix(common)
            .map_err(|_| "Invalid stash metadata directory.")?;
        let mut directory = common.to_owned();
        for component in relative.components() {
            directory.push(component);
            match fs::create_dir(&directory) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err("The stash metadata directory is unavailable.".into()),
            }
            if !directory
                .canonicalize()
                .is_ok_and(|resolved| resolved == directory && resolved.is_dir())
            {
                return Err("The stash metadata directory is redirected.".into());
            }
        }
        let reservation = tempfile::Builder::new()
            .prefix("desktop-native-stash-lock-")
            .rand_bytes(16)
            .tempdir_in(common)
            .map_err(|_| "Could not generate a stash-lock identifier.")?;
        let token = reservation
            .path()
            .file_name()
            .ok_or("Invalid stash-lock identifier.")?
            .as_encoded_bytes()
            .to_vec();
        let path = target.with_extension("lock");
        let mut file = File::create_new(&path)
            .map_err(|_| "Git stash metadata is locked. Existing locks were kept.")?;
        if file
            .write_all(&token)
            .and_then(|()| file.sync_all())
            .is_err()
        {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err("Could not identify the stash lock.".into());
        }
        Ok(Self { path, token })
    }
}

impl Drop for StashLock {
    fn drop(&mut self) {
        if read_limited(&self.path, 256).ok().flatten().as_deref() == Some(self.token.as_slice()) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn prepare_replacement(path: &Path, data: &[u8]) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().ok_or("Invalid stash metadata path.")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| "Could not prepare the stash metadata update.")?;
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => file
            .as_file()
            .set_permissions(metadata.permissions())
            .map_err(|_| "Could not retain stash metadata permissions.")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err("Could not read stash metadata permissions.".into()),
    }
    file.write_all(data)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| "Could not save the stash metadata update.")?;
    Ok(file)
}

fn publish_replacement(file: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    file.persist(path)
        .map(|_| ())
        .map_err(|_| "Could not publish the stash metadata update.".into())
}
