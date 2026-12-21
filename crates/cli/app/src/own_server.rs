//! The agent's own server: `box run` gives it a loopback port, and `box __own-server` starts it,
//! then its client, as one unit inside the agent's sandbox.
//!
//! | Part | Where it runs |
//! |---|---|
//! | [`give_the_agent_its_own_server`] | `box run`: picks the port and wraps the agent's command |
//! | [`launch`] | the agent's sandbox, as the agent's command: the server, then the client |

use std::ffi::{OsStr, OsString};
use std::io::{BufRead as _, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, ExitCode, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use nix::libc;
use strands_box_cli_profile::own_server::OwnServer;
use strands_box_cli_profile::profile::Process;

use crate::error::Error;
use crate::files::io_error;

/// The hidden `box` verb that starts the agent's own server and then its client.
pub const VERB: &str = "__own-server";

/// How long the server has to name its URL.
const READY_LIMIT: Duration = Duration::from_secs(60);

/// How long the server has to stop once its client is gone, and again after `SIGTERM`.
const STOP_LIMIT: Duration = Duration::from_secs(3);

/// How often the launcher of a direct command looks for the box that started it.
const BOX_CHECK: Duration = Duration::from_secs(1);

/// The longest first line the server may print; a longer one names no URL.
const READY_LINE_LIMIT: u64 = 4096;

/// The password's length in random bytes, as OpenCode makes its own.
const PASSWORD_BYTES: usize = 32;

/// The exit code when the server named another address, or none.
const NOT_READY: u8 = 3;

/// The exit code when the server exited while its client ran.
const SERVER_GONE: u8 = 4;

/// The ports that `box run` gives an agent's own server: below the ports that macOS and Linux give
/// outgoing connections by default, so that on macOS no connection takes the port before Box Core
/// holds it.
const OWN_PORTS: std::ops::RangeInclusive<u16> = 20000..=32767;

// --- box run: the port and the wrapped command ---

/// Give the agent its own server for one run: a loopback port that no program holds now, or the
/// run's `port` when the run already has one, which Box Core grants the agent alone, and the
/// agent's command wrapped in `box __own-server`.
pub(crate) fn give_the_agent_its_own_server(
    agent: &mut Process,
    own: &OwnServer,
    executable: &Path,
    port: Option<u16>,
) -> Result<(), Error> {
    let executable = executable
        .to_str()
        .ok_or_else(|| Error::NotUtf8 {
            path: executable.to_path_buf(),
        })?
        .to_string();
    let port = match port {
        Some(port) => port,
        None => free_loopback_port()?,
    };
    let mut command = vec![
        executable,
        VERB.to_string(),
        "--port".into(),
        port.to_string(),
        "--port-flag".into(),
        own.port_flag.clone(),
        "--ready-key".into(),
        own.ready_key.clone(),
        "--client-flag".into(),
        own.client_flag.clone(),
        "--password-variable".into(),
        own.password_variable.clone(),
        // Box Core adds the run's arguments after this command, so only the launcher sees them.
        "--direct-commands".into(),
        own.direct_commands
            .iter()
            .map(|words| words.join(" "))
            .collect::<Vec<_>>()
            .join(","),
        "--server-arguments".into(),
        own.arguments.len().to_string(),
    ];
    command.extend(own.arguments.iter().cloned());
    command.append(&mut agent.command);
    agent.command = command;
    agent.loopback_ports = vec![port];
    Ok(())
}

/// A port of [`OWN_PORTS`] that no socket uses now on any address of this host: on macOS Box Core
/// holds the port on every address beyond the loopback, and refuses the start when another socket
/// uses it there.
fn free_loopback_port() -> Result<u16, Error> {
    use std::hash::{BuildHasher as _, Hasher as _};
    let picked = |source| io_error("pick a port on", Path::new("127.0.0.1"), source);
    let span = u64::from(OWN_PORTS.end() - OWN_PORTS.start()) + 1;
    for _ in 0..100 {
        let draw = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let port = OWN_PORTS.start() + u16::try_from(draw % span).expect("within the span");
        if unused_on_every_address(port).map_err(picked)? {
            return Ok(port);
        }
    }
    Err(picked(std::io::Error::from(std::io::ErrorKind::AddrInUse)))
}

/// Whether a TCP bind of `0.0.0.0:<port>`, then of `[::]:<port>`, works with no reuse option; each
/// conflicts with every socket of its family on the port at any address, a connection that another
/// program opened from the port included, so the two together cover every socket.
fn unused_on_every_address(port: u16) -> std::io::Result<bool> {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::os::fd::{FromRawFd as _, OwnedFd};
    for address in [
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)),
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
    ] {
        let family = if address.is_ipv4() {
            libc::AF_INET
        } else {
            libc::AF_INET6
        };
        // SAFETY: a new descriptor, owned at once and closed when this iteration ends.
        let descriptor = unsafe { libc::socket(family, libc::SOCK_STREAM, 0) };
        if descriptor < 0 {
            let error = std::io::Error::last_os_error();
            // No IPv6 on this host: no program can bind the port there either.
            if address.is_ipv6() && error.raw_os_error() == Some(libc::EAFNOSUPPORT) {
                continue;
            }
            return Err(error);
        }
        // SAFETY: `descriptor` is new and has no other owner.
        let socket = unsafe { OwnedFd::from_raw_fd(descriptor) };
        // SAFETY: `socket` is open for the call. A child must not keep the port bound.
        if unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: each address is written in full before `bind` reads `length` bytes of it, and the
        // socket is open for the call.
        let bound = unsafe {
            if address.is_ipv4() {
                let mut raw: libc::sockaddr_in = std::mem::zeroed();
                raw.sin_family = libc::AF_INET as libc::sa_family_t;
                raw.sin_port = port.to_be();
                libc::bind(
                    socket.as_raw_fd(),
                    (&raw const raw).cast(),
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            } else {
                let mut raw: libc::sockaddr_in6 = std::mem::zeroed();
                raw.sin6_family = libc::AF_INET6 as libc::sa_family_t;
                raw.sin6_port = port.to_be();
                libc::bind(
                    socket.as_raw_fd(),
                    (&raw const raw).cast(),
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            }
        };
        if bound != 0 {
            let error = std::io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EADDRINUSE) => return Ok(false),
                Some(libc::EADDRNOTAVAIL) if address.is_ipv6() => {}
                _ => return Err(error),
            }
        }
    }
    Ok(true)
}

