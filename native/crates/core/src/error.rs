use std::fmt;

/// What kind of failure a service reports. The UI decides from this, never from the text:
/// a cancelled read is not shown, a busy repository is retried or explained, a changed
/// repository is reloaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceErrorKind {
    /// Another action holds the repository; the request can be retried later.
    Busy,
    /// The caller cancelled the request.
    Cancelled,
    /// The repository changed under the request (HEAD, a comparison, a history page or its
    /// registration). Reload before retrying.
    Changed,
    /// The repository folder is gone or no longer a repository.
    Missing,
    /// The service or the capability is not available here.
    Unavailable,
    /// The request failed; the message says why.
    Failed,
}

/// A service failure: its kind and the message to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceError {
    pub kind: ServiceErrorKind,
    pub message: String,
}

impl ServiceError {
    pub fn new(kind: ServiceErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ServiceErrorKind::Unavailable, message)
    }

    pub fn is_cancelled(&self) -> bool {
        self.kind == ServiceErrorKind::Cancelled
    }

    pub fn is_busy(&self) -> bool {
        self.kind == ServiceErrorKind::Busy
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ServiceError {}

/// Plain messages are failures. Adapters with typed errors convert those instead, so the
/// kind survives.
impl From<String> for ServiceError {
    fn from(message: String) -> Self {
        Self::new(ServiceErrorKind::Failed, message)
    }
}

impl From<&str> for ServiceError {
    fn from(message: &str) -> Self {
        Self::new(ServiceErrorKind::Failed, message)
    }
}

impl From<ServiceError> for String {
    fn from(error: ServiceError) -> Self {
        error.message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_failures_and_display_as_written() {
        let error = ServiceError::from("Git could not read the index.");
        assert_eq!(error.kind, ServiceErrorKind::Failed);
        assert_eq!(error.to_string(), "Git could not read the index.");
        assert!(!error.is_cancelled() && !error.is_busy());
        let busy = ServiceError::new(ServiceErrorKind::Busy, "The repository is busy.");
        assert!(busy.is_busy());
        assert_eq!(String::from(busy), "The repository is busy.");
    }
}
