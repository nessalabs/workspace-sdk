//! What each machine keeps for itself, what someone writes at a bad moment,
//! and which end is told what.
use super::lab::*;
use crate::moving::{
    Decision, End, IFolder, MoveError, Packed, Refusal, Secrets, Standing, Why, WorkPermit,
};
use std::{
    fs, io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

/// What stayed behind when `lab.a` went to `lab.b`.
async fn stayed(lab: &Lab) -> Vec<(String, Why)> {
    let (from, to) = (open(&lab.a), open(&lab.b));
    let carried = lab.mover.carry(&key("one"), &from, &to).await.unwrap();
    let left = carried.left_behind.unwrap().into_iter();
    left.map(|left| (left.path, left.why)).collect()
}

#[tokio::test]
async fn a_secret_git_was_told_to_overlook_stays() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let lab = Lab::new();
        repository(&lab.a);
        write(&lab.a, ".env", "KEY=example");
        git(&lab.a, &["add", ".env"]);
        git(&lab.a, &["commit", "-q", "-m", "first"]);
        git(&lab.a, &["update-index", flag, ".env"]);
        write(&lab.a, ".env", "KEY=real");
        assert_eq!(stayed(&lab).await, [(".env".into(), Why::Secret)]);
        assert!(!lab.b.join(".env").exists());
        write(&lab.b, "new", "from the box");
        lab.carry("two", &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(&lab.a, ".env"), "KEY=real");
        assert_eq!(read(&lab.a, "new"), "from the box");
    }
}

#[tokio::test]
async fn a_secret_that_is_committed_encrypted_stays() {
    let lab = Lab::new();
    repository(&lab.a);
    git(&lab.a, &["config", "filter.crypt.clean", "tr a-z b-za"]);
    git(&lab.a, &["config", "filter.crypt.smudge", "tr b-za a-z"]);
    write(&lab.a, ".gitattributes", "*.key filter=crypt\n");
    write(&lab.a, "prod.key", "the real key");
    commit(&lab.a, "first");
    let left = stayed(&lab).await;
    assert!(left.contains(&("prod.key".into(), Why::Secret)), "{left:?}");
    assert!(!lab.b.join("prod.key").exists());
}

#[tokio::test]
async fn an_address_with_a_token_stays_wherever_it_is_written() {
    let lab = Lab::new();
    repository(&lab.a);
    commit(&lab.a, "first");
    let address = "https://me:TOKEN@example.invalid/x.git";
    for key in ["branch.main.remote", "remote.pushDefault"] {
        git(&lab.a, &["config", key, address]);
    }
    for (name, last) in [("url", "insteadOf"), ("remote", "fetch"), ("http", "proxy")] {
        let key = format!("{name}.{address}.{last}");
        git(&lab.a, &["config", &key, "https://example.invalid/"]);
    }
    let left = stayed(&lab).await;
    assert!(!format!("{left:?}").contains("TOKEN"), "{left:?}");
    assert!(left.contains(&(".git/config:url.*.insteadof".into(), Why::Setting)));
    assert!(left
        .iter()
        .any(|(path, why)| path.ends_with("branch.main.remote") && *why == Why::Credential));
    assert!(!read(&lab.b, ".git/config").contains("TOKEN"));
}

#[tokio::test]
async fn what_a_link_leads_to_is_left_alone() {
    let lab = Lab::new();
    let data = lab.at.path().join("data");
    write(&data, "cache/index", "precious");
    repository(&lab.a);
    write(&lab.a, ".gitignore", "cache\n");
    link(&lab.a, data.to_str().unwrap(), "data");
    commit(&lab.a, "first");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    fs::remove_file(lab.b.join("data")).unwrap();
    write(&lab.b, "data/readme", "now a folder");
    write(&lab.b, "data/cache/z", "z");
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&data, "cache/index"), "precious");
    assert_eq!(read(&lab.a, "data/readme"), "now a folder");
    assert!(!lab.a.join("data/cache").exists());
}

#[tokio::test]
async fn an_ignored_folder_in_which_something_arrives_keeps_its_own() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, ".gitignore", "config/*.local\nout/\n");
    commit(&lab.a, "first");
    write(&lab.a, "config/db.local", "mine");
    write(&lab.a, "config/.env", "KEY=1");
    write(&lab.a, "out/.env", "KEY=2");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "out/readme", "r");
    git(&lab.b, &["add", "-f", "out/readme"]);
    git(&lab.b, &["commit", "-q", "-m", "second"]);
    // git lists `out` one by one now, so `readme` travels.
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    for (path, text) in [
        ("config/db.local", "mine"),
        ("config/.env", "KEY=1"),
        ("out/.env", "KEY=2"),
        ("out/readme", "r"),
    ] {
        assert_eq!(read(&lab.a, path), text, "{path}");
    }
}

