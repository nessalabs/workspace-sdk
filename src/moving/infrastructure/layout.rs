//! How the repositories in a folder may be kept on the disk. This is the one
//! place that decides it, for both ends and before anything changes: what is
//! not known to come back whole is refused.
//!
//! A repository is either whole in its own `.git`, or a submodule whole in the
//! `.git` of a repository around it. Such a `.git` is copied, and the copy
//! takes its place. Only the folder's own repository may be shared with other
//! worktrees, or be kept elsewhere. Then it stays where it is.
use super::{
    disk::{present, read_small, Disk},
    git::Git,
};
use crate::moving::{MoveError, Refusal};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, MoveError>;

fn refused(path: &str, why: &str) -> MoveError {
    let name = if path.is_empty() { "." } else { path };
    Refusal::Layout(format!("{name}: {why}")).into()
}

/// Whether the folder's own repository stays where it is. `repositories` are
/// all in the folder, by path.
///
/// # Errors
/// [`Refusal::Layout`] for one that is kept in any other way.
pub(crate) fn own_git_stays(
    git: &Git,
    root: &Path,
    repositories: &BTreeSet<String>,
) -> Result<bool> {
    let mut stays = false;
    for path in repositories {
        let at = root.join(path);
        let own = at.join(".git");
        if present(&own)?.is_some_and(|found| found.is_dir()) {
            if has_links(&own)? {
                return Err(refused(path, "a link in its .git"));
            }
            let borrowed = read_small(&own.join("objects/info/alternates"))?.unwrap_or_default();
            let relative = |line: &[u8]| !line.is_empty() && !line.starts_with(b"/");
            if borrowed.split(|byte| *byte == b'\n').any(relative) {
                return Err(refused(path, "it borrows objects by a relative path"));
            }
        } else if path.is_empty() {
            stays = true;
            continue;
        } else {
            let outer = outer(root, path, repositories)?;
            if stays && outer.is_empty() {
                return Err(refused(path, "a submodule of a repository with worktrees"));
            }
        }
        if git.is_shared(&at)? {
            if !path.is_empty() {
                return Err(refused(path, "it has other worktrees"));
            }
            stays = true;
        }
    }
    Ok(stays)
}

/// The repository around the submodule at `path` whose `.git` holds it.
fn outer(root: &Path, path: &str, repositories: &BTreeSet<String>) -> Result<String> {
    let elsewhere = || refused(path, "it is not kept in the repository around it");
    let at = root.join(path);
    let written = pointer(&at)?.ok_or_else(elsewhere)?;
    let kept = fs::canonicalize(at.join(&written)).map_err(|_| elsewhere())?;
    let around = |outer: &&String| {
        let inside = path.strip_prefix(outer.as_str());
        let is_around = outer.is_empty() || inside.is_some_and(|rest| rest.starts_with('/'));
        let modules = root.join(outer).join(".git/modules");
        is_around && fs::canonicalize(modules).is_ok_and(|modules| kept.starts_with(modules))
    };
    let outer = repositories.iter().find(around).ok_or_else(elsewhere)?;
    if written.is_absolute() {
        return Err(refused(path, "it names its repository by a full path"));
    }
    Ok(outer.clone())
}
/// The repository around `path` that has to arrive with it, if any.
pub(crate) fn needs(
    root: &Path,
    path: &str,
    repositories: &BTreeSet<String>,
) -> Result<Option<String>> {
    let own = root.join(path).join(".git");
    if path.is_empty() || present(&own)?.is_none_or(|found| found.is_dir()) {
        return Ok(None);
    }
    outer(root, path, repositories).map(Some)
}
/// Where the file `.git` at `at` says the repository is.
fn pointer(at: &Path) -> Result<Option<PathBuf>> {
    let file = at.join(".git");
    if present(&file)?.is_none_or(|found| !found.is_file()) {
        return Ok(None);
    }
    let written = read_small(&file)?.unwrap_or_default();
    Ok(written
        .strip_prefix(b"gitdir: ")
        .and_then(|path| std::str::from_utf8(path).ok())
        .map(|path| PathBuf::from(path.trim_end_matches(['\n', '\r']))))
}
/// Whether the folder at `at` is a worktree of a repository that is kept
/// somewhere else. It is another piece of work, with a branch of its own.
pub(crate) fn is_linked_worktree(at: &Path) -> Result<bool> {
    match pointer(at)? {
        Some(own) => Ok(present(&at.join(own).join("commondir"))?.is_some()),
        None => Ok(false),
    }
}
/// Hooks are the person's own programs, and may be links.
fn has_links(folder: &Path) -> Result<bool> {
    let mut waiting = vec![folder.to_owned()];
    while let Some(folder) = waiting.pop() {
        for child in fs::read_dir(&folder)? {
            let child = child?;
            let kind = child.file_type()?;
            if kind.is_symlink() {
                return Ok(true);
            }
            if kind.is_dir() && child.file_name() != "hooks" {
                waiting.push(child.path());
            }
        }
    }
    Ok(false)
}

