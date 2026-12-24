use crate::policy::{model, nat_to_u64};
use std::fmt;
use std::io::{self, ErrorKind};

/// Invalid command-line input that clap cannot reject on its own.
#[derive(Debug)]
pub struct UsageError(String);

impl UsageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// I/O failures that follow from the user's paths, permissions, disk, or network.
fn is_expected_io(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::NotFound
            | ErrorKind::PermissionDenied
            | ErrorKind::AlreadyExists
            | ErrorKind::NotADirectory
            | ErrorKind::IsADirectory
            | ErrorKind::DirectoryNotEmpty
            | ErrorKind::ReadOnlyFilesystem
            | ErrorKind::StorageFull
            | ErrorKind::QuotaExceeded
            | ErrorKind::InvalidInput
            | ErrorKind::InvalidData
            | ErrorKind::InvalidFilename
            | ErrorKind::UnexpectedEof
            | ErrorKind::AddrInUse
            | ErrorKind::AddrNotAvailable
    )
}

pub fn exit_code(err: &anyhow::Error) -> u8 {
    let usage = err.chain().any(|cause| cause.is::<UsageError>());
    let unexpected = err.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|io_err| !is_expected_io(io_err.kind()))
    });
    nat_to_u64(&model::failure_exit_code(usage, unexpected)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, anyhow};

    #[test]
    fn exit_code_separates_usage_domain_and_unexpected_failures() {
        let usage: anyhow::Error = UsageError::new("bad flag").into();
        assert_eq!(exit_code(&usage), 252);
        assert_eq!(exit_code(&usage.context("parse input")), 252);

        assert_eq!(exit_code(&anyhow!("not an ELF binary")), 254);
        let missing = Err::<(), _>(io::Error::from(ErrorKind::NotFound)).context("read input");
        assert_eq!(exit_code(&missing.unwrap_err()), 254);

        let unexpected = Err::<(), _>(io::Error::other("device failure")).context("write output");
        assert_eq!(exit_code(&unexpected.unwrap_err()), 255);
    }
}
