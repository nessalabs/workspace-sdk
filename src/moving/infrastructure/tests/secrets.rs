//! Secrets that travel, because the application says both machines are trusted
//! with them.
use super::lab::*;
use crate::moving::{
    ignored_secrets, Checkpoint, Decision, End, IFolder, MoveError, Refusal, Secrets, Standing, Why,
};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

async fn left_behind(root: &Path) -> Vec<(String, Why)> {
    let (name, folder) = (key("look"), open(root));
    let left = folder.leave(&name, Secrets::Travel).await.unwrap();
    folder.release(&name, End::Source).await.unwrap();
    let left = left.left_behind.into_iter();
    left.map(|left| (left.path, left.why)).collect()
}
/// A project that cannot be built without the `.env` git ignores.
fn project(root: &Path) {
    repository(root);
    write(root, ".gitignore", ".env*\nnode_modules/\ntarget/\n");
    write(root, "main.js", "1");
    commit(root, "first");
    write(root, ".env", "KEY=1");
    fs::set_permissions(root.join(".env"), fs::Permissions::from_mode(0o600)).unwrap();
}

#[tokio::test]
async fn an_ignored_secret_goes_there_and_comes_back_changed() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, "app/.env.local", "KEY=2");
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, ".env"), "KEY=1");
    assert_eq!(read(&lab.b, "app/.env.local"), "KEY=2");
    let mode = fs::metadata(lab.b.join(".env"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    write(&lab.b, ".env", "KEY=changed");
    fs::remove_file(lab.b.join("app/.env.local")).unwrap();
    write(&lab.b, "new/server.pem", "made there");
    lab.carry("back", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, ".env"), "KEY=changed");
    assert_eq!(read(&lab.a, "new/server.pem"), "made there");
    assert!(!lab.a.join("app/.env.local").exists());
}

#[tokio::test]
async fn only_what_is_named_like_a_secret_goes_along() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, "node_modules/pkg/.env", "someone else's");
    write(&lab.a, "target/debug/server.pem", "built");
    write(
        &lab.a,
        ".gitignore",
        ".env*\nnode_modules/\ntarget/\n*.log\n",
    );
    write(&lab.a, "config/.env", "KEY=3");
    write(&lab.a, "config/deep/.env", "KEY=4");
    write(&lab.a, "config/deep/out.log", "...");
    write(&lab.a, "config-old/out.log", "...");
    write(&lab.a, ":(top)*/.env", "KEY=5");
    write(&lab.a, "logs/out.log", "...");
    write(&lab.a, ".git/hooks/pre-commit", "#!/bin/sh");
    let mut left = left_behind(&lab.a).await;
    left.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        left,
        [
            (".git/hooks".into(), Why::Hook),
            ("config-old".into(), Why::IgnoredInside),
            ("config/deep/out.log".into(), Why::Ignored),
            ("logs".into(), Why::IgnoredInside),
            ("node_modules".into(), Why::Ignored),
            ("target".into(), Why::Ignored),
        ]
    );
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, "config/.env"), "KEY=3");
    assert_eq!(read(&lab.b, "config/deep/.env"), "KEY=4");
    assert!(!lab.b.join("node_modules").exists());
    assert_eq!(read(&lab.b, ":(top)*/.env"), "KEY=5");
    assert!(!lab.b.join("logs").exists());
}

#[tokio::test]
async fn a_rule_about_what_is_in_a_folder_lets_its_secret_travel() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".gitignore", "conf/*\n!conf/keep\n");
    write(&lab.a, "conf/.env", "KEY=1");
    write(&lab.a, "conf/cache", "...");
    write(&lab.a, "own/.gitignore", "*\n");
    write(&lab.a, "own/.env", "KEY=2");
    write(&lab.a, "own/deep/.env", "KEY=3");
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, "conf/.env"), "KEY=1");
    assert_eq!(read(&lab.b, "own/.env"), "KEY=2");
    // The rule names this folder too.
    assert!(!lab.b.join("own/deep").exists());
    assert!(!lab.b.join("conf/cache").exists());
    write(&lab.b, "conf/.env", "KEY=changed");
    lab.carry("back", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "conf/.env"), "KEY=changed");
    assert_eq!(read(&lab.a, "conf/cache"), "...");
}

