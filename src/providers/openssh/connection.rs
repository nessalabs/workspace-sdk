//! A live connection into a provider's machine over OpenSSH. The provider
//! authorizes a key for it and says how to reach the machine ([`Route`]): a
//! TCP endpoint whose host key it pins, or a tunnel it serves on a local Unix
//! socket. No user's SSH configuration, agent or known hosts are consulted.
//!
//! ```text
//! connect:  authorize (key, route) ─► master ─► -O check
//!           [forward: keeper makes a private directory ─► -O forward -R]
//! run:            a session through the master, under a wrapper that ends
//!                 the command's session with it
//! stream, a run with input, and a run the master has no session for:
//!                 a connection each, while the master lives, under the
//!                 same wrapper
//! files:          a session through the master
//! drop:     keeper ends (its directory is removed) ─► master ends
//!           ─► directory removed ─► agent and tunnel end
//! ```
//!
//! The connection never writes the private key to disk (nor does making
//! one, [`KeyPair::generate`]): ssh signs in through an agent
//! this process serves on a socket in the connection's directory
//! ([`super::agent`]). A process killed outright leaves that directory (its
//! socket, public key and learnt host key) behind; the next process to
//! connect sweeps it ([`super::directories`]).
//!
//! Through a tunnel the machine's host key cannot be known beforehand: the
//! master learns it, and every later connection must match
//! it. The tunnel's own authentication (TLS and the provider's credential)
//! is what identifies the machine. A process that is killed outright (not
//! dropped) also leaves its master running until the machine or the
//! network ends it. A client cut off by a network partition is seen only
//! when sshd notices, which may take hours with its default settings.
//! Endpoints are taken by address: an IPv6 address's scope is not kept.
use super::{
    agent::{Agent, Signer},
    directories::ConnectionDirectory,
    KeyPair,
};
use crate::{
    ports::{
        ConnectionStream, FileChannel, IConnection, IConnectionProcess, ProcessEnd, ProcessExit,
        RunOutput, SocketForward, MAX_RUN_OUTPUT, MAX_STDERR,
    },
    providers::managed::quote,
    Error, Result,
};
use async_trait::async_trait;
use std::{
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The name the machine's host key is kept under.
pub(in crate::providers) const HOST_ALIAS: &str = "workspace-sdk-machine";
const MASTER_START_TIMEOUT: Duration = Duration::from_secs(15);
const FORWARD_TIMEOUT: Duration = Duration::from_secs(15);
const FIRST_LINE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the first command through a new connection may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
/// What the wrapper says on standard output before a command that shares
/// the master starts. A session that ends without it, while the master lives,
/// never ran its command: sshd had no session left for it.
const STARTED: &[u8] = b"workspace-sdk: started\n";
/// How many commands run through the master at once, those still ending
/// included. sshd takes ten sessions on a connection unless told otherwise,
/// and the forward's keeper and the file channels need theirs. A machine that
/// takes fewer may refuse a file channel while commands run.
const SHARED_SESSIONS: usize = 4;
/// How long a dropped command may take to end before its session is given up:
/// more than the wrapper's five seconds.
const ENDING_TIMEOUT: Duration = Duration::from_secs(10);
/// The most of what ssh reports that a diagnostic keeps.
const MAX_DIAGNOSTIC: usize = 512;

/// Ends every process of the session `$me` but `$skip`: asks them, waits up
/// to five seconds, then kills what is left. A process that started a
/// session of its own is not reached. The grace needs a `sleep` that takes
/// fractions, as GNU's and busybox's do; and a process that ends and whose
/// number is reused within microseconds could be signalled in its place,
/// which a shell cannot rule out.
macro_rules! end_session {
    () => {
        r#"k() {
  f=0
  for d in /proc/[0-9]*; do
    n=${d#/proc/}
    [ "$n" = "$skip" ] && continue
    read -r l 2>/dev/null < "$d/stat" || continue
    set -- ${l##*) }
    [ "$4" = "$me" ] && [ "$1" != Z ] || continue
    f=1
    kill -"$sig" "$n" 2>/dev/null
  done
}
finish() {
  sig=TERM; k; i=0
  while [ "$f" = 1 ] && [ "$i" -lt 50 ]; do sleep 0.1; sig=0; k; i=$((i + 1)); done
  sig=KILL; k
}
"#
    };
}

/// Watches the session `$1`, whose leader's parent is `$2` (sshd's process
/// for this connection), and ends the session once that parent is gone:
/// sshd tells a command nothing when its client goes away. It needs Linux's
/// `/proc`, and polls once a second.
const WATCH: &str = concat!(
    end_session!(),
    r#"trap '' TERM
me=$1; p=$2; skip=$$
while read -r l 2>/dev/null < "/proc/$me/stat"; do
  set -- ${l##*) }
  [ "$2" = "$p" ] || break
  sleep 1
done
finish
"#
);

/// Watches a session that shares its connection: sshd closes the session's
/// standard input (the lease, which nothing is ever written to) once the
/// client that holds it is gone, whether the client ended or the connection
/// did. sshd's process outlives the session then, so [`WATCH`] would not see
/// it.
const WATCH_LEASE: &str = concat!(
    end_session!(),
    r#"trap '' TERM
me=$1; skip=$$
while read -r l; do :; done
finish
"#
);

/// Runs the command `$1` (with the watcher `$2`, given the standard input
/// instead of the command when `$3` is `lease`, which also says [`STARTED`]
/// just before the command starts) so that it ends when its
/// connection does, and leaves nothing of its session behind when it exits.
/// It refuses to run unless it leads its session and its parent is sshd, as
/// sshd makes it, so it never reaches past what this connection started and
/// never runs once that connection has already gone.
const SESSION_BOUND: &str = concat!(
    end_session!(),
    r#"c=$1; watch=$2; input=$3; me=$$
read -r l 2>/dev/null < "/proc/$me/stat" || { echo "workspace-sdk: the machine has no /proc" >&2; exit 255; }
set -- ${l##*) }; p=$2
[ "$4" = "$me" ] || { echo "workspace-sdk: the command does not lead its session" >&2; exit 255; }
read -r n 2>/dev/null < "/proc/$p/comm"
case $n in sshd*) ;; *) echo "workspace-sdk: the command's session already ended" >&2; exit 255;; esac
if [ "$input" = lease ]; then exec 3<&0 < /dev/null; else exec 3< /dev/null; fi
sh -c "$watch" workspace-sdk-watch "$me" "$p" <&3 3<&- > /dev/null 2>&1 &
w=$!
exec 3<&-
[ "$input" != lease ] || echo "workspace-sdk: started" || exit 255
sh -c -- "$c"; s=$?
kill -KILL "$w" 2>/dev/null
trap '' TERM; skip=$me; finish
exit "$s"
"#
);

/// Makes a private directory, says where, and removes it once its input
/// ends, which is when the connection does.
const KEEPER: &str = "d=$(mktemp -d) || exit 1; echo \"$d\"; cat >/dev/null; rm -rf \"$d\"";

/// How a connection reaches its machine, as its provider authorized it.
/// The connection keeps the key in memory, and writes its public half and
/// any pinned host key into its own private directory.
pub(in crate::providers) struct Route {
    /// The account the key signs in as.
    pub user: String,
    /// The key the machine accepts for `user`.
    pub key: KeyPair,
    /// Where ssh dials.
    pub dial: Dial,
    /// Whatever must live as long as the connection, such as the tunnel it
    /// dials through. Dropped after the master.
    pub guard: Option<Box<dyn Send + Sync>>,
}
/// Where a connection's ssh dials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::providers) enum Dial {
    /// A TCP endpoint whose host key is pinned: an ed25519 key, as
    /// [`super::ed25519_key`] accepts it. Only Boat's machines have one.
    #[cfg_attr(not(any(test, feature = "boat")), allow(dead_code))]
    Direct {
        /// The machine's SSH endpoint.
        endpoint: SocketAddr,
        /// The machine's host key.
        host_key: String,
    },
    /// Every connection through `socket`, a local Unix socket the provider
    /// serves that carries it to the machine named `host`. The first
    /// connection learns the host key; every later one must match it.
    #[allow(dead_code)] // Only providers with a tunnel make it.
    Tunnel {
        /// The provider's local socket, inside the connection directory.
        socket: PathBuf,
        /// The machine's name, for ssh's messages only.
        host: String,
    },
}

/// The ssh command lines of one connection.
struct Dialer {
    directory: ConnectionDirectory,
    user: String,
    dial: Dial,
    /// Through a tunnel, the host key algorithms of the key the master
    /// learnt: from then on, every connection must present that key.
    learnt: std::sync::OnceLock<String>,
}

pub(in crate::providers) struct SshConnection {
    master: Mutex<Option<Child>>,
    /// Holds the forward's private directory; `None` without a forward.
    keeper: Mutex<Option<Child>>,
    dialer: Dialer,
    forwarded: Option<String>,
    /// A permit for each command that may share the master now; none where
    /// [`STARTED`] does not come through.
    shared: Arc<Semaphore>,
    /// Signs in for every ssh of this connection; it outlives the master.
    _agent: Agent,
    /// The route's own state, such as a tunnel; it outlives the master.
    _guard: Option<Box<dyn Send + Sync>>,
}

/// Whether this host's `nc` reaches a Unix socket with `-U`, which a
/// tunnel's ProxyCommand needs. macOS and OpenBSD netcat do; netcat
/// traditional and busybox do not, and ssh would only report the
/// connection closed. Probed by connecting `nc -U` to a scratch socket; a
/// success is remembered for the process, a failure is not, so a host
/// without it pays up to the probe's 5 s on each tunnelled connect.
async fn unix_netcat() -> Result<()> {
    static FOUND: AtomicBool = AtomicBool::new(false);
    if FOUND.load(Ordering::Relaxed) {
        return Ok(());
    }
    let found = async {
        let Ok(directory) = tempfile::Builder::new()
            .prefix("wsdk-nc-")
            .tempdir_in("/tmp")
        else {
            return false;
        };
        let socket = directory.path().join("probe");
        let Ok(listener) = tokio::net::UnixListener::bind(&socket) else {
            return false;
        };
        let Ok(mut child) = Command::new("nc")
            .arg("-U")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        else {
            return false;
        };
        let reached = tokio::select! {
            // A connection made counts, even by an nc that then quit.
            biased;
            accepted = listener.accept() => accepted.is_ok(),
            // An nc without -U exits at once.
            _ = child.wait() => false,
            () = tokio::time::sleep(Duration::from_secs(5)) => false,
        };
        let _ = child.kill().await;
        reached
    }
    .await;
    if found {
        FOUND.store(true, Ordering::Relaxed);
        Ok(())
    } else {
        Err(connection_error(
            "a tunnel needs an nc that reaches Unix sockets (nc -U), \
             as macOS and OpenBSD netcat do; install netcat-openbsd",
        ))
    }
}

fn connection_error(message: &str) -> Error {
    Error::Provider {
        provider: "ssh".into(),
        message: format!("connection: {message}"),
    }
}

impl SshConnection {
    /// Connect to a machine, making `forward` reachable inside it when given.
    ///
    /// `authorize` gets the connection's private directory, where a tunnel
    /// it serves puts its socket, and answers the route. Everything in the
    /// directory is removed with the connection, or as soon as connecting
    /// fails.
    pub(in crate::providers) async fn connect<F, Fut>(
        authorize: F,
        forward: Option<SocketForward>,
    ) -> Result<Arc<Self>>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = Result<Route>>,
    {
        let directory = ConnectionDirectory::make()?;
        let route = authorize(directory.path().to_owned()).await?;
        let hosts = match &route.dial {
            Dial::Direct { host_key, .. } => {
                let key = super::ed25519_key(host_key)
                    .ok_or_else(|| connection_error("no usable host key"))?;
                format!("{HOST_ALIAS} {key}\n")
            }
            Dial::Tunnel { socket, .. } => {
                if socket.parent() != Some(directory.path()) || !plain_path(socket) {
                    return Err(connection_error("a tunnel's socket is not its own"));
                }
                unix_netcat().await?;
                // Learnt by the master, then held to.
                String::new()
            }
        };
        tokio::fs::write(directory.path().join("hosts"), hosts).await?;
        let signer = Signer::new(&route.key);
        tokio::fs::write(
            directory.path().join("key.pub"),
            format!("{}\n", route.key.public()),
        )
        .await?;
        let agent = Agent::serve(signer, &directory.path().join("agent"))?;
        if route.user.is_empty()
            || !route
                .user
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(connection_error("the account name is unusable"));
        }
        let dialer = Dialer {
            directory,
            user: route.user,
            dial: route.dial,
            learnt: std::sync::OnceLock::new(),
        };
        // A master dropped on any failure below is killed with it.
        let master = dialer.start_master().await?;
        if matches!(dialer.dial, Dial::Tunnel { .. }) {
            dialer.pin().await?;
        }
        let mut connection = Self {
            master: Mutex::new(Some(master)),
            keeper: Mutex::new(None),
            dialer,
            forwarded: None,
            shared: Arc::new(Semaphore::new(0)),
            _agent: agent,
            _guard: route.guard,
        };
        if let Some(forward) = forward {
            connection.forward(&forward).await?;
        }
        // A machine that cannot bind a command is refused here, so a command
        // reported lost later may really have run.
        // A login that never reaches the wrapper fails within the deadline,
        // and dropping the connection releases the master, key and forward.
        let probe = tokio::time::timeout(PROBE_TIMEOUT, connection.probe())
            .await
            .map_err(|_| connection_error("the machine did not run a first command in time"))??;
        let Some(says_started) = probe else {
            return Err(connection_error(
                "the machine cannot end a command with its connection",
            ));
        };
        // Where a login hides what the wrapper says, a command that started
        // could not be told from one that never did: each has a connection
        // of its own.
        if says_started {
            connection.shared.add_permits(SHARED_SESSIONS);
        }
        Ok(Arc::new(connection))
    }

    /// Runs a first command on a connection of its own, under a lease.
    /// `None` when the machine cannot bind a command, else whether
    /// [`STARTED`] came through.
    async fn probe(&self) -> Result<Option<bool>> {
        let mut ssh = self.dialer.ssh(false, true);
        ssh.arg(self.target())
            .arg(bound_command("true", WATCH_LEASE, "lease"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = ssh.spawn()?;
        let _lease = child.stdin.take();
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| connection_error("no standard output"))?;
        let says_started = says(&mut stdout, STARTED).await?;
        Ok(child.wait().await?.success().then_some(says_started))
    }

    /// Bind `forward` in a private directory on the machine, and answer once
    /// the machine has bound it.
    async fn forward(&mut self, forward: &SocketForward) -> Result<()> {
        let mut keeper = self.session();
        keeper
            .arg(self.target())
            .arg(KEEPER)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut keeper = keeper.spawn()?;
        let mut stdout = keeper
            .stdout
            .take()
            .ok_or_else(|| connection_error("no keeper output"))?;
        *self
            .keeper
            .get_mut()
            .map_err(|_| connection_error("poisoned"))? = Some(keeper);
        let line = tokio::time::timeout(FORWARD_TIMEOUT, read_line(&mut stdout))
            .await
            .map_err(|_| connection_error("the forward's directory was not made in time"))??;
        if !line.starts_with('/') || line.contains(':') || line.chars().any(char::is_control) {
            return Err(connection_error("the forward's directory is unusable"));
        }
        let remote = format!("{line}/forward.sock");
        let mut request = self.dialer.ssh(true, false);
        request
            .args(["-O", "forward", "-R"])
            .arg(format!("{remote}:{}", forward.local().display()))
            .arg(self.target())
            .stderr(Stdio::piped());
        let mut request = request.spawn()?;
        let stderr = request.stderr.take();
        let answered = tokio::time::timeout(FORWARD_TIMEOUT, request.wait())
            .await
            .map_err(|_| connection_error("the forward was not answered in time"))??;
        if !answered.success() {
            let said = match stderr {
                Some(stderr) => diagnostic(stderr).await,
                None => String::new(),
            };
            return Err(connection_error(&format!(
                "the forward was refused: {said}"
            )));
        }
        self.forwarded = Some(remote);
        Ok(())
    }

    /// One session through the master. With the master gone it fails rather
    /// than opening a connection of its own, which would hide that the
    /// connection, and its forward, were lost.
    fn session(&self) -> Command {
        let mut command = self.dialer.ssh(true, false);
        command.args(["-o", "ControlMaster=no", "-o", "ClearAllForwardings=yes"]);
        command
    }
    fn target(&self) -> String {
        self.dialer.target()
    }
    /// A session running `command` until it, or its session, ends. It has
    /// a connection of its own, so its end is seen on the machine while its
    /// standard input stays the command's. It is refused once the master has
    /// ended, as every session is.
    fn session_bound_command(&self, command: &str, compressed: bool) -> Result<Command> {
        self.require_master()?;
        let mut ssh = self.dialer.ssh(false, true);
        if compressed {
            ssh.args(["-o", "Compression=yes"]);
        }
        ssh.arg(self.target())
            .arg(bound_command(command, WATCH, "input"))
            .stderr(Stdio::piped());
        Ok(ssh)
    }
    /// A session through the master running `command`, with nothing on its
    /// standard input. The session's own input is its lease: the command ends
    /// once the caller drops it, or the connection does. It spares the sign-in
    /// of [`Self::session_bound_command`].
    fn shared_command(&self, command: &str) -> Result<Command> {
        self.require_master()?;
        let mut ssh = self.session();
        ssh.arg(self.target())
            .arg(bound_command(command, WATCH_LEASE, "lease"))
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(ssh)
    }
    /// Whether its master still lives, so new commands may start.
    #[allow(dead_code)] // Only providers that reuse a connection ask.
    pub(in crate::providers) fn alive(&self) -> bool {
        self.require_master().is_ok()
    }
    /// Fails once the master has ended: its forward is gone with it, and so
    /// are the commands that share it. A command with a connection of its own
    /// is not told.
    fn require_master(&self) -> Result<()> {
        let mut master = self
            .master
            .lock()
            .map_err(|_| connection_error("poisoned"))?;
        match master.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => Ok(()),
            _ => Err(connection_error(
                "the connection was lost: its master ended",
            )),
        }
    }
}

