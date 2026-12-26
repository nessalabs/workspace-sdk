//! One end of a move, on this machine.
use super::{
    control::{Control, WorkPermit},
    disk::{digest_file, open_file, present, Disk},
    git::Git,
    place::{keeps, note_protected, tidy, unprotect, Arrival, Plan},
    walk::{capture, difference, Compare},
};
use crate::{
    domain::machines::MoveKey,
    moving::{
        domain::{check_blob, sha256, Phase, Stage},
        Blob, Checkpoint, End, Entry, IFolder, MoveError, Need, Packed, Piece, Refusal, Secrets,
        Standing, MAX_BATCH,
    },
};
use async_trait::async_trait;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::OsString,
    fs::{self, OpenOptions, Permissions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

type Result<T> = std::result::Result<T, MoveError>;

/// Room to leave on the destination's disk beside what is counted.
const MARGIN: u64 = 16 * 1024 * 1024;
const PACKS: &str = "packs.json";

/// A folder on this machine that can be held for a move.
///
/// What it remembers is in `.workspace-sdk/move` in the folder itself, so every
/// process that opens the same folder sees the same hold. Deleting that folder
/// forgets it. Clones share one folder.
#[derive(Clone)]
pub struct Folder {
    inner: Arc<Inner>,
}
struct Inner {
    root: PathBuf,
    control: Control,
    git: Git,
    stop_within: Duration,
    source: Mutex<Option<Arc<Source>>>,
}
/// The checkpoint of the move whose files are being read.
struct Source {
    moving: MoveKey,
    checkpoint: Checkpoint,
    files: HashMap<String, usize>,
}

/// How to open a [`Folder`].
#[derive(Clone, Debug)]
pub struct FolderBuilder {
    root: PathBuf,
    git: OsString,
    stop_within: Duration,
}
impl FolderBuilder {
    /// How long a step waits for programs, or for another step, to stop. A
    /// minute unless this says otherwise.
    #[must_use]
    pub fn stop_within(mut self, within: Duration) -> Self {
        self.stop_within = within;
        self
    }
    /// The git to run. `git` from the path unless this says otherwise.
    #[must_use]
    pub fn git(mut self, program: impl Into<OsString>) -> Self {
        self.git = program.into();
        self
    }
    /// Open the folder. It has to exist.
    ///
    /// # Errors
    /// [`MoveError::Disk`] when it is not a folder this user can write in.
    pub fn open(self) -> Result<Folder> {
        self.open_with(Disk::default())
    }
    pub(crate) fn open_with(self, disk: Disk) -> Result<Folder> {
        let root = fs::canonicalize(&self.root)?;
        let control = Control::open(&root, disk)?;
        Ok(Folder {
            inner: Arc::new(Inner {
                root,
                control,
                git: Git::new(self.git),
                stop_within: self.stop_within,
                source: Mutex::new(None),
            }),
        })
    }
}

impl Folder {
    /// Open the folder at `root` with the usual limits.
    ///
    /// # Errors
    /// As for [`FolderBuilder::open`].
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        Self::builder(root).open()
    }
    /// Choose the limits first.
    pub fn builder(root: impl Into<PathBuf>) -> FolderBuilder {
        FolderBuilder {
            root: root.into(),
            git: "git".into(),
            stop_within: Duration::from_secs(60),
        }
    }
    /// Ask to work in the folder. Whatever starts a program there holds the
    /// permit until the program has ended: this is what a move waits for.
    ///
    /// Blocks only while another process reads or writes the folder's own
    /// small files.
    ///
    /// # Errors
    /// [`MoveError::Held`] during a move, [`MoveError::Away`] when the work has
    /// moved to another folder. [`MoveError::Busy`] and [`MoveError::Disk`] when
    /// the folder could not be asked.
    pub fn work(&self) -> Result<WorkPermit> {
        self.inner.control.work()
    }
    async fn blocking<T: Send + 'static>(
        &self,
        run: impl FnOnce(&Inner) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let inner = Arc::clone(&self.inner);
        // Once started it goes on to its end, also when nobody waits for it.
        tokio::task::spawn_blocking(move || run(&inner))
            .await
            .map_err(|error| MoveError::Disk(error.to_string()))?
    }
    /// One step of a move, after every step before it has ended.
    async fn step<T: Send + 'static>(
        &self,
        run: impl FnOnce(&Inner) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.blocking(move |inner| {
            let _step = inner.control.step(inner.stop_within)?;
            run(inner)
        })
        .await
    }
}

