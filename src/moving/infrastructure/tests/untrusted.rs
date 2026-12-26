//! A machine that was taken over, or that tells what is not so. A person's own
//! computer takes back a folder from a box they let agents use.
use super::lab::*;
use crate::moving::{
    domain::sha256, Blob, Checkpoint, Entry, IFolder, LeftBehind, MoveError, Refusal, RemoteFolder,
    Repository, Secrets, Standing, Why,
};
use std::{fs, path::Path, process::Command};

/// Carry from `box` as it `pretends` to be. Whatever comes of it, the laptop can
/// be used again.
async fn carried(
    lab: &Lab,
    pretends: impl Fn(&mut Checkpoint) + Send + Sync + 'static,
) -> Result<(), MoveError> {
    let from = Hooked::new(&lab.b).pretending(pretends);
    let before = listing(&lab.a);
    let answer = lab.mover.carry(&key("bad"), &from, &open(&lab.a)).await;
    if answer.is_err() {
        lab.give_up("bad", &lab.b, &lab.a).await.unwrap();
        same(&before, &listing(&lab.a), "put back");
    }
    let standing = open(&lab.a).standing().await.unwrap();
    assert_ne!(standing, Standing::Arriving(key("bad")));
    answer.map(drop)
}
fn set_modes(checkpoint: &mut Checkpoint, to: u32) {
    for entry in &mut checkpoint.entries {
        match entry {
            Entry::File { mode, .. } | Entry::Folder { mode, .. } => *mode = to,
            Entry::Link { .. } => {}
        }
    }
}

#[tokio::test]
async fn files_and_rules_that_cannot_be_read_do_not_wedge_the_folder() {
    let lab = Lab::new();
    write(&lab.b, "x", "1");
    let error = carried(&lab, |c| set_modes(c, 0)).await.unwrap_err();
    assert!(
        matches!(error, MoveError::Refused(Refusal::Unreadable(_))),
        "{error}"
    );
    // The ignore rules are a link, which the SDK does not follow.
    let lab = Lab::new();
    write(&lab.b, "x", "1");
    let rules = |c: &mut Checkpoint| {
        let path = ".workspaceignore".into();
        let target = "x".into();
        c.entries.insert(0, Entry::Link { path, target });
    };
    let _ = carried(&lab, rules).await;
}

#[tokio::test]
async fn a_repository_that_cannot_be_used_does_not_touch_the_one_that_is_there() {
    type Pretend = fn(&mut Repository);
    let bad: [Pretend; 5] = [
        |r| {
            drop(
                r.settings
                    .insert("core.autocrlf".into(), vec!["banana".into()]),
            )
        },
        |r| {
            drop(
                r.settings
                    .insert("core.sparsecheckout".into(), vec!["banana".into()]),
            )
        },
        |r| {
            drop(
                r.settings
                    .insert("index.sparse".into(), vec!["banana".into()]),
            )
        },
        |r| {
            drop(
                r.refs
                    .insert("refs/heads/precious".into(), "ref: refs/heads/none".into()),
            )
        },
        |r| {
            let itself = "ref: refs/heads/precious";
            r.refs.insert("refs/heads/precious".into(), itself.into());
        },
    ];
    for pretend in bad {
        let lab = Lab::new();
        repository(&lab.a);
        write(&lab.a, "x", "1");
        commit(&lab.a, "first");
        git(&lab.a, &["branch", "precious"]);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        // `carried` compares what git says before and after.
        carried(&lab, move |c| pretend(&mut c.repositories[0]))
            .await
            .unwrap_err();
        git(&lab.a, &["status"]);
    }
}

#[tokio::test]
async fn a_move_runs_no_program_that_a_file_of_the_project_names() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, ".gitconfig", "");
    commit(&lab.a, "first");
    git(&lab.a, &["config", "include.path", "../.gitconfig"]);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let ran = lab.at.path().join("ran");
    write(&lab.b, "x", "1");
    git(&lab.b, &["add", "x"]);
    git(&lab.b, &["stash", "-q"]);
    // A stash with a signature, and a setting that has it looked at.
    let stash = git(&lab.b, &["cat-file", "commit", "refs/stash"]);
    let (head, message) = stash.split_once("\n\n").unwrap();
    let signature = "gpgsig -----BEGIN PGP SIGNATURE-----\n \n -----END PGP SIGNATURE-----";
    let file = lab.at.path().join("commit");
    fs::write(&file, format!("{head}\n{signature}\n\n{message}")).unwrap();
    let file = file.to_str().unwrap();
    let signed = git(&lab.b, &["hash-object", "-t", "commit", "-w", file]);
    git(&lab.b, &["stash", "drop", "-q"]);
    git(&lab.b, &["stash", "store", "-m", "signed", signed.trim()]);
    let program = format!("#!/bin/sh\ntouch {}\n", ran.display());
    write(&lab.b, "program", program);
    mode(&lab.b, "program", 0o755);
    let config = "[log]\n\tshowSignature = true\n[gpg]\n\tprogram = ./program\n";
    write(&lab.b, ".gitconfig", config);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert!(!ran.exists());
    // It would have run.
    git(&lab.a, &["stash", "list"]);
    assert!(ran.exists());
}

