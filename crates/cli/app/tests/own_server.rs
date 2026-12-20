//! `box __own-server`, as Box Core runs it for an agent whose pack has `[own-server]`: the server,
//! then the client, as one unit. One fake program plays both, as OpenCode's one program does.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// The agent's program: `fake serve <mode> --port <port>` is its server, and
/// `fake --server <url> <mode>` is its client. Each writes its pid, password, and arguments.
const FAKE: &str = r#"#!/bin/bash
dir=$FAKE_DIR
if [ "$1" = serve ]; then
  mode=$2 port=$4
  echo "$$" > "$dir/server.pid"
  printf '%s' "$FAKE_PASSWORD" > "$dir/server.password"
  printf '%s\n' "$*" > "$dir/server.args"
  case $mode in
    good) printf '{"url":"http://127.0.0.1:%s"}\n' "$port" ;;
    wrong) printf '{"url":"http://127.0.0.1:1"}\n' ;;
    silent) exec 1>&- ;;
    dies) printf '{"url":"http://127.0.0.1:%s"}\n' "$port"; sleep 0.3; : > "$dir/server.exiting"; exit 0 ;;
  esac
  cat > /dev/null
  : > "$dir/server.lease-closed"
  exit 0
fi
url=$2 mode=$3
echo "$$" > "$dir/client.pid"
printf '%s' "$FAKE_PASSWORD" > "$dir/client.password"
printf '%s\n' "$*" > "$dir/client.args"
case $mode in
  exit7) exit 7 ;;
  # A server of its own, as `opencode serve` is: it reads no input and stops only on a signal.
  forever) exec sleep 3600 ;;
  reconnect)
    # OpenCode's client calls its server again 1 s after the server dies, with the password.
    while [ ! -e "$dir/server.exiting" ]; do sleep 0.01; done
    sleep 0.2
    while :; do
      ( exec 3<>"/dev/tcp/127.0.0.1/${url##*:}" && printf 'PASSWORD %s\n' "$FAKE_PASSWORD" >&3 ) 2>/dev/null
      sleep 0.05
    done ;;
esac
"#;

struct Agent {
    dir: tempfile::TempDir,
    port: u16,
}

impl Agent {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("a scratch folder");
        let fake = dir.path().join("fake");
        std::fs::write(&fake, FAKE).expect("the fake program");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("its mode");
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .and_then(|free| free.local_addr())
            .expect("a free port")
            .port();
        Self { dir, port }
    }

    /// `box __own-server` for this agent, its server in `server` mode and its client in `client`
    /// mode, with a password already in its environment that the launcher must replace.
    fn launcher(&self, server: &str, client: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_box"));
        command
            .arg("__own-server")
            .args(["--port", &self.port.to_string()])
            .args(["--port-flag", "--port"])
            .args(["--ready-key", "url"])
            .args(["--client-flag", "--server"])
            .args(["--password-variable", "FAKE_PASSWORD"])
            .args(["--direct-commands", "direct,debug paths"])
            .args(["--server-arguments", "2", "serve", server])
            .arg(self.dir.path().join("fake"))
            .arg(client)
            .env("FAKE_DIR", self.dir.path())
            .env("FAKE_PASSWORD", "set-before-the-launcher-not-secret")
            .stdin(Stdio::null());
        command
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_else(|_| format!("<no {name}>"))
    }
}

fn run(command: &mut Command) -> (Output, Duration) {
    let started = Instant::now();
    let output = command.output().expect("box __own-server runs");
    (output, started.elapsed())
}

/// Whether the process `pid` still runs.
fn alive(pid: &str) -> bool {
    let pid: i32 = pid.trim().parse().expect("a pid");
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

/// Wait until `path` exists, for up to ten seconds.
fn wait_for(path: &Path) {
    let until = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < until, "{} never appeared", path.display());
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// **A server that names another port starts no client**, and its lease closes, so it ends.
#[test]
fn a_server_that_names_another_port_starts_no_client() {
    for mode in ["wrong", "silent"] {
        let agent = Agent::new();
        let (output, took) = run(&mut agent.launcher(mode, "exit7"));
        assert_eq!(output.status.code(), Some(3), "{mode}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("started no client"),
            "{mode}: {output:?}"
        );
        assert!(
            !agent.path("client.pid").exists(),
            "{mode}: a client started"
        );
        assert!(
            agent.path("server.lease-closed").exists(),
            "{mode}: the server's lease stayed open"
        );
        assert!(took < Duration::from_secs(10), "{mode}: took {took:?}");
    }
}

/// **The client starts after its server names `127.0.0.1:<port>`, both get one new password by
/// their environment, and the client's exit closes the server's lease** and is the run's exit.
#[test]
fn the_client_exit_closes_the_lease_and_is_the_runs_exit() {
    let agent = Agent::new();
    let (output, took) = run(&mut agent.launcher("good", "exit7"));
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(took < Duration::from_secs(10), "took {took:?}");
    assert!(
        agent.path("server.lease-closed").exists(),
        "the server's lease stayed open"
    );
    let port = agent.port;
    assert_eq!(
        agent.read("server.args"),
        format!("serve good --port {port}\n")
    );
    assert_eq!(
        agent.read("client.args"),
        format!("--server http://127.0.0.1:{port} exit7\n")
    );
    let password = agent.read("server.password");
    assert_eq!(
        agent.read("client.password"),
        password,
        "one password for both"
    );
    assert!(
        password.len() == 43
            && password
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)),
        "32 random bytes in URL-safe base64: {password:?}"
    );
    assert_ne!(password, "set-before-the-launcher-not-secret");
}

