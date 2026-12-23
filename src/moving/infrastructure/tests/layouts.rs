//! How a repository can be kept on the disk, what is refused of it, and what
//! happens to one that someone uses meanwhile.
use super::lab::*;
use crate::moving::{
    infrastructure::{disk::Fault, layout::holds_repository},
    IFolder, MoveError, Refusal, Why,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

fn first(at: &Path) {
    repository(at);
    write(at, "x", "1");
    commit(at, "first");
}
/// A worktree of the repository at `of`, outside of the folder.
fn worktree(lab: &Lab, of: &Path) -> PathBuf {
    let out = lab.at.path().join("outside");
    let at = out.to_str().unwrap();
    git(of, &["worktree", "add", "-q", "-b", "feature", at]);
    out
}
fn submodule(lab: &Lab, at: &Path, name: &str) {
    let library = lab.at.path().join("library");
    first(&library);
    first(at);
    let url = library.to_str().unwrap();
    git(at, &["submodule", "--quiet", "add", url, name]);
    commit(at, "second");
}
fn refusal(answer: Result<(), MoveError>) -> String {
    match answer {
        Err(MoveError::Refused(Refusal::Layout(what))) => what,
        other => panic!("{other:?}"),
    }
}
/// Run `act` right before the `n`th step called `name`.
fn during(name: &'static str, n: u64, act: impl Fn() + Send + Sync + 'static) -> Option<Fault> {
    let steps = AtomicU64::new(0);
    Some(Arc::new(move |step| {
        if step == name && steps.fetch_add(1, Ordering::SeqCst) == n {
            act();
        }
        Ok(())
    }))
}

/// What cannot come back is refused before it leaves, and the folder is as it
/// was.
#[tokio::test]
async fn what_could_not_come_back_does_not_leave() {
    type Make = fn(&Lab);
    let layouts: [(&str, Make); 11] = [
        (
            ".: the refs/heads/old only stands for refs/heads/main, and worktrees share the repository, \
             or it is kept elsewhere. Check out refs/heads/main wherever refs/heads/old is, then \
             remove the name with `git symbolic-ref -d refs/heads/old`",
            |lab| {
                first(&lab.a);
                worktree(lab, &lab.a);
                git(&lab.a, &["symbolic-ref", "refs/heads/old", "refs/heads/main"]);
            },
        ),
        ("sub: it borrows objects by a relative path", |lab| {
            submodule(lab, &lab.a, "sub");
            let relative = "../../../../../library/.git/objects\n";
            let file = ".git/modules/sub/objects/info/alternates";
            write(&lab.a, file, relative);
        }),
        (
            "wt: its repository is not where it says (`git worktree repair` can help)",
            |lab| {
                first(&lab.a);
                write(&lab.a, "wt/.git", "gitdir: /not/there/.git/worktrees/wt\n");
            },
        ),
        ("lib: it has other worktrees", |lab| {
            first(&lab.a.join("lib"));
            worktree(lab, &lab.a.join("lib"));
        }),
        ("sub: it has other worktrees", |lab| {
            submodule(lab, &lab.a, "sub");
            worktree(lab, &lab.a.join("sub"));
        }),
        ("sub: a submodule of a repository with worktrees", |lab| {
            submodule(lab, &lab.a, "sub");
            worktree(lab, &lab.a);
        }),
        ("sub: it names its repository by a full path", |lab| {
            submodule(lab, &lab.a, "sub");
            let own = lab.a.canonicalize().unwrap().join(".git/modules/sub");
            write(&lab.a, "sub/.git", format!("gitdir: {}\n", own.display()));
        }),
        ("sub: it is not kept in the repository around it", |lab| {
            first(&lab.a.join("sub"));
            fs::rename(lab.a.join("sub/.git"), lab.a.join("kept")).unwrap();
            write(&lab.a, "sub/.git", "gitdir: ../kept\n");
        }),
        (".: a link in its .git", |lab| {
            // As git's own script `git-new-workdir` makes it.
            first(&lab.a);
            let main = lab.at.path().join("main");
            fs::rename(lab.a.join(".git/refs"), &main).unwrap();
            link(&lab.a, main.to_str().unwrap(), ".git/refs");
        }),
        (".: it borrows objects by a relative path", |lab| {
            first(&lab.at.path().join("base"));
            fs::remove_dir(&lab.a).unwrap();
            git(lab.at.path(), &["clone", "-q", "--shared", "base", "a"]);
            let relative = "../../../base/.git/objects\n";
            write(&lab.a, ".git/objects/info/alternates", relative);
        }),
        ("lib: it has other worktrees", |lab| {
            first(&lab.a.join("lib"));
            let at = &["worktree", "add", "-q", "-b", "wt", "../lib-wt"];
            git(&lab.a.join("lib"), at);
        }),
    ];
    for (why, make) in layouts {
        let lab = Lab::new();
        make(&lab);
        assert_eq!(refusal(lab.carry("one", &lab.a, &lab.b).await), why);
        lab.give_up("one", &lab.a, &lab.b).await.unwrap();
        drop(open(&lab.a).work().unwrap());
        // Nor does something arrive over it.
        let lab = Lab::new();
        make(&lab);
        write(&lab.b, "y", "1");
        assert_eq!(refusal(lab.carry("one", &lab.b, &lab.a).await), why);
        lab.give_up("one", &lab.b, &lab.a).await.unwrap();
        drop(open(&lab.a).work().unwrap());
    }
}

#[tokio::test]
async fn unusable_ignore_rules_are_refused_and_can_be_repaired() {
    for name in [".gitignore", ".workspaceignore"] {
        let lab = Lab::new();
        write(&lab.a, "rules", "x\n");
        link(&lab.a, "rules", name);
        let answer = lab.carry("one", &lab.a, &lab.b).await;
        let refused = matches!(answer, Err(MoveError::Refused(Refusal::IgnoreRules(_))));
        assert!(refused, "{answer:?}");
        fs::remove_file(lab.a.join(name)).unwrap();
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
    }
}

#[tokio::test]
async fn a_repository_that_others_need_cannot_be_taken_away() {
    let lab = Lab::new();
    first(&lab.a);
    let out = worktree(&lab, &lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&out, "y", "a day of work");
    commit(&out, "a day of work");
    fs::remove_dir_all(lab.b.join(".git")).unwrap();
    let what = refusal(lab.carry("two", &lab.b, &lab.a).await);
    assert!(what.contains("did not come back"), "{what}");
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    assert!(git(&out, &["log", "--format=%s"]).contains("a day of work"));
    // Nor the one that holds a submodule.
    let lab = Lab::new();
    submodule(&lab, &lab.a, "sub");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    let before = listing(&lab.a);
    fs::remove_dir_all(lab.b.join(".git")).unwrap();
    let what = refusal(lab.carry("two", &lab.b, &lab.a).await);
    assert!(what.starts_with("sub: "), "{what}");
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "put back");
}

