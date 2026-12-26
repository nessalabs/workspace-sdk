//! Repositories as git itself reads and writes them, so that linked
//! worktrees, submodules and every way of storing refs look the same.
use super::disk::{open_file, present, read_small, Disk};
use crate::moving::domain::{
    every_repository_has, holds_secrets, may_be_tracked, sha256, travelling_state, travels,
    without_address, without_credentials, Blob, Change, Head, Index, LeftBehind, MoveError,
    Refusal, Repository, StateFile, Why, KEPT_REFS,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
};

/// Folders git keeps while something is under way.
/// How many folders one command is asked about, so that their names fit.
const FOLDERS_AT_ONCE: usize = 128;
const STATE_FOLDERS: [&str; 3] = ["rebase-merge", "rebase-apply", "sequencer"];

type Result<T> = std::result::Result<T, MoveError>;
/// The newest first: the commit and its message.
pub(crate) type Stashes = Vec<(String, String)>;
pub(crate) type Settings = BTreeMap<String, Vec<String>>;

/// Which way refs change.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Way<'a> {
    /// To what arrives.
    There,
    /// To what they were, when this was checked out.
    Back(Option<&'a Head>),
}

#[derive(Clone)]
pub(crate) struct Git {
    program: OsString,
}

/// Where a repository keeps its things. A linked worktree has a folder of its
/// own beside the one it shares.
struct Places {
    own: PathBuf,
    shared: PathBuf,
    format: String,
}

/// What reading a repository answers.
pub(crate) struct Read {
    pub repository: Repository,
    pub left_behind: Vec<LeftBehind>,
}

/// What someone checked out, staged or began in a repository.
pub(crate) struct OwnWork {
    /// git's files that say so, by their names there.
    pub files: BTreeMap<String, PathBuf>,
    /// Objects that maybe nothing else names.
    pub objects: BTreeSet<String>,
}

/// What changes in one repository that is there already.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct RepositoryPlan {
    pub refs: BTreeMap<String, Change<String>>,
    /// Nothing for one that stays where it is.
    pub settings: BTreeMap<String, Change<Vec<String>>>,
    /// `None` when the source did not change them, or for one that stays where
    /// it is: there they are only added to.
    pub stashes: Option<Change<Stashes>>,
}