// --- in the agent's sandbox: the server, then the client ---

/// Run the agent's own server, then its client, from the arguments after `box __own-server`, and
/// exit as the client exits.
///
/// The client starts only after the server's first line names `127.0.0.1:<port>`. When the client
/// exits, the server's standard input closes, which ends it. When the server exits first, the
/// client ends at once, before it calls the port again.
pub fn launch(arguments: Vec<OsString>) -> ExitCode {
    let request = match Request::parse(arguments) {
        Ok(request) => request,
        Err(reason) => {
            eprintln!("box: {VERB}: {reason}");
            return ExitCode::from(2);
        }
    };
    match request.run() {
        Ok(code) => code,
        Err(reason) => {
            eprintln!("box: {reason}");
            ExitCode::from(1)
        }
    }
}

/// What `box run` asked `box __own-server` to start.
#[derive(Debug, PartialEq)]
struct Request {
    port: u16,
    port_flag: OsString,
    ready_key: String,
    client_flag: OsString,
    password_variable: OsString,
    /// The agent's commands that call no server, each as its words.
    direct_commands: Vec<Vec<OsString>>,
    server_arguments: Vec<OsString>,
    /// The agent's command: its program, which is also the server's, and its arguments.
    client: Vec<OsString>,
}

impl Request {
    /// The request in `arguments`, in the one order that [`give_the_agent_its_own_server`] writes.
    fn parse(arguments: Vec<OsString>) -> Result<Self, String> {
        let mut arguments = arguments.into_iter();
        let mut value = |name: &str| -> Result<OsString, String> {
            match (arguments.next(), arguments.next()) {
                (Some(flag), Some(value)) if flag == OsStr::new(name) => Ok(value),
                _ => Err(format!("expected `{name} <value>`")),
            }
        };
        let number = |name: &str, text: OsString| -> Result<usize, String> {
            text.to_str()
                .and_then(|text| text.parse().ok())
                .ok_or_else(|| format!("`{name}` takes a number"))
        };
        let port = number("--port", value("--port")?)?;
        let port_flag = value("--port-flag")?;
        let ready_key = value("--ready-key")?
            .into_string()
            .map_err(|_| "`--ready-key` is text".to_string())?;
        let client_flag = value("--client-flag")?;
        let password_variable = value("--password-variable")?;
        let direct_commands = value("--direct-commands")?
            .into_string()
            .map_err(|_| "`--direct-commands` is text".to_string())?
            .split(',')
            .map(|command| command.split_whitespace().map(OsString::from).collect())
            .filter(|words: &Vec<OsString>| !words.is_empty())
            .collect();
        let count = number("--server-arguments", value("--server-arguments")?)?;
        let server_arguments: Vec<OsString> = arguments.by_ref().take(count).collect();
        let client: Vec<OsString> = arguments.collect();
        let port = u16::try_from(port)
            .ok()
            .filter(|port| *port != 0)
            .ok_or("`--port` is a port from 1 to 65535")?;
        if server_arguments.len() != count
            || client.first().is_none_or(|program| program.is_empty())
        {
            return Err("expected the server's arguments, then the agent's command".into());
        }
        Ok(Self {
            port,
            port_flag,
            ready_key,
            client_flag,
            password_variable,
            direct_commands,
            server_arguments,
            client,
        })
    }