#[tokio::test]
async fn a_worktree_in_the_folder_stays_with_its_work() {
    let lab = Lab::new();
    first(&lab.a);
    let at = "agents/one";
    git(&lab.a, &["worktree", "add", "-q", "-b", "one", at]);
    write(&lab.a, "agents/one/x", "not committed");
    write(&lab.a, "agents/readme", "1");
    let (from, to) = (open(&lab.a), open(&lab.b));
    let carried = lab.mover.carry(&key("one"), &from, &to).await;
    let left = carried.unwrap().left_behind.unwrap();
    let named = left.iter().any(|l| l.path == at && l.why == Why::Worktree);
    assert!(named && !lab.b.join(at).exists(), "{left:?}");
    assert!(git(&lab.b, &["branch"]).contains("one"));
    write(&lab.b, "x", "from the box");
    commit(&lab.b, "second");
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "x"), "from the box");
    assert_eq!(read(&lab.a, "agents/one/x"), "not committed");
    let status = git(&lab.a.join(at), &["status", "--short"]);
    assert_eq!(status.trim(), "M x");
}

#[tokio::test]
async fn a_worktree_in_the_folder_has_to_have_a_place_to_come_back_to() {
    for ignored in ["", "agents/all/\n"] {
        let lab = Lab::new();
        repository(&lab.a);
        write(&lab.a, ".gitignore", ignored);
        write(&lab.a, "agents/readme", "1");
        commit(&lab.a, "first");
        let at = "agents/all/one";
        git(&lab.a, &["worktree", "add", "-q", "-b", "one", at]);
        write(&lab.a, "agents/all/one/x", "a day of work");
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        fs::remove_dir_all(lab.b.join("agents")).unwrap();
        let answer = lab.carry("two", &lab.b, &lab.a).await;
        let refused = matches!(answer, Err(MoveError::Refused(Refusal::OwnFile(_))));
        assert!(refused, "{answer:?}");
        lab.give_up("two", &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(&lab.a, "agents/all/one/x"), "a day of work");
    }
}

/// `lab.a` as a worktree on no branch, of the repository that is answered.
fn on_no_branch(lab: &Lab) -> PathBuf {
    let main = lab.at.path().join("main");
    first(&main);
    fs::remove_dir(&lab.a).unwrap();
    let at = lab.a.to_str().unwrap();
    git(&main, &["worktree", "add", "-q", "--detach", at]);
    main
}
fn clean_up(at: &Path) {
    git(at, &["reflog", "expire", "--expire=now", "--all"]);
    git(at, &["gc", "-q", "--prune=now"]);
}

