//! Two folders, a way between them that can fail, and a way to look at them
//! that shares no code with what is tested.
use crate::{
    domain::machines::MoveKey,
    moving::{
        infrastructure::disk::{Disk, Fault},
        Blob, Checkpoint, End, FileMoveRecords, Folder, IFolder, MoveError, Mover, Need, Packed,
        Piece, Secrets, Standing,
    },
};
use async_trait::async_trait;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tempfile::TempDir;

/// Numbers that are the same for the same seed.
pub struct Dice(u64);
impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }
    pub fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) % limit
    }
    pub fn one_in(&mut self, limit: u64) -> bool {
        self.below(limit) == 0
    }
    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len() as u64) as usize]
    }
}

pub fn key(name: &str) -> MoveKey {
    MoveKey::new(format!("move-{name}")).unwrap()
}

pub struct Lab {
    pub at: TempDir,
    pub a: PathBuf,
    pub b: PathBuf,
    pub mover: Mover,
}
impl Lab {
    pub fn new() -> Self {
        let at = TempDir::new().unwrap();
        let (a, b) = (at.path().join("a"), at.path().join("b"));
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let mover = Mover::new(Arc::new(
            FileMoveRecords::new(at.path().join("records")).unwrap(),
        ));
        Self { at, a, b, mover }
    }
    /// The same, where secrets travel.
    pub fn trusting() -> Self {
        let mut lab = Self::new();
        lab.mover = lab.mover.secrets(Secrets::Travel);
        lab
    }
    pub async fn carry(&self, name: &str, from: &Path, to: &Path) -> Result<(), MoveError> {
        self.mover
            .carry(&key(name), &open(from), &open(to))
            .await
            .map(drop)
    }
    pub async fn give_up(&self, name: &str, from: &Path, to: &Path) -> Result<(), MoveError> {
        self.mover
            .give_up(&key(name), Some(&open(from)), Some(&open(to)))
            .await
    }
}
pub fn open(root: &Path) -> Folder {
    open_with(root, None)
}
pub fn open_with(root: &Path, fault: Option<Fault>) -> Folder {
    Folder::builder(root)
        .stop_within(Duration::from_millis(200))
        .open_with(Disk { fault })
        .unwrap()
}

/// Send small blobs by hand.
pub async fn send(moving: &MoveKey, from: &Folder, to: &Folder, blobs: Vec<Blob>) {
    for blob in blobs {
        let piece = [Piece {
            offset: 0,
            length: u32::try_from(blob.size).unwrap(),
            blob,
        }];
        let bytes = from.read(moving, &piece).await.unwrap();
        to.write(moving, &piece, bytes).await.unwrap();
    }
}

pub fn write(root: &Path, path: &str, text: impl AsRef<[u8]>) {
    let to = root.join(path);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::write(to, text).unwrap();
}
pub fn mode(root: &Path, path: &str, mode: u32) {
    fs::set_permissions(root.join(path), fs::Permissions::from_mode(mode)).unwrap();
}
pub fn link(root: &Path, target: &str, path: &str) {
    symlink(target, root.join(path)).unwrap();
}
pub fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// git with nothing of the person's own settings, at a fixed time.
pub fn git(at: &Path, args: &[&str]) -> String {
    let (ok, out) = try_git(at, args);
    assert!(ok, "git {args:?} in {}: {out}", at.display());
    out
}
pub fn try_git(at: &Path, args: &[&str]) -> (bool, String) {
    let mut child = Command::new("git")
        .args(["-c", "protocol.file.allow=always", "-c", "gc.auto=0"])
        .args(args)
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CEILING_DIRECTORIES", at.parent().unwrap())
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .env("GIT_EDITOR", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"").unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        (true, text)
    } else {
        (false, text + &String::from_utf8_lossy(&output.stderr))
    }
}
pub fn repository(at: &Path) {
    fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q", "-b", "main"]);
    git(at, &["config", "user.name", "T"]);
    git(at, &["config", "user.email", "t@example.invalid"]);
}
pub fn commit(at: &Path, message: &str) {
    git(at, &["add", "-A", "--", ".", ":!.env"]);
    git(at, &["commit", "-q", "--allow-empty", "-m", message]);
}

