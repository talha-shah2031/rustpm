/// An error that carries an explicit process exit code.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ExitError {
    pub message: String,
    pub code: u8,
}

impl ExitError {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code,
        }
    }

    pub fn health(message: impl Into<String>) -> Self {
        Self::new(3, message)
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(2, message)
    }
}