#[tokio::test]
async fn work_on_no_branch_done_after_a_crash_is_kept() {
    let lab = Lab::new();
    let main = on_no_branch(&lab);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "z", "from the box");
    // What arrived is in place, and what is checked out is not changed yet.
    let flushes = AtomicU64::new(0);
    let crash: Fault = Arc::new(move |step| {
        if step == "flush" && flushes.fetch_add(1, Ordering::SeqCst) >= 4 {
            return Err(io::Error::other("a crash"));
        }
        Ok(())
    });
    let to = open_with(&lab.a, Some(crash));
    let answer = lab.mover.carry(&key("two"), &open(&lab.b), &to).await;
    assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
    write(&lab.a, "mine", "1");
    commit(&lab.a, "someone");
    let mine = git(&lab.a, &["rev-parse", "HEAD"]);
    fs::remove_file(lab.a.join("mine")).unwrap();
    let answer = lab.carry("two", &lab.b, &lab.a).await;
    assert_eq!(answer, Err(MoveError::Disturbed(".git".into())));
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
    clean_up(&main);
    git(&main, &["cat-file", "-e", mine.trim()]);
}

#[tokio::test]
async fn staged_work_is_kept_while_git_holds_a_lock_and_when_asked_twice() {
    let lab = Lab::new();
    let main = on_no_branch(&lab);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "z", "from the box");
    let lock = main.join(".git/worktrees/a/index.lock");
    let (there, held) = (lab.a.clone(), lock.clone());
    let from = Hooked::new(&lab.b).before("unchanged", move || {
        write(&there, "mine", "1");
        commit(&there, "someone");
        for n in 0..6 {
            write(&there, &format!("s{n}"), format!("only staged {n}"));
        }
        git(&there, &["add", "-A"]);
        fs::write(&held, "").unwrap();
        Err(MoveError::Lost)
    });
    let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
    answer.unwrap_err();
    let answer = lab.give_up("two", &lab.b, &lab.a).await;
    assert!(matches!(answer, Err(MoveError::Busy(_))), "{answer:?}");
    fs::remove_file(lock).unwrap();
    let heads = AtomicU64::new(0);
    let crash: Fault = Arc::new(move |step| {
        if step == "git head" && heads.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(io::Error::other("a crash"));
        }
        Ok(())
    });
    let to = open_with(&lab.a, Some(crash));
    let (two, from) = (key("two"), open(&lab.b));
    let answer = lab.mover.give_up(&two, Some(&from), Some(&to)).await;
    assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
    let answer = lab.mover.give_up(&two, Some(&from), Some(&to)).await;
    answer.unwrap();
    clean_up(&main);
    let kept = ".workspace-sdk/move/moves/move-two/given-up/0/git/index";
    fs::copy(lab.a.join(kept), main.join(".git/index")).unwrap();
    for n in 0..6 {
        let staged = git(&main, &["show", &format!(":s{n}")]);
        assert_eq!(staged, format!("only staged {n}"));
    }
}

#[tokio::test]
async fn a_repository_kept_elsewhere_goes_on_after_a_crash() {
    let lab = Lab::new();
    let kept = lab.at.path().join("kept.git");
    let at = kept.to_str().unwrap();
    git(
        &lab.a,
        &["init", "-q", "-b", "main", "--separate-git-dir", at],
    );
    write(&lab.a, "x", "1");
    commit(&lab.a, "first");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "x", "stashed");
    git(&lab.b, &["stash", "-q"]);
    write(&lab.b, "x", "2");
    commit(&lab.b, "second");
    let shifts = AtomicU64::new(0);
    let crash: Fault = Arc::new(move |step| {
        if step == "shift" && shifts.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(io::Error::other("a crash"));
        }
        Ok(())
    });
    let to = open_with(&lab.a, Some(crash));
    let from = open(&lab.b);
    let answer = lab.mover.carry(&key("two"), &from, &to).await;
    assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
    lab.mover.carry(&key("two"), &from, &to).await.unwrap();
    assert_eq!(read(&lab.a, "x"), "2");
    assert_eq!(git(&lab.a, &["stash", "list"]).lines().count(), 1);
}

#[tokio::test]
async fn giving_up_leaves_branches_that_other_worktrees_need() {
    let lab = Lab::new();
    first(&lab.a);
    git(&lab.a, &["branch", "topic"]);
    git(&lab.a, &["branch", "plain"]);
    let out = worktree(&lab, &lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["branch", "-D", "topic", "plain"]);
    git(&lab.b, &["checkout", "-q", "-b", "fresh"]);
    write(&lab.b, "y", "1");
    commit(&lab.b, "from the box");
    git(&lab.b, &["checkout", "-q", "main"]);
    let other = out.clone();
    let from = Hooked::new(&lab.b).before("unchanged", move || {
        git(&other, &["branch", "topic/two"]);
        git(&other, &["checkout", "-q", "fresh"]);
        Err(MoveError::Lost)
    });
    let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
    answer.unwrap_err();
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(git(&out, &["status", "--short"]), "");
    assert_eq!(
        git(&out, &["log", "-1", "--format=%s"]).trim(),
        "from the box"
    );
    let branches = git(&lab.a, &["branch", "--format=%(refname:short)"]);
    let branches: Vec<_> = branches.lines().collect();
    assert_eq!(branches, ["feature", "fresh", "main", "plain", "topic/two"]);
    assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
}

