//! What a checkpoint is: everything that travels, named by its contents.
use super::{
    names::{control_name, git_name, travelling_state},
    MoveError, Refusal,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// The most files, folders and links one checkpoint holds.
pub const MAX_ENTRIES: usize = 250_000;
/// The most bytes one batch of pieces holds.
pub const MAX_BATCH: usize = 4 * 1024 * 1024;
/// The longest path, in bytes.
pub(crate) const MAX_PATH: usize = 4096;
/// The longest name in a path, in bytes.
const MAX_NAME: usize = 255;
/// The largest file: sizes of as many as fit in a checkpoint can be added.
const MAX_SIZE: u64 = 1 << 44;
/// Repositories nested in one folder.
const MAX_REPOSITORIES: usize = 1024;

/// One thing in the folder, by its path with `/` between names. Its times,
/// owner, access lists and extended attributes are not carried, and a file
/// with several hard links becomes several files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Entry {
    /// A folder, also an empty one.
    Folder {
        /// Where it is.
        path: String,
        /// Its permission bits.
        mode: u32,
    },
    /// A file.
    File {
        /// Where it is.
        path: String,
        /// Its permission bits.
        mode: u32,
        /// Its contents.
        blob: Blob,
    },
    /// A symbolic link. Its target is kept as text and never followed, so it
    /// may name something that does not exist on the other machine.
    Link {
        /// Where it is.
        path: String,
        /// What it says.
        target: String,
    },
}
impl Entry {
    /// Where it is.
    pub fn path(&self) -> &str {
        match self {
            Self::Folder { path, .. } | Self::File { path, .. } | Self::Link { path, .. } => path,
        }
    }
}

/// Bytes, named by what they are.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blob {
    /// The SHA-256 of all of them, in lowercase hexadecimal.
    pub sha256: String,
    /// How many there are.
    pub size: u64,
}

/// What a repository has checked out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Head {
    /// A branch, by its full name. It may have no commit yet.
    Branch(String),
    /// A commit, on no branch.
    Commit(String),
}

/// What is staged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    /// The SHA-256 of the list of what is staged. The file itself also holds
    /// times that differ on every machine, so it does not name the index.
    pub listing: String,
    /// git's own file.
    pub file: Blob,
}

/// A file git keeps while a merge, rebase, pick or bisect is under way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateFile {
    /// Its path in the repository's own folder.
    pub path: String,
    /// Its contents.
    pub blob: Blob,
}

/// One repository in the folder, as git sees it. Its commits travel as git
/// objects, only those the destination does not have.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    /// Where its files are, or nothing for the folder itself.
    pub path: String,
    /// How it names objects: `sha1` or `sha256`.
    pub format: String,
    /// What is checked out.
    pub head: Head,
    /// Every branch, tag and other ref, and the object it names, or `ref: `
    /// and the ref it follows. The stash is not among them.
    pub refs: BTreeMap<String, String>,
    /// The stashes, newest first: the commit and its message.
    pub stashes: Vec<(String, String)>,
    /// What is staged, if anything ever was.
    pub index: Option<Index>,
    /// What is under way.
    pub state: Vec<StateFile>,
    /// The settings that travel, by git's name for them.
    pub settings: BTreeMap<String, Vec<String>>,
    /// Objects that only the files above name.
    pub named_objects: Vec<String>,
    /// Which commits have no parents here because the history was cut short.
    pub shallow: Option<Blob>,
}

/// Why something stayed on its machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Why {
    /// git ignores it.
    Ignored,
    /// A folder in which git ignores each thing there is, but not the folder.
    /// Said where secrets travel: none is in it, so one that was is deleted. A
    /// folder in it that is ignored as a whole is named too, and may hold some.
    IgnoredInside,
    /// `.workspaceignore` names it.
    WorkspaceIgnore,
    /// It usually holds a secret. A file that is committed exactly like this
    /// travels anyway, since its contents are in the history already.
    Secret,
    /// It is made again from the project's own files. Only said where no
    /// repository says what to ignore.
    Rebuilt,
    /// It is a socket, a device or a pipe.
    Special,
    /// It is this SDK's own.
    Control,
    /// A setting whose address signs in, which travels without that part, or
    /// runs a program, which does not travel.
    Credential,
    /// A setting that is not known to be harmless on another machine.
    Setting,
    /// A hook, which would run on the other machine.
    Hook,
    /// A linked worktree inside the folder: another piece of work, on a branch
    /// of its own. Its commits travel with the repository it belongs to, if
    /// that does, and what is not committed there stays.
    Worktree,
}

