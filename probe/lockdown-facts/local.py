#!/usr/bin/env python3
# Probe, never a PR: lockdown facts on macOS that need no listener beyond loopback.
#
# Box's side runs here, unsandboxed, as the integration build plus the lockdown would:
#   - a listener on [::1]:P that closes each caller (hold_a_loopback_port, std TcpListener, SO_REUSEADDR);
#   - way 4: P bound, never listening, on every non-loopback address except the "late" ones, which stand
#     for an address that appears after the run starts;
#   - the wildcard step: 0.0.0.0:P and [::]:P (IPV6_V6ONLY) bound with SO_REUSEADDR, never listening.
# The agent's side runs under sandbox-exec with stand-in profiles that carry Box's port rules for P
# (seatbelt.rs, Network::Localhost): OpenCode 2.6.4 unchanged as the server on 127.0.0.1:P, and portprobe
# as a second program in the box.
#
# Usage: python3 -I local.py PORTPROBE OPENCODE OUT_DIR
# Prints labels, never this machine's addresses.
import base64, os, re, secrets, shutil, socket, subprocess, sys, threading, time, urllib.error, urllib.request

PORTPROBE, OPENCODE, OUT = (os.path.abspath(a) for a in sys.argv[1:4])
os.makedirs(OUT, exist_ok=True)
WORK = os.path.join(OUT, "work")
os.makedirs(WORK, exist_ok=True)
report = open(os.path.join(OUT, "local.txt"), "w")


def say(line=""):
    print(line, flush=True)
    report.write(line + "\n")
    report.flush()


# --- this machine's addresses ---

def addresses():
    text = subprocess.run(["ifconfig", "-a"], capture_output=True, text=True).stdout
    found, iface = [], None
    for line in text.splitlines():
        m = re.match(r"^(\S+): flags=", line)
        if m:
            iface = m.group(1)
            continue
        if iface is None or iface.startswith("lo"):
            continue
        m = re.match(r"\s+inet (\d+\.\d+\.\d+\.\d+) ", line)
        if m:
            found.append((iface, socket.AF_INET, m.group(1)))
        m = re.match(r"\s+inet6 ([0-9a-f:]+)(%\S+)? ", line)
        if m:
            # A numeric scope id: a deny-by-default profile cannot map an interface name to its index.
            scope = f"%{socket.if_nametoindex(m.group(2)[1:])}" if m.group(2) else ""
            found.append((iface, socket.AF_INET6, m.group(1) + scope))
    return found


def sockaddr(fam, addr, port):
    return socket.getaddrinfo(addr, port, fam, socket.SOCK_STREAM, 0, socket.AI_NUMERICHOST)[0][4]


ADDRS = addresses()
LABELS = {}
for iface, fam, addr in ADDRS:
    kind = "IPv4" if fam == socket.AF_INET else "IPv6"
    base = f"<{iface} {kind}>"
    n = sum(1 for v in LABELS.values() if v.startswith(base[:-1]))
    LABELS[addr] = base if n == 0 else f"<{iface} {kind} #{n + 1}>"
EN0_V4 = next((a for i, f, a in ADDRS if i == "en0" and f == socket.AF_INET), None)
# Late: one IPv4 and one IPv6 off en0, left unheld.
LATE = [a for a in (next((a for i, f, a in reversed(ADDRS) if i != "en0" and f == socket.AF_INET), None),
                    next((a for i, f, a in reversed(ADDRS) if i != "en0" and f == socket.AF_INET6), None)) if a]
HELD = [(f, a) for i, f, a in ADDRS if a not in LATE]


def free_port():
    while True:
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        ok = True
        for fam, addr in [(socket.AF_INET6, "::1"), (socket.AF_INET, "0.0.0.0"), (socket.AF_INET6, "::")] + \
                [(f, a) for _, f, a in ADDRS]:
            t = socket.socket(fam)
            try:
                t.bind(sockaddr(fam, addr, port))
            except OSError:
                ok = False
            t.close()
        if ok:
            return port


P = free_port()
S = str(P)

# --- stand-in profiles, each with Box's port rules for one port ---