impl Inner {
    fn of(&self, moving: &MoveKey, name: &str) -> PathBuf {
        self.control.of(moving).join(name)
    }
    /// An empty folder of the move's own.
    fn fresh(&self, moving: &MoveKey, name: &str) -> Result<PathBuf> {
        let folder = self.of(moving, name);
        self.control.disk.remove(&folder)?;
        fs::create_dir_all(&folder)?;
        Ok(folder)
    }
    /// Delete what a crash left of moves that are over.
    fn sweep(&self) -> Result<()> {
        let ledger = self.control.ledger()?;
        for moving in self.control.moves()? {
            if ledger.has_ended(&moving) {
                tidy(&self.control, &moving)?;
            }
        }
        Ok(())
    }

    fn leave(&self, moving: &MoveKey, secrets: Secrets) -> Result<Checkpoint> {
        self.control.change(|ledger| ledger.leave(moving))?;
        self.sweep()?;
        let saved = self.of(moving, "checkpoint.json");
        if let Some(checkpoint) = self.control.load(&saved)? {
            return Ok(checkpoint);
        }
        // Saved before anything can end this step early, so that asking again
        // is bound by what was asked first.
        let asked = self.of(moving, "secrets.json");
        let secrets = match self.control.load(&asked)? {
            Some(first) => first,
            None => {
                fs::create_dir_all(self.control.of(moving))?;
                self.control.store(&asked, &secrets)?;
                secrets
            }
        };
        self.control.wait_for_work(self.stop_within)?;
        let keep = self.fresh(moving, "git")?;
        let (captured, _) = capture(&self.git, &self.root, secrets, &keep, &self.control.disk)?;
        // What another machine would refuse is refused here.
        captured.check()?;
        super::wire::text(&captured)?;
        self.control.store(&saved, &captured)?;
        Ok(captured)
    }
    fn source(&self, moving: &MoveKey) -> Result<Arc<Source>> {
        self.control.ledger()?.leaving(moving)?;
        let mut kept = self.source.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(source) = kept.as_ref().filter(|source| source.moving == *moving) {
            return Ok(Arc::clone(source));
        }
        let checkpoint: Checkpoint = self
            .control
            .load(&self.of(moving, "checkpoint.json"))?
            .ok_or_else(|| MoveError::InvalidInput("no checkpoint was taken".into()))?;
        let files = checkpoint
            .entries
            .iter()
            .enumerate()
            .filter_map(|(n, entry)| match entry {
                Entry::File { blob, .. } => Some((blob.sha256.clone(), n)),
                _ => None,
            })
            .collect();
        let source = Arc::new(Source {
            moving: moving.clone(),
            checkpoint,
            files,
        });
        *kept = Some(Arc::clone(&source));
        Ok(source)
    }
    fn read(&self, moving: &MoveKey, pieces: &[Piece]) -> Result<Vec<u8>> {
        let source = self.source(moving)?;
        let mut bytes = Vec::with_capacity(batch(pieces)?);
        for piece in pieces {
            check_blob(&piece.blob)?;
            let name = &piece.blob.sha256;
            let own =
                [self.of(moving, "git"), self.of(moving, "packs")].map(|folder| folder.join(name));
            let mut found = None;
            for file in own {
                if found.is_none() && present(&file)?.is_some() {
                    found = Some(file);
                }
            }
            let file = found
                .or_else(|| {
                    let entry = &source.checkpoint.entries[*source.files.get(name)?];
                    Some(self.root.join(entry.path()))
                })
                .ok_or_else(|| MoveError::InvalidInput(format!("nothing is called {name}")))?;
            let changed = || MoveError::Changed(file.to_string_lossy().into_owned());
            let mut from = open_file(&file).map_err(|_| changed())?;
            from.seek(SeekFrom::Start(piece.offset))?;
            let length = piece.length as usize;
            if from.take(length as u64).read_to_end(&mut bytes)? != length {
                return Err(changed());
            }
        }
        Ok(bytes)
    }
    fn pack(&self, moving: &MoveKey, has: &BTreeMap<String, Vec<String>>) -> Result<Packed> {
        let source = self.source(moving)?;
        let saved = self.of(moving, PACKS);
        // Packing again would give other bytes, and what was sent of the
        // first ones would be sent again.
        if let Some((for_has, packed)) = self
            .control
            .load::<(BTreeMap<String, Vec<String>>, Packed)>(&saved)?
        {
            if for_has == *has {
                return Ok(packed);
            }
        }
        let packs = self.fresh(moving, "packs")?;
        let mut packed = Packed::new();
        for repository in &source.checkpoint.repositories {
            self.control.disk.step("pack")?;
            let at = self.root.join(&repository.path);
            let file = packs.join("pack.part");
            let has = has.get(&repository.path).map_or(&[][..], Vec::as_slice);
            if self.git.pack(&at, repository, has, &file)? {
                let blob = digest_file(&file)?;
                fs::rename(&file, packs.join(&blob.sha256))?;
                packed.insert(repository.path.clone(), blob);
            }
        }
        self.control.store(&saved, &(has, &packed))?;
        Ok(packed)
    }
    fn unchanged(&self, moving: &MoveKey) -> Result<()> {
        let source = self.source(moving)?;
        let look = self.fresh(moving, "look")?;
        let found = difference(
            &self.git,
            &self.root,
            &source.checkpoint,
            &BTreeSet::new(),
            Compare::Everything,
            &look,
            &self.control.disk,
        );
        self.control.disk.remove(&look)?;
        match found {
            Ok(None) => Ok(()),
            Ok(Some(path)) => Err(MoveError::Changed(path)),
            Err(MoveError::Busy(what)) => Err(MoveError::Changed(what)),
            Err(error) => Err(error),
        }
    }

