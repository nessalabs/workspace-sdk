//! What a folder holds: taking its checkpoint, and comparing it with one.
use super::{
    disk::{digest_file, present, Disk},
    git::{Git, Settings},
};
use crate::{
    checkpoint::{ignored, load_ignore},
    moving::{
        domain::{control_name, git_name, rebuilt_name, secret_path},
        Checkpoint, Entry, Head, LeftBehind, MoveError, Refusal, Repository, Why, MAX_ENTRIES,
    },
};
use ::ignore::gitignore::Gitignore;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirEntry},
    os::unix::fs::PermissionsExt,
    path::Path,
    rc::Rc,
};

type Result<T> = std::result::Result<T, MoveError>;
const MAX_PATH: usize = 4096;

/// What one look at a folder found.
pub(crate) struct Seen {
    pub entries: BTreeMap<String, Entry>,
    pub left_behind: Vec<LeftBehind>,
    /// The folders that are repositories.
    pub repositories: BTreeSet<String>,
}

/// A checkpoint, and what of it only this machine may know.
pub(crate) struct Captured {
    pub checkpoint: Checkpoint,
    pub raw_settings: BTreeMap<String, Settings>,
}

/// What one repository says about the files in it.
struct Known {
    at: String,
    ignored: BTreeSet<Vec<u8>>,
    committed: BTreeSet<Vec<u8>>,
}
impl Known {
    fn inside<'a>(&self, path: &'a str) -> &'a [u8] {
        if self.at.is_empty() {
            path.as_bytes()
        } else {
            &path.as_bytes()[self.at.len() + 1..]
        }
    }
    fn commits_in(&self, path: &str) -> bool {
        let mut folder = self.inside(path).to_vec();
        folder.push(b'/');
        self.committed
            .range(folder.clone()..)
            .next()
            .is_some_and(|name| name.starts_with(&folder))
    }
}

/// The rules that hold in one folder.
#[derive(Clone, Default)]
struct Rules {
    repository: Option<Rc<Known>>,
    workspace: Vec<Gitignore>,
    /// `.gitignore`s, read here only where no repository does it.
    git: Vec<Gitignore>,
}

pub(crate) fn joined(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}
/// Whether `path` is `folder` or in it.
pub(crate) fn within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| folder.is_empty() || rest.is_empty() || rest.starts_with('/'))
}

/// Read every file under `root`, but the SDK's own folder there.
///
/// O(n log n) in the number of names, and reads every byte that travels.
pub(crate) fn walk(git: &Git, root: &Path) -> Result<Seen> {
    let mut seen = Seen {
        entries: BTreeMap::new(),
        left_behind: Vec::new(),
        repositories: BTreeSet::new(),
    };
    let mut folders = vec![(String::new(), Rules::default())];
    while let Some((folder, mut rules)) = folders.pop() {
        let at = root.join(&folder);
        if Git::is_repository(&at)? {
            seen.repositories.insert(folder.clone());
            rules.repository = Some(Rc::new(Known {
                at: folder.clone(),
                ignored: git.ignored(&at)?,
                committed: git.committed_as_is(&at)?,
            }));
            rules.git.clear();
        }
        let load = |name| {
            load_ignore(&at, name).map_err(|error| MoveError::InvalidInput(error.to_string()))
        };
        rules.workspace.extend(load(".workspaceignore")?);
        if rules.repository.is_none() {
            rules.git.extend(load(".gitignore")?);
        }
        for child in fs::read_dir(&at)? {
            let child = child?;
            let name = child
                .file_name()
                .into_string()
                .map_err(|name| Refusal::Name(name.to_string_lossy().into_owned()))?;
            if name == ".git" || (folder.is_empty() && name == super::control::CONTROL) {
                continue;
            }
            let path = joined(&folder, &name);
            if git_name(&name) || path.len() > MAX_PATH {
                return Err(Refusal::Name(path).into());
            }
            let is_folder = child.file_type()?.is_dir();
            if let Some(why) = stays(&rules, root, &path, &name, is_folder) {
                seen.left_behind.push(LeftBehind { path, why });
            } else {
                match entry(&child, &path)? {
                    Some(entry) => {
                        seen.entries.insert(path.clone(), entry);
                    }
                    None => seen.left_behind.push(LeftBehind {
                        path: path.clone(),
                        why: Why::Special,
                    }),
                }
                if is_folder {
                    folders.push((path, rules.clone()));
                }
            }
            if seen.entries.len() > MAX_ENTRIES || seen.left_behind.len() > MAX_ENTRIES {
                return Err(Refusal::TooMany.into());
            }
        }
    }
    seen.left_behind.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(seen)
}

fn stays(rules: &Rules, root: &Path, path: &str, name: &str, is_folder: bool) -> Option<Why> {
    if control_name(name) {
        return Some(Why::Control);
    }
    let full = root.join(path);
    let repository = rules.repository.as_deref();
    if repository.is_some_and(|known| known.ignored.contains(known.inside(path)))
        || ignored(&rules.git, &full, is_folder)
    {
        return Some(Why::Ignored);
    }
    if ignored(&rules.workspace, &full, is_folder) {
        return Some(Why::WorkspaceIgnore);
    }
    let committed = repository.is_some_and(|known| {
        if is_folder {
            known.commits_in(path)
        } else {
            known.committed.contains(known.inside(path))
        }
    });
    if !committed && secret_path(path) {
        return Some(Why::Secret);
    }
    (is_folder && repository.is_none() && rebuilt_name(name)).then_some(Why::Rebuilt)
}