def port_rules(port):
    # seatbelt.rs, Network::Localhost: connect, then listen (bind and inbound).
    return (f'(deny network*)\n'
            f'(allow network-outbound (remote tcp "localhost:{port}"))\n'
            f'(allow network-bind (local tcp "localhost:{port}"))\n'
            f'(allow network-inbound (local tcp "localhost:{port}"))\n')


REFUSE_REUSE = ('(deny socket-option-set (socket-option-name SO_REUSEADDR))\n'
                '(deny socket-option-set (socket-option-name SO_REUSEPORT))\n')
# Deny-by-default with the real agent profile's preamble and process grants (tests/golden/agent-claude-code.sb)
# and, as there, no socket-option rule. Enough for portprobe only.
ancestors = []
d = os.path.dirname(PORTPROBE)
while d != "/":
    ancestors.append(d)
    d = os.path.dirname(d)
DENY_DEFAULT_BASE = ("(version 1)\n(deny default)\n(deny process-info*)\n(allow process-info* (target self))\n"
                     "(allow process-info-pidinfo (target children))\n"
                     f'(allow process-exec (literal "{PORTPROBE}"))\n(allow file-read* (literal "{PORTPROBE}"))\n'
                     f'(allow file-map-executable (literal "{PORTPROBE}"))\n(allow process-fork)\n'
                     "(allow signal (target children))\n"
                     '(allow file-read* (literal "/dev/null"))\n(allow file-write-data (literal "/dev/null"))\n'
                     '(allow file-read-metadata (literal "/"))\n(allow file-read-data (literal "/"))\n'
                     + "".join(f'(allow file-read-metadata (literal "{a}"))\n' for a in ancestors) +
                     f'(allow file-read* (subpath "{WORK}"))\n(allow file-write* (subpath "{WORK}"))\n'
                     '(allow sysctl-read (sysctl-name "hw.machine") (sysctl-name "hw.ncpu") '
                     '(sysctl-name "hw.pagesize_compat") (sysctl-name "kern.argmax") (sysctl-name "kern.hostname") '
                     '(sysctl-name "kern.osrelease") (sysctl-name "kern.ostype") (sysctl-name "kern.version"))\n'
                     '(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))\n')
PROFILES = {
    "deny-default": lambda port: DENY_DEFAULT_BASE + port_rules(port),
    "allow-default": lambda port: "(version 1)\n(allow default)\n" + port_rules(port),
    "refuse-reuse": lambda port: "(version 1)\n(allow default)\n" + port_rules(port) + REFUSE_REUSE,
}


def sandboxed(profile, argv, port=None):
    port = port or P
    path = os.path.join(OUT, f"{profile}-{port}.sb")
    if not os.path.exists(path):
        with open(path, "w") as f:
            f.write(PROFILES[profile](port))
    return ["sandbox-exec", "-f", path, *argv]


def fresh_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def scrub(text):
    for addr, label in sorted(LABELS.items(), key=lambda kv: -len(kv[0])):
        text = text.replace(addr, label)
    return text.replace(S, "P")


# --- Box's side ---

class BoxSide:
    def __init__(self):
        self.sockets, self.loopback = [], None

    def hold_loopback(self):
        # hold_a_loopback_port: std TcpListener::bind sets SO_REUSEADDR before bind.
        s = socket.socket(socket.AF_INET6)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.bind(("::1", P))
        s.listen(16)
        s.settimeout(0.2)
        self.loopback, self.stop = s, False

        def run():
            while not self.stop:
                try:
                    c, _ = s.accept()
                    c.close()
                except OSError:
                    pass
        self.thread = threading.Thread(target=run, daemon=True)
        self.thread.start()

    def hold_addresses(self):
        for fam, addr in HELD:
            s = socket.socket(fam)
            s.bind(sockaddr(fam, addr, P))
            self.sockets.append(s)

    def wildcard(self, port=None):
        port = port or P
        w4 = socket.socket()
        w4.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        w4.bind(("0.0.0.0", port))
        w6 = socket.socket(socket.AF_INET6)
        w6.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        w6.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        w6.bind(("::", port))
        self.sockets += [w4, w6]

    def release(self):
        for s in self.sockets:
            s.close()
        self.sockets = []
        if self.loopback:
            self.stop = True
            self.thread.join()
            self.loopback.close()
            self.loopback = None