#[tokio::test]
async fn a_secret_deleted_there_is_deleted_here_whatever_else_is_in_its_folder() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".gitignore", ".env*\n*.log\n");
    write(&lab.a, "conf/.env", "KEY=1");
    write(&lab.a, "conf/here.log", "made here");
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    fs::remove_file(lab.b.join("conf/.env")).unwrap();
    write(&lab.b, "conf/there.log", "made there");
    lab.carry("back", &lab.b, &lab.a).await.unwrap();
    assert!(!lab.a.join("conf/.env").exists());
    assert_eq!(read(&lab.a, "conf/here.log"), "made here");
    assert_eq!(read(&lab.b, "conf/there.log"), "made there");
}

#[tokio::test]
async fn a_secret_in_a_folder_that_is_ignored_there_now_is_not_taken_for_deleted() {
    for rule in ["conf/deep/\n*.log\n", "conf/*\n", "conf/\n", "*\n"] {
        let lab = Lab::trusting();
        repository(&lab.a);
        write(&lab.a, ".gitignore", ".env*\n*.log\n");
        write(&lab.a, "conf/deep/.env", "KEY=1");
        write(&lab.a, "conf/gone/.env", "KEY=2");
        write(&lab.a, "conf/here.log", "made here");
        commit(&lab.a, "first");
        lab.carry("there", &lab.a, &lab.b).await.unwrap();
        write(&lab.b, ".gitignore", rule);
        write(&lab.b, "conf/there.log", "made there");
        fs::remove_dir_all(lab.b.join("conf/gone")).unwrap();
        lab.carry("back", &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(&lab.a, "conf/deep/.env"), "KEY=1", "{rule}");
        assert_eq!(read(&lab.a, "conf/here.log"), "made here", "{rule}");
        // Only a rule that leaves out all of `conf` hides that it is deleted.
        let hidden = matches!(rule, "conf/\n" | "*\n");
        assert_eq!(lab.a.join("conf/gone/.env").exists(), hidden, "{rule}");
    }
}

#[tokio::test]
async fn a_repository_in_an_ignored_folder_keeps_its_place() {
    for deleted in [false, true] {
        let lab = Lab::trusting();
        project(&lab.a);
        write(&lab.a, ".gitignore", "data/*\n");
        fs::remove_file(lab.a.join(".env")).unwrap();
        write(&lab.a, "data/x.log", "...");
        repository(&lab.a.join("data/lib"));
        write(&lab.a, "data/lib/work", "days of it");
        if deleted {
            write(&lab.a, "data/.env", "KEY=1");
        }
        lab.carry("there", &lab.a, &lab.b).await.unwrap();
        if deleted {
            fs::remove_file(lab.b.join("data/.env")).unwrap();
            write(&lab.b, "data/y.log", "made there");
        }
        lab.carry("back", &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(&lab.a, "data/lib/work"), "days of it");
        assert!(!lab.a.join("data/.env").exists());
    }
}

#[tokio::test]
async fn what_an_older_version_saved_keeps_secrets_where_they_are() {
    let mut lab = Lab::new();
    project(&lab.a);
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    let saved = lab.a.join(".workspace-sdk/move/last.json");
    let text = fs::read_to_string(&saved).unwrap();
    let mut last: serde_json::Value = serde_json::from_str(&text).unwrap();
    last.as_object_mut().unwrap().remove("secrets").unwrap();
    fs::write(&saved, last.to_string()).unwrap();
    write(&lab.b, "main.js", "2");
    lab.mover = lab.mover.secrets(Secrets::Travel);
    lab.carry("back", &lab.b, &lab.a).await.unwrap();
    assert_eq!(read(&lab.a, "main.js"), "2");
    assert_eq!(read(&lab.a, ".env"), "KEY=1");
}

