#!/usr/bin/env python3
# Probe, never a PR: the bind matrix from inside a real box (Box Core, `[agent] loopback_ports`), so the
# agent profile is Box's own, not a stand-in. The agent is portprobe in `phases` mode: its own server on
# 127.0.0.1:P, then one bind matrix and loopback dials per phase. Box's side of the lockdown runs here,
# bind-only: phase 1 as the build is, phase 2 with way 4's holds, phase 3 with the wildcard step too.
#
# Usage: python3 -I realbox.py STRANDS_BOX PORTPROBE OUT_DIR
# Prints labels, never this machine's addresses.
import os, re, socket, subprocess, sys, time

STRANDS_BOX, PORTPROBE, OUT = (os.path.abspath(a) for a in sys.argv[1:4])
PROJECT, STATE = os.path.join(OUT, "project"), os.path.join(OUT, "state")
os.makedirs(PROJECT, exist_ok=True)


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
            scope = f"%{socket.if_nametoindex(m.group(2)[1:])}" if m.group(2) else ""
            found.append((iface, socket.AF_INET6, m.group(1) + scope))
    return found


def sockaddr(fam, addr, port):
    return socket.getaddrinfo(addr, port, fam, socket.SOCK_STREAM, 0, socket.AI_NUMERICHOST)[0][4]


ADDRS = addresses()
LABELS = {}
for iface, fam, addr in ADDRS:
    base = f"<{iface} {'IPv4' if fam == socket.AF_INET else 'IPv6'}>"
    n = sum(1 for v in LABELS.values() if v.startswith(base[:-1]))
    LABELS[addr] = base if n == 0 else f"{base[:-1]} #{n + 1}>"
LATE = [a for a in (next((a for i, f, a in reversed(ADDRS) if i != "en0" and f == socket.AF_INET), None),
                    next((a for i, f, a in reversed(ADDRS) if i != "en0" and f == socket.AF_INET6), None)) if a]
HELD = [(f, a) for i, f, a in ADDRS if a not in LATE]

while True:
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    P = s.getsockname()[1]
    s.close()
    try:
        for fam, addr in [(socket.AF_INET6, "::1"), (socket.AF_INET, "0.0.0.0"), (socket.AF_INET6, "::")] + \
                [(f, a) for _, f, a in ADDRS]:
            t = socket.socket(fam)
            t.bind(sockaddr(fam, addr, P))
            t.close()
        break
    except OSError:
        continue

targets = [f"{LABELS[a]}={a}" for f, a in HELD] + [f"late {LABELS[a]}={a}" for a in LATE]
targets += ["0.0.0.0=0.0.0.0", "[::] dual=::,dual", "[::] v6only=::", "127.0.0.1=127.0.0.1", "[::1]=::1"]
command = [PORTPROBE, "phases", str(P), PROJECT, "3", *targets]
with open(os.path.join(OUT, "box.toml"), "w") as f:
    f.write(f'name = "lockdown-facts"\nbox_dir = "{STATE}"\npolicy = "policy.dw"\n\n[agent]\n'
            f"command = [{', '.join(repr(c).replace(chr(39), chr(34)) for c in command)}]\n"
            f'workspace = "{PROJECT}"\nloopback_ports = [{P}]\nenv = {{ PATH = "/usr/bin:/bin" }}\n\n'
            f'[agent.filesystem]\nread = ["{os.path.dirname(PORTPROBE)}"]\nwrite = ["{PROJECT}"]\n')
with open(os.path.join(OUT, "policy.dw"), "w") as f:
    f.write('@id("dev_null")\npermit (principal, action in [Box::Action::"fs:read", Box::Action::"fs:write"], '
            'resource)\nwhen { context.input.path == "/dev/null" };\n')

log = open(os.path.join(OUT, "box.log"), "w")
box = subprocess.Popen([STRANDS_BOX, "run", "--config", os.path.join(OUT, "box.toml")], cwd=OUT, stdin=subprocess.DEVNULL,
                       stdout=log, stderr=subprocess.STDOUT)


def wait_for(name, seconds=60):
    deadline = time.time() + seconds
    while time.time() < deadline:
        if os.path.exists(os.path.join(PROJECT, name)):
            return True
        if box.poll() is not None:
            return False
        time.sleep(0.1)
    return False


held = []
ok = wait_for("ready", 120)
for phase in (1, 2, 3):
    if not ok:
        break
    if phase == 2:
        for fam, addr in HELD:
            h = socket.socket(fam)
            h.bind(sockaddr(fam, addr, P))
            held.append(h)
    if phase == 3:
        w4 = socket.socket()
        w4.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        w4.bind(("0.0.0.0", P))
        w6 = socket.socket(socket.AF_INET6)
        w6.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        w6.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        w6.bind(("::", P))
        held += [w4, w6]
    open(os.path.join(PROJECT, f"go-{phase}"), "w").close()
    ok = wait_for(f"ack-{phase}")
try:
    box.wait(timeout=60)
except subprocess.TimeoutExpired:
    box.terminate()
    box.wait()
for h in held:
    h.close()


def scrub(text):
    for addr, label in sorted(LABELS.items(), key=lambda kv: -len(kv[0])):
        text = text.replace(addr, label)
    return text.replace(str(P), "P")


phases = os.path.join(PROJECT, "phases.txt")
print(f"# A real box: strands-box run, [agent] loopback_ports = [P]; held {len(HELD)}, late "
      f"{', '.join(LABELS[a] for a in LATE) or 'none'}; box exit {box.returncode}")
print("# phase 1: as the build is; phase 2: way 4's holds; phase 3: holds and the wildcard step")
print(scrub(open(phases).read()) if os.path.exists(phases) else "no phases.txt; box.log:\n" +
      scrub(open(os.path.join(OUT, "box.log")).read())[-3000:])
