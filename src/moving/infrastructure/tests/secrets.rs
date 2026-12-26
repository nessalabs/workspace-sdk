//! Secrets that travel, because the application says both machines are trusted
//! with them.
use super::lab::*;
use crate::moving::{
    Checkpoint, Decision, End, IFolder, MoveError, Refusal, Secrets, Standing, Why,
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
            ("config-old/out.log".into(), Why::Ignored),
            ("config/deep/out.log".into(), Why::Ignored),
            ("logs/out.log".into(), Why::Ignored),
            ("node_modules".into(), Why::Ignored),
            ("target".into(), Why::Ignored),
        ]
    );
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, "config/.env"), "KEY=3");
    assert_eq!(read(&lab.b, "config/deep/.env"), "KEY=4");
    assert!(!lab.b.join("node_modules").exists());
    assert_eq!(read(&lab.b, ":(top)*/.env"), "KEY=5");
    assert!(!lab.b.join("logs/out.log").exists());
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
    let odd = std::ffi::OsStr::from_bytes(b"node_modules/\xff");
    fs::create_dir_all(lab.a.join("node_modules")).unwrap();
    fs::write(lab.a.join(odd), "...").unwrap();
    lab.carry("one", &lab.a, &lab.b).await.unwrap();
    assert_eq!(read(&lab.b, ".env"), "KEY=1");
}

/// Each folder that git ignores once cost a program that had to be started.
#[tokio::test]
async fn many_ignored_folders_cost_no_more_questions() {
    let lab = Lab::trusting();
    project(&lab.a);
    write(&lab.a, ".gitignore", ".env*\ncache/\n*.pyc\n");
    let asked = lab.at.path().join("asked");
    let program = lab.at.path().join("git");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\necho >> '{}'\nexec git \"$@\"\n",
            asked.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let git = crate::moving::infrastructure::git::Git::new(&program);
    let mut questions = Vec::new();
    for folders in [0..2, 2..100] {
        for folder in folders {
            write(&lab.a, &format!("p{folder}/cache/x"), "x");
            write(&lab.a, &format!("q{folder}/made/x.pyc"), "x");
        }
        fs::write(&asked, "").unwrap();
        let left = git.ignored_but_secrets(&lab.a).unwrap();
        assert!(left.contains(b"p0/cache".as_slice()), "{left:?}");
        assert!(left.contains(b"q1/made/x.pyc".as_slice()), "{left:?}");
        questions.push(fs::read(&asked).unwrap().len());
    }
    assert!(questions[1] <= questions[0] + 2, "{questions:?}");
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
