#!/usr/bin/env python3
# Probe, never a PR: the lockdown cases that need a listener beyond loopback. CI runners only: it refuses
# to run unless GITHUB_ACTIONS=true, and it adds and removes interface addresses with sudo.
#
#   L1  a second program in the box listens where it can bind P; a caller on the runner dials the runner's
#       own addresses (no second machine reaches a hosted runner, so the caller is local; the kernel's
#       lookup of the listening socket is the same as for a packet from the network).
#   L2  an address appears before Box holds P (Box holds it) and after (the "late" address), on en0, IPv4
#       and IPv6.
#
# States, each with OpenCode 2.6.4 unchanged as the server on 127.0.0.1:P and Box's listener on [::1]:P:
#   a. lockdown off; b. way 4's holds; c. holds and the wildcard step.
# The box side is the allow-default stand-in with Box's port rules (seatbelt.rs, Network::Localhost); the
# real agent profile allows SO_REUSEADDR and SO_REUSEPORT as this stand-in does (local.py M0, realbox.py).
#
# Usage: python3 -I lan.py PORTPROBE OPENCODE OUT_DIR
import base64, os, re, secrets, socket, subprocess, sys, threading, time, urllib.error, urllib.request

if os.environ.get("GITHUB_ACTIONS") != "true":
    sys.exit("lan.py listens beyond loopback and changes interface addresses: CI runners only")
PORTPROBE, OPENCODE, OUT = (os.path.abspath(a) for a in sys.argv[1:4])
os.makedirs(OUT, exist_ok=True)
report = open(os.path.join(OUT, "lan.txt"), "w")
EARLY_V4, EARLY_V6 = "10.254.0.1", "fd00:254::1"
LATE_V4, LATE_V6 = "10.254.0.2", "fd00:254::2"


def say(line=""):
    print(line, flush=True)
    report.write(line + "\n")
    report.flush()


def sh(*argv):
    return subprocess.run(argv, capture_output=True, text=True)


def add_alias(addr):
    if ":" in addr:
        r = sh("sudo", "ifconfig", "en0", "inet6", addr, "prefixlen", "128", "alias")
    else:
        r = sh("sudo", "ifconfig", "en0", "alias", addr, "255.255.255.255")
    time.sleep(2)  # IPv6 duplicate address detection
    return r.returncode == 0


def remove_alias(addr):
    if ":" in addr:
        sh("sudo", "ifconfig", "en0", "inet6", addr, "-alias")
    else:
        sh("sudo", "ifconfig", "en0", "-alias", addr)


def addresses():
    found, iface = [], None
    for line in sh("ifconfig", "-a").stdout.splitlines():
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
        if m and "tentative" not in line:
            scope = f"%{socket.if_nametoindex(m.group(2)[1:])}" if m.group(2) else ""
            found.append((iface, socket.AF_INET6, m.group(1) + scope))
    return found


def sockaddr(fam, addr, port):
    return socket.getaddrinfo(addr, port, fam, socket.SOCK_STREAM, 0, socket.AI_NUMERICHOST)[0][4]


def label(addr):
    return {EARLY_V4: "<early v4>", EARLY_V6: "<early v6>", LATE_V4: "<late v4>", LATE_V6: "<late v6>"}.get(
        addr, LABELS.get(addr, addr))


def free_port(addrs):
    while True:
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        try:
            for fam, addr in [(socket.AF_INET6, "::1"), (socket.AF_INET, "0.0.0.0"), (socket.AF_INET6, "::")] + \
                    [(f, a) for _, f, a in addrs]:
                t = socket.socket(fam)
                t.bind(sockaddr(fam, addr, port))
                t.close()
            return port
        except OSError:
            continue


PASSWORD = secrets.token_urlsafe(32)
AUTH = "Basic " + base64.b64encode(f"opencode:{PASSWORD}".encode()).decode()
HOME = os.path.join(OUT, "oc-home")
for sub in ("config", "data", "cache", "state", "tmp"):
    os.makedirs(os.path.join(HOME, sub), exist_ok=True)
