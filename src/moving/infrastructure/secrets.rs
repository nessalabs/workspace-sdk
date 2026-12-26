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

/// The files in `folder`, which is in a repository, that hold a secret and
/// that git ignores, by their paths in the folder, in order.
///
/// Of what git ignores, these are the files that
/// [`Secrets::Travel`](super::super::Secrets::Travel) carries and that are
/// ignored in a copy of the repository too. Not among them:
///
/// - a secret that git does not ignore, tracked or not
/// - one that only this machine's own settings ignore (`core.excludesFile`), or
///   a `.gitignore` that is ignored itself: in a copy, `git add` would take it
/// - what is in a folder that a rule of git names, such as `node_modules`,
///   unless the folder is one for sign-ins, such as `.aws`
/// - what `.workspaceignore` names
/// - what is in another repository in this one, unless it is in a folder for
///   sign-ins
/// - a link, which is never followed either
/// - a path that is not text, a folder that git may not read, and a file that
///   is gone before it is looked at
///
/// Runs git twice and blocks. O(n log n) in the paths that git lists and those
/// in folders for sign-ins. Each `.workspaceignore` is read once.
///
/// # Errors
/// [`MoveError::Git`] when `folder` is not in a repository that git can read,
/// [`Refusal::IgnoreRules`] for a `.workspaceignore` that makes no sense,
/// [`Refusal::Layout`] for a worktree on the way to a secret whose repository
/// is gone, and [`MoveError::Disk`] when `folder` or a folder for sign-ins
/// cannot be read.
pub fn ignored_secrets(folder: &Path) -> Result<Vec<String>, MoveError> {
    let root = &fs::canonicalize(folder)?;
    let (top, ignored_there) = Git::new("git").ignored_by_its_own_rules(root)?;
    let Some(above) = rules_above(root, &top)? else {
        return Ok(Vec::new());
    };
    let own_rules: BTreeSet<&[u8]> = ignored_there
        .keys()
        .filter_map(|path| path.strip_suffix(b".gitignore"))
        .filter(|folder| folder.is_empty() || folder.ends_with(b"/"))
        .collect();
    let stays_ignored = |path: &[u8]| {
        let mut folders = (0..=path.len()).filter(|end| *end == 0 || path[end - 1] == b'/');
        !folders.any(|end| own_rules.contains(&path[..end]))
    };
    let mut named: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut whole = BTreeSet::new();
    for (path, is_folder) in &ignored_there {
        if !stays_ignored(path) {
            continue;
        }
        let (Ok(path), is_folder) = (String::from_utf8(path.clone()), *is_folder) else {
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
    let mut folders = vec![(String::new(), above, false)];
    while let Some((folder, mut rules, all)) = folders.pop() {
        rules.extend(rules_in(&root.join(&folder))?);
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

fn rules_in(folder: &Path) -> Result<Option<Gitignore>, MoveError> {
    load_ignore(folder, ".workspaceignore")
        .map_err(|error| Refusal::IgnoreRules(format!("{}: {error}", folder.display())).into())
}

/// The rules that the folders above `folder` have for it, up to `top`, or
/// `None` when one of them names it or a folder it is in.
fn rules_above(folder: &Path, top: &Path) -> Result<Option<Vec<Gitignore>>, MoveError> {
    let mut rules = Vec::new();
    let mut at = top.to_owned();
    for part in folder.strip_prefix(top).unwrap_or(Path::new("")) {
        rules.extend(rules_in(&at)?);
        at.push(part);
        if ignored(&rules, &at, true) {
            return Ok(None);
        }
    }
    Ok(Some(rules))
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