#[tokio::test]
async fn a_file_of_ones_own_is_not_replaced_by_one_that_arrives() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, ".gitignore", "notes\n");
    commit(&lab.a, "first");
    write(&lab.a, "notes", "mine");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "notes", "the box's");
    git(&lab.b, &["add", "-f", "notes"]);
    git(&lab.b, &["commit", "-q", "-m", "second"]);
    let before = listing(&lab.a);
    let error = lab.carry("two", &lab.b, &lab.a).await.unwrap_err();
    let own = MoveError::Refused(Refusal::OwnFile("notes".into()));
    assert_eq!(error, own);
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "put back");
    // The same bytes are no conflict.
    write(&lab.a, "notes", "the box's");
    lab.carry("three", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "notes"), "the box's");
}

#[tokio::test]
async fn an_edit_at_the_destination_during_the_transfer_is_not_replaced() {
    let lab = Lab::new();
    write(&lab.a, "x", "one");
    write(&lab.a, "keep", "two");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "x", "from the box");
    for (n, path) in ["x", "new.txt"].into_iter().enumerate() {
        let name = format!("back-{n}");
        let own = lab.a.clone();
        let to = Hooked::new(&lab.a).before("arrive", move || {
            write(&own, path, "an editor saved this");
            Ok(())
        });
        let answer = lab.mover.carry(&key(&name), &open(&lab.b), &to).await;
        assert_eq!(answer.unwrap_err(), MoveError::HasWork(path.into()));
        lab.give_up(&name, &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(&lab.a, path), "an editor saved this");
        // As it was, for the next one.
        write(&lab.a, "x", "one");
    }
}

#[tokio::test]
async fn a_commit_made_in_what_arrived_is_kept_when_it_is_given_up() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "1");
    commit(&lab.a, "first");
    let there = lab.b.clone();
    let from = Hooked::new(&lab.a).before("unchanged", move || {
        write(&there, "x", "2");
        commit(&there, "someone's commit");
        // Every file is as it arrived again.
        write(&there, "x", "1");
        commit(&there, "someone's second");
        Err(MoveError::Lost)
    });
    let answer = lab.mover.carry(&key("one"), &from, &open(&lab.b)).await;
    assert_eq!(answer.unwrap_err(), MoveError::Lost);
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    assert!(listing(&lab.b).is_empty());
    assert_eq!(open(&lab.b).kept().await.unwrap(), [key("one")]);
    let kept = lab.b.join(".workspace-sdk/move/moves/move-one/given-up/0");
    let log = git(&kept, &["log", "--format=%s"]);
    assert!(log.contains("someone's second"), "{log}");
}

#[tokio::test]
async fn what_cannot_be_compared_is_kept_when_a_move_is_given_up() {
    let lab = Lab::new();
    write(&lab.a, "folder/x", "1");
    let there = lab.b.clone();
    let from = Hooked::new(&lab.a).before("unchanged", move || {
        // The SDK does not follow it, so it cannot say what is there.
        link(&there, "/nowhere", "folder/.git");
        Err(MoveError::Lost)
    });
    let answer = lab.mover.carry(&key("one"), &from, &open(&lab.b)).await;
    answer.unwrap_err();
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    assert!(listing(&lab.b).is_empty());
    let kept = lab.b.join(".workspace-sdk/move/moves/move-one/given-up/0");
    assert!(fs::symlink_metadata(kept.join("folder/.git")).is_ok());
}

#[tokio::test]
async fn a_late_request_to_arrive_does_not_bring_back_what_was_undone() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let (from, to) = (open(&lab.a), open(&lab.b));
    let one = key("one");
    let checkpoint = from.leave(&one, Secrets::Stay).await.unwrap();
    let need = to.need(&one, &checkpoint).await.unwrap();
    let blobs = need.blobs.into_iter().map(|(blob, _)| blob).collect();
    send(&one, &from, &to, blobs).await;
    to.arrive(&one, &Packed::new()).await.unwrap();
    write(&lab.b, "x", "someone wrote this");
    // Undone, but the telling failed right after.
    let undone = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&undone);
    let kept = lab.b.join(".workspace-sdk/move/moves/move-one/given-up");
    let to = open_with(
        &lab.b,
        Some(Arc::new(move |step| {
            if step == "remove" && kept.exists() {
                seen.store(true, Ordering::SeqCst);
                return Err(io::Error::other("a crash"));
            }
            Ok(())
        })),
    );
    lab.mover
        .give_up(&one, Some(&from), Some(&to))
        .await
        .unwrap_err();
    assert!(undone.load(Ordering::SeqCst));
    // It may be received again, but it never replaces what was kept.
    let _ = open(&lab.b).arrive(&one, &Packed::new()).await;
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    assert!(listing(&lab.b).is_empty());
    let kept = lab.b.join(".workspace-sdk/move/moves/move-one/given-up");
    assert_eq!(read(&kept, "0/x"), "someone wrote this");
}

