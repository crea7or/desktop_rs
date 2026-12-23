use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The file's kind and format version.
const HEADER: &[u8; 8] = b"DNGRAPH1";
const CHECKSUM: usize = 32;
const MOST_FILES: usize = 20;
const MOST_BYTES: u64 = 256 * 1024 * 1024;

/// One cache file per repository, named by its common identity so that linked worktrees share
/// it. Everything here can be read from Git again, so a file that is missing, damaged or from
/// another version is simply not there.
pub struct GraphFiles(PathBuf);

impl GraphFiles {
    pub fn new(directory: PathBuf) -> Self {
        Self(directory)
    }

    fn path(&self, identity: &[u8; 16]) -> PathBuf {
        let name: String = identity.iter().map(|byte| format!("{byte:02x}")).collect();
        self.0.join(name + ".graph")
    }

    pub fn load(&self, identity: &[u8; 16]) -> Option<Vec<u8>> {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.path(identity))
            .ok()?;
        let size = file.metadata().ok()?.len();
        if size > MOST_BYTES {
            return None;
        }
        let mut bytes = Vec::with_capacity(size as usize);
        file.read_to_end(&mut bytes).ok()?;
        let (header, rest) = bytes.split_at_checked(HEADER.len())?;
        let (checksum, body) = rest.split_at_checked(CHECKSUM)?;
        if header != HEADER || Sha256::digest(body)[..] != *checksum {
            return None;
        }
        // The least recently used file is dropped first.
        let _ = file.set_modified(SystemTime::now());
        bytes.drain(..HEADER.len() + CHECKSUM);
        Some(bytes)
    }

    pub fn save(&self, identity: &[u8; 16], body: &[u8]) -> Result<()> {
        self.save_within(identity, body, MOST_FILES, MOST_BYTES)
    }

    fn save_within(
        &self,
        identity: &[u8; 16],
        body: &[u8],
        most_files: usize,
        most_bytes: u64,
    ) -> Result<()> {
        fs::create_dir_all(&self.0).context("Could not create the cache folder")?;
        let path = self.path(identity);
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let written = (|| {
            let mut file = fs::File::create(&temporary)?;
            file.write_all(HEADER)?;
            file.write_all(&Sha256::digest(body)[..])?;
            file.write_all(body)?;
            drop(file);
            fs::rename(&temporary, &path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        written.context("Could not write the cache file")?;
        self.trim(&path, most_files, most_bytes);
        Ok(())
    }

    pub fn remove(&self, identity: &[u8; 16]) {
        let _ = fs::remove_file(self.path(identity));
    }

    /// Drops the least recently used files over the limits, never the one just written unless
    /// it is too large by itself.
    fn trim(&self, newest: &Path, most_files: usize, most_bytes: u64) {
        let Ok(entries) = fs::read_dir(&self.0) else {
            return;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "graph")
            })
            .filter_map(|path| {
                let metadata = path.metadata().ok()?;
                Some((
                    path != newest,
                    metadata.modified().ok()?,
                    metadata.len(),
                    path,
                ))
            })
            .collect();
        files.sort_by(|left, right| (left.0, right.1).cmp(&(right.0, left.1)));
        let mut total = 0;
        for (index, (_, _, size, path)) in files.into_iter().enumerate() {
            total += size;
            if index >= most_files || total > most_bytes {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_checked_and_the_oldest_are_dropped() {
        let scratch = tempfile::tempdir().unwrap();
        let files = GraphFiles::new(scratch.path().join("graphs"));
        let id = |number| [number; 16];
        assert_eq!(files.load(&id(1)), None);
        files.save(&id(1), b"one").unwrap();
        assert_eq!(files.load(&id(1)).as_deref(), Some(&b"one"[..]));
        files.save(&id(1), b"again").unwrap();
        assert_eq!(files.load(&id(1)).as_deref(), Some(&b"again"[..]));

        let path = files.path(&id(1));
        let bytes = fs::read(&path).unwrap();
        for index in 0..bytes.len() {
            let mut damaged = bytes.clone();
            damaged[index] ^= 1;
            fs::write(&path, damaged).unwrap();
            assert_eq!(files.load(&id(1)), None);
        }
        fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(files.load(&id(1)), None);

        let age = |number: u8, seconds| {
            fs::OpenOptions::new()
                .write(true)
                .open(files.path(&id(number)))
                .unwrap()
                .set_modified(SystemTime::now() - std::time::Duration::from_secs(seconds))
                .unwrap();
        };
        for number in 1..=3 {
            files.save(&id(number), b"body").unwrap();
            age(number, 100 - u64::from(number));
        }
        // Reading the oldest makes it the most recently used.
        files.load(&id(1)).unwrap();
        files.save_within(&id(4), b"body", 2, 1_000).unwrap();
        assert_eq!(
            [1, 2, 3, 4].map(|number| files.load(&id(number)).is_some()),
            [true, false, false, true]
        );
        files.save_within(&id(5), b"body", 9, 50).unwrap();
        assert_eq!(
            fs::read_dir(scratch.path().join("graphs")).unwrap().count(),
            1
        );
        files.remove(&id(5));
        assert_eq!(files.load(&id(5)), None);
    }
}