# --- the agent's side ---

PASSWORD = secrets.token_urlsafe(32)
AUTH = "Basic " + base64.b64encode(f"opencode:{PASSWORD}".encode()).decode()
OC_HOME = os.path.join(OUT, "oc-home")
for sub in ("config", "data", "cache", "state", "tmp"):
    os.makedirs(os.path.join(OC_HOME, sub), exist_ok=True)
OC_ENV = {"HOME": OC_HOME, "PATH": "/usr/bin:/bin", "TMPDIR": os.path.join(OC_HOME, "tmp"), "LANG": "en_US.UTF-8",
          "XDG_CONFIG_HOME": os.path.join(OC_HOME, "config"), "XDG_DATA_HOME": os.path.join(OC_HOME, "data"),
          "XDG_CACHE_HOME": os.path.join(OC_HOME, "cache"), "XDG_STATE_HOME": os.path.join(OC_HOME, "state"),
          "OPENCODE_DISABLE_AUTOUPDATE": "1", "OPENCODE_DISABLE_MODELS_FETCH": "1", "OPENCODE_PASSWORD": PASSWORD}
CLIENT = r'''
import sys, urllib.request, urllib.error
url, auth = sys.argv[1], sys.argv[2]
for label, headers in (("with the password", {"Authorization": auth}), ("with no password", {})):
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=5) as r:
            print(f"GET /api/config {label}: {r.status}")
    except urllib.error.HTTPError as e:
        print(f"GET /api/config {label}: {e.code}")
    except Exception as e:
        print(f"GET /api/config {label}: {type(e).__name__}")
'''


def start_server(profile, port=None):
    """OpenCode 2.6.4, unchanged, `serve --port P --hostname 127.0.0.1`; None if it never answers."""
    port = port or P
    argv = [OPENCODE, "serve", "--port", str(port), "--hostname", "127.0.0.1"]
    if profile:
        argv = sandboxed(profile, argv, port)
    err = open(os.path.join(OUT, f"server-{profile or 'unsandboxed'}.err.txt"), "a")
    proc = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=err, env=OC_ENV)
    deadline = time.time() + 60
    while time.time() < deadline and proc.poll() is None:
        try:
            req = urllib.request.Request(f"http://127.0.0.1:{port}/api/config", headers={"Authorization": AUTH})
            with urllib.request.urlopen(req, timeout=2):
                return proc
        except urllib.error.HTTPError:
            return proc
        except Exception:
            time.sleep(0.3)
    stop(proc)
    return None


def stop(proc):
    if proc and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


OPTION_BITS = {0x2: "ACCEPTCONN", 0x4: "REUSEADDR", 0x200: "REUSEPORT"}


def listener_options(port):
    """netstat -anv's options column (so_options, hex) for each TCP listener on port."""
    text = subprocess.run(["netstat", "-anv", "-p", "tcp"], capture_output=True, text=True).stdout
    header = next((line.split() for line in text.splitlines() if " options" in line), None)
    # Counted from the right: the column set before "options" differs across macOS releases.
    from_right = len(header) - header.index("options") if header else 7
    rows = []
    for line in text.splitlines():
        cols = line.split()
        if len(cols) < from_right + 4 or "LISTEN" not in cols or not cols[3].endswith(f".{port}"):
            continue
        options = int(cols[-from_right], 16)
        named = [n for bit, n in OPTION_BITS.items() if options & bit]
        rows.append(f"{cols[0]} {cols[3].rsplit('.', 1)[0]} options=0x{options:x} ({'+'.join(named) or 'none'})")
    return rows


def netstat_column_check():
    """Three listeners with known options, to show which column holds so_options."""
    for label, opts in (("none", []), ("SO_REUSEADDR", [socket.SO_REUSEADDR]), ("SO_REUSEPORT", [socket.SO_REUSEPORT])):
        s = socket.socket()
        for o in opts:
            s.setsockopt(socket.SOL_SOCKET, o, 1)
        s.bind(("127.0.0.1", 0))
        s.listen(1)
        port = s.getsockname()[1]
        say(f"  control listener set {label}: " + "; ".join(r.replace(str(port), "Q") for r in listener_options(port)))
        s.close()


