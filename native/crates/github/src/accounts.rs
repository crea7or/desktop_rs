use super::{GitHub, cloud, decode, http::Request};
use desktop_core::{CancelToken, GitHubAccount, GitHubSignIn, SavedGitHubAccount, Secret};
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::{Arc, Condvar},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;

#[derive(Default)]
pub(crate) struct Accounts {
    next: u64,
    pending: HashMap<u64, Pending>,
    active: HashMap<u64, CancelToken>,
    sessions: HashMap<(String, u64), Session>,
}

struct Pending {
    origin: Url,
    secret: Secret,
    deadline: Instant,
    interval: Duration,
}

struct Session {
    account: GitHubAccount,
    token: Arc<Secret>,
    generation: Arc<()>,
    expires: Option<u64>,
    refresh: Option<RefreshToken>,
    renewing: Option<CancelToken>,
    retry: Option<(Instant, String)>,
}

#[derive(Clone)]
struct RefreshToken {
    secret: Arc<Secret>,
    expires: Option<u64>,
    client_id: String,
}

pub(crate) struct Access {
    token: Arc<Secret>,
    generation: Arc<()>,
}

impl Access {
    pub(crate) fn bytes(&self) -> &[u8] {
        self.token.bytes()
    }
    pub(crate) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.generation, &other.generation)
    }
}

impl Session {
    fn restored(entry: SavedGitHubAccount, secret: Secret) -> Option<Self> {
        let text = std::str::from_utf8(secret.bytes()).ok()?;
        let (value, expires, refresh) = if let Some(bundle) = text.strip_prefix("v1|") {
            let [value, access_expiry, renewal, renewal_expiry, client] =
                bundle.split('|').collect::<Vec<_>>().try_into().ok()?;
            let expiry = |text: &str| {
                if text.is_empty() {
                    Some(None)
                } else {
                    text.parse::<u64>().ok().map(Some)
                }
            };
            let refresh = if renewal.is_empty() {
                None
            } else {
                if !valid_token(renewal) || !valid_token(client) {
                    return None;
                }
                Some(RefreshToken {
                    secret: Arc::new(Secret::new(renewal.as_bytes().to_vec())),
                    expires: expiry(renewal_expiry)?,
                    client_id: client.into(),
                })
            };
            (value, expiry(access_expiry)?, refresh)
        } else {
            (text, entry.expires_unix, None)
        };
        valid_token(value).then(|| Self {
            account: entry.account,
            token: Arc::new(Secret::new(value.as_bytes().to_vec())),
            generation: Arc::new(()),
            expires,
            refresh,
            renewing: None,
            retry: None,
        })
    }

    fn credential(&self) -> Access {
        Access {
            token: self.token.clone(),
            generation: self.generation.clone(),
        }
    }

    fn save(&self, github: &GitHub) -> Result<(), String> {
        let Some(vault) = &github.vault else {
            return Ok(());
        };
        let expires = self
            .expires
            .map(|expiry| expiry.to_string())
            .unwrap_or_default();
        let refresh_expires = self
            .refresh
            .as_ref()
            .and_then(|refresh| refresh.expires)
            .map(|expiry| expiry.to_string())
            .unwrap_or_default();
        let renewal = self.refresh.as_ref().map_or("", |refresh| {
            std::str::from_utf8(refresh.secret.bytes()).expect("ASCII token")
        });
        let client = self
            .refresh
            .as_ref()
            .map_or("", |refresh| refresh.client_id.as_str());
        let access = std::str::from_utf8(self.token.bytes()).expect("ASCII token");
        let bundle = Secret::new(
            format!("v1|{access}|{expires}|{renewal}|{refresh_expires}|{client}").into_bytes(),
        );
        vault.save(
            &SavedGitHubAccount {
                account: self.account.clone(),
                expires_unix: self.expires,
            },
            &bundle,
        )
    }
}

pub(crate) type RenewalWake = Condvar;

struct DevicePoll<'a> {
    github: &'a GitHub,
    id: u64,
}

