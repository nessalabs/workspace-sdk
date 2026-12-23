//! The decisions of moves, one small file for each.
use super::disk::read_small;
use crate::{
    domain::machines::MoveKey,
    moving::{Decision, IMoveRecords, MoveError},
};
use async_trait::async_trait;
use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, MoveError>;

/// Keeps decisions in a folder on this machine's own disk.
///
/// It is enough when every process that carries moves runs on this machine. An
/// application with several servers keeps them in its database instead.
#[derive(Clone, Debug)]
pub struct FileMoveRecords {
    folder: PathBuf,
}
impl FileMoveRecords {
    /// Keep them in `folder`, which is made when it is missing.
    ///
    /// # Errors
    /// [`MoveError::Records`] when it cannot be made.
    pub fn new(folder: impl Into<PathBuf>) -> Result<Self> {
        let folder = folder.into();
        fs::create_dir_all(&folder).map_err(failed)?;
        Ok(Self { folder })
    }
}
fn failed(error: impl std::fmt::Display) -> MoveError {
    MoveError::Records(error.to_string())
}
fn read(file: &Path) -> Result<Option<Decision>> {
    read_small(file)
        .map_err(failed)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(failed))
        .transpose()
}
/// Make sure a file that was found or written is still there after a power
/// cut.
fn settle(folder: &Path) -> Result<()> {
    File::open(folder)
        .and_then(|folder| folder.sync_all())
        .map_err(failed)
}

#[async_trait]
impl IMoveRecords for FileMoveRecords {
    async fn decision(&self, moving: &MoveKey) -> Result<Option<Decision>> {
        let file = self.folder.join(moving.as_str());
        let decision = read(&file)?;
        if decision.is_some() {
            settle(&self.folder)?;
        }
        Ok(decision)
    }
    async fn decide(&self, moving: &MoveKey, decision: Decision) -> Result<Decision> {
        let file = self.folder.join(moving.as_str());
        let mut new = tempfile::NamedTempFile::new_in(&self.folder).map_err(failed)?;
        let bytes = serde_json::to_vec(&decision).map_err(failed)?;
        new.write_all(&bytes).map_err(failed)?;
        new.as_file().sync_all().map_err(failed)?;
        let stands = match new.persist_noclobber(&file) {
            Ok(_) => decision,
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
                read(&file)?.ok_or_else(|| failed("a decision went away"))?
            }
            Err(error) => return Err(failed(error.error)),
        };
        settle(&self.folder)?;
        Ok(stands)
    }
}