/// Every file in a `.git`, with what changes when it is written.
type Inventory = BTreeMap<PathBuf, (u64, u64, i64, i64)>;

/// A copy of a `.git`, and what the original was when it was made.
pub(crate) struct Copied {
    from: PathBuf,
    was: Inventory,
}
impl Copied {
    /// Copy what is at `from`, the `.git` of a repository, to `to`.
    ///
    /// # Errors
    /// [`MoveError::Busy`] when git works in it.
    pub fn new(from: &Path, to: &Path, disk: &Disk) -> Result<Self> {
        let was = inventory(from)?;
        copy(from, to, disk)?;
        let copied = Self {
            from: from.to_owned(),
            was,
        };
        copied.still_the_same()?;
        Ok(copied)
    }
    /// Make sure that nobody changed the original since: not a setting, a hook
    /// or a branch, and that git did not clean it up or add a worktree.
    pub fn still_the_same(&self) -> Result<()> {
        let now = inventory(&self.from)?;
        let known = |path: &&PathBuf| now.get(*path) == self.was.get(*path);
        match now.keys().chain(self.was.keys()).find(|path| !known(path)) {
            None => Ok(()),
            Some(path) => Err(MoveError::Busy(format!("{} changed", path.display()))),
        }
    }
}
fn inventory(root: &Path) -> Result<Inventory> {
    let mut found = Inventory::new();
    let mut waiting = vec![root.to_owned()];
    while let Some(path) = waiting.pop() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        // git's own watcher writes here at any time.
        let is_watcher = name.starts_with("fsmonitor--daemon");
        // Named by its contents. git gives it a new time when it reads it.
        let is_shared_index = name.starts_with("sharedindex.");
        let Some(what) = present(&path)?.filter(|_| !is_watcher) else {
            continue;
        };
        if what.is_dir() {
            for child in fs::read_dir(&path)? {
                waiting.push(child?.path());
            }
        }
        let stamp = if what.is_dir() {
            (0, what.ino(), 0, 0)
        } else if is_shared_index {
            (what.size(), what.ino(), 0, 0)
        } else {
            (what.size(), what.ino(), what.mtime(), what.mtime_nsec())
        };
        found.insert(path, stamp);
    }
    Ok(found)
}

/// What a folder in a `.git` is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// It is a repository's own folder, or has some of submodules in it.
    Repository,
    /// git's `objects`.
    Objects,
    /// What Git LFS keeps.
    Lfs,
    /// It holds nothing but files that are written once and never changed.
    WrittenOnce,
    /// A person's own programs.
    Hooks,
    /// Anything else.
    Other,
}
fn part(folder: Part, is_repository: bool, name: &OsStr) -> Part {
    let name = name.to_str().unwrap_or_default();
    match folder {
        Part::Repository if !is_repository => Part::Repository,
        Part::Repository => match name {
            "modules" => Part::Repository,
            "objects" => Part::Objects,
            "lfs" => Part::Lfs,
            "hooks" => Part::Hooks,
            _ => Part::Other,
        },
        Part::Objects if name == "pack" || name.len() == 2 => Part::WrittenOnce,
        Part::Lfs if name == "objects" => Part::WrittenOnce,
        Part::Objects | Part::Lfs => Part::Other,
        same => same,
    }
}
/// Copy a `.git`. The copy shares the files of commits with the original: git
/// writes each once. Everything else is a file of its own.
fn copy(from: &Path, to: &Path, disk: &Disk) -> Result<()> {
    let mut waiting = vec![(from.to_owned(), to.to_owned(), Part::Repository)];
    while let Some((from, to, own)) = waiting.pop() {
        disk.step("git copy")?;
        let busy = || MoveError::Busy(format!("git works on {}", from.display()));
        let found = present(&from)?.ok_or_else(busy)?;
        if found.is_dir() {
            fs::create_dir(&to)?;
            fs::set_permissions(&to, found.permissions())?;
            let is_repository = present(&from.join("HEAD"))?.is_some();
            for child in fs::read_dir(&from)? {
                let name = child?.file_name();
                let part = part(own, is_repository, &name);
                waiting.push((from.join(&name), to.join(&name), part));
            }
        } else if found.is_symlink() {
            // Only in hooks.
            std::os::unix::fs::symlink(fs::read_link(&from)?, &to)?;
        } else if found.is_file() {
            if own != Part::Hooks && from.extension() == Some(OsStr::new("lock")) {
                return Err(busy());
            }
            let shared = own == Part::WrittenOnce && fs::hard_link(&from, &to).is_ok();
            if !shared {
                fs::copy(&from, &to)?;
            }
        }
    }
    Ok(())
}