#[tokio::test]
async fn giving_up_does_not_wait_for_a_branch_that_took_the_name_of_another() {
    type Use = fn(&Path);
    let uses: [Use; 2] = [
        |at| drop(git(at, &["checkout", "-q", "topic/two"])),
        |at| {
            git(at, &["checkout", "-q", "topic/two"]);
            commit(at, "someone");
            git(at, &["checkout", "-q", "feature"]);
        },
    ];
    for used in uses {
        let lab = Lab::new();
        first(&lab.a);
        git(&lab.a, &["branch", "topic"]);
        let out = worktree(&lab, &lab.a);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        git(&lab.b, &["branch", "-m", "topic", "topic/two"]);
        write(&lab.b, "y", "1");
        commit(&lab.b, "from the box");
        let before = git(&lab.a, &["rev-parse", "main"]);
        let from = Hooked::new(&lab.b).before("unchanged", move || {
            used(&out);
            Err(MoveError::Lost)
        });
        let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
        answer.unwrap_err();
        lab.give_up("two", &lab.b, &lab.a).await.unwrap();
        assert_eq!(git(&lab.a, &["rev-parse", "main"]), before);
        assert_eq!(git(&lab.a, &["status", "--short"]), "");
        git(&lab.a, &["rev-parse", "topic/two"]);
        assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
    }
}

#[tokio::test]
async fn giving_up_leaves_the_branch_this_folder_was_switched_to() {
    let lab = Lab::new();
    first(&lab.a);
    worktree(&lab, &lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["checkout", "-q", "-b", "fresh"]);
    write(&lab.b, "y", "1");
    commit(&lab.b, "from the box");
    let flushes = AtomicU64::new(0);
    let crash: Fault = Arc::new(move |step| {
        if step == "flush" && flushes.fetch_add(1, Ordering::SeqCst) >= 3 {
            return Err(io::Error::other("a crash"));
        }
        Ok(())
    });
    let to = open_with(&lab.a, Some(crash));
    let answer = lab.mover.carry(&key("two"), &open(&lab.b), &to).await;
    assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
    git(&lab.a, &["checkout", "-q", "-f", "fresh"]);
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    let on = git(&lab.a, &["log", "-1", "--format=%s"]);
    assert_eq!(on.trim(), "from the box");
    assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
}

#[tokio::test]
async fn a_branch_without_commits_is_one_again_when_a_move_is_undone() {
    // Fails once at each step of the way back, then is given up or goes on.
    for (step, given_up) in (1..6).flat_map(|step| [(step, true), (step, false)]) {
        let lab = Lab::new();
        first(&lab.a);
        worktree(&lab, &lab.a);
        git(&lab.a, &["checkout", "-q", "--orphan", "fresh"]);
        let refs = git(&lab.a, &["for-each-ref"]);
        let status = git(&lab.a, &["status", "--short"]);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        commit(&lab.b, "from the box");
        let flushes = AtomicU64::new(0);
        let crash: Fault = Arc::new(move |name| {
            if name == "flush" && flushes.fetch_add(1, Ordering::SeqCst) == step {
                return Err(io::Error::other("a crash"));
            }
            Ok(())
        });
        let to = open_with(&lab.a, Some(crash));
        let answer = lab.mover.carry(&key("two"), &open(&lab.b), &to).await;
        assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
        let mut next = "two";
        if given_up {
            lab.give_up("two", &lab.b, &lab.a).await.unwrap();
            assert_eq!(git(&lab.a, &["for-each-ref"]), refs);
            assert_eq!(git(&lab.a, &["status", "--short"]), status);
            assert_eq!(open(&lab.a).kept().await.unwrap(), []);
            next = "three";
        }
        lab.carry(next, &lab.b, &lab.a).await.unwrap();
        let on = git(&lab.a, &["log", "-1", "--format=%s"]);
        assert_eq!(on.trim(), "from the box");
    }
}

/// The branch that is checked out gets another name, and its old name stands
/// for the new one.
fn rename_and_keep_the_name(at: &Path) {
    let on = git(at, &["symbolic-ref", "HEAD"]);
    git(at, &["branch", "-m", "trunk"]);
    git(at, &["symbolic-ref", on.trim(), "refs/heads/trunk"]);
}

#[tokio::test]
async fn a_second_name_for_a_branch_does_not_arrive_where_worktrees_share_branches() {
    let lab = Lab::new();
    first(&lab.a);
    worktree(&lab, &lab.a);
    let refs = git(&lab.a, &["for-each-ref"]);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    commit(&lab.b, "from the box");
    rename_and_keep_the_name(&lab.b);
    let why = refusal(lab.carry("two", &lab.b, &lab.a).await);
    assert!(why.contains("the arriving refs/heads/main"), "{why}");
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(git(&lab.a, &["for-each-ref"]), refs);
    git(&lab.b, &["symbolic-ref", "-d", "refs/heads/main"]);
    lab.carry("three", &lab.b, &lab.a).await.unwrap();
    let on = git(&lab.a, &["log", "-1", "--format=%s %D"]);
    assert_eq!(on.trim(), "from the box HEAD -> trunk");
}