    /// Whether the agent's arguments, after the flags before its command such as `--print-logs`,
    /// start with a direct command.
    fn runs_as_given(&self) -> bool {
        let arguments = &self.client[1..];
        let flags = arguments
            .iter()
            .take_while(|word| word.as_encoded_bytes().starts_with(b"-") && *word != "--")
            .count();
        self.direct_commands
            .iter()
            .any(|words| arguments[flags..].starts_with(words))
    }

    /// Start the server, wait for it to name its URL, start the client, and stay until it exits;
    /// a direct command runs with no server and no client flag.
    fn run(&self) -> Result<ExitCode, String> {
        if self.runs_as_given() {
            return self.run_as_given();
        }
        let password = password()?;
        let wake = Wake::new()?;
        let url = format!("http://127.0.0.1:{}", self.port);
        let program = &self.client[0];
        let mut server = Command::new(program)
            .args(&self.server_arguments)
            .arg(&self.port_flag)
            .arg(self.port.to_string())
            .env(&self.password_variable, &password)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("starting the agent's own server: {error}"))?;
        // The lease: the server stops when this closes.
        let lease = server.stdin.take();
        let output = server.stdout.take().expect("the server's output is piped");
        let first_line = watch_the_output(output, wake.writer()?);

        let ready = match wait_for_the_first_line(&mut server, &first_line, &wake) {
            Waited::Line(line) => names(&line, &self.ready_key, &url),
            Waited::Nothing => false,
            Waited::Stopped(signal) => {
                drop(lease);
                stop(&mut server, &wake);
                return Ok(signal_exit(signal));
            }
        };
        if !ready {
            eprintln!(
                "box: the agent's own server did not name {url} first, so box started no client"
            );
            drop(lease);
            stop(&mut server, &wake);
            return Ok(ExitCode::from(NOT_READY));
        }

