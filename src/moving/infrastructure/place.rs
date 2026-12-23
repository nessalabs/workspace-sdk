//! Putting a checkpoint in place at the destination, one saved phase after
//! another, and putting back what was there.
use super::{
    control::{Control, CONTROL},
    disk::{digest_file, open_file, present},
    git::{Git, RepositoryPlan, Settings},
    walk::{difference, has_strays, joined},
};
use crate::{
    domain::machines::MoveKey,
    moving::{
        domain::{check_path, git_name, plan, Phase, Stage},
        Blob, Checkpoint, Entry, Head, MoveError, Packed, Refusal, Repository,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, MoveError>;

/// What one arrival works with, written down before it changes anything.
#[derive(Serialize, Deserialize)]
pub(crate) struct Plan {
    /// What arrives.
    pub incoming: Checkpoint,
    /// What was in the folder.
    pub before: Checkpoint,
    raw_settings: BTreeMap<String, Settings>,
    /// What changes in the repositories that are there already, by path.
    repositories: BTreeMap<String, RepositoryPlan>,
    /// What stays on this machine and goes back to where it was.
    pub locals: BTreeSet<String>,
}

impl Plan {
    /// `base` is what the folder held when its work last left it.
    pub fn new(
        root: &Path,
        git: &Git,
        base: &Checkpoint,
        before: Checkpoint,
        raw_settings: BTreeMap<String, Settings>,
        incoming: Checkpoint,
    ) -> Result<Self> {
        let mut repositories = BTreeMap::new();
        for wanted in &incoming.repositories {
            let Some(there) = before.repository(&wanted.path) else {
                continue;
            };
            let based = base.repository(&wanted.path).unwrap_or(there);
            let changes = RepositoryPlan {
                refs: plan(&based.refs, &there.refs, &wanted.refs)?,
                settings: plan(&based.settings, &there.settings, &wanted.settings)?,
            };
            if there.format != wanted.format
                || (wanted.shallow.is_some() && wanted.shallow != there.shallow)
            {
                return Err(Refusal::Repository(format!(
                    "{:?} was made again or cut shorter on the other machine",
                    wanted.path
                ))
                .into());
            }
            let elsewhere = git.checked_out_elsewhere(&root.join(&wanted.path))?;
            let head = match &wanted.head {
                Head::Branch(name) => Some(name),
                Head::Commit(_) => None,
            };
            let taken = changes
                .refs
                .keys()
                .chain(head)
                .find(|r| elsewhere.contains(*r));
            if let Some(branch) = taken {
                return Err(Refusal::CheckedOutElsewhere(branch.clone()).into());
            }
            repositories.insert(wanted.path.clone(), changes);
        }
        let locals = locals(root, &before, &incoming)?;
        Ok(Self {
            incoming,
            before,
            raw_settings,
            repositories,
            locals,
        })
    }
    /// Files the destination has already, by their contents.
    pub fn own_files(&self) -> BTreeMap<&Blob, &str> {
        self.before
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::File { path, blob, .. } => Some((blob, path.as_str())),
                _ => None,
            })
            .collect()
    }
}

/// What stayed behind on either machine is not replaced: it is this machine's
/// own. Something in a folder that did not arrive is kept with what was
/// replaced instead.
fn locals(root: &Path, before: &Checkpoint, incoming: &Checkpoint) -> Result<BTreeSet<String>> {
    let entries: BTreeMap<&str, bool> = incoming
        .entries
        .iter()
        .map(|entry| (entry.path(), matches!(entry, Entry::Folder { .. })))
        .collect();
    let own = before
        .left_behind
        .iter()
        .map(|left| &left.path)
        .filter(|path| !path.split('/').any(git_name));
    let theirs = incoming
        .left_behind
        .iter()
        .map(|left| &left.path)
        .filter(|path| check_path(path).is_ok());
    let mut locals = BTreeSet::new();
    for path in own.chain(theirs) {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let has_folder = folder.is_empty() || entries.get(folder) == Some(&true);
        if has_folder
            && !entries.contains_key(path.as_str())
            && present(&root.join(path))?.is_some()
        {
            locals.insert(path.clone());
        }
    }
    Ok(locals)
}

pub(crate) struct Arrival<'a> {
    pub root: &'a Path,
    pub control: &'a Control,
    pub git: &'a Git,
    pub moving: &'a MoveKey,
    pub plan: &'a Plan,
}