/// The other machine says for ever that it is working.
fn busy_for_ever(root: &Path) -> Hooked {
    let mut folder = Hooked::new(root);
    folder.takes = Duration::from_secs(1 << 30);
    folder
}
#[tokio::test(start_paused = true)]
async fn neither_end_waits_for_the_other_to_be_told() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let one = key("one");
    let checkpoint = open(&lab.a).leave(&one, Secrets::Stay).await.unwrap();
    open(&lab.b).need(&one, &checkpoint).await.unwrap();
    let hour = Duration::from_secs(3600);
    let (stuck, to) = (busy_for_ever(&lab.a), open(&lab.b));
    let asked = lab.mover.give_up(&one, Some(&stuck), Some(&to));
    tokio::time::timeout(hour, asked).await.unwrap_err();
    assert_eq!(to.standing().await, Ok(Standing::Free));
    let (from, stuck) = (open(&lab.a), busy_for_ever(&lab.b));
    let asked = lab.mover.give_up(&one, Some(&from), Some(&stuck));
    tokio::time::timeout(hour, asked).await.unwrap_err();
    assert_eq!(from.standing().await, Ok(Standing::Free));
}

#[tokio::test]
async fn a_side_that_is_gone_does_not_hold_the_other() {
    // The box is gone for good before the decision.
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let checkpoint = open(&lab.b)
        .leave(&key("two"), Secrets::Stay)
        .await
        .unwrap();
    let laptop = open(&lab.a);
    laptop.need(&key("two"), &checkpoint).await.unwrap();
    let answer = lab.mover.give_up(&key("two"), None, Some(&laptop)).await;
    assert_eq!(answer, Err(MoveError::Lost));
    assert_eq!(laptop.standing().await, Ok(Standing::Away));
    // And after it: the work goes on where it arrived.
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let gone = Hooked::new(&lab.a).before("vacate", || Err(MoveError::Lost));
    let to = open(&lab.b);
    let answer = lab.mover.carry(&key("one"), &gone, &to).await;
    assert_eq!(answer.unwrap_err(), MoveError::Lost);
    drop(to.work().unwrap());
    // Also when the source cannot even be opened.
    let late = lab.mover.give_up(&key("one"), None, Some(&to)).await;
    assert_eq!(late, Err(MoveError::Lost));
    drop(to.work().unwrap());
    // Asked again, it tells the source, which still knows what stayed.
    let again = lab.mover.carry(&key("one"), &open(&lab.a), &to).await;
    assert_eq!(again.unwrap().left_behind, Some(vec![]));
    let again = lab.mover.carry(&key("one"), &open(&lab.a), &to).await;
    assert_eq!(again.unwrap().left_behind, None);
}

#[tokio::test]
async fn an_edit_while_everything_is_put_in_place_stops_the_move() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let (there, done) = (lab.b.clone(), AtomicBool::new(false));
    let to = open_with(
        &lab.b,
        Some(Arc::new(move |step| {
            if step == "flush" && there.join("x").exists() && !done.swap(true, Ordering::SeqCst) {
                write(&there, "x", "an editor saved this");
            }
            Ok(())
        })),
    );
    let answer = lab.mover.carry(&key("one"), &open(&lab.a), &to).await;
    assert_eq!(answer.unwrap_err(), MoveError::Disturbed("x".into()));
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    let kept = lab.b.join(".workspace-sdk/move/moves/move-one/given-up/0");
    assert_eq!(read(&kept, "x"), "an editor saved this");
}

#[tokio::test]
async fn edits_that_rules_would_leave_out_are_kept_too() {
    for (path, rules) in [
        (".npmrc", ""),
        ("dist/app.js", "dist/\n"),
        ("dist/new", "dist/\n"),
    ] {
        let lab = Lab::new();
        repository(&lab.a);
        write(&lab.a, ".gitignore", rules);
        write(&lab.a, ".npmrc", "original");
        write(&lab.a, "dist/app.js", "original");
        git(&lab.a, &["add", "-f", "."]);
        commit(&lab.a, "first");
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        write(&lab.b, "y", "from the box");
        let laptop = lab.a.clone();
        let from = Hooked::new(&lab.b).before("unchanged", move || {
            write(&laptop, path, "hours of work");
            Err(MoveError::Lost)
        });
        let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
        answer.unwrap_err();
        lab.give_up("two", &lab.b, &lab.a).await.unwrap();
        let kept = lab.a.join(".workspace-sdk/move/moves/move-two/given-up/0");
        assert_eq!(read(&kept, path), "hours of work");
        assert_eq!(read(&lab.a, ".npmrc"), "original");
    }
}