/// **A direct command runs as given**: no server starts, the client gets no `--server` and no
/// password, and its exit is the run's exit.
#[test]
fn a_direct_command_runs_as_given_with_no_server() {
    let agent = Agent::new();
    let (output, took) = run(agent.launcher("good", "direct").args(["x", "exit7"]));
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(took < Duration::from_secs(10), "took {took:?}");
    assert!(!agent.path("server.pid").exists(), "a server started");
    assert_eq!(agent.read("client.args"), "direct x exit7\n");
    assert_eq!(
        agent.read("client.password"),
        "set-before-the-launcher-not-secret",
        "the launcher made a password"
    );
}

/// **A direct command ends once the box that started it is gone**, as `opencode serve` must: on
/// macOS a killed box ends none of its agent's processes, so a server of its own would stay.
#[test]
fn a_direct_command_ends_once_the_box_that_started_it_is_gone() {
    let agent = Agent::new();
    let mut launcher = agent.launcher("good", "direct");
    launcher.args(["x", "forever"]);
    // The box: a parent that starts the launcher, then is killed.
    let mut the_box = Command::new("/bin/sh");
    the_box
        .args(["-c", "\"$@\" & wait", "sh"])
        .arg(launcher.get_program())
        .args(launcher.get_args())
        .stdin(Stdio::null());
    for (name, value) in launcher.get_envs() {
        if let Some(value) = value {
            the_box.env(name, value);
        }
    }
    let mut the_box = the_box.spawn().expect("the box starts");
    wait_for(&agent.path("client.pid"));
    let command = agent.read("client.pid");
    the_box.kill().expect("the box is killed");
    the_box.wait().expect("the box is gone");
    let until = Instant::now() + Duration::from_secs(10);
    while alive(&command) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let stayed = alive(&command);
    if stayed {
        let _ = Command::new("kill").arg(command.trim()).status();
    }
    assert!(!stayed, "the direct command outlived its box");
}

/// **A stop signal to the launcher reaches its direct command**, and the run ends with it.
#[test]
fn a_stop_signal_to_the_launcher_reaches_its_direct_command() {
    let agent = Agent::new();
    let launcher = agent
        .launcher("good", "direct")
        .args(["x", "forever"])
        .spawn()
        .expect("box __own-server starts");
    wait_for(&agent.path("client.pid"));
    let command = agent.read("client.pid");
    let pid = nix::unistd::Pid::from_raw(i32::try_from(launcher.id()).expect("a pid"));
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).expect("a signal");
    let output = launcher.wait_with_output().expect("the launcher exits");
    assert!(!alive(&command), "the direct command outlived the signal");
    assert_eq!(output.status.code(), Some(128 + 15), "{output:?}");
}

/// **When the server exits first, the client ends at once**, so a program that takes the port
/// right after the server dies gets no call. OpenCode's client calls again 1 s after its server
/// dies, with the password; this fake calls 0.2 s after.
#[test]
fn a_server_that_exits_first_ends_its_client_before_it_calls_again() {
    let agent = Agent::new();
    let launcher: Child = agent
        .launcher("dies", "reconnect")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("box __own-server starts");
    wait_for(&agent.path("server.exiting"));
    let impostor = std::net::TcpListener::bind(("127.0.0.1", agent.port))
        .expect("the port is free once the server is gone");
    let exiting = Instant::now();
    impostor.set_nonblocking(true).expect("non-blocking");
    let mut calls = 0;
    while exiting.elapsed() < Duration::from_millis(1500) {
        if impostor.accept().is_ok() {
            calls += 1;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = launcher.wait_with_output().expect("box __own-server exits");
    assert_eq!(calls, 0, "the client called the port after its server died");
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("server exited"),
        "{output:?}"
    );
    assert!(
        !alive(&agent.read("client.pid")),
        "the client outlived its server"
    );
}

/// **A command that is not the one `box run` writes is refused**, and starts nothing.
#[test]
fn a_command_box_run_did_not_write_is_refused() {
    let agent = Agent::new();
    for arguments in [
        vec!["--port", "0"],
        vec!["--port", "50123", "--ready-key", "url"],
        vec![
            "--port",
            "50123",
            "--port-flag",
            "--port",
            "--ready-key",
            "url",
            "--client-flag",
            "--server",
            "--password-variable",
            "P",
            "--server-arguments",
            "3",
            "serve",
        ],
    ] {
        let (output, _) = run(Command::new(env!("CARGO_BIN_EXE_box"))
            .arg("__own-server")
            .args(&arguments)
            .env("FAKE_DIR", agent.dir.path()));
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
    }
    assert!(!agent.path("server.pid").exists());
}