#[tokio::test]
async fn a_staged_file_of_the_sdk_s_own_folder_is_refused_before_it_leaves() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, ".workspace-sdk/note", "1");
    git(&lab.a, &["add", "-f", ".workspace-sdk/note"]);
    let answer = lab.carry("one", &lab.a, &lab.b).await;
    let name = Refusal::Name(".workspace-sdk/note".into());
    assert_eq!(answer.unwrap_err(), MoveError::Refused(name));
}

#[tokio::test]
async fn a_size_that_is_not_so_is_refused() {
    for (size, refused) in [(u64::MAX, true), (1 << 43, false)] {
        let lab = Lab::new();
        write(&lab.b, "x", "1");
        let error = carried(&lab, move |c| {
            for name in ["y", "z"] {
                c.entries.push(Entry::File {
                    path: name.into(),
                    mode: 0o644,
                    blob: Blob {
                        sha256: name.replace(['y', 'z'], &"0".repeat(64)),
                        size,
                    },
                });
            }
        })
        .await
        .unwrap_err();
        match error {
            MoveError::InvalidInput(_) if refused => {}
            MoveError::NoSpace { .. } if !refused => {}
            error => panic!("{size}: {error}"),
        }
    }
    // The size of the history is only known later.
    let lab = Lab::new();
    write(&lab.b, "x", "1");
    let checkpoint = open(&lab.b)
        .leave(&key("one"), Secrets::Stay)
        .await
        .unwrap();
    let to = open(&lab.a);
    to.need(&key("one"), &checkpoint).await.unwrap();
    let pack = Blob {
        sha256: "0".repeat(64),
        size: 1 << 43,
    };
    let packed = [(String::new(), pack)].into();
    let error = to.need_packs(&key("one"), &packed).await.unwrap_err();
    assert!(matches!(error, MoveError::NoSpace { .. }), "{error}");
}

#[tokio::test]
async fn nothing_is_taken_through_a_link() {
    let lab = Lab::new();
    let home = lab.at.path().join("home");
    write(&home, "Documents/tax.txt", "private");
    write(&lab.b, "x", "1");
    link(&lab.b, home.to_str().unwrap(), "a");
    lab.carry("one", &lab.b, &lab.a).await.unwrap();
    lab.carry("two", &lab.a, &lab.b).await.unwrap();
    // It was a link to the person's home; now it is a folder in which, it says,
    // something of the person's own has to stay.
    fs::remove_file(lab.b.join("a")).unwrap();
    fs::create_dir(lab.b.join("a")).unwrap();
    carried(&lab, |c| {
        c.left_behind.push(LeftBehind {
            path: "a/Documents".into(),
            why: Why::Ignored,
        });
    })
    .await
    .unwrap();
    assert_eq!(read(&home, "Documents/tax.txt"), "private");
    assert!(!lab.a.join("a/Documents").exists());
}

/// Change a name in the index `file` without git noticing.
fn rename_staged(file: &Path, from: &str, to: &str) {
    assert_eq!(from.len(), to.len());
    let script = "
import sys, hashlib
file, old, new = sys.argv[1:]
data = open(file, 'rb').read()[:-20]
assert old.encode() in data
data = data.replace(old.encode(), new.encode())
open(file, 'wb').write(data + hashlib.sha1(data).digest())";
    let done = Command::new("python3")
        .args(["-I", "-c", script])
        .arg(file)
        .args([from, to])
        .status()
        .unwrap();
    assert!(done.success());
}
#[tokio::test]
async fn what_is_staged_names_nothing_outside() {
    for (from, to) in [
        ("zgit/hooks/x", ".git/hooks/x"),
        ("zz/outside", "../outside"),
        ("zgit/config", ".GIT/config"),
    ] {
        let lab = Lab::new();
        repository(&lab.b);
        write(&lab.b, "x", "1");
        commit(&lab.b, "first");
        write(&lab.b, from, "bad");
        git(&lab.b, &["add", from]);
        fs::remove_dir_all(lab.b.join(from.split('/').next().unwrap())).unwrap();
        // Its own machine refuses it already, unless that one is not honest.
        let kept = lab.b.join(".workspace-sdk/move/moves/move-bad/git");
        let pretend = move |c: &mut Checkpoint| {
            let blob = &mut c.repositories[0].index.as_mut().unwrap().file;
            let file = kept.join("changed");
            fs::copy(kept.join(&blob.sha256), &file).unwrap();
            rename_staged(&file, from, to);
            blob.sha256 = sha256(&fs::read(&file).unwrap());
            fs::rename(&file, kept.join(&blob.sha256)).unwrap();
        };
        let error = carried(&lab, pretend).await.unwrap_err();
        assert!(matches!(error, MoveError::InvalidInput(_)), "{to}: {error}");
        assert!(listing(&lab.a).is_empty());
    }
}