impl Drop for DevicePoll<'_> {
    fn drop(&mut self) {
        if let Ok(mut accounts) = self.github.accounts.lock() {
            accounts.active.remove(&self.id);
        }
    }
}

impl GitHub {
    pub(crate) fn restore_accounts(
        &self,
        stored: Vec<(SavedGitHubAccount, Secret)>,
    ) -> Result<(), String> {
        let mut accounts = self
            .accounts
            .lock()
            .map_err(|_| "GitHub accounts are unavailable.")?;
        for (entry, token) in stored {
            if self.web(&entry.account.origin).is_some()
                && let Some(session) = Session::restored(entry, token)
            {
                accounts.sessions.insert(
                    (session.account.origin.clone(), session.account.id),
                    session,
                );
            }
        }
        Ok(())
    }

    fn client_id(&self, origin: &Url) -> Option<&str> {
        self.client_ids
            .get(&origin.origin().ascii_serialization())
            .map(String::as_str)
    }

    pub(crate) fn account_rows(&self, origin: &str) -> Vec<GitHubAccount> {
        let Some(web) = self.web(origin) else {
            return Vec::new();
        };
        let origin = web.origin().ascii_serialization();
        let mut rows = self
            .accounts
            .lock()
            .map(|accounts| {
                accounts
                    .sessions
                    .values()
                    .filter(|session| session.account.origin == origin)
                    .map(|session| session.account.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        rows.sort_by_key(|account| (account.login.to_ascii_lowercase(), account.id));
        rows
    }

    pub(crate) fn has_sign_in(&self, origin: &str) -> bool {
        self.web(origin)
            .is_some_and(|web| self.client_id(&web).is_some())
    }

    fn account_web(&self, api: &Url, account: &GitHubAccount) -> Result<Url, String> {
        let web = self
            .web(&account.origin)
            .ok_or("The GitHub account host is unavailable.")?;
        let expected_api = if cloud(&web) {
            "https://api.github.com".into()
        } else {
            web.origin().ascii_serialization()
        };
        if api.origin().ascii_serialization() != expected_api {
            return Err("The GitHub account belongs to a different host.".into());
        }
        Ok(web)
    }

    pub(crate) fn current_access(
        &self,
        api: &Url,
        account: &GitHubAccount,
    ) -> Result<Access, String> {
        self.account_web(api, account)?;
        let accounts = self
            .accounts
            .lock()
            .map_err(|_| "GitHub accounts are unavailable.")?;
        accounts
            .sessions
            .get(&(account.origin.clone(), account.id))
            .map(Session::credential)
            .ok_or_else(|| "The selected GitHub account is signed out.".into())
    }

    pub(crate) fn access_token(
        &self,
        api: &Url,
        account: &GitHubAccount,
        cancel: &CancelToken,
    ) -> Result<Access, String> {
        let web = self.account_web(api, account)?;
        let key = (account.origin.clone(), account.id);
        let mut accounts = self
            .accounts
            .lock()
            .map_err(|_| "GitHub accounts are unavailable.")?;
        let admission = accounts
            .sessions
            .get(&key)
            .ok_or("The selected GitHub account is signed out.")?
            .generation
            .clone();
        loop {
            if cancel.is_cancelled() {
                return Err("GitHub request cancelled.".into());
            }
            let state = accounts
                .sessions
                .get_mut(&key)
                .filter(|state| Arc::ptr_eq(&state.generation, &admission))
                .ok_or("The selected GitHub account changed or signed out.")?;
            let now = unix_now();
            let expiry = state.expires.unwrap_or(u64::MAX);
            let refresh = state.refresh.as_ref().filter(|refresh| {
                refresh.expires.is_none_or(|deadline| deadline > now)
                    && self.client_id(&web) == Some(refresh.client_id.as_str())
            });
            if expiry > now && (refresh.is_none() || expiry > now.saturating_add(30)) {
                return Ok(state.credential());
            }
            let refresh = refresh.cloned().ok_or(
                "The selected GitHub session expired. Sign in again to keep using this account.",
            )?;
            if let Some((until, message)) = &state.retry
                && *until > Instant::now()
            {
                return if expiry > now {
                    Ok(state.credential())
                } else {
                    Err(message.clone())
                };
            }
            if state.renewing.is_some() {
                accounts = self
                    .renewal_wake
                    .wait_timeout(accounts, Duration::from_millis(100))
                    .map_err(|_| "GitHub accounts are unavailable.")?
                    .0;
                continue;
            }
            let renew = CancelToken::default();
            state.renewing = Some(renew.clone());
            drop(accounts);
            let result = self.renew(&web, &refresh, &renew);
            let mut accounts = self
                .accounts
                .lock()
                .map_err(|_| "GitHub accounts are unavailable.")?;
            self.renewal_wake.notify_all();
            let state = accounts
                .sessions
                .get_mut(&key)
                .filter(|state| Arc::ptr_eq(&state.generation, &admission))
                .ok_or("The selected GitHub account changed or signed out.")?;
            state.renewing = None;
            let updated = match result {
                Ok((access, expires, refresh)) => {
                    state.token = access;
                    state.expires = Some(expires);
                    state.refresh = Some(refresh);
                    state.retry = None;
                    state.save(self).map(|()| state.credential())
                }
                Err((permanent, message)) => {
                    if permanent {
                        state.refresh = None;
                        state.save(self)?;
                    }
                    state.retry = Some((Instant::now() + Duration::from_secs(30), message.clone()));
                    if state.expires.is_some_and(|deadline| deadline > unix_now()) {
                        Ok(state.credential())
                    } else {
                        Err(message)
                    }
                }
            };
            return if cancel.is_cancelled() {
                Err("GitHub request cancelled.".into())
            } else {
                updated
            };
        }
    }

    pub(crate) fn forget_account(&self, account: &GitHubAccount) -> Result<(), String> {
        let mut accounts = self
            .accounts
            .lock()
            .map_err(|_| "GitHub accounts are unavailable.")?;
        if let Some(state) = accounts
            .sessions
            .remove(&(account.origin.clone(), account.id))
            && let Some(renewal) = state.renewing
        {
            renewal.cancel();
        }
        self.renewal_wake.notify_all();
        if let Some(vault) = &self.vault {
            vault.remove(account)?;
        }
        Ok(())
    }

    fn renew(
        &self,
        web: &Url,
        refresh: &RefreshToken,
        cancel: &CancelToken,
    ) -> Result<(Arc<Secret>, u64, RefreshToken), (bool, String)> {
        let url = web
            .join("login/oauth/access_token")
            .expect("HTTPS token endpoint");
        let form = Secret::new(
            form(&[
                ("client_id", &refresh.client_id),
                ("grant_type", "refresh_token"),
                (
                    "refresh_token",
                    std::str::from_utf8(refresh.secret.bytes()).expect("ASCII renewal token"),
                ),
            ])
            .into_bytes(),
        );
        let response = self
            .curl
            .send(
                Request {
                    url: &url,
                    version: None,
                    token: None,
                    etag: None,
                    form: Some(std::str::from_utf8(form.bytes()).expect("Encoded form")),
                    json: None,
                },
                cancel,
            )
            .map_err(|_| {
                (
                    false,
                    "Could not renew the GitHub session. Reconnect and retry.".into(),
                )
            })?;
        let body = Secret::new(response.body);
        let retry = || {
            (
                false,
                "GitHub could not renew the session. Wait before retrying.".into(),
            )
        };
        let reply: Token = decode(body.bytes()).map_err(|_| retry())?;
        if matches!(
            reply.error.as_deref(),
            Some(
                "bad_refresh_token"
                    | "invalid_grant"
                    | "expired_token"
                    | "incorrect_client_credentials"
            )
        ) {
            return Err((
                true,
                "GitHub no longer accepts this session. Sign in again.".into(),
            ));
        }
        if response.status != 200 || reply.error.is_some() {
            return Err(retry());
        }
        let access = reply
            .access_token
            .as_deref()
            .filter(|value| valid_token(value))
            .ok_or_else(retry)?;
        let expires = reply
            .expires_in
            .filter(|expiry| *expiry > 0)
            .ok_or_else(retry)?;
        let renewed = reply.refresh(&refresh.client_id).ok_or_else(retry)?;
        Ok((
            Arc::new(Secret::new(access.as_bytes().to_vec())),
            token_deadline(expires),
            renewed,
        ))
    }

    pub(crate) fn forget_pending(&self, id: u64) {
        if let Ok(mut accounts) = self.accounts.lock() {
            accounts.pending.remove(&id);
            if let Some(active) = accounts.active.get(&id) {
                active.cancel();
            }
        }
    }

    pub(crate) fn start_device(
        &self,
        origin: &str,
        cancel: &CancelToken,
    ) -> Result<GitHubSignIn, String> {
        let origin = self
            .web(origin)
            .ok_or("This GitHub host is not configured.")?;
        let client_id = self
            .client_id(&origin)
            .ok_or("This GitHub host has no registered native client ID.")?;
        let endpoint = origin
            .join("login/device/code")
            .expect("HTTPS device endpoint");
        let form = form(&[
            ("client_id", client_id),
            ("scope", "repo read:org user:email"),
        ]);
        let response = self.curl.send(
            Request {
                url: &endpoint,
                version: None,
                token: None,
                etag: None,
                form: Some(&form),
                json: None,
            },
            cancel,
        )?;
        if response.status != 200 {
            return Err(
                "GitHub could not start device sign-in. Verify the application registration."
                    .into(),
            );
        }
        let reply: DeviceCode = decode(&response.body)?;
        let verification = origin
            .join("login/device")
            .expect("HTTPS verification endpoint");
        if Url::parse(&reply.verification_uri).ok().as_ref() != Some(&verification)
            || !(6..=24).contains(&reply.user_code.len())
            || !reply
                .user_code
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || !(5..=1800).contains(&reply.expires_in)
            || !valid_token(&reply.device_code)
        {
            return Err("GitHub returned an invalid sign-in code.".into());
        }
        let mut accounts = self
            .accounts
            .lock()
            .map_err(|_| "GitHub accounts are unavailable.")?;
        if cancel.is_cancelled() {
            return Err("GitHub sign-in cancelled.".into());
        }
        accounts
            .pending
            .retain(|_, pending| pending.deadline > Instant::now());
        let id = accounts
            .next
            .checked_add(1)
            .ok_or("GitHub sign-in request IDs are unavailable.")?;
        accounts.next = id;
        accounts.pending.insert(
            id,
            Pending {
                origin,
                secret: Secret::new(reply.device_code.into_bytes()),
                deadline: Instant::now() + Duration::from_secs(reply.expires_in),
                interval: Duration::from_secs(reply.interval.unwrap_or(5).clamp(5, 600)),
            },
        );
        Ok(GitHubSignIn {
            id,
            code: reply.user_code,
            verification: verification.into(),
        })
    }

    pub(crate) fn poll_device(
        &self,
        id: u64,
        cancel: &CancelToken,
    ) -> Result<GitHubAccount, String> {
        let pending = {
            let mut accounts = self
                .accounts
                .lock()
                .map_err(|_| "GitHub accounts are unavailable.")?;
            let pending = accounts
                .pending
                .remove(&id)
                .ok_or("The sign-in request is no longer active.")?;
            accounts.active.insert(id, cancel.clone());
            pending
        };
        let _poll = DevicePoll { github: self, id };
        let endpoint = pending
            .origin
            .join("login/oauth/access_token")
            .expect("HTTPS token endpoint");
        let client_id = self
            .client_id(&pending.origin)
            .ok_or("The GitHub application registration changed.")?;
        let form = Secret::new(
            form(&[
                ("client_id", client_id),
                (
                    "device_code",
                    std::str::from_utf8(pending.secret.bytes()).expect("ASCII code"),
                ),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .into_bytes(),
        );
        let mut interval = pending.interval;
        loop {
            let next = Instant::now() + interval;
            while Instant::now() < next {
                if cancel.is_cancelled() {
                    return Err("GitHub sign-in cancelled.".into());
                }
                if Instant::now() >= pending.deadline {
                    return Err("The GitHub sign-in code expired.".into());
                }
                thread::sleep(Duration::from_millis(100));
            }
            if cancel.is_cancelled() || Instant::now() >= pending.deadline {
                return Err("The GitHub sign-in request is no longer active.".into());
            }
            let reply = self.curl.send(
                Request {
                    url: &endpoint,
                    version: None,
                    token: None,
                    etag: None,
                    form: Some(std::str::from_utf8(form.bytes()).expect("Encoded form")),
                    json: None,
                },
                cancel,
            )?;
            let body = Secret::new(reply.body);
            let reply: Token = decode(body.bytes())?;
            match reply.error.as_deref() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    interval += Duration::from_secs(5);
                    continue;
                }
                Some("access_denied") => {
                    return Err("GitHub sign-in was declined in the browser.".into());
                }
                Some("expired_token") => return Err("The GitHub sign-in code expired.".into()),
                Some(_) => {
                    return Err(
                        "GitHub declined device sign-in. Verify the application registration."
                            .into(),
                    );
                }
                None => {}
            }
            let token = reply
                .access_token
                .as_deref()
                .filter(|value| valid_token(value))
                .ok_or("GitHub did not return a valid authorization token.")?;
            let api = if cloud(&pending.origin) {
                Url::parse("https://api.github.com/user").expect("GitHub user URL")
            } else {
                pending
                    .origin
                    .join("api/v3/user")
                    .expect("Enterprise user URL")
            };
            let response = self.curl.send(
                Request {
                    url: &api,
                    version: Some(super::version(&api)),
                    token: Some(token),
                    etag: None,
                    form: None,
                    json: None,
                },
                cancel,
            )?;
            let token = Arc::new(Secret::new(token.as_bytes().to_vec()));
            if response.status != 200 {
                return Err("Could not verify the GitHub account after sign-in.".into());
            }
            let user: Identity = decode(&response.body)?;
            if user.id == 0 || !super::valid_repository_component(&user.login) {
                return Err("GitHub returned an invalid account identity.".into());
            }
            let account = GitHubAccount {
                origin: pending.origin.origin().ascii_serialization(),
                id: user.id,
                login: user.login,
            };
            let mut accounts = self
                .accounts
                .lock()
                .map_err(|_| "GitHub accounts are unavailable.")?;
            if cancel.is_cancelled() {
                return Err("GitHub sign-in cancelled.".into());
            }
            let state = Session {
                account: account.clone(),
                token,
                expires: reply.expires_in.map(token_deadline),
                refresh: reply.refresh(client_id),
                generation: Arc::new(()),
                renewing: None,
                retry: None,
            };
            state.save(self)?;
            if let Some(old) = accounts
                .sessions
                .insert((account.origin.clone(), account.id), state)
                && let Some(renewal) = old.renewing
            {
                renewal.cancel();
            }
            self.renewal_wake.notify_all();
            return Ok(account);
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn form(values: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(values)
        .finish()
}

pub(crate) fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 2048
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: Option<u64>,
}
#[derive(Deserialize)]
struct Token {
    access_token: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
    refresh_token: Option<String>,
    refresh_token_expires_in: Option<u64>,
}

impl Token {
    fn refresh(&self, client_id: &str) -> Option<RefreshToken> {
        let value = self
            .refresh_token
            .as_deref()
            .filter(|value| valid_token(value))?;
        Some(RefreshToken {
            secret: Arc::new(Secret::new(value.as_bytes().to_vec())),
            expires: self.refresh_token_expires_in.map(token_deadline),
            client_id: client_id.into(),
        })
    }
}

fn token_deadline(seconds: u64) -> u64 {
    unix_now().saturating_add(seconds)
}
#[derive(Deserialize)]
struct Identity {
    id: u64,
    login: String,
}
