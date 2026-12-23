//! One project goes to another machine and comes back, over whatever command
//! reaches that machine. Without a machine it is a shell on this one.
//!
//! For a real machine, run the ignored test with:
//! - `MOVE_REMOTE`: a program that takes one argument, a shell command, and runs
//!   it there with its input and output connected;
//! - `MOVE_REMOTE_ROOT`: an empty folder there, by its full path;
//! - `MOVE_REMOTE_SUPERVISOR`: this version's `workspace-supervisor` there;
//! - `MOVE_REMOTE_RESTART`, if wanted: a program that stops the machine, starts
//!   it, and returns once it can be reached.
#![cfg(all(unix, feature = "portability"))]
use std::{
    env, fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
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
        Decision, FileMoveRecords, Folder, MoveError, Mover, RemoteFolder, Why, SERVE_ARGUMENT,
    },
};

/// Everything that has to be the same on both machines. Only what every system
/// has, so that it can be compared between Linux and macOS.
const LOOK: &str = r#"
export LC_ALL=C GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
[ -d .git ] || { ls -A | grep -v '^\.workspace-sdk$'; exit 0; }
skip='( -path ./.git -o -path ./.workspace-sdk -o -name .env ) -prune -o'
set -f
find . $skip -type f -print | sort | while IFS= read -r file; do
    run=-; [ -x "$file" ] && run=x
    echo "$file $run $(cksum < "$file")"
done
find . $skip -type l -print | sort | while IFS= read -r link; do
    echo "$link to $(readlink "$link")"
done
git for-each-ref --format='%(refname) %(objectname)' refs/heads refs/tags
git symbolic-ref HEAD
git stash list --format=%H
git status --porcelain
echo "staged $(git diff --cached | cksum)"
echo "changed $(git diff | cksum)"
cat .git/MERGE_HEAD 2>/dev/null
git fsck --no-dangling 2>&1
"#;
/// Work of every kind, with a merge under way.
const WORK: &str = r#"
set -e
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=T GIT_AUTHOR_EMAIL=t@example.invalid
export GIT_COMMITTER_NAME=T GIT_COMMITTER_EMAIL=t@example.invalid
git init -q -b main
printf '.env\ncache/\n' > .gitignore
mkdir -p src "with space" cache
i=0; while [ $i -lt 400 ]; do echo "file $i" > "src/f$i"; i=$((i+1)); done
echo one > both; echo one > "with space/näme"
git add -A; git commit -q -m first
echo kept > stashed; git add stashed; git stash -q
git branch idea; git tag start
git checkout -q -b other; echo theirs > both; git commit -q -am theirs
git checkout -q main; echo ours > both; git commit -q -am ours
git merge -q other > /dev/null 2>&1 || true
echo staged > src/f1; git add src/f1; echo later > src/f1
echo new > untracked
"#;