#[tokio::test]
async fn a_second_name_for_a_branch_goes_there_and_comes_back_without_worktrees() {
    for step in 1..6 {
        let lab = Lab::new();
        first(&lab.a);
        let refs = git(&lab.a, &["for-each-ref"]);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        commit(&lab.b, "from the box");
        rename_and_keep_the_name(&lab.b);
        let flushes = AtomicU64::new(0);
        let crash: Fault = Arc::new(move |name| {
            if name == "flush" && flushes.fetch_add(1, Ordering::SeqCst) == step {
                return Err(io::Error::other("a crash"));
            }
            Ok(())
        });
        let to = open_with(&lab.a, Some(crash));
        let answer = lab.mover.carry(&key("two"), &open(&lab.b), &to).await;
        assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
        lab.give_up("two", &lab.b, &lab.a).await.unwrap();
        assert_eq!(git(&lab.a, &["for-each-ref"]), refs);
        lab.carry("three", &lab.b, &lab.a).await.unwrap();
        let now = |at: &Path| git(at, &["for-each-ref", "refs/heads"]);
        assert_eq!(now(&lab.a), now(&lab.b));
        assert_eq!(git(&lab.a, &["status", "--short"]), "");
    }
}

#[tokio::test]
async fn what_the_refusal_of_a_second_name_says_helps() {
    let lab = Lab::new();
    first(&lab.a);
    worktree(&lab, &lab.a);
    git(
        &lab.a,
        &["symbolic-ref", "refs/heads/old", "refs/heads/main"],
    );
    git(&lab.a, &["checkout", "-q", "old"]);
    refusal(lab.carry("one", &lab.a, &lab.b).await);
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.a, &["checkout", "-q", "main"]);
    git(&lab.a, &["symbolic-ref", "-d", "refs/heads/old"]);
    lab.carry("two", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["rev-parse", "--verify", "HEAD"]);
}

#[test]
fn a_repository_is_found_as_a_disk_that_ignores_case_would() {
    let lab = Lab::new();
    write(&lab.a, "cache/.gitignore", "");
    assert!(!holds_repository(&lab.a).unwrap());
    write(&lab.a, "cache/tool/.GIT/HEAD", "");
    assert!(holds_repository(&lab.a).unwrap());
}

#[tokio::test]
async fn giving_up_leaves_the_branch_a_new_name_leads_to() {
    let lab = Lab::new();
    first(&lab.a);
    worktree(&lab, &lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["checkout", "-q", "-b", "trunk"]);
    commit(&lab.b, "from the box");
    let flushes = AtomicU64::new(0);
    let crash: Fault = Arc::new(move |step| {
        if step == "flush" && flushes.fetch_add(1, Ordering::SeqCst) >= 3 {
            return Err(io::Error::other("a crash"));
        }
        Ok(())
    });
    let to = open_with(&lab.a, Some(crash));
    let answer = lab.mover.carry(&key("two"), &open(&lab.b), &to).await;
    answer.unwrap_err();
    git(
        &lab.a,
        &["symbolic-ref", "refs/heads/mine", "refs/heads/trunk"],
    );
    git(&lab.a, &["checkout", "-q", "-f", "mine"]);
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    let on = git(&lab.a, &["log", "-1", "--format=%s"]);
    assert_eq!(on.trim(), "from the box");
    assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
}

#[tokio::test]
async fn a_worktree_that_was_renamed_is_still_in_use() {
    let lab = Lab::new();
    first(&lab.a);
    let out = worktree(&lab, &lab.a);
    fs::rename(&out, lab.at.path().join("renamed")).unwrap();
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["checkout", "-q", "feature"]);
    write(&lab.b, "y", "1");
    commit(&lab.b, "from the box");
    git(&lab.b, &["checkout", "-q", "main"]);
    let answer = lab.carry("two", &lab.b, &lab.a).await;
    let branch = Refusal::CheckedOutElsewhere("refs/heads/feature".into());
    assert_eq!(answer.unwrap_err(), MoveError::Refused(branch));
}

#[tokio::test]
async fn a_branch_made_at_the_source_is_seen_wherever_its_repository_is_kept() {
    let lab = Lab::new();
    let kept = lab.at.path().join("kept.git");
    let at = kept.to_str().unwrap();
    git(
        &lab.a,
        &["init", "-q", "-b", "main", "--separate-git-dir", at],
    );
    commit(&lab.a, "first");
    let there = lab.a.clone();
    let from = Hooked::new(&lab.a).before("unchanged", move || {
        git(&there, &["branch", "late"]);
        Ok(())
    });
    let answer = lab.mover.carry(&key("one"), &from, &open(&lab.b)).await;
    assert!(matches!(answer, Err(MoveError::Changed(_))), "{answer:?}");
}