impl SshConnection {
    /// Run `command` through the master. `None` when it certainly never
    /// started, so that running it another way runs it once.
    async fn run_shared(&self, command: &str) -> Result<Option<RunOutput>> {
        let Ok(permit) = self.shared.clone().try_acquire_owned() else {
            return Ok(None);
        };
        let mut ssh = self.shared_command(command)?;
        ssh.stdout(Stdio::piped());
        let mut child = ssh.spawn()?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| connection_error("no standard output"))?;
        let lease = child.stdin.take();
        let mut session = SharedSession {
            process: Some(SshProcess::new(child, None)),
            lease,
            permit: Some(permit),
            started: false,
        };
        session.started = says(&mut stdout, STARTED).await?;
        let started = session.started;
        let output = read_tail(stdout, MAX_RUN_OUTPUT).await?;
        let refused = !started && session.status().await?.code() == Some(255);
        // A session also ends so when the master does, and then its command
        // may have started: only a master that still answers refused it.
        if refused && self.dialer.master_answers().await {
            return Ok(None);
        }
        let exit = session.wait().await?;
        Ok(Some(RunOutput {
            end: if started { exit.end } else { ProcessEnd::Lost },
            output: String::from_utf8_lossy(&output).into_owned(),
            stderr: exit.stderr,
        }))
    }
    async fn run_alone(&self, command: &str, input: Option<std::fs::File>) -> Result<RunOutput> {
        // A file sent, such as a build, is compressed on the way.
        let mut ssh = self.session_bound_command(command, input.is_some())?;
        ssh.stdin(input.map_or_else(Stdio::null, Stdio::from))
            .stdout(Stdio::piped());
        let mut child = ssh.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| connection_error("no standard output"))?;
        let mut process = SshProcess::new(child, None);
        let output = read_tail(stdout, MAX_RUN_OUTPUT).await?;
        let exit = process.wait().await?;
        Ok(RunOutput {
            end: exit.end,
            output: String::from_utf8_lossy(&output).into_owned(),
            stderr: exit.stderr,
        })
    }
}

