//! The breakages that were asked for by name, and the rules one by one.
use super::lab::*;
use crate::moving::{
    Decision, FileMoveRecords, IFolder, IMoveRecords, LeftBehind, MoveError, Refusal, Standing, Why,
};
use std::{
    fs, io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

/// Everything the lab's tests put behind.
async fn left_behind(root: &Path) -> Vec<(String, Why)> {
    let folder = open(root);
    let checkpoint = folder.leave(&key("look-only")).await.unwrap();
    folder.release(&key("look-only")).await.unwrap();
    checkpoint
        .left_behind
        .into_iter()
        .map(|LeftBehind { path, why }| (path, why))
        .collect()
}

#[tokio::test]
async fn a_folder_goes_there_and_comes_back() {
    let lab = Lab::new();
    write(&lab.a, "src/main.rs", "fn main() {}");
    let before = listing(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    same(&before, &listing(&lab.b), "there");
    assert_eq!(open(&lab.a).work().unwrap_err(), MoveError::Away);
    drop(open(&lab.b).work().unwrap());
    write(&lab.b, "src/main.rs", "fn main() { changed() }");
    let before = listing(&lab.b);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "back");
    drop(open(&lab.a).work().unwrap());
    // What was replaced is kept until someone lets it go.
    assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
    let old = lab.a.join(".workspace-sdk/move/moves/move-two/old");
    assert_eq!(read(&old, "src/main.rs"), "fn main() {}");
    open(&lab.a).let_go(&key("two")).await.unwrap();
    assert!(!old.exists());
    assert!(open(&lab.a).kept().await.unwrap().is_empty());
}

#[tokio::test]
async fn nothing_is_captured_while_a_program_works_and_none_starts_after() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let folder = open(&lab.a);
    let permit = folder.work().unwrap();
    let error = folder.leave(&key("one")).await.unwrap_err();
    assert!(matches!(error, MoveError::Busy(_)), "{error}");
    assert_eq!(folder.work().unwrap_err(), MoveError::Held);
    drop(permit);
    folder.leave(&key("one")).await.unwrap();
    assert_eq!(folder.leave(&key("two")).await, Err(MoveError::Held));
}

#[tokio::test]
async fn a_request_that_comes_after_the_end_changes_nothing() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let (a, b) = (open(&lab.a), open(&lab.b));
    let one = key("one");
    let before = (listing(&lab.a), listing(&lab.b));
    assert_eq!(a.leave(&one).await, Err(MoveError::MoveEnded));
    assert_eq!(b.leave(&one).await, Err(MoveError::MoveEnded));
    a.release(&one).await.unwrap();
    b.vacate(&one).await.unwrap();
    assert_eq!(a.standing().await, Ok(Standing::Away));
    assert_eq!(b.standing().await, Ok(Standing::Free));
    assert_eq!(before, (listing(&lab.a), listing(&lab.b)));
    let decided = lab.give_up("one", &lab.a, &lab.b).await;
    assert_eq!(decided, Err(MoveError::Decided(Decision::Moved)));
}

#[tokio::test]
async fn a_move_given_up_while_its_requests_are_on_the_way_stays_given_up() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let checkpoint = open(&lab.a).leave(&key("one")).await.unwrap();
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    let late = open(&lab.b).need(&key("one"), &checkpoint).await;
    assert_eq!(late, Err(MoveError::MoveEnded));
    let again = lab.carry("one", &lab.a, &lab.b).await;
    assert_eq!(again, Err(MoveError::Decided(Decision::Returned)));
    drop(open(&lab.a).work().unwrap());
}

#[tokio::test]
async fn two_decisions_at_once_save_one() {
    let at = tempfile::TempDir::new().unwrap();
    let records = Arc::new(FileMoveRecords::new(at.path()).unwrap());
    for n in 0..50 {
        let one = key(&format!("race-{n}"));
        let decide = |decision| {
            let (records, one) = (Arc::clone(&records), one.clone());
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(records.decide(&one, decision))
            })
        };
        let (left, right) = (decide(Decision::Moved), decide(Decision::Returned));
        let left = left.join().unwrap().unwrap();
        assert_eq!(left, right.join().unwrap().unwrap());
        assert_eq!(records.decision(&one).await.unwrap(), Some(left));
    }
}

