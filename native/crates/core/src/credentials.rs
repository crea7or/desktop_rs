use std::{
    path::Path,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

pub struct Secret(Vec<u8>);

impl Secret {
    pub fn new(value: Vec<u8>) -> Self {
        Self(value)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.fill(0);
        std::hint::black_box(&self.0);
    }
}

pub struct Credential {
    pub account: String,
    pub password: Secret,
    pub remember: bool,
}

impl Credential {
    pub fn is_valid(&self) -> bool {
        !self.account.is_empty()
            && self.account.len() <= 256
            && !self.account.chars().any(char::is_control)
            && !self.password.bytes().is_empty()
            && self.password.bytes().len() <= 2048
            && !self
                .password
                .bytes()
                .iter()
                .any(|byte| matches!(byte, 0 | b'\n' | b'\r'))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct CredentialPrompt {
    pub id: u64,
    pub endpoint: String,
    pub account: Option<String>,
}

#[derive(Default)]
struct State {
    sequence: u64,
    prompt: Option<CredentialPrompt>,
    response: Option<((String, u64), Credential)>,
    accepted: Option<(String, Credential)>,
    rejected: Option<String>,
    notice: Option<String>,
}

#[derive(Default)]
pub struct CredentialInteraction {
    state: Mutex<State>,
    ready: Condvar,
}

impl CredentialInteraction {
    pub fn pending(&self) -> Option<CredentialPrompt> {
        self.state.lock().ok()?.prompt.clone()
    }

    pub fn submit(&self, id: u64, credential: Credential) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let Some(prompt) = state.prompt.as_ref().filter(|prompt| prompt.id == id) else {
            return false;
        };
        if !credential.is_valid()
            || prompt
                .account
                .as_ref()
                .is_some_and(|account| account != &credential.account)
        {
            return false;
        }
        state.response = Some(((prompt.endpoint.clone(), id), credential));
        state.prompt = None;
        self.ready.notify_all();
        true
    }

    pub fn request(
        &self,
        endpoint: &str,
        account: Option<&str>,
        stop: impl Fn() -> bool,
    ) -> Option<Credential> {
        let mut state = self.state.lock().ok()?;
        if state.prompt.is_some()
            || state.response.is_some()
            || state.rejected.as_deref() == Some(endpoint)
            || stop()
        {
            return None;
        }
        state.sequence = state.sequence.checked_add(1)?;
        let id = state.sequence;
        state.prompt = Some(CredentialPrompt {
            id,
            endpoint: endpoint.into(),
            account: account.map(str::to_owned),
        });
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if stop() || Instant::now() >= deadline {
                state.prompt = None;
                state.response = None;
                return None;
            }
            if let Some(((requested, response_id), credential)) = state.response.take() {
                return (requested == endpoint && response_id == id).then_some(credential);
            }
            state = self
                .ready
                .wait_timeout(state, Duration::from_millis(40))
                .ok()?
                .0;
        }
    }

    pub fn cache(&self, endpoint: &str, credential: Credential) {
        if let Ok(mut state) = self.state.lock() {
            state.accepted = Some((endpoint.into(), credential));
        }
    }

    pub fn cached(&self, endpoint: &str, account: Option<&str>) -> Option<Credential> {
        let state = self.state.lock().ok()?;
        let (scope, credential) = state.accepted.as_ref()?;
        (scope == endpoint && account.is_none_or(|account| account == credential.account)).then(
            || Credential {
                account: credential.account.clone(),
                password: Secret::new(credential.password.bytes().to_vec()),
                remember: credential.remember,
            },
        )
    }

    pub fn rejected(&self, endpoint: &str) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.rejected.as_deref() == Some(endpoint))
    }

    pub fn reject(&self, endpoint: &str) {
        if let Ok(mut state) = self.state.lock() {
            if state
                .accepted
                .as_ref()
                .is_some_and(|(scope, _)| scope == endpoint)
            {
                state.accepted = None;
            }
            state.rejected = Some(endpoint.into());
        }
    }

    pub fn set_notice(&self, notice: String) {
        if let Ok(mut state) = self.state.lock() {
            state.notice = Some(notice);
        }
    }

    pub fn take_notice(&self) -> Option<String> {
        self.state.lock().ok()?.notice.take()
    }
}

pub trait CredentialBinding {
    fn pipe_name(&self) -> &str;
    fn helper_program(&self) -> &Path;
}

pub type BindCredentials =
    fn(&str, &str, &crate::CancelToken) -> Result<Box<dyn CredentialBinding>, String>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        thread,
    };

    #[test]
    fn overlapping_requests_keep_separate_accounts_and_discard_cancelled_responses() {
        let one = CredentialInteraction::default();
        let two = CredentialInteraction::default();
        let cancelled = AtomicBool::new(false);
        thread::scope(|scope| {
            let first = scope.spawn(|| {
                one.request("https://first.invalid/repo", Some("first"), || {
                    cancelled.load(Ordering::Acquire)
                })
            });
            let second = scope
                .spawn(|| two.request("https://second.invalid/repo", Some("second"), || false));
            let deadline = Instant::now() + Duration::from_secs(2);
            while (one.pending().is_none() || two.pending().is_none()) && Instant::now() < deadline
            {
                thread::yield_now();
            }
            let request_one = one.pending().unwrap();
            let request_two = two.pending().unwrap();
            let answer = |account: &str| Credential {
                account: account.into(),
                password: Secret::new(vec![b'x']),
                remember: false,
            };
            assert!(!one.submit(request_two.id, answer("second")));
            assert!(two.submit(request_two.id, answer("second")));
            assert_eq!(second.join().unwrap().unwrap().account, "second");
            cancelled.store(true, Ordering::Release);
            assert!(first.join().unwrap().is_none());
            assert!(!one.submit(request_one.id, answer("first")));
        });
    }
}