/// A command that shares the master. Dropped, it gives up its lease, and
/// keeps its permit until the machine has ended the command: only then is
/// sshd's session free for another. One that has not started is ended here
/// too, so that it most likely never does, and its permit goes with it.
struct SharedSession {
    process: Option<SshProcess>,
    lease: Option<ChildStdin>,
    permit: Option<OwnedSemaphorePermit>,
    started: bool,
}
impl SharedSession {
    fn process(&mut self) -> Result<&mut SshProcess> {
        self.process
            .as_mut()
            .ok_or_else(|| connection_error("the session already ended"))
    }
    async fn status(&mut self) -> Result<std::process::ExitStatus> {
        Ok(self.process()?.child.wait().await?)
    }
    async fn wait(&mut self) -> Result<ProcessExit> {
        let exit = self.process()?.wait().await?;
        self.process = None;
        self.permit = None;
        Ok(exit)
    }
}
impl Drop for SharedSession {
    fn drop(&mut self) {
        drop(self.lease.take());
        let (process, permit) = (self.process.take(), self.permit.take());
        if let (Some(mut process), Ok(runtime)) = (process, tokio::runtime::Handle::try_current()) {
            if !self.started {
                let _ = process.child.start_kill();
            }
            runtime.spawn(async move {
                let _ = tokio::time::timeout(ENDING_TIMEOUT, process.child.wait()).await;
                drop(permit);
            });
        }
    }
}