OC_ENV = {"HOME": HOME, "PATH": "/usr/bin:/bin", "TMPDIR": os.path.join(HOME, "tmp"), "LANG": "en_US.UTF-8",
          "XDG_CONFIG_HOME": os.path.join(HOME, "config"), "XDG_DATA_HOME": os.path.join(HOME, "data"),
          "XDG_CACHE_HOME": os.path.join(HOME, "cache"), "XDG_STATE_HOME": os.path.join(HOME, "state"),
          "OPENCODE_DISABLE_AUTOUPDATE": "1", "OPENCODE_DISABLE_MODELS_FETCH": "1", "OPENCODE_PASSWORD": PASSWORD}


class Run:
    """One state: Box's side here, the server and the second program in the stand-in box."""

    def __init__(self, port, holds, wildcard):
        self.port, self.sockets = port, []
        self.profile = os.path.join(OUT, f"allow-default-{port}.sb")
        with open(self.profile, "w") as f:
            f.write("(version 1)\n(allow default)\n(deny network*)\n"
                    f'(allow network-outbound (remote tcp "localhost:{port}"))\n'
                    f'(allow network-bind (local tcp "localhost:{port}"))\n'
                    f'(allow network-inbound (local tcp "localhost:{port}"))\n')
        # hold_a_loopback_port: std TcpListener::bind sets SO_REUSEADDR.
        lo = socket.socket(socket.AF_INET6)
        lo.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        lo.bind(("::1", port))
        lo.listen(16)
        lo.settimeout(0.2)
        self.lo, self.stop = lo, False
        self.thread = threading.Thread(target=self.close_callers, daemon=True)
        self.thread.start()
        for fam, addr in holds:
            h = socket.socket(fam)
            h.bind(sockaddr(fam, addr, port))
            self.sockets.append(h)
        self.server = subprocess.Popen(["sandbox-exec", "-f", self.profile, OPENCODE, "serve", "--port", str(port),
                                        "--hostname", "127.0.0.1"], stdout=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL, env=OC_ENV)
        self.serving = self.wait_for_server()
        if wildcard:
            w4 = socket.socket()
            w4.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            w4.bind(("0.0.0.0", port))
            w6 = socket.socket(socket.AF_INET6)
            w6.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
            w6.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            w6.bind(("::", port))
            self.sockets += [w4, w6]

    def close_callers(self):
        while not self.stop:
            try:
                c, _ = self.lo.accept()
                c.close()
            except OSError:
                pass

    def wait_for_server(self):
        deadline = time.time() + 60
        while time.time() < deadline and self.server.poll() is None:
            try:
                req = urllib.request.Request(f"http://127.0.0.1:{self.port}/api/config",
                                             headers={"Authorization": AUTH})
                with urllib.request.urlopen(req, timeout=2):
                    return True
            except urllib.error.HTTPError:
                return True
            except Exception:
                time.sleep(0.3)
        return False

    def attacker(self, targets, dials):
        """The second program listens where it can; this side dials each address and says who answered."""
        done = os.path.join(OUT, f"done-{self.port}-{time.time_ns()}")
        env = dict(os.environ, GITHUB_ACTIONS="true")
        proc = subprocess.Popen(["sandbox-exec", "-f", self.profile, PORTPROBE, "listen", str(self.port), done,
                                 *targets], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)
        lines = []
        for line in proc.stdout:
            lines.append(line.rstrip())
            if line.startswith("listeners ready"):
                break
        for line in lines:
            say(f"  box program: {scrub(line)}")
        for fam, addr in dials:
            say(f"  caller dials {label(addr)}:P -> {self.dial(fam, addr)}")
        open(done, "w").close()
        proc.wait(timeout=30)

    def dial(self, fam, addr):
        c = socket.socket(fam)
        c.settimeout(3)
        try:
            c.connect(sockaddr(fam, addr, self.port))
        except socket.timeout:
            return "no answer in 3 s"
        except OSError as e:
            return f"errno={e.errno} ({e.strerror})"
        try:
            c.sendall(b"GET /api/config HTTP/1.0\r\n\r\n")
            data = c.recv(64).decode(errors="replace").splitlines()
            return f"answered: {data[0] if data else '(closed, no data)'}"
        except OSError as e:
            return f"connected, then errno={e.errno}"
        finally:
            c.close()

    def close(self):
        if self.server.poll() is None:
            self.server.terminate()
            self.server.wait(timeout=10)
        for s in self.sockets:
            s.close()
        self.stop = True
        self.thread.join()
        self.lo.close()


