//! The few things a move does to a disk. Each can be repeated.
use crate::moving::{
    domain::{hex, Blob, Refusal},
    MoveError,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata, OpenOptions, Permissions},
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::{symlink, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

type Result<T> = std::result::Result<T, MoveError>;

/// Decides whether the step with this name fails.
#[cfg(test)]
pub(crate) type Fault = std::sync::Arc<dyn Fn(&'static str) -> io::Result<()> + Send + Sync>;

/// The disk under one folder. Tests make its steps fail.
#[derive(Clone, Default)]
pub(crate) struct Disk {
    #[cfg(test)]
    pub fault: Option<Fault>,
}
impl Disk {
    /// Called before each step that changes something.
    pub fn step(&self, _name: &'static str) -> Result<()> {
        #[cfg(test)]
        if let Some(fault) = &self.fault {
            fault(_name)?;
        }
        Ok(())
    }
    /// Replace the file at `path` with `bytes`, so that a crash leaves the
    /// old ones or the new ones. Only its owner can read it.
    pub fn save(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        self.step("save")?;
        let folder = parent(path)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        self.step("publish")?;
        file.persist(path).map_err(|error| error.error)?;
        File::open(folder)?.sync_all()?;
        Ok(())
    }
    /// Rename `from` to `to`, where nothing may be. Folders that refuse new
    /// names to their owner are opened for the moment it takes.
    pub fn shift(&self, from: &Path, to: &Path) -> Result<()> {
        self.step("shift")?;
        if present(to)?.is_some() {
            return Err(MoveError::Disk(format!("{} is in the way", to.display())));
        }
        let what = fs::symlink_metadata(from)?;
        let opened = [parent(from)?, parent(to)?]
            .into_iter()
            .map(|folder| open_up(folder).map(|mode| (folder, mode)))
            .collect::<Result<Vec<_>>>()?;
        // Moving a folder writes its own `..`.
        let own = if what.is_dir() { open_up(from)? } else { None };
        let moved = fs::rename(from, to);
        if let Some(mode) = own {
            fs::set_permissions(if moved.is_ok() { to } else { from }, mode)?;
        }
        for (folder, mode) in opened {
            if let Some(mode) = mode {
                fs::set_permissions(folder, mode)?;
            }
        }
        Ok(moved?)
    }
    /// Delete `path` with everything in it. Nothing there is accepted.
    pub fn remove(&self, path: &Path) -> Result<()> {
        self.step("remove")?;
        match present(path)? {
            None => return Ok(()),
            Some(what) if !what.is_dir() => return Ok(fs::remove_file(path)?),
            Some(_) => {}
        }
        let mut folders = vec![path.to_owned()];
        while let Some(folder) = folders.pop() {
            open_up(&folder)?;
            for child in fs::read_dir(&folder)? {
                let child = child?;
                if child.file_type()?.is_dir() {
                    folders.push(child.path());
                }
            }
        }
        Ok(fs::remove_dir_all(path)?)
    }
    /// Write a new file from `from` and answer what it holds.
    pub fn copy(&self, mut from: File, to: &Path, mode: u32) -> Result<Blob> {
        self.step("copy")?;
        let mut file = create(to)?;
        let blob = digest_into(&mut from, &mut file)?;
        file.set_permissions(Permissions::from_mode(mode))?;
        Ok(blob)
    }
    pub fn link(&self, target: &str, at: &Path) -> Result<()> {
        self.step("link")?;
        symlink(target, at).map_err(|error| taken(error, at))
    }
    pub fn folder(&self, at: &Path) -> Result<()> {
        self.step("folder")?;
        fs::create_dir(at).map_err(|error| taken(error, at))?;
        // The rest of its permissions follow once it is filled.
        Ok(fs::set_permissions(at, Permissions::from_mode(0o700))?)
    }
    /// Give a received file its place. It is the same file, not a copy.
    pub fn adopt(&self, from: &Path, to: &Path, mode: u32) -> Result<()> {
        self.step("adopt")?;
        fs::hard_link(from, to).map_err(|error| taken(error, to))?;
        Ok(fs::set_permissions(to, Permissions::from_mode(mode))?)
    }
    /// Make sure everything under `folder` survives a power cut.
    pub fn flush(&self, folder: &Path) -> Result<()> {
        self.step("flush")?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::fd::AsRawFd;
            let handle = File::open(folder)?;
            // SAFETY: `handle` is an open descriptor for the whole call.
            if unsafe { libc::syncfs(handle.as_raw_fd()) } != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let mut folders = vec![folder.to_owned()];
            while let Some(folder) = folders.pop() {
                for child in fs::read_dir(&folder)? {
                    let child = child?;
                    let kind = child.file_type()?;
                    if kind.is_dir() {
                        folders.push(child.path());
                    } else if kind.is_file() {
                        flush_file(&child.path())?;
                    }
                }
                flush_file(&folder)?;
            }
            File::open(folder)?.sync_all()?;
        }
        Ok(())
    }
}

/// Hand a file to the disk. The one full flush at the end of
/// [`Disk::flush`] makes the disk itself write it. A file its owner may not
/// read is skipped.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn flush_file(path: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    let file = match File::open(path) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => return Ok(()),
        file => file?,
    };
    // SAFETY: `file` is an open descriptor for the whole call.
    if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent()
        .ok_or_else(|| MoveError::Disk("a path without a folder".into()))
}
/// A name that is taken although the checkpoint names it once: the disk takes
/// two names for one.
fn taken(error: io::Error, at: &Path) -> MoveError {
    if error.kind() == ErrorKind::AlreadyExists {
        Refusal::NamesCollide(at.to_string_lossy().into_owned()).into()
    } else {
        error.into()
    }
}
/// Let the owner change what is in `folder`, and answer its permissions if
/// that needed a change.
fn open_up(folder: &Path) -> Result<Option<Permissions>> {
    let before = fs::symlink_metadata(folder)?.permissions();
    if before.mode() & 0o700 == 0o700 {
        return Ok(None);
    }
    fs::set_permissions(folder, Permissions::from_mode(before.mode() | 0o700))?;
    Ok(Some(before))
}
fn create(path: &Path) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| taken(error, path))
}
/// What is at `path`, not following a link, or `None`.
pub(crate) fn present(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}
/// Open a regular file for reading. A link or a pipe put in its place is
/// refused, and never waited for.
pub(crate) fn open_file(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(MoveError::Disk(format!("{} is not a file", path.display())));
    }
    Ok(file)
}
/// The contents of a small file that git or this SDK wrote, or `None`.
pub(crate) fn read_small(path: &Path) -> Result<Option<Vec<u8>>> {
    const MOST: u64 = 256 * 1024 * 1024;
    if present(path)?.is_none() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    open_file(path)?.take(MOST + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MOST {
        return Err(MoveError::Disk(format!("{} is too large", path.display())));
    }
    Ok(Some(bytes))
}
fn digest_into(from: &mut impl Read, to: &mut impl Write) -> Result<Blob> {
    let mut digest = Sha256::new();
    let mut size = 0;
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let count = match from.read(&mut buffer) {
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            count => count?,
        };
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
        to.write_all(&buffer[..count])?;
        size += count as u64;
    }
    Ok(Blob {
        sha256: hex(&digest.finalize()),
        size,
    })
}
/// What `path` holds, or [`MoveError::Busy`] when it was written meanwhile.
pub(crate) fn digest_file(path: &Path) -> Result<Blob> {
    let mut file = open_file(path)?;
    let stamp = |file: &File| -> Result<_> {
        let found = file.metadata()?;
        Ok((
            found.size(),
            found.mtime(),
            found.mtime_nsec(),
            found.ctime(),
            found.ctime_nsec(),
        ))
    };
    let before = stamp(&file)?;
    let blob = digest_into(&mut file, &mut io::sink())?;
    if stamp(&file)? != before || blob.size != before.0 {
        return Err(MoveError::Busy(format!(
            "{} is being written",
            path.display()
        )));
    }
    Ok(blob)
}