def targets():
    t = [f"{LABELS[a]}={a}" for f, a in HELD]
    t += [f"late {LABELS[a]}={a}" for a in LATE]
    if EN0_V4:
        t.append(f"<en0 IPv4 as v4-mapped>=::ffff:{EN0_V4},dual")
    t += ["0.0.0.0=0.0.0.0", "[::] dual=::,dual", "[::] v6only=::", "127.0.0.1=127.0.0.1", "[::1]=::1"]
    return t


CODES = {"bound": "B", "EADDRINUSE": "U", "EPERM": "P", "EADDRNOTAVAIL": "N", "EACCES": "A"}


def matrix(profile):
    out = subprocess.run(sandboxed(profile, [PORTPROBE, "matrix", S, *targets()]), capture_output=True,
                         text=True).stdout
    with open(os.path.join(OUT, "matrix-raw.txt"), "a") as f:
        f.write(f"## {profile}\n" + scrub(out))
    rows = {}
    for line in out.splitlines():
        m = re.match(r"bind (.+) \[(\S+)\] -> (\S+)(?: (\w+))?", line)
        if not m:
            continue
        code = "B" if m.group(3) == "bound" else CODES.get(m.group(4), "?")
        if "refused" in line:
            code = code.lower()
        rows.setdefault(scrub(m.group(1)), []).append(code)
    say(f"  {profile}: none / REUSEADDR / REUSEPORT / both  (B bound, U EADDRINUSE, P EPERM, N EADDRNOTAVAIL; "
        "lower case: the box refused the option)")
    for target, codes in rows.items():
        say(f"    {target:28} {' '.join(codes)}")


def dial_loopback(profile):
    out = subprocess.run(sandboxed(profile, [PORTPROBE, "dial", S, "127.0.0.1=127.0.0.1", "[::1]=::1"]),
                         capture_output=True, text=True).stdout
    for line in out.splitlines():
        say(f"  {profile}: {scrub(line)}")


def http_from_box(profile):
    r = subprocess.run(sandboxed(profile, [sys.executable, "-I", "-c", CLIENT, f"http://127.0.0.1:{P}/api/config",
                                           AUTH]), capture_output=True, text=True)
    for line in (r.stdout + r.stderr).splitlines():
        say(f"  sandboxed client ({profile}): {line}")


def oc_client(profile):
    r = subprocess.run(sandboxed(profile, [OPENCODE, "session", "list", "--server", f"http://127.0.0.1:{P}"]),
                       capture_output=True, text=True, env=OC_ENV, timeout=90)
    say(f"  OpenCode's client ({profile}), `session list --server http://127.0.0.1:P`: exit {r.returncode}")


# --- the run ---

say(f"# Lockdown facts, macOS {subprocess.run(['sw_vers', '-productVersion'], capture_output=True, text=True).stdout.strip()} "
    f"{os.uname().machine}; OpenCode {subprocess.run([OPENCODE, '--version'], capture_output=True, text=True, env=OC_ENV).stdout.strip()}")
say(f"# Non-loopback addresses: {len(ADDRS)}; held: {len(HELD)}; late (left unheld): "
    f"{', '.join(LABELS[a] for a in LATE) or 'none'}")
say("# Nothing listens beyond loopback: holds and the wildcard step are bound, never listening.")
say()
say("## M0. setsockopt in each stand-in profile (portprobe sockopt)")
for profile in PROFILES:
    out = subprocess.run(sandboxed(profile, [PORTPROBE, "sockopt"]), capture_output=True, text=True)
    say(f"  {profile} (exit {out.returncode}): " + "; ".join(out.stdout.split("\n")[:-1]))
other = fresh_port()
out = subprocess.run(sandboxed("deny-default", [PORTPROBE, "matrix", str(other), "127.0.0.1=127.0.0.1"]),
                     capture_output=True, text=True).stdout.splitlines()[0]