impl Arrival<'_> {
    fn at(&self, name: &str) -> PathBuf {
        self.control.of(self.moving).join(name)
    }
    fn advance(&self, to: Stage) -> Result<()> {
        self.control.change(|ledger| {
            ledger.stage(self.moving)?;
            ledger.advance(to);
            Ok(())
        })
    }
    /// Build everything beside the folder, so that what can fail fails before
    /// anything in it changes.
    pub fn build(&self, packed: &Packed) -> Result<()> {
        let disk = &self.control.disk;
        let new = self.at("new");
        disk.remove(&new)?;
        disk.folder(&new)?;
        self.files(&new)?;
        for wanted in &self.plan.incoming.repositories {
            let pack = packed
                .get(&wanted.path)
                .map(|blob| self.received(blob))
                .transpose()?;
            if self.plan.repositories.contains_key(&wanted.path) {
                self.join(wanted, pack.as_deref())?;
            } else {
                self.make(&new.join(&wanted.path), wanted, pack.as_deref())?;
            }
        }
        for entry in self.plan.incoming.entries.iter().rev() {
            if let Entry::Folder { path, mode } = entry {
                fs::set_permissions(new.join(path), Permissions::from_mode(*mode))?;
            }
        }
        disk.flush(&new)
    }
    /// A blob that was received, read once more: a power cut may have taken
    /// some of it.
    fn received(&self, blob: &Blob) -> Result<PathBuf> {
        let file = self.at("incoming").join(&blob.sha256);
        if present(&file)?.is_none() {
            return Err(MoveError::InvalidInput(
                "not everything was received".into(),
            ));
        }
        fs::set_permissions(&file, Permissions::from_mode(0o600))?;
        if digest_file(&file)? != *blob {
            self.control.disk.remove(&file)?;
            return Err(MoveError::Damaged(blob.sha256.clone()));
        }
        Ok(file)
    }
    fn files(&self, new: &Path) -> Result<()> {
        let disk = &self.control.disk;
        let own = self.plan.own_files();
        let mut uses: BTreeMap<&Blob, usize> = BTreeMap::new();
        for entry in &self.plan.incoming.entries {
            if let Entry::File { blob, .. } = entry {
                *uses.entry(blob).or_default() += 1;
            }
        }
        let mut arrived: BTreeMap<&Blob, PathBuf> = BTreeMap::new();
        for entry in &self.plan.incoming.entries {
            match entry {
                Entry::Folder { path, .. } => disk.folder(&new.join(path))?,
                Entry::Link { path, target } => disk.link(target, &new.join(path))?,
                Entry::File { path, mode, blob } => {
                    let to = new.join(path);
                    let left = uses.entry(blob).or_default();
                    *left -= 1;
                    if let Some(own) = own.get(blob) {
                        let copied = disk.copy(open_file(&self.root.join(own))?, &to, *mode)?;
                        if copied != *blob {
                            return Err(MoveError::HasWork((*own).to_owned()));
                        }
                        continue;
                    }
                    if !arrived.contains_key(blob) {
                        arrived.insert(blob, self.received(blob)?);
                    }
                    let from = &arrived[blob];
                    // The last use takes the file itself, and its permissions.
                    if *left == 0 {
                        disk.adopt(from, &to, *mode)?;
                    } else {
                        disk.copy(open_file(from)?, &to, *mode)?;
                    }
                }
            }
        }
        Ok(())
    }
    /// The git files of `wanted` have all to be there.
    fn check_state(&self, wanted: &Repository) -> Result<()> {
        let index = wanted.index.iter().map(|index| &index.file);
        for blob in index
            .chain(wanted.state.iter().map(|file| &file.blob))
            .chain(&wanted.shallow)
        {
            self.received(blob)?;
        }
        Ok(())
    }
    fn make(&self, at: &Path, wanted: &Repository, pack: Option<&Path>) -> Result<()> {
        let disk = &self.control.disk;
        let kept = self.at("incoming");
        self.check_state(wanted)?;
        self.git.create(at, &wanted.format, disk)?;
        if let Some(shallow) = &wanted.shallow {
            let bytes = super::git::kept_bytes(&kept, shallow)?;
            self.git.cut_short(at, &bytes, disk)?;
        }
        if let Some(pack) = pack {
            self.git.unpack(at, pack, disk)?;
        }
        self.git.complete(at, wanted, &kept)?;
        let none = BTreeMap::new();
        let refs = plan(&none, &none, &wanted.refs)?;
        self.git.change_refs(at, &refs, false, disk)?;
        let none = BTreeMap::new();
        let settings = plan(&none, &none, &wanted.settings)?;
        self.git.change_settings(at, &settings, None, disk)?;
        self.git.check_out(at, wanted, &kept, disk)
    }
    /// Take the new objects into a repository that is there. Until its refs
    /// change nothing else sees them.
    fn join(&self, wanted: &Repository, pack: Option<&Path>) -> Result<()> {
        let disk = &self.control.disk;
        let at = self.root.join(&wanted.path);
        self.check_state(wanted)?;
        if let Some(before) = self.plan.before.repository(&wanted.path) {
            self.git
                .protect(&at, self.moving.as_str(), &before.tips(), disk)?;
        }
        if let Some(pack) = pack {
            self.git.unpack(&at, pack, disk)?;
        }
        self.git.complete(&at, wanted, &self.at("incoming"))
    }

    /// Go on from `phase` until everything is in place, and compare it.
    pub fn place(&self, phase: Phase) -> Result<()> {
        for phase in Phase::ALL.into_iter().filter(|next| *next >= phase) {
            self.advance(Stage::Placing(phase))?;
            match phase {
                Phase::Refs => self.change_refs(false)?,
                Phase::Clearing => {
                    let old = self.at("old");
                    fs::create_dir_all(&old)?;
                    self.shift_all(self.root, &old)?;
                }
                Phase::Filling => self.shift_all(&self.at("new"), self.root)?,
                Phase::Locals => {
                    let old = self.at("old");
                    for path in self.returning() {
                        self.shift(&old.join(&path), &self.root.join(&path))?;
                    }
                }
                Phase::Git => self.check_out(&self.plan.incoming, &self.at("incoming"))?,
            }
            self.control.disk.flush(self.root)?;
        }
        let look = self.at("look");
        fs::create_dir_all(&look)?;
        let found = difference(
            self.git,
            self.root,
            &self.plan.incoming,
            &self.plan.locals,
            &look,
            &self.control.disk,
        )?;
        self.control.disk.remove(&look)?;
        if let Some(found) = found {
            return Err(MoveError::Damaged(format!(
                "not in place as it should be: {found}"
            )));
        }
        self.advance(Stage::Arrived)
    }

    /// Undo every phase up to `phase`, the last one first.
    pub fn put_back(&self, phase: Phase) -> Result<()> {
        for phase in Phase::ALL.into_iter().rev().filter(|next| *next <= phase) {
            self.advance(Stage::Undoing(phase))?;
            match phase {
                Phase::Git => self.check_out(&self.plan.before, &self.at("git"))?,
                Phase::Locals => {
                    let old = self.at("old");
                    let mut back = self.returning();
                    back.reverse();
                    for path in back {
                        let (from, to) = (self.root.join(&path), old.join(&path));
                        // One that never came back, or that someone deleted,
                        // does not stop the rest.
                        if present(&from)?.is_some() && present(&to)?.is_none() {
                            self.control.disk.shift(&from, &to)?;
                        }
                    }
                }
                Phase::Filling => {
                    let keep = self.at("keep-given-up");
                    if has_strays(self.git, self.root, &self.plan.incoming)? {
                        self.control.disk.save(&keep, b"")?;
                    }
                    let new = self.at("new");
                    for name in names(self.root)? {
                        if present(&new.join(&name))?.is_some() {
                            self.set_aside(&name)?;
                        }
                    }
                    self.shift_all(self.root, &new)?;
                }
                Phase::Clearing => {
                    let old = self.at("old");
                    for name in names(&old)? {
                        if present(&self.root.join(&name))?.is_some() {
                            // Someone wrote it while the folder was held.
                            self.set_aside(&name)?;
                        }
                    }
                    self.shift_all(&old, self.root)?;
                }
                Phase::Refs => self.change_refs(true)?,
            }
            self.control.disk.flush(self.root)?;
        }
        self.advance(Stage::Checked)
    }

    fn change_refs(&self, back: bool) -> Result<()> {
        let disk = &self.control.disk;
        for (path, changes) in &self.plan.repositories {
            let at = self.root.join(path);
            self.git.change_refs(&at, &changes.refs, back, disk)?;
            let raw = self.plan.raw_settings.get(path).filter(|_| back);
            self.git
                .change_settings(&at, &changes.settings, raw, disk)?;
        }
        Ok(())
    }
    fn check_out(&self, wanted: &Checkpoint, kept: &Path) -> Result<()> {
        for path in self.plan.repositories.keys() {
            if let Some(wanted) = wanted.repository(path) {
                let at = self.root.join(path);
                self.git.check_out(&at, wanted, kept, &self.control.disk)?;
            }
        }
        Ok(())
    }
    /// What goes back to its place, a repository before what is in it.
    fn returning(&self) -> Vec<String> {
        let repositories = self
            .plan
            .repositories
            .keys()
            .map(|path| joined(path, ".git"));
        repositories
            .chain(self.plan.locals.iter().cloned())
            .collect()
    }
    /// Move everything in `from` to `to`, but the SDK's own folder.
    fn shift_all(&self, from: &Path, to: &Path) -> Result<()> {
        for name in names(from)? {
            self.control
                .disk
                .shift(&from.join(&name), &to.join(&name))?;
        }
        Ok(())
    }
    /// Move one thing, unless it was moved already.
    fn shift(&self, from: &Path, to: &Path) -> Result<()> {
        if present(from)?.is_none() && present(to)?.is_some() {
            return Ok(());
        }
        self.control.disk.shift(from, to)
    }
    fn set_aside(&self, name: &OsString) -> Result<()> {
        let given_up = self.at("given-up");
        fs::create_dir_all(&given_up)?;
        for n in 0.. {
            let to = given_up.join(format!("{n}")).join(name);
            if present(&to)?.is_none() {
                fs::create_dir_all(given_up.join(format!("{n}")))?;
                return self.control.disk.shift(&self.root.join(name), &to);
            }
        }
        Ok(())
    }
}