/// Something that did not travel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeftBehind {
    /// Where it is. A folder stands for everything in it. A setting is named
    /// after `.git/config:`.
    pub path: String,
    /// Why it stayed.
    pub why: Why,
}

/// What a move does with files that usually hold a secret, such as `.env`.
///
/// The application decides it for each move, by whose machine the other one is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Secrets {
    /// They stay on their machine and are named in what was left behind.
    #[default]
    Stay,
    /// They travel like every other file, also where git ignores them: both
    /// machines are the same person's, and the project needs them to run. What
    /// `.workspaceignore` names still stays, and so does a folder that a rule
    /// of git names, with everything in it, unless it is one for sign-ins such
    /// as `.ssh`.
    Travel,
}

/// Everything of a folder that travels, taken once nothing worked in it.
///
/// Two checkpoints with the same [`Self::digest`] hold the same files,
/// branches, staged changes and unfinished merges.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    /// Sorted by path, every folder before what is in it.
    pub entries: Vec<Entry>,
    /// Sorted by path.
    pub repositories: Vec<Repository>,
    /// What stayed on the source, for the person to know. Not part of the
    /// digest.
    pub left_behind: Vec<LeftBehind>,
    /// What was asked about secrets when it was taken. Not part of the digest.
    #[serde(default)]
    pub secrets: Secrets,
}

/// A part of a blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piece {
    /// Of which blob.
    pub blob: Blob,
    /// Where it starts.
    pub offset: u64,
    /// How many bytes it has.
    pub length: u32,
}

