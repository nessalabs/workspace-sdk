//! Putting a checkpoint in place at the destination, one saved phase after
//! another, and putting back what was there.
use super::{
    control::{Control, CONTROL},
    disk::{digest_file, open_file, present},
    git::{kept_bytes, Git, RepositoryPlan, Stashes},
    walk::{difference, has_strays, joined, Compare},
};
use crate::{
    domain::machines::MoveKey,
    moving::{
        domain::{check_path, git_name, plan, Change, Phase, Stage},
        Blob, Checkpoint, Entry, Head, MoveError, Packed, Refusal, Repository, Why,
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
        incoming: Checkpoint,
    ) -> Result<Self> {
        let mut repositories = BTreeMap::new();
        let mut copied = Vec::new();
        for wanted in &incoming.repositories {
            let Some(there) = before.repository(&wanted.path) else {
                continue;
            };
            let based = base.repository(&wanted.path).unwrap_or(there);
            if there.format != wanted.format {
                return Err(Refusal::Repository(wanted.path.clone()).into());
            }
            let at = root.join(&wanted.path);
            let in_place = git.is_in_place(&at, root, &copied)?;
            let changes = RepositoryPlan {
                in_place,
                refs: plan(&based.refs, &there.refs, &wanted.refs)?,
                settings: plan(&based.settings, &there.settings, &wanted.settings)?,
                // Where others share them they are only added to.
                stashes: if in_place {
                    None
                } else {
                    stash_plan(&based.stashes, &there.stashes, &wanted.stashes)?
                },
            };
            if in_place {
                not_elsewhere(git, &at, wanted, &changes)?;
            } else {
                copied.push(at);
            }
            repositories.insert(wanted.path.clone(), changes);
        }
        let locals = locals(root, &before, &incoming)?;
        Ok(Self {
            incoming,
            before,
            repositories,
            locals,
        })
    }
    /// The repositories that are changed where they are, by path.
    fn in_place(&self) -> impl Iterator<Item = (&String, &RepositoryPlan)> {
        self.repositories
            .iter()
            .filter(|(_, changes)| changes.in_place)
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

/// No branch may move under another worktree that has it checked out.
fn not_elsewhere(
    git: &Git,
    at: &Path,
    wanted: &Repository,
    changes: &RepositoryPlan,
) -> Result<()> {
    let elsewhere = git.checked_out_elsewhere(at)?;
    let head = match &wanted.head {
        Head::Branch(name) => Some(name),
        Head::Commit(_) => None,
    };
    let mut changed = changes.refs.keys().chain(head);
    match changed.find(|name| elsewhere.contains(*name)) {
        Some(branch) => Err(Refusal::CheckedOutElsewhere(branch.clone()).into()),
        None => Ok(()),
    }
}
fn stash_plan(
    base: &Stashes,
    current: &Stashes,
    incoming: &Stashes,
) -> Result<Option<Change<Stashes>>> {
    let named = |stashes: &Stashes| BTreeMap::from([("refs/stash".to_owned(), stashes.clone())]);
    let mut changes = plan(&named(base), &named(current), &named(incoming))?;
    Ok(changes.remove("refs/stash"))
}

/// What stayed behind on either machine is this machine's own, and goes back
/// to where it was. Where a folder of it arrives, that is what is in it.
/// Something in a folder that did not arrive is kept with what was replaced.
fn locals(root: &Path, before: &Checkpoint, incoming: &Checkpoint) -> Result<BTreeSet<String>> {
    let entries: BTreeMap<&str, &Entry> = incoming.entries.iter().map(|e| (e.path(), e)).collect();
    let is_folder = |path: &str| matches!(entries.get(path), Some(Entry::Folder { .. }));
    let own = before
        .left_behind
        .iter()
        .filter(|left| !left.path.split('/').any(git_name))
        .map(|left| (left.path.clone(), left.why));
    let theirs = incoming
        .left_behind
        .iter()
        .filter(|left| check_path(&left.path).is_ok())
        .map(|left| (left.path.clone(), Why::Ignored));
    let mut waiting: Vec<(String, Why)> = own.chain(theirs).collect();
    let mut locals = BTreeSet::new();
    while let Some((path, why)) = waiting.pop() {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if !is_real_folder(root, folder)? || !(folder.is_empty() || is_folder(folder)) {
            continue;
        }
        let at = root.join(&path);
        let Some(found) = present(&at)? else {
            continue;
        };
        match entries.get(path.as_str()) {
            None => {
                locals.insert(path);
            }
            // It is made again from what arrives.
            Some(_) if why == Why::Rebuilt => {}
            Some(Entry::Folder { .. }) if found.is_dir() => {
                for child in fs::read_dir(&at)? {
                    let name = child?
                        .file_name()
                        .into_string()
                        .map_err(|name| Refusal::Name(name.to_string_lossy().into_owned()))?;
                    let path = joined(&path, &name);
                    if git_name(&name) {
                        return Err(Refusal::OwnFile(path).into());
                    }
                    waiting.push((path, why));
                }
            }
            Some(Entry::File { blob, .. }) if found.is_file() && digest_file(&at)? == *blob => {}
            Some(Entry::Link { target, .. })
                if found.is_symlink() && fs::read_link(&at)?.as_os_str() == target.as_str() => {}
            Some(_) => return Err(Refusal::OwnFile(path).into()),
        }
    }
    Ok(locals)
}
/// Whether `folder` and all it is in are folders and not links to some.
fn is_real_folder(root: &Path, folder: &str) -> Result<bool> {
    let ends = folder.match_indices('/').map(|(end, _)| end);
    for end in ends.chain([folder.len()]) {
        if !present(&root.join(&folder[..end]))?.is_some_and(|found| found.is_dir()) {
            return Ok(false);
        }
    }
    Ok(true)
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
        let mut made = Vec::new();
        for wanted in &self.plan.incoming.repositories {
            let pack = packed
                .get(&wanted.path)
                .map(|blob| self.received(blob))
                .transpose()?;
            self.check_state(wanted)?;
            let at = new.join(&wanted.path);
            match self.plan.repositories.get(&wanted.path) {
                Some(changes) if changes.in_place => {
                    self.join(wanted, pack.as_deref())?;
                    continue;
                }
                Some(changes) => self.renew(&at, wanted, changes, pack.as_deref())?,
                None => self.make(&at, wanted, pack.as_deref())?,
            }
            let look = self.fresh("look")?;
            let read = self.git.read(&at, &wanted.path, &look, disk)?;
            made.push(read.repository);
        }
        self.control.store(&self.at("made.json"), &made)?;
        for entry in self.plan.incoming.entries.iter().rev() {
            if let Entry::Folder { path, mode } = entry {
                fs::set_permissions(new.join(path), Permissions::from_mode(*mode))?;
            }
        }
        disk.flush(&new)?;
        self.look_again()
    }
    /// What is about to be replaced has to be what was written down. Copying
    /// took a while, and an editor asks nobody.
    fn look_again(&self) -> Result<()> {
        let look = self.fresh("look")?;
        let found = difference(
            self.git,
            self.root,
            &self.plan.before,
            &BTreeSet::new(),
            Compare::Everything,
            &look,
            &self.control.disk,
        )?;
        self.control.disk.remove(&look)?;
        found.map_or(Ok(()), |found| Err(MoveError::HasWork(found)))
    }
    fn fresh(&self, name: &str) -> Result<PathBuf> {
        let folder = self.at(name);
        self.control.disk.remove(&folder)?;
        fs::create_dir_all(&folder)?;
        Ok(folder)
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
        // Git's own files are read again later, so they stay as they are.
        for blob in self.plan.incoming.git_files() {
            *uses.entry(blob).or_default() += 1;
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
    /// A repository the destination does not have.
    fn make(&self, at: &Path, wanted: &Repository, pack: Option<&Path>) -> Result<()> {
        let disk = &self.control.disk;
        self.git.create(at, &wanted.format, disk)?;
        let none = BTreeMap::new();
        let changes = RepositoryPlan {
            in_place: false,
            refs: plan(&none, &none, &wanted.refs)?,
            settings: plan(&BTreeMap::new(), &BTreeMap::new(), &wanted.settings)?,
            stashes: Some(Change {
                from: None,
                to: Some(wanted.stashes.clone()),
            }),
        };
        self.fill(at, wanted, &changes, pack)
    }
    /// A copy of the one that is there, with everything of this machine's own
    /// in it. The one that is there does not change, whatever arrives.
    fn renew(
        &self,
        at: &Path,
        wanted: &Repository,
        changes: &RepositoryPlan,
        pack: Option<&Path>,
    ) -> Result<()> {
        let there = self.root.join(&wanted.path).join(".git");
        Git::copy(&there, &at.join(".git"), &self.control.disk)?;
        self.fill(at, wanted, changes, pack)
    }
    fn fill(
        &self,
        at: &Path,
        wanted: &Repository,
        changes: &RepositoryPlan,
        pack: Option<&Path>,
    ) -> Result<()> {
        let disk = &self.control.disk;
        let kept = self.at("incoming");
        let cut = match &wanted.shallow {
            Some(shallow) => kept_bytes(&kept, shallow)?,
            None => Vec::new(),
        };
        if let Some(pack) = pack {
            self.git.unpack(at, pack, disk)?;
        }
        self.git.join_cuts(at, &cut, disk)?;
        self.git.complete(at, wanted, &kept)?;
        self.git.change_refs(at, &changes.refs, false, disk)?;
        self.git.change_settings(at, &changes.settings, disk)?;
        if let Some(stashes) = &changes.stashes {
            self.git.change_stashes(at, stashes, disk)?;
        }
        self.git.check_out(at, wanted, &kept, disk)
    }
    /// Take the new objects into a repository that is changed where it is.
    /// Until its refs change nothing else sees them.
    fn join(&self, wanted: &Repository, pack: Option<&Path>) -> Result<()> {
        let disk = &self.control.disk;
        let at = self.root.join(&wanted.path);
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
                Phase::Refs => {
                    for (path, changes) in self.plan.in_place() {
                        let Some(wanted) = self.plan.incoming.repository(path) else {
                            continue;
                        };
                        let at = self.root.join(path);
                        let disk = &self.control.disk;
                        not_elsewhere(self.git, &at, wanted, changes)?;
                        self.git.change_refs(&at, &changes.refs, false, disk)?;
                        self.git.add_stashes(&at, &wanted.stashes, disk)?;
                    }
                }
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
        let look = self.fresh("look")?;
        let found = difference(
            self.git,
            self.root,
            &self.plan.incoming,
            &self.plan.locals,
            Compare::CheckedOut,
            &look,
            &self.control.disk,
        )?;
        self.control.disk.remove(&look)?;
        if let Some(found) = found {
            return Err(MoveError::Disturbed(found));
        }
        self.advance(Stage::Arrived)
    }

    /// Undo every phase up to `phase`, the last one first. It only moves things
    /// back and reads what this machine wrote down: whatever arrived, it can be
    /// undone.
    pub fn put_back(&self, phase: Phase) -> Result<()> {
        for phase in Phase::ALL.into_iter().rev().filter(|next| *next <= phase) {
            self.advance(Stage::Undoing(phase))?;
            match phase {
                Phase::Git => self.check_out(&self.plan.before, &self.at("git"))?,
                Phase::Locals => {
                    let old = self.at("old");
                    for path in self.returning() {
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
                    let look = self.fresh("look")?;
                    let made: Vec<Repository> = self
                        .control
                        .load(&self.at("made.json"))?
                        .unwrap_or_default();
                    let disk = &self.control.disk;
                    let stays = self.root_is_in_place();
                    if has_strays(
                        self.git,
                        self.root,
                        &self.plan.incoming,
                        &made,
                        stays,
                        &look,
                        disk,
                    ) {
                        disk.save(&keep, b"")?;
                    }
                    disk.remove(&look)?;
                    let new = self.at("new");
                    fs::create_dir_all(&new)?;
                    for name in self.names_here()? {
                        if present(&new.join(&name))?.is_some() {
                            self.set_aside(&name)?;
                        }
                    }
                    self.shift_all(self.root, &new)?;
                    if present(&keep)?.is_some() {
                        // Out of the way of everything that builds anew.
                        for name in names(&new)? {
                            self.set_aside_from(&new, &name)?;
                        }
                        disk.remove(&keep)?;
                    }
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
                Phase::Refs => {
                    for (path, changes) in self.plan.in_place() {
                        let at = self.root.join(path);
                        let disk = &self.control.disk;
                        self.git.change_refs(&at, &changes.refs, true, disk)?;
                    }
                }
            }
            self.control.disk.flush(self.root)?;
        }
        self.advance(Stage::Checked)
    }

    fn check_out(&self, wanted: &Checkpoint, kept: &Path) -> Result<()> {
        for (path, _) in self.plan.in_place() {
            if let Some(wanted) = wanted.repository(path) {
                let at = self.root.join(path);
                self.git.check_out(&at, wanted, kept, &self.control.disk)?;
            }
        }
        Ok(())
    }
    /// Whether every ref that was changed where it is, is what it was. One
    /// that someone else changed meanwhile is left to them, and then what it
    /// was stays kept.
    pub fn is_put_back(&self) -> Result<bool> {
        for (path, changes) in self.plan.in_place() {
            if !self.git.has_refs(&self.root.join(path), &changes.refs)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// What goes back to its place. Nothing in it is in another part of it.
    fn returning(&self) -> Vec<String> {
        let repositories = self
            .plan
            .in_place()
            .filter(|(path, _)| !path.is_empty())
            .map(|(path, _)| joined(path, ".git"));
        repositories
            .chain(self.plan.locals.iter().cloned())
            .collect()
    }
    /// The names in the folder, but a `.git` that is changed where it is: other
    /// worktrees need it all the time.
    fn names_here(&self) -> Result<Vec<OsString>> {
        let mut names = names(self.root)?;
        names.retain(|name| !(name == ".git" && self.root_is_in_place()));
        Ok(names)
    }
    fn root_is_in_place(&self) -> bool {
        self.plan.in_place().any(|(path, _)| path.is_empty())
    }
    /// Move everything in `from` to `to`, but what stays where it is.
    fn shift_all(&self, from: &Path, to: &Path) -> Result<()> {
        let names = if from == self.root {
            self.names_here()?
        } else {
            names(from)?
        };
        for name in names {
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
        self.set_aside_from(self.root, name)
    }
    fn set_aside_from(&self, from: &Path, name: &OsString) -> Result<()> {
        let given_up = self.at("given-up");
        fs::create_dir_all(&given_up)?;
        for n in 0.. {
            let to = given_up.join(format!("{n}")).join(name);
            if present(&to)?.is_none() {
                fs::create_dir_all(given_up.join(format!("{n}")))?;
                return self.control.disk.shift(&from.join(name), &to);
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
/// Save which repositories that are changed where they are keep the commits
/// they had before `moving`.
pub(crate) fn note_repositories(control: &Control, moving: &MoveKey, plan: &Plan) -> Result<()> {
    let paths: Vec<_> = plan.in_place().map(|(path, _)| path).collect();
    if paths.is_empty() {
        return Ok(());
    }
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
