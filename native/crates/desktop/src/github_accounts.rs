use desktop_core::{GitHubAccount, GitHubVault, SavedGitHubAccount, Secret};
use desktop_storage::Store;
use std::sync::{Arc, Mutex};

pub struct ProfileVault {
    pub profile: [u8; 16],
    pub store: Arc<Mutex<Store>>,
}

impl GitHubVault for ProfileVault {
    fn restore(&self) -> Result<Vec<(SavedGitHubAccount, Secret)>, String> {
        let accounts = self
            .store
            .lock()
            .map_err(|_| "The profile reader is unavailable.")?
            .github_accounts()
            .map_err(|_| "Could not read the saved GitHub accounts.")?;
        Ok(accounts
            .into_iter()
            .filter_map(|entry| {
                let token = desktop_platform::read_github_secret(&self.profile, &entry.account)?;
                Some((entry, token))
            })
            .collect())
    }

    fn save(&self, entry: &SavedGitHubAccount, token: &Secret) -> Result<(), String> {
        self.store
            .lock()
            .map_err(|_| "The profile writer is unavailable.")?
            .save_github_account(entry)
            .map_err(|_| "Could not save the GitHub account metadata.")?;
        if !desktop_platform::write_github_secret(&self.profile, &entry.account, token) {
            return Err("Could not save the GitHub session to Windows Credential Manager.".into());
        }
        Ok(())
    }

    fn remove(&self, account: &GitHubAccount) -> Result<(), String> {
        let metadata = self
            .store
            .lock()
            .map_err(|_| "The profile writer is unavailable.")
            .and_then(|store| {
                store
                    .forget_github_account(account)
                    .map_err(|_| "Could not remove the saved GitHub account metadata.")
            });
        let removed = desktop_platform::delete_github_secret(&self.profile, account);
        metadata?;
        if !removed {
            return Err("The account was removed from this profile, but Windows could not remove its stored credential.".into());
        }
        Ok(())
    }
}
