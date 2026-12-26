//! The secrets of a project that git does not carry.
use super::git::Git;
use crate::{
    checkpoint::{ignored, load_ignore},
    moving::{
        domain::{git_name, holds_secrets, MAX_PATH},
        MoveError, Refusal,
    },
};
use std::{fs, path::Path};

/// The files in the repository at `root` that hold a secret and that git
/// ignores, by their paths there, in order.
///
/// These are what a new worktree or a clone lacks, and what
/// [`Secrets::Travel`](super::super::Secrets::Travel) carries although git
/// ignores it. What `.workspaceignore` names is not among them, nor is what is
/// in a folder that a rule of git names, such as `node_modules`, unless the
/// folder is one for sign-ins, such as `.aws`. Only files are named. A link is
/// not, and is never followed. A path that is not text is passed over.
///
/// `root` is the repository's own top folder. Any other answers
/// [`MoveError::Git`].
///
/// Runs git once and blocks. O(n) in the paths that git lists and those in
/// folders for sign-ins.
///
/// # Errors
/// [`MoveError::Git`] when git cannot read the repository,
/// [`Refusal::IgnoreRules`] for a `.workspaceignore` that makes no sense, and
/// [`MoveError::Io`] when a folder cannot be read.
pub fn ignored_secrets(root: &Path) -> Result<Vec<String>, MoveError> {
    let mut found = Vec::new();
    let mut open: Vec<(String, bool)> = Git::new("git")
        .ignored(root)?
        .into_iter()
        .filter_map(|(name, is_folder)| Some((String::from_utf8(name).ok()?, is_folder)))
        .filter(|(path, is_folder)| holds_secrets(path, *is_folder))
        .collect();
    while let Some((path, is_folder)) = open.pop() {
        if path.len() > MAX_PATH || says_no(root, &path, is_folder)? {
            continue;
        }
        if !is_folder {
            if fs::symlink_metadata(root.join(&path))?.is_file() {
                found.push(path);
            }
            continue;
        }
        for child in fs::read_dir(root.join(&path))? {
            let child = child?;
            let Ok(name) = child.file_name().into_string() else {
                continue;
            };
            if !git_name(&name) {
                open.push((format!("{path}/{name}"), child.file_type()?.is_dir()));
            }
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

/// Whether a `.workspaceignore` on the way to `path` names it.
fn says_no(root: &Path, path: &str, is_folder: bool) -> Result<bool, MoveError> {
    let mut rules = Vec::new();
    let ends = path.match_indices('/').map(|(end, _)| end);
    for folder in std::iter::once("").chain(ends.map(|end| &path[..end])) {
        rules.extend(
            load_ignore(&root.join(folder), ".workspaceignore")
                .map_err(|error| Refusal::IgnoreRules(format!("{folder}: {error}")))?,
        );
    }
    Ok(ignored(&rules, &root.join(path), is_folder))
}
