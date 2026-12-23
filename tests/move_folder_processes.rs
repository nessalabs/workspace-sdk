//! Moves between folders that other processes hold, which are killed at any
//! moment.
#![cfg(all(unix, feature = "portability"))]
use async_trait::async_trait;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{
    process::{Child, Command},
    time::sleep,
};
use workspace_sdk::{
    domain::machines::MoveKey,
    moving::{
        Decision, FileMoveRecords, Folder, IFolder, MoveError, Mover, RemoteFolder, Standing,
        SERVE_ARGUMENT,
    },
    ports::{
        ConnectionStream, FileChannel, IConnection, IConnectionProcess, ProcessEnd, ProcessExit,
        RunOutput,
    },
    Error,
};

async fn serve(root: &Path) -> (Child, Result<RemoteFolder, MoveError>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_workspace-supervisor"))
        .arg(SERVE_ARGUMENT)
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let input = Box::new(child.stdin.take().unwrap());
    let output = Box::new(child.stdout.take().unwrap());
    (child, RemoteFolder::over(input, output).await)
}
fn git(at: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(at)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}
/// Files and what git says, without the SDK's own folder.
fn look(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for child in fs::read_dir(folder).unwrap() {
            let child = child.unwrap();
            let name = child.file_name();
            if name == ".git" || name == ".workspace-sdk" {
                continue;
            }
            if child.file_type().unwrap().is_dir() {
                folders.push(child.path());
            } else {
                let path = child.path().strip_prefix(root).unwrap().to_owned();
                found.push((path, fs::read(child.path()).unwrap()));
            }
        }
    }
    if root.join(".git").exists() {
        for args in [
            &["log", "--format=%H %s"][..],
            &["status", "--porcelain"],
            &["fsck"],
        ] {
            found.push((args.join(" ").into(), git(root, args).into()));
        }
    }
    found.sort();
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_survives_the_death_of_either_side_at_any_moment() {
    let lab = TempDir::new().unwrap();
    let (a, b) = (lab.path().join("a"), lab.path().join("b"));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    git(&a, &["init", "-q", "-b", "main"]);
    for n in 0..300 {
        fs::create_dir_all(a.join(format!("f{}", n % 10))).unwrap();
        fs::write(a.join(format!("f{}/{n}", n % 10)), format!("{n}").repeat(n)).unwrap();
    }
    git(&a, &["add", "-A"]);
    git(&a, &["commit", "-q", "-m", "first"]);
    let mover = Mover::new(Arc::new(
        FileMoveRecords::new(lab.path().join("records")).unwrap(),
    ));
    let (mut from, mut to) = (a, b);
    let mut killed = 0;
    let (mut moved, mut returned) = (0, 0);
    let mut chance = 7_u64;
    for round in 0..5 {
        fs::write(from.join("round"), format!("{round}")).unwrap();
        git(&from, &["add", "-A"]);
        git(&from, &["commit", "-q", "-m", &format!("round {round}")]);
        let (source, destination) = (look(&from), look(&to));
        let moving = MoveKey::new(format!("killed-{round}")).unwrap();
        let started = Instant::now();
        let mut attempt = 0_u64;
        let decision = loop {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "it never ended"
            );
            attempt += 1;
            let (mut left, from_side) = serve(&from).await;
            let (mut right, to_side) = serve(&to).await;
            let (from_side, to_side) = (from_side.unwrap(), to_side.unwrap());
            chance = chance
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            // Later attempts live longer, so that one gets to the end.
            let life = Duration::from_millis((chance >> 33) % (60 * attempt));
            let give_up = round % 4 == 2 && attempt > 4;
            let step = async {
                if give_up {
                    mover
                        .give_up(&moving, Some(&from_side), Some(&to_side))
                        .await
                } else {
                    mover.carry(&moving, &from_side, &to_side).await.map(drop)
                }
            };
            let answer = tokio::select! {
                answer = step => answer,
                () = sleep(life) => {
                    if chance & 1 == 0 { left.kill().await } else { right.kill().await }.unwrap();
                    killed += 1;
                    Err(MoveError::Lost)
                }
            };
            match answer {
                Ok(()) if give_up => break Decision::Returned,
                Ok(()) => break Decision::Moved,
                Err(MoveError::Decided(decision)) => break decision,
                Err(MoveError::Lost) => {}
                Err(error) => panic!("{error}"),
            }
        };
        assert_eq!(look(&from), source, "the source");
        if decision == Decision::Moved {
            moved += 1;
            assert_eq!(look(&to), source, "what arrived");
            assert_eq!(
                Folder::open(&from).unwrap().work().unwrap_err(),
                MoveError::Away
            );
            (from, to) = (to, from);
        } else {
            returned += 1;
            assert_eq!(look(&to), destination, "what was there");
        }
        drop(Folder::open(&from).unwrap().work().unwrap());
    }
    println!("{killed} killed, {moved} moved, {returned} given up");
    assert!(killed > 10 && moved > 0, "{killed} {moved}");
}

#[tokio::test]
async fn a_folder_that_is_missing_says_nothing_happened() {
    let (_child, folder) = serve(Path::new("/nowhere/at/all")).await;
    assert_eq!(folder.err(), Some(MoveError::Lost));
}

/// A connection to this machine: a shell runs what it is given.
struct Shell;
struct ShellProcess(Child);
#[async_trait]
impl IConnectionProcess for ShellProcess {
    async fn wait(&mut self) -> Result<ProcessExit, Error> {
        let status = self.0.wait().await?;
        Ok(ProcessExit {
            end: ProcessEnd::Exited(status.code().unwrap_or(-1)),
            stderr: String::new(),
        })
    }
}
#[async_trait]
impl IConnection for Shell {
    async fn stream(
        self: Arc<Self>,
        command: &str,
        _first_line: Option<&[u8]>,
    ) -> Result<ConnectionStream, Error> {
        let mut child = Command::new("sh")
            .args(["-c", command])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        Ok(ConnectionStream {
            input: Box::new(child.stdin.take().unwrap()),
            output: Box::new(child.stdout.take().unwrap()),
            process: Box::new(ShellProcess(child)),
        })
    }
    async fn run(
        &self,
        _command: &str,
        _input: Option<fs::File>,
        _timeout: Duration,
    ) -> Result<RunOutput, Error> {
        unimplemented!("a folder is only streamed")
    }
    async fn files(self: Arc<Self>) -> Result<FileChannel, Error> {
        unimplemented!("a folder is only streamed")
    }
    fn forwarded_socket(&self) -> Option<&str> {
        None
    }
}

#[tokio::test]
async fn a_folder_is_opened_through_a_connection_whatever_it_is_called() {
    let lab = TempDir::new().unwrap();
    let root = lab.path().join("it's $(a) \"folder\"; x");
    fs::create_dir(&root).unwrap();
    let supervisor = lab.path().join("the supervisor's");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_workspace-supervisor"), &supervisor).unwrap();
    let (root, supervisor) = (root.to_str().unwrap(), supervisor.to_str().unwrap());
    let folder = RemoteFolder::connect(Arc::new(Shell), supervisor, root).await;
    assert_eq!(folder.unwrap().standing().await, Ok(Standing::Free));
    for (supervisor, root) in [("/nowhere", root), (supervisor, "/nowhere")] {
        let missing = RemoteFolder::connect(Arc::new(Shell), supervisor, root).await;
        assert_eq!(missing.err(), Some(MoveError::Lost));
    }
}