#[tokio::test]
async fn plain_files_cannot_become_a_repository() {
    let lab = Lab::new();
    write(&lab.b, "HEAD", "ref: refs/heads/main\n");
    write(&lab.b, "config", "[core]\n\tfsmonitor = touch /tmp/x\n");
    write(&lab.b, "objects/x", "");
    write(&lab.b, "refs/x", "");
    let error = lab.carry("one", &lab.b, &lab.a).await.unwrap_err();
    assert!(
        matches!(error, MoveError::Refused(Refusal::BareRepository(_))),
        "{error}"
    );
}

#[tokio::test]
async fn a_box_cannot_make_the_laptop_send_its_secrets() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, ".gitignore", ".env\n");
    commit(&lab.a, "first");
    write(&lab.a, ".env", "KEY=laptop");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, ".env", "fake");
    git(&lab.b, &["add", "-f", ".env"]);
    git(&lab.b, &["commit", "-q", "-m", "sneaky"]);
    git(&lab.b, &["update-index", "--assume-unchanged", ".env"]);
    let hidden = |c: &mut Checkpoint| {
        c.entries.retain(|entry| entry.path() != ".env");
        c.left_behind.push(LeftBehind {
            path: ".env".into(),
            why: Why::Secret,
        });
    };
    if carried(&lab, hidden).await.is_ok() {
        assert_eq!(read(&lab.a, ".env"), "KEY=laptop");
        lab.carry("two", &lab.a, &lab.b).await.unwrap();
    }
    assert_ne!(read(&lab.b, ".env"), "KEY=laptop");
    assert_eq!(read(&lab.a, ".env"), "KEY=laptop");
}

#[tokio::test]
async fn a_history_with_a_part_missing_is_not_taken() {
    let lab = Lab::new();
    repository(&lab.b);
    write(&lab.b, "x", "1");
    commit(&lab.b, "first");
    write(&lab.b, "staged", "only staged");
    git(&lab.b, &["add", "staged"]);
    // A commit that is not in the pack.
    let more = |c: &mut Checkpoint| {
        let first: &mut Repository = &mut c.repositories[0];
        let nowhere = "1".repeat(40);
        first.refs.insert("refs/heads/more".into(), nowhere);
    };
    let error = carried(&lab, more).await.unwrap_err();
    assert!(
        matches!(error, MoveError::Git(_) | MoveError::Damaged(_)),
        "{error}"
    );
    // A staged file that is not, since the box was told we had it.
    let lab = Lab::new();
    repository(&lab.b);
    write(&lab.b, "x", "1");
    commit(&lab.b, "first");
    write(&lab.b, "staged", "only staged");
    git(&lab.b, &["add", "staged"]);
    let staged = git(&lab.b, &["rev-parse", ":staged"]).trim().to_owned();
    let (from, to, one) = (open(&lab.b), open(&lab.a), key("one"));
    let checkpoint = from.leave(&one, Secrets::Stay).await.unwrap();
    let need = to.need(&one, &checkpoint).await.unwrap();
    let has = [(String::new(), vec![staged])].into();
    let packed = from.pack(&one, &has).await.unwrap();
    let blobs = need.blobs.into_iter().map(|(blob, _)| blob);
    let blobs = blobs.chain(packed.values().cloned()).collect();
    send(&one, &from, &to, blobs).await;
    let error = to.arrive(&one, &packed).await.unwrap_err();
    assert!(matches!(error, MoveError::Damaged(_)), "{error}");
    assert!(listing(&lab.a).is_empty());
}

#[tokio::test]
async fn a_remote_folder_is_only_opened_in_the_same_version() {
    for greeting in [&br#"{"Hello":{"version":99}}"#[..], br#""Working""#, b"{"] {
        let mut frame = (greeting.len() as u32).to_be_bytes().to_vec();
        frame.extend([0; 4]);
        frame.extend(greeting);
        let output = Box::new(std::io::Cursor::new(frame));
        let answer = RemoteFolder::over(Box::new(tokio::io::sink()), output).await;
        match answer.err().unwrap() {
            MoveError::InvalidInput(_) if greeting.starts_with(b"{\"") => {}
            MoveError::Lost if !greeting.starts_with(b"{\"") => {}
            error => panic!("{error}"),
        }
    }
}