/// What `child` is now, or `None` for a socket and its like.
fn entry(child: &DirEntry, path: &str) -> Result<Option<Entry>> {
    let kind = child.file_type()?;
    let mode = child.metadata()?.permissions().mode() & 0o777;
    let path = path.to_owned();
    Ok(Some(if kind.is_dir() {
        Entry::Folder { path, mode }
    } else if kind.is_file() {
        Entry::File {
            blob: digest_file(&child.path())?,
            path,
            mode,
        }
    } else if kind.is_symlink() {
        Entry::Link {
            target: fs::read_link(child.path())?
                .into_os_string()
                .into_string()
                .map_err(|_| Refusal::Name(path.clone()))?,
            path,
        }
    } else {
        return Ok(None);
    }))
}

/// Take the checkpoint of `root`. Git's own files that travel are kept in
/// `keep`.
pub(crate) fn capture(git: &Git, root: &Path, keep: &Path, disk: &Disk) -> Result<Captured> {
    let seen = walk(git, root)?;
    let mut left_behind = seen.left_behind;
    let mut repositories = Vec::new();
    let mut raw_settings = BTreeMap::new();
    for path in seen.repositories {
        let read = git.read(&root.join(&path), &path, keep, disk)?;
        left_behind.extend(read.left_behind);
        repositories.push(read.repository);
        raw_settings.insert(path, read.raw_settings);
    }
    Ok(Captured {
        checkpoint: Checkpoint {
            entries: seen.entries.into_values().collect(),
            repositories,
            left_behind,
        },
        raw_settings,
    })
}

/// The first difference between `root` and `expected`, if any. `look` is an
/// empty folder to work in. What is in `locals` may be there as well.
///
/// Branches and settings other worktrees may have changed are not compared:
/// they are no part of this folder's work.
pub(crate) fn difference(
    git: &Git,
    root: &Path,
    expected: &Checkpoint,
    locals: &BTreeSet<String>,
    look: &Path,
    disk: &Disk,
) -> Result<Option<String>> {
    let seen = walk(git, root)?;
    if let Some(found) = differing_entry(root, &seen, expected, locals)? {
        return Ok(Some(found));
    }
    for repository in &expected.repositories {
        let at = root.join(&repository.path);
        if !Git::is_repository(&at)? {
            return Ok(Some(joined(&repository.path, ".git")));
        }
        let now = git.read(&at, &repository.path, look, disk)?.repository;
        if let Some(what) = differing_repository(&now, repository) {
            return Ok(Some(format!(
                "{} ({what})",
                joined(&repository.path, ".git")
            )));
        }
    }
    Ok(None)
}
fn differing_entry(
    root: &Path,
    seen: &Seen,
    expected: &Checkpoint,
    locals: &BTreeSet<String>,
) -> Result<Option<String>> {
    let mut names = BTreeSet::new();
    for entry in &expected.entries {
        names.insert(entry.path());
        let same = match seen.entries.get(entry.path()) {
            Some(found) => found == entry,
            // This machine's own rules can say that it stays.
            None => is_there(root, entry)?,
        };
        if !same {
            return Ok(Some(entry.path().to_owned()));
        }
    }
    let local = |path: &str| {
        path.match_indices('/')
            .map(|(end, _)| &path[..end])
            .chain([path])
            .any(|folder| locals.contains(folder))
    };
    let extra = seen
        .entries
        .keys()
        .find(|path| !names.contains(path.as_str()) && !local(path));
    if let Some(extra) = extra {
        return Ok(Some(extra.clone()));
    }
    Ok(seen
        .repositories
        .iter()
        .find(|path| expected.repository(path).is_none() && !local(path))
        .map(|path| joined(path, ".git")))
}
fn is_there(root: &Path, expected: &Entry) -> Result<bool> {
    let at = root.join(expected.path());
    let Some(found) = present(&at)? else {
        return Ok(false);
    };
    let bits = found.permissions().mode() & 0o777;
    Ok(match expected {
        Entry::Folder { mode, .. } => found.is_dir() && bits == *mode,
        Entry::File { mode, blob, .. } => {
            found.is_file() && bits == *mode && digest_file(&at)? == *blob
        }
        Entry::Link { target, .. } => {
            found.is_symlink() && fs::read_link(&at)?.as_os_str() == target.as_str()
        }
    })
}
fn differing_repository(now: &Repository, expected: &Repository) -> Option<&'static str> {
    let branch = |repository: &Repository| match &repository.head {
        Head::Branch(name) => repository.refs.get(name).cloned(),
        Head::Commit(_) => None,
    };
    let staged = |repository: &Repository| repository.index.as_ref().map(|i| i.listing.clone());
    if now.format != expected.format {
        Some("object format")
    } else if now.head != expected.head || branch(now) != branch(expected) {
        Some("what is checked out")
    } else if staged(now) != staged(expected) {
        Some("what is staged")
    } else if now.state != expected.state {
        Some("what is under way")
    } else if now.stashes != expected.stashes {
        Some("stashes")
    } else {
        None
    }
}
/// Whether something in `root` is not what `expected` says. What is missing
/// does not count.
pub(crate) fn has_strays(git: &Git, root: &Path, expected: &Checkpoint) -> Result<bool> {
    let wanted: BTreeMap<_, _> = expected.entries.iter().map(|e| (e.path(), e)).collect();
    let seen = walk(git, root)?;
    let differs = seen
        .entries
        .iter()
        .any(|(path, found)| wanted.get(path.as_str()) != Some(&found));
    Ok(differs
        || seen.left_behind.iter().any(|left| {
            let next = wanted.range(left.path.as_str()..).next();
            !next.is_some_and(|(path, _)| within(path, &left.path))
        }))
}