/// The move back is given up after the secret was put aside.
#[tokio::test]
async fn a_deleted_secret_is_back_when_the_move_is_given_up() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".gitignore", ".env*\n*.log\n");
    write(&lab.a, "conf/.env", "KEY=1");
    write(&lab.a, "conf/here.log", "made here");
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    fs::remove_file(lab.b.join("conf/.env")).unwrap();
    write(&lab.b, "conf/there.log", "made there");
    let before = listing(&lab.a);
    let steps = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    for stop_at in (0..).step_by(5) {
        let count = std::sync::Arc::clone(&steps);
        count.store(0, std::sync::atomic::Ordering::SeqCst);
        let to = open_with(
            &lab.a,
            Some(std::sync::Arc::new(move |_| {
                match count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    n if n == stop_at => Err(std::io::Error::other("stopped")),
                    _ => Ok(()),
                }
            })),
        );
        let name = format!("back-{stop_at}");
        let answer = lab.mover.carry(&key(&name), &open(&lab.b), &to).await;
        if answer.is_ok() || lab.give_up(&name, &lab.b, &lab.a).await.is_err() {
            assert!(stop_at > 20, "{stop_at}");
            break;
        }
        same(&before, &listing(&lab.a), "put back");
        assert!(open(&lab.a).kept().await.unwrap().len() <= 1);
    }
    assert!(!lab.a.join("conf/.env").exists());
    assert_eq!(read(&lab.a, "conf/here.log"), "made here");
}

/// While the folder was held someone put a file or a link where the folder of
/// the deleted secret was.
#[tokio::test]
async fn a_replaced_folder_does_not_stop_giving_up_or_take_the_secret_away() {
    for link in [false, true] {
        let lab = Lab::trusting();
        project(&lab.a);
        write(&lab.a, ".gitignore", ".env*\n*.log\n");
        write(&lab.a, "conf/.env", "KEY=1");
        write(&lab.a, "conf/here.log", "made here");
        lab.carry("there", &lab.a, &lab.b).await.unwrap();
        fs::remove_file(lab.b.join("conf/.env")).unwrap();
        write(&lab.b, "conf/there.log", "made there");
        let elsewhere = tempfile::tempdir().unwrap();
        let kept = lab.a.join(".workspace-sdk/move/moves/move-back/deleted/0");
        let watched = kept.clone();
        let to = open_with(
            &lab.a,
            Some(std::sync::Arc::new(move |_| match watched.exists() {
                true => Err(std::io::Error::other("stopped")),
                false => Ok(()),
            })),
        );
        let answer = lab.mover.carry(&key("back"), &open(&lab.b), &to).await;
        assert!(answer.is_err() && kept.exists(), "{answer:?}");
        fs::rename(lab.a.join("conf"), lab.a.join("moved")).unwrap();
        match link {
            true => std::os::unix::fs::symlink(elsewhere.path(), lab.a.join("conf")).unwrap(),
            false => fs::write(lab.a.join("conf"), "a file").unwrap(),
        }
        lab.give_up("back", &lab.b, &lab.a).await.unwrap();
        assert_eq!(open(&lab.a).standing().await.unwrap(), Standing::Away);
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
        assert!(!open(&lab.a).kept().await.unwrap().is_empty());
        let old = lab.a.join("conf/.env");
        assert!(
            kept.exists() || read(&lab.a, "conf/.env") == "KEY=1",
            "{old:?}"
        );
    }
}