        let mut client = match Command::new(program)
            .arg(&self.client_flag)
            .arg(&url)
            .args(&self.client[1..])
            .env(&self.password_variable, &password)
            .spawn()
        {
            Ok(client) => client,
            Err(error) => {
                drop(lease);
                stop(&mut server, &wake);
                return Err(format!("starting the agent: {error}"));
            }
        };
        drop(password);
        let mut stopping = None;
        loop {
            if let Some(signal) = wake.stop_signal() {
                for child in [&server, &client] {
                    send(child, signal);
                }
                stopping = Some(signal);
            }
            // The server first: a client left without its server would call the port again.
            if !matches!(server.try_wait(), Ok(None)) {
                let _ = client.kill();
                let _ = client.wait();
                if let Some(signal) = stopping {
                    return Ok(signal_exit(signal));
                }
                eprintln!("box: the agent's own server exited, so box ended the agent");
                return Ok(ExitCode::from(SERVER_GONE));
            }
            match client.try_wait() {
                Ok(None) => wake.wait(None),
                Ok(Some(status)) => {
                    drop(lease);
                    stop(&mut server, &wake);
                    return Ok(exit_code(status));
                }
                Err(error) => {
                    let _ = client.kill();
                    drop(lease);
                    stop(&mut server, &wake);
                    return Err(format!("waiting for the agent: {error}"));
                }
            }
        }
    }

    /// Run a direct command as this process's child, pass it each stop signal, and end it once the
    /// box that started this process is gone; exit as the command exits.
    fn run_as_given(&self) -> Result<ExitCode, String> {
        let wake = Wake::new()?;
        // The box: on macOS, a box that is killed ends none of its agent's processes, so a direct
        // command that serves, such as `opencode serve`, would stay and listen.
        let the_box = std::os::unix::process::parent_id();
        let mut agent = Command::new(&self.client[0])
            .args(&self.client[1..])
            .spawn()
            .map_err(|error| format!("starting the agent: {error}"))?;
        loop {
            if let Some(signal) = wake.stop_signal() {
                send(&agent, signal);
            }
            match agent.try_wait() {
                Ok(None) => {}
                Ok(Some(status)) => return Ok(exit_code(status)),
                Err(error) => {
                    let _ = agent.kill();
                    return Err(format!("waiting for the agent: {error}"));
                }
            }
            if std::os::unix::process::parent_id() != the_box {
                send(&agent, libc::SIGTERM);
                stop(&mut agent, &wake);
                return Ok(signal_exit(libc::SIGTERM));
            }
            wake.wait(Some(BOX_CHECK));
        }
    }
}

/// A run's password, 32 random bytes in URL-safe base64, which never leaves this process tree.
fn password() -> Result<String, String> {
    let mut bytes = [0_u8; PASSWORD_BYTES];
    // getentropy(2), not /dev/urandom: this runs in the agent's sandbox, and the macOS agent
    // profile grants no read of /dev/urandom.
    // SAFETY: a writable buffer of PASSWORD_BYTES bytes, within getentropy's 256-byte limit.
    if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
        let error = std::io::Error::last_os_error();
        return Err(format!("drawing the server's password: {error}"));
    }
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// The self-pipe that wakes the launcher: a byte on each `SIGCHLD`, stop signal, and event of the
/// server's output, so it acts on a child's exit at once rather than on a timer.
struct Wake {
    reader: std::io::PipeReader,
    writer: std::io::PipeWriter,
    /// The last `SIGTERM` or `SIGHUP`, which the launcher passes to each child.
    stop: Arc<AtomicUsize>,
}

impl Wake {
    fn new() -> Result<Self, String> {
        let failed = |error: std::io::Error| format!("watching the agent's processes: {error}");
        let (reader, writer) = std::io::pipe().map_err(failed)?;
        // SAFETY: an open pipe end that this process holds.
        let flags = unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_GETFL) };
        if flags == -1
            || unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) }
                == -1
        {
            return Err(failed(std::io::Error::last_os_error()));
        }
        let stop = Arc::new(AtomicUsize::new(0));
        // `SIGINT` and `SIGQUIT` from the terminal reach the whole group: the agent answers them,
        // and the launcher stays to end the server after it. Each signal's end of the pipe is
        // non-blocking, so a full pipe never blocks a handler.
        for signal in [
            libc::SIGCHLD,
            libc::SIGTERM,
            libc::SIGHUP,
            libc::SIGINT,
            libc::SIGQUIT,
        ] {
            let end = writer.try_clone().map_err(failed)?;
            signal_hook::low_level::pipe::register(signal, end).map_err(failed)?;
        }
        for signal in [libc::SIGTERM, libc::SIGHUP] {
            signal_hook::flag::register_usize(signal, Arc::clone(&stop), signal as usize)
                .map_err(failed)?;
        }
        Ok(Self {
            reader,
            writer,
            stop,
        })
    }

    /// Another end of the pipe, for the thread that reads the server's output.
    fn writer(&self) -> Result<std::io::PipeWriter, String> {
        self.writer
            .try_clone()
            .map_err(|error| format!("watching the agent's own server: {error}"))
    }

    /// The stop signal that arrived since the last call, if one did.
    fn stop_signal(&self) -> Option<libc::c_int> {
        match self.stop.swap(0, Ordering::SeqCst) {
            0 => None,
            signal => libc::c_int::try_from(signal).ok(),
        }
    }

    /// Wait for the next byte, or until `limit` passes, then drain the pipe.
    fn wait(&self, limit: Option<Duration>) {
        let mut ready = libc::pollfd {
            fd: self.reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout = limit.map_or(-1, |limit| {
            i32::try_from(limit.as_millis().max(1)).unwrap_or(i32::MAX)
        });
        // SAFETY: one pollfd for a descriptor this process holds open. An interrupted or timed-out
        // poll returns early, and the caller looks at every child again.
        unsafe { libc::poll(&mut ready, 1, timeout) };
        let mut sink = [0_u8; 64];
        while matches!((&self.reader).read(&mut sink), Ok(read) if read > 0) {}
    }
}

