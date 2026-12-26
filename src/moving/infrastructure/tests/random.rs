//! Random folders under random failures: each arrives whole or not at all.
use super::lab::*;
use crate::moving::{Decision, IFolder, MoveError, Standing};
use std::{
    collections::BTreeMap,
    fs, io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

const NAMES: [&str; 12] = [
    "src",
    "readme.md",
    "a b",
    "ünï",
    "日本",
    "-x",
    "new\nline",
    "'quote\"",
    "back\\slash",
    "z",
    "lib.rs",
    "deep",
];

/// Write a few random things into `root`.
fn scribble(dice: &mut Dice, root: &Path) {
    let mut folders = vec![String::new()];
    for _ in 0..dice.below(14) + 1 {
        let folder = dice.pick(&folders).clone();
        let name = *dice.pick(&NAMES);
        let path = if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        };
        let at = root.join(&path);
        if fs::symlink_metadata(&at).is_ok() {
            if dice.one_in(3) {
                if fs::symlink_metadata(&at).unwrap().is_dir() {
                    if !folders.contains(&path) {
                        // One its owner may not write in stays.
                        let _ = fs::remove_dir_all(&at);
                    }
                } else {
                    fs::remove_file(&at).unwrap();
                }
            }
            continue;
        }
        match dice.below(8) {
            0 | 1 => {
                fs::create_dir(&at).unwrap();
                if dice.one_in(4) {
                    mode(root, &path, 0o750);
                }
                folders.push(path);
            }
            2 => link(
                root,
                dice.pick(&["readme.md", "../outside", "/etc/passwd", "missing"]),
                &path,
            ),
            3 => {
                let most = if dice.one_in(20) { 9_000_000 } else { 3_000 };
                let size = dice.below(most) as usize;
                let seed = dice.below(251) as u8;
                write(root, &path, vec![seed; size]);
            }
            _ => {
                let text = format!("text {}", dice.below(5));
                write(
                    root,
                    &path,
                    if dice.one_in(8) { String::new() } else { text },
                );
                mode(root, &path, *dice.pick(&[0o644, 0o600, 0o755, 0o444]));
            }
        }
    }
    if folders.len() > 1 && dice.one_in(4) {
        mode(root, dice.pick(&folders[1..]), 0o555);
    }
}
/// Do a few random things a person does with git.
fn use_git(dice: &mut Dice, at: &Path) {
    for n in 0..dice.below(4) + 1 {
        let text = format!("{}\n", dice.below(1000));
        match dice.below(9) {
            0 | 1 => {
                write(at, "tracked.txt", &text);
                let _ = try_git(at, &["add", "-A", "--", ".", ":!.env"]);
                let _ = try_git(at, &["commit", "-q", "-m", &format!("change {n}")]);
            }
            2 => {
                let _ = try_git(at, &["branch", &format!("side-{}", dice.below(5))]);
            }
            3 => {
                write(at, "staged.txt", &text);
                let _ = try_git(at, &["add", "staged.txt"]);
                write(at, "staged.txt", "and changed again");
            }
            4 => {
                write(at, "tracked.txt", &text);
                let _ = try_git(at, &["stash", "-q"]);
            }
            5 => {
                let _ = try_git(at, &["tag", "-f", "-a", "-m", "t", "mark"]);
            }
            6 => {
                let _ = try_git(at, &["branch", "-D", &format!("side-{}", dice.below(5))]);
            }
            7 => {
                // Two sides that do not agree, left in the middle.
                let _ = try_git(
                    at,
                    &["checkout", "-q", "-f", "-b", format!("fight-{text}").trim()],
                );
                write(at, "tracked.txt", format!("ours {text}"));
                let _ = try_git(at, &["commit", "-q", "-a", "-m", "ours"]);
                let _ = try_git(at, &["checkout", "-q", "-f", "main"]);
                write(at, "tracked.txt", format!("theirs {text}"));
                let _ = try_git(at, &["commit", "-q", "-a", "-m", "theirs"]);
                let _ = try_git(at, &["merge", "-q", "-"]);
            }
            _ => {
                let _ = try_git(at, &["checkout", "-q", "--detach"]);
            }
        }
    }
}
/// Things that must not travel, different on each machine.
fn own_things(dice: &mut Dice, at: &Path, machine: &str) {
    if dice.one_in(2) {
        write(at, ".env", format!("SECRET={machine}"));
    }
    if at.join(".git").exists() {
        write(at, "ignored/build", format!("built on {machine}"));
    }
}
/// What each machine keeps, without secrets and with them.
fn own(travel: bool) -> &'static [&'static str] {
    if travel {
        &["ignored"]
    } else {
        &[".env", "ignored"]
    }
}

/// How often each step was made to fail.
static FAILED: Mutex<BTreeMap<&str, u32>> = Mutex::new(BTreeMap::new());