/// The move stopped between putting the folder back and taking the deleted
/// secret away, and by the next try the folder is a link or a file.
#[tokio::test]
async fn going_on_takes_nothing_away_through_a_replaced_folder() {
    for link in [false, true] {
        let lab = Lab::trusting();
        project(&lab.a);
        write(&lab.a, ".gitignore", ".env*\n*.log\n");
        write(&lab.a, "conf/.env", "KEY=1");
        write(&lab.a, "conf/here.log", "made here");
        lab.carry("there", &lab.a, &lab.b).await.unwrap();
        fs::remove_file(lab.b.join("conf/.env")).unwrap();
        write(&lab.b, "conf/there.log", "made there");
        let elsewhere = tempfile::tempdir().unwrap();
        write(elsewhere.path(), ".env", "NOT OURS");
        let of_move = lab.a.join(".workspace-sdk/move/moves/move-back");
        let (secret, kept) = (lab.a.join("conf/.env"), of_move.join("deleted"));
        let watched = (secret.clone(), kept.clone());
        let to = open_with(
            &lab.a,
            Some(std::sync::Arc::new(move |_| {
                match watched.0.exists() && watched.1.exists() {
                    true => Err(std::io::Error::other("stopped")),
                    false => Ok(()),
                }
            })),
        );
        let answer = lab.mover.carry(&key("back"), &open(&lab.b), &to).await;
        assert!(answer.is_err() && secret.exists(), "{answer:?}");
        fs::rename(lab.a.join("conf"), lab.a.join("moved")).unwrap();
        match link {
            true => std::os::unix::fs::symlink(elsewhere.path(), lab.a.join("conf")).unwrap(),
            false => fs::write(lab.a.join("conf"), "a file").unwrap(),
        }
        let answer = lab.carry("back", &lab.b, &lab.a).await;
        let disturbed =
            matches!(&answer, Err(MoveError::Disturbed(path)) if path.starts_with("conf"));
        assert!(disturbed, "{answer:?}");
        assert_eq!(read(elsewhere.path(), ".env"), "NOT OURS");
        assert_eq!(fs::read_dir(&kept).unwrap().count(), 0);
        lab.give_up("back", &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(elsewhere.path(), ".env"), "NOT OURS");
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 1);
    }
}

#[tokio::test]
async fn ignored_things_stay_in_place_after_git_cleaned_up_there() {
    for rule in ["data/*\n", "*.bin\n"] {
        let lab = Lab::trusting();
        project(&lab.a);
        write(&lab.a, ".gitignore", rule);
        fs::remove_file(lab.a.join(".env")).unwrap();
        write(&lab.a, "data/set.bin", "days of work");
        lab.carry("there", &lab.a, &lab.b).await.unwrap();
        git(&lab.b, &["clean", "-q", "-f", "-d"]);
        lab.carry("back", &lab.b, &lab.a).await.unwrap();
        assert_eq!(read(&lab.a, "data/set.bin"), "days of work");
    }
}

#[tokio::test]
async fn folders_named_like_secrets() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".gitignore", ".env/\n.aws/\n");
    fs::remove_file(lab.a.join(".env")).unwrap();
    write(&lab.a, ".env/lib/built.so", "a Python environment");
    write(&lab.a, ".aws/config", "a sign-in");
    write(&lab.a, "fixtures.pem/notes", "no secret");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert!(!lab.b.join(".env").exists());
    assert_eq!(read(&lab.b, ".aws/config"), "a sign-in");
    assert_eq!(read(&lab.b, "fixtures.pem/notes"), "no secret");
}

#[tokio::test]
async fn a_folder_of_sign_ins_that_is_a_repository_keeps_its_name() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".gitignore", ".env*\n.aws/\n");
    repository(&lab.a.join(".aws"));
    write(&lab.a, ".aws/.gitignore", "config\n");
    commit(&lab.a.join(".aws"), "first");
    write(&lab.a, ".aws/config", "region");
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, ".aws/config"), "region");
}

#[tokio::test]
async fn an_ignored_secret_travels_without_a_repository() {
    let lab = Lab::trusting();
    write(&lab.a, ".gitignore", ".env\n*.log\n");
    write(&lab.a, "conf/.env", "KEY=1");
    write(&lab.a, "conf/out.log", "...");
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, "conf/.env"), "KEY=1");
    assert!(!lab.b.join("conf/out.log").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_ignored_name_that_is_not_text_does_not_stop_a_move() {
    use std::os::unix::ffi::OsStrExt;
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".gitignore", ".env\n*.log\n");
    write(&lab.a, "made/x.log", "...");
    let odd = std::ffi::OsStr::from_bytes(b"made/\xff.log");
    fs::write(lab.a.join(odd), "...").unwrap();
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, ".env"), "KEY=1");
}

#[tokio::test]
async fn a_folder_can_still_say_that_a_secret_stays() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".workspaceignore", ".env.production\n");
    write(&lab.a, ".env.production", "KEY=live");
    let left = left_behind(&lab.a).await;
    assert!(
        left.contains(&(".env.production".into(), Why::WorkspaceIgnore)),
        "{left:?}"
    );
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert!(lab.b.join(".env").exists());
    assert!(!lab.b.join(".env.production").exists());
}

