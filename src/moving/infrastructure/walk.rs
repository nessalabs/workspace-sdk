//! What a folder holds: taking its checkpoint, and comparing it with one.
use super::{
    disk::{digest_file, present, Disk},
    git::{Git, Staying},
    layout::{is_linked_worktree, own_git_stays, stamp, stays_in_place},
};
use crate::{
    checkpoint::{ignored, load_ignore},
    moving::{
        domain::{control_name, git_name, holds_secrets, rebuilt_name, secret_path, MAX_PATH},
        Checkpoint, Entry, Head, LeftBehind, MoveError, Refusal, Repository, Secrets, Why,
        MAX_ENTRIES,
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

/// What one look at a folder found.
pub(crate) struct Seen {
    pub entries: BTreeMap<String, Entry>,
    pub left_behind: Vec<LeftBehind>,
    /// The folders that are repositories.
    pub repositories: BTreeSet<String>,
}

/// What one repository says about the files in it.
struct Known {
    at: String,
    ignored: Staying,
    committed: BTreeMap<Vec<u8>, String>,
}
impl Known {
    fn inside<'a>(&self, path: &'a str) -> &'a [u8] {
        if self.at.is_empty() {
            path.as_bytes()
        } else {
            &path.as_bytes()[self.at.len() + 1..]
        }
    }
    /// The folders in `folder` that git ignores as a whole. No work can have
    /// left from one whose name is not text.
    fn whole_in<'a>(&'a self, folder: &'a str) -> impl Iterator<Item = LeftBehind> + 'a {
        let names = self.ignored.whole_in(self.inside(folder));
        names
            .filter_map(|name| str::from_utf8(name).ok())
            .map(|name| LeftBehind {
                path: joined(&self.at, name),
                why: Why::Ignored,
            })
    }
    fn commits_in(&self, path: &str) -> bool {
        let mut folder = self.inside(path).to_vec();
        folder.push(b'/');
        self.committed
            .range(folder.clone()..)
            .next()
            .is_some_and(|(name, _)| name.starts_with(&folder))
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
/// Read every file under `root`, but the SDK's own folder there.
///
/// O(n log n) in the number of names, and reads every byte that travels.
pub(crate) fn walk(git: &Git, root: &Path, secrets: Secrets) -> Result<Seen> {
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
                ignored: git.staying(&at, &folder, secrets)?,
                committed: git.committed(&at)?,
            }));
            rules.git.clear();
        }
        let load = |name| {
            load_ignore(&at, name).map_err(|error| {
                Refusal::IgnoreRules(format!("{}: {error}", joined(&folder, name)))
            })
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
            if let Some(why) = stays(git, &rules, root, secrets, &path, &child)? {
                if let Some(known) = rules.repository.as_deref() {
                    if why == Why::IgnoredInside {
                        seen.left_behind.extend(known.whole_in(&path));
                    }
                }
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

fn stays(
    git: &Git,
    rules: &Rules,
    root: &Path,
    secrets: Secrets,
    path: &str,
    child: &DirEntry,
) -> Result<Option<Why>> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let kind = child.file_type()?;
    if control_name(name) {
        return Ok(Some(Why::Control));
    }
    let full = root.join(path);
    let repository = rules.repository.as_deref();
    let travels = secrets == Secrets::Travel && holds_secrets(path, kind.is_dir());
    let why = repository.and_then(|known| known.ignored.why(known.inside(path)));
    if why.is_some() {
        return Ok(why);
    }
    if !travels && ignored(&rules.git, &full, kind.is_dir()) {
        return Ok(Some(Why::Ignored));
    }
    if ignored(&rules.workspace, &full, kind.is_dir()) {
        return Ok(Some(Why::WorkspaceIgnore));
    }
    if secrets == Secrets::Stay && secret_path(path) {
        // Its bytes have to be the committed ones. What git says about it can
        // be told to leave changes out, and filters can hide them.
        let committed = match repository {
            None => false,
            Some(known) if kind.is_dir() => known.commits_in(path),
            Some(known) => match known.committed.get(known.inside(path)) {
                Some(object) if kind.is_file() => {
                    git.object_of(&root.join(&known.at), &full)? == *object
                }
                _ => false,
            },
        };
        if !committed {
            return Ok(Some(Why::Secret));
        }
    }
    if kind.is_dir() && is_linked_worktree(root, path)? {
        return Ok(Some(Why::Worktree));
    }
    let rebuilt = kind.is_dir() && repository.is_none() && rebuilt_name(name);
    Ok(rebuilt.then_some(Why::Rebuilt))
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
/// `keep`. Also answers whether the folder's own repository stays where it is
/// when something arrives.
pub(crate) fn capture(
    git: &Git,
    root: &Path,
    secrets: Secrets,
    keep: &Path,
    disk: &Disk,
) -> Result<(Checkpoint, bool)> {
    let seen = walk(git, root, secrets)?;
    let git_stays = own_git_stays(git, root, &seen.repositories)?;
    let mut left_behind = seen.left_behind;
    let mut repositories = Vec::new();
    for path in seen.repositories {
        let read = git.read(&root.join(&path), &path, keep, disk)?;
        left_behind.extend(read.left_behind);
        repositories.push(read.repository);
    }
    left_behind.dedup();
    let checkpoint = Checkpoint {
        entries: seen.entries.into_values().collect(),
        repositories,
        left_behind,
        secrets,
    };
    Ok((checkpoint, git_stays))
}

/// What of a repository has to be as the checkpoint says.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compare {
    /// What is checked out, staged and under way. The rest is compared name by
    /// name where it is changed: fetching is allowed anywhere, and other
    /// worktrees share the branches.
    CheckedOut,
    /// Also every other branch, tag and stash, unless other worktrees share
    /// them. Branches of remotes are not work.
    Everything,
    /// The same, for what is about to be replaced. A repository that stays where
    /// it is may have got branches and stashes from the move itself.
    Replaced,
}

/// The first difference between `root` and `expected`, if any. `look` is an
/// empty folder to work in. What is in `locals` may be there as well.
pub(crate) fn difference(
    git: &Git,
    root: &Path,
    expected: &Checkpoint,
    locals: &BTreeSet<String>,
    compare: Compare,
    look: &Path,
    disk: &Disk,
) -> Result<Option<String>> {
    let seen = walk(git, root, expected.secrets)?;
    if let Some(found) = differing_entry(root, &seen, expected, locals)? {
        return Ok(Some(found));
    }
    for repository in &expected.repositories {
        let at = root.join(&repository.path);
        if !Git::is_repository(&at)? {
            return Ok(Some(joined(&repository.path, ".git")));
        }
        let now = git.read(&at, &repository.path, look, disk)?.repository;
        let everything = match compare {
            Compare::CheckedOut => false,
            Compare::Everything => !git.is_shared(&at)?,
            Compare::Replaced => !(repository.path.is_empty() && stays_in_place(git, root)?),
        };
        if let Some(what) = differing_repository(&now, repository, everything) {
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
fn differing_repository(
    now: &Repository,
    expected: &Repository,
    everything: bool,
) -> Option<&'static str> {
    let own = |repository: &Repository| {
        let refs = repository.refs.iter();
        refs.filter(|(name, _)| !name.starts_with("refs/remotes/"))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<BTreeMap<_, _>>()
    };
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
    } else if everything && now.stashes != expected.stashes {
        Some("stashes")
    } else if everything && own(now) != own(expected) {
        Some("branches and tags")
    } else {
        None
    }
}
/// Whether something in `root`, where `expected` was being put in place, is
/// someone else's. What is missing does not count, and what cannot be told is
/// taken for someone's. No rule about what to ignore is asked: every name
/// counts. `made` has the stamp of each `.git` that came with it, by the path
/// of its repository, and `git_stays` says whether the folder's own was never
/// moved.
pub(crate) fn has_strays(
    root: &Path,
    expected: &Checkpoint,
    made: &BTreeMap<String, String>,
    git_stays: bool,
) -> bool {
    let find = || -> Result<bool> {
        let wanted: BTreeMap<_, _> = expected.entries.iter().map(|e| (e.path(), e)).collect();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            for child in fs::read_dir(root.join(&folder))? {
                let child = child?;
                let Ok(name) = child.file_name().into_string() else {
                    return Ok(true);
                };
                if folder.is_empty() && name == super::control::CONTROL {
                    continue;
                }
                if name == ".git"
                    && ((folder.is_empty() && git_stays) || made.contains_key(&folder))
                {
                    continue;
                }
                let path = joined(&folder, &name);
                match wanted.get(path.as_str()) {
                    Some(entry) if is_there(root, entry)? => {}
                    _ => return Ok(true),
                }
                if child.file_type()?.is_dir() {
                    folders.push(path);
                }
            }
        }
        for (path, was) in made {
            let own = root.join(path).join(".git");
            if present(&own)?.is_some() && stamp(&own)? != *was {
                return Ok(true);
            }
        }
        Ok(false)
    };
    find().unwrap_or(true)
}