#[tokio::test]
async fn work_that_arrived_is_not_replaced_by_another_project() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let other = lab.at.path().join("other");
    write(&other, "y", "another project");
    let answer = lab.carry("two", &other, &lab.b).await;
    assert_eq!(answer, Err(MoveError::HasWork("x".into())));
    lab.give_up("two", &other, &lab.b).await.unwrap();
    drop(open(&lab.b).work().unwrap());
    // Nor when it once left from here and came back the same.
    lab.carry("three", &lab.b, &lab.a).await.unwrap();
    lab.carry("four", &lab.a, &lab.b).await.unwrap();
    let answer = lab.carry("five", &other, &lab.b).await;
    assert_eq!(answer, Err(MoveError::HasWork("x".into())));
}

#[tokio::test]
async fn a_key_is_not_used_for_the_way_back() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "x", "2");
    let back = lab.carry("one", &lab.b, &lab.a).await.unwrap_err();
    assert!(matches!(back, MoveError::InvalidInput(_)), "{back}");
    assert_eq!(open(&lab.a).standing().await, Ok(Standing::Away));
    assert_eq!(open(&lab.b).standing().await, Ok(Standing::Free));
    assert_eq!(read(&lab.b, "x"), "2");
    // Nor can one end be told what is for the other while it is held.
    let two = key("two");
    open(&lab.b).leave(&two, Secrets::Stay).await.unwrap();
    let wrong = open(&lab.b).release(&two, End::Destination).await;
    assert!(matches!(wrong, Err(MoveError::InvalidInput(_))));
    assert_eq!(open(&lab.b).standing().await, Ok(Standing::Leaving(two)));
}

#[tokio::test]
async fn the_destination_waits_for_its_programs_too() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    let permit: WorkPermit = open(&lab.b).work().unwrap();
    let error = lab.carry("one", &lab.a, &lab.b).await.unwrap_err();
    assert!(matches!(error, MoveError::Busy(_)), "{error}");
    assert!(listing(&lab.b).is_empty());
    drop(permit);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
}

#[tokio::test]
async fn received_bytes_are_read_again_before_they_are_used() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "the right bytes");
    write(&lab.a, "copy", "the right bytes");
    commit(&lab.a, "first");
    write(&lab.a, ".git/MERGE_MSG", "half a merge");
    let incoming = lab.b.join(".workspace-sdk/move/moves/move-one/incoming");
    let spoilt = AtomicBool::new(false);
    let to = Hooked::new(&lab.b).before("arrive", move || {
        // As a power cut can leave them.
        if !spoilt.swap(true, Ordering::SeqCst) {
            for file in fs::read_dir(&incoming).unwrap() {
                fs::write(file.unwrap().path(), "").unwrap();
            }
        }
        Ok(())
    });
    let answer = lab.mover.carry(&key("one"), &open(&lab.a), &to).await;
    assert!(matches!(answer, Err(MoveError::Damaged(_))), "{answer:?}");
    assert!(listing(&lab.b).is_empty());
    // Each is found, thrown away and sent again.
    let from = open(&lab.a);
    let mut again = 0;
    while let Err(error) = lab.mover.carry(&key("one"), &from, &to).await {
        assert!(matches!(error, MoveError::Damaged(_)), "{error}");
        again += 1;
        assert!(again < 9);
    }
    same(&listing(&lab.a), &listing(&lab.b), "there");
}

#[tokio::test]
async fn what_a_crash_left_of_an_ended_move_is_deleted_by_the_next() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let left = ".workspace-sdk/move/moves/move-one";
    for root in [&lab.a, &lab.b] {
        write(root, &format!("{left}/incoming/half"), "a copy of a file");
    }
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    for root in [&lab.a, &lab.b] {
        assert!(!root.join(left).exists(), "{}", root.display());
    }
}

#[tokio::test]
async fn a_move_given_up_late_ends_as_it_was_decided() {
    let lab = Lab::new();
    write(&lab.a, "x", "1");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let late = lab.give_up("one", &lab.a, &lab.b).await;
    assert_eq!(late, Err(MoveError::Decided(Decision::Moved)));
    assert_eq!(open(&lab.a).standing().await, Ok(Standing::Away));
}