def scrub(text):
    for addr in sorted(LABELS, key=len, reverse=True):
        text = text.replace(addr, LABELS[addr])
    return text


# --- the run ---

say(f"# Lockdown LAN cases, macOS {sh('sw_vers', '-productVersion').stdout.strip()} {os.uname().machine}; "
    f"OpenCode {subprocess.run([OPENCODE, '--version'], capture_output=True, text=True, env=OC_ENV).stdout.strip()}")
early_ok = add_alias(EARLY_V4) and add_alias(EARLY_V6)
say(f"# L2: early addresses added to en0 before Box holds: {early_ok}")
ADDRS = addresses()
LABELS = {}
for iface, fam, addr in ADDRS:
    base = f"<{iface} {'IPv4' if fam == socket.AF_INET else 'IPv6'}>"
    n = sum(1 for v in LABELS.values() if v.startswith(base[:-1]))
    LABELS[addr] = base if n == 0 else f"{base[:-1]} #{n + 1}>"
for a in (EARLY_V4, EARLY_V6, LATE_V4, LATE_V6):
    LABELS[a] = label(a)
EN0_V4 = next((a for i, f, a in ADDRS if i == "en0" and f == socket.AF_INET and a != EARLY_V4), None)
EN0_V6 = next((a for i, f, a in ADDRS if i == "en0" and f == socket.AF_INET6 and a != EARLY_V6), None)
HOLDS = [(f, a) for _, f, a in ADDRS]
say(f"# Non-loopback addresses Box holds in states b and c: {len(HOLDS)}")
P = free_port(ADDRS)
LABELS[str(P)] = "P"
say()

# IPV6_V6ONLY, so the IPv6 wildcard does not collide with the IPv4 one in the same program.
wild_targets = ["0.0.0.0=0.0.0.0", "[::] v6only=::"]
dials = [(socket.AF_INET, a) for a in (EN0_V4, EARLY_V4) if a] + [(socket.AF_INET6, a) for a in (EN0_V6, EARLY_V6) if a]

say("## L1 a. lockdown off: the second program listens on the wildcard")
run = Run(P, [], False)
say(f"  OpenCode serves on 127.0.0.1:P: {run.serving}")
run.attacker(wild_targets, dials + [(socket.AF_INET, "127.0.0.1")])
run.close()
say()

P = free_port(ADDRS)
LABELS[str(P)] = "P"
say("## L1 b. way 4: Box holds every address; a late address appears after the holds")
run = Run(P, HOLDS, False)
late_ok = add_alias(LATE_V4) and add_alias(LATE_V6)
say(f"  OpenCode serves on 127.0.0.1:P: {run.serving}; late addresses added: {late_ok}")
late_dials = [(socket.AF_INET, LATE_V4), (socket.AF_INET6, LATE_V6)]
run.attacker(wild_targets, dials + late_dials + [(socket.AF_INET, "127.0.0.1")])
run.close()
remove_alias(LATE_V4)
remove_alias(LATE_V6)
say()

P = free_port(ADDRS)
LABELS[str(P)] = "P"
say("## L1 c. way 4 and the wildcard step; a late address appears after both")
run = Run(P, HOLDS, True)
late_ok = add_alias(LATE_V4) and add_alias(LATE_V6)
say(f"  OpenCode serves on 127.0.0.1:P: {run.serving}; late addresses added: {late_ok}")
named = [f"{label(a)}={a}" for _, a in late_dials] + [f"{label(a)}={a}" for _, a in dials]
run.attacker(wild_targets + named, dials + late_dials + [(socket.AF_INET, "127.0.0.1")])
run.close()
remove_alias(LATE_V4)
remove_alias(LATE_V6)
for a in (EARLY_V4, EARLY_V6):
    remove_alias(a)
say()
say("done; aliases removed, every socket closed")