struct Remote {
    /// Takes one argument, a shell command.
    program: Vec<String>,
    root: String,
    supervisor: String,
}
impl Remote {
    fn command(&self, command: &str) -> Command {
        let mut run = Command::new(&self.program[0]);
        run.args(&self.program[1..]).arg(command).kill_on_drop(true);
        run
    }
    async fn ask(&self, script: &str) -> String {
        let command = format!("cd '{}' && {script}", self.root);
        let output = self.command(&command).stdin(Stdio::null()).output().await;
        let output = output.unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
    async fn look(&self) -> String {
        self.ask(&format!("sh -c '{}'", LOOK.replace('\'', r"'\''")))
            .await
    }
    async fn serve(&self) -> (Child, Result<RemoteFolder, MoveError>) {
        let command = format!("'{}' {SERVE_ARGUMENT} '{}'", self.supervisor, self.root);
        let mut child = self
            .command(&command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = Box::new(child.stdin.take().unwrap());
        let output = Box::new(child.stdout.take().unwrap());
        (child, RemoteFolder::over(input, output).await)
    }
}
async fn here(at: &Path, script: &str) -> String {
    let mut shell = Command::new("sh");
    shell.args(["-c", script]).current_dir(at);
    let output = shell.stdin(Stdio::null()).output().await.unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

async fn there_and_back(remote: Remote, restart: Option<String>) {
    let lab = TempDir::new().unwrap();
    let project = lab.path().join("project");
    fs::create_dir(&project).unwrap();
    here(&project, WORK).await;
    fs::write(project.join(".env"), "TOKEN=not-a-real-one").unwrap();
    // Not one repeated byte, so that nothing on the way makes it small.
    let mut chance = 1_u64;
    let big: Vec<u8> = (0..12_000_000)
        .map(|_| {
            chance ^= chance << 13;
            chance ^= chance >> 7;
            chance ^= chance << 17;
            chance.to_le_bytes()[0]
        })
        .collect();
    fs::write(project.join("big"), &big).unwrap();
    fs::write(project.join("run.sh"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(project.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("src/f2", project.join("link")).unwrap();

    let records = FileMoveRecords::new(lab.path().join("records")).unwrap();
    let mover = Mover::new(Arc::new(records));
    let local = Folder::open(&project).unwrap();
    let key = |name: &str| MoveKey::new(format!("live-try-{name}")).unwrap();

    let before = here(&project, LOOK).await;
    assert!(before.contains("UU both"), "{before}");
    let started = Instant::now();
    let (_line, there) = remote.serve().await;
    let there = there.unwrap();
    println!("connected in {:?}", started.elapsed());
    let started = Instant::now();
    let carried = mover.carry(&key("there"), &local, &there).await.unwrap();
    println!("there, the first time: {:?}", started.elapsed());
    assert_eq!(remote.look().await, before);
    let left = carried.left_behind.unwrap();
    assert!(left
        .iter()
        .any(|l| l.path == ".env" && l.why == Why::Ignored));
    assert_eq!(
        remote.ask("ls -A | grep -c '^.env$' || true").await.trim(),
        "0"
    );
    assert_eq!(local.work().unwrap_err(), MoveError::Away);
    drop(there);

    if let Some(restart) = restart {
        let started = Instant::now();
        let status = Command::new(restart).status().await.unwrap();
        assert!(status.success());
        println!("stopped and started in {:?}", started.elapsed());
        assert_eq!(remote.look().await, before);
    }

    let work = "echo box > from-box && echo agreed > both && git add both from-box && \
                git -c user.name=B -c user.email=b@example.invalid -c commit.gpgsign=false \
                commit -q -m merged && echo more >> src/f3 && rm src/f4";
    remote.ask(work).await;
    let after = remote.look().await;
    assert!(!after.contains("UU both"), "the commit there: {after}");
    let (_line, there) = remote.serve().await;
    let there = there.unwrap();
    let started = Instant::now();
    mover.carry(&key("back"), &there, &local).await.unwrap();
    println!("back, a few files changed: {:?}", started.elapsed());
    assert_eq!(here(&project, LOOK).await, after);
    assert_eq!(fs::read(project.join("big")).unwrap(), big);
    drop(there);

    // The line is cut again and again. One move goes on, the other is given up.
    for (name, give_up) in [("cut-on", false), ("cut-up", true)] {
        let (source, destination) = (here(&project, LOOK).await, remote.look().await);
        fs::write(project.join("big"), [&big[..], name.as_bytes()].concat()).unwrap();
        let source_now = here(&project, LOOK).await;
        assert_ne!(source, source_now);
        let started = Instant::now();
        let mut cuts = 0;
        let decision = loop {
            assert!(started.elapsed() < Duration::from_secs(600), "never ended");
            let (mut line, there) = remote.serve().await;
            let there = there.unwrap();
            let life = Duration::from_millis(150 + 500 * cuts);
            let step = async {
                if give_up && cuts >= 1 {
                    mover.give_up(&key(name), Some(&local), Some(&there)).await
                } else {
                    mover.carry(&key(name), &local, &there).await.map(drop)
                }
            };
            let answer = tokio::select! {
                answer = step => answer.map(|()| give_up && cuts >= 1),
                () = sleep(life) => {
                    line.kill().await.unwrap();
                    cuts += 1;
                    continue;
                }
            };
            match answer {
                Ok(true) => break Decision::Returned,
                Ok(false) => break Decision::Moved,
                Err(MoveError::Decided(decision)) => break decision,
                Err(MoveError::Lost) => cuts += 1,
                // The other end of a line that was cut may still be there.
                Err(MoveError::Busy(_)) => sleep(Duration::from_millis(500)).await,
                Err(error) => panic!("{error}"),
            }
        };
        println!(
            "{name}: {decision:?} after {cuts} cuts, {:?}",
            started.elapsed()
        );
        assert!(cuts > 0, "the line was never cut");
        assert_eq!(decision == Decision::Returned, give_up, "{name}");
        assert_eq!(here(&project, LOOK).await, source_now);
        if decision == Decision::Moved {
            assert_eq!(remote.look().await, source_now);
            let (_line, there) = remote.serve().await;
            let there = there.unwrap();
            mover
                .carry(&key(&format!("{name}-home")), &there, &local)
                .await
                .unwrap();
            assert_eq!(here(&project, LOOK).await, source_now);
        } else {
            assert_eq!(remote.look().await, destination);
        }
        drop(local.work().unwrap());
        assert_eq!(
            fs::read(project.join(".env")).unwrap(),
            b"TOKEN=not-a-real-one"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_goes_to_a_shell_on_this_machine_and_comes_back() {
    let lab = TempDir::new().unwrap();
    let root = lab.path().join("there");
    fs::create_dir(&root).unwrap();
    let remote = Remote {
        program: vec!["sh".into(), "-c".into()],
        root: root.to_str().unwrap().into(),
        supervisor: env!("CARGO_BIN_EXE_workspace-supervisor").into(),
    };
    there_and_back(remote, None).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs another machine, which may cost money"]
async fn a_project_goes_to_a_real_machine_and_comes_back() {
    let named = |name: &str| env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let remote = Remote {
        program: vec![named("MOVE_REMOTE")],
        root: named("MOVE_REMOTE_ROOT"),
        supervisor: named("MOVE_REMOTE_SUPERVISOR"),
    };
    there_and_back(remote, env::var("MOVE_REMOTE_RESTART").ok()).await;
}