/// What the wait for the server's first line ended with.
enum Waited {
    Line(String),
    /// The server exited, closed its output, or took longer than [`READY_LIMIT`].
    Nothing,
    Stopped(libc::c_int),
}

/// Read the server's standard output on a thread of its own: the first line goes to the channel,
/// then the rest is read and dropped, so the server never blocks on a full pipe.
fn watch_the_output(output: ChildStdout, wake: std::io::PipeWriter) -> mpsc::Receiver<String> {
    let (first, line) = mpsc::channel();
    std::thread::spawn(move || {
        let mut output = std::io::BufReader::new(output);
        let mut read = Vec::new();
        if (&mut output)
            .take(READY_LINE_LIMIT)
            .read_until(b'\n', &mut read)
            .is_ok()
            && read.ends_with(b"\n")
            && let Ok(text) = String::from_utf8(read)
        {
            let _ = first.send(text.trim_end().to_string());
        }
        // No line, or a line that is no URL: the launcher stops waiting for one now.
        drop(first);
        let _ = (&wake).write(&[1]);
        let _ = std::io::copy(&mut output, &mut std::io::sink());
        // The output ended, often because the server exited.
        let _ = (&wake).write(&[1]);
    });
    line
}

/// Wait for the server's first line, until the server exits, a stop signal arrives, or
/// [`READY_LIMIT`] passes.
fn wait_for_the_first_line(
    server: &mut Child,
    first_line: &mpsc::Receiver<String>,
    wake: &Wake,
) -> Waited {
    let deadline = Instant::now() + READY_LIMIT;
    loop {
        match first_line.try_recv() {
            Ok(line) => return Waited::Line(line),
            Err(mpsc::TryRecvError::Disconnected) => return Waited::Nothing,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if let Some(signal) = wake.stop_signal() {
            send(server, signal);
            return Waited::Stopped(signal);
        }
        if !matches!(server.try_wait(), Ok(None)) {
            return Waited::Nothing;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Waited::Nothing;
        }
        wake.wait(Some(left));
    }
}

/// Whether `line` is a JSON object whose `key` is `url`, or `url` and a path.
fn names(line: &str, key: &str, url: &str) -> bool {
    let named = serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|value| value.get(key)?.as_str().map(str::to_string));
    named.is_some_and(|named| {
        named == url
            || named
                .strip_prefix(url)
                .is_some_and(|path| path.starts_with('/'))
    })
}

/// End `child`, which was told to stop: it has [`STOP_LIMIT`] to stop on its own, then as long
/// again after `SIGTERM`, then `SIGKILL`.
fn stop(child: &mut Child, wake: &Wake) {
    for signal in [None, Some(libc::SIGTERM)] {
        if let Some(signal) = signal {
            send(child, signal);
        }
        let until = Instant::now() + STOP_LIMIT;
        loop {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            wake.wait(Some(left));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Send `signal` to `child`, which this process has not reaped, so its ID names no other process.
fn send(child: &Child, signal: libc::c_int) {
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: `kill` takes any pid and signal; this pid is an unreaped child of this process.
        unsafe { libc::kill(pid, signal) };
    }
}

/// The exit code that reports `status`: its own code, or 128 and the signal that ended it.
fn exit_code(status: ExitStatus) -> ExitCode {
    match (status.code(), status.signal()) {
        (Some(code), _) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        (None, Some(signal)) => signal_exit(signal),
        (None, None) => ExitCode::from(1),
    }
}

/// The exit code of a run that `signal` stopped: 128 and the signal.
fn signal_exit(signal: libc::c_int) -> ExitCode {
    ExitCode::from(u8::try_from(128 + signal).unwrap_or(1))
}

#[cfg(test)]
mod tests;
