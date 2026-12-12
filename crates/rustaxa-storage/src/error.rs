//! Storage errors and their classification for operator logs.

use rustaxa_types::concrete_state::ConcreteReadError;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum StorageError {
    #[error("I/O error occurred: {0}")]
    Io(#[from] std::io::Error),

    #[error("Database error: {0}")]
    Database(rocksdb::Error),

    #[error("Invalid configuration: {0}")]
    Config(String),

    #[error("Database read error: {0}")]
    Read(String),

    #[error("DAG error: {0}")]
    Dag(String),

    #[error("Unknown storage error")]
    Unknown,
}

/// Returns a storage error class suitable for operator logs.
pub fn storage_error_class(error: &anyhow::Error) -> Option<&'static str> {
    error.chain().find_map(|cause| {
        if let Some(error) = cause.downcast_ref::<ConcreteReadError>() {
            return Some(match error {
                ConcreteReadError::Pruned(_) => "pruned",
                ConcreteReadError::HistoryUnavailable(_) => "history_unavailable",
                ConcreteReadError::FuturePeriod { .. } => "future_period",
                ConcreteReadError::IdentityMismatch { .. } => "identity_mismatch",
                ConcreteReadError::Corrupt(_) => "corrupt",
                ConcreteReadError::Io(_) => "io",
            });
        }
        if let Some(error) = cause.downcast_ref::<StorageError>() {
            return Some(match error {
                StorageError::Io(_) => "io",
                StorageError::Database(_) => "database",
                StorageError::Config(_) => "config",
                StorageError::Read(_) => "read",
                StorageError::Dag(_) => "dag",
                StorageError::Unknown => "unknown",
            });
        }
        cause.is::<rocksdb::Error>().then_some("database")
    })
}