#[tokio::test]
async fn a_folder_nobody_may_read_is_named_when_it_would_lose_its_place() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, ".gitignore", "db/data\n");
    write(&lab.a, "db/readme", "1");
    write(&lab.a, "db/data/x", "1");
    commit(&lab.a, "first");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    fs::remove_dir_all(lab.b.join("db")).unwrap();
    mode(&lab.a, "db/data", 0);
    // Root may read everything.
    if fs::read_dir(lab.a.join("db/data")).is_ok() {
        return;
    }
    let answer = lab.carry("two", &lab.b, &lab.a).await;
    mode(&lab.a, "db/data", 0o755);
    let own = Refusal::OwnFile("db/data".into());
    assert_eq!(answer.unwrap_err(), MoveError::Refused(own));
}

#[tokio::test]
async fn a_hook_or_a_worktree_made_in_what_arrived_is_kept() {
    type Make = fn(&Path, &Path);
    let changes: [Make; 3] = [
        |at, _| write(at, ".git/hooks/pre-commit", "#!/bin/sh\n"),
        |at, _| drop(git(at, &["config", "alias.mine", "log"])),
        |at, out| {
            let out_name = out.to_str().unwrap();
            git(at, &["worktree", "add", "-q", "--detach", out_name]);
            commit(out, "a day of work");
        },
    ];
    for change in changes {
        let lab = Lab::new();
        first(&lab.a);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        write(&lab.b, "z", "from the box");
        let (there, out) = (lab.a.clone(), lab.at.path().join("late"));
        let from = Hooked::new(&lab.b).before("unchanged", move || {
            change(&there, &out);
            Err(MoveError::Lost)
        });
        let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
        answer.unwrap_err();
        lab.give_up("two", &lab.b, &lab.a).await.unwrap();
        assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
        let kept = ".workspace-sdk/move/moves/move-two/given-up/0/.git";
        assert!(lab.a.join(kept).is_dir());
    }
}

#[tokio::test]
async fn a_setting_changed_on_both_machines_is_not_chosen() {
    let lab = Lab::new();
    first(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.b, &["config", "user.name", "box"]);
    let there = lab.a.clone();
    let from = Hooked::new(&lab.b).before("pack", move || {
        git(&there, &["config", "user.name", "laptop"]);
        Ok(())
    });
    let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
    let both = Refusal::ChangedOnBoth("user.name".into());
    assert_eq!(answer.unwrap_err(), MoveError::Refused(both));
    assert_eq!(git(&lab.a, &["config", "user.name"]).trim(), "laptop");
}

#[tokio::test]
async fn ordinary_ways_to_keep_a_repository_are_not_refused() {
    let lab = Lab::new();
    // Hooks that are a link into the project.
    first(&lab.a);
    write(&lab.a, "githooks/pre-commit", "#!/bin/sh\n");
    let _ = fs::remove_dir_all(lab.a.join(".git/hooks"));
    link(&lab.a, "../githooks", ".git/hooks");
    // A repository deeper in it that had a worktree once.
    let lib = lab.a.join("lib");
    first(&lib);
    fs::remove_dir_all(worktree(&lab, &lib)).unwrap();
    let (from, to) = (open(&lab.a), open(&lab.b));
    let carried = lab.mover.carry(&key("one"), &from, &to).await;
    let left = carried.unwrap().left_behind.unwrap();
    assert!(left
        .iter()
        .any(|l| l.path == ".git/hooks" && l.why == Why::Hook));
    write(&lab.b, "lib/x", "2");
    commit(&lab.b.join("lib"), "second");
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "lib/x"), "2");
    assert!(lab.a.join(".git/hooks/pre-commit").exists());
}

#[tokio::test]
async fn a_worktree_removed_during_the_transfer_says_to_give_up() {
    let lab = Lab::new();
    first(&lab.a);
    let out = worktree(&lab, &lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "y", "1");
    let there = lab.a.clone();
    let to = Hooked::new(&lab.a).before("arrive", move || {
        git(&there, &["worktree", "remove", out.to_str().unwrap()]);
        Ok(())
    });
    let answer = lab.mover.carry(&key("two"), &open(&lab.b), &to).await;
    assert!(matches!(answer, Err(MoveError::Disturbed(_))), "{answer:?}");
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    lab.carry("three", &lab.b, &lab.a).await.unwrap();
}

#[tokio::test]
async fn cleaning_up_during_the_copy_makes_it_start_again() {
    for (clean, at) in [("gc", 40), ("repack", 70)] {
        let lab = Lab::new();
        repository(&lab.a);
        for n in 0..12 {
            write(&lab.a, "x", format!("{n}"));
            commit(&lab.a, "more");
        }
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        write(&lab.b, "y", "from the box");
        commit(&lab.b, "from the box");
        let there = lab.a.clone();
        let clean_up = move || {
            let args: &[&str] = match clean {
                "gc" => &["gc", "-q", "--prune=now"],
                _ => &["repack", "-a", "-d", "-q"],
            };
            git(&there, args);
        };
        let to = open_with(&lab.a, during("git copy", at, clean_up));
        let from = open(&lab.b);
        let answer = lab.mover.carry(&key("two"), &from, &to).await;
        assert!(matches!(answer, Err(MoveError::Busy(_))), "{answer:?}");
        lab.mover.carry(&key("two"), &from, &to).await.unwrap();
        open(&lab.a).let_go(&key("two")).await.unwrap();
        git(&lab.a, &["fsck"]);
        assert_eq!(git(&lab.a, &["log", "--format=%s"]).lines().count(), 13);
    }
}