#[tokio::test]
async fn secrets_that_never_left_are_not_replaced_or_removed() {
    for (there, back) in [
        (Secrets::Stay, Secrets::Travel),
        (Secrets::Travel, Secrets::Stay),
    ] {
        for made_there in [false, true] {
            let mut lab = Lab::new();
            project(&lab.a);
            lab.mover = lab.mover.secrets(there);
            lab.carry("there", &lab.a, &lab.b).await.unwrap();
            if made_there {
                write(&lab.b, ".env", "KEY=box");
            }
            write(&lab.b, "main.js", "2");
            lab.mover = lab.mover.secrets(back);
            let answer = lab.carry("back", &lab.b, &lab.a).await;
            if back == Secrets::Travel && made_there {
                assert!(
                    matches!(answer, Err(MoveError::Refused(Refusal::OwnFile(_)))),
                    "{answer:?}"
                );
                lab.give_up("back", &lab.b, &lab.a).await.unwrap();
                assert_eq!(read(&lab.b, ".env"), "KEY=box");
            } else {
                answer.unwrap();
                assert_eq!(read(&lab.a, "main.js"), "2");
            }
            assert_eq!(read(&lab.a, ".env"), "KEY=1");
        }
    }
}

#[tokio::test]
async fn a_move_is_not_taken_up_with_another_choice() {
    let mut lab = Lab::new();
    project(&lab.a);
    let moving = key("one");
    open(&lab.a).leave(&moving, Secrets::Travel).await.unwrap();
    let error = lab.carry("one", &lab.a, &lab.b).await.unwrap_err();
    assert!(matches!(error, MoveError::InvalidInput(_)), "{error}");
    assert!(!lab.b.join(".env").exists());
    lab.mover = lab.mover.secrets(Secrets::Travel);
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, ".env"), "KEY=1");
}

/// The first try only got as far as waiting for a program to stop.
#[tokio::test]
async fn the_first_choice_counts_also_when_a_program_was_at_work() {
    for (first, second) in [
        (Secrets::Stay, Secrets::Travel),
        (Secrets::Travel, Secrets::Stay),
    ] {
        let lab = Lab::new();
        project(&lab.a);
        let (moving, folder) = (key("one"), open(&lab.a));
        let working = folder.work().unwrap();
        let answer = folder.leave(&moving, first).await;
        assert!(matches!(answer, Err(MoveError::Busy(_))), "{answer:?}");
        drop(working);
        let checkpoint = open(&lab.a).leave(&moving, second).await.unwrap();
        assert_eq!(checkpoint.secrets, first);
        let travels = checkpoint
            .entries
            .iter()
            .any(|entry| entry.path() == ".env");
        assert_eq!(travels, first == Secrets::Travel);
    }
}

#[tokio::test]
async fn a_box_that_says_secrets_travel_is_not_believed() {
    let lab = Lab::new();
    project(&lab.a);
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    let from = Hooked::new(&lab.b).pretending(|c: &mut Checkpoint| c.secrets = Secrets::Travel);
    let error = lab
        .mover
        .carry(&key("back"), &from, &open(&lab.a))
        .await
        .unwrap_err();
    assert!(matches!(error, MoveError::InvalidInput(_)), "{error}");
    assert_eq!(read(&lab.a, ".env"), "KEY=1");
}

