//! Where a folder keeps what it remembers, inside itself, so that every
//! process that opens the folder sees the same hold.
use super::disk::{open_file, read_small, Disk};
use crate::{
    domain::machines::MoveKey,
    moving::{domain::Ledger, MoveError, Standing},
};
use fs2::FileExt;
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, MoveError>;

/// The SDK's own folder in a project.
pub(crate) const CONTROL: &str = ".workspace-sdk";
const POLL: Duration = Duration::from_millis(20);

/// The files a folder keeps for moves:
///
/// ```text
/// .workspace-sdk/move/ledger.json     where it stands, and the moves that are over
///                     last.json       the checkpoint its work last left with
///                     ledger.lock     held while the ledger is read and written
///                     work.lock       shared by every program that works here
///                     step.lock       held by one step of a move at a time
///                     moves/<move>/   what one move needs
/// ```
#[derive(Clone)]
pub(crate) struct Control {
    folder: PathBuf,
    pub disk: Disk,
}

/// Permission to work in a folder. While any is held, the folder's work does
/// not leave. Dropping it, or the end of the process, gives it back.
///
/// Hold it until everything the work started has ended: programs it started
/// are not known to the folder.
#[derive(Debug)]
#[must_use]
pub struct WorkPermit {
    _shared: File,
}

impl Control {
    pub fn open(root: &Path, disk: Disk) -> Result<Self> {
        let own = root.join(CONTROL);
        let folder = own.join("move");
        for path in [&own, &folder, &folder.join("moves")] {
            match fs::DirBuilder::new().mode(0o700).create(path) {
                Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.into()),
                _ if !fs::symlink_metadata(path)?.is_dir() => {
                    return Err(MoveError::Disk(format!(
                        "{} is not a folder",
                        path.display()
                    )))
                }
                _ => {}
            }
        }
        let control = Self { folder, disk };
        // Keeps the folder out of the project's own `git status`.
        let ignore = own.join(".gitignore");
        if read_small(&ignore)?.is_none() {
            fs::write(&ignore, "*\n")?;
        }
        Ok(control)
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }
    /// The folder of one move. A key is a plain file name.
    pub fn of(&self, moving: &MoveKey) -> PathBuf {
        self.folder.join("moves").join(moving.as_str())
    }
    pub fn moves(&self) -> Result<Vec<MoveKey>> {
        let mut moves = Vec::new();
        for child in fs::read_dir(self.folder.join("moves"))? {
            let name = child?.file_name();
            moves.extend(name.to_str().and_then(|name| MoveKey::new(name).ok()));
        }
        moves.sort();
        Ok(moves)
    }

    pub fn ledger(&self) -> Result<Ledger> {
        let Some(ledger) = self.load::<Ledger>(&self.path("ledger.json"))? else {
            return Ok(Ledger::default());
        };
        if !ledger.known_version() {
            return Err(MoveError::Disk(
                "the folder's ledger is from another version".into(),
            ));
        }
        Ok(ledger)
    }
    /// Change the ledger, reading and writing it as one step. It is saved
    /// before this answers, and only if it changed.
    pub fn change<T>(&self, change: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
        let _lock = self.lock("ledger.lock", Duration::from_secs(30))?;
        let before = self.ledger()?;
        let mut ledger = before.clone();
        let answer = change(&mut ledger)?;
        if ledger != before {
            self.store(&self.path("ledger.json"), &ledger)?;
        }
        Ok(answer)
    }
    /// One step of a move at a time.
    pub fn step(&self, within: Duration) -> Result<File> {
        self.lock("step.lock", within)
    }
    pub fn work(&self) -> Result<WorkPermit> {
        // The hold is read while the ledger cannot change, and the permit is
        // taken before it can again.
        let _lock = self.lock("ledger.lock", Duration::from_secs(30))?;
        self.ledger()?.may_work()?;
        let shared = self.lock_file("work.lock")?;
        if let Err(error) = FileExt::try_lock_shared(&shared) {
            let taken = error.kind() == fs2::lock_contended_error().kind();
            return Err(if taken { MoveError::Held } else { error.into() });
        }
        Ok(WorkPermit { _shared: shared })
    }
    /// Wait until every permit was given back. The folder is held already, so
    /// there are no new ones.
    pub fn wait_for_work(&self, within: Duration) -> Result<()> {
        self.lock("work.lock", within)
            .map(drop)
            .map_err(|error| match error {
                MoveError::Busy(_) => MoveError::Busy("a program works in the folder".into()),
                other => other,
            })
    }
    pub fn standing(&self) -> Result<Standing> {
        Ok(self.ledger()?.standing())
    }

    pub fn load<T: DeserializeOwned>(&self, path: &Path) -> Result<Option<T>> {
        read_small(path)?
            .map(|bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|_| MoveError::Disk(format!("{} is damaged", path.display())))
            })
            .transpose()
    }
    pub fn store(&self, path: &Path, value: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(value).map_err(|e| MoveError::Disk(e.to_string()))?;
        self.disk.save(path, &bytes)
    }

    fn lock_file(&self, name: &str) -> Result<File> {
        let path = self.path(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => open_file(&path),
            file => Ok(file?),
        }
    }
    fn lock(&self, name: &str, within: Duration) -> Result<File> {
        let file = self.lock_file(name)?;
        let until = Instant::now() + within;
        loop {
            match FileExt::try_lock_exclusive(&file) {
                Ok(()) => return Ok(file),
                Err(error) if error.kind() != fs2::lock_contended_error().kind() => {
                    return Err(error.into())
                }
                Err(_) if Instant::now() >= until => {
                    return Err(MoveError::Busy(
                        "another step of a move is under way".into(),
                    ))
                }
                Err(_) => thread::sleep(POLL),
            }
        }
    }
}