fn failed(output: &Output) -> MoveError {
    let text = String::from_utf8_lossy(&output.stderr);
    MoveError::Git(text.trim().chars().take(500).collect())
}
fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|error| {
        Refusal::Name(
            String::from_utf8_lossy(error.as_bytes())
                .chars()
                .take(200)
                .collect(),
        )
        .into()
    })
}
/// The names in what `git ls-files --stage -z` lists.
fn names_of(listing: &[u8]) -> impl Iterator<Item = String> + '_ {
    let lines = listing.split(|byte| *byte == 0);
    lines.filter(|line| !line.is_empty()).map(|line| {
        let name = line.splitn(2, |byte| *byte == b'\t').nth(1);
        String::from_utf8_lossy(name.unwrap_or_default()).into_owned()
    })
}
/// Whether one of `names` is in `folder`.
fn any_in(names: &BTreeSet<Vec<u8>>, folder: &str) -> bool {
    let start = format!("{folder}/").into_bytes();
    let next = names.range(start.clone()..).next();
    next.is_some_and(|name| name.starts_with(&start))
}
fn is_oid(word: &str) -> bool {
    matches!(word.len(), 40 | 64) && word.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Git {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
        }
    }
    fn command(&self, at: &Path) -> Command {
        let mut command = Command::new(&self.program);
        for (key, _) in env::vars_os() {
            if key.to_str().is_some_and(|key| key.starts_with("GIT_")) {
                command.env_remove(key);
            }
        }
        command
            .current_dir(at)
            // A folder that is no repository is not looked for further up.
            .env("GIT_CEILING_DIRECTORIES", at.parent().unwrap_or(at))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("LC_ALL", "C")
            .env("GIT_COMMITTER_NAME", "Workspace SDK")
            .env("GIT_COMMITTER_EMAIL", "move@workspace.invalid")
            .stderr(Stdio::piped())
            .env("GIT_LITERAL_PATHSPECS", "1")
            .arg("--no-pager");
        for setting in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "core.untrackedCache=false",
            // It would run a program that a file of the project can name.
            "log.showSignature=false",
            "gc.auto=0",
            "maintenance.auto=false",
        ] {
            command.args(["-c", setting]);
        }
        command
    }
    fn finish(command: &mut Command, input: &[u8]) -> Result<Output> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| MoveError::Git(error.to_string()))?;
        let mut stdin = child.stdin.take();
        // Written beside the reading: either side may fill its pipe first.
        thread::scope(|scope| {
            scope.spawn(|| {
                if let Some(mut stdin) = stdin.take() {
                    // One that ends early says why itself.
                    let _ = stdin.write_all(input);
                }
            });
            child
                .wait_with_output()
                .map_err(|error| MoveError::Git(error.to_string()))
        })
    }
    fn ask(&self, at: &Path, args: &[&str], input: &[u8]) -> Result<Output> {
        Self::finish(self.command(at).args(args), input)
    }
    fn run(&self, at: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        let output = self.ask(at, args, input)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(failed(&output))
        }
    }
    fn lines(&self, at: &Path, args: &[&str]) -> Result<Vec<String>> {
        Ok(text(self.run(at, args, b"")?)?
            .lines()
            .map(str::to_owned)
            .collect())
    }
    /// The names a command lists, each ended by a NUL.
    fn names(&self, at: &Path, args: &[&str]) -> Result<Vec<Vec<u8>>> {
        Ok(self
            .run(at, args, b"")?
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    }

    /// Whether `folder` is the top of a repository.
    pub fn is_repository(folder: &Path) -> Result<bool> {
        match present(&folder.join(".git"))? {
            None => Ok(false),
            Some(found) if found.is_symlink() => {
                Err(Refusal::Repository(folder.to_string_lossy().into_owned()).into())
            }
            Some(_) => Ok(true),
        }
    }
    fn places(&self, at: &Path) -> Result<Places> {
        let lines = self
            .lines(
                at,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-dir",
                    "--git-common-dir",
                    "--show-object-format",
                ],
            )
            .map_err(|error| Refusal::Repository(format!("{}: {error}", at.display())))?;
        let [own, shared, format] = lines.as_slice() else {
            return Err(Refusal::Repository(at.to_string_lossy().into_owned()).into());
        };
        Ok(Places {
            own: own.into(),
            shared: shared.into(),
            format: format.clone(),
        })
    }

    /// The paths git ignores in the repository at `at`: a whole folder where
    /// everything in it is.
    pub fn ignored(&self, at: &Path) -> Result<BTreeSet<Vec<u8>>> {
        self.ignored_in(at, &[])
    }
    /// The same in some `folders` of it, or in all of it when none is named.
    /// Names begin at the repository. git can list the folders themselves too.
    fn ignored_in(&self, at: &Path, folders: &[String]) -> Result<BTreeSet<Vec<u8>>> {
        let mut args = vec![
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "--",
        ];
        args.extend(folders.iter().map(String::as_str));
        let names = self.names(at, &args)?;
        Ok(names
            .into_iter()
            .map(|mut name| {
                if name.ends_with(b"/") {
                    name.pop();
                }
                name
            })
            .collect())
    }
    /// What stays when secrets travel. Secrets are not among it. A folder is
    /// only when a rule names it or one it is in. Where each thing in it is
    /// ignored for itself, those things are named instead, so that the other
    /// machine can tell a secret that was deleted from one that stayed.
    ///
    /// Asks git at most twice for each level of such folders in each other, and
    /// once more for every [`FOLDERS_AT_ONCE`] of them.
    pub fn ignored_but_secrets(&self, at: &Path) -> Result<BTreeSet<Vec<u8>>> {
        let mut left = BTreeSet::new();
        let mut listed = self.ignored(at)?;
        let mut new = listed.clone();
        while !new.is_empty() {
            let mut folders = BTreeSet::new();
            for name in std::mem::take(&mut new) {
                // The walk refuses such a name where it matters.
                let Ok(path) = String::from_utf8(name.clone()) else {
                    left.insert(name);
                    continue;
                };
                let is_folder = present(&at.join(&path))?.is_some_and(|found| found.is_dir());
                if holds_secrets(&path, is_folder) {
                    continue;
                }
                if is_folder {
                    folders.insert(path);
                } else {
                    left.insert(name);
                }
            }
            let named = self.named_by_a_rule(at, &folders)?;
            let mut untold = Vec::new();
            for folder in folders {
                if named.contains(&folder) {
                    left.insert(folder.into_bytes());
                } else if !any_in(&listed, &folder) {
                    // Other versions of git have told what is in it already.
                    untold.push(folder);
                }
            }
            for some in untold.chunks(FOLDERS_AT_ONCE) {
                let asked: Vec<String> = some.iter().map(|folder| format!("{folder}/")).collect();
                new.extend(self.ignored_in(at, &asked)?);
            }
            new.retain(|name| !listed.contains(name));
            for folder in untold.into_iter().filter(|folder| !any_in(&new, folder)) {
                left.insert(folder.into_bytes());
            }
            listed.extend(new.iter().cloned());
        }
        Ok(left)
    }
    /// Those of `folders` that a rule names, or that are in one it names.
    fn named_by_a_rule(&self, at: &Path, folders: &BTreeSet<String>) -> Result<BTreeSet<String>> {
        if folders.is_empty() {
            return Ok(BTreeSet::new());
        }
        // This command takes no literal names. After "./" none is special.
        let asked: String = folders.iter().map(|path| format!("./{path}\0")).collect();
        let mut command = self.command(at);
        command.env("GIT_LITERAL_PATHSPECS", "0").args([
            "check-ignore",
            "-z",
            "--no-index",
            "--stdin",
        ]);
        let answer = Self::finish(&mut command, asked.as_bytes())?;
        match answer.status.code() {
            Some(0 | 1) => Ok(text(answer.stdout)?
                .split_terminator('\0')
                .filter_map(|path| path.strip_prefix("./"))
                .map(str::to_owned)
                .collect()),
            _ => Err(failed(&answer)),
        }
    }
    /// The files of the commit that is checked out, each with the object it is
    /// there. The index is not asked: it can be told to say nothing.
    pub fn committed(&self, at: &Path) -> Result<BTreeMap<Vec<u8>, String>> {
        let head = ["rev-parse", "-q", "--verify", "HEAD^{commit}"];
        if !self.ask(at, &head, b"")?.status.success() {
            return Ok(BTreeMap::new());
        }
        let listed = self.names(at, &["ls-tree", "-r", "-z", "HEAD"])?;
        Ok(listed
            .iter()
            .filter_map(|line| {
                let (what, name) = line.split_at(line.iter().position(|byte| *byte == b'\t')?);
                let object = std::str::from_utf8(what).ok()?.split(' ').nth(2)?;
                Some((name[1..].to_vec(), object.to_owned()))
            })
            .collect())
    }
    /// The object the bytes of the file `file` are, before any filter.
    pub fn object_of(&self, at: &Path, file: &Path) -> Result<String> {
        let bytes = read_small(file)?.unwrap_or_default();
        let answer = self.run(at, &["hash-object", "--stdin"], &bytes)?;
        Ok(text(answer)?.trim().to_owned())
    }

    /// Read the repository at `at`, which is `path` in the folder. Its own
    /// files that travel are kept in `keep`, each named by its contents.
    pub fn read(&self, at: &Path, path: &str, keep: &Path, disk: &Disk) -> Result<Read> {
        let places = self.places(at)?;
        for lock in [
            places.own.join("index.lock"),
            places.own.join("HEAD.lock"),
            places.shared.join("packed-refs.lock"),
            places.shared.join("config.lock"),
        ] {
            if present(&lock)?.is_some() {
                return Err(MoveError::Busy(format!("git holds {}", lock.display())));
            }
        }
        let mut left_behind = Vec::new();
        let named = |name: &str| {
            if path.is_empty() {
                format!(".git/{name}")
            } else {
                format!("{path}/.git/{name}")
            }
        };
        let settings = self.settings(at, |key, why| {
            left_behind.push(LeftBehind {
                path: named(&format!("config:{}", without_address(key))),
                why,
            });
        })?;
        if has_hooks(&places.shared.join("hooks"))? {
            left_behind.push(LeftBehind {
                path: named("hooks"),
                why: Why::Hook,
            });
        }
        let head = self.head(at)?;
        let mut state = Vec::new();
        let mut words = BTreeSet::new();
        for (name, file) in state_files(&places)? {
            let bytes = read_small(&file)?.unwrap_or_default();
            words.extend(
                String::from_utf8_lossy(&bytes)
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|word| is_oid(word))
                    .map(str::to_owned),
            );
            state.push(StateFile {
                path: name,
                blob: keep_bytes(keep, &bytes, disk)?,
            });
        }
        let shallow = read_small(&places.shared.join("shallow"))?
            .filter(|bytes| !bytes.is_empty())
            .map(|bytes| keep_bytes(keep, &bytes, disk))
            .transpose()?;
        let repository = Repository {
            path: path.to_owned(),
            head,
            refs: self.refs(at)?,
            stashes: self.stashes(at)?,
            index: self.index(at, &places, keep, disk)?,
            state,
            settings,
            named_objects: self.existing(at, &words)?.into_iter().collect(),
            shallow,
            format: places.format,
        };
        Ok(Read {
            repository,
            left_behind,
        })
    }

    /// Every travelling setting, as it travels.
    fn settings(&self, at: &Path, mut stays: impl FnMut(&str, Why)) -> Result<Settings> {
        let listed = self.run(
            at,
            &["config", "--local", "--no-includes", "--null", "--list"],
            b"",
        )?;
        let mut listed = text(listed)?;
        if listed
            .split('\0')
            .any(|item| item == "extensions.worktreeconfig\ntrue")
        {
            // Sparse checkouts say so in a file of the worktree's own.
            listed += &text(self.run(
                at,
                &["config", "--worktree", "--no-includes", "--null", "--list"],
                b"",
            )?)?;
        }
        let mut settings = Settings::new();
        for item in listed.split('\0').filter(|item| !item.is_empty()) {
            let (key, value) = item.split_once('\n').unwrap_or((item, "true"));
            if key == "extensions.partialclone"
                || (key.starts_with("remote.") && key.ends_with(".promisor") && value != "false")
            {
                return Err(Refusal::PartialClone(at.to_string_lossy().into_owned()).into());
            }
            if !travels(key) {
                if !every_repository_has(key) {
                    stays(key, Why::Setting);
                }
                continue;
            }
            let travelling = without_credentials(key, value);
            if travelling.as_deref() != Some(value) {
                stays(key, Why::Credential);
            }
            if let Some(value) = travelling {
                settings.entry(key.to_owned()).or_default().push(value);
            }
        }
        Ok(settings)
    }
    fn head(&self, at: &Path) -> Result<Head> {
        let output = self.ask(at, &["symbolic-ref", "-q", "HEAD"], b"")?;
        if output.status.success() {
            return Ok(Head::Branch(text(output.stdout)?.trim().to_owned()));
        }
        let commit = self.run(at, &["rev-parse", "--verify", "HEAD"], b"")?;
        Ok(Head::Commit(text(commit)?.trim().to_owned()))
    }
    /// The value of each ref, or `ref: ` and the one it stands for.
    pub fn refs(&self, at: &Path) -> Result<BTreeMap<String, String>> {
        let listed = self.lines(
            at,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname) %(symref)",
            ],
        )?;
        Ok(listed
            .iter()
            .filter_map(|line| {
                let mut words = line.split(' ');
                let (name, object) = (words.next()?, words.next()?);
                let follows = words.next().unwrap_or_default();
                let value = if follows.is_empty() {
                    object.to_owned()
                } else {
                    format!("ref: {follows}")
                };
                (name != "refs/stash" && !name.starts_with(KEPT_REFS))
                    .then(|| (name.to_owned(), value))
            })
            .collect())
    }
    fn stashes(&self, at: &Path) -> Result<Stashes> {
        let output = self.ask(at, &["rev-parse", "-q", "--verify", "refs/stash"], b"")?;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        let listed = text(self.run(at, &["stash", "list", "--format=%H %gs"], b"")?)?;
        let stashes: Vec<_> = listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(commit, message)| (commit.to_owned(), message.to_owned()))
            .collect();
        if stashes.is_empty() {
            // Kept without a log, so there is only the newest.
            return Ok(vec![(
                text(output.stdout)?.trim().to_owned(),
                "stash".into(),
            )]);
        }
        Ok(stashes)
    }
    fn index(&self, at: &Path, places: &Places, keep: &Path, disk: &Disk) -> Result<Option<Index>> {
        let file = places.own.join("index");
        if present(&file)?.is_none() {
            return Ok(None);
        }
        // Made whole in a copy: part of it can be in a file beside it.
        disk.step("index copy")?;
        let copy = keep.join("index.copy");
        disk.remove(&copy)?;
        fs::copy(&file, &copy)?;
        let with_copy = |args: &[&str]| {
            let output = Self::finish(
                self.command(at).env("GIT_INDEX_FILE", &copy).args(args),
                b"",
            )?;
            output
                .status
                .success()
                .then_some(output.stdout.clone())
                .ok_or_else(|| failed(&output))
        };
        with_copy(&[
            "update-index",
            "--no-split-index",
            "--no-untracked-cache",
            "--no-fsmonitor",
        ])?;
        let listing = with_copy(&["ls-files", "--stage", "-v", "-z"])?;
        if let Some(name) = names_of(&listing).find(|name| !may_be_tracked(name)) {
            return Err(Refusal::Name(name).into());
        }
        let bytes = read_small(&copy)?.unwrap_or_default();
        disk.remove(&copy)?;
        Ok(Some(Index {
            listing: sha256(&listing),
            file: keep_bytes(keep, &bytes, disk)?,
        }))
    }
    /// Those of `objects` that are here.
    pub fn existing(&self, at: &Path, objects: &BTreeSet<String>) -> Result<BTreeSet<String>> {
        if objects.is_empty() {
            return Ok(BTreeSet::new());
        }
        let input = objects.iter().map(|o| format!("{o}\n")).collect::<String>();
        let format = "--batch-check=%(objectname) %(objecttype)";
        let found = text(self.run(at, &["cat-file", format], input.as_bytes())?)?;
        Ok(found
            .lines()
            .filter(|line| !line.ends_with(" missing"))
            .filter_map(|line| line.split(' ').next())
            .map(str::to_owned)
            .collect())
    }

    /// Write a pack of everything `repository` needs beyond `has` to `to`, or
    /// answer `false` when that is nothing.
    pub fn pack(
        &self,
        at: &Path,
        repository: &Repository,
        has: &[String],
        to: &Path,
    ) -> Result<bool> {
        let has = has.iter().filter(|o| is_oid(o)).cloned().collect();
        let mut input = String::new();
        for tip in repository.tips() {
            input.push_str(tip);
            input.push('\n');
        }
        for object in self.existing(at, &has)? {
            input.push_str(&format!("^{object}\n"));
        }
        let mut command = self.command(at);
        command.args([
            "pack-objects",
            "--revs",
            "--stdout",
            "--thin",
            "--delta-base-offset",
            "-q",
        ]);
        if repository.index.is_some() {
            command.arg("--indexed-objects");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(File::create(to)?)
            .spawn()
            .map_err(|error| MoveError::Git(error.to_string()))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|error| MoveError::Git(error.to_string()))?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        // A pack's header ends with the number of objects.
        let mut header = [0; 12];
        std::io::Read::read_exact(&mut open_file(to)?, &mut header)?;
        Ok(header[8..] != [0; 4])
    }

    /// Make an empty repository.
    pub fn create(&self, at: &Path, format: &str, disk: &Disk) -> Result<()> {
        disk.step("git init")?;
        let format = format!("--object-format={format}");
        self.run(at, &["init", "-q", "--template=", &format], b"")
            .map(drop)
    }
    /// Take in the objects of `pack`. They change nothing until a ref names
    /// them.
    pub fn unpack(&self, at: &Path, pack: &Path, disk: &Disk) -> Result<()> {
        disk.step("git unpack")?;
        let output = self
            .command(at)
            .args(["index-pack", "--stdin", "--fix-thin"])
            .stdin(open_file(pack)?)
            .stdout(Stdio::piped())
            .output()
            .map_err(|error| MoveError::Git(error.to_string()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(failed(&output))
        }
    }
    /// Make sure every object `repository` needs is here.
    pub fn complete(&self, at: &Path, repository: &Repository, kept: &Path) -> Result<()> {
        let tips = repository
            .tips()
            .iter()
            .map(|tip| format!("{tip}\n"))
            .collect::<String>();
        self.run(
            at,
            &[
                "rev-list",
                "--objects",
                "--quiet",
                "--stdin",
                "--not",
                "--all",
            ],
            tips.as_bytes(),
        )?;
        let Some(index) = &repository.index else {
            return Ok(());
        };
        let file = kept.join(&index.file.sha256);
        let mut command = self.command(at);
        command
            .env("GIT_INDEX_FILE", &file)
            .args(["ls-files", "--stage", "-z"]);
        let output = Self::finish(&mut command, b"")?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        // A later `git checkout` or `reset` writes and deletes what the index
        // names.
        if names_of(&output.stdout).any(|name| !may_be_tracked(&name)) {
            return Err(MoveError::InvalidInput(
                "what is staged names a place outside".into(),
            ));
        }
        let staged: BTreeSet<String> = output
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|line| std::str::from_utf8(line.split(|b| *b == b'\t').next()?).ok())
            .filter(|line| !line.starts_with("160000 "))
            .filter_map(|line| line.split(' ').nth(1))
            .map(str::to_owned)
            .collect();
        if self.existing(at, &staged)? != staged {
            return Err(MoveError::Damaged("staged files are missing".into()));
        }
        Ok(())
    }

    /// Bring refs from what they are to what `changes` says, or back. A new
    /// branch that someone switched this folder to meanwhile stays.
    pub fn change_refs(
        &self,
        at: &Path,
        changes: &BTreeMap<String, Change<String>>,
        way: Way<'_>,
        disk: &Disk,
    ) -> Result<()> {
        let now = self.refs(at)?;
        let back = way != Way::There;
        let mut needed = BTreeSet::new();
        if let Way::Back(before) = way {
            needed = self.checked_out_elsewhere(at)?;
            // It may have been on a branch that had no commit yet.
            let own = self.head(at)?;
            if before != Some(&own) {
                if let Head::Branch(own) = own {
                    let new = changes.get(&own).is_some_and(|c| c.from.is_none());
                    needed.extend(new.then_some(own));
                }
            }
        }
        // Git keeps no `a` beside an `a/b`.
        let taken = |name: &str| {
            let blocks = |one: &str, other: &str| {
                other
                    .strip_prefix(one)
                    .is_some_and(|rest| rest.starts_with('/'))
            };
            now.keys().any(|other| {
                let goes = !needed.contains(other)
                    && changes
                        .get(other)
                        .is_some_and(|c| c.from.is_none() && c.to.as_ref() == now.get(other));
                !goes && (blocks(name, other) || blocks(other, name))
            })
        };
        let (mut gone, mut set, mut follow) = (String::new(), String::new(), Vec::new());
        for (name, change) in changes {
            let (from, to) = if back {
                (&change.to, &change.from)
            } else {
                (&change.from, &change.to)
            };
            let is = now.get(name);
            if is == to.as_ref() {
                continue;
            }
            if back && (needed.contains(name) || (to.is_some() && taken(name))) {
                // Someone else needs it as it is now.
                continue;
            }
            if is != from.as_ref() {
                if back {
                    // Someone else's change since then stays.
                    continue;
                }
                return Err(Refusal::ChangedOnBoth(name.clone()).into());
            }
            // Each ref goes from its old value to its new one in one step, so a
            // crash leaves one of the two.
            match (is, to) {
                (_, Some(to)) if to.starts_with("ref: ") => follow.push((name, to)),
                (Some(old), to) if old.starts_with("ref: ") => match to {
                    Some(to) => set.push_str(&format!("update {name}\0{to}\0\0")),
                    None => {
                        disk.step("git ref")?;
                        self.run(at, &["symbolic-ref", "-d", name], b"")?;
                    }
                },
                (Some(old), None) => gone.push_str(&format!("delete {name}\0{old}\0")),
                (Some(old), Some(to)) => set.push_str(&format!("update {name}\0{to}\0{old}\0")),
                (None, Some(to)) => set.push_str(&format!("create {name}\0{to}\0")),
                (None, None) => {}
            }
        }
        // First what goes: `a` has to be gone before `a/b` can be made.
        for batch in [gone, set] {
            if !batch.is_empty() {
                disk.step("git refs")?;
                self.run(
                    at,
                    &["update-ref", "--no-deref", "--stdin", "-z", "-m", "moved"],
                    batch.as_bytes(),
                )?;
            }
        }
        for (name, to) in follow {
            disk.step("git ref")?;
            let target = to.strip_prefix("ref: ").unwrap_or(to);
            self.run(at, &["symbolic-ref", name, target], b"")?;
        }
        Ok(())
    }
    /// Whether each of `changes` is what it was before.
    pub fn has_refs(&self, at: &Path, changes: &BTreeMap<String, Change<String>>) -> Result<bool> {
        let now = self.refs(at)?;
        Ok(changes
            .iter()
            .all(|(name, change)| now.get(name) == change.from.as_ref()))
    }
    /// Bring the stashes of a copy to what `change` says.
    pub fn change_stashes(&self, at: &Path, change: &Change<Stashes>, disk: &Disk) -> Result<()> {
        let is = self.stashes(at)?;
        if is != change.from.clone().unwrap_or_default() {
            return Err(Refusal::ChangedOnBoth("refs/stash".into()).into());
        }
        if let Some((newest, _)) = is.first() {
            disk.step("git stash")?;
            self.run(at, &["update-ref", "-d", "refs/stash", newest], b"")?;
        }
        self.store_stashes(at, change.to.iter().flatten(), disk)
    }
    /// Put those of `stashes` that are not here on top of the ones that are.
    /// Other worktrees made some of them, so none goes. It can be repeated.
    pub fn add_stashes(&self, at: &Path, stashes: &Stashes, disk: &Disk) -> Result<()> {
        let here = self.stashes(at)?;
        let missing = stashes
            .iter()
            .filter(|(commit, _)| !here.iter().any(|(own, _)| own == commit));
        self.store_stashes(at, missing, disk)
    }
    /// The newest come first, and are stored last.
    fn store_stashes<'a>(
        &self,
        at: &Path,
        stashes: impl Iterator<Item = &'a (String, String)>,
        disk: &Disk,
    ) -> Result<()> {
        let stashes: Vec<_> = stashes.collect();
        for (commit, message) in stashes.into_iter().rev() {
            disk.step("git stash")?;
            self.run(at, &["stash", "store", "-q", "-m", message, commit], b"")?;
        }
        Ok(())
    }
    /// Bring settings to what `changes` says. The others stay as they are
    /// written, with their credentials.
    pub fn change_settings(
        &self,
        at: &Path,
        changes: &BTreeMap<String, Change<Vec<String>>>,
        disk: &Disk,
    ) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let now = self.settings(at, |_, _| {})?;
        if let Some((key, _)) = changes
            .iter()
            .find(|(key, change)| now.get(*key) != change.from.as_ref())
        {
            return Err(Refusal::ChangedOnBoth(key.clone()).into());
        }
        let places = self.places(at)?;
        let file = places.shared.join("config");
        // A sparse checkout is written in the second one, which wins.
        let mut files = Vec::new();
        for file in [&file, &places.own.join("config.worktree")] {
            if present(file)?.is_some() {
                let name = file.to_str().map(str::to_owned);
                files.push(name.ok_or_else(|| Refusal::Name(file.to_string_lossy().into()))?);
            }
        }
        let mut added = String::new();
        for (key, change) in changes {
            for name in files.iter().filter(|_| change.from.is_some()) {
                disk.step("git config")?;
                let output = self.ask(at, &["config", "--file", name, "--unset-all", key], b"")?;
                // 5: it is not in this file.
                if !output.status.success() && output.status.code() != Some(5) {
                    return Err(failed(&output));
                }
            }
            for value in change.to.iter().flatten() {
                added.push_str(&written(key, value));
            }
        }
        disk.step("git config")?;
        let mut bytes = read_small(&file)?.unwrap_or_default();
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(added.as_bytes());
        let mode = fs::metadata(&file)?.permissions();
        disk.save(&file, &bytes)?;
        Ok(fs::set_permissions(&file, mode)?)
    }
    /// Bring unfinished work, the index and what is checked out to
    /// what `wanted` says. The bytes are in `kept`.
    pub fn check_out(
        &self,
        at: &Path,
        wanted: &Repository,
        kept: &Path,
        disk: &Disk,
    ) -> Result<()> {
        let places = self.places(at)?;
        // All of it goes first: what was a file on one machine can be a folder
        // on the other.
        for (_, file) in state_files(&places)? {
            disk.remove(&file)?;
        }
        for folder in STATE_FOLDERS {
            disk.remove(&places.own.join(folder))?;
        }
        for file in &wanted.state {
            let to = places.of_state(&file.path);
            if let Some(folder) = to.parent() {
                fs::create_dir_all(folder)?;
            }
            disk.save(&to, &kept_bytes(kept, &file.blob)?)?;
        }
        let index = places.own.join("index");
        match &wanted.index {
            Some(wanted) => disk.save(&index, &kept_bytes(kept, &wanted.file)?)?,
            None => disk.remove(&index)?,
        }
        disk.step("git head")?;
        match &wanted.head {
            Head::Branch(branch) => self.run(at, &["symbolic-ref", "HEAD", branch], b"")?,
            Head::Commit(commit) => self.run(
                at,
                &["update-ref", "--no-deref", "-m", "moved", "HEAD", commit],
                b"",
            )?,
        };
        Ok(())
    }
    /// Set where the history is cut. Nothing says it is not cut at all.
    fn cut_at(&self, at: &Path, shallow: &[u8], disk: &Disk) -> Result<()> {
        let file = self.places(at)?.shared.join("shallow");
        if shallow.is_empty() {
            disk.remove(&file)
        } else if read_small(&file)?.as_deref() == Some(shallow) {
            Ok(())
        } else {
            disk.save(&file, shallow)
        }
    }
    /// Where the history here is cut now that `other`'s commits are here too:
    /// at each commit where one of the two was cut and a parent is still
    /// missing.
    pub fn join_cuts(&self, at: &Path, other: &[u8], disk: &Disk) -> Result<()> {
        let own = read_small(&self.places(at)?.shared.join("shallow"))?.unwrap_or_default();
        let cuts: BTreeSet<String> = [own.as_slice(), other]
            .iter()
            .flat_map(|cuts| cuts.split(|byte| *byte == b'\n'))
            .filter_map(|line| std::str::from_utf8(line).ok())
            .filter(|line| is_oid(line))
            .map(str::to_owned)
            .collect();
        let mut left = String::new();
        for commit in self.existing(at, &cuts)? {
            let parents = self
                .lines(at, &["cat-file", "commit", &commit])?
                .into_iter()
                .take_while(|line| !line.is_empty())
                .filter_map(|line| line.strip_prefix("parent ").map(str::to_owned))
                .collect::<BTreeSet<_>>();
            if self.existing(at, &parents)? != parents {
                left += &format!("{commit}\n");
            }
        }
        self.cut_at(at, left.as_bytes(), disk)
    }
    /// Whether other worktrees share this repository's branches and stashes.
    pub fn is_shared(&self, at: &Path) -> Result<bool> {
        let listed = self.lines(at, &["worktree", "list", "--porcelain"])?;
        // One whose folder was deleted is still listed, and nobody needs it.
        let count = |word: &str| listed.iter().filter(|line| line.starts_with(word)).count();
        Ok(count("worktree ") > 1 + count("prunable"))
    }

    /// The branches that other worktrees of the same repository have checked
    /// out. Also one whose folder is not where it was: it may only have been
    /// renamed, or be on a disk that is not there now.
    pub fn checked_out_elsewhere(&self, at: &Path) -> Result<BTreeSet<String>> {
        // One whose `.git` is kept elsewhere is listed by where that is.
        let own = [
            fs::canonicalize(at)?,
            fs::canonicalize(self.places(at)?.own)?,
        ];
        let mut elsewhere = BTreeSet::new();
        let mut here = false;
        for line in self.lines(at, &["worktree", "list", "--porcelain"])? {
            if let Some(path) = line.strip_prefix("worktree ") {
                here = fs::canonicalize(path).is_ok_and(|path| own.contains(&path));
            } else if let Some(branch) = line.strip_prefix("branch ").filter(|_| !here) {
                elsewhere.insert(branch.to_owned());
            }
        }
        Ok(elsewhere)
    }
    /// Keep `objects` from being cleaned up, under `name`. Done again, it only
    /// adds.
    pub fn protect(
        &self,
        at: &Path,
        name: &str,
        objects: &BTreeSet<&str>,
        disk: &Disk,
    ) -> Result<()> {
        let batch = objects
            .iter()
            .map(|object| format!("update {KEPT_REFS}{name}/{object}\0{object}\0\0"))
            .collect::<String>();
        disk.step("git protect")?;
        self.run(at, &["update-ref", "--stdin", "-z"], batch.as_bytes())
            .map(drop)
    }
    /// What someone checked out or staged at `at`, where that is neither what
    /// `known` say nor a mix of them. What cannot be told is taken for
    /// someone's.
    ///
    /// # Errors
    /// [`MoveError::Busy`] when git is in the middle of something there.
    pub fn own_work(
        &self,
        at: &Path,
        known: [&Repository; 2],
        look: &Path,
        disk: &Disk,
    ) -> Result<Option<OwnWork>> {
        let now = match self.read(at, "", look, disk) {
            Ok(read) => Some(read.repository),
            Err(error @ (MoveError::Busy(_) | MoveError::Disk(_))) => return Err(error),
            Err(_) => None,
        };
        let listing = |r: &Repository| r.index.as_ref().map(|index| index.listing.clone());
        let is_known = now.as_ref().is_some_and(|now| {
            known.iter().any(|r| r.head == now.head)
                && (now.index.is_none() || known.iter().any(|r| listing(r) == listing(now)))
                && now
                    .state
                    .iter()
                    .all(|file| known.iter().any(|r| r.state.contains(file)))
        });
        if is_known {
            return Ok(None);
        }
        let places = self.places(at)?;
        let mut files = state_files(&places)?;
        for name in ["HEAD", "index"] {
            files.insert(name.to_owned(), places.own.join(name));
        }
        let mut objects = BTreeSet::new();
        if let Some(now) = now {
            if let Head::Commit(commit) = now.head {
                objects.insert(commit);
            }
            let committed: BTreeSet<_> = self.committed(at)?.into_values().collect();
            for line in self.names(at, &["ls-files", "--stage", "-z"])? {
                let line = String::from_utf8_lossy(&line).into_owned();
                let mut words = line.split(' ');
                if let (Some(mode), Some(object)) = (words.next(), words.next()) {
                    if mode != "160000" && !committed.contains(object) {
                        objects.insert(object.to_owned());
                    }
                }
            }
        }
        Ok(Some(OwnWork { files, objects }))
    }
    pub fn unprotect(&self, at: &Path, name: &str, disk: &Disk) -> Result<()> {
        let refs = self.lines(
            at,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("{KEPT_REFS}{name}/"),
            ],
        )?;
        let batch = refs
            .iter()
            .map(|name| format!("delete {name}\0\0"))
            .collect::<String>();
        disk.step("git unprotect")?;
        self.run(at, &["update-ref", "--stdin", "-z"], batch.as_bytes())
            .map(drop)
    }
}

