//! Moves a made-up project to another machine and back, for real.
//!
//! `move_there_and_back LAB REMOTE_FOLDER REMOTE_SUPERVISOR -- PROGRAM [ARG]...`
//!
//! `LAB` is an empty folder here. `REMOTE_FOLDER` is a folder that does not
//! exist yet there. The program runs the one shell line that is added as its
//! last argument on the other machine, for example `boat ssh ID --` or, for a
//! rehearsal, `sh -c`.
use std::{
    error::Error,
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    process::{Command as Run, Stdio},
    sync::Arc,
    task::{ready, Context, Poll},
    time::Instant,
};
use tokio::{
    io::AsyncWrite,
    process::{Child, ChildStdin, Command},
    sync::Notify,
};
use workspace_sdk::{
    domain::machines::MoveKey,
    moving::{
        Carried, FileMoveRecords, Folder, IFolder, MoveError, Mover, RemoteFolder, Secrets,
        Standing, SERVE_ARGUMENT,
    },
};

type Done<T> = Result<T, Box<dyn Error>>;

const FILES: usize = 1500;
const LARGE: usize = 8 * 1024 * 1024;
const LOOK: &str = r#"set -e
git log --all --format='%H %D %s' | LC_ALL=C sort
echo "-- status"; git -c core.quotePath=false status --porcelain -b
echo "-- stash"; git stash list --format='%H %s'
git fsck --no-progress 2>&1 | grep -v dangling || true
echo "-- files"
find . \( -name .git -o -name .workspace-sdk -o -name .env -o -name build \) -prune -o -type f -print | LC_ALL=C sort > "${TMPDIR:-/tmp}/look.$$"
git hash-object --no-filters --stdin-paths < "${TMPDIR:-/tmp}/look.$$" | paste - "${TMPDIR:-/tmp}/look.$$"
rm "${TMPDIR:-/tmp}/look.$$"
echo "-- programs"; find . -name .git -prune -o -name .workspace-sdk -prune -o -type f -perm -100 -print | LC_ALL=C sort
echo "-- links"; find . -name .git -prune -o -name .workspace-sdk -prune -o -type l -print | LC_ALL=C sort | while read -r l; do echo "$l $(readlink "$l")"; done
"#;

struct There {
    program: Vec<String>,
    folder: String,
    supervisor: String,
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

impl There {
    fn sh(&self, script: &str) -> Done<String> {
        let line = format!("cd {} && {{ {script}\n}}", quoted(&self.folder));
        said(
            Run::new(&self.program[0])
                .args(&self.program[1..])
                .arg(line),
        )
    }
    async fn folder(&self) -> Done<(Child, RemoteFolder)> {
        let (line, folder, _) = self.folder_until(usize::MAX).await?;
        Ok((line, folder))
    }
    /// The folder there over a line that takes `most` bytes and then hangs,
    /// and what says that it does.
    async fn folder_until(&self, most: usize) -> Done<(Child, RemoteFolder, Arc<Notify>)> {
        let line = format!(
            "exec {} {SERVE_ARGUMENT} {}",
            quoted(&self.supervisor),
            quoted(&self.folder)
        );
        let mut child = Command::new(&self.program[0])
            .args(&self.program[1..])
            .arg(line)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let hangs = Arc::new(Notify::new());
        let input = Box::new(Hanging {
            line: child.stdin.take().ok_or("no input")?,
            left: most,
            hangs: Arc::clone(&hangs),
        });
        let output = Box::new(child.stdout.take().ok_or("no output")?);
        Ok((child, RemoteFolder::over(input, output).await?, hangs))
    }
}

/// A line that hangs after so many bytes.
struct Hanging {
    line: ChildStdin,
    left: usize,
    hangs: Arc<Notify>,
}
impl AsyncWrite for Hanging {
    fn poll_write(
        mut self: Pin<&mut Self>,
        waiting: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.left == 0 {
            self.hangs.notify_one();
            return Poll::Pending;
        }
        let bytes = &bytes[..bytes.len().min(self.left)];
        let sent = ready!(Pin::new(&mut self.line).poll_write(waiting, bytes))?;
        self.left -= sent;
        Poll::Ready(Ok(sent))
    }
    fn poll_flush(
        mut self: Pin<&mut Self>,
        waiting: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.line).poll_flush(waiting)
    }
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        waiting: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.line).poll_shutdown(waiting)
    }
}