#[tokio::test]
async fn secrets_hooks_and_sign_ins_stay_and_are_named() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, ".gitignore", "target/\n");
    commit(&lab.a, "first");
    write(&lab.a, ".env", "KEY=1");
    write(&lab.a, "conf/server.pem", "private");
    write(&lab.a, ".env.example", "KEY=");
    write(&lab.a, "target/debug/x", "built");
    write(&lab.a, ".workspaceignore", "big/\n");
    write(&lab.a, "big/video", "...");
    write(&lab.a, ".git/hooks/pre-commit", "#!/bin/sh\ntouch /tmp/x");
    git(
        &lab.a,
        &[
            "remote",
            "add",
            "origin",
            "https://me:token@example.invalid/x.git",
        ],
    );
    git(&lab.a, &["config", "core.fsmonitor", "/bin/evil"]);
    let left = left_behind(&lab.a).await;
    for (path, why) in [
        (".env", Why::Secret),
        ("conf/server.pem", Why::Secret),
        ("target", Why::Ignored),
        ("big", Why::WorkspaceIgnore),
        (".git/hooks", Why::Hook),
        (".git/config:remote.origin.url", Why::Credential),
    ] {
        assert!(left.contains(&(path.into(), why)), "{path}: {left:?}");
    }
    assert_eq!(left.len(), 6, "{left:?}");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    for path in [
        ".env",
        "conf/server.pem",
        "target",
        "big",
        ".git/hooks/pre-commit",
    ] {
        assert!(!lab.b.join(path).exists(), "{path}");
    }
    assert!(lab.b.join(".env.example").exists());
    let config = read(&lab.b, ".git/config");
    assert!(config.contains("https://example.invalid/x.git"));
    assert!(
        !config.contains("token") && !config.contains("evil"),
        "{config}"
    );
    // Nothing the source keeps for the move names them either.
    write(&lab.b, "new", "from the box");
    git(&lab.b, &["config", "core.hooksPath", "/evil"]);
    write(&lab.b, ".env", "KEY=box");
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, ".env"), "KEY=1");
    assert_eq!(read(&lab.a, "target/debug/x"), "built");
    assert_eq!(read(&lab.a, "big/video"), "...");
    assert_eq!(read(&lab.a, "new"), "from the box");
    let config = read(&lab.a, ".git/config");
    assert!(
        config.contains("me:token@") && config.contains("/bin/evil"),
        "{config}"
    );
    assert!(!config.contains("hooksPath"));
    assert!(lab.a.join(".git/hooks/pre-commit").exists());
}

#[tokio::test]
async fn a_secret_that_is_committed_as_it_is_travels() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "tests/fixture.pem", "public test key");
    commit(&lab.a, "first");
    write(&lab.a, "other/fixture.pem", "x");
    git(&lab.a, &["add", "-A"]);
    git(&lab.a, &["commit", "-q", "-m", "second"]);
    write(&lab.a, "other/fixture.pem", "a real one now");
    assert_eq!(
        left_behind(&lab.a).await,
        [("other/fixture.pem".into(), Why::Secret)]
    );
}

#[tokio::test]
async fn a_merge_goes_on_where_it_was() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "base\n");
    commit(&lab.a, "base");
    git(&lab.a, &["checkout", "-q", "-b", "side"]);
    write(&lab.a, "x", "side\n");
    commit(&lab.a, "side");
    git(&lab.a, &["checkout", "-q", "main"]);
    write(&lab.a, "x", "main\n");
    commit(&lab.a, "main");
    assert!(!try_git(&lab.a, &["merge", "side"]).0);
    let before = listing(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    same(&before, &listing(&lab.b), "there");
    // Finish it there and come back.
    write(&lab.b, "x", "both\n");
    commit(&lab.b, "merged");
    assert_eq!(
        git(&lab.b, &["log", "-1", "--format=%p"])
            .split(' ')
            .count(),
        2
    );
    let before = listing(&lab.b);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "back");
}

#[tokio::test]
async fn a_rebase_goes_on_where_it_was() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "base\n");
    commit(&lab.a, "base");
    git(&lab.a, &["checkout", "-q", "-b", "side"]);
    for text in ["one\n", "two\n"] {
        write(&lab.a, "x", text);
        commit(&lab.a, text.trim());
    }
    git(&lab.a, &["checkout", "-q", "main"]);
    write(&lab.a, "x", "main\n");
    commit(&lab.a, "main");
    git(&lab.a, &["checkout", "-q", "side"]);
    assert!(!try_git(&lab.a, &["rebase", "main"]).0);
    let before = listing(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    same(&before, &listing(&lab.b), "there");
    git(&lab.b, &["rebase", "--abort"]);
    assert_eq!(read(&lab.b, "x"), "two\n");
}