/// Everything in a folder, by path: permissions and contents. For each
/// repository, what git says about it.
pub type Listing = BTreeMap<String, String>;
pub fn listing(root: &Path) -> Listing {
    let mut found = Listing::new();
    list(root, "", &mut found);
    found
}
fn list(root: &Path, folder: &str, found: &mut Listing) {
    for child in fs::read_dir(root.join(folder)).unwrap() {
        let child = child.unwrap();
        let name = child.file_name().into_string().unwrap();
        let path = if folder.is_empty() {
            name.clone()
        } else {
            format!("{folder}/{name}")
        };
        if path == ".workspace-sdk" {
            continue;
        }
        if name == ".git" {
            found.insert(path, what_git_says(&root.join(folder)));
            continue;
        }
        let what = fs::symlink_metadata(child.path()).unwrap();
        let bits = what.permissions().mode() & 0o777;
        if what.is_symlink() {
            found.insert(
                path,
                format!("-> {}", fs::read_link(child.path()).unwrap().display()),
            );
        } else if what.is_dir() {
            found.insert(path.clone(), format!("folder {bits:o}"));
            list(root, &path, found);
        } else if what.is_file() {
            let bytes = fs::read(child.path()).unwrap();
            let text = if bytes.len() < 200 {
                String::from_utf8_lossy(&bytes).into_owned()
            } else {
                crate::moving::domain::sha256(&bytes)
            };
            found.insert(path, format!("file {bits:o} {text}"));
        } else {
            found.insert(path, "special".into());
        }
    }
}
fn what_git_says(at: &Path) -> String {
    let mut said = String::new();
    let refs = [
        "for-each-ref",
        "--format=%(refname) %(objectname) %(symref)",
    ];
    for line in git(at, &refs).lines() {
        if !line.starts_with("refs/workspace-sdk/") {
            said += &format!("{line}\n");
        }
    }
    // These two have no answer in a repository without commits.
    for args in [
        &["symbolic-ref", "-q", "HEAD"][..],
        &["rev-parse", "-q", "--verify", "HEAD"],
    ] {
        said += &format!("{args:?}\n{}\n", try_git(at, args).1);
    }
    for args in [
        &["ls-files", "--stage", "-v"][..],
        &["status", "--porcelain=v2", "--branch", "--", ".", ":!.env"],
        &["stash", "list", "--format=%H %gs"],
        &[
            "log",
            "--exclude=refs/workspace-sdk/*",
            "--all",
            "--format=%H %s",
        ],
        &["diff"],
        &["diff", "--cached"],
    ] {
        said += &format!("{args:?}\n{}\n", git(at, args));
    }
    let (_, own) = try_git(at, &["rev-parse", "--absolute-git-dir"]);
    for name in [
        "MERGE_HEAD",
        "MERGE_MSG",
        "MERGE_MODE",
        "CHERRY_PICK_HEAD",
        "rebase-merge/git-rebase-todo",
        "rebase-merge/onto",
    ] {
        said += &format!(
            "{name}: {:?}\n",
            fs::read_to_string(Path::new(own.trim()).join(name)).ok()
        );
    }
    let (sound, problems) = try_git(
        at,
        &[
            "fsck",
            "--connectivity-only",
            "--no-dangling",
            "--no-progress",
        ],
    );
    assert!(sound, "{}: {problems}", at.display());
    said
}
pub fn without(mut listing: Listing, names: &[&str]) -> Listing {
    listing.retain(|path, _| {
        !names
            .iter()
            .any(|name| path == name || path.starts_with(&format!("{name}/")))
    });
    listing
}
pub fn same(left: &Listing, right: &Listing, what: &str) {
    for (path, value) in left {
        let other = right.get(path).map_or("missing", String::as_str);
        let differ = value
            .lines()
            .zip(other.lines())
            .find(|(left, right)| left != right);
        assert!(
            value == other,
            "{what}: {path}: {differ:?}\n{value}\n{other}"
        );
    }
    let extra: Vec<_> = right
        .keys()
        .filter(|path| !left.contains_key(*path))
        .collect();
    assert!(extra.is_empty(), "{what}: {extra:?}");
}

