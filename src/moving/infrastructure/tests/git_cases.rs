//! What git keeps, and how it can look on the way there and back.
use super::lab::*;
use crate::moving::{MoveError, Refusal};
use std::{
    fs, io,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

/// `lab.a` as a linked worktree of another repository, which is answered.
fn as_worktree(lab: &Lab) -> PathBuf {
    let main = lab.at.path().join("main");
    repository(&main);
    write(&main, "x", "1");
    commit(&main, "first");
    fs::remove_dir(&lab.a).unwrap();
    let at = lab.a.to_str().unwrap();
    git(&main, &["worktree", "add", "-q", "-b", "work", at]);
    main
}

#[tokio::test]
async fn an_empty_file_and_an_empty_state_file_are_the_same_bytes() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "pkg/__init__.py", "");
    write(&lab.a, "x", "base\n");
    commit(&lab.a, "base");
    git(&lab.a, &["checkout", "-q", "-b", "side"]);
    write(&lab.a, "x", "side\n");
    commit(&lab.a, "side");
    git(&lab.a, &["checkout", "-q", "main"]);
    write(&lab.a, "x", "main\n");
    commit(&lab.a, "main");
    assert!(!try_git(&lab.a, &["merge", "side"]).0);
    assert_eq!(read(&lab.a, ".git/MERGE_MODE"), "");
    let before = listing(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    same(&before, &listing(&lab.b), "there");
}

#[tokio::test]
async fn a_state_file_that_became_a_folder_can_be_put_back() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "1");
    commit(&lab.a, "first");
    write(&lab.a, ".git/rebase-merge/done", "pick\n");
    write(&lab.a, ".git/rebase-merge/head-name", "refs/heads/main\n");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    fs::remove_file(lab.b.join(".git/rebase-merge/done")).unwrap();
    write(&lab.b, ".git/rebase-merge/done/x", "pick\n");
    let before = listing(&lab.a);
    let from = Hooked::new(&lab.b).before("unchanged", || Err(MoveError::Lost));
    let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
    answer.unwrap_err();
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "put back");
    assert_eq!(read(&lab.a, ".git/rebase-merge/done"), "pick\n");
}

#[tokio::test]
async fn a_stash_made_in_another_worktree_during_the_transfer_stays() {
    let lab = Lab::new();
    let main = as_worktree(&lab);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "y", "from the box");
    let other = main.clone();
    let to = Hooked::new(&lab.a).before("arrive", move || {
        write(&other, "x", "hours of work");
        git(&other, &["stash", "-q"]);
        Ok(())
    });
    lab.mover
        .carry(&key("two"), &open(&lab.b), &to)
        .await
        .unwrap();
    assert_eq!(read(&lab.a, "y"), "from the box");
    assert_eq!(git(&main, &["stash", "list"]).lines().count(), 1);
    git(&main, &["stash", "pop", "-q"]);
    assert_eq!(read(&main, "x"), "hours of work");
}

#[tokio::test]
async fn a_stash_from_the_box_reaches_a_repository_with_worktrees() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "1");
    commit(&lab.a, "first");
    git(&lab.a, &["worktree", "add", "-q", "-b", "work", "wt"]);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "x", "2");
    git(&lab.b, &["stash", "-q"]);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(git(&lab.a, &["stash", "list"]).lines().count(), 1);
    git(&lab.a, &["stash", "pop", "-q"]);
    assert_eq!(read(&lab.a, "x"), "2");
}

#[tokio::test]
async fn a_branch_another_worktree_works_on_is_not_moved_under_it() {
    let lab = Lab::new();
    let main = as_worktree(&lab);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["checkout", "-q", "main"]);
    write(&lab.b, "x", "from the box");
    commit(&lab.b, "second");
    let before = (listing(&main), listing(&lab.a));
    let error = lab.carry("two", &lab.b, &lab.a).await.unwrap_err();
    let taken = Refusal::CheckedOutElsewhere("refs/heads/main".into());
    assert_eq!(error, MoveError::Refused(taken));
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    same(&before.0, &listing(&main), "the other worktree");
    same(&before.1, &listing(&lab.a), "put back");
}

#[tokio::test]
async fn work_in_other_worktrees_does_not_stop_a_move() {
    let lab = Lab::new();
    let main = as_worktree(&lab);
    let other = main.clone();
    let from = Hooked::new(&lab.a).before("unchanged", move || {
        write(&other, "x", "went on");
        commit(&other, "went on");
        write(&other, "x", "and on");
        git(&other, &["stash", "-q"]);
        Ok(())
    });
    lab.mover
        .carry(&key("one"), &from, &open(&lab.b))
        .await
        .unwrap();
    // Nor does a branch made where the work is away from, which stays.
    git(&main, &["branch", "mine"]);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    for (made, text) in [("log", "went on"), ("branch", "mine")] {
        assert!(git(&main, &[made]).contains(text), "{made}");
    }
    assert_eq!(git(&main, &["stash", "list"]).lines().count(), 1);
}