#[tokio::test]
async fn what_changes_in_a_repository_after_the_copy_is_not_lost() {
    let lab = Lab::new();
    first(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "y", "from the box");
    commit(&lab.b, "from the box");
    let there = lab.a.clone();
    let url = "https://me:token@example.invalid/x";
    let to = open_with(
        &lab.a,
        during("git unpack", 0, move || {
            git(&there, &["config", "remote.origin.url", url]);
            write(&there, ".git/hooks/pre-commit", "#!/bin/sh\n");
        }),
    );
    let from = open(&lab.b);
    let answer = lab.mover.carry(&key("two"), &from, &to).await;
    assert!(matches!(answer, Err(MoveError::Busy(_))), "{answer:?}");
    lab.mover.carry(&key("two"), &from, &to).await.unwrap();
    assert_eq!(git(&lab.a, &["config", "remote.origin.url"]).trim(), url);
    assert!(lab.a.join(".git/hooks/pre-commit").exists());
}

#[tokio::test]
async fn a_worktree_that_is_added_after_the_copy_keeps_its_repository() {
    let lab = Lab::new();
    first(&lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "y", "from the box");
    commit(&lab.b, "from the box");
    let (there, out) = (lab.a.clone(), lab.at.path().join("outside"));
    let at = out.clone();
    let add = move || {
        let at = at.to_str().unwrap();
        git(&there, &["worktree", "add", "-q", "--detach", at]);
    };
    let to = open_with(&lab.a, during("git unpack", 0, add));
    let from = open(&lab.b);
    let answer = lab.mover.carry(&key("two"), &from, &to).await;
    assert!(matches!(answer, Err(MoveError::Busy(_))), "{answer:?}");
    let answer = lab.mover.carry(&key("two"), &from, &to).await;
    assert!(matches!(answer, Err(MoveError::Disturbed(_))), "{answer:?}");
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    // A new move knows it.
    lab.carry("three", &lab.b, &lab.a).await.unwrap();
    git(&out, &["status"]);
    assert_eq!(read(&lab.a, "y"), "from the box");
}

#[tokio::test]
async fn a_log_that_git_writes_in_the_copy_is_not_written_here() {
    for (branch, sub, log) in [
        ("objects/ab/x", "sub", "logs/refs/heads/objects/ab/x"),
        ("other", "objects", "modules/objects/logs/HEAD"),
    ] {
        let lab = Lab::new();
        submodule(&lab, &lab.a, sub);
        git(&lab.a, &["checkout", "-q", "-b", branch]);
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        write(&lab.b, &format!("{sub}/x"), "2");
        commit(&lab.b.join(sub), "from the box");
        commit(&lab.b, "from the box");
        let log = format!(".git/{log}");
        let before = read(&lab.a, &log);
        let from = Hooked::new(&lab.b).before("unchanged", || Err(MoveError::Lost));
        let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
        answer.unwrap_err();
        lab.give_up("two", &lab.b, &lab.a).await.unwrap();
        assert_eq!(before, read(&lab.a, &log));
        git(&lab.a, &["fsck"]);
        git(&lab.a.join(sub), &["fsck"]);
    }
}

#[tokio::test]
async fn work_done_after_a_crash_is_not_replaced() {
    // The first of what was there is out of the way, or nothing is.
    for moved in [0, 1, 2] {
        let lab = Lab::new();
        first(&lab.a);
        write(&lab.a, "y", "1");
        lab.carry("one", &lab.a, &lab.b).await.unwrap();
        write(&lab.b, "x", "from the box");
        let shifts = AtomicU64::new(0);
        let crash: Fault = Arc::new(move |step| {
            if step == "shift" && shifts.fetch_add(1, Ordering::SeqCst) >= moved {
                return Err(io::Error::other("a crash"));
            }
            Ok(())
        });
        let to = open_with(&lab.a, Some(crash));
        let from = open(&lab.b);
        let answer = lab.mover.carry(&key("two"), &from, &to).await;
        assert!(matches!(answer, Err(MoveError::Disk(_))), "{answer:?}");
        assert_eq!(lab.a.join(".git").exists(), moved == 0);
        write(&lab.a, "x", "mine");
        let answer = lab.carry("two", &lab.b, &lab.a).await;
        assert_eq!(answer, Err(MoveError::HasWork("x".into())));
        lab.give_up("two", &lab.b, &lab.a).await.unwrap();
        let kept = lab.a.join(".workspace-sdk/move/moves/move-two/given-up/0");
        let at = if moved == 2 { &kept } else { &lab.a };
        assert_eq!(read(at, "x"), "mine");
        // And without it, the move goes on.
        write(&lab.a, "x", "1");
        lab.carry("three", &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(&lab.a, "x"), "from the box");
    }
}