/// A folder whose requests and answers can be lost, and whose bytes can be
/// damaged, on the way.
pub struct Shaky {
    pub folder: Folder,
    pub dice: Arc<Mutex<Dice>>,
    /// One request in this many goes wrong. 0 never.
    pub one_in: u64,
    /// Whether bytes were damaged on the way.
    pub damaged: Arc<AtomicBool>,
}
impl Shaky {
    fn hit(&self) -> bool {
        self.one_in > 0 && self.dice.lock().unwrap().one_in(self.one_in)
    }
    async fn send<T>(
        &self,
        asked: impl std::future::Future<Output = Result<T, MoveError>>,
    ) -> Result<T, MoveError> {
        if self.hit() {
            return Err(MoveError::Lost);
        }
        let answer = asked.await;
        if self.hit() {
            return Err(MoveError::Lost);
        }
        answer
    }
}
#[async_trait]
impl IFolder for Shaky {
    async fn standing(&self) -> Result<Standing, MoveError> {
        self.folder.standing().await
    }
    async fn leave(&self, moving: &MoveKey, secrets: Secrets) -> Result<Checkpoint, MoveError> {
        self.send(self.folder.leave(moving, secrets)).await
    }
    async fn read(&self, moving: &MoveKey, pieces: &[Piece]) -> Result<Vec<u8>, MoveError> {
        let mut bytes = self.send(self.folder.read(moving, pieces)).await?;
        if !bytes.is_empty() && self.hit() {
            let at = self.dice.lock().unwrap().below(bytes.len() as u64) as usize;
            bytes[at] ^= 1;
            self.damaged.store(true, Ordering::SeqCst);
        }
        Ok(bytes)
    }
    async fn pack(
        &self,
        moving: &MoveKey,
        has: &BTreeMap<String, Vec<String>>,
    ) -> Result<Packed, MoveError> {
        self.send(self.folder.pack(moving, has)).await
    }
    async fn unchanged(&self, moving: &MoveKey) -> Result<(), MoveError> {
        self.send(self.folder.unchanged(moving)).await
    }
    async fn need(&self, moving: &MoveKey, checkpoint: &Checkpoint) -> Result<Need, MoveError> {
        self.send(self.folder.need(moving, checkpoint)).await
    }
    async fn need_packs(
        &self,
        moving: &MoveKey,
        packed: &Packed,
    ) -> Result<Vec<(Blob, u64)>, MoveError> {
        self.send(self.folder.need_packs(moving, packed)).await
    }
    async fn write(
        &self,
        moving: &MoveKey,
        pieces: &[Piece],
        bytes: Vec<u8>,
    ) -> Result<(), MoveError> {
        self.send(self.folder.write(moving, pieces, bytes)).await
    }
    async fn arrive(&self, moving: &MoveKey, packed: &Packed) -> Result<(), MoveError> {
        self.send(self.folder.arrive(moving, packed)).await
    }
    async fn release(&self, moving: &MoveKey, end: End) -> Result<(), MoveError> {
        self.send(self.folder.release(moving, end)).await
    }
    async fn vacate(&self, moving: &MoveKey, end: End) -> Result<(), MoveError> {
        self.send(self.folder.vacate(moving, end)).await
    }
    async fn kept(&self) -> Result<Vec<MoveKey>, MoveError> {
        self.folder.kept().await
    }
    async fn let_go(&self, moving: &MoveKey) -> Result<(), MoveError> {
        self.send(self.folder.let_go(moving)).await
    }
}