#[tokio::test]
async fn a_branch_made_while_the_work_is_away_stays() {
    let lab = Lab::new();
    repository(&lab.a);
    commit(&lab.a, "first");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.a, &["branch", "mine"]);
    write(&lab.b, "x", "from the box");
    commit(&lab.b, "second");
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert!(git(&lab.a, &["branch"]).contains("mine"));
    assert_eq!(read(&lab.a, "x"), "from the box");
}

#[tokio::test]
async fn a_ref_that_follows_another_survives_a_crash() {
    let origin = "refs/remotes/origin/HEAD";
    for give_up in [false, true] {
        let lab = Lab::new();
        repository(&lab.a);
        write(&lab.a, "x", "1");
        commit(&lab.a, "first");
        for name in ["main", "dev"] {
            let name = format!("refs/remotes/origin/{name}");
            git(&lab.a, &["update-ref", &name, "HEAD"]);
        }
        let main = "refs/remotes/origin/main";
        let dev = "refs/remotes/origin/dev";
        git(&lab.a, &["symbolic-ref", origin, main]);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        git(&lab.b, &["symbolic-ref", origin, dev]);
        // It fails right after the ref was changed.
        let changed = Arc::new(AtomicU64::new(0));
        let to = open_with(
            &lab.a,
            Some(Arc::new(move |step| {
                if step == "git ref" {
                    changed.fetch_add(1, Ordering::SeqCst);
                } else if changed.load(Ordering::SeqCst) > 0 {
                    return Err(io::Error::other("a crash"));
                }
                Ok(())
            })),
        );
        let answer = lab.mover.carry(&key("two"), &open(&lab.b), &to).await;
        assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
        let now = if give_up {
            lab.give_up("two", &lab.b, &lab.a).await.unwrap();
            main
        } else {
            lab.carry("two", &lab.b, &lab.a).await.unwrap();
            dev
        };
        assert_eq!(git(&lab.a, &["symbolic-ref", origin]).trim(), now);
    }
}

#[tokio::test]
async fn more_or_all_of_a_history_can_be_fetched_on_the_way() {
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
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let count = |at| git(at, &["rev-list", "--count", "HEAD"]).trim().to_owned();
    git(&lab.b, &["fetch", "-q", "--deepen", "1"]);
    // Given up after all was there, it is cut where it was.
    let before = listing(&lab.a);
    let from = Hooked::new(&lab.b).before("unchanged", || Err(MoveError::Lost));
    let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
    answer.unwrap_err();
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "put back");
    assert_eq!(count(&lab.a), "2");
    lab.carry("three", &lab.b, &lab.a).await.unwrap();
    assert_eq!(count(&lab.a), "3");
    lab.carry("four", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["fetch", "-q", "--unshallow"]);
    lab.carry("five", &lab.b, &lab.a).await.unwrap();
    assert_eq!(count(&lab.a), "5");
    assert!(!lab.a.join(".git/shallow").exists());
    lab.carry("six", &lab.a, &lab.b).await.unwrap();
    same(&listing(&lab.a), &listing(&lab.b), "there again");
}

#[tokio::test]
async fn commits_that_were_replaced_can_be_found_until_they_are_let_go() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "x", "1");
    commit(&lab.a, "first");
    write(&lab.a, "x", "2");
    commit(&lab.a, "second");
    let old = git(&lab.a, &["rev-parse", "HEAD"]);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["reset", "-q", "--hard", "HEAD~1"]);
    write(&lab.b, "x", "3");
    commit(&lab.b, "another");
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    let kept = [
        "for-each-ref",
        "--format=%(objectname)",
        "refs/workspace-sdk",
    ];
    assert!(git(&lab.a, &kept).contains(old.trim()));
    git(&lab.a, &["reflog", "expire", "--expire=now", "--all"]);
    git(&lab.a, &["gc", "-q", "--prune=now"]);
    git(&lab.a, &["cat-file", "-e", old.trim()]);
    crate::moving::IFolder::let_go(&open(&lab.a), &key("two"))
        .await
        .unwrap();
    assert_eq!(git(&lab.a, &kept), "");
}

#[tokio::test]
async fn a_repository_without_commits_and_names_that_become_folders() {
    for format in ["sha1", "sha256"] {
        let lab = Lab::new();
        let format = format!("--object-format={format}");
        git(&lab.a, &["init", "-q", "-b", "main", &format]);
        write(&lab.a, "planned", "z");
        git(&lab.a, &["add", "-N", "planned"]);
        let before = listing(&lab.a);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        same(&before, &listing(&lab.b), "there");
        commit(&lab.b, "first");
        git(&lab.b, &["branch", "d"]);
        git(&lab.b, &["pack-refs", "--all"]);
        lab.carry("two", &lab.b, &lab.a).await.unwrap();
        same(&listing(&lab.b), &listing(&lab.a), "back");
        git(&lab.a, &["branch", "-D", "d"]);
        git(&lab.a, &["branch", "d/e"]);
        lab.carry("three", &lab.a, &lab.b).await.unwrap();
        same(&listing(&lab.a), &listing(&lab.b), "there again");
    }
}