    fn need(&self, moving: &MoveKey, checkpoint: &Checkpoint) -> Result<Need> {
        checkpoint.check()?;
        let digest = checkpoint.digest();
        let stage = self
            .control
            .change(|ledger| ledger.arrive(moving, &digest))?;
        self.sweep()?;
        match stage {
            Stage::Held => self.look_first(moving, checkpoint)?,
            Stage::Checked => {}
            // Everything was received before it was started.
            _ => {
                return Ok(Need {
                    received: true,
                    ..Need::default()
                })
            }
        }
        fs::create_dir_all(self.of(moving, "incoming"))?;
        let plan = self.plan(moving)?;
        let own = plan.own_files();
        let files = checkpoint.entries.iter().filter_map(|entry| match entry {
            Entry::File { blob, .. } => Some(blob),
            _ => None,
        });
        let wanted = files
            .filter(|blob| !own.contains_key(blob))
            .chain(checkpoint.git_files())
            .collect::<BTreeSet<_>>();
        let mut need = Need::default();
        let mut missing = 0;
        for blob in wanted {
            if !self.has_whole(moving, blob)? {
                let done = self.received_of(moving, blob)?;
                missing += blob.size - done;
                need.blobs.push((blob.clone(), done));
            }
        }
        for wanted in &checkpoint.repositories {
            let there = plan.before.repository(&wanted.path);
            // A history cut short does not have all its commits refer to.
            let has = there.filter(|there| there.shallow.is_none());
            let tips = has.map(|there| there.tips().into_iter().map(str::to_owned).collect());
            need.has
                .insert(wanted.path.clone(), tips.unwrap_or_default());
        }
        self.has_room(missing + copied(&plan))?;
        Ok(need)
    }
    fn has_room(&self, bytes: u64) -> Result<()> {
        let needed = bytes + MARGIN;
        let free = fs2::available_space(&self.root)?;
        if needed > free {
            return Err(MoveError::NoSpace { needed, free });
        }
        Ok(())
    }
    /// Write down what the folder holds, and refuse to replace anything that
    /// did not come from an earlier move.
    fn look_first(&self, moving: &MoveKey, incoming: &Checkpoint) -> Result<()> {
        self.control.wait_for_work(self.stop_within)?;
        let keep = self.fresh(moving, "git")?;
        let disk = &self.control.disk;
        let last: Option<Checkpoint> = self.control.load(&self.control.path("last.json"))?;
        let nothing = Checkpoint {
            entries: vec![],
            repositories: vec![],
            left_behind: vec![],
            secrets: Secrets::Stay,
        };
        let base = last.unwrap_or(nothing);
        // Only secrets that left with the work, and could come back with it, are
        // replaced or removed by it. Any other is this machine's own.
        let secrets = match (base.secrets, incoming.secrets) {
            (Secrets::Travel, Secrets::Travel) => Secrets::Travel,
            _ => Secrets::Stay,
        };
        let (before, git_stays) = capture(&self.git, &self.root, secrets, &keep, disk)?;
        if !before.is_empty() {
            if !self.control.ledger()?.was_away() {
                // Its work never left, or came back since.
                let first = before.entries.first().map_or(".git", Entry::path);
                return Err(MoveError::HasWork(first.to_owned()));
            }
            let look = self.fresh(moving, "look")?;
            let found = difference(
                &self.git,
                &self.root,
                &base,
                &BTreeSet::new(),
                Compare::CheckedOut,
                &look,
                disk,
            )?;
            disk.remove(&look)?;
            if let Some(found) = found {
                return Err(MoveError::HasWork(found));
            }
        }
        self.tells_names_apart(moving, incoming)?;
        let plan = Plan::new(
            &self.root,
            &self.git,
            &base,
            before,
            incoming.clone(),
            git_stays,
        )?;
        note_protected(&self.control, moving, &plan)?;
        self.control.store(&self.of(moving, "plan.json"), &plan)?;
        self.control.change(|ledger| {
            ledger.stage(moving)?;
            ledger.advance(Stage::Checked);
            Ok(())
        })
    }
    fn tells_names_apart(&self, moving: &MoveKey, incoming: &Checkpoint) -> Result<()> {
        let Some(name) = incoming.names_alike() else {
            return Ok(());
        };
        let probe = self.fresh(moving, "probe")?;
        fs::write(probe.join("a"), "")?;
        let same = present(&probe.join("A"))?.is_some();
        self.control.disk.remove(&probe)?;
        if same {
            return Err(Refusal::NamesCollide(name).into());
        }
        Ok(())
    }
    fn plan(&self, moving: &MoveKey) -> Result<Plan> {
        self.control
            .load(&self.of(moving, "plan.json"))?
            .ok_or_else(|| MoveError::InvalidInput("ask what is needed first".into()))
    }