struct Round<'a> {
    lab: &'a Lab,
    dice: Arc<Mutex<Dice>>,
    name: String,
    from: &'a Path,
    to: &'a Path,
    damaged: Arc<AtomicBool>,
}
impl Round<'_> {
    fn shaky(&self, root: &Path, one_in: u64) -> Shaky {
        let dice = Arc::clone(&self.dice);
        let disk_one_in = one_in * 3;
        let fault = (one_in > 0).then(|| {
            Arc::new(move |step: &'static str| {
                if dice.lock().unwrap().one_in(disk_one_in) {
                    *FAILED.lock().unwrap().entry(step).or_default() += 1;
                    Err(io::Error::other(format!("made to fail: {step}")))
                } else {
                    Ok(())
                }
            }) as crate::moving::infrastructure::disk::Fault
        });
        Shaky {
            folder: open_with(root, fault),
            dice: Arc::clone(&self.dice),
            one_in,
            damaged: Arc::clone(&self.damaged),
        }
    }
    /// Try until it ends one way or the other, and say which.
    async fn run(&self) -> Decision {
        let moving = key(&self.name);
        let one_in = *self.dice.lock().unwrap().pick(&[6, 15, 40, 100]);
        let give_up_after = self.dice.lock().unwrap().below(9);
        for attempt in 0.. {
            assert!(attempt < 12, "it never ended");
            // Opened again each time, as after a crash.
            let one_in = if attempt > 8 { 0 } else { one_in };
            let from = self.shaky(self.from, one_in);
            let to = self.shaky(self.to, one_in);
            let given_up = attempt > give_up_after;
            let answer = if given_up {
                self.lab
                    .mover
                    .give_up(&moving, Some(&from), Some(&to))
                    .await
            } else {
                self.lab.mover.carry(&moving, &from, &to).await.map(drop)
            };
            match answer {
                Ok(()) if given_up => return Decision::Returned,
                Ok(()) => return Decision::Moved,
                Err(MoveError::Decided(decision)) => return decision,
                // Only what was made to fail may fail.
                Err(MoveError::Damaged(_)) if self.damaged.swap(false, Ordering::SeqCst) => {}
                Err(MoveError::Lost | MoveError::Disk(_)) if one_in > 0 => {}
                Err(error) => panic!("{error}"),
            }
        }
        unreachable!()
    }
}

/// One folder there, changed there, and back, each with failures.
async fn there_and_back(seed: u64) -> [u32; 2] {
    let travel = seed % 2 == 1;
    let lab = if travel { Lab::trusting() } else { Lab::new() };
    let dice = Arc::new(Mutex::new(Dice::new(seed + 1)));
    let has_git;
    {
        let mut dice = dice.lock().unwrap();
        scribble(&mut dice, &lab.a);
        has_git = !dice.one_in(4);
        if has_git {
            repository(&lab.a);
            write(&lab.a, ".gitignore", "ignored/\n");
            write(&lab.a, "tracked.txt", "1\n");
            commit(&lab.a, "first");
            use_git(&mut dice, &lab.a);
            if dice.one_in(3) {
                let nested = lab.a.join("nested");
                repository(&nested);
                scribble(&mut dice, &nested);
                commit(&nested, "nested");
                use_git(&mut dice, &nested);
            }
            scribble(&mut dice, &lab.a);
        }
        own_things(&mut dice, &lab.a, "a");
    }
    let mut ended = [0; 2];
    let (mut from, mut to) = (lab.a.clone(), lab.b.clone());
    for round in 0..1 + seed % 3 {
        let (source, destination) = (listing(&from), listing(&to));
        let run = Round {
            lab: &lab,
            dice: Arc::clone(&dice),
            name: format!("{seed}-{round}"),
            from: &from,
            to: &to,
            damaged: Arc::default(),
        };
        let decision = run.run().await;
        same(&source, &listing(&from), "the source");
        let (at_from, at_to) = (
            open(&from).standing().await.unwrap(),
            open(&to).standing().await.unwrap(),
        );
        match decision {
            Decision::Moved => {
                ended[0] += 1;
                let arrived = listing(&to);
                same(
                    &without(source, own(travel)),
                    &without(arrived.clone(), own(travel)),
                    "what arrived",
                );
                for own in [".env", "ignored/build"].iter().skip(travel.into()) {
                    if to.join(own.split('/').next().unwrap()).exists()
                        || destination.contains_key(*own)
                    {
                        assert_eq!(destination.get(*own), arrived.get(*own), "its own {own}");
                    }
                }
                assert_eq!((at_from, at_to), (Standing::Away, Standing::Free));
                (from, to) = (to, from);
            }
            Decision::Returned => {
                ended[1] += 1;
                same(&destination, &listing(&to), "the destination");
                assert_eq!(at_from, Standing::Free);
                assert_ne!(at_to, Standing::Arriving(key(&format!("{seed}-{round}"))));
            }
        }
        let mut dice = dice.lock().unwrap();
        scribble(&mut dice, &from);
        if has_git {
            use_git(&mut dice, &from);
        }
        own_things(&mut dice, &from, &format!("round {round}"));
    }
    ended
}

/// `MOVE_SEEDS=0..1000` runs more of them.
#[test]
fn random_folders_arrive_whole_or_not_at_all() {
    let seeds = std::env::var("MOVE_SEEDS").unwrap_or_else(|_| "0..24".into());
    let (first, end) = seeds.split_once("..").unwrap();
    let next = Mutex::new(first.parse::<u64>().unwrap()..end.parse().unwrap());
    let ended = Mutex::new([0; 2]);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                loop {
                    let Some(seed) = next.lock().unwrap().next() else {
                        break;
                    };
                    let one = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        runtime.block_on(there_and_back(seed))
                    }))
                    .unwrap_or_else(|_| panic!("seed {seed}"));
                    let mut ended = ended.lock().unwrap();
                    ended[0] += one[0];
                    ended[1] += one[1];
                }
            });
        }
    });
    let [moved, returned] = ended.into_inner().unwrap();
    println!(
        "{moved} moved, {returned} given up; failed steps: {:?}",
        FAILED.lock().unwrap()
    );
    assert!(moved > 0 && returned > 0);
}