#[tokio::test]
async fn work_on_no_branch_in_a_shared_repository_is_kept() {
    let lab = Lab::new();
    let main = on_no_branch(&lab);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "z", "from the box");
    let before = listing(&lab.a);
    let there = lab.a.clone();
    let from = Hooked::new(&lab.b).before("unchanged", move || {
        write(&there, "mine", "1");
        commit(&there, "someone");
        write(&there, "staged", "only staged");
        git(&there, &["add", "staged"]);
        fs::remove_file(there.join("staged")).unwrap();
        Err(MoveError::Lost)
    });
    let answer = lab.mover.carry(&key("two"), &from, &open(&lab.a)).await;
    answer.unwrap_err();
    lab.give_up("two", &lab.b, &lab.a).await.unwrap();
    same(&before, &listing(&lab.a), "put back");
    assert_eq!(open(&lab.a).kept().await.unwrap(), [key("two")]);
    clean_up(&main);
    let kept = lab
        .a
        .join(".workspace-sdk/move/moves/move-two/given-up/0/git");
    let commit = read(&kept, "HEAD");
    assert_eq!(
        git(&main, &["log", "-1", "--format=%s", commit.trim()]).trim(),
        "someone"
    );
    let index = kept.join("index");
    let index = index.to_str().unwrap();
    fs::copy(index, main.join(".git/index")).unwrap();
    assert_eq!(git(&main, &["show", ":staged"]), "only staged");
}

#[tokio::test]
async fn a_sparse_checkout_that_was_turned_off_is_off_here_too() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "in/x", "1");
    write(&lab.a, "out/y", "1");
    commit(&lab.a, "first");
    git(&lab.a, &["sparse-checkout", "set", "in"]);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert!(!lab.b.join("out/y").exists());
    git(&lab.b, &["sparse-checkout", "disable"]);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    git(&lab.a, &["reset", "-q", "--hard"]);
    assert!(lab.a.join("out/y").exists());
}

#[tokio::test]
async fn a_lock_file_of_a_hook_is_not_git_at_work() {
    let lab = Lab::new();
    first(&lab.a);
    write(&lab.a, ".git/hooks/node_modules/yarn.lock", "");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    write(&lab.b, "y", "1");
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert!(lab.a.join(".git/hooks/node_modules/yarn.lock").exists());
    // One of git's own is.
    lab.carry("three", &lab.a, &lab.b).await.unwrap();
    write(&lab.a, ".git/refs/heads/main.lock", "");
    let answer = lab.carry("four", &lab.b, &lab.a).await;
    assert!(matches!(answer, Err(MoveError::Busy(_))), "{answer:?}");
}

#[tokio::test]
async fn different_settings_do_not_stop_a_shared_repository() {
    let lab = Lab::new();
    first(&lab.a);
    worktree(&lab, &lab.a);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    git(&lab.a, &["config", "user.name", "laptop"]);
    git(&lab.b, &["config", "user.name", "box"]);
    lab.carry("two", &lab.b, &lab.a).await.unwrap();
    assert_eq!(git(&lab.a, &["config", "user.name"]).trim(), "laptop");
}

#[tokio::test]
async fn a_setting_changed_in_what_arrived_is_kept_when_it_is_given_up() {
    let lab = Lab::new();
    first(&lab.a);
    let there = lab.b.clone();
    let from = Hooked::new(&lab.a).before("unchanged", move || {
        git(&there, &["config", "user.name", "someone"]);
        Err(MoveError::Lost)
    });
    let answer = lab.mover.carry(&key("one"), &from, &open(&lab.b)).await;
    answer.unwrap_err();
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(open(&lab.b).kept().await.unwrap(), [key("one")]);
}

#[tokio::test]
async fn work_goes_round_three_machines_unchanged() {
    let lab = Lab::new();
    let c = lab.at.path().join("c");
    fs::create_dir(&c).unwrap();
    first(&lab.a);
    write(&lab.a, ".env", "S=1");
    let all = [&lab.a, &lab.b, &c];
    for (n, (from, to)) in [(0, 1), (1, 2), (2, 0), (0, 2), (2, 1), (1, 0)]
        .into_iter()
        .enumerate()
    {
        let (from, to) = (all[from], all[to]);
        write(from, &format!("f{n}"), "x");
        commit(from, "more");
        write(from, "x", format!("stashed {n}"));
        git(from, &["stash", "-q"]);
        lab.carry(&format!("hop-{n}"), from, to).await.unwrap();
        let own = [".env"];
        let there = without(listing(to), &own);
        same(&without(listing(from), &own), &there, "round");
        for moving in open(to).kept().await.unwrap() {
            open(to).let_go(&moving).await.unwrap();
        }
        git(to, &["fsck"]);
    }
    assert_eq!(read(&lab.a, ".env"), "S=1");
}