    fn has_whole(&self, moving: &MoveKey, blob: &Blob) -> Result<bool> {
        Ok(present(&self.of(moving, "incoming").join(&blob.sha256))?.is_some())
    }
    /// How many bytes were received of `blob`.
    fn received_of(&self, moving: &MoveKey, blob: &Blob) -> Result<u64> {
        if self.has_whole(moving, blob)? {
            return Ok(blob.size);
        }
        let part = self
            .of(moving, "incoming")
            .join(format!("{}.part", blob.sha256));
        // All of them, but not yet checked, is not all.
        Ok(present(&part)?.map_or(0, |found| found.len().min(blob.size.saturating_sub(1))))
    }
    fn need_packs(&self, moving: &MoveKey, packed: &Packed) -> Result<Vec<(Blob, u64)>> {
        self.control.ledger()?.stage(moving)?;
        let mut need = Vec::new();
        let mut room = copied(&self.plan(moving)?);
        for blob in packed.values() {
            check_blob(blob)?;
            // Once as it came, and once more in the repository.
            room += 2 * blob.size;
            if !self.has_whole(moving, blob)? {
                let done = self.received_of(moving, blob)?;
                room -= done;
                need.push((blob.clone(), done));
            }
        }
        self.has_room(room)?;
        Ok(need)
    }
    fn write(&self, moving: &MoveKey, pieces: &[Piece], bytes: &[u8]) -> Result<()> {
        if self.control.ledger()?.stage(moving)? != Stage::Checked {
            return Err(MoveError::InvalidInput("nothing is received now".into()));
        }
        if batch(pieces)? != bytes.len() {
            return Err(MoveError::InvalidInput(
                "pieces and bytes do not fit".into(),
            ));
        }
        let mut rest = bytes;
        for piece in pieces {
            let (own, others) = rest.split_at(piece.length as usize);
            rest = others;
            self.write_one(moving, piece, own)?;
        }
        Ok(())
    }
    fn write_one(&self, moving: &MoveKey, piece: &Piece, bytes: &[u8]) -> Result<()> {
        let blob = &piece.blob;
        check_blob(blob)?;
        let folder = self.of(moving, "incoming");
        let whole = folder.join(&blob.sha256);
        if present(&whole)?.is_some() {
            return Ok(());
        }
        let disk = &self.control.disk;
        let part = folder.join(format!("{}.part", blob.sha256));
        disk.step("receive")?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&part)?;
        let there = file.metadata()?.len();
        let end = piece.offset.saturating_add(bytes.len() as u64);
        if piece.offset > there || end > blob.size {
            return Err(MoveError::InvalidInput(
                "a piece does not follow the last".into(),
            ));
        }
        let new = usize::try_from(there - piece.offset).unwrap_or(usize::MAX);
        file.write_all(bytes.get(new..).unwrap_or_default())?;
        if end < blob.size {
            return Ok(());
        }
        let alone = piece.offset == 0 && there == 0;
        let same = if alone {
            sha256(bytes) == blob.sha256
        } else {
            digest_file(&part)? == *blob
        };
        if !same {
            disk.remove(&part)?;
            return Err(MoveError::Damaged(blob.sha256.clone()));
        }
        fs::set_permissions(&part, Permissions::from_mode(0o600))?;
        disk.step("received")?;
        Ok(fs::rename(&part, &whole)?)
    }

    fn arrive(&self, moving: &MoveKey, packed: &Packed) -> Result<()> {
        let stage = self.control.ledger()?.stage(moving)?;
        if stage == Stage::Arrived {
            return Ok(());
        }
        let plan = self.plan(moving)?;
        let arrival = self.arrival(moving, &plan);
        if let Stage::Placing(phase) = stage {
            if phase > Phase::Clearing {
                return arrival.place(phase);
            }
        }
        // Not everything that was there is out of the way yet. Someone may have
        // worked in it since, so it is put back and looked at again.
        let saved = self.of(moving, "packed.json");
        let packed = match stage {
            Stage::Placing(phase) | Stage::Undoing(phase) => {
                if phase > Phase::Clearing {
                    return Err(MoveError::InvalidInput("it is being put back".into()));
                }
                arrival.nothing_new()?;
                arrival.put_back(phase)?;
                self.control.load(&saved)?.unwrap_or_default()
            }
            _ => packed.clone(),
        };
        self.control.store(&saved, &packed)?;
        arrival.build(&packed)?;
        arrival.place(Phase::Refs)
    }
    fn arrival<'a>(&'a self, moving: &'a MoveKey, plan: &'a Plan) -> Arrival<'a> {
        Arrival {
            root: &self.root,
            control: &self.control,
            git: &self.git,
            moving,
            plan,
        }
    }

    fn release(&self, moving: &MoveKey, end: End) -> Result<()> {
        self.control.change(|ledger| ledger.release(moving, end))?;
        self.forget_source();
        tidy(&self.control, moving)
    }
    fn vacate(&self, moving: &MoveKey, end: End) -> Result<()> {
        match self.control.standing()? {
            Standing::Leaving(held) if held == *moving && end == End::Source => {
                let from = self.of(moving, "checkpoint.json");
                let checkpoint: Checkpoint = self
                    .control
                    .load(&from)?
                    .ok_or_else(|| MoveError::InvalidInput("nothing left this folder".into()))?;
                self.control
                    .store(&self.control.path("last.json"), &checkpoint)?;
            }
            Standing::Arriving(held) if held == *moving && end == End::Destination => {
                let phase = match self.control.ledger()?.stage(moving)? {
                    Stage::Held | Stage::Checked => None,
                    Stage::Placing(phase) | Stage::Undoing(phase) => Some(phase),
                    Stage::Arrived => Some(Phase::Git),
                };
                let mut put_back = true;
                if present(&self.of(moving, "plan.json"))?.is_some() {
                    let plan = self.plan(moving)?;
                    let arrival = self.arrival(moving, &plan);
                    if let Some(phase) = phase {
                        arrival.put_back(phase)?;
                    }
                    put_back = arrival.is_put_back()?;
                }
                // First of all room: a full disk may be why it was given up, and
                // the ledger has to be written.
                self.control.disk.remove(&self.of(moving, "incoming"))?;
                if put_back {
                    unprotect(&self.root, &self.git, &self.control, moving)?;
                }
            }
            _ => {}
        }
        self.control.change(|ledger| ledger.vacate(moving, end))?;
        self.forget_source();
        tidy(&self.control, moving)
    }
    fn forget_source(&self) {
        *self.source.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
    fn kept(&self) -> Result<Vec<MoveKey>> {
        let ledger = self.control.ledger()?;
        let mut kept = Vec::new();
        for moving in self.control.moves()? {
            if ledger.has_ended(&moving) && keeps(&self.control, &moving)? {
                kept.push(moving);
            }
        }
        Ok(kept)
    }
    fn let_go(&self, moving: &MoveKey) -> Result<()> {
        if present(&self.control.of(moving))?.is_none() {
            return Ok(());
        }
        if !self.control.ledger()?.has_ended(moving) {
            return Err(MoveError::Held);
        }
        unprotect(&self.root, &self.git, &self.control, moving)?;
        self.control.disk.remove(&self.control.of(moving))
    }
}