#[tokio::test]
async fn a_move_given_up_leaves_secrets_where_they_were() {
    let lab = Lab::trusting();
    project(&lab.a);
    let to = Hooked::new(&lab.b).before("arrive", || Err(MoveError::Lost));
    let error = lab
        .mover
        .carry(&key("one"), &open(&lab.a), &to)
        .await
        .unwrap_err();
    assert!(matches!(error, MoveError::Lost), "{error}");
    lab.give_up("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.a, ".env"), "KEY=1");
    assert_eq!(open(&lab.a).standing().await.unwrap(), Standing::Free);
    assert!(listing(&lab.b).is_empty());
    let answer = lab.carry("one", &lab.a, &lab.b).await;
    assert!(
        matches!(answer, Err(MoveError::Decided(Decision::Returned))),
        "{answer:?}"
    );
}

#[tokio::test]
async fn the_ignored_secrets_are_the_ones_that_a_move_carries() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(
        &lab.a,
        ".gitignore",
        ".env*\nnode_modules/\n.aws\nconf/*\nkept/*\n.workspace/\n",
    );
    write(&lab.a, ".workspaceignore", "kept\n!kept/server.pem\n");
    write(&lab.a, "app/.env.local", "KEY=2");
    write(&lab.a, "app/.env.example", "KEY=");
    write(&lab.a, "app/.env.mine", "KEY=3");
    write(&lab.a, "app/.workspaceignore", ".env.mine\n");
    write(&lab.a, "node_modules/pkg/.env", "someone else's");
    write(&lab.a, "conf/server.pem", "key");
    write(&lab.a, "conf/notes.txt", "text");
    write(&lab.a, "kept/server.pem", "key");
    write(&lab.a, ".aws/sso/cache", "token");
    write(&lab.a, ".aws/.workspaceignore", "old\n");
    write(&lab.a, ".aws/old/cache", "token");
    write(&lab.a, ".workspace/.env", "the SDK's own");
    link(&lab.a, "/etc/hostname", ".env.linked");
    let named = ignored_secrets(&lab.a).unwrap();
    let expected = [
        ".aws/.workspaceignore",
        ".aws/sso/cache",
        ".env",
        "app/.env.local",
        "conf/server.pem",
    ];
    assert_eq!(named, expected);

    write(&lab.a, "open.key", "git does not ignore it");
    fs::remove_file(lab.a.join(".env.linked")).unwrap();
    let ignored = git(&lab.a, &["ls-files", "-oi", "--exclude-standard"]);
    lab.carry("there", &lab.a, &lab.b).await.unwrap();
    let carried: Vec<&str> = ignored
        .lines()
        .filter(|path| lab.b.join(path).exists())
        .collect();
    assert_eq!(carried, expected);
    assert!(lab.b.join("open.key").exists());
}

#[test]
fn a_folder_in_a_repository_is_asked_for_its_own_ignored_secrets() {
    let lab = Lab::new();
    project(&lab.a);
    write(&lab.a, "app/.env", "KEY=2");
    write(&lab.a, "app/deep/.env", "KEY=3");
    write(&lab.a, "app/kept/.env", "KEY=4");
    write(&lab.a, "shut/in/.env", "KEY=5");
    write(&lab.a, ".workspaceignore", "app/kept\nshut\n");
    write(&lab.a, "shut/in/.workspaceignore", "!.env\n");
    link(&lab.a, "app", "link");
    for folder in ["app", "app/../app", "link"] {
        let named = ignored_secrets(&lab.a.join(folder)).unwrap();
        assert_eq!(named, [".env", "deep/.env"], "{folder}");
    }
    assert_eq!(
        ignored_secrets(&lab.a.join("shut/in")).unwrap(),
        [""; 0],
        "a folder above says no"
    );
    fs::rename(lab.a.join(".git"), lab.a.join("elsewhere")).unwrap();
    assert!(matches!(ignored_secrets(&lab.a), Err(MoveError::Git(_))));
    link(&lab.a, "elsewhere", ".git");
    let named = ignored_secrets(&lab.a).unwrap();
    assert_eq!(named, [".env", "app/.env", "app/deep/.env"]);
}

#[test]
fn a_secret_that_a_copy_would_not_ignore_is_not_named() {
    let lab = Lab::new();
    repository(&lab.a);
    write(&lab.a, "main.js", "1");
    commit(&lab.a, "first");
    write(&lab.a, "mine", ".env\n");
    let mine = lab.a.join("mine");
    git(
        &lab.a,
        &["config", "core.excludesFile", mine.to_str().unwrap()],
    );
    write(&lab.a, ".git/info/exclude", "*.pem\n");
    write(&lab.a, ".env", "only this machine ignores it");
    write(&lab.a, "server.pem", "the repository ignores it");
    write(&lab.a, "own/.gitignore", "*\n");
    write(&lab.a, "own/deep/client.key", "a rule that stays");
    assert_eq!(ignored_secrets(&lab.a).unwrap(), ["server.pem"]);
}