#[tokio::test]
async fn work_that_did_not_come_from_a_move_is_never_replaced() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    write(&lab.b, "mine", "do not touch");
    let before = listing(&lab.b);
    let error = lab.carry("one", &lab.a, &lab.b).await.unwrap_err();
    assert_eq!(error, MoveError::HasWork("mine".into()));
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    same(&before, &listing(&lab.b), "the destination");
    fs::remove_file(lab.b.join("mine")).unwrap();
    lab.carry("two", &lab.a, &lab.b).await.unwrap();
    // The laptop's editor saved something after the work had left it.
    write(&lab.a, "x", "edited while away");
    let error = lab.carry("three", &lab.b, &lab.a).await.unwrap_err();
    assert_eq!(error, MoveError::HasWork("x".into()));
    lab.give_up("three", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "x"), "edited while away");
    assert_eq!(open(&lab.a).standing().await, Ok(Standing::Away));
    drop(open(&lab.b).work().unwrap());
}

/// Writes a file of the source at one of its steps.
fn meddle(root: &Path, at: &'static str, nth: u64) -> Folder {
    let (root, steps) = (root.to_owned(), AtomicU64::new(0));
    let own = root.clone();
    open_with(
        &root,
        Some(Arc::new(move |step| {
            if step == at && steps.fetch_add(1, Ordering::SeqCst) == nth {
                fs::write(own.join("x"), "changed").unwrap();
            }
            Ok(())
        })),
    )
}
use crate::moving::Folder;

#[tokio::test]
async fn a_file_that_changes_on_the_way_stops_the_move() {
    // After the checkpoint was saved, and before the files are read.
    let lab = Lab::new();
    write(&lab.a, "x", vec![7; 200_000]);
    let from = meddle(&lab.a, "publish", 1);
    let error = lab
        .mover
        .carry(&key("one"), &from, &open(&lab.b))
        .await
        .unwrap_err();
    assert!(matches!(error, MoveError::Changed(_)), "{error}");
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.a, "x"), "changed");
    assert!(listing(&lab.b).is_empty());
    // The same length, so only the contents say so.
    let lab = Lab::new();
    write(&lab.a, "x", "CHANGED");
    let from = meddle(&lab.a, "publish", 1);
    let error = lab
        .mover
        .carry(&key("one"), &from, &open(&lab.b))
        .await
        .unwrap_err();
    assert!(matches!(error, MoveError::Changed(_)), "{error}");
    // After everything has arrived, just before the decision.
    let lab = Lab::new();
    write(&lab.a, "x", "original");
    let (from, to) = (open(&lab.a), open(&lab.b));
    let late = AtLast(&from, &lab.a);
    let error = lab.mover.carry(&key("one"), &late, &to).await.unwrap_err();
    assert!(matches!(error, MoveError::Changed(_)), "{error}");
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    assert!(listing(&lab.b).is_empty());
    drop(from.work().unwrap());
}
/// Writes to the source right before it is compared.
struct AtLast<'a>(&'a Folder, &'a Path);
#[async_trait::async_trait]
impl IFolder for AtLast<'_> {
    async fn standing(&self) -> Result<Standing, MoveError> {
        self.0.standing().await
    }
    async fn leave(&self, m: &MoveKey) -> Result<Checkpoint, MoveError> {
        self.0.leave(m).await
    }
    async fn read(&self, m: &MoveKey, pieces: &[Piece]) -> Result<Vec<u8>, MoveError> {
        self.0.read(m, pieces).await
    }
    async fn pack(&self, m: &MoveKey, has: &Has) -> Result<Packed, MoveError> {
        self.0.pack(m, has).await
    }
    async fn unchanged(&self, m: &MoveKey) -> Result<(), MoveError> {
        write(self.1, "x", "at last!");
        self.0.unchanged(m).await
    }
    async fn need(&self, m: &MoveKey, c: &Checkpoint) -> Result<Need, MoveError> {
        self.0.need(m, c).await
    }
    async fn received(&self, m: &MoveKey, blobs: &[Blob]) -> Result<Vec<u64>, MoveError> {
        self.0.received(m, blobs).await
    }
    async fn write(&self, m: &MoveKey, p: &[Piece], bytes: Vec<u8>) -> Result<(), MoveError> {
        self.0.write(m, p, bytes).await
    }
    async fn arrive(&self, m: &MoveKey, packed: &Packed) -> Result<(), MoveError> {
        self.0.arrive(m, packed).await
    }
    async fn release(&self, m: &MoveKey) -> Result<(), MoveError> {
        self.0.release(m).await
    }
    async fn vacate(&self, m: &MoveKey) -> Result<(), MoveError> {
        self.0.vacate(m).await
    }
    async fn kept(&self) -> Result<Vec<MoveKey>, MoveError> {
        self.0.kept().await
    }
    async fn let_go(&self, m: &MoveKey) -> Result<(), MoveError> {
        self.0.let_go(m).await
    }
}
type Has = std::collections::BTreeMap<String, Vec<String>>;
use crate::{
    domain::machines::MoveKey,
    moving::{Blob, Checkpoint, Need, Packed, Piece},
};