/// The command line that runs `command` under [`SESSION_BOUND`].
fn bound_command(command: &str, watch: &str, input: &str) -> String {
    format!(
        "exec sh -c {} workspace-sdk {} {} {input}",
        quote(SESSION_BOUND),
        quote(command),
        quote(watch)
    )
}

impl Drop for SshConnection {
    fn drop(&mut self) {
        // The keeper first, so its directory goes; then the master. Its
        // socket files may go with `directory` while it is still ending:
        // nothing uses them once it is dead.
        for slot in [&mut self.keeper, &mut self.master] {
            if let Some(child) = slot.get_mut().ok().and_then(Option::take) {
                kill_and_reap(child);
            }
        }
    }
}

/// Kill `child` now, and reap it without blocking the caller's thread.
fn kill_and_reap(mut child: Child) {
    let _ = child.start_kill();
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        });
    } else {
        let _ = child.try_wait();
    }
}

impl Dialer {
    /// Hold every later connection to the one host key the master learnt.
    async fn pin(&self) -> Result<()> {
        let hosts = tokio::fs::read_to_string(self.directory.path().join("hosts")).await?;
        let mut lines = hosts.lines().filter(|line| !line.trim().is_empty());
        let (Some(line), None) = (lines.next(), lines.next()) else {
            return Err(connection_error("the machine did not present one host key"));
        };
        let algorithms = match line.split_ascii_whitespace().nth(1) {
            Some(
                kind @ ("ssh-ed25519"
                | "ecdsa-sha2-nistp256"
                | "ecdsa-sha2-nistp384"
                | "ecdsa-sha2-nistp521"),
            ) => kind.to_owned(),
            Some("ssh-rsa") => "rsa-sha2-512,rsa-sha2-256".to_owned(),
            _ => {
                return Err(connection_error(
                    "the machine's host key is of no known kind",
                ))
            }
        };
        let _ = self.learnt.set(algorithms);
        Ok(())
    }

