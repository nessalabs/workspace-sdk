use super::*;
use crate::ports::MAX_SOCKET_PATH;
use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncBufReadExt, BufReader};

/// The wrapper, run as sshd runs it: leading its own session, under a
/// parent whose name starts like sshd's.
#[cfg(target_os = "linux")]
fn bound(command: &str, shell: &str) -> std::process::Output {
    let place = tempfile::tempdir().unwrap();
    let sshd = place.path().join("sshd-fixture");
    let shell = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", &format!("command -v {shell}")])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    std::os::unix::fs::symlink(shell.trim(), &sshd).unwrap();
    // `exit` keeps the shell from replacing itself with setsid, so it stays
    // the wrapper's parent; setsid does not fork outside job control.
    std::process::Command::new(&sshd)
        .args([
            "-c",
            r#"setsid sh -c "$1" workspace-sdk "$2" "$3" input; exit $?"#,
            "sshd-fixture",
            SESSION_BOUND,
            command,
            WATCH,
        ])
        .output()
        .unwrap()
}

/// A command asked to end has the grace to itself: what it starts to save
/// its work is left alone.
#[test]
#[cfg(target_os = "linux")]
fn a_command_may_save_its_work_when_asked_to_end() {
    let place = tempfile::tempdir().unwrap();
    let sshd = place.path().join("sshd-fixture");
    std::os::unix::fs::symlink("/bin/bash", &sshd).unwrap();
    let saved = place.path().join("saved");
    let command = format!(
        "trap 'sh -c \"sleep 1; echo saved > {}\"; exit 0' TERM; echo on; while :; do sleep 0.1; done",
        saved.display()
    );
    let mut child = std::process::Command::new(&sshd)
        .args([
            "-c",
            r#"setsid sh -c "$1" workspace-sdk "$2" "$3" lease; exit $?"#,
            "sshd-fixture",
            SESSION_BOUND,
            &command,
            WATCH_LEASE,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = vec![0; STARTED.len() + 3];
    std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut said).unwrap();
    drop(child.stdin.take());
    child.wait().unwrap();
    for _ in 0..50 {
        if std::fs::read_to_string(&saved).is_ok_and(|said| !said.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        std::fs::read_to_string(saved).unwrap_or_default(),
        "saved\n"
    );
}

/// Under a lease the command is announced, reads nothing, and ends with it,
/// in every shell the machine may have.
#[test]
#[cfg(target_os = "linux")]
fn a_leased_command_is_announced_and_ends_with_its_lease() {
    for shell in ["bash", "dash", "sh"] {
        if std::process::Command::new(shell)
            .args(["-c", "true"])
            .status()
            .is_err()
        {
            continue;
        }
        let place = tempfile::tempdir().unwrap();
        let sshd = place.path().join("sshd-fixture");
        std::os::unix::fs::symlink(format!("/bin/{shell}"), &sshd).unwrap();
        let mut child = std::process::Command::new(&sshd)
            .args([
                "-c",
                r#"setsid "$0" -c "$1" workspace-sdk "$2" "$3" lease; exit $?"#,
                shell,
                SESSION_BOUND,
                "cat; echo ran; sleep 60",
                WATCH_LEASE,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = vec![0; STARTED.len() + 4];
        std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut said).unwrap();
        assert_eq!(said, [STARTED, b"ran\n"].concat(), "{shell}");
        let ending = std::time::Instant::now();
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(ending.elapsed() < Duration::from_secs(4), "{shell}");
    }
}

#[test]
// The wrapper reads Linux's `/proc`.
#[cfg(target_os = "linux")]
fn a_script_with_its_own_quotes_reaches_sh_whole() {
    // The machine's sshd hands the command to the account's login shell.
    for shell in ["bash", "sh"] {
        let said = bound("echo 'a  b'; echo \"$(echo c)\"; exit 3", shell);
        assert_eq!(
            String::from_utf8_lossy(&said.stdout),
            "a  b\nc\n",
            "{shell}"
        );
        assert_eq!(said.status.code(), Some(3), "{shell}");
        // A command that looks like an option is still a command.
        assert_eq!(bound("-x", shell).status.code(), Some(127), "{shell}");
    }
}

#[test]
// The wrapper reads Linux's `/proc`.
#[cfg(target_os = "linux")]
fn what_a_command_leaves_in_its_session_ends_with_it() {
    let started = std::time::Instant::now();
    let said = bound(
        "trap '' TERM; sleep 4701 & timeout 4702 sleep 4702 & \
         (trap '' TERM; sleep 4703) & echo started",
        "sh",
    );
    assert_eq!(String::from_utf8_lossy(&said.stdout), "started\n");
    assert_eq!(said.status.code(), Some(0));
    assert!(started.elapsed() < Duration::from_secs(10));
    for marker in ["4701", "4702", "4703"] {
        let mut left = running(marker);
        for _ in 0..50 {
            if !left {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            left = running(marker);
        }
        assert!(!left, "{marker} outlived its command");
    }
}

#[test]
// The wrapper reads Linux's `/proc`.
#[cfg(target_os = "linux")]
fn a_command_outside_an_sshd_session_is_refused() {
    let script = format!(
        "exec sh -c {} workspace-sdk {} {}",
        quote(SESSION_BOUND),
        quote("echo ran"),
        quote(WATCH)
    );
    let said = std::process::Command::new("sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert_eq!(said.status.code(), Some(255));
    assert!(said.stdout.is_empty());
    assert!(String::from_utf8_lossy(&said.stderr).contains("does not lead its session"));
    // Leading its session under anything but sshd: its connection is gone.
    let said = std::process::Command::new("setsid")
        .args([
            "-w",
            "sh",
            "-c",
            SESSION_BOUND,
            "workspace-sdk",
            "echo ran",
            WATCH,
        ])
        .output()
        .unwrap();
    assert_eq!(said.status.code(), Some(255));
    assert!(said.stdout.is_empty());
    assert!(String::from_utf8_lossy(&said.stderr).contains("already ended"));
}

#[test]
fn a_forward_takes_only_a_short_plain_absolute_path() {
    assert!(SocketForward::new("/tmp/a.sock").is_ok());
    for bad in [
        "relative.sock".to_owned(),
        "/tmp/a:b.sock".into(),
        "/tmp/a\nb.sock".into(),
        format!("/{}", "x".repeat(MAX_SOCKET_PATH)),
    ] {
        assert!(SocketForward::new(bad.clone()).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn a_long_output_keeps_its_end() {
    let bytes: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
    let tail = read_tail(&bytes[..], 1000).await.unwrap();
    assert_eq!(tail, bytes[9000..]);
    assert_eq!(read_tail(&b"short"[..], 1000).await.unwrap(), b"short");
}

/// A real OpenSSH server for the machine, reached directly or through a
/// local tunnel, and a route that authorizes each connection's key on it. It needs `/usr/sbin/sshd`, `python3` and an account named
/// `user` with a usable (not locked) password field, so the tests using it
/// run only when asked: `cargo test --features boat connection -- --ignored`, on Linux.
struct Machine {
    place: tempfile::TempDir,
    _sshd: tokio::process::Child,
    port: u16,
    host_key: String,
    tunnel: bool,
}
impl Machine {
    async fn start(allow_forwarding: bool) -> Self {
        Self::with(allow_forwarding, "").await
    }
    /// With `more` lines in sshd's configuration.
    async fn with(allow_forwarding: bool, more: &str) -> Self {
        let place = tempfile::tempdir().unwrap();
        // sshd reads the authorized keys as `user`.
        std::fs::set_permissions(place.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = |name: &str| place.path().join(name);
        let made = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(path("host"))
            .status()
            .unwrap();
        assert!(made.success());
        let host_key = std::fs::read_to_string(path("host.pub")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(path("authorized"), "").unwrap();
        std::fs::write(
            path("sshd_config"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\n\
                 StrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
                 UsePAM no\nPidFile none\nAllowStreamLocalForwarding {}\n\
                 Subsystem sftp /usr/lib/openssh/sftp-server\n\
                 LogLevel VERBOSE\n{more}",
                path("host").display(),
                path("authorized").display(),
                if allow_forwarding { "yes" } else { "no" },
            ),
        )
        .unwrap();
        let mut sshd = tokio::process::Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(path("sshd_config"))
            .stderr(std::fs::File::create(path("log")).unwrap())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            assert!(sshd.try_wait().unwrap().is_none(), "sshd did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self {
            place,
            _sshd: sshd,
            port,
            host_key: host_key.trim().to_owned(),
            tunnel: false,
        }
    }
    /// How often somebody signed in.
    fn sign_ins(&self) -> usize {
        std::fs::read_to_string(self.place.path().join("log"))
            .unwrap()
            .matches("Accepted publickey")
            .count()
    }
    /// The same machine, reached through a local tunnel instead.
    fn tunnelled(mut self) -> Self {
        self.tunnel = true;
        self
    }
    async fn connect(&self, forward: Option<SocketForward>) -> Result<Arc<SshConnection>> {
        let authorized = self.place.path().join("authorized");
        let (port, host_key, tunnel) = (self.port, self.host_key.clone(), self.tunnel);
        SshConnection::connect(
            |directory| async move {
                let key = KeyPair::generate("test").await?;
                // Written in place, so a mode a test set is kept.
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&authorized)
                {
                    std::io::Write::write_all(&mut file, key.public().as_bytes())?;
                }
                let endpoint: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
                if !tunnel {
                    return Ok(Route {
                        user: "user".into(),
                        key,
                        dial: Dial::Direct { endpoint, host_key },
                        guard: None,
                    });
                }
                let socket = directory.join("tunnel.sock");
                let guard = carry_to(endpoint, &socket).await;
                Ok(Route {
                    user: "user".into(),
                    key,
                    dial: Dial::Tunnel {
                        socket,
                        host: "machine.test".into(),
                    },
                    guard: Some(guard),
                })
            },
            forward,
        )
        .await
    }
}

/// The tunnel to the machine's sshd at `endpoint`, served on `socket`.
/// With Agent37 built, it is Agent37's own tunnel, through a WebSocket edge
/// that stands in for Agent37's: each message it carries is one write to
/// sshd. Without it, a plain bridge.
#[cfg(feature = "agent37")]
async fn carry_to(endpoint: std::net::SocketAddr, socket: &Path) -> Box<dyn Send + Sync> {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::AsyncWriteExt;
    use tokio_tungstenite::tungstenite::Message;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let edge = listener.local_addr().unwrap();
    let serving = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let Ok(sshd) = tokio::net::TcpStream::connect(endpoint).await else {
                    return;
                };
                let (mut to_client, mut from_client) = ws.split();
                let (mut from_sshd, mut to_sshd) = sshd.into_split();
                let up = async {
                    while let Some(Ok(message)) = from_client.next().await {
                        if let Message::Binary(bytes) = message {
                            if to_sshd.write_all(&bytes).await.is_err() {
                                break;
                            }
                        }
                    }
                    let _ = to_sshd.shutdown().await;
                };
                let down = async {
                    let mut buffer = vec![0u8; 16 * 1024];
                    loop {
                        match tokio::io::AsyncReadExt::read(&mut from_sshd, &mut buffer).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => {
                                let message = Message::binary(buffer[..read].to_vec());
                                if to_client.send(message).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = to_client.close().await;
                };
                tokio::join!(up, down);
            });
        }
    });
    let config = crate::providers::agent37::Agent37Config::new(
        crate::providers::agent37::ApiKey::new("sk_live_fixture").unwrap(),
    )
    .with_tunnel(&format!("ws://{edge}/{{id}}/ssh"))
    .unwrap();
    let tunnel = crate::providers::agent37::Tunnel::serve(&config, "ab12cd34ef", socket).unwrap();
    Box::new((tunnel, AbortOnDrop(serving)))
}
#[cfg(not(feature = "agent37"))]
async fn carry_to(endpoint: std::net::SocketAddr, socket: &Path) -> Box<dyn Send + Sync> {
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    let task = tokio::spawn(async move {
        while let Ok((mut local, _)) = listener.accept().await {
            tokio::spawn(async move {
                if let Ok(mut remote) = tokio::net::TcpStream::connect(endpoint).await {
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                }
            });
        }
    });
    Box::new(AbortOnDrop(task))
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Whether a process whose command line holds `marker` runs on this host,
/// which is also the machine here.
fn running(marker: &str) -> bool {
    let listed = std::process::Command::new("ps")
        .args(["-eo", "args"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .any(|line| line.starts_with("sleep") && line.contains(marker))
}

/// Waits longer than the wrapper's five seconds before it kills.
async fn gone(marker: &str) -> bool {
    for _ in 0..80 {
        if !running(marker) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// Through a tunnel the host key is learnt by the master and held to by
/// every later connection, each of which dials the tunnel again.
#[tokio::test]
#[ignore = "needs a local sshd, python3 and an account named user"]
async fn a_tunnelled_connection_runs_forwards_and_pins_what_it_learnt() {
    let machine = Machine::start(true).await.tunnelled();
    let local = machine.place.path().join("local.sock");
    let _listening = tokio::net::UnixListener::bind(&local).unwrap();
    let connection = machine
        .connect(Some(SocketForward::new(&local).unwrap()))
        .await
        .unwrap();
    let ran = connection
        .run("echo through", None, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(
        (ran.end, ran.output.as_str()),
        (ProcessEnd::Exited(0), "through\n")
    );
    assert!(connection.forwarded_socket().is_some());
    let hosts = connection.dialer.directory.path().join("hosts");
    let learnt = std::fs::read_to_string(&hosts).unwrap();
    assert!(learnt.contains("ssh-ed25519"), "{learnt}");
    // Another key in its place: the next session must refuse the machine.
    let other = machine.place.path().join("other");
    assert!(std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&other)
        .status()
        .unwrap()
        .success());
    let forged = std::fs::read_to_string(other.with_extension("pub")).unwrap();
    let forged = forged
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ");
    std::fs::write(&hosts, format!("{HOST_ALIAS} {forged}\n")).unwrap();
    let mut refused = connection.stream("echo through", None).await.unwrap();
    assert_eq!(refused.process.wait().await.unwrap().end, ProcessEnd::Lost);
}

#[test]
fn a_tunnel_path_with_anything_a_shell_reads_is_refused() {
    assert!(plain_path(Path::new("/tmp/wsdk-ssh-AbC123/tunnel.sock")));
    for bad in [
        "relative.sock",
        "/tmp/a b.sock",
        "/tmp/a;b",
        "/tmp/$(x)",
        "/tmp/a'b",
    ] {
        assert!(!plain_path(Path::new(bad)), "{bad}");
    }
}

#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_connection_streams_runs_and_serves_files() {
    let machine = Machine::start(true).await;
    let connection = machine.connect(None).await.unwrap();
    let private = connection.dialer.directory.path().to_owned();
    assert_eq!(connection.forwarded_socket(), None);

    let ran = connection
        .run("echo 'it'\"'\"'s'; whoami", None, Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(
        (&ran.end, ran.output.as_str()),
        (&ProcessEnd::Exited(0), "it's\nuser\n")
    );
    let failed = connection
        .run(
            "echo partial; echo why >&2; exit 7",
            None,
            Duration::from_secs(10),
        )
        .await
        .unwrap();
    assert_eq!(
        (&failed.end, failed.output.as_str(), failed.stderr.as_str()),
        (&ProcessEnd::Exited(7), "partial\n", "why\n")
    );
    let input = tempfile::tempfile().unwrap();
    std::io::Write::write_all(&mut &input, b"from a file\n").unwrap();
    std::io::Seek::rewind(&mut &input).unwrap();
    let echoed = connection
        .run("cat", Some(input), Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(echoed.output, "from a file\n");

    let mut stream = connection
        .clone()
        .stream(
            "IFS= read -r t; echo \"first:$t\"; cat; exit 4",
            Some(b"SENTINEL_SECRET"),
        )
        .await
        .unwrap();
    stream.input.write_all(b"after\n").await.unwrap();
    drop(stream.input);
    let mut said = String::new();
    stream.output.read_to_string(&mut said).await.unwrap();
    assert_eq!(said, "first:SENTINEL_SECRET\nafter\n");
    assert_eq!(
        stream.process.wait().await.unwrap().end,
        ProcessEnd::Exited(4)
    );
    assert!(matches!(
        connection.clone().stream("true", Some(b"a\nb")).await,
        Err(Error::InvalidInput(_))
    ));

    // SSH_FXP_INIT, version 3, answered by SSH_FXP_VERSION.
    let mut files = connection.clone().files().await.unwrap();
    files
        .to_machine
        .write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3])
        .await
        .unwrap();
    let mut header = [0u8; 5];
    files.from_machine.read_exact(&mut header).await.unwrap();
    assert_eq!(header[4], 2);
    drop(files);

    drop(stream.process);
    drop(connection);
    assert!(!private.exists());
}

#[tokio::test]
#[ignore = "needs a local sshd, python3 and an account named user"]
async fn a_forwarded_socket_is_bound_when_connected_and_removed_after() {
    let machine = Machine::start(true).await;
    let local = machine.place.path().join("local.sock");
    let listening = tokio::net::UnixListener::bind(&local).unwrap();
    let echo = tokio::spawn(async move {
        loop {
            let (socket, _) = listening.accept().await.unwrap();
            tokio::spawn(async move {
                let (read, mut write) = socket.into_split();
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    write
                        .write_all(format!("local:{line}\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
        }
    });
    let connection = machine
        .connect(Some(SocketForward::new(&local).unwrap()))
        .await
        .unwrap();
    let remote = connection.forwarded_socket().unwrap().to_owned();
    // Used at once: it is bound before the connection is handed out.
    let relayed = connection
        .run(
            &format!(
                "python3 -c 'import socket,sys; s=socket.socket(socket.AF_UNIX); \
                 s.connect(sys.argv[1]); s.sendall(b\"ping\\n\"); \
                 print(s.makefile().readline(), end=\"\")' {remote}"
            ),
            None,
            Duration::from_secs(10),
        )
        .await
        .unwrap();
    assert_eq!(relayed.output, "local:ping\n");
    let directory = std::path::Path::new(&remote).parent().unwrap().to_owned();
    assert!(directory.exists());
    drop(connection);
    for _ in 0..50 {
        if !directory.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!directory.exists(), "the forward's directory outlived it");
    echo.abort();
}

#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_refused_key_or_forward_fails_with_what_ssh_said() {
    let machine = Machine::start(false).await;
    let local = machine.place.path().join("local.sock");
    let _listening = tokio::net::UnixListener::bind(&local).unwrap();
    let refused = machine
        .connect(Some(SocketForward::new(&local).unwrap()))
        .await;
    let Err(Error::Provider { message, .. }) = refused else {
        panic!("a refused forward connected");
    };
    assert!(message.contains("forward was refused"), "{message}");

    let authorized = machine.place.path().join("authorized");
    std::fs::set_permissions(&authorized, std::fs::Permissions::from_mode(0o000)).unwrap();
    let Err(Error::Provider { message, .. }) = machine.connect(None).await else {
        panic!("a refused key connected");
    };
    assert!(message.contains("Permission denied"), "{message}");
}

#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_dropped_or_timed_out_command_ends_on_the_machine() {
    let machine = Machine::start(true).await;
    let connection = machine.connect(None).await.unwrap();

    let stream = connection
        .clone()
        .stream("sleep 4301 & sleep 4302", None)
        .await
        .unwrap();
    for _ in 0..50 {
        if running("4302") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(running("4301") && running("4302"));
    drop(stream);
    assert!(
        gone("4301").await && gone("4302").await,
        "a dropped stream kept running"
    );

    let started = std::time::Instant::now();
    assert!(matches!(
        connection
            .run("sleep 4303", None, Duration::from_millis(500))
            .await,
        Err(Error::Timeout(_))
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(gone("4303").await, "a timed-out command kept running");

    // A command that ignores TERM, and one that left its process group,
    // still end with their dropped stream.
    let stream = connection
        .clone()
        .stream("trap '' TERM; timeout 4305 sleep 4305 & sleep 4306", None)
        .await
        .unwrap();
    for _ in 0..50 {
        if running("4306") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(stream);
    for _ in 0..100 {
        if !running("4305") && !running("4306") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !running("4305") && !running("4306"),
        "a dropped stream kept running"
    );
}

async fn started(marker: &str) -> bool {
    for _ in 0..50 {
        if running(marker) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// A command without input shares the master's sign-in; it reads nothing,
/// and what it started ends with it.
#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn commands_without_input_share_one_sign_in() {
    let machine = Machine::start(true).await;
    let connection = machine.connect(None).await.unwrap();
    let before = machine.sign_ins();
    for _ in 0..3 {
        let ran = connection
            .run(
                "cat; echo done; sleep 4311 >/dev/null 2>&1 &",
                None,
                Duration::from_secs(10),
            )
            .await
            .unwrap();
        assert_eq!(
            (ran.end, ran.output.as_str()),
            (ProcessEnd::Exited(0), "done\n")
        );
        assert!(!running("4311"), "a run left a process behind");
    }
    assert_eq!(machine.sign_ins(), before);

    // Past the shared sessions a command signs in on its own, and runs.
    let long = |n: usize| {
        let connection = connection.clone();
        async move {
            connection
                .run(&format!("sleep 1; echo {n}"), None, Duration::from_secs(20))
                .await
        }
    };
    let ran: Vec<_> = (0..SHARED_SESSIONS + 2)
        .map(long)
        .map(tokio::spawn)
        .collect();
    for (n, ran) in ran.into_iter().enumerate() {
        assert_eq!(ran.await.unwrap().unwrap().output, format!("{n}\n"));
    }
    assert_eq!(machine.sign_ins(), before + 2);
}

/// sshd tells a command nothing when a shared session ends, so the lease
/// does: with the caller gone, and with the whole connection gone.
#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_shared_command_ends_with_its_caller_and_with_the_connection() {
    let machine = Machine::start(true).await;
    let connection = machine.connect(None).await.unwrap();
    let before = machine.sign_ins();
    let run = |command: &'static str| {
        let connection = connection.clone();
        tokio::spawn(async move { connection.run(command, None, Duration::from_secs(60)).await })
    };
    let kept = run("sleep 4312; echo never");
    let dropped = run("trap '' TERM; timeout 4313 sleep 4313 & sleep 4314");
    assert!(started("4312").await && started("4313").await && started("4314").await);
    dropped.abort();
    for marker in ["4313", "4314"] {
        assert!(gone(marker).await, "a dropped run kept {marker} running");
    }
    assert!(running("4312"), "another command ended with it");

    let master = connection.master.lock().unwrap().as_ref().unwrap().id();
    std::process::Command::new("kill")
        .args(["-9", &master.unwrap().to_string()])
        .status()
        .unwrap();
    assert_eq!(kept.await.unwrap().unwrap().end, ProcessEnd::Lost);
    assert!(gone("4312").await, "it outlived its connection");
    assert_eq!(machine.sign_ins(), before);
}

/// A machine whose sshd takes few sessions, or none more, refuses some: those
/// commands run once, on a connection of their own, and none is lost.
#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_command_the_machine_has_no_session_for_runs_once_on_its_own() {
    let machine = Machine::with(true, "MaxSessions 3\n").await;
    let connection = machine.connect(None).await.unwrap();
    let _files = connection.clone().files().await.unwrap();
    let marks = tempfile::NamedTempFile::new().unwrap();
    std::fs::set_permissions(marks.path(), std::fs::Permissions::from_mode(0o666)).unwrap();
    let before = machine.sign_ins();
    let ran: Vec<_> = (0..SHARED_SESSIONS)
        .map(|n| {
            let connection = connection.clone();
            let marks = marks.path().display().to_string();
            tokio::spawn(async move {
                let command = format!("echo {n} >> {marks}; sleep 1; echo {n}");
                connection
                    .run(&command, None, Duration::from_secs(20))
                    .await
            })
        })
        .collect();
    for (n, ran) in ran.into_iter().enumerate() {
        assert_eq!(ran.await.unwrap().unwrap().output, format!("{n}\n"));
    }
    assert_eq!(machine.sign_ins(), before + SHARED_SESSIONS - 2);
    let marks = std::fs::read_to_string(marks.path()).unwrap();
    assert_eq!(marks.lines().count(), SHARED_SESSIONS, "{marks}");
}

/// With the master gone before the command said that it started, nobody
/// knows: it is answered as lost, and never run a second time.
#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_command_lost_before_it_started_is_not_run_again() {
    let slow = "ForceCommand sleep 1; eval \"$SSH_ORIGINAL_COMMAND\"\n";
    let machine = Machine::with(true, slow).await;
    let connection = machine.connect(None).await.unwrap();
    let before = machine.sign_ins();
    let master = connection.master.lock().unwrap().as_ref().unwrap().id();
    let run = connection.run("echo ran", None, Duration::from_secs(20));
    let cut = async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        std::process::Command::new("kill")
            .args(["-9", &master.unwrap().to_string()])
            .status()
            .unwrap();
    };
    let (ran, ()) = tokio::join!(run, cut);
    let ran = ran.unwrap();
    assert_eq!((ran.end, ran.output.as_str()), (ProcessEnd::Lost, ""));
    assert_eq!(machine.sign_ins(), before);
}

/// Where a login hides standard output, nobody could tell whether a shared
/// command started: none is shared, and each runs once.
#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_command_whose_start_cannot_be_seen_runs_once() {
    let hides = "ForceCommand exec > /dev/null; eval \"$SSH_ORIGINAL_COMMAND\"\n";
    let machine = Machine::with(true, hides).await;
    let connection = machine.connect(None).await.unwrap();
    let marks = tempfile::NamedTempFile::new().unwrap();
    std::fs::set_permissions(marks.path(), std::fs::Permissions::from_mode(0o666)).unwrap();
    let command = format!("echo effect >> {}; exit 255", marks.path().display());
    let ran = connection.run(&command, None, Duration::from_secs(10));
    assert_eq!(ran.await.unwrap().end, ProcessEnd::Lost);
    let marks = std::fs::read_to_string(marks.path()).unwrap();
    assert_eq!(marks, "effect\n");
}

/// A session is free again only once its command has ended on the machine,
/// so commands that timed out never crowd out the next ones.
#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn commands_after_timed_out_ones_run() {
    for more in ["MaxSessions 1\n", "MaxSessions 4\n", ""] {
        let machine = Machine::with(true, more).await;
        let connection = machine.connect(None).await.unwrap();
        for _ in 0..3 {
            let late: Vec<_> = (0..SHARED_SESSIONS)
                .map(|_| {
                    let connection = connection.clone();
                    tokio::spawn(async move {
                        let command = "(trap '' TERM; exec sleep 4315) & sleep 30";
                        connection
                            .run(command, None, Duration::from_millis(500))
                            .await
                    })
                })
                .collect();
            for late in late {
                assert!(matches!(late.await.unwrap(), Err(Error::Timeout(_))));
            }
            assert!(
                connection.shared.available_permits() < SHARED_SESSIONS,
                "a session still ending was counted as free"
            );
            let next = connection.run("echo next", None, Duration::from_secs(10));
            assert_eq!(next.await.unwrap().output, "next\n", "{more}");
        }
        for _ in 0..100 {
            if connection.shared.available_permits() == SHARED_SESSIONS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(connection.shared.available_permits(), SHARED_SESSIONS);
    }
}

#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn with_its_master_gone_a_connection_refuses_new_commands_and_files() {
    let machine = Machine::start(true).await;
    let connection = machine.connect(None).await.unwrap();
    let master = connection
        .master
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .id()
        .unwrap();
    std::process::Command::new("kill")
        .args(["-9", &master.to_string()])
        .status()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let Err(Error::Provider { message, .. }) = connection
        .run("echo still", None, Duration::from_secs(10))
        .await
    else {
        panic!("a command ran without its master");
    };
    assert!(message.contains("lost"), "{message}");
    assert!(connection.clone().files().await.is_err());
    // Through the control socket alone, a session fails rather than signing
    // in on its own.
    let mut alone = connection.session();
    alone.arg(connection.target()).arg("true");
    assert_eq!(alone.status().await.unwrap().code(), Some(255));
}

/// A file sent through `run`, such as a build, is compressed on the way;
/// a stream, whose bytes are small and live, is not.
#[tokio::test]
async fn only_a_run_with_input_is_compressed() {
    let directory = ConnectionDirectory::make_in(Path::new("/tmp")).unwrap();
    let key = KeyPair::generate("test").await.unwrap();
    let agent = Agent::serve(Signer::new(&key), &directory.path().join("agent")).unwrap();
    let connection = SshConnection {
        master: Mutex::new(Some(
            tokio::process::Command::new("sleep")
                .arg("30")
                .kill_on_drop(true)
                .spawn()
                .unwrap(),
        )),
        keeper: Mutex::new(None),
        dialer: Dialer {
            directory,
            user: "user".into(),
            dial: Dial::Direct {
                endpoint: "127.0.0.1:22".parse().unwrap(),
                host_key: String::new(),
            },
            learnt: std::sync::OnceLock::new(),
        },
        forwarded: None,
        shared: Arc::new(Semaphore::new(0)),
        _agent: agent,
        _guard: None,
    };
    let compressed = |on: bool| {
        let command = connection.session_bound_command("true", on).unwrap();
        let arguments: Vec<_> = command
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        arguments.windows(2).any(|w| w == ["-o", "Compression=yes"])
    };
    assert!(compressed(true));
    assert!(!compressed(false));
    // ssh signs in through the connection's agent alone, naming its key by
    // the public half: no private key file is ever handed to it.
    let arguments: Vec<_> = connection
        .session_bound_command("true", false)
        .unwrap()
        .as_std()
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let directory = connection.dialer.directory.path();
    let agent = format!("IdentityAgent={}", directory.join("agent").display());
    let public = directory.join("key.pub").display().to_string();
    assert!(arguments.windows(2).any(|w| w == ["-o", agent.as_str()]));
    assert!(arguments.windows(2).any(|w| w == ["-i", public.as_str()]));
    assert_eq!(arguments.iter().filter(|a| *a == "-i").count(), 1);
    assert!(!arguments
        .iter()
        .any(|a| a.starts_with("IdentityAgent=") && *a != agent));
}

/// Run by [`a_killed_process_leaves_no_key_and_its_directory_is_swept`] in
/// a process of its own: connect to the machine the environment names, say
/// where the connection's directory is, and wait to be killed.
#[tokio::test]
#[ignore = "a helper the kill test runs in its own process"]
async fn kill_helper() {
    let Ok(port) = std::env::var("WSDK_KILL_PORT") else {
        return;
    };
    let host_key = std::env::var("WSDK_KILL_HOST_KEY").unwrap();
    let authorized = std::env::var("WSDK_KILL_AUTHORIZED").unwrap();
    let connection = SshConnection::connect(
        |_| async move {
            let key = KeyPair::generate("killed").await?;
            std::fs::write(&authorized, key.public())?;
            Ok(Route {
                user: "user".into(),
                key,
                dial: Dial::Direct {
                    endpoint: ([127, 0, 0, 1], port.parse().unwrap()).into(),
                    host_key,
                },
                guard: None,
            })
        },
        None,
    )
    .await
    .unwrap();
    println!("directory {}", connection.dialer.directory.path().display());
    tokio::time::sleep(Duration::from_secs(600)).await;
}

/// The files of a connection's directory, and whether any holds a private
/// key.
fn holds_a_private_key(directory: &Path) -> bool {
    std::fs::read_dir(directory)
        .unwrap()
        .flatten()
        .any(|entry| {
            std::fs::read(entry.path())
                .is_ok_and(|bytes| bytes.windows(11).any(|w| w == b"PRIVATE KEY"))
        })
}

#[tokio::test]
#[ignore = "needs a local sshd and an account named user"]
async fn a_killed_process_leaves_no_key_and_its_directory_is_swept() {
    let machine = Machine::start(false).await;
    let mut helper = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "providers::openssh::connection::tests::kill_helper",
            "--ignored",
            "--nocapture",
        ])
        .env("WSDK_KILL_PORT", machine.port.to_string())
        .env("WSDK_KILL_HOST_KEY", &machine.host_key)
        .env(
            "WSDK_KILL_AUTHORIZED",
            machine.place.path().join("authorized"),
        )
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(helper.stdout.take().unwrap()).lines();
    let directory = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if let Some(path) = line.strip_prefix("directory ") {
                return PathBuf::from(path);
            }
        }
        panic!("the helper did not connect");
    })
    .await
    .unwrap();

    // Connected: the key is in memory only.
    assert!(directory.join("agent").exists());
    assert!(!directory.join("key").exists());
    assert!(!holds_a_private_key(&directory));

    // Killed outright: no destructor runs, and still no key is left.
    helper.start_kill().unwrap();
    helper.wait().await.unwrap();
    assert!(!holds_a_private_key(&directory));
    // Its master outlives it; end it, as the machine or network would.
    let _ = std::process::Command::new("pkill")
        .args(["-KILL", "-f"])
        .arg(directory.join("control"))
        .status();

    // The next process to connect sweeps what is left, once it is old
    // enough not to be one just being made.
    let then = std::time::SystemTime::now() - Duration::from_secs(600);
    std::fs::File::open(&directory)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(then))
        .unwrap();
    super::super::directories::sweep(Path::new("/tmp"), Duration::from_secs(60));
    assert!(!directory.exists());
}