/// How many bytes of files are written beside the received ones: each file the
/// destination has already, and every further use of a received one.
fn copied(plan: &Plan) -> u64 {
    let own = plan.own_files();
    let mut met: BTreeSet<&Blob> = plan.incoming.git_files().collect();
    let files = plan
        .incoming
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::File { blob, .. } => Some(blob),
            _ => None,
        });
    files
        .filter(|blob| own.contains_key(blob) || !met.insert(blob))
        .map(|blob| blob.size)
        .sum()
}

/// How many bytes `pieces` have together.
fn batch(pieces: &[Piece]) -> Result<usize> {
    let total: u64 = pieces.iter().map(|piece| u64::from(piece.length)).sum();
    usize::try_from(total)
        .ok()
        .filter(|total| *total <= MAX_BATCH)
        .ok_or_else(|| MoveError::InvalidInput("too much at once".into()))
}

#[async_trait]
impl IFolder for Folder {
    async fn standing(&self) -> Result<Standing> {
        self.blocking(|inner| inner.control.standing()).await
    }
    async fn leave(&self, moving: &MoveKey, secrets: Secrets) -> Result<Checkpoint> {
        let moving = moving.clone();
        self.step(move |inner| inner.leave(&moving, secrets)).await
    }
    async fn read(&self, moving: &MoveKey, pieces: &[Piece]) -> Result<Vec<u8>> {
        let (moving, pieces) = (moving.clone(), pieces.to_vec());
        self.step(move |inner| inner.read(&moving, &pieces)).await
    }
    async fn pack(&self, moving: &MoveKey, has: &BTreeMap<String, Vec<String>>) -> Result<Packed> {
        let (moving, has) = (moving.clone(), has.clone());
        self.step(move |inner| inner.pack(&moving, &has)).await
    }
    async fn unchanged(&self, moving: &MoveKey) -> Result<()> {
        let moving = moving.clone();
        self.step(move |inner| inner.unchanged(&moving)).await
    }
    async fn need(&self, moving: &MoveKey, checkpoint: &Checkpoint) -> Result<Need> {
        let (moving, checkpoint) = (moving.clone(), checkpoint.clone());
        self.step(move |inner| inner.need(&moving, &checkpoint))
            .await
    }
    async fn need_packs(&self, moving: &MoveKey, packed: &Packed) -> Result<Vec<(Blob, u64)>> {
        let (moving, packed) = (moving.clone(), packed.clone());
        self.step(move |inner| inner.need_packs(&moving, &packed))
            .await
    }
    async fn write(&self, moving: &MoveKey, pieces: &[Piece], bytes: Vec<u8>) -> Result<()> {
        let (moving, pieces) = (moving.clone(), pieces.to_vec());
        self.step(move |inner| inner.write(&moving, &pieces, &bytes))
            .await
    }
    async fn arrive(&self, moving: &MoveKey, packed: &Packed) -> Result<()> {
        let (moving, packed) = (moving.clone(), packed.clone());
        self.step(move |inner| inner.arrive(&moving, &packed)).await
    }
    async fn release(&self, moving: &MoveKey, end: End) -> Result<()> {
        let moving = moving.clone();
        self.step(move |inner| inner.release(&moving, end)).await
    }
    async fn vacate(&self, moving: &MoveKey, end: End) -> Result<()> {
        let moving = moving.clone();
        self.step(move |inner| inner.vacate(&moving, end)).await
    }
    async fn kept(&self) -> Result<Vec<MoveKey>> {
        self.blocking(|inner| inner.kept()).await
    }
    async fn let_go(&self, moving: &MoveKey) -> Result<()> {
        let moving = moving.clone();
        self.step(move |inner| inner.let_go(&moving)).await
    }
}