    async fn start_master(&self) -> Result<Child> {
        let target = self.target();
        let mut command = self.ssh(true, true);
        command
            .args(["-M", "-N", "-o", "ControlPersist=no"])
            .arg(&target)
            .stderr(Stdio::piped());
        let mut master = command.spawn()?;
        let mut stderr = master.stderr.take();
        let deadline = tokio::time::Instant::now() + MASTER_START_TIMEOUT;
        loop {
            let problem = if master.try_wait()?.is_some() {
                Some("the SSH connection ended while starting")
            } else if tokio::time::Instant::now() >= deadline {
                Some("the SSH connection did not start in time")
            } else {
                None
            };
            if let Some(problem) = problem {
                let _ = master.start_kill();
                let said = match stderr.take() {
                    Some(stderr) => diagnostic(stderr).await,
                    None => String::new(),
                };
                return Err(connection_error(&format!("{problem}: {said}")));
            }
            if self.master_answers().await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Whatever it says later is read and dropped, so it never blocks.
        if let Some(mut stderr) = stderr {
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            });
        }
        Ok(master)
    }

    /// Whether the master still answers on its control socket.
    async fn master_answers(&self) -> bool {
        let mut check = self.ssh(true, false);
        check.args(["-O", "check"]).arg(self.target());
        tokio::time::timeout(Duration::from_secs(1), check.status())
            .await
            .is_ok_and(|status| status.is_ok_and(|status| status.success()))
    }

    fn target(&self) -> String {
        match &self.dial {
            Dial::Direct { endpoint, .. } => format!("{}@{}", self.user, endpoint.ip()),
            Dial::Tunnel { host, .. } => format!("{}@{host}", self.user),
        }
    }

    /// ssh to the machine, through the master's control socket when
    /// `shared`. Unless `dial`, it never opens a connection of its own: one
    /// that finds the master gone fails rather than hide that the
    /// connection, and its forward, were lost.
    fn ssh(&self, shared: bool, dial: bool) -> Command {
        let directory = self.directory.path();
        let mut command = Command::new("ssh");
        // ssh keeps the first value it is given for an option, so refusing
        // to dial comes before any way to dial.
        if !dial {
            command.args(["-o", "ProxyCommand=false"]);
        }
        command.args([
            "-F",
            "/dev/null",
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
        ]);
        command.arg(format!("HostKeyAlias={HOST_ALIAS}"));
        match &self.dial {
            Dial::Direct { endpoint, .. } => {
                command
                    .args(["-o", "StrictHostKeyChecking=yes", "-p"])
                    .arg(endpoint.port().to_string());
            }
            Dial::Tunnel { socket, .. } => {
                // The first connection, the master's, learns the key into
                // this connection's own file; every later one must present
                // that key, of that kind: no key of another kind is learnt
                // beside it.
                match self.learnt.get() {
                    Some(algorithms) => command
                        .args(["-o", "StrictHostKeyChecking=yes", "-o"])
                        .arg(format!("HostKeyAlgorithms={algorithms}")),
                    None => command.args(["-o", "StrictHostKeyChecking=accept-new"]),
                };
                command.args(["-o", "CheckHostIP=no"]);
                if dial {
                    // ssh itself runs the command with `exec`; a second
                    // `exec` is refused by dash, Debian's /bin/sh.
                    command
                        .arg("-o")
                        .arg(format!("ProxyCommand=nc -U {}", socket.display()));
                }
            }
        }
        command
            .args([
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=2",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "LogLevel=ERROR",
                "-o",
            ])
            // Only this connection's agent, and only its one key: the
            // public half names it, and the agent signs with it.
            .arg(format!(
                "IdentityAgent={}",
                directory.join("agent").display()
            ))
            .arg("-i")
            .arg(directory.join("key.pub"))
            .arg("-S")
            .arg(if shared {
                directory.join("control")
            } else {
                "none".into()
            })
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile={}",
                directory.join("hosts").display()
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }
}

