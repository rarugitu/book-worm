//! The engine's one error type, carrying the protocol's error codes.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The protocol's error codes (engine protocol, "Error codes").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The line is not JSON, or the parameters are missing or of the wrong
    /// type.
    BadRequest,
    /// No such method.
    UnknownMethod,
    /// No such project, snapshot or file.
    NotFound,
    /// The request clashes with the current state, as adding a folder that
    /// is already a project.
    Conflict,
    /// The request would break a rule, as restoring into a folder that is
    /// not empty (AG-4, RS-1).
    Refused,
    /// Anything else.
    Failed,
}

impl ErrorCode {
    /// The code as the protocol writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "bad_request",
            ErrorCode::UnknownMethod => "unknown_method",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Conflict => "conflict",
            ErrorCode::Refused => "refused",
            ErrorCode::Failed => "failed",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a request failed. It serializes to the reply's `error` object,
/// `{"code": "not_found", "message": "No project with ID novel-3f2a1c"}`.
/// The message is written for the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct EngineError {
    pub code: ErrorCode,
    pub message: String,
}

impl EngineError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }

    pub fn refused(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Refused, message)
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Failed, message)
    }

    /// A failed file operation, naming the path.
    pub(crate) fn io(what: &str, path: &Path, error: &std::io::Error) -> Self {
        Self::failed(format!("Cannot {what} {}: {error}", path.display()))
    }

    pub(crate) fn no_project(id: &str) -> Self {
        Self::not_found(format!("No project with ID {id}"))
    }
}

/// Store errors become `not_found` for a missing snapshot or file, and
/// `failed` otherwise.
impl From<bookworm_store::StoreError> for EngineError {
    fn from(error: bookworm_store::StoreError) -> Self {
        use bookworm_store::StoreError;
        let code = match &error {
            StoreError::NoSnapshot(_) | StoreError::NoFile { .. } => ErrorCode::NotFound,
            StoreError::BadSnapshotId(_) | StoreError::BadFileId(_) => ErrorCode::NotFound,
            StoreError::TargetExists(_) => ErrorCode::Refused,
            _ => ErrorCode::Failed,
        };
        Self::new(code, capitalize(&error.to_string()))
    }
}

/// Settings that fail their checks are a bad request: the app sent them.
impl From<bookworm_project::SettingsError> for EngineError {
    fn from(error: bookworm_project::SettingsError) -> Self {
        Self::bad_request(format!("Invalid settings: {error}"))
    }
}

/// The text with its first letter in upper case, for messages built from
/// library errors, which start in lower case.
pub(crate) fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_as_the_protocol_error_object() {
        let error = EngineError::not_found("No project with ID novel-3f2a1c");
        assert_eq!(
            serde_json::to_value(&error).expect("json"),
            serde_json::json!({"code": "not_found", "message": "No project with ID novel-3f2a1c"})
        );
        for (code, text) in [
            (ErrorCode::BadRequest, "bad_request"),
            (ErrorCode::UnknownMethod, "unknown_method"),
            (ErrorCode::NotFound, "not_found"),
            (ErrorCode::Conflict, "conflict"),
            (ErrorCode::Refused, "refused"),
            (ErrorCode::Failed, "failed"),
        ] {
            assert_eq!(serde_json::to_value(code).expect("json"), text);
            assert_eq!(code.as_str(), text);
        }
    }

    #[test]
    fn store_errors_keep_their_meaning() {
        let error: EngineError = bookworm_store::StoreError::NoSnapshot("x".into()).into();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.message, "No snapshot x");
        let error: EngineError = bookworm_store::StoreError::Conflict.into();
        assert_eq!(error.code, ErrorCode::Failed);
    }
}