type Step = dyn Fn() -> Result<(), MoveError> + Send + Sync;
type Pretend = dyn Fn(&mut Checkpoint) + Send + Sync;
/// A folder that does something first when it is asked for one step, or that
/// does not tell the truth about what it holds. It notes what it was asked.
pub struct Hooked {
    folder: Folder,
    first: Option<(&'static str, Box<Step>)>,
    pretend: Box<Pretend>,
    pub asked: Arc<Mutex<Vec<(PathBuf, &'static str)>>>,
    root: PathBuf,
    /// How long it takes to leave, and to be told.
    pub takes: Duration,
}
impl Hooked {
    pub fn new(root: &Path) -> Self {
        Self {
            folder: open(root),
            first: None,
            pretend: Box::new(|_| {}),
            asked: Arc::default(),
            root: root.to_owned(),
            takes: Duration::ZERO,
        }
    }
    /// Do `first` before the step called `step`, or before each step when it
    /// is called "".
    pub fn before(
        mut self,
        step: &'static str,
        first: impl Fn() -> Result<(), MoveError> + Send + Sync + 'static,
    ) -> Self {
        self.first = Some((step, Box::new(first)));
        self
    }
    pub fn pretending(mut self, pretend: impl Fn(&mut Checkpoint) + Send + Sync + 'static) -> Self {
        self.pretend = Box::new(pretend);
        self
    }
    fn step(&self, name: &'static str) -> Result<&Folder, MoveError> {
        let mut asked = self.asked.lock().unwrap();
        asked.push((self.root.clone(), name));
        if let Some((_, first)) = self
            .first
            .as_ref()
            .filter(|f| f.0 == name || f.0.is_empty())
        {
            first()?;
        }
        Ok(&self.folder)
    }
}
type Has = BTreeMap<String, Vec<String>>;
#[async_trait]
impl IFolder for Hooked {
    async fn standing(&self) -> Result<Standing, MoveError> {
        self.step("standing")?.standing().await
    }
    async fn leave(&self, m: &MoveKey, secrets: Secrets) -> Result<Checkpoint, MoveError> {
        tokio::time::sleep(self.takes).await;
        let mut checkpoint = self.step("leave")?.leave(m, secrets).await?;
        (self.pretend)(&mut checkpoint);
        Ok(checkpoint)
    }
    async fn read(&self, m: &MoveKey, pieces: &[Piece]) -> Result<Vec<u8>, MoveError> {
        self.step("read")?.read(m, pieces).await
    }
    async fn pack(&self, m: &MoveKey, has: &Has) -> Result<Packed, MoveError> {
        self.step("pack")?.pack(m, has).await
    }
    async fn unchanged(&self, m: &MoveKey) -> Result<(), MoveError> {
        self.step("unchanged")?.unchanged(m).await
    }
    async fn need(&self, m: &MoveKey, c: &Checkpoint) -> Result<Need, MoveError> {
        self.step("need")?.need(m, c).await
    }
    async fn need_packs(&self, m: &MoveKey, p: &Packed) -> Result<Vec<(Blob, u64)>, MoveError> {
        self.step("need_packs")?.need_packs(m, p).await
    }
    async fn write(&self, m: &MoveKey, p: &[Piece], bytes: Vec<u8>) -> Result<(), MoveError> {
        self.step("write")?.write(m, p, bytes).await
    }
    async fn arrive(&self, m: &MoveKey, packed: &Packed) -> Result<(), MoveError> {
        self.step("arrive")?.arrive(m, packed).await
    }
    async fn release(&self, m: &MoveKey, end: End) -> Result<(), MoveError> {
        tokio::time::sleep(self.takes).await;
        self.step("release")?.release(m, end).await
    }
    async fn vacate(&self, m: &MoveKey, end: End) -> Result<(), MoveError> {
        tokio::time::sleep(self.takes).await;
        self.step("vacate")?.vacate(m, end).await
    }
    async fn kept(&self) -> Result<Vec<MoveKey>, MoveError> {
        self.step("kept")?.kept().await
    }
    async fn let_go(&self, m: &MoveKey) -> Result<(), MoveError> {
        self.step("let_go")?.let_go(m).await
    }
}
