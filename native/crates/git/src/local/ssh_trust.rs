use super::{Result, git_index_argument};
use crate::Git;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use desktop_core::{CancelToken, RemoteEndpoint, SshHostReview, Status, SyncKind, Worktree};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};

const TRUST_FILE: &str = "desktop-native-known-hosts";

impl Git {
    pub fn review_ssh_host(
        &self,
        worktree: &Worktree,
        remote: &str,
        push: bool,
        key: &str,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<SshHostReview> {
        self.expect_local(worktree, expected, cancel)?;
        let direction = if push {
            SyncKind::Push
        } else {
            SyncKind::Fetch
        };
        let peer = self.sync_peer(worktree, remote, direction, cancel)?;
        let RemoteEndpoint::Ssh(address) = &peer else {
            return Err("This remote direction does not use SSH.".into());
        };
        let host = host_entry(address)?;
        let mut fields = key.split_whitespace();
        let kind = fields.next().filter(|kind| matches!(
            *kind, "ssh-ed25519" | "ssh-rsa" | "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521"
        )).ok_or("Paste an OpenSSH public host key that you verified with the Git server administrator.")?;
        let contents = fields
            .next()
            .filter(|contents| {
                (32..=8192).contains(&contents.len())
                    && contents
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
            })
            .ok_or("The SSH public key has an invalid format.")?;
        let wire = STANDARD
            .decode(contents)
            .map_err(|_| "The SSH public key is not valid Base64.")?;
        let mut encoded_type = (kind.len() as u32).to_be_bytes().to_vec();
        encoded_type.extend_from_slice(kind.as_bytes());
        if !wire.starts_with(&encoded_type) || wire.len() <= encoded_type.len() {
            return Err("The SSH public key does not match its declared key type.".into());
        }
        let key = format!("{kind} {contents}");
        let fingerprint = format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(wire)));
        Ok(SshHostReview {
            remote: remote.into(),
            push,
            host,
            key,
            fingerprint,
            peer,
        })
    }

    pub(super) fn trust_ssh_host(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &SshHostReview,
        cancel: &CancelToken,
    ) -> Result<String> {
        if self.review_ssh_host(
            worktree,
            &review.remote,
            review.push,
            &review.key,
            expected,
            cancel,
        )? != *review
        {
            return Err("The remote or reviewed SSH public key changed.".into());
        }
        let path = worktree.common_dir.join(TRUST_FILE);
        let before = read_trust(&path)?;
        let mut data = before.clone().unwrap_or_default();
        let entry = format!("{} {}", review.host, review.key);
        let key_kind = review.key.split(' ').next();
        for line in data.lines() {
            let mut fields = line.split_ascii_whitespace();
            if fields.next() == Some(review.host.as_str()) && fields.next() == key_kind {
                return if line == entry {
                    Ok("This repository already trusts that SSH host key.".into())
                } else {
                    Err("This repository already trusts a different key of that type for this host. Verify the host rotation before replacing its approved key.".into())
                };
            }
        }
        if !data.is_empty() && !data.ends_with('\n') {
            data.push('\n');
        }
        data.push_str(&entry);
        data.push('\n');
        let mut staged = tempfile::NamedTempFile::new_in(&worktree.common_dir)
            .map_err(|_| "Could not prepare the SSH trust update.")?;
        staged
            .write_all(data.as_bytes())
            .and_then(|()| staged.as_file().sync_all())
            .map_err(|_| "Could not write the SSH trust update.")?;
        if read_trust(&path)? != before || cancel.is_cancelled() {
            return Err(
                "SSH host approval was cancelled or changed before it could be saved.".into(),
            );
        }
        match before {
            Some(_) => staged.persist(&path),
            None => staged.persist_noclobber(&path),
        }
        .map_err(|_| "Could not save the repository's approved SSH host key.")?;
        Ok(format!("Trusted {} for this repository.", review.host))
    }

    pub(super) fn ssh_trust_option(
        &self,
        root: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<String>> {
        let root = self
            .git_path(root, "--git-common-dir", cancel)
            .map_err(|error| error.to_string())?;
        let path = root.join(TRUST_FILE);
        if read_trust(&path)?.is_none() {
            return Ok(None);
        }
        let path = git_index_argument(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if path.contains(['"', '\'', '\n', '\r']) {
            return Err("The repository's SSH trust path contains unsupported characters.".into());
        }
        Ok(Some(format!(
            r#" -o 'UserKnownHostsFile="~/.ssh/known_hosts" "~/.ssh/known_hosts2" "{}"'"#,
            path
        )))
    }
}

fn read_trust(path: &Path) -> Result<Option<String>> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not read the repository's approved SSH host keys.".into()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 64 * 1024 {
        return Err("The repository's SSH trust file has an unsupported layout.".into());
    }
    fs::read_to_string(path)
        .map(Some)
        .map_err(|_| "Could not read the repository's approved SSH host keys.".into())
}

fn host_entry(address: &str) -> Result<String> {
    if address.starts_with("ssh://") {
        let url = url::Url::parse(address).map_err(|_| "The SSH URL is invalid.")?;
        let host = url.host_str().ok_or("The SSH URL has no host.")?;
        if let Some(port) = url.port().filter(|port| *port != 22) {
            return Ok(format!("[{}]:{port}", host.trim_matches(['[', ']'])));
        }
        return Ok(host.trim_matches(['[', ']']).to_owned());
    }
    address
        .split_once('@')
        .and_then(|(_, address)| address.split_once(':'))
        .map(|(host, _)| host.to_owned())
        .ok_or_else(|| "The SSH URL has no usable host.".into())
}