fn said(command: &mut Run) -> Done<String> {
    let output = command.stdin(Stdio::null()).output()?;
    if !output.status.success() {
        return Err(format!("{command:?}: {output:?}").into());
    }
    Ok(String::from_utf8(output.stdout)?)
}
fn sh(at: &Path, script: &str) -> Done<String> {
    said(Run::new("sh").args(["-c", script]).current_dir(at))
}
fn same(what: &str, left: &str, right: &str) -> Done<()> {
    if left == right {
        println!("ok    {what} ({} lines compared)", left.lines().count());
        return Ok(());
    }
    let only = |a: &str, b: &str| -> Vec<String> {
        let b: std::collections::HashSet<_> = b.lines().collect();
        let mut only: Vec<_> = a
            .lines()
            .filter(|l| !b.contains(l))
            .map(str::to_owned)
            .collect();
        only.truncate(20);
        only
    };
    Err(format!(
        "DIFFERENT {what}\nonly first: {:#?}\nonly second: {:#?}",
        only(left, right),
        only(right, left)
    )
    .into())
}
fn yes(what: &str, holds: bool) -> Done<()> {
    println!("{}  {what}", if holds { "ok  " } else { "WRONG" });
    holds.then_some(()).ok_or_else(|| what.into())
}

fn project(at: &Path) -> Done<()> {
    fs::create_dir_all(at)?;
    let mut noise = 88_172_645_463_325_252_u64;
    let mut bytes = |length: usize| -> Vec<u8> {
        std::iter::repeat_with(|| {
            noise ^= noise << 13;
            noise ^= noise >> 7;
            noise ^= noise << 17;
            (noise >> 24) as u8
        })
        .take(length)
        .collect()
    };
    for n in 0..FILES {
        let folder = at.join(format!("src/part-{}", n % 40));
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(format!("file-{n}.txt")), bytes(200 + n * 5))?;
    }
    fs::write(at.join("large.bin"), bytes(LARGE))?;
    fs::write(at.join("naïve name with spaces.txt"), "unicode")?;
    fs::write(at.join("run.sh"), "#!/bin/sh\necho hi\n")?;
    fs::set_permissions(at.join("run.sh"), fs::Permissions::from_mode(0o755))?;
    symlink("src/part-0/file-0.txt", at.join("link"))?;
    fs::write(at.join(".gitignore"), "build/\n.env\n")?;
    sh(
        at,
        r#"set -e
git init -q -b main; git config user.name T; git config user.email t@example.invalid
git config commit.gpgsign false
git add -A; git commit -qm first; git tag v1
git switch -qc feature; echo feature > feature.txt; git add -A; git commit -qm feature; git switch -q main
echo stashed > stashed.txt; git add -A; git stash push -qm "put aside"
echo staged > staged.txt; git add staged.txt
echo "not committed" >> src/part-1/file-1.txt
echo new > untracked.txt
mkdir build; echo output > build/out
echo SECRET=needed-to-build > .env
printf '#!/bin/sh\nexit 0\n' > .git/hooks/pre-commit; chmod +x .git/hooks/pre-commit"#,
    )?;
    Ok(())
}

fn left(carried: &Carried) -> String {
    let left = carried.left_behind.iter().flatten();
    let mut left: Vec<_> = left
        .map(|left| format!("{} ({:?})", left.path, left.why))
        .collect();
    left.sort();
    left.join(", ")
}

async fn carry(
    mover: &Mover,
    key: &MoveKey,
    from: &dyn IFolder,
    to: &dyn IFolder,
    what: &str,
) -> Done<Carried> {
    let started = Instant::now();
    let carried = mover.carry(key, from, to).await?;
    println!("moved {what} in {:.1}s", started.elapsed().as_secs_f32());
    Ok(carried)
}