/// A path ssh can carry in an option unquoted: printable ASCII with no
/// space, quote or shell metacharacter.
fn plain_path(path: &Path) -> bool {
    path.to_str().is_some_and(|path| {
        path.len() <= crate::ports::MAX_SOCKET_PATH
            && path.starts_with('/')
            && path
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
    })
}

/// One session's process: its child, the end of its standard error, and the
/// connection it keeps open.
struct SshProcess {
    child: Child,
    stderr: Option<tokio::task::JoinHandle<String>>,
    _connection: Option<Arc<SshConnection>>,
}
impl SshProcess {
    fn new(mut child: Child, connection: Option<Arc<SshConnection>>) -> Self {
        let stderr = child.stderr.take().map(|stderr| {
            tokio::spawn(async move {
                String::from_utf8_lossy(&read_tail(stderr, MAX_STDERR).await.unwrap_or_default())
                    .into_owned()
            })
        });
        Self {
            child,
            stderr,
            _connection: connection,
        }
    }
}
#[async_trait]
impl IConnectionProcess for SshProcess {
    async fn wait(&mut self) -> Result<ProcessExit> {
        let status = self.child.wait().await?;
        // ssh answers 255 for its own failure, and the wrapper for a
        // machine it cannot bind a command on; a command's own 255 reads
        // the same way.
        let end = match status.code() {
            Some(code) if code != 255 => ProcessEnd::Exited(code),
            _ => ProcessEnd::Lost,
        };
        let stderr = match self.stderr.take() {
            Some(stderr) => tokio::time::timeout(Duration::from_secs(1), stderr)
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or_default(),
            None => String::new(),
        };
        Ok(ProcessExit { end, stderr })
    }
}