impl Places {
    /// Where a travelling file of git's own is.
    fn of_state(&self, name: &str) -> PathBuf {
        if name == "info/exclude" {
            self.shared.join(name)
        } else {
            self.own.join(name)
        }
    }
}

/// A setting as git writes it.
fn written(key: &str, value: &str) -> String {
    let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
    let (section, rest) = key.split_once('.').unwrap_or((key, ""));
    let value = quoted(value).replace('\n', "\\n").replace('\t', "\\t");
    match rest.rsplit_once('.') {
        Some((name, last)) => format!("[{section} \"{}\"]\n\t{last} = \"{value}\"\n", quoted(name)),
        None => format!("[{section}]\n\t{rest} = \"{value}\"\n"),
    }
}

/// The files of git's own that travel and are there, by name.
fn state_files(places: &Places) -> Result<BTreeMap<String, PathBuf>> {
    let mut found = BTreeMap::new();
    for child in fs::read_dir(&places.own)? {
        if let Some(name) = child?
            .file_name()
            .to_str()
            .filter(|name| travelling_state(name))
        {
            found.insert(name.to_owned(), places.own.join(name));
        }
    }
    for name in ["info/exclude", "info/sparse-checkout"] {
        let file = places.of_state(name);
        if present(&file)?.is_some() {
            found.insert(name.to_owned(), file);
        }
    }
    let mut folders: Vec<String> = STATE_FOLDERS.map(str::to_owned).into();
    while let Some(folder) = folders.pop() {
        let path = places.own.join(&folder);
        if present(&path)?.is_none_or(|found| !found.is_dir()) {
            continue;
        }
        for child in fs::read_dir(&path)? {
            let child = child?;
            let name = child
                .file_name()
                .into_string()
                .map_err(|name| Refusal::Name(name.to_string_lossy().into_owned()))?;
            let name = format!("{folder}/{name}");
            if child.file_type()?.is_dir() {
                folders.push(name);
            } else {
                found.insert(name, child.path());
            }
        }
    }
    found.retain(|_, file| fs::symlink_metadata(file).is_ok_and(|found| found.is_file()));
    Ok(found)
}
fn has_hooks(folder: &Path) -> Result<bool> {
    match present(folder)? {
        Some(found) if found.is_symlink() => return Ok(true),
        Some(found) if found.is_dir() => {}
        _ => return Ok(false),
    }
    for child in fs::read_dir(folder)? {
        if Path::new(&child?.file_name()).extension() != Some(OsStr::new("sample")) {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Keep `bytes` in the folder `keep` under their name.
fn keep_bytes(keep: &Path, bytes: &[u8], disk: &Disk) -> Result<Blob> {
    let blob = Blob {
        sha256: sha256(bytes),
        size: bytes.len() as u64,
    };
    let to = keep.join(&blob.sha256);
    if present(&to)?.is_none() {
        disk.save(&to, bytes)?;
    }
    Ok(blob)
}
/// The bytes kept under `blob`'s name.
pub(crate) fn kept_bytes(kept: &Path, blob: &Blob) -> Result<Vec<u8>> {
    let bytes = read_small(&kept.join(&blob.sha256))?
        .ok_or_else(|| MoveError::InvalidInput("not everything was received".into()))?;
    if sha256(&bytes) != blob.sha256 {
        return Err(MoveError::Damaged(blob.sha256.clone()));
    }
    Ok(bytes)
}
