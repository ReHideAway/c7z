use thiserror::Error;

#[derive(Debug, Error)]
pub enum P7zError {
    #[error("invalid command line arguments: {0}")]
    InvalidArgs(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("archive path not found: {0}")]
    ArchiveNotFound(String),

    #[error("failed to read 7z archive header: {0}")]
    ArchiveHeader(String),

    #[error("entry not found inside 7z archive: {0}")]
    EntryNotFound(String),

    #[error("failed to launch viewer: {0}")]
    LaunchFailed(String),
}

impl P7zError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::InvalidArgs(_) => 1,
            Self::Config(_) => 2,
            Self::ArchiveNotFound(_) => 3,
            Self::ArchiveHeader(_) => 4,
            Self::EntryNotFound(_) => 5,
            Self::LaunchFailed(_) => 6,
        }
    }
}