#[tokio::test]
async fn names_that_differ_only_in_case() {
    let lab = Lab::new();
    write(&lab.a, "Readme", "1");
    write(&lab.a, "README", "2");
    let before = listing(&lab.a);
    // This disk tells them apart, so both arrive.
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    same(&before, &listing(&lab.b), "there");
    // One that does not is seen before anything is replaced.
    let lab = Lab::new();
    write(&lab.a, "Readme", "1");
    write(&lab.a, "README", "2");
    let to = lab.b.clone();
    let alike = open_with(
        &lab.b,
        Some(Arc::new(move |step| {
            // As a disk that takes both for one name would answer.
            let new = to.join(".workspace-sdk/move/moves/move-one/new/Readme");
            if step == "adopt" && !new.exists() && new.parent().unwrap().join("README").exists() {
                fs::write(new, "").unwrap();
            }
            Ok(())
        })),
    );
    let error = lab
        .mover
        .carry(&key("one"), &open(&lab.a), &alike)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, MoveError::Refused(Refusal::NamesCollide(_))),
        "{error}"
    );
    assert!(listing(&lab.b).is_empty());
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    drop(open(&lab.a).work().unwrap());
}

#[tokio::test]
async fn a_full_disk_at_any_step_leaves_what_was_there() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "1");
    commit(&lab.a, "first");
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "x", "2");
    write(&lab.b, "y/z", "3");
    commit(&lab.b, "second");
    let (source, destination) = (listing(&lab.b), listing(&lab.a));
    // The disk is full from one step on, and never has room again until the
    // move is given up. `MOVE_EVERY_STEP=1` does this for each step there is.
    let every = if std::env::var_os("MOVE_EVERY_STEP").is_some() {
        1
    } else {
        17
    };
    for full_from in (0..).step_by(every) {
        let steps = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&steps);
        let to = open_with(
            &lab.a,
            Some(Arc::new(move |_| {
                if count.fetch_add(1, Ordering::SeqCst) >= full_from {
                    return Err(io::Error::from_raw_os_error(libc::ENOSPC));
                }
                Ok(())
            })),
        );
        let name = format!("back-{full_from}");
        let answer = lab.mover.carry(&key(&name), &open(&lab.b), &to).await;
        if answer.is_ok() {
            println!("{full_from} steps");
            assert!(full_from > 30, "{full_from}");
            same(&source, &listing(&lab.a), "back");
            return;
        }
        match lab.give_up(&name, &lab.b, &lab.a).await {
            Ok(()) => {
                same(&destination, &listing(&lab.a), "put back");
                same(&source, &listing(&lab.b), "the source");
            }
            // Only the telling was left.
            Err(MoveError::Decided(Decision::Moved)) => {
                same(&source, &listing(&lab.a), "back");
                return;
            }
            Err(error) => panic!("{error}"),
        }
    }
}