/// What a destination still needs of a checkpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Need {
    /// Everything was received and is being put in place: nothing is sent any
    /// more.
    pub received: bool,
    /// The blobs it does not have, with how many of their bytes it does.
    pub blobs: Vec<(Blob, u64)>,
    /// For each repository, by path, the objects it has with all they refer
    /// to.
    pub has: BTreeMap<String, Vec<String>>,
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
pub(crate) fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Checkpoint {
    /// Its name: the same for the same contents, on every machine.
    pub fn digest(&self) -> String {
        let named = |blob: &Blob| (blob.sha256.clone(), blob.size);
        let repositories: Vec<_> = self
            .repositories
            .iter()
            .map(|r| {
                (
                    (&r.path, &r.format, &r.head, &r.refs),
                    (&r.stashes, &r.settings),
                    r.index.as_ref().map(|index| &index.listing),
                    r.state
                        .iter()
                        .map(|file| (&file.path, named(&file.blob)))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        sha256(
            &serde_json::to_vec(&("folder-checkpoint-1", &self.entries, repositories))
                .expect("plain values serialize"),
        )
    }
    /// Whether nothing travels.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.repositories.is_empty()
    }
    /// Every blob but git's objects, each once.
    pub fn blobs(&self) -> BTreeSet<Blob> {
        let files = self.entries.iter().filter_map(|entry| match entry {
            Entry::File { blob, .. } => Some(blob),
            _ => None,
        });
        files.chain(self.git_files()).cloned().collect()
    }
    /// The blobs of git's own files.
    pub(crate) fn git_files(&self) -> impl Iterator<Item = &Blob> {
        self.repositories.iter().flat_map(Repository::git_files)
    }
    /// The paths of all repositories.
    pub(crate) fn repository_paths(&self) -> BTreeSet<String> {
        self.repositories.iter().map(|r| r.path.clone()).collect()
    }
    /// The repository at `path`.
    pub fn repository(&self, path: &str) -> Option<&Repository> {
        self.repositories.iter().find(|r| r.path == path)
    }

    /// Check a checkpoint, above all one that another machine sent: nothing in
    /// it may name a place outside the folder, git's own files, or this SDK's.
    ///
    /// O(n log n) in the number of entries.
    ///
    /// # Errors
    /// [`MoveError::InvalidInput`]; [`Refusal::TooMany`],
    /// [`Refusal::Unreadable`] or [`Refusal::BareRepository`].
    pub fn check(&self) -> Result<(), MoveError> {
        if self.entries.len() > MAX_ENTRIES || self.repositories.len() > MAX_REPOSITORIES {
            return Err(Refusal::TooMany.into());
        }
        let mut folders = BTreeSet::from([""]);
        let mut seen = BTreeSet::new();
        for entry in &self.entries {
            let path = entry.path();
            check_path(path)?;
            let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
            if !folders.contains(parent) || !seen.insert(path) {
                return Err(invalid("a path without its folder, or twice", path));
            }
            match entry {
                Entry::Folder { mode, .. } => {
                    folders.insert(path);
                    check_mode(*mode, 0o500, path)?;
                }
                Entry::File { mode, blob, .. } => {
                    check_mode(*mode, 0o400, path)?;
                    check_blob(blob)?;
                }
                Entry::Link { target, .. } => {
                    if target.is_empty() || target.len() > MAX_PATH || target.contains('\0') {
                        return Err(invalid("a link", path));
                    }
                }
            }
        }
        let mut repositories = BTreeSet::new();
        // One around another comes first, and is made first.
        if !self.repositories.is_sorted_by(|a, b| a.path < b.path) {
            return Err(invalid("repositories", "not in order"));
        }
        for repository in &self.repositories {
            repositories.insert(&repository.path);
            if !folders.contains(repository.path.as_str()) {
                return Err(invalid("a repository without its folder", &repository.path));
            }
            repository.check()?;
        }
        for blob in self.blobs() {
            check_blob(&blob)?;
        }
        match self.bare_repository(&repositories) {
            Some(path) => Err(Refusal::BareRepository(path).into()),
            None => Ok(()),
        }
    }
    /// A folder git would take for a repository by the names in it.
    fn bare_repository(&self, repositories: &BTreeSet<&String>) -> Option<String> {
        let mut found: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for entry in &self.entries {
            let (folder, name) = entry.path().rsplit_once('/').unwrap_or(("", entry.path()));
            let name = name.to_lowercase();
            if matches!(name.as_str(), "head" | "objects" | "refs" | "commondir") {
                found.entry(folder).or_default().insert(name);
            }
        }
        let bare = |names: &BTreeSet<String>| {
            let has = |name: &str| names.contains(name);
            has("head") && (has("commondir") || (has("objects") && has("refs")))
        };
        found
            .into_iter()
            .find(|(folder, names)| bare(names) && !repositories.contains(&(*folder).to_owned()))
            .map(|(folder, _)| folder.to_owned())
    }
    /// Names that a disk which ignores case could not tell apart, if any.
    ///
    /// O(n log n) in the number of entries.
    pub(crate) fn names_alike(&self) -> Option<String> {
        let mut seen = BTreeMap::new();
        self.entries.iter().find_map(|entry| {
            seen.insert(entry.path().to_lowercase(), entry.path())
                .map(|_| entry.path().to_owned())
        })
    }
}

impl Repository {
    /// The blobs of its own files.
    pub(crate) fn git_files(&self) -> impl Iterator<Item = &Blob> {
        let index = self.index.iter().map(|index| &index.file);
        index
            .chain(self.state.iter().map(|file| &file.blob))
            .chain(&self.shallow)
    }
    /// Every object that has to exist for it, with all they refer to.
    pub(crate) fn tips(&self) -> BTreeSet<&str> {
        let head = match &self.head {
            Head::Commit(commit) => Some(commit.as_str()),
            Head::Branch(_) => None,
        };
        self.refs
            .values()
            .filter(|value| !value.starts_with("ref: "))
            .map(String::as_str)
            .chain(self.stashes.iter().map(|(commit, _)| commit.as_str()))
            .chain(self.named_objects.iter().map(String::as_str))
            .chain(head)
            .collect()
    }
    fn check(&self) -> Result<(), MoveError> {
        let length = match self.format.as_str() {
            "sha1" => 40,
            "sha256" => 64,
            _ => return Err(invalid("an object format", &self.format)),
        };
        for tip in self.tips() {
            if tip.len() != length || !lowercase_hex(tip) {
                return Err(invalid("an object", tip));
            }
        }
        let named = |name: &str| {
            name.starts_with("refs/")
                && !name.starts_with(KEPT_REFS)
                && name != "refs/stash"
                && !name.chars().any(|c| c.is_control() || c == ' ')
        };
        let mut names: Vec<&str> = self.refs.keys().map(String::as_str).collect();
        names.extend(self.refs.values().filter_map(|v| v.strip_prefix("ref: ")));
        if let Head::Branch(branch) = &self.head {
            names.push(branch);
        }
        if let Some(name) = names.into_iter().find(|name| !named(name)) {
            return Err(invalid("a ref", name));
        }
        // git does not list one that follows nothing, or itself.
        let follows_none = |value: &String| {
            let followed = value.strip_prefix("ref: ").map(|name| self.refs.get(name));
            followed.is_some_and(|to| to.is_none_or(|to| to.starts_with("ref: ")))
        };
        if let Some((name, _)) = self.refs.iter().find(|(_, value)| follows_none(value)) {
            return Err(invalid("a ref that follows no other", name));
        }
        for file in &self.state {
            check_path(&file.path)?;
            if !travelling_state(&file.path) {
                return Err(invalid("a file of git's own", &file.path));
            }
        }
        for (key, values) in &self.settings {
            let plain = super::travels(key)
                && !key.contains(['\n', '\0'])
                && values.iter().all(|value| {
                    !value.contains('\0')
                        && super::without_credentials(key, value).as_ref() == Some(value)
                });
            if !plain {
                return Err(invalid("a setting", key));
            }
        }
        if self
            .stashes
            .iter()
            .any(|(_, message)| message.contains(['\n', '\0']))
        {
            return Err(invalid("a stash", &self.path));
        }
        Ok(())
    }
}

/// Where a destination keeps the commits its refs named before a move.
pub(crate) const KEPT_REFS: &str = "refs/workspace-sdk/";

fn invalid(what: &str, name: &str) -> MoveError {
    MoveError::InvalidInput(format!("{what}: {name:?}"))
}
/// `needed` is what its owner has to be allowed.
fn check_mode(mode: u32, needed: u32, path: &str) -> Result<(), MoveError> {
    if mode & !0o777 != 0 {
        return Err(invalid("permissions", path));
    }
    if mode & needed != needed {
        return Err(Refusal::Unreadable(path.to_owned()).into());
    }
    Ok(())
}
fn lowercase_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
pub(crate) fn check_blob(blob: &Blob) -> Result<(), MoveError> {
    (blob.sha256.len() == 64 && lowercase_hex(&blob.sha256) && blob.size <= MAX_SIZE)
        .then_some(())
        .ok_or_else(|| invalid("a digest or size", &blob.sha256))
}
/// Whether `path` stays in the folder and names nothing of git's or the SDK's.
pub(crate) fn check_path(path: &str) -> Result<(), MoveError> {
    let plain = path.len() <= MAX_PATH
        && !path.contains('\0')
        && path.split('/').all(|name| {
            !name.is_empty()
                && name.len() <= MAX_NAME
                && !matches!(name, "." | "..")
                && !git_name(name)
                && !control_name(name)
        });
    plain.then_some(()).ok_or_else(|| invalid("a path", path))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(path: &str) -> Entry {
        Entry::File {
            path: path.into(),
            mode: 0o644,
            blob: Blob {
                sha256: sha256(b""),
                size: 0,
            },
        }
    }
    fn folder(path: &str) -> Entry {
        Entry::Folder {
            path: path.into(),
            mode: 0o755,
        }
    }
    fn of(entries: Vec<Entry>) -> Checkpoint {
        Checkpoint {
            entries,
            repositories: vec![],
            left_behind: vec![],
            secrets: Secrets::Stay,
        }
    }
    fn repository() -> Repository {
        Repository {
            path: String::new(),
            format: "sha1".into(),
            head: Head::Branch("refs/heads/main".into()),
            refs: BTreeMap::new(),
            stashes: vec![],
            index: None,
            state: vec![],
            settings: BTreeMap::new(),
            named_objects: vec![],
            shallow: None,
        }
    }
    #[test]
    fn a_checkpoint_from_elsewhere_cannot_name_a_place_outside_the_folder() {
        for path in [
            "../x",
            "/x",
            "a/../../x",
            "",
            "a//b",
            "./a",
            ".git/hooks/pre-commit",
            ".GIT/config",
            "a/.workspace-sdk/x",
            "a\0b",
        ] {
            assert!(
                of(vec![folder("a"), file(path)]).check().is_err(),
                "{path:?}"
            );
        }
        assert!(of(vec![folder("a"), file("a/b:c\\d")]).check().is_ok());
    }
    #[test]
    fn nothing_is_written_through_a_link_or_a_file() {
        let link = Entry::Link {
            path: "a".into(),
            target: "/etc".into(),
        };
        assert!(of(vec![link, file("a/passwd")]).check().is_err());
        assert!(of(vec![file("a"), file("a/b")]).check().is_err());
        assert!(of(vec![file("a"), folder("a")]).check().is_err());
    }
    #[test]
    fn plain_files_cannot_form_a_repository() {
        for names in [["HEAD", "objects", "refs"], ["HEAD", "commondir", "x"]] {
            let inside = names.map(|name| file(&format!("a/{name}")));
            let refused = of([vec![folder("a")], inside.to_vec()].concat()).check();
            assert_eq!(refused, Err(Refusal::BareRepository("a".into()).into()));
        }
        assert!(of(vec![file("HEAD"), file("refs")]).check().is_ok());
    }
    #[test]
    fn a_file_its_owner_cannot_read_is_refused() {
        let mut secret = file("a");
        if let Entry::File { mode, .. } = &mut secret {
            *mode = 0o040;
        }
        assert_eq!(
            of(vec![secret]).check(),
            Err(Refusal::Unreadable("a".into()).into())
        );
    }
    #[test]
    fn a_repository_from_elsewhere_cannot_bring_a_program() {
        let check = |change: fn(&mut Repository)| {
            let mut repository = repository();
            change(&mut repository);
            let mut checkpoint = of(vec![]);
            checkpoint.repositories.push(repository);
            checkpoint.check()
        };
        assert!(check(|_| {}).is_ok());
        assert!(check(|r| {
            r.settings.insert("core.fsmonitor".into(), vec!["x".into()]);
        })
        .is_err());
        assert!(check(|r| {
            r.settings
                .insert("remote.o.url".into(), vec!["ext::x".into()]);
        })
        .is_err());
        assert!(check(|r| r.state.push(StateFile {
            path: "hooks/pre-commit".into(),
            blob: Blob {
                sha256: sha256(b""),
                size: 0
            }
        }))
        .is_err());
        let mut twice = of(vec![folder("a")]);
        for path in ["a", ""] {
            let mut repository = repository();
            repository.path = path.into();
            twice.repositories.push(repository);
        }
        assert!(twice.check().is_err());
        twice.repositories.reverse();
        assert!(twice.check().is_ok());
        assert!(check(|r| r.head = Head::Branch("../x".into())).is_err());
        assert!(check(|r| r.head = Head::Commit("--all".into())).is_err());
    }
    #[test]
    fn what_stayed_behind_does_not_change_the_name() {
        let mut checkpoint = of(vec![file("a")]);
        let name = checkpoint.digest();
        checkpoint.left_behind.push(LeftBehind {
            path: ".env".into(),
            why: Why::Secret,
        });
        assert_eq!(checkpoint.digest(), name);
        checkpoint.entries.push(file("b"));
        assert_ne!(checkpoint.digest(), name);
    }
}