/// The names in `folder`, but the SDK's own.
fn names(folder: &Path) -> Result<Vec<OsString>> {
    let mut names = Vec::new();
    if present(folder)?.is_none() {
        return Ok(names);
    }
    for child in fs::read_dir(folder)? {
        let name = child?.file_name();
        if name != CONTROL {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Delete what an ended move no longer needs. What it replaced stays until
/// someone lets it go.
pub(crate) fn tidy(control: &Control, moving: &MoveKey) -> Result<()> {
    let own = control.of(moving);
    if present(&own)?.is_none() {
        return Ok(());
    }
    if present(&own.join("keep-given-up"))?.is_some() {
        let new = own.join("new");
        let to = own.join("given-up");
        if present(&new)?.is_some() {
            fs::create_dir_all(&to)?;
            control.disk.shift(&new, &to.join("arrived"))?;
        }
        control.disk.remove(&own.join("keep-given-up"))?;
    }
    for name in names(&own)? {
        if name == "old" || name == "given-up" {
            if fs::read_dir(own.join(&name))?.next().is_none() {
                fs::remove_dir(own.join(&name))?;
            }
        } else if name != "repositories.json" {
            control.disk.remove(&own.join(&name))?;
        }
    }
    if !keeps(control, moving)? {
        control.disk.remove(&own)?;
    }
    Ok(())
}
/// Whether something is still kept of `moving`.
pub(crate) fn keeps(control: &Control, moving: &MoveKey) -> Result<bool> {
    let own = control.of(moving);
    for name in ["old", "given-up", "repositories.json"] {
        if present(&own.join(name))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Save which repositories keep the commits they had before `moving`.
pub(crate) fn note_repositories(control: &Control, moving: &MoveKey, plan: &Plan) -> Result<()> {
    if plan.repositories.is_empty() {
        return Ok(());
    }
    let paths: Vec<_> = plan.repositories.keys().collect();
    control.store(&control.of(moving).join("repositories.json"), &paths)
}
pub(crate) fn unprotect(root: &Path, git: &Git, control: &Control, moving: &MoveKey) -> Result<()> {
    let noted = control.of(moving).join("repositories.json");
    for path in control.load::<Vec<String>>(&noted)?.unwrap_or_default() {
        let at = root.join(path);
        if present(&at)?.is_some() && Git::is_repository(&at)? {
            git.unprotect(&at, moving.as_str(), &control.disk)?;
        }
    }
    control.disk.remove(&noted)
}