/// Needs a folder on a disk with about 40 MB, which only an administrator can
/// make: `mount -t tmpfs -o size=40m tmpfs DIR`, then `MOVE_SMALL_DISK=DIR`.
#[tokio::test]
#[ignore = "needs a small disk"]
async fn a_disk_that_is_really_full() {
    let small = std::path::PathBuf::from(std::env::var("MOVE_SMALL_DISK").unwrap());
    let lab = Lab::new();
    write(&lab.a, "big", vec![1; 60_000_000]);
    let b = small.join("b");
    fs::create_dir(&b).unwrap();
    let error = lab.carry("one", &lab.a, &b).await.unwrap_err();
    assert!(matches!(error, MoveError::NoSpace { .. }), "{error}");
    lab.give_up("one", &lab.a, &b).await.unwrap();
    // Room that goes away only once the bytes are on their way.
    write(&lab.a, "big", vec![1; 15_000_000]);
    let (from, to) = (open(&lab.a), open(&b));
    let checkpoint = from.leave(&key("two")).await.unwrap();
    to.need(&key("two"), &checkpoint).await.unwrap();
    let filler = small.join("filler");
    fs::write(&filler, vec![0; 30_000_000]).unwrap();
    let error = lab.carry("two", &lab.a, &b).await.unwrap_err();
    assert!(
        matches!(error, MoveError::NoSpace { .. } | MoveError::Disk(_)),
        "{error}"
    );
    // Not one more byte fits. The work goes on where it was, and the
    // destination stays held until there is room to write that down.
    let mut last = fs::OpenOptions::new().append(true).open(&filler).unwrap();
    while io::Write::write_all(&mut last, &[0; 512]).is_ok() {}
    drop(last);
    let error = lab.give_up("two", &lab.a, &b).await.unwrap_err();
    assert!(matches!(error, MoveError::Disk(_)), "{error}");
    drop(open(&lab.a).work().unwrap());
    fs::remove_file(&filler).unwrap();
    lab.give_up("two", &lab.a, &b).await.unwrap();
    assert!(listing(&b).is_empty());
    lab.carry("three", &lab.a, &b).await.unwrap();
    same(&listing(&lab.a), &listing(&b), "there");
}

#[tokio::test]
async fn other_worktrees_of_the_repository_are_left_alone() {
    let lab = Lab::new();
    let main = lab.at.path().join("main");
    repository(&main);
    write(&main, "x", "1");
    commit(&main, "first");
    git(&main, &["branch", "other"]);
    fs::remove_dir(&lab.a).unwrap();
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work",
            lab.a.to_str().unwrap(),
        ],
    );
    write(&lab.a, "x", "2");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    // Meanwhile the main one goes on, and so does the box.
    write(&main, "x", "main went on");
    commit(&main, "main went on");
    git(&main, &["branch", "-D", "other"]);
    let there = git(&main, &["rev-parse", "main"]);
    write(&lab.b, "y", "from the box");
    commit(&lab.b, "from the box");
    git(&lab.b, &["branch", "extra"]);
    let files = without(listing(&lab.b), &[".git"]);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    same(&files, &without(listing(&lab.a), &[".git"]), "back");
    assert_eq!(git(&main, &["rev-parse", "main"]), there);
    assert_eq!(git(&main, &["branch", "--list", "other"]), "");
    assert_eq!(
        git(&lab.a, &["rev-parse", "work"]),
        git(&lab.b, &["rev-parse", "work"])
    );
    assert!(git(&main, &["branch", "--list", "extra"]).contains("extra"));
    assert_eq!(git(&lab.a, &["status", "--porcelain"]), "");
    // A branch both changed is not decided for the person.
    git(&lab.a, &["branch", "both"]);
    lab.carry("three", &lab.a, &lab.b).await.unwrap();
    git(&main, &["branch", "-f", "both", "main"]);
    git(&lab.b, &["branch", "-f", "both", "main~1"]);
    let before = listing(&lab.a);
    let error = lab.carry("four", &lab.b, &lab.a).await.unwrap_err();
    let both = MoveError::Refused(Refusal::ChangedOnBoth("refs/heads/both".into()));
    assert_eq!(error, both);
    lab.give_up("four", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "put back");
}

#[tokio::test]
async fn an_unchanged_file_is_never_sent_twice() {
    struct Counted(Folder, AtomicU64);
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "big", vec![1; 5_000_000]);
    write(&lab.a, "copy/of/big", vec![1; 5_000_000]);
    commit(&lab.a, "first");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "small", "new");
    commit(&lab.b, "second");
    let checkpoint = open(&lab.b).leave(&key("two")).await.unwrap();
    let counted = Counted(open(&lab.a), AtomicU64::new(0));
    let need = counted.0.need(&key("two"), &checkpoint).await.unwrap();
    for (blob, _) in &need.blobs {
        counted.1.fetch_add(blob.size, Ordering::SeqCst);
    }
    let packed = open(&lab.b).pack(&key("two"), &need.has).await.unwrap();
    let packs: u64 = packed.values().map(|blob| blob.size).sum();
    assert!(
        counted.1.load(Ordering::SeqCst) + packs < 2_000,
        "{need:?} {packs}"
    );
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "small"), "new");
}