#[tokio::main]
async fn main() -> Done<()> {
    let given: Vec<String> = std::env::args().skip(1).collect();
    let split = given.iter().position(|one| one == "--").ok_or("no --")?;
    let ([lab, folder, supervisor], program) = (&given[..split], &given[split + 1..]) else {
        return Err("LAB REMOTE_FOLDER REMOTE_SUPERVISOR -- PROGRAM [ARG]...".into());
    };
    let there = There {
        program: program.to_vec(),
        folder: folder.clone(),
        supervisor: supervisor.clone(),
    };
    let lab = PathBuf::from(lab);
    if fs::read_dir(&lab)?.next().is_some() {
        return Err("the lab is not empty".into());
    }
    let run = lab.file_name().and_then(|n| n.to_str()).ok_or("lab name")?;
    let key = |name: &str| MoveKey::new(format!("{run}-{name}"));
    let here = lab.join("project");
    project(&here)?;
    let empty = There {
        folder: ".".into(),
        program: there.program.clone(),
        supervisor: String::new(),
    };
    empty
        .sh(&format!(
            "mkdir -p \"$(dirname {0})\" && mkdir {0} && uname -sm && git --version",
            quoted(folder)
        ))
        .map(|line| print!("there {line}"))?;
    let mover =
        Mover::new(Arc::new(FileMoveRecords::new(lab.join("records"))?)).secrets(Secrets::Travel);
    let mine = Folder::open(&here)?;
    let first = sh(&here, LOOK)?;

    println!("\n1. There");
    let (_line, theirs) = there.folder().await?;
    let carried = carry(&mover, &key("there")?, &mine, &theirs, "there").await?;
    println!("stayed here: {}", left(&carried));
    same(
        "the project there is the one that left",
        &first,
        &there.sh(LOOK)?,
    )?;
    same("the files here were not touched", &first, &sh(&here, LOOK)?)?;
    yes(
        "nothing can work here now",
        mine.work().err() == Some(MoveError::Away),
    )?;
    yes(
        "the folder there is open",
        theirs.standing().await? == Standing::Free,
    )?;
    yes(
        "the secret it needs went along",
        there.sh("cat .env")? == "SECRET=needed-to-build\n",
    )?;
    yes(
        "no hook or build output went",
        there
            .sh("ls -d build .git/hooks/pre-commit 2>/dev/null; true")?
            .trim()
            .is_empty(),
    )?;

    println!("\n2. Work there, then back");
    there.sh(r#"set -e
git config user.name There; git config user.email there@example.invalid
git commit -qm "made there"; echo "changed there" >> src/part-2/file-2.txt; rm src/part-3/file-3.txt
git switch -qc from-there 2>/dev/null; git add src/part-2; git commit -qm "on a branch made there"
echo "left open" > open-there.txt; echo SECRET=changed-there > .env"#)?;
    let worked = there.sh(LOOK)?;
    carry(&mover, &key("back")?, &theirs, &mine, "back").await?;
    same("the work done there is here", &worked, &sh(&here, LOOK)?)?;
    yes("one can work here again", mine.work().is_ok())?;
    yes(
        "nothing can work there now",
        theirs.standing().await? == Standing::Away,
    )?;
    same(
        "the changed secret came back, build output and hook are still here",
        "SECRET=changed-there\noutput\nhook\n",
        &sh(
            &here,
            "cat .env build/out; test -x .git/hooks/pre-commit && echo hook",
        )?,
    )?;

    println!("\n3. The line is cut again and again");
    fs::write(
        here.join("second.bin"),
        vec![7_u8; 1024]
            .repeat(1)
            .iter()
            .chain(&fs::read(here.join("large.bin"))?)
            .copied()
            .collect::<Vec<_>>(),
    )?;
    let before = sh(&here, LOOK)?;
    let cut = key("cut")?;
    let mut cuts = 0_u32;
    loop {
        // Less than what is left to send, so the first lines are always cut.
        let most = if cuts < 5 { LARGE / 8 } else { usize::MAX };
        let (mut line, theirs, hangs) = there.folder_until(most).await?;
        let answer = tokio::select! {
            answer = mover.carry(&cut, &mine, &theirs) => Some(answer),
            () = hangs.notified() => None,
        };
        match answer {
            Some(answer) => {
                answer.map(drop).or_else(|error| match error {
                    MoveError::MoveEnded => Ok(()),
                    error => Err(error),
                })?;
                break;
            }
            None => {
                line.kill().await?;
                cuts += 1;
                println!(
                    "cut after {most} bytes; here it stands at {:?}",
                    mine.standing().await?
                );
            }
        }
    }
    yes("the line was cut at least once", cuts > 0)?;
    same("everything arrived all the same", &before, &there.sh(LOOK)?)?;
    let (_line, theirs) = there.folder().await?;
    carry(&mover, &key("home")?, &theirs, &mine, "back").await?;
    same("and came back", &before, &sh(&here, LOOK)?)?;

    println!("\n4. A move that is given up halfway");
    let quit = key("quit")?;
    fs::write(
        here.join("third.bin"),
        fs::read(here.join("second.bin"))?.repeat(2),
    )?;
    let before = sh(&here, LOOK)?;
    let old_there = there.sh(LOOK)?;
    drop(theirs);
    let (hanging, theirs, hangs) = there.folder_until(LARGE).await?;
    let halfway = tokio::select! {
        answer = mover.carry(&quit, &mine, &theirs) => Some(answer),
        () = hangs.notified() => None,
    };
    yes("it was not done yet", halfway.is_none())?;
    drop((hanging, theirs));
    let (_line, theirs) = there.folder().await?;
    mover.give_up(&quit, Some(&mine), Some(&theirs)).await?;
    same("here is as it was", &before, &sh(&here, LOOK)?)?;
    same("there is as it was", &old_there, &there.sh(LOOK)?)?;
    yes("one can work here", mine.work().is_ok())?;

    println!("\nALL PASSED");
    Ok(())
}
