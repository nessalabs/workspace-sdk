//! The secrets of a project that git ignores.
use super::{git::Git, layout::is_linked_worktree, walk::joined};
use crate::{
    checkpoint::{ignored, load_ignore},
    moving::{
        domain::{control_name, git_name, holds_secrets, MAX_PATH},
        MoveError, Refusal,
    },
};
use ::ignore::gitignore::Gitignore;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, FileType},
    io::{self, ErrorKind},
    path::Path,
};

/// The files in the repository at `root` that hold a secret and that git
/// ignores, by their paths there, in order.
///
/// Of what git ignores, these are the files that
/// [`Secrets::Travel`](super::super::Secrets::Travel) carries. Not among them:
///
/// - a secret that git does not ignore, tracked or not
/// - what is in a folder that a rule of git names, such as `node_modules`,
///   unless the folder is one for sign-ins, such as `.aws`
/// - what `.workspaceignore` names
/// - what is in another repository in this one, unless it is in a folder for
///   sign-ins
/// - a link, which is never followed either
/// - a path that is not text, a folder that git may not read, and a file that
///   is gone before it is looked at
///
/// Runs git once and blocks. O(n log n) in the paths that git lists and those
/// in folders for sign-ins. Each `.workspaceignore` is read once.
///
/// # Errors
/// [`MoveError::Git`] when `root` is not the top folder of a repository that
/// git can read, [`Refusal::IgnoreRules`] for a `.workspaceignore` that makes
/// no sense, [`Refusal::Layout`] for a worktree on the way to a secret whose
/// repository is gone, and [`MoveError::Disk`] when `root` or a folder for
/// sign-ins cannot be read.
pub fn ignored_secrets(root: &Path) -> Result<Vec<String>, MoveError> {
    let root = &fs::canonicalize(root)?;
    if !Git::is_repository(root)? {
        let why = format!("{} is not the top folder of a repository", root.display());
        return Err(MoveError::Git(why));
    }
    let mut named: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut whole = BTreeSet::new();
    for (path, is_folder) in Git::new("git").ignored(root)? {
        let Ok(path) = String::from_utf8(path) else {
            continue;
        };
        if !holds_secrets(&path, is_folder) {
            continue;
        }
        if is_folder {
            whole.insert(path.clone());
        }
        let mut child = path.as_str();
        while !child.is_empty() {
            let (folder, name) = child.rsplit_once('/').unwrap_or(("", child));
            let known = named.entry(folder.to_owned()).or_default();
            if !known.insert(name.to_owned()) {
                break;
            }
            child = folder;
        }
    }
    let mut found = Vec::new();
    let mut folders = vec![(String::new(), Vec::<Gitignore>::new(), false)];
    while let Some((folder, mut rules, all)) = folders.pop() {
        let own = load_ignore(&root.join(&folder), ".workspaceignore");
        rules.extend(own.map_err(|error| Refusal::IgnoreRules(format!("{folder}: {error}")))?);
        let names = match all {
            true => names_in(&root.join(&folder))?,
            false => named.remove(&folder).unwrap_or_default(),
        };
        for name in names {
            let path = joined(&folder, &name);
            let full = root.join(&path);
            let Some(kind) = kind_of(&full)? else {
                continue;
            };
            if control_name(&name)
                || git_name(&name)
                || path.len() > MAX_PATH
                || ignored(&rules, &full, kind.is_dir())
            {
                continue;
            }
            if kind.is_file() {
                found.push(path);
            } else if kind.is_dir() && !is_linked_worktree(root, &path)? {
                let all = all || whole.contains(&path);
                folders.push((path, rules.clone(), all));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// What is at `path`, or `None` when it is gone.
fn kind_of(path: &Path) -> io::Result<Option<FileType>> {
    match fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found.file_type())),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn names_in(folder: &Path) -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    let children = match fs::read_dir(folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(names),
        children => children?,
    };
    for child in children {
        names.extend(child?.file_name().into_string().ok());
    }
    Ok(names)
}
