mod graphs;
pub use graphs::GraphFiles;

use anyhow::{Context, Result, bail};
use desktop_core::{
    CommitIdentity, GitHubAccount, IdentityPerson, Preferences, Registration, RegistrationLocation,
    RepositoryId, SavedGitHubAccount, SyncPreferences, Worktree,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::path::{Path, PathBuf};

const SCHEMA: i64 = 8;

pub struct Store(Connection);

fn github_repository_key(registration: &Registration) -> Vec<u8> {
    registration.location.as_ref().map_or_else(
        || registration.id.0.to_le_bytes().to_vec(),
        |location| location.common_identity.to_vec(),
    )
}

impl Store {
    pub fn read_profile(profile: &Path) -> Result<Option<Self>> {
        let path = profile.join("desktop-native.sqlite3");
        if !path.try_exists()? {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .context("Could not read the native profile database")?;
        if Self::check_version(&conn)? != SCHEMA {
            bail!("Open and close this native profile with the current build before importing.");
        }
        Ok(Some(Self(conn)))
    }

    pub fn has_saved_preferences(&self) -> Result<bool> {
        Ok(self
            .0
            .query_row("SELECT EXISTS (SELECT 1 FROM preferences)", [], |row| {
                row.get(0)
            })?)
    }

    pub fn import_registrations(
        &mut self,
        registrations: &[Registration],
        preferences: Option<&Preferences>,
        source_version: u32,
        before_commit: impl FnOnce(usize, bool) -> Result<()>,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut inserted = 0;
        for registration in registrations {
            let location = registration.location.as_ref();
            inserted += tx.execute(
                "INSERT INTO repositories (path, alias, git_dir, git_identity, common_identity, main_path)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(path) DO NOTHING",
                params![
                    encode_path(&registration.path),
                    registration.alias,
                    registration.git_dir.as_deref().map(encode_path),
                    location.map(|location| &location.git_identity[..]),
                    location.map(|location| &location.common_identity[..]),
                    location.and_then(|location| location.main_path.as_deref()).map(encode_path),
                ],
            )?;
        }
        let imported_preferences = if let Some(preferences) = preferences {
            tx.execute(
                "INSERT INTO preferences (id, data) VALUES (1, ?1) ON CONFLICT(id) DO NOTHING",
                [serde_json::to_string(preferences)?],
            )? > 0
        } else {
            false
        };
        if inserted > 0 || imported_preferences {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS legacy_imports (
                    id INTEGER PRIMARY KEY, format INTEGER NOT NULL, indexed_db_version INTEGER NOT NULL,
                    added INTEGER NOT NULL, preferences INTEGER NOT NULL
                 );",
            )?;
            tx.execute(
                "INSERT INTO legacy_imports (format, indexed_db_version, added, preferences) VALUES (1, ?1, ?2, ?3)",
                params![source_version, inserted, imported_preferences],
            )?;
        }
        before_commit(inserted, imported_preferences)?;
        tx.commit()
            .context("Could not commit the legacy profile import")?;
        Ok(())
    }

    pub fn open(profile: &Path) -> Result<Self> {
        let path = profile.join("desktop-native.sqlite3");
        if path.exists() {
            let inspection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("Could not read the native profile database")?;
            Self::check_version(&inspection)?;
        }
        let mut conn = Connection::open(path)
            .context("Could not open the native profile. Check folder permissions.")?;
        Self::migrate(&mut conn, false)?;
        Ok(Self(conn))
    }

    fn check_version(conn: &Connection) -> Result<i64> {
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > SCHEMA {
            bail!(
                "This profile requires a newer native build. Reopen it with that build or select a separate profile."
            );
        }
        Ok(version)
    }

    fn migrate(conn: &mut Connection, fail_before_commit: bool) -> Result<()> {
        let version = Self::check_version(conn)?;
        if version == SCHEMA {
            return Ok(());
        }
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if version < 1 {
            tx.execute_batch(
                "CREATE TABLE preferences (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL);
                 CREATE TABLE repositories (id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE);",
            )?;
        }
        if version < 2 {
            tx.execute("ALTER TABLE repositories ADD COLUMN alias TEXT", [])?;
        }
        if version < 3 {
            tx.execute("ALTER TABLE repositories ADD COLUMN git_dir BLOB", [])?;
        }
        if version < 4 {
            tx.execute_batch(
                "ALTER TABLE repositories ADD COLUMN git_identity BLOB;
                 ALTER TABLE repositories ADD COLUMN common_identity BLOB;
                 ALTER TABLE repositories ADD COLUMN main_path BLOB;",
            )?;
        }
        if version < 5 {
            tx.execute_batch(
                "ALTER TABLE repositories ADD COLUMN managed_identity INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE repositories ADD COLUMN commit_name TEXT;
                 ALTER TABLE repositories ADD COLUMN commit_email TEXT;",
            )?;
        }
        if version < 6 {
            tx.execute_batch(
                "ALTER TABLE repositories ADD COLUMN push_after_commit INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE repositories ADD COLUMN background_fetch INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
        if version < 7 {
            tx.execute_batch(
                "CREATE TABLE github_accounts (origin TEXT NOT NULL, identity INTEGER NOT NULL, login TEXT NOT NULL, expires INTEGER,
                    PRIMARY KEY (origin, identity));
                 CREATE TABLE github_assignments (repository BLOB NOT NULL, origin TEXT NOT NULL, identity INTEGER NOT NULL, login TEXT NOT NULL,
                    PRIMARY KEY (repository, origin));",
            )?;
        }
        if version < 8 {
            tx.execute_batch(
                "ALTER TABLE repositories ADD COLUMN commit_github_origin TEXT;
                 ALTER TABLE repositories ADD COLUMN commit_github_account INTEGER;",
            )?;
        }
        tx.pragma_update(None, "user_version", SCHEMA)?;
        if fail_before_commit {
            bail!("Simulated failure before schema commit.");
        }
        tx.commit().context("Could not save the profile schema")
    }

    pub fn preferences(&self) -> Result<Preferences> {
        let data: Option<String> = self
            .0
            .query_row("SELECT data FROM preferences WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        data.map(|json| serde_json::from_str(&json)
            .context("The saved preferences could not be read. Restore a known-good profile or select a separate profile."))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    pub fn save(&self, preferences: &Preferences) -> Result<()> {
        self.0
            .execute(
                "INSERT INTO preferences (id, data) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET data = excluded.data",
                [serde_json::to_string(preferences)?],
            )
            .context("Could not save preferences. Check folder permissions and available space.")?;
        Ok(())
    }

    pub fn github_accounts(&self) -> Result<Vec<SavedGitHubAccount>> {
        let mut query = self
            .0
            .prepare("SELECT origin, identity, login, expires FROM github_accounts")?;
        let rows = query.query_map([], |row| {
            Ok(SavedGitHubAccount {
                account: GitHubAccount {
                    origin: row.get(0)?,
                    id: row.get(1)?,
                    login: row.get(2)?,
                },
                expires_unix: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_github_account(&self, entry: &SavedGitHubAccount) -> Result<()> {
        self.0.execute("INSERT INTO github_accounts (origin, identity, login, expires) VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(origin, identity) DO UPDATE SET login = excluded.login, expires = excluded.expires",
            params![entry.account.origin, entry.account.id, entry.account.login, entry.expires_unix])?;
        Ok(())
    }

    pub fn forget_github_account(&self, account: &GitHubAccount) -> Result<()> {
        self.0.execute(
            "DELETE FROM github_accounts WHERE origin = ?1 AND identity = ?2",
            params![account.origin, account.id],
        )?;
        Ok(())
    }

    pub fn github_assignment(
        &self,
        registration: &Registration,
        origin: &str,
    ) -> Result<Option<GitHubAccount>> {
        self.0
            .query_row(
                "SELECT a.identity, COALESCE(b.login, a.login) FROM github_assignments a
            LEFT JOIN github_accounts b ON a.origin = b.origin AND a.identity = b.identity
            WHERE a.repository = ?1 AND a.origin = ?2",
                params![github_repository_key(registration), origin],
                |row| {
                    Ok(GitHubAccount {
                        origin: origin.into(),
                        id: row.get(0)?,
                        login: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn assign_github_account(
        &self,
        registration: &Registration,
        origin: &str,
        account: Option<&GitHubAccount>,
    ) -> Result<()> {
        let key = github_repository_key(registration);
        if let Some(account) = account {
            if account.origin != origin {
                bail!("The selected GitHub account belongs to a different host.");
            }
            self.0.execute("INSERT INTO github_assignments (repository, origin, identity, login) VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT(repository, origin) DO UPDATE SET identity = excluded.identity, login = excluded.login",
                params![key, origin, account.id, account.login])?;
        } else {
            self.0.execute(
                "DELETE FROM github_assignments WHERE repository = ?1 AND origin = ?2",
                params![key, origin],
            )?;
        }
        Ok(())
    }

    pub fn register(&self, path: &Path, alias: Option<&str>) -> Result<RepositoryId> {
        if !path.is_absolute() {
            bail!("A repository registration requires an absolute path.");
        }
        let id = self.0.query_row(
            "INSERT INTO repositories (path, alias) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET alias = excluded.alias RETURNING id",
            params![encode_path(path), alias],
            |row| row.get(0),
        )?;
        Ok(RepositoryId(id))
    }

    pub fn register_worktree(
        &self,
        worktree: &Worktree,
        location: RegistrationLocation,
    ) -> Result<Registration> {
        let updated = self.0.query_row(
            "INSERT INTO repositories (path, git_dir, git_identity, common_identity, main_path)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(path) DO UPDATE SET git_dir = excluded.git_dir,
                 git_identity = excluded.git_identity, common_identity = excluded.common_identity,
                 main_path = excluded.main_path
             WHERE (repositories.git_dir IS NULL OR repositories.git_dir = excluded.git_dir)
               AND (repositories.git_identity IS NULL OR repositories.git_identity = excluded.git_identity)
               AND (repositories.common_identity IS NULL OR repositories.common_identity = excluded.common_identity)
             RETURNING id, alias",
            params![encode_path(&worktree.root), encode_path(&worktree.git_dir),
                &location.git_identity[..], &location.common_identity[..],
                location.main_path.as_deref().map(encode_path)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((id, alias)) = updated else {
            bail!("This folder now points to different Git metadata. Choose another working tree.");
        };
        Ok(Registration {
            id: RepositoryId(id),
            path: worktree.root.clone(),
            alias,
            git_dir: Some(worktree.git_dir.clone()),
            location: Some(location),
        })
    }

    /// Points a registration at a repository's new folder. Only the same Git folder, moved,
    /// keeps the publishing and commit identity settings: they must not reach another repository.
    pub fn relocate(
        &self,
        registration: &Registration,
        worktree: &Worktree,
        location: RegistrationLocation,
    ) -> Result<Registration> {
        let updated = self
            .0
            .query_row(
                "UPDATE repositories SET path = ?1, git_dir = ?2, git_identity = ?3,
                 common_identity = ?4, main_path = ?5,
                 push_after_commit = CASE WHEN git_identity IS ?3 THEN push_after_commit ELSE 0 END,
                 background_fetch = CASE WHEN git_identity IS ?3 THEN background_fetch ELSE 0 END,
                 managed_identity = CASE WHEN git_identity IS ?3 THEN managed_identity ELSE 0 END,
                 commit_name = CASE WHEN git_identity IS ?3 THEN commit_name END,
                 commit_email = CASE WHEN git_identity IS ?3 THEN commit_email END,
                 commit_github_origin = CASE WHEN git_identity IS ?3 THEN commit_github_origin END,
                 commit_github_account = CASE WHEN git_identity IS ?3 THEN commit_github_account END
             WHERE id = ?6 AND path = ?7 AND NOT EXISTS (
                 SELECT 1 FROM repositories WHERE path = ?1 AND id <> ?6
             )
             RETURNING alias",
                params![
                    encode_path(&worktree.root),
                    encode_path(&worktree.git_dir),
                    &location.git_identity[..],
                    &location.common_identity[..],
                    location.main_path.as_deref().map(encode_path),
                    registration.id.0,
                    encode_path(&registration.path)
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(alias) = updated else {
            bail!("This folder is already registered, or the original registration has changed.");
        };
        Ok(Registration {
            id: registration.id,
            path: worktree.root.clone(),
            alias,
            git_dir: Some(worktree.git_dir.clone()),
            location: Some(location),
        })
    }

    pub fn replace_missing_worktree(
        &self,
        previous: &Registration,
        worktree: &Worktree,
        location: RegistrationLocation,
    ) -> Result<Registration> {
        let updated = self.0.query_row(
            "UPDATE repositories SET path = ?2, git_dir = ?3, git_identity = ?4, common_identity = ?5, main_path = ?6,
                push_after_commit = 0, background_fetch = 0, managed_identity = 0, commit_name = NULL, commit_email = NULL,
                commit_github_origin = NULL, commit_github_account = NULL
             WHERE id = ?1 AND path = ?7 AND git_identity IS ?8 RETURNING alias",
            params![previous.id.0, encode_path(&worktree.root), encode_path(&worktree.git_dir),
                &location.git_identity[..], &location.common_identity[..], location.main_path.as_deref().map(encode_path),
                encode_path(&previous.path), previous.location.as_ref().map(|location| &location.git_identity[..])],
            |row| row.get(0),
        ).optional()?;
        let Some(alias) = updated else {
            bail!("The saved registration changed during cloning.")
        };
        Ok(Registration {
            id: previous.id,
            path: worktree.root.clone(),
            alias,
            git_dir: Some(worktree.git_dir.clone()),
            location: Some(location),
        })
    }

    pub fn forget(&self, registration: &Registration) -> Result<()> {
        let removed = self.0.execute(
            "DELETE FROM repositories WHERE id = ?1 AND path = ?2",
            params![registration.id.0, encode_path(&registration.path)],
        )?;
        if removed == 0 {
            bail!("The original registration has changed.");
        }
        Ok(())
    }

    pub fn sync_preferences(&self, registration: &Registration) -> Result<SyncPreferences> {
        self.0.query_row(
            "SELECT push_after_commit, background_fetch FROM repositories WHERE id = ?1 AND path = ?2",
            params![registration.id.0, encode_path(&registration.path)],
            |row| Ok(SyncPreferences { push_after_commit: row.get(0)?, background_fetch: row.get(1)? }),
        ).context("Synchronization preferences could not be read for this repository.")
    }

    pub fn set_sync_preferences(
        &self,
        registration: &Registration,
        value: SyncPreferences,
    ) -> Result<()> {
        let changed = self.0.execute(
            "UPDATE repositories SET push_after_commit = ?3, background_fetch = ?4 WHERE id = ?1 AND path = ?2",
            params![registration.id.0, encode_path(&registration.path), value.push_after_commit, value.background_fetch],
        )?;
        if changed == 0 {
            bail!("The original registration changed.");
        }
        Ok(())
    }

    pub fn commit_identity(&self, registration: &Registration) -> Result<CommitIdentity> {
        let (managed, name, email, origin, account_id) = self.0.query_row(
            "SELECT managed_identity, commit_name, commit_email, commit_github_origin, commit_github_account FROM repositories WHERE id = ?1 AND path = ?2",
            params![registration.id.0, encode_path(&registration.path)],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?, row.get::<_, Option<u64>>(4)?)),
        )?;
        let person = name
            .zip(email)
            .map(|(name, email)| IdentityPerson { name, email });
        if let Some(origin) = origin {
            let account = self.github_assignment(registration, &origin)?;
            return Ok(match account.zip(person) {
                Some((account, person)) if Some(account.id) == account_id => {
                    CommitIdentity::AssignedGitHub { account, person }
                }
                _ => CommitIdentity::Managed(None),
            });
        }
        Ok(if managed {
            CommitIdentity::Managed(person)
        } else {
            CommitIdentity::Git
        })
    }

    pub fn set_commit_identity(
        &self,
        registration: &Registration,
        identity: &CommitIdentity,
    ) -> Result<()> {
        let (managed, person, account) = match identity {
            CommitIdentity::Git => (false, None, None),
            CommitIdentity::Managed(person) => (true, person.as_ref(), None),
            CommitIdentity::AssignedGitHub { account, person } => {
                if !self
                    .github_assignment(registration, &account.origin)?
                    .is_some_and(|row| row.same_identity(account))
                {
                    bail!(
                        "The assigned GitHub account changed before saving this commit identity."
                    );
                }
                (true, Some(person), Some(account))
            }
        };
        if person.is_some_and(|person| !person.is_valid()) {
            bail!("Enter a valid managed commit name and email.");
        }
        let updated = self.0.execute(
            "UPDATE repositories SET managed_identity = ?1, commit_name = ?2, commit_email = ?3, commit_github_origin = ?4, commit_github_account = ?5 WHERE id = ?6 AND path = ?7",
            params![managed, person.map(|person| &person.name), person.map(|person| &person.email),
                account.map(|account| &account.origin), account.map(|account| account.id),
                registration.id.0, encode_path(&registration.path)],
        )?;
        if updated == 0 {
            bail!("The original registration has changed.");
        }
        Ok(())
    }

    pub fn set_alias(
        &self,
        registration: &Registration,
        alias: Option<String>,
    ) -> Result<Registration> {
        let updated = self.0.execute(
            "UPDATE repositories SET alias = ?1 WHERE id = ?2 AND path = ?3",
            params![&alias, registration.id.0, encode_path(&registration.path)],
        )?;
        if updated == 0 {
            bail!("The original registration has changed.");
        }
        Ok(Registration {
            alias,
            ..registration.clone()
        })
    }

    pub fn registrations(&self) -> Result<Vec<Registration>> {
        let mut query = self
            .0
            .prepare("SELECT id, path, alias, git_dir, git_identity, common_identity, main_path FROM repositories ORDER BY id")?;
        let rows = query.query_map([], |row| {
            let bytes: Vec<u8> = row.get(1)?;
            let path = decode_path(bytes).ok_or(rusqlite::Error::InvalidQuery)?;
            let git_dir = row
                .get::<_, Option<Vec<u8>>>(3)?
                .map(|bytes| decode_path(bytes).ok_or(rusqlite::Error::InvalidQuery))
                .transpose()?;
            let git_identity = row.get::<_, Option<Vec<u8>>>(4)?;
            let common_identity = row.get::<_, Option<Vec<u8>>>(5)?;
            let main_path = row
                .get::<_, Option<Vec<u8>>>(6)?
                .map(|bytes| decode_path(bytes).ok_or(rusqlite::Error::InvalidQuery))
                .transpose()?;
            let location = match (git_identity, common_identity) {
                (Some(git_identity), Some(common_identity)) => Some(RegistrationLocation {
                    git_identity: git_identity
                        .try_into()
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    common_identity: common_identity
                        .try_into()
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    main_path,
                }),
                (None, None) => None,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(Registration {
                id: RepositoryId(row.get(0)?),
                path,
                alias: row.get(2)?,
                git_dir,
                location,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(windows)]
fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(windows)]
fn decode_path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let units: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
    Some(OsString::from_wide(&units).into())
}

#[cfg(unix)]
fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
fn decode_path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::{Key, Onboarding, Theme, Value};

    fn location() -> RegistrationLocation {
        RegistrationLocation {
            git_identity: [1; 16],
            common_identity: [2; 16],
            main_path: None,
        }
    }

    #[test]
    fn legacy_import_rolls_back_after_sqlite_full() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let mut store = Store::open(profile.path())?;
        let original = profile.path().join("already-registered");
        store.register(&original, Some("Kept"))?;
        let baseline = store.registrations()?;
        let count: i64 = store
            .0
            .pragma_query_value(None, "page_count", |row| row.get(0))?;
        store.0.pragma_update(None, "max_page_count", count)?;
        let row = |name: &str, alias| Registration {
            id: RepositoryId(0),
            path: profile.path().join(name),
            alias,
            git_dir: None,
            location: None,
        };
        let import = [
            row("first", None),
            row("second", Some("x".repeat(256 * 1024))),
        ];
        let error = store
            .import_registrations(&import, Some(&Preferences::default()), 110, |_, _| Ok(()))
            .unwrap_err();
        assert!(
            error.downcast_ref::<rusqlite::Error>().is_some_and(
                |error| error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)
            )
        );
        assert_eq!(store.registrations()?, baseline);
        assert!(!store.has_saved_preferences()?);
        assert!(store.0.prepare("SELECT * FROM legacy_imports").is_err());
        store.0.pragma_update(None, "max_page_count", count + 100)?;
        let error = store.import_registrations(&import[..1], None, 110, |_, _| {
            bail!("Could not write the import report.")
        });
        assert!(error.is_err());
        assert_eq!(store.registrations()?, baseline);
        assert!(store.0.prepare("SELECT * FROM legacy_imports").is_err());
        Ok(())
    }

    #[test]
    fn upgrades_old_schema_and_rolls_back_interrupted_migration() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let path = profile.path().join("desktop-native.sqlite3");
        let mut db = Connection::open(&path)?;
        db.execute_batch(
            "PRAGMA user_version = 1;
          CREATE TABLE preferences (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL);
          CREATE TABLE repositories (id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE);",
        )?;
        let repo = profile.path().join("fixture");
        db.execute(
            "INSERT INTO repositories (id, path) VALUES (7, ?1)",
            [encode_path(&repo)],
        )?;
        assert!(Store::migrate(&mut db, true).is_err());
        drop(db);
        let db = Connection::open(&path)?;
        assert_eq!(Store::check_version(&db)?, 1);
        assert!(db.prepare("SELECT alias FROM repositories").is_err());
        drop(db);
        let db = Store::open(profile.path())?;
        assert_eq!(
            db.registrations()?[0],
            Registration {
                id: RepositoryId(7),
                path: repo,
                alias: None,
                git_dir: None,
                location: None,
            }
        );
        assert_eq!(Store::check_version(&db.0)?, SCHEMA);
        let registration = &db.registrations()?[0];
        assert_eq!(db.commit_identity(registration)?, CommitIdentity::Git);
        let other = profile.path().join("other fixture");
        db.register(&other, None)?;
        let other = db
            .registrations()?
            .into_iter()
            .find(|row| row.path == other)
            .unwrap();
        let managed = CommitIdentity::Managed(Some(IdentityPerson {
            name: "Repository Author".into(),
            email: "fixture@example.invalid".into(),
        }));
        db.set_commit_identity(registration, &managed)?;
        db.set_commit_identity(&other, &CommitIdentity::Managed(None))?;
        drop(db);
        let reopened = Store::open(profile.path())?;
        assert_eq!(reopened.commit_identity(registration)?, managed);
        assert_eq!(
            reopened.commit_identity(&other)?,
            CommitIdentity::Managed(None)
        );
        reopened.set_commit_identity(registration, &CommitIdentity::Git)?;
        assert_eq!(reopened.commit_identity(registration)?, CommitIdentity::Git);
        Ok(())
    }

    #[test]
    fn paused_tutorial_retains_account_and_progress_after_profile_reload() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let account = GitHubAccount {
            origin: "https://work.example.invalid".into(),
            id: 42,
            login: "Account".into(),
        };
        let mut tutorial = desktop_core::GitHubTutorial::new(RepositoryId(7));
        tutorial.account = Some(account.clone());
        tutorial.base_branch = Some("main".into());
        tutorial.feature_branch = Some("practice/readme".into());
        tutorial.edited_readme = true;
        tutorial.paused = true;
        let mut preferences = Preferences::default();
        preferences.github_tutorial = Some(tutorial.clone());
        Store::open(profile.path())?.save(&preferences)?;

        let saved = Store::open(profile.path())?
            .preferences()?
            .github_tutorial
            .unwrap();
        assert_eq!(saved, tutorial);
        assert!(saved.owns(&GitHubAccount {
            login: "account".into(),
            ..account.clone()
        }));
        assert!(!saved.owns(&GitHubAccount {
            origin: "https://github.com".into(),
            ..account
        }));
        Ok(())
    }

    #[test]
    fn github_assignment_is_shared_by_worktrees_and_survives_targeted_signout() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let db = Store::open(profile.path())?;
        let row = |id, common| Registration {
            id: RepositoryId(id),
            path: profile.path().join(id.to_string()),
            alias: None,
            git_dir: None,
            location: Some(RegistrationLocation {
                common_identity: [common; 16],
                ..location()
            }),
        };
        let main = row(8, 19);
        let linked = row(22, 19);
        let separate = row(13, 15);
        db.0.execute(
            "INSERT INTO repositories (id, path) VALUES (?1, ?2)",
            params![main.id.0, encode_path(&main.path)],
        )?;
        let public = GitHubAccount {
            origin: "https://github.com".into(),
            id: 7,
            login: "developer".into(),
        };
        let enterprise = GitHubAccount {
            origin: "https://git.example.invalid".into(),
            ..public.clone()
        };
        for account in [&public, &enterprise] {
            db.save_github_account(&SavedGitHubAccount {
                account: account.clone(),
                expires_unix: Some(900),
            })?;
            db.assign_github_account(&main, &account.origin, Some(account))?;
        }
        assert!(
            db.assign_github_account(&main, &enterprise.origin, Some(&public))
                .is_err()
        );
        assert_eq!(
            db.github_assignment(&linked, &public.origin)?,
            Some(public.clone())
        );
        assert_eq!(db.github_assignment(&separate, &public.origin)?, None);
        let identity = CommitIdentity::AssignedGitHub {
            account: public.clone(),
            person: IdentityPerson {
                name: "Fixture".into(),
                email: "fixture@example.invalid".into(),
            },
        };
        db.set_commit_identity(&main, &identity)?;
        db.forget_github_account(&public)?;
        drop(db);
        let db = Store::open(profile.path())?;
        assert_eq!(db.commit_identity(&main)?, identity);
        assert_eq!(
            db.github_assignment(&linked, &public.origin)?,
            Some(public.clone())
        );
        assert_eq!(
            db.github_assignment(&linked, &enterprise.origin)?,
            Some(enterprise.clone())
        );
        assert_eq!(
            db.github_accounts()?
                .into_iter()
                .map(|row| row.account)
                .collect::<Vec<_>>(),
            [enterprise]
        );
        db.assign_github_account(&linked, &public.origin, None)?;
        assert_eq!(db.github_assignment(&main, &public.origin)?, None);
        let replacement = GitHubAccount {
            id: public.id + 1,
            ..public.clone()
        };
        db.assign_github_account(&linked, &replacement.origin, Some(&replacement))?;
        assert_eq!(db.commit_identity(&main)?, CommitIdentity::Managed(None));
        assert!(db.set_commit_identity(&main, &identity).is_err());
        Ok(())
    }

    #[test]
    fn newer_schema_is_byte_preserved_and_unwritable_location_fails() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let path = profile.path().join("desktop-native.sqlite3");
        let conn = Connection::open(&path)?;
        conn.pragma_update(None, "user_version", SCHEMA + 1)?;
        drop(conn);
        let before = std::fs::read(&path)?;
        let Err(error) = Store::open(profile.path()) else {
            bail!("Opened a newer schema");
        };
        assert!(error.to_string().contains("newer native build"));
        assert_eq!(std::fs::read(&path)?, before);
        assert!(Store::open(&path).is_err());
        Ok(())
    }

    #[test]
    fn preferences_and_native_path_survive_restart_and_repeated_registration() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let mut settings = Preferences::default();
        assert!(settings.set(Key::Theme, Value::Theme(Theme::Dark)));
        settings.onboarding = Onboarding::Identity;
        settings.tutorial_step = 2;
        settings.sidebar = 320;
        let path = profile.path().join("文件 🧪");
        let db = Store::open(profile.path())?;
        assert_eq!(db.preferences()?, Preferences::default());
        let id = db.register(&path, Some("First alias"))?;
        assert_eq!(db.register(&path, Some("New alias"))?, id);
        let git_dir = path.join(".git");
        let worktree = desktop_core::Worktree {
            root: path.clone(),
            git_dir: git_dir.clone(),
            common_dir: git_dir.clone(),
            object_format: desktop_core::ObjectFormat::Sha1,
            shallow: false,
        };
        assert_eq!(db.register_worktree(&worktree, location())?.id, id);
        assert!(
            db.register_worktree(
                &worktree,
                RegistrationLocation {
                    git_identity: [3; 16],
                    ..location()
                }
            )
            .is_err()
        );
        let replacement = desktop_core::Worktree {
            git_dir: path.join("other-metadata"),
            ..worktree
        };
        assert!(db.register_worktree(&replacement, location()).is_err());
        db.save(&settings)?;
        drop(db);
        let db = Store::open(profile.path())?;
        assert_eq!(db.preferences()?, settings);
        assert_eq!(
            db.registrations()?,
            [Registration {
                id,
                path,
                alias: Some(String::from("New alias")),
                git_dir: Some(git_dir),
                location: Some(location()),
            }]
        );
        Ok(())
    }

    #[test]
    fn relocate_preserves_identity_and_forget_only_removes_the_saved_registration() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let old_path = profile.path().join("old");
        let new_path = profile.path().join("moved");
        std::fs::create_dir(&new_path)?;
        let content = new_path.join("tracked.txt");
        std::fs::write(&content, b"preserved")?;
        let worktree = desktop_core::Worktree {
            root: new_path.clone(),
            git_dir: new_path.join(".git"),
            common_dir: new_path.join(".git"),
            object_format: desktop_core::ObjectFormat::Sha1,
            shallow: false,
        };
        let db = Store::open(profile.path())?;
        let id = db.register(&old_path, Some("My project"))?;
        let original = db.registrations()?.remove(0);
        let occupied = db.register_worktree(&worktree, location())?;
        assert!(db.relocate(&original, &worktree, location()).is_err());
        assert_eq!(db.registrations()?, [original.clone(), occupied.clone()]);
        db.forget(&occupied)?;
        let relocated = db.relocate(&original, &worktree, location())?;
        assert_eq!(relocated.id, id);
        assert_eq!(relocated.alias, original.alias);
        assert_eq!(relocated.path, new_path);
        assert_eq!(relocated.git_dir.as_ref(), Some(&worktree.git_dir));
        assert!(db.forget(&original).is_err());
        drop(db);
        let db = Store::open(profile.path())?;
        assert_eq!(db.registrations()?, std::slice::from_ref(&relocated));
        db.forget(&relocated)?;
        drop(db);
        assert!(Store::open(profile.path())?.registrations()?.is_empty());
        assert_eq!(std::fs::read(content)?, b"preserved");
        Ok(())
    }

    #[test]
    fn relocate_keeps_publishing_settings_only_for_the_same_git_folder() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let worktree = |name: &str| desktop_core::Worktree {
            root: profile.path().join(name),
            git_dir: profile.path().join(name).join(".git"),
            common_dir: profile.path().join(name).join(".git"),
            object_format: desktop_core::ObjectFormat::Sha1,
            shallow: false,
        };
        let db = Store::open(profile.path())?;
        let original = db.register_worktree(&worktree("work"), location())?;
        let enabled = SyncPreferences {
            push_after_commit: true,
            background_fetch: true,
        };
        let identity = CommitIdentity::Managed(Some(IdentityPerson {
            name: "Mona".into(),
            email: "mona@example.com".into(),
        }));
        db.set_sync_preferences(&original, enabled)?;
        db.set_commit_identity(&original, &identity)?;

        let moved = db.relocate(&original, &worktree("moved"), location())?;
        assert_eq!(db.sync_preferences(&moved)?, enabled);
        assert_eq!(db.commit_identity(&moved)?, identity);

        let other = RegistrationLocation {
            git_identity: [3; 16],
            common_identity: [3; 16],
            main_path: None,
        };
        let replaced = db.relocate(&moved, &worktree("unrelated"), other)?;
        assert_eq!(replaced.id, original.id);
        assert_eq!(
            db.sync_preferences(&replaced)?,
            SyncPreferences {
                push_after_commit: false,
                background_fetch: false,
            }
        );
        assert_eq!(db.commit_identity(&replaced)?, CommitIdentity::Git);
        Ok(())
    }

    #[test]
    fn read_only_connection_rejects_preferences_write() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let db = Store::open(profile.path())?;
        let original = db.preferences()?;
        drop(db);
        let db = Store(Connection::open_with_flags(
            profile.path().join("desktop-native.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?);
        let mut changed = original.clone();
        changed.sidebar = 300;
        assert!(db.save(&changed).is_err());
        assert_eq!(db.preferences()?, original);
        Ok(())
    }
}
