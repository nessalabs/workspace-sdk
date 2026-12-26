//! Putting a checkpoint in place at the destination, one saved phase after
//! another, and putting back what was there.
use super::{
    control::{Control, CONTROL},
    disk::{digest_file, open_file, present},
    git::{kept_bytes, Git, OwnWork, RepositoryPlan, Stashes, Way},
    layout::{all_come_back, can_stay, holds_repository, own_git_stays, stamp, Copied},
    walk::{difference, has_strays, joined, Compare},
};
use crate::{
    domain::machines::MoveKey,
    moving::{
        domain::{check_path, git_name, holds_secrets, plan, Change, Phase, Stage},
        Blob, Checkpoint, Entry, Head, LeftBehind, MoveError, Packed, Refusal, Repository, Secrets,
        Why,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// Says that a repository keeps commits for a move.
const PROTECTED: &str = "protected.json";
/// Folders of a move whose contents are kept until someone lets them go.
const KEPT: [&str; 3] = ["old", "deleted", "given-up"];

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
    /// Whether the folder's own repository is changed where it is, because other
    /// worktrees need it all the time. Any other is changed in a copy, which
    /// then takes its place.
    git_stays: bool,
    /// What stays on this machine and goes back to where it was.
    pub locals: BTreeSet<String>,
    /// Secrets that are deleted on the machine the work comes from, in folders
    /// that are in `locals`.
    #[serde(default)]
    deleted: BTreeSet<String>,
}

impl Plan {
    /// `base` is what the folder held when its work last left it.
    pub fn new(
        root: &Path,
        git: &Git,
        base: &Checkpoint,
        before: Checkpoint,
        incoming: Checkpoint,
        git_stays: bool,
    ) -> Result<Self> {
        let there = before.repository_paths();
        all_come_back(root, git_stays, &there, &incoming.repository_paths())?;
        if let Some(arriving) = incoming.repository("").filter(|_| git_stays) {
            can_stay("the arriving", &arriving.refs)?;
        }
        let mut repositories = BTreeMap::new();
        for wanted in &incoming.repositories {
            let Some(there) = before.repository(&wanted.path) else {
                continue;
            };
            let based = base.repository(&wanted.path).unwrap_or(there);
            if there.format != wanted.format {
                return Err(Refusal::Repository(wanted.path.clone()).into());
            }
            let stays = git_stays && wanted.path.is_empty();
            let mut changes = RepositoryPlan {
                refs: plan(&based.refs, &there.refs, &wanted.refs)?,
                settings: BTreeMap::new(),
                stashes: None,
            };
            not_elsewhere(git, &root.join(&wanted.path), wanted, &changes)?;
            if !stays {
                changes.settings = plan(&based.settings, &there.settings, &wanted.settings)?;
                changes.stashes = stash_plan(&based.stashes, &there.stashes, &wanted.stashes)?;
            }
            repositories.insert(wanted.path.clone(), changes);
        }
        let locals = locals(root, &before, &incoming)?;
        let deleted = deleted_secrets(&before, &incoming, &locals);
        Ok(Self {
            incoming,
            before,
            repositories,
            git_stays,
            locals,
            deleted,
        })
    }
    /// The repository that is changed where it is, if any.
    fn staying(&self) -> Option<(&Repository, &RepositoryPlan)> {
        let found = self.incoming.repository("").zip(self.repositories.get(""));
        found.filter(|_| self.git_stays)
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
    // Folders come before what is in them.
    waiting.sort_by(|a, b| b.0.cmp(&a.0));
    let mut locals: BTreeSet<String> = BTreeSet::new();
    while let Some((path, why)) = waiting.pop() {
        if in_one_of(&path, |folder| locals.contains(folder)) {
            // It stays with that folder.
            continue;
        }
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if !is_real_folder(root, folder)? {
            continue;
        }
        if !folder.is_empty() && !is_folder(folder) {
            // It will not be where it was. That is no place for work with a
            // branch of its own.
            if holds_repository(&root.join(&path))? {
                return Err(Refusal::OwnFile(path).into());
            }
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
/// Secrets that left from here and are deleted there, although the folder they
/// are in is one that stays on each machine.
fn deleted_secrets(
    before: &Checkpoint,
    incoming: &Checkpoint,
    locals: &BTreeSet<String>,
) -> BTreeSet<String> {
    if before.secrets == Secrets::Stay {
        return BTreeSet::new();
    }
    // Nobody looked into the others.
    let (emptied, whole): (Vec<_>, Vec<_>) = incoming
        .left_behind
        .iter()
        .partition(|left| left.why == Why::IgnoredInside);
    let named = |some: Vec<&LeftBehind>| some.into_iter().map(|left| left.path.clone()).collect();
    let (mut emptied, whole): (BTreeSet<String>, BTreeSet<String>) = (named(emptied), named(whole));
    emptied.retain(|folder| locals.contains(folder));
    let files = before
        .entries
        .iter()
        .filter(|entry| !matches!(entry, Entry::Folder { .. }));
    files
        .map(Entry::path)
        .filter(|path| holds_secrets(path, false))
        .filter(|path| {
            in_one_of(path, |folder| emptied.contains(folder))
                && !in_one_of(path, |folder| whole.contains(folder))
        })
        .map(str::to_owned)
        .collect()
}
/// Whether `path` is in a folder that `is_one`.
fn in_one_of(path: &str, is_one: impl Fn(&str) -> bool) -> bool {
    path.match_indices('/').any(|(end, _)| is_one(&path[..end]))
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
    /// Where each secret is that was deleted on the other machine, and where it
    /// is kept.
    fn deleted(&self) -> impl Iterator<Item = (PathBuf, PathBuf)> + '_ {
        let kept = self.at("deleted");
        let paths = self.plan.deleted.iter().enumerate();
        paths.map(move |(n, path)| (self.root.join(path), kept.join(n.to_string())))
    }
    /// Whether every folder from the root to `path` is a real one. Through a
    /// link the path would be somewhere else.
    fn is_reached(&self, path: &Path) -> Result<bool> {
        let above = path.ancestors().skip(1);
        for folder in above.take_while(|folder| folder.starts_with(self.root)) {
            if !present(folder)?.is_some_and(|found| found.is_dir()) {
                return Ok(folder == self.root);
            }
        }
        Ok(true)
    }
    /// Refuse a `path` in the root when someone put a file or a link where one
    /// of the folders above it was.
    fn within(&self, path: &str) -> Result<()> {
        let at = self.root.join(path);
        let above = at.ancestors().skip(1);
        for folder in above.take_while(|folder| *folder != self.root) {
            if present(folder)?.is_some_and(|found| !found.is_dir()) {
                return Err(MoveError::Disturbed(path.to_owned()));
            }
        }
        Ok(())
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
        let there = self.plan.before.repository_paths();
        if own_git_stays(self.git, self.root, &there)? != self.plan.git_stays {
            return Err(MoveError::Disturbed(".git (worktrees)".into()));
        }
        let disk = &self.control.disk;
        let new = self.at("new");
        disk.remove(&new)?;
        disk.folder(&new)?;
        self.files(&new)?;
        let mut copies = Vec::new();
        for wanted in &self.plan.incoming.repositories {
            let pack = packed
                .get(&wanted.path)
                .map(|blob| self.received(blob))
                .transpose()?;
            // git's own files have all to be there.
            for blob in wanted.git_files() {
                self.received(blob)?;
            }
            let at = new.join(&wanted.path);
            match self.plan.repositories.get(&wanted.path) {
                Some(_) if self.plan.git_stays && wanted.path.is_empty() => {
                    self.join(wanted, pack.as_deref())?;
                    continue;
                }
                Some(changes) => {
                    copies.push(self.renew(&at, wanted, changes, pack.as_deref())?);
                }
                None => self.make(&at, wanted, pack.as_deref())?,
            }
        }
        for entry in self.plan.incoming.entries.iter().rev() {
            if let Entry::Folder { path, mode } = entry {
                fs::set_permissions(new.join(path), Permissions::from_mode(*mode))?;
            }
        }
        disk.flush(&new)?;
        let mut made = BTreeMap::new();
        for path in self.plan.incoming.repository_paths() {
            let own = new.join(&path).join(".git");
            if present(&own)?.is_some() {
                made.insert(path, stamp(&own)?);
            }
        }
        self.control.store(&self.at("made.json"), &made)?;
        self.look_again(&copies)
    }
    /// What is about to be replaced has to be what was written down. Copying
    /// took a while, and an editor asks nobody.
    fn look_again(&self, copies: &[Copied]) -> Result<()> {
        let look = self.fresh("look")?;
        let found = difference(
            self.git,
            self.root,
            &self.plan.before,
            &BTreeSet::new(),
            Compare::Replaced,
            &look,
            &self.control.disk,
        )?;
        self.control.disk.remove(&look)?;
        if let Some(found) = found {
            return Err(MoveError::HasWork(found));
        }
        copies.iter().try_for_each(Copied::still_the_same)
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
    /// A repository the destination does not have.
    fn make(&self, at: &Path, wanted: &Repository, pack: Option<&Path>) -> Result<()> {
        let disk = &self.control.disk;
        self.git.create(at, &wanted.format, disk)?;
        let none = BTreeMap::new();
        let changes = RepositoryPlan {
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
    ) -> Result<Copied> {
        let there = self.root.join(&wanted.path).join(".git");
        let copied = Copied::new(&there, &at.join(".git"), &self.control.disk)?;
        self.fill(at, wanted, changes, pack)?;
        Ok(copied)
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
        self.git.change_refs(at, &changes.refs, Way::There, disk)?;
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
        if let Some(before) = self.plan.before.repository("") {
            self.git
                .protect(self.root, self.moving.as_str(), &before.tips(), disk)?;
        }
        if let Some(pack) = pack {
            self.git.unpack(self.root, pack, disk)?;
        }
        self.git.complete(self.root, wanted, &self.at("incoming"))
    }

    /// Go on from `phase` until everything is in place, and compare it.
    pub fn place(&self, phase: Phase) -> Result<()> {
        for phase in Phase::ALL.into_iter().filter(|next| *next >= phase) {
            self.advance(Stage::Placing(phase))?;
            match phase {
                Phase::Refs => {
                    if let Some((wanted, changes)) = self.plan.staying() {
                        let disk = &self.control.disk;
                        not_elsewhere(self.git, self.root, wanted, changes)?;
                        self.git
                            .change_refs(self.root, &changes.refs, Way::There, disk)?;
                        self.git.add_stashes(self.root, &wanted.stashes, disk)?;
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
                    for path in &self.plan.locals {
                        self.within(path)?;
                        self.shift(&old.join(path), &self.root.join(path))?;
                    }
                    if !self.plan.deleted.is_empty() {
                        fs::create_dir_all(self.at("deleted"))?;
                    }
                    for (path, (here, kept)) in self.plan.deleted.iter().zip(self.deleted()) {
                        self.within(path)?;
                        self.shift(&here, &kept)?;
                    }
                }
                Phase::Git => {
                    if self.own_work()?.is_some() {
                        // Giving up keeps it.
                        return Err(MoveError::Disturbed(".git".into()));
                    }
                    self.check_out(&self.plan.incoming, &self.at("incoming"))?;
                }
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
                Phase::Git => {
                    if let Some(own) = self.own_work()? {
                        self.keep_own_work(own)?;
                    }
                    self.check_out(&self.plan.before, &self.at("git"))?;
                }
                Phase::Locals => {
                    let old = self.at("old");
                    let secrets = self.deleted().map(|(here, kept)| (kept, here));
                    let locals = self.plan.locals.iter();
                    let locals = locals.map(|path| (self.root.join(path), old.join(path)));
                    for (from, to) in secrets.chain(locals) {
                        // One that never came back, that someone deleted, or
                        // whose folder someone replaced does not stop the rest.
                        if self.is_reached(&from)?
                            && self.is_reached(&to)?
                            && present(&from)?.is_some()
                            && present(&to)?.is_none()
                        {
                            self.control.disk.shift(&from, &to)?;
                        }
                    }
                }
                Phase::Filling => {
                    let keep = self.at("keep-given-up");
                    let disk = &self.control.disk;
                    let made: BTreeMap<String, String> = self
                        .control
                        .load(&self.at("made.json"))?
                        .unwrap_or_default();
                    let stays = self.plan.git_stays;
                    if has_strays(self.root, &self.plan.incoming, &made, stays) {
                        disk.save(&keep, b"")?;
                    }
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
                    if let Some((_, changes)) = self.plan.staying() {
                        let disk = &self.control.disk;
                        let before = self.plan.before.repository("");
                        let back = Way::Back(before.map(|own| &own.head));
                        self.git.change_refs(self.root, &changes.refs, back, disk)?;
                    }
                }
            }
            self.control.disk.flush(self.root)?;
        }
        self.advance(Stage::Checked)
    }

    fn check_out(&self, wanted: &Checkpoint, kept: &Path) -> Result<()> {
        match wanted.repository("").filter(|_| self.plan.git_stays) {
            Some(wanted) => self
                .git
                .check_out(self.root, wanted, kept, &self.control.disk),
            None => Ok(()),
        }
    }
    /// What someone committed on no branch, staged or began in a repository that
    /// stays where it is. [`Self::check_out`] would write over it.
    fn own_work(&self) -> Result<Option<OwnWork>> {
        let before = self.plan.before.repository("");
        let Some(((wanted, _), before)) = self.plan.staying().zip(before) else {
            return Ok(None);
        };
        let look = self.fresh("look")?;
        let known = [wanted, before];
        let found = self
            .git
            .own_work(self.root, known, &look, &self.control.disk);
        self.control.disk.remove(&look)?;
        found
    }
    fn keep_own_work(&self, own: OwnWork) -> Result<()> {
        let disk = &self.control.disk;
        let name = format!("{}/given-up", self.moving.as_str());
        let objects = own.objects.iter().map(String::as_str).collect();
        self.git.protect(self.root, &name, &objects, disk)?;
        let keep = self.set_aside_as(OsStr::new("git"))?;
        for (name, file) in own.files {
            let to = keep.join(name);
            fs::create_dir_all(to.parent().unwrap_or(&keep))?;
            if present(&file)?.is_some() {
                fs::copy(&file, &to)?;
            }
        }
        Ok(())
    }
    /// Make sure that nobody made something new where part of what was there is
    /// out of the way.
    pub fn nothing_new(&self) -> Result<()> {
        for name in names(&self.at("old"))? {
            if present(&self.root.join(&name))?.is_some() {
                return Err(MoveError::HasWork(name.to_string_lossy().into_owned()));
            }
        }
        Ok(())
    }
    /// Whether everything of a repository that stays where it is, is what it
    /// was. A branch that someone else changed meanwhile is left to them, and
    /// then what it was stays kept. So does what someone did here.
    pub fn is_put_back(&self) -> Result<bool> {
        match self.plan.staying() {
            Some((_, changes)) => Ok(present(&self.at("given-up"))?.is_none()
                && self.git.has_refs(self.root, &changes.refs)?),
            None => Ok(true),
        }
    }
    /// The names in the folder, but a `.git` that stays where it is.
    fn names_here(&self) -> Result<Vec<OsString>> {
        let mut names = names(self.root)?;
        names.retain(|name| !(name == ".git" && self.plan.git_stays));
        Ok(names)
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
    fn set_aside_from(&self, from: &Path, name: &OsStr) -> Result<()> {
        let to = self.set_aside_as(name)?;
        self.control.disk.shift(&from.join(name), &to)
    }
    /// A place for something called `name` that is kept.
    fn set_aside_as(&self, name: &OsStr) -> Result<PathBuf> {
        let given_up = self.at("given-up");
        let mut n = 0;
        while present(&given_up.join(format!("{n}")).join(name))?.is_some() {
            n += 1;
        }
        let folder = given_up.join(format!("{n}"));
        fs::create_dir_all(&folder)?;
        Ok(folder.join(name))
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
        if KEPT.iter().any(|kept| name == *kept) {
            if fs::read_dir(own.join(&name))?.next().is_none() {
                fs::remove_dir(own.join(&name))?;
            }
        } else if name != PROTECTED {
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
    for name in KEPT.into_iter().chain([PROTECTED]) {
        if present(&own.join(name))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Save that the folder's own repository keeps the commits it had before
/// `moving`, if it is changed where it is.
pub(crate) fn note_protected(control: &Control, moving: &MoveKey, plan: &Plan) -> Result<()> {
    if plan.git_stays {
        control.store(&control.of(moving).join(PROTECTED), &true)?;
    }
    Ok(())
}
pub(crate) fn unprotect(root: &Path, git: &Git, control: &Control, moving: &MoveKey) -> Result<()> {
    let noted = control.of(moving).join(PROTECTED);
    if present(&noted)?.is_some() && Git::is_repository(root)? {
        git.unprotect(root, moving.as_str(), &control.disk)?;
    }
    control.disk.remove(&noted)
}
