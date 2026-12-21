use crate::{Inspection, Registration};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU16, Ordering},
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RepositoryId(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestId {
    repository: RepositoryId,
    generation: u64,
    sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    Empty,
    Loading(RepositoryId),
    Active(RepositoryId, Snapshot),
    Missing(RepositoryId),
    Failed(RepositoryId, String),
    Closing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub rows: usize,
    pub inspection: Option<Arc<Inspection>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionOutcome {
    Ready(Snapshot),
    Missing,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    progress: Option<Arc<AtomicU16>>,
    foreground: bool,
    credentials: Option<Arc<crate::CredentialInteraction>>,
    native_clone_credentials: bool,
    pinned_credential: Option<Arc<(String, crate::Credential)>>,
}

impl CancelToken {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn tracking_transfer() -> Self {
        Self {
            progress: Some(Arc::default()),
            foreground: true,
            credentials: Some(Arc::default()),
            ..Self::default()
        }
    }

    pub fn tracking_background_transfer() -> Self {
        Self {
            progress: Some(Arc::default()),
            ..Self::default()
        }
    }

    pub fn is_foreground_transfer(&self) -> bool {
        self.foreground
    }

    pub fn credentials(&self) -> Option<&crate::CredentialInteraction> {
        self.credentials.as_deref()
    }

    pub fn with_native_clone_credentials(mut self, enabled: bool) -> Self {
        self.native_clone_credentials = enabled;
        self
    }

    pub fn native_clone_credentials(&self) -> bool {
        self.native_clone_credentials
    }

    pub fn with_pinned_credential(
        mut self,
        address: String,
        credential: crate::Credential,
    ) -> Self {
        self.pinned_credential = Some(Arc::new((address, credential)));
        self
    }

    pub fn pinned_credential(&self) -> Option<(&str, &crate::Credential)> {
        self.pinned_credential
            .as_deref()
            .map(|(address, credential)| (address.as_str(), credential))
    }

    pub fn for_verification(&self) -> Self {
        Self {
            credentials: self.credentials.clone(),
            pinned_credential: self.pinned_credential.clone(),
            ..Self::default()
        }
    }

    pub fn report_transfer(&self, stage: TransferStage, percent: u8) {
        if let Some(progress) = &self.progress {
            progress.store(
                ((stage as u16) << 8) | u16::from(percent),
                Ordering::Relaxed,
            );
        }
    }

    pub fn transfer_progress(&self) -> Option<(TransferStage, u8)> {
        let value = self.progress.as_ref()?.load(Ordering::Relaxed);
        let stage = match value >> 8 {
            1 => TransferStage::Counting,
            2 => TransferStage::Compressing,
            3 => TransferStage::Receiving,
            4 => TransferStage::Sending,
            5 => TransferStage::Resolving,
            6 => TransferStage::CheckingOut,
            7 => TransferStage::Publishing,
            _ => return None,
        };
        Some((stage, value as u8))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TransferStage {
    Counting = 1,
    Compressing,
    Receiving,
    Sending,
    Resolving,
    CheckingOut,
    Publishing,
}

impl TransferStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Counting => "Counting objects",
            Self::Compressing => "Compressing objects",
            Self::Receiving => "Receiving objects",
            Self::Sending => "Sending objects",
            Self::Resolving => "Resolving deltas",
            Self::CheckingOut => "Checking out files",
            Self::Publishing => "Pushing the saved commit",
        }
    }
}

pub trait SessionService: Send + Sync {
    fn load(
        &self,
        repository: RepositoryId,
        registration: Option<&Registration>,
        cancel: CancelToken,
    ) -> SessionOutcome;
}

pub struct Session {
    state: SessionState,
    generation: u64,
    sequence: u64,
    current: Option<(RequestId, CancelToken)>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            state: SessionState::Empty,
            generation: 0,
            sequence: 0,
            current: None,
        }
    }
}

impl Session {
    pub fn state(&self) -> &SessionState {
        &self.state
    }

    pub fn select(&mut self, repository: RepositoryId) -> (RequestId, CancelToken) {
        self.request(repository, false)
    }

    pub fn refresh(&mut self, repository: RepositoryId) -> (RequestId, CancelToken) {
        self.request(repository, true)
    }

    fn request(&mut self, repository: RepositoryId, keep_active: bool) -> (RequestId, CancelToken) {
        if !matches!(self.state, SessionState::Loading(id) | SessionState::Active(id, _) | SessionState::Missing(id) | SessionState::Failed(id, _) if id == repository)
        {
            self.generation += 1;
            self.sequence = 0;
        }
        self.cancel();
        self.sequence += 1;
        let id = RequestId {
            repository,
            generation: self.generation,
            sequence: self.sequence,
        };
        let token = CancelToken::default();
        self.current = Some((id, token.clone()));
        if !keep_active || !matches!(self.state, SessionState::Active(id, _) if id == repository) {
            self.state = SessionState::Loading(repository);
        }
        (id, token)
    }

    pub fn publish(&mut self, id: RequestId, outcome: SessionOutcome) -> bool {
        if !self
            .current
            .as_ref()
            .is_some_and(|(current, _)| *current == id)
        {
            return false;
        }
        self.current = None;
        self.state = match outcome {
            SessionOutcome::Ready(snapshot) => SessionState::Active(id.repository, snapshot),
            SessionOutcome::Missing => SessionState::Missing(id.repository),
            SessionOutcome::Failed(message) => SessionState::Failed(id.repository, message),
            SessionOutcome::Cancelled => SessionState::Empty,
        };
        true
    }

    pub fn clear(&mut self) {
        self.cancel();
        self.state = SessionState::Empty;
    }

    pub fn close(&mut self) {
        self.cancel();
        self.state = SessionState::Closing;
    }

    fn cancel(&mut self) {
        if let Some((_, token)) = self.current.take() {
            token.cancel();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_selection_old_retry_and_post_close_results_are_discarded() {
        let mut model = Session::default();
        let (a, a_token) = model.select(RepositoryId(1));
        let (b, b_token) = model.select(RepositoryId(2));
        let (retry, retry_token) = model.select(RepositoryId(2));
        assert_eq!(b.generation, retry.generation);
        assert!(retry.sequence > b.sequence);
        assert!(a_token.is_cancelled() && b_token.is_cancelled());
        let snapshot = Snapshot {
            rows: 4,
            inspection: None,
        };
        assert!(model.publish(retry, SessionOutcome::Ready(snapshot.clone())));
        assert!(!model.publish(a, SessionOutcome::Failed(String::new())));
        assert!(!model.publish(b, SessionOutcome::Missing));
        assert_eq!(
            *model.state(),
            SessionState::Active(RepositoryId(2), snapshot.clone())
        );
        assert!(!retry_token.is_cancelled());
        let (refresh, refresh_token) = model.refresh(RepositoryId(2));
        assert_eq!(
            *model.state(),
            SessionState::Active(RepositoryId(2), snapshot)
        );
        let (last, token) = model.select(RepositoryId(2));
        assert!(refresh_token.is_cancelled());
        assert!(!model.publish(refresh, SessionOutcome::Missing));
        model.close();
        assert!(token.is_cancelled());
        assert!(!model.publish(last, SessionOutcome::Failed(String::new())));
        assert_eq!(*model.state(), SessionState::Closing);
    }
}