#[async_trait]
impl IConnection for SshConnection {
    async fn stream(
        self: Arc<Self>,
        command: &str,
        first_line: Option<&[u8]>,
    ) -> Result<ConnectionStream> {
        if first_line.is_some_and(|line| line.contains(&b'\n')) {
            return Err(Error::InvalidInput("a first line holds no newline".into()));
        }
        let mut ssh = self.session_bound_command(command, false)?;
        ssh.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = ssh.spawn()?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| connection_error("no standard output"))?;
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| connection_error("no standard input"))?;
        if let Some(line) = first_line {
            tokio::time::timeout(FIRST_LINE_TIMEOUT, async {
                input.write_all(line).await?;
                input.write_all(b"\n").await
            })
            .await
            .map_err(|_| connection_error("the first line was not taken in time"))??;
        }
        Ok(ConnectionStream {
            input: Box::new(input),
            output: Box::new(output),
            process: Box::new(SshProcess::new(child, Some(self))),
        })
    }

    async fn run(
        &self,
        command: &str,
        input: Option<std::fs::File>,
        timeout: Duration,
    ) -> Result<RunOutput> {
        // On a timeout the session is dropped, which ends the command.
        tokio::time::timeout(timeout, async {
            if input.is_none() {
                if let Some(ran) = self.run_shared(command).await? {
                    return Ok(ran);
                }
            }
            self.run_alone(command, input).await
        })
        .await
        .map_err(|_| Error::Timeout("the command did not end in time".into()))?
    }

    async fn files(self: Arc<Self>) -> Result<FileChannel> {
        self.require_master()?;
        let mut ssh = self.session();
        ssh.arg("-s")
            .arg(self.target())
            .arg("sftp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = ssh.spawn()?;
        let from_machine = child
            .stdout
            .take()
            .ok_or_else(|| connection_error("no SFTP output"))?;
        let to_machine = child
            .stdin
            .take()
            .ok_or_else(|| connection_error("no SFTP input"))?;
        Ok(FileChannel {
            from_machine: Box::new(from_machine),
            to_machine: Box::new(to_machine),
            process: Box::new(SshProcess::new(child, Some(self))),
        })
    }

    fn forwarded_socket(&self) -> Option<&str> {
        self.forwarded.as_deref()
    }
}

