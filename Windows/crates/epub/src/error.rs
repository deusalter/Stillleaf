use std::io;

/// `EPUBImportError` from the Mac app. `Invalid` carries the Mac's exact message; the other cases
/// stand in for the Foundation errors Swift propagates unchanged (file I/O and JSON decoding).
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl ImportError {
    pub(crate) fn invalid(message: &str) -> Self {
        ImportError::Invalid(message.to_owned())
    }
}

pub(crate) type Result<T> = std::result::Result<T, ImportError>;