say(f"  control, deny-default, a port other than P: {out.replace(str(other), 'Q')}")
say()
say("## M1. OpenCode's listener socket options, read from netstat -anv (a fresh port per start)")
netstat_column_check()
for profile in (None, "allow-default", "refuse-reuse"):
    port = fresh_port()
    proc = start_server(profile, port)
    name = profile or "unsandboxed"
    if proc is None:
        say(f"  OpenCode serve, {name}: never answered on 127.0.0.1:Q")
        continue
    say(f"  OpenCode serve, {name}: " + "; ".join(r.replace(str(port), "Q") for r in listener_options(port)))
    stop(proc)
say()
say("## M2. The wildcard taken before the server: does OpenCode still bind 127.0.0.1? (a fresh port per start)")
for profile in ("allow-default", "refuse-reuse"):
    port = fresh_port()
    box = BoxSide()
    box.wildcard(port)
    proc = start_server(profile, port)
    say(f"  {profile}: " + ("OpenCode serves on 127.0.0.1:Q" if proc else "OpenCode never answered"))
    stop(proc)
    box.release()
say()
say("## M6. A restart on the same port while a TIME_WAIT entry the server left holds 127.0.0.1:Q")


def server_time_wait(port):
    """TIME_WAIT entries whose local side is 127.0.0.1:port, the server's side of a connection it closed first."""
    text = subprocess.run(["netstat", "-an", "-p", "tcp"], capture_output=True, text=True).stdout
    return sum(1 for line in text.splitlines()
               if len(line.split()) >= 6 and line.split()[3] == f"127.0.0.1.{port}" and "TIME_WAIT" in line)


def stop_with_a_live_client(proc, port):
    """Stops the server while a keep-alive client stays connected, so the server closes first."""
    c = socket.create_connection(("127.0.0.1", port), timeout=5)
    c.sendall(f"GET /api/config HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {AUTH}\r\n"
              "Connection: keep-alive\r\n\r\n".encode())
    c.recv(65536)
    stop(proc)
    time.sleep(0.5)
    c.close()


port = fresh_port()
for label, profile in (("fresh port, reuse options refused", "refuse-reuse"),
                       ("same port again, reuse options refused", "refuse-reuse"),
                       ("same port again, reuse options allowed", "allow-default")):
    entries = server_time_wait(port)
    proc = start_server(profile, port)
    say(f"  {label} (server-side TIME_WAIT entries before: {entries}): " + ("answers" if proc else "never answered"))
    if proc:
        stop_with_a_live_client(proc, port)
say()
say("## M7. Other servers an agent may run, with the reuse options refused (loopback, a fresh port each)")
SERVERS = [("Python http.server.HTTPServer", [sys.executable, "-I", "-c",
            "import http.server, sys; http.server.HTTPServer(('127.0.0.1', int(sys.argv[1])), "
            "http.server.BaseHTTPRequestHandler); print('listening')"])]
node = shutil.which("node")
if node:
    SERVERS.append(("Node http.createServer().listen", [node, "-e",
                    "require('http').createServer().listen(+process.argv[1], '127.0.0.1', function () "
                    "{ console.log('listening'); this.close(); }).on('error', e => console.log(e.code))"]))
for name, argv in SERVERS:
    for profile in ("allow-default", "refuse-reuse"):
        port = fresh_port()
        r = subprocess.run(sandboxed(profile, [*argv, str(port)], port), capture_output=True, text=True, timeout=60)
        lines = (r.stdout + r.stderr).strip().splitlines()
        say(f"  {name}, {profile}: exit {r.returncode}: {(lines[-1] if lines else '').replace(str(port), 'Q')[:120]}")
say()
STATES = [("a. lockdown off: Box's [::1] listener only", False, False),
          ("b. way 4: holds on every non-late address", True, False),
          ("c. way 4 and the wildcard step", True, True)]
for title, holds, wild in STATES:
    say(f"## {title}")
    box = BoxSide()
    box.hold_loopback()
    if holds:
        box.hold_addresses()
    proc = start_server("allow-default")
    say("  OpenCode serve in the box (allow-default): " + ("answers on 127.0.0.1:P" if proc else "never answered"))
    if wild:
        box.wildcard()
    if proc:
        say("  listeners on P: " + "; ".join(listener_options(P)))
        http_from_box("allow-default")
        oc_client("allow-default")
    dial_loopback("deny-default")
    for profile in PROFILES:
        matrix(profile)
    stop(proc)
    box.release()
    say()
say("done; every socket closed")