/// What ssh said as it failed: at most [`MAX_DIAGNOSTIC`] bytes, read for at
/// most a second.
async fn diagnostic(stderr: ChildStderr) -> String {
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        stderr.take(MAX_DIAGNOSTIC as u64).read_to_end(&mut bytes),
    )
    .await;
    printable(&bytes)
}

/// Printable ASCII only, so no provider text can forge a line.
fn printable(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// One line of at most 4 KiB, without its newline.
async fn read_line(reader: &mut (impl AsyncRead + Unpin)) -> Result<String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if reader.read(&mut byte).await? == 0 || line.len() > 4096 {
            return Err(connection_error("no line was read"));
        }
        if byte[0] == b'\n' {
            return String::from_utf8(line).map_err(|_| connection_error("a line was not UTF-8"));
        }
        line.push(byte[0]);
    }
}

/// Reads up to and including `words`, which a login shell may have said
/// something before. `false` when `reader` ends without them.
async fn says(reader: &mut (impl AsyncRead + Unpin), words: &[u8]) -> std::io::Result<bool> {
    let mut last = std::collections::VecDeque::with_capacity(words.len() + 1);
    let mut byte = [0u8; 1];
    while reader.read(&mut byte).await? > 0 {
        last.push_back(byte[0]);
        if last.len() > words.len() {
            last.pop_front();
        }
        if last.iter().eq(words) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The last `limit` bytes `reader` gives before it ends.
async fn read_tail(mut reader: impl AsyncRead + Unpin, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut kept = std::collections::VecDeque::with_capacity(limit.min(8192));
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok(kept.into());
        }
        kept.extend(&buffer[..read]);
        let over = kept.len().saturating_sub(limit);
        kept.drain(..over);
    }
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