#[tokio::test]
async fn a_transfer_goes_on_where_it_stopped() {
    let lab = Lab::new();
    write(
        &lab.a,
        "big",
        (0..9_000_000u32)
            .map(|n| (n >> 7) as u8)
            .collect::<Vec<_>>(),
    );
    let (from, to) = (open(&lab.a), open(&lab.b));
    let one = key("one");
    let checkpoint = from.leave(&one).await.unwrap();
    let need = to.need(&one, &checkpoint).await.unwrap();
    let (blob, done) = need.blobs[0].clone();
    assert_eq!(done, 0);
    let piece = |offset, length| Piece {
        blob: blob.clone(),
        offset,
        length,
    };
    let first = [piece(0, 3_000_000)];
    let bytes = from.read(&one, &first).await.unwrap();
    to.write(&one, &first, bytes.clone()).await.unwrap();
    // The answer was lost, so it comes again.
    to.write(&one, &first, bytes).await.unwrap();
    assert_eq!(
        open(&lab.b).need(&one, &checkpoint).await.unwrap().blobs[0].1,
        3_000_000
    );
    let gap = to.write(&one, &[piece(3_000_001, 1)], vec![0]).await;
    assert!(matches!(gap, Err(MoveError::InvalidInput(_))));
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(listing(&lab.a), listing(&lab.b));
}

#[tokio::test]
async fn what_someone_wrote_while_the_destination_was_held_is_kept() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "x", "2");
    let root = lab.a.clone();
    let done = AtomicBool::new(false);
    let to = open_with(
        &lab.a,
        Some(Arc::new(move |step| {
            // The first file goes back in its place, then everything stops.
            let old = root.join(".workspace-sdk/move/moves/move-two/old/x");
            if step == "flush" && old.exists() && !done.swap(true, Ordering::SeqCst) {
                fs::write(root.join("x"), "an editor").unwrap();
            }
            Ok(())
        })),
    );
    lab.mover
        .carry(&key("two"), &open(&lab.b), &to)
        .await
        .unwrap_err();
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "x"), "1");
    assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
    let given_up = lab.a.join(".workspace-sdk/move/moves/move-two/given-up");
    assert_eq!(read(&given_up, "0/x"), "an editor");
}

#[tokio::test]
async fn what_git_cannot_carry_is_refused() {
    let lab = Lab::new();
    repository(&lab.a);
    commit(&lab.a, "first");
    git(&lab.a, &["config", "remote.origin.promisor", "true"]);
    let error = lab.carry("one", &lab.a, &lab.b).await.unwrap_err();
    assert!(
        matches!(error, MoveError::Refused(Refusal::PartialClone(_))),
        "{error}"
    );
    git(&lab.a, &["config", "--unset", "remote.origin.promisor"]);
    write(&lab.a, ".git/index.lock", "");
    let error = lab.carry("one", &lab.a, &lab.b).await.unwrap_err();
    assert!(matches!(error, MoveError::Busy(_)), "{error}");
    fs::remove_file(lab.a.join(".git/index.lock")).unwrap();
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
}

#[tokio::test]
async fn a_history_that_was_cut_short_arrives_as_it_is() {
    let lab = Lab::new();
    let whole = lab.at.path().join("whole");
    repository(&whole);
    for n in 0..5 {
        write(&whole, "x", format!("{n}"));
        commit(&whole, "more");
    }
    fs::remove_dir(&lab.a).unwrap();
    let url = format!("file://{}", whole.display());
    git(lab.at.path(), &["clone", "-q", "--depth", "2", &url, "a"]);
    git(&lab.a, &["update-index", "--split-index"]);
    let before = listing(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    same(&before, &listing(&lab.b), "there");
    write(&lab.b, "x", "box");
    commit(&lab.b, "box");
    let before = listing(&lab.b);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "back");
}

#[tokio::test]
async fn steps_wait_for_one_another() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let slow = open_with(
        &lab.a,
        Some(Arc::new(|step| {
            if step == "publish" {
                std::thread::sleep(Duration::from_millis(60));
            }
            Ok(())
        })),
    );
    let one = key("one");
    let mut asked = Box::pin(slow.leave(&one));
    // Asked once, and then nobody waits for the answer.
    assert!(tokio::time::timeout(Duration::from_millis(20), &mut asked)
        .await
        .is_err());
    drop(asked);
    let checkpoint = open(&lab.a).leave(&one).await.unwrap();
    assert_eq!(checkpoint, open(&lab.a).leave(&one).await.unwrap());
}
