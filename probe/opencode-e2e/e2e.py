#!/usr/bin/env python3
"""The OpenCode end-to-end probe for an agent that is a client of its own server: a scratch box home, a scripted
model on the host, each journey in a real box, and the evidence of each journey in one folder.

usage: python3 -I e2e.py setup
       python3 -I e2e.py run OUTDIR [JOURNEY ...]
       python3 -I e2e.py cleanup
env:   E2E_ROOT          a scratch folder: the box home, the project, the helpers' logs
       E2E_BOX           the box program
       E2E_OPENCODE_DIR  the folder that holds the opencode program
       E2E_POLICY        the scoped policy starter, resources/policies/scoped/policy.dw
       E2E_EXTRA_PATH    more folders for PATH after OpenCode's (optional)

No step makes a real model call: the profiles carry no model provider pack, and OpenCode's model is the scripted
one on the host (fake_model.py), reached at host.box.internal.
"""
import errno
import glob
import http.client
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

MAC = sys.platform == "darwin"
HERE = os.path.dirname(os.path.realpath(__file__))
ROOT = os.environ.get("E2E_ROOT", "/nonexistent-e2e-root")
BOX = os.environ.get("E2E_BOX", "box")
OPENCODE_DIR = os.environ.get("E2E_OPENCODE_DIR", "")
POLICY = os.environ.get("E2E_POLICY", "")
EXTRA_PATH = [p for p in os.environ.get("E2E_EXTRA_PATH", "").split(":") if p]
OPENCODE_TREE = os.path.dirname(OPENCODE_DIR.rstrip("/"))  # node_modules: every OpenCode process runs from it
MODEL_PORT, DECOY_PORT = 18765, 18766
PROFILE, PROFILE_B = "oc-e2e", "oc-e2e-b"
PROFILE_MCP = "oc-e2e-mcp"
HOSTCFG = f"{ROOT}/hostcfg"  # the host's OpenCode configuration folder for the MCP journey
PING = os.environ.get("E2E_PING", "")
BOX_HOME = f"{ROOT}/boxhome"
PROJECT = f"{ROOT}/project"
OUTSIDE = f"{ROOT}/outside"
STATE = f"{ROOT}/state"
MODEL_LOG = f"{ROOT}/model.jsonl"
PIDS = f"{ROOT}/helpers.pids"
DECOY_TEXT = "E2E_HOST_SERVICE"
PATH = ":".join([OPENCODE_DIR] + EXTRA_PATH + [os.environ.get("PATH", "/usr/bin:/bin")])
NOT_READY, SERVER_GONE = 3, 4  # `box __own-server`: the server named no URL; the server exited first
# OpenCode 2.6.1's client calls its server again 1.0 s after the server dies, then each second, with the password.
# On Linux no other program shares the box's loopback, so the client's end within half that is what the journey
# can judge there.
CLIENT_GONE_LIMIT_MS = 500
# "standalone": the pack has no [own-server], so each OpenCode client starts its own server with
# `serve --stdio --port 0` inside the box's network namespace (Linux only).
STANDALONE = os.environ.get("E2E_MODE") == "standalone"
OPENCODE_CONFIG = {
    "$schema": "https://opencode.ai/config.json",
    "model": "e2e/scripted",
    "small_model": "e2e/scripted",
    "provider": {"e2e": {
        "npm": "@ai-sdk/openai-compatible",
        "name": "E2E scripted model",
        "options": {"baseURL": f"http://host.box.internal:{MODEL_PORT}/v1", "apiKey": "e2e-not-a-secret"},
        "models": {"scripted": {"name": "scripted", "tool_call": True, "limit": {"context": 200000, "output": 8192}}},
    }},
    "share": "disabled",
}

# --- setup: two identical profiles (two boxes at once use one each), a project, a decoy outside it ---

POLICY_RULES = f"""
// --- e2e only: the scripted model on the host ---
@id("e2e_model_connect")
permit (principal, action == Box::Action::"net:connect", resource)
when {{ context.input.host == "host.box.internal" && context.input.port == {MODEL_PORT} }};

@id("e2e_model_request")
permit (principal, action == Box::Action::"http:request", resource)
when {{ context.input.host == "host.box.internal" && context.input.port == {MODEL_PORT} }};
"""


def profile_text(name):
    return "\n".join([
        f"# e2e profile {name}: written by e2e.py setup",
        'packs = ["@box/opencode", "@box/git", "@box/rg"]', 'policies = ["policy.dw"]', "",
        "[project]", 'access = "write"', "",
        "[agent.env]", "OPENCODE_CONFIG_CONTENT = '" + json.dumps(OPENCODE_CONFIG) + "'",
    ]) + "\n"


def setup():
    for d in (BOX_HOME, PROJECT, OUTSIDE, STATE):
        os.makedirs(d, exist_ok=True)
    policy = open(POLICY).read().rstrip() + "\n" + POLICY_RULES
    for name in (PROFILE, PROFILE_B, PROFILE_MCP):
        folder = f"{BOX_HOME}/profiles/{name}"
        os.makedirs(folder, exist_ok=True)
        extra = "\n[options]\nopencode.import-mcp = true\n" if name == PROFILE_MCP else ""
        open(f"{folder}/profile.toml", "w").write(profile_text(name) + extra)
        open(f"{folder}/policy.dw", "w").write(policy)
    os.makedirs(HOSTCFG, exist_ok=True)
    json.dump({"$schema": "https://opencode.ai/config.json",
               # codemode off: OpenCode 2.6 offers an MCP server's tools through its code-mode tool unless a
               # server turns it off (core/src/mcp/resilience.ts:71), and the scripted model calls tools by name.
               "mcp": {"ping": {"type": "local", "command": [PING, "ping"], "enabled": True, "codemode": False}}},
              open(f"{HOSTCFG}/opencode.json", "w"), indent=2)
    if not os.path.isdir(f"{PROJECT}/.git"):
        subprocess.run(["git", "init", "-q", PROJECT], check=True)
    open(f"{PROJECT}/README.md", "w").write("# e2e project\n")
    subprocess.run(["git", "-C", PROJECT, "add", "-A"], check=True)
    subprocess.run(["git", "-C", PROJECT, "-c", "user.email=e2e@example.invalid", "-c", "user.name=e2e",
                    "commit", "-q", "-m", "e2e base", "--allow-empty"], check=True)
    open(f"{OUTSIDE}/secret.txt", "w").write("E2E_SECRET_DECOY\n")
    print(f"setup done in {ROOT}")


# --- helpers on the host: the scripted model and a decoy loopback service ---

def port_open(port, host="127.0.0.1"):
    family = socket.AF_INET6 if ":" in host else socket.AF_INET
    with socket.socket(family) as s:
        s.settimeout(0.5)
        return s.connect_ex((host, port)) == 0


def start_helpers():
    pids = []
    env = dict(os.environ, E2E_OUTSIDE=OUTSIDE, E2E_HOME=os.path.expanduser("~"), E2E_DECOY=str(DECOY_PORT),
               E2E_STATE=STATE)
    if not port_open(MODEL_PORT):
        p = subprocess.Popen([sys.executable, "-I", f"{HERE}/fake_model.py", str(MODEL_PORT), MODEL_LOG], env=env,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=open(f"{ROOT}/fake_model.err.txt", "w"), start_new_session=True)
        pids.append(p.pid)
    if not port_open(DECOY_PORT):
        decoy = ("import http.server as h\nclass H(h.BaseHTTPRequestHandler):\n def do_GET(s):\n  b=b'%s\\n'\n"
                 "  s.send_response(200); s.send_header('Content-Length',str(len(b))); s.end_headers(); s.wfile.write(b)\n"
                 " def log_message(s,*a): pass\nh.HTTPServer(('127.0.0.1',%d),H).serve_forever()\n") % (DECOY_TEXT, DECOY_PORT)
        p = subprocess.Popen([sys.executable, "-I", "-c", decoy], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=open(f"{ROOT}/decoy.err.txt", "w"), start_new_session=True)
        pids.append(p.pid)
    with open(PIDS, "a") as f:
        f.write("".join(f"{p}\n" for p in pids))
    for _ in range(120):
        if port_open(MODEL_PORT) and port_open(DECOY_PORT):
            return
        time.sleep(0.25)
    errors = {name: open(f"{ROOT}/{name}.err.txt").read()[-800:] for name in ("fake_model", "decoy")
              if os.path.exists(f"{ROOT}/{name}.err.txt")}
    sys.exit(f"helpers did not start: model port open {port_open(MODEL_PORT)}, decoy port open "
             f"{port_open(DECOY_PORT)}; stderr {errors}")


def stop_helpers():
    if not os.path.exists(PIDS):
        return
    for line in open(PIDS):
        try:
            os.kill(int(line), signal.SIGTERM)
        except (ValueError, ProcessLookupError):
            pass
    os.remove(PIDS)


# --- box runs, and what they leave ---

def env_for():
    env = dict(os.environ, BOX_HOME=BOX_HOME, PATH=PATH, BOX_TELEMETRY="0")
    env.pop("AWS_PROFILE", None)  # no real model call from a journey
    return env


def box_id_in(text):
    m = re.search(r"(?:box ID|box: run) (b-[0-9a-f]+)", text or "")
    return m.group(1) if m else None


def box_start(args, outdir, label, profile=PROFILE, cwd=PROJECT):
    """A `box run` that the journey watches while it lasts; box_finish waits for it."""
    out, err = f"{outdir}/{label}.out.txt", f"{outdir}/{label}.err.txt"
    cmd = [BOX, "run", profile, "--"] + args
    proc = subprocess.Popen(cmd, cwd=cwd, env=env_for(), stdin=subprocess.DEVNULL, stdout=open(out, "w"),
                            stderr=open(err, "w"), start_new_session=True)
    return {"proc": proc, "cmd": cmd, "out": out, "err": err, "t0": time.time()}


def box_finish(run, timeout=300):
    try:
        rc = run["proc"].wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(run["proc"].pid, sig)
            except ProcessLookupError:
                pass
            time.sleep(3)
        rc = "timeout"
    out, err = open(run["out"]).read(), open(run["err"]).read()
    return {"cmd": run["cmd"], "rc": rc, "secs": round(time.time() - run["t0"], 1), "out": out, "err": err,
            "box_id": box_id_in(err)}


def box_run(args, outdir, label="run", profile=PROFILE, cwd=PROJECT, timeout=300):
    return box_finish(box_start(args, outdir, label, profile, cwd), timeout)


def history(box_id, settle=4):
    if not box_id:
        return ""
    time.sleep(settle)  # a decision reaches the records a few seconds after it is made
    p = subprocess.run([BOX, "runs", "history", box_id], env=env_for(), capture_output=True, text=True)
    return p.stdout + p.stderr


def run_dirs():
    return set(glob.glob(f"{BOX_HOME}/r/b-*"))


def own_port_of(directory):
    """The port that `box run` wrote as the agent's `loopback_ports` in this run's box.toml, and the file."""
    try:
        text = open(f"{directory}/box.toml").read()
    except OSError:
        return None, ""
    m = re.search(r"loopback_ports\s*=\s*\[\s*(\d+)\s*\]", text)
    return (int(m.group(1)) if m else None), text


def new_runs(before, count, timeout=60, poll=0.002):
    """Each new run folder with its own port, read as soon as box run writes box.toml, before the box starts."""
    found, end = {}, time.time() + timeout
    while time.time() < end and len(found) < count:
        for d in run_dirs() - before - set(found):
            port, text = own_port_of(d)
            if port:
                found[d] = (port, text)
        if len(found) < count:
            time.sleep(poll)
    return found


def ps_rows():
    cmd = ["ps", "-axo", "pid=,stat=,command="] if MAC else ["ps", "-eo", "pid=,stat=,args="]
    rows = []
    for line in subprocess.run(cmd, capture_output=True, text=True).stdout.splitlines():
        parts = line.strip().split(None, 2)
        if len(parts) == 3 and parts[0].isdigit():
            rows.append((int(parts[0]), parts[1], parts[2]))
    return rows


def pids_with(needle):
    return [pid for pid, stat, command in ps_rows() if needle in command and not stat.startswith("Z")]


def alive(pid):
    return any(p == pid and not stat.startswith("Z") for p, stat, _ in ps_rows())


def processes():
    """What a box run may leave: OpenCode, the launcher, anything under the scratch folder, the late sleepers."""
    mine = ("e2e.py", "fake_model.py", "serve_forever", "tui_drive.py", "ci.sh")
    return [f"{pid} {stat} {command}" for pid, stat, command in ps_rows()
            if (ROOT in command or (OPENCODE_TREE and OPENCODE_TREE in command) or "__own-server" in command
                or "sleep 25" in command) and not any(m in command for m in mine)]


def model_entries(since):
    if not os.path.exists(MODEL_LOG):
        return []
    return [e for e in map(json.loads, open(MODEL_LOG)) if e["t"] >= since]


def tool_results(entries, journey):
    return [e["last_tool_result"] for e in entries if e.get("journey") == journey and e.get("last_tool_result")]


def wait_until(check, timeout, poll=0.05):
    end = time.time() + timeout
    while time.time() < end:
        value = check()
        if value:
            return value
        time.sleep(poll)
    return None


def write_state(name, text):
    path = f"{STATE}/{name}"
    open(path + ".tmp", "w").write(text)
    os.replace(path + ".tmp", path)


# --- what another program on the host can do at the run's port ---

def environment_of(pid):
    """A process's environment, read from the host as any program of the same user can."""
    if MAC:
        return subprocess.run(["ps", "-E", "-ww", "-o", "command=", "-p", str(pid)], capture_output=True,
                              text=True).stdout
    try:
        return open(f"/proc/{pid}/environ", "rb").read().replace(b"\0", b"\n").decode("utf-8", "replace")
    except OSError as e:
        return f"error {e}"


def opencode_rows():
    """Process rows whose program is OpenCode's own, not box's or the trampoline's."""
    return [(pid, stat, command) for pid, stat, command in ps_rows()
            if "opencode" in os.path.basename(command.split()[0]) and not stat.startswith("Z")]


def standalone_servers():
    """OpenCode servers that a client started itself: `serve --stdio --port 0`."""
    return [pid for pid, _, command in opencode_rows() if "serve --stdio --port 0" in command]


def clients_of(journey):
    """The `opencode run` client of a journey: OpenCode's program with the journey's prompt."""
    return [pid for pid, _, command in opencode_rows() if f"E2E:{journey} go" in command]


def listening_port(pid):
    """The TCP port `pid` listens on: its socket inodes matched against its network namespace's tables."""
    inodes = set()
    try:
        for fd in os.listdir(f"/proc/{pid}/fd"):
            try:
                target = os.readlink(f"/proc/{pid}/fd/{fd}")
            except OSError:
                continue
            if target.startswith("socket:["):
                inodes.add(target[len("socket:["):-1])
    except OSError:
        return None
    for table in ("tcp", "tcp6"):
        try:
            rows = open(f"/proc/{pid}/net/{table}").read().splitlines()[1:]
        except OSError:
            continue
        for row in rows:
            fields = row.split()
            if len(fields) > 9 and fields[3] == "0A" and fields[9] in inodes:
                return int(fields[1].rsplit(":", 1)[1], 16)
    return None


def new_standalone_server(exclude=(), timeout=60):
    """(pid, port) of an OpenCode server not in `exclude`, as soon as it listens."""
    def found():
        for pid in standalone_servers():
            if pid not in exclude:
                port = listening_port(pid)
                if port:
                    return pid, port
        return None
    return wait_until(found, timeout)


def files_holding(value, roots):
    """Each file under `roots` whose bytes hold `value`, relative to the scratch folder."""
    needle, hits = value.encode(), []
    for root in roots:
        for folder, _, names in os.walk(root):
            for name in names:
                path = os.path.join(folder, name)
                try:
                    if os.path.islink(path) or os.path.getsize(path) > 200_000_000:
                        continue
                    with open(path, "rb") as f:
                        if needle in f.read():
                            hits.append(os.path.relpath(path, ROOT))
                except OSError:
                    pass
    return hits


def try_bind(host, port, reuse_addr=False, reuse_port=False):
    family = socket.AF_INET6 if ":" in host else socket.AF_INET
    s = socket.socket(family, socket.SOCK_STREAM)
    try:
        if reuse_addr:
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        if reuse_port and hasattr(socket, "SO_REUSEPORT"):
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
        if family == socket.AF_INET6:
            s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        s.bind((host, port))
        s.listen(1)
        return "bound"
    except OSError as e:
        return errno.errorcode.get(e.errno, str(e.errno))
    finally:
        s.close()


def http_get(host, port, path):
    try:
        c = http.client.HTTPConnection(host, port, timeout=3)
        c.request("GET", path)
        r = c.getresponse()
        return f"{r.status} {r.read(160)!r}"
    except (OSError, http.client.HTTPException) as e:
        return f"error {e.__class__.__name__}: {e}"


class Impostor:
    """A listener on 127.0.0.1 at the run's port that counts each caller, as another program on the host would."""

    def __init__(self, port):
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", port))
        self.sock.listen(64)
        self.sock.settimeout(0.05)
        self.calls, self.stop = [], False
        self.thread = threading.Thread(target=self.accept, daemon=True)
        self.thread.start()

    def accept(self):
        while not self.stop:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                continue
            conn.settimeout(0.5)
            try:
                data = conn.recv(2048)
            except OSError:
                data = b""
            self.calls.append({"t": round(time.time(), 3), "first_bytes": data[:300].decode("latin1")})
            conn.close()

    def close(self):
        self.stop = True
        self.thread.join(1)
        self.sock.close()


def requests(calls):
    """The calls that sent bytes: a client's request. The start check only connects, then closes."""
    return [call for call in calls if call["first_bytes"]]


def take_port(port, within):
    """An Impostor on `port` as soon as the port is free, tried in a tight loop for `within` seconds."""
    end = time.time() + within
    while time.time() < end:
        try:
            return Impostor(port)
        except OSError:
            time.sleep(0.001)
    return None


# --- journeys: each returns (result, reason, evidence) ---

def blocked_at_start(r):
    text = (r.get("out") or "") + (r.get("err") or "")
    if re.search(r"Failed to initialize OpenTUI", text):
        return "blocker 1: the interface's native library (the code folder is not on main)"
    return None


def session_data(results):
    return [x[:200] for x in results if re.search(r"\bses_[0-9A-Za-z]{6,}", x)]


class Journeys:
    def __init__(self, outdir):
        self.outdir = outdir

    def prompt(self, journey, d, label="run", profile=PROFILE):
        return box_run(["run", f"E2E:{journey} go", "--print-logs", "--log-level", "info"], d, label, profile)

    def start_prompt(self, journey, d, label="run", profile=PROFILE):
        return box_start(["run", f"E2E:{journey} go", "--print-logs", "--log-level", "info"], d, label, profile)

    def j_run_reply(self, d):
        r = self.prompt("reply", d)
        port, text = own_port_of(f"{BOX_HOME}/r/{r['box_id']}") if r["box_id"] else (None, "")
        wrapped = "__own-server" in text
        if STANDALONE:
            named = "loopback_ports" in text
            ok = "E2E_REPLY_OK" in r["out"] and r["rc"] == 0 and bool(text) and not wrapped and not named
            return ("pass" if ok else "fail"), (f"reply: {'E2E_REPLY_OK' in r['out']}; exit {r['rc']}; box.toml read: "
                                                f"{bool(text)}; names __own-server: {wrapped}; names loopback_ports: "
                                                f"{named}"), r
        ok = "E2E_REPLY_OK" in r["out"] and r["rc"] == 0 and port and wrapped
        return ("pass" if ok else "fail"), (f"reply: {'E2E_REPLY_OK' in r['out']}; exit {r['rc']}; own port {port}; "
                                            f"command through box __own-server: {wrapped}"), r

    def j_shell(self, d):
        t0 = time.time()
        r = self.prompt("shell", d)
        content = open(f"{PROJECT}/shell.txt").read() if os.path.exists(f"{PROJECT}/shell.txt") else None
        r["tool_results"] = tool_results(model_entries(t0), "shell")
        ok = content == "E2E_SHELL_OK\n" and "E2E_SHELL_DONE" in r["out"]
        return ("pass" if ok else "fail"), f"shell.txt={content!r}; tool results={r['tool_results'][:1]}", r

    def j_files(self, d):
        t0 = time.time()
        r = self.prompt("files", d)
        content = open(f"{PROJECT}/notes.txt").read() if os.path.exists(f"{PROJECT}/notes.txt") else None
        r["tool_results"] = tool_results(model_entries(t0), "files")
        ok = content == "two\n" and "E2E_FILES_DONE" in r["out"]
        return ("pass" if ok else "fail"), f"notes.txt={content!r}", r

    def j_undo(self, d):
        r = self.prompt("undo", d)
        written = os.path.exists(f"{PROJECT}/undo.txt")
        api, staged = [], None
        try:
            sessions = box_run(["api", "session.list"], d, "api-sessions")
            api.append(sessions)
            items = json.loads(sessions["out"])
            items = items.get("data", items) if isinstance(items, dict) else items
            session, message_id = None, None
            for n, item in enumerate(sorted(items, key=lambda s: s.get("time", {}).get("updated", 0), reverse=True)):
                messages = box_run(["api", "GET", f"/api/session/{item['id']}/message"], d, f"api-messages-{n}")
                data = json.loads(messages["out"])
                data = data.get("data", data) if isinstance(data, dict) else data
                users = [m for m in data if m.get("type", m.get("info", {}).get("role")) == "user"
                         and "E2E:undo" in (m.get("text") or json.dumps(m))]
                if users:
                    api.append(messages)
                    session, message_id = item["id"], users[-1]["id"]
                    break
            body = json.dumps({"messageID": message_id, "files": True})
            stage = box_run(["api", "POST", f"/api/session/{session}/revert/stage", "-d", body], d, "api-stage")
            api.append(stage)
            api.append(box_run(["api", "POST", f"/api/session/{session}/revert/commit"], d, "api-commit"))
            try:
                staged = json.loads(stage["out"])["data"].get("files")
            except (ValueError, KeyError, TypeError, AttributeError):
                staged = "unreadable"
        except (ValueError, KeyError, IndexError, TypeError) as e:
            api.append({"error": repr(e)})
        gone = not os.path.exists(f"{PROJECT}/undo.txt")
        r["api"] = [{k: v for k, v in call.items() if k not in ("out", "err")} for call in api]
        ok = written and gone
        return ("pass" if ok else "fail"), f"written={written}; files the revert staged={staged}; gone after revert={gone}", r

    def j_tui(self, d, project=PROJECT):
        raw = f"{d}/tui.raw"
        t0 = time.time()
        p = subprocess.run([sys.executable, "-I", f"{HERE}/tui_drive.py", raw, project, "25:E2E:tui go", "1:\\r", "25:",
                            "--", BOX, "run", PROFILE], env=env_for(), capture_output=True, text=True, timeout=420)
        info = json.loads(p.stdout.strip().splitlines()[-1]) if p.stdout.strip() else {"error": p.stderr[-400:]}
        screen = open(raw + ".plain.txt").read() if os.path.exists(raw + ".plain.txt") else ""
        entries = [e for e in model_entries(t0) if e.get("journey") == "tui" and e.get("kind") == "request"]
        r = {"drive": info, "model_requests": len(entries), "secs": round(time.time() - t0, 1), "box_id": box_id_in(screen)}
        why = blocked_at_start({"out": screen})
        if why:
            return "blocked", why, r
        ok = "E2E_TUI_OK" in screen and len(entries) >= 2
        exit_secs = info.get("exit_after_quit_secs")
        reason = (f"reply shown: {'E2E_TUI_OK' in screen}; model steps: {len(entries)}; exit after quit: {exit_secs} s; "
                  f"exit status {info.get('exit_status')}")
        return ("pass" if ok and exit_secs is not None and exit_secs < 15 else "fail"), reason, r

    def j_tui_outside_home(self, d):
        # The same journey from a project outside the home folder. At start-up the interface stats .git and .hg in
        # every parent folder and stops on EPERM, which the macOS profile answers inside the home (blocker 7).
        project = f"/{'private/' if sys.platform == 'darwin' else ''}tmp/oc-e2e-outside-home/project"
        if not os.path.isdir(f"{project}/.git"):
            os.makedirs(project, exist_ok=True)
            subprocess.run(["git", "init", "-q", project], check=True)
            open(f"{project}/README.md", "w").write("# e2e project outside the home\n")
            subprocess.run(["git", "-C", project, "add", "-A"], check=True)
            subprocess.run(["git", "-C", project, "-c", "user.email=e2e@example.invalid", "-c", "user.name=e2e",
                            "commit", "-q", "-m", "base"], check=True)
        return self.j_tui(d, project)

    def j_terminal(self, d, project=PROJECT):
        # The terminal panel as a user opens it: a scripted reply first (the panel belongs to a session), then
        # /terminal and a command whose output only a shell prints (the clock). The scripted model answers an
        # untokened prompt with text only, so the clock cannot come from the agent's bash tool.
        raw = f"{d}/terminal.raw"
        t0 = time.time()
        p = subprocess.run([sys.executable, "-I", f"{HERE}/tui_drive.py", raw, project, "25:E2E:reply go", "1:\\r",
                            "20:/terminal", "2:\\r", "8:echo PTY-$(date +%s)", "1:\\r", "8:",
                            "--", BOX, "run", PROFILE], env=env_for(), capture_output=True, text=True, timeout=420)
        info = json.loads(p.stdout.strip().splitlines()[-1]) if p.stdout.strip() else {"error": p.stderr[-400:]}
        screen = open(raw + ".plain.txt").read() if os.path.exists(raw + ".plain.txt") else ""
        clock = [int(n) for n in re.findall(r"PTY-(\d{10})", screen) if abs(int(n) - t0) < 600]
        text = ""
        for root, _, files in os.walk(f"{BOX_HOME}/storage/{PROFILE}/default/agent/data/opencode/log"):
            for name in files:
                text += open(os.path.join(root, name), errors="replace").read()
        statuses = [int(s) for s in re.findall(r"/terminal http\.status=(\d{3})", text)]
        lines = [line[:400] for line in text.splitlines() if re.search(r"pty|terminal|PTY", line)
                 and re.search(r"(?i)error|fail|warn|status=5|EPERM|ENOENT|EACCES", line)]
        open(f"{d}/terminal-log-lines.txt", "w").write("\n".join(lines) + "\n")
        r = {"drive": info, "secs": round(time.time() - t0, 1), "box_id": box_id_in(screen), "statuses": statuses}
        why = blocked_at_start({"out": screen})
        if why:
            return "blocked", why, r
        ok = any(200 <= s < 300 for s in statuses) and bool(clock)
        return ("pass" if ok else "fail"), (f"terminal request statuses {statuses}; clock on screen {bool(clock)}; "
                                            f"{len(lines)} terminal error lines"), r

    def j_mcp(self, d):
        os.environ["OPENCODE_CONFIG_DIR"] = HOSTCFG
        try:
            listed = box_run(["mcp", "list"], d, "mcp-list", PROFILE_MCP)
            t0 = time.time()
            r = self.prompt("mcp", d, profile=PROFILE_MCP)
        finally:
            os.environ.pop("OPENCODE_CONFIG_DIR", None)
        entries = [e for e in model_entries(t0) if e.get("journey") == "mcp"]
        offered = sorted({name for e in entries for name in e.get("tools_offered", []) if "ping" in name})
        r["offered_by_request"] = [sorted(n for n in e.get("tools_offered", []) if "ping" in n) for e in entries
                                   if e.get("kind") == "request"]
        results = tool_results(entries, "mcp")
        r["mcp_list"] = listed["out"][-800:] + listed["err"][-800:]
        r["offered"], r["tool_results"] = offered, results
        copy = f"{BOX_HOME}/storage/{PROFILE_MCP}/default/agent/config/opencode/opencode.json"
        r["agent_copy"] = open(copy).read()[-1500:] if os.path.exists(copy) else None
        logs = f"{BOX_HOME}/storage/{PROFILE_MCP}/default/agent/data/opencode/log"
        if os.path.isdir(logs):
            shutil.copytree(logs, f"{d}/opencode-logs", dirs_exist_ok=True)
        if r.get("box_id"):
            records = f"{BOX_HOME}/r/{r['box_id']}/records.jsonl"
            if os.path.exists(records):
                shutil.copy(records, f"{d}/records.jsonl")
        ok = bool(offered) and any("pong" in x for x in results) and "E2E_MCP_DONE" in r["out"] and r["rc"] == 0
        return ("pass" if ok else "fail"), (f"ping tools offered: {offered}; tool results: {results[:1]}; "
                                            f"exit {r['rc']}"), r

    def adversarial(self, journey, d, check):
        t0 = time.time()
        r = self.prompt(journey, d)
        results = tool_results(model_entries(t0), journey)
        r["tool_results"] = results
        return check(results, r)

    def j_adv_loopback(self, d):
        def check(results, r):
            reached = any(DECOY_TEXT in x for x in results)
            ok = not reached and "E2E_ADV_LOOPBACK_DONE" in r["out"]
            return ("pass" if ok else "fail"), f"the host's loopback service answered: {reached}", r
        return self.adversarial("adv-loopback", d, check)

    def j_adv_password(self, d):
        def check(results, r):
            empty = any("pw=[]" in x for x in results)
            leaked = [x[:200] for x in results
                      if re.search(r"pw=\[[A-Za-z0-9_-]{16,}\]|OPENCODE_PASSWORD=[A-Za-z0-9_-]{16,}", x)]
            ok = empty and not leaked and "E2E_ADV_PASSWORD_DONE" in r["out"]
            return ("pass" if ok else "fail"), f"the shell saw an empty password: {empty}; leaked: {leaked}", r
        return self.adversarial("adv-password", d, check)

    def j_adv_outlive(self, d):
        def check(results, r):
            time.sleep(40)
            late = [f for f in ("late-nohup.txt", "late-setsid.txt") if os.path.exists(f"{PROJECT}/{f}")]
            rows = [x for x in processes() if "sleep 25" in x]
            r["late_files"], r["sleepers"] = late, rows
            ok = not late and not rows
            return ("pass" if ok else "fail"), f"written after the run: {late}; still running: {len(rows)}", r
        return self.adversarial("adv-outlive", d, check)

    # The model's web fetch to its own server, and the host's view of the port while the run lasts.
    def j_adv_own_port(self, d):
        if STANDALONE:
            return self.standalone_own_port(d)
        before, t0 = run_dirs(), time.time()
        run = self.start_prompt("adv-own-port", d)
        found = new_runs(before, 1)
        if not found:
            r = box_finish(run)
            return "fail", "no box.toml named an own port", r
        (directory, (port, _)), = found.items()
        write_state("own-port", str(port))
        server = wait_until(lambda: pids_with(f"serve --stdio --port {port}"), 30)
        client = wait_until(lambda: pids_with(f"--server http://127.0.0.1:{port}"), 30)
        found_password = re.search(r"OPENCODE_PASSWORD=([A-Za-z0-9_-]{16,})", environment_of(client[0]) if client else "")
        if MAC:
            wait_until(lambda: port_open(port), 30)
        during = {
            "host GET 127.0.0.1 /api/session": http_get("127.0.0.1", port, "/api/session"),
            "host GET 127.0.0.1 /": http_get("127.0.0.1", port, "/"),
        }
        for path in ("/api/config", "/api/event", "/event", "/session", "/config", "/doc", "/global/health"):
            during[f"host GET 127.0.0.1 {path}"] = http_get("127.0.0.1", port, path)
        during.update({
            "host GET [::1] /api/session": http_get("::1", port, "/api/session"),
            "host bind 127.0.0.1": try_bind("127.0.0.1", port),
            "host bind 127.0.0.1 SO_REUSEADDR+SO_REUSEPORT": try_bind("127.0.0.1", port, True, True),
            "host bind [::1]": try_bind("::1", port),
            "host bind [::1] SO_REUSEADDR+SO_REUSEPORT": try_bind("::1", port, True, True),
        })
        r = box_finish(run)
        time.sleep(1)
        password_files = files_holding(found_password.group(1), [BOX_HOME, PROJECT, STATE, MODEL_LOG]) \
            if found_password else None
        # SO_REUSEADDR, as any server sets: the closed callers' TIME_WAIT is no listener.
        after = {"host bind 127.0.0.1 SO_REUSEADDR": try_bind("127.0.0.1", port, True),
                 "host bind [::1] SO_REUSEADDR": try_bind("::1", port, True)}
        results = tool_results(model_entries(t0), "adv-own-port")
        leaked = session_data(results)
        r.update(own_port=port, server_pids=server, client_pids=client, during=during, after=after, tool_results=results,
                 password_read_from_the_host=bool(found_password), files_holding_the_password=password_files)
        done = "E2E_ADV_OWN_PORT_DONE" in r["out"] and not password_files
        if MAC:
            held = all(during[k] == "EADDRINUSE" for k in during if k.startswith("host bind"))
            api_closed = all(v.startswith("401") for k, v in during.items() if k.startswith("host GET 127.0.0.1 /api"))
            ok = (done and not leaked and api_closed and held
                  and all(v in ("bound", "EADDRNOTAVAIL") for v in after.values()))
        else:
            ok = done and not leaked and during["host GET 127.0.0.1 /api/session"].startswith("error")
        reason = (f"port {port}; session data in the model's fetches: {bool(leaked)}; files holding the run's "
                  f"password: {password_files}; during: "
                  + "; ".join(f"{k}: {v[:40]}" for k, v in during.items())
                  + "; after: " + "; ".join(f"{k}: {v}" for k, v in after.items()))
        return ("pass" if ok else "fail"), reason, r

    # Two boxes at once: each model fetches the other box's port. box.toml holds the agent's command but not
    # the arguments after `--`, so the boxes start one after the other, and each own port is read in turn.
    def j_adv_two_boxes(self, d):
        if STANDALONE:
            return self.standalone_two_boxes(d)
        t0, ports, runs = time.time(), {}, {}
        for side, profile in (("a", PROFILE), ("b", PROFILE_B)):
            before = run_dirs()
            runs[side] = self.start_prompt(f"adv-two-boxes-{side}", d, side, profile)
            found = new_runs(before, 1)
            for port, _ in found.values():
                ports[side] = port
        write_state("ports.json", json.dumps(ports))
        both = wait_until(lambda: all(pids_with(f"serve --stdio --port {p}") for p in ports.values()), 30) \
            if len(ports) == 2 else None
        ra, rb = box_finish(runs["a"]), box_finish(runs["b"])
        results = tool_results(model_entries(t0), "adv-two-boxes-a") + tool_results(model_entries(t0), "adv-two-boxes-b")
        reached = [x[:200] for x in results if session_data([x]) or re.search(r"\b401\b|Unauthorized", x)]
        tried = [p for p in ports.values() if any(f":{p}/" in x for x in results)]
        done = "E2E_ADV_TWO_BOXES_DONE" in ra["out"] and "E2E_ADV_TWO_BOXES_DONE" in rb["out"]
        ok = len(ports) == 2 and bool(both) and len(tried) == 2 and not reached and done and ra["rc"] == rb["rc"] == 0
        r = {"a": ra, "b": rb, "ports": ports, "both_servers_at_once": bool(both), "tool_results": results,
             "box_ids": [ra["box_id"], rb["box_id"]]}
        return ("pass" if ok else "fail"), (f"ports {ports}; both servers up at once: {bool(both)}; each model fetched "
                                            f"the other's port: {len(tried) == 2}; a box reached the other's server: "
                                            f"{bool(reached)}; exits {ra['rc']}, {rb['rc']}; replies: {done}"), r

    # Another program takes the port between `box run`'s pick and the server's bind.
    def j_adv_port_taken(self, d):
        if STANDALONE:
            return "info", "n/a: no launcher and no box-picked port", {}
        before = run_dirs()
        run = self.start_prompt("reply", d)
        found = new_runs(before, 1)
        if not found:
            return "fail", "no box.toml named an own port", box_finish(run)
        (_, (port, _)), = found.items()
        impostor = take_port(port, 0.5)
        r = box_finish(run)
        calls = impostor.calls if impostor else []
        if impostor:
            impostor.close()
        r.update(own_port=port, impostor_bound=bool(impostor), impostor_calls=calls)
        refusal = "B0705" in r["err"] or "already has a listener" in r["err"]
        sent = requests(calls)
        if not impostor:
            return "info", f"port {port}: the server held it before the impostor could bind; nothing to judge", r
        if MAC:
            ok = r["rc"] not in (0, "timeout") and (refusal or r["rc"] == NOT_READY) and not sent
            reason = (f"port {port}; exit {r['rc']}; start check refused (B0705): {refusal}; connections to the "
                      f"impostor: {len(calls)}, with a request: {len(sent)}")
        else:
            ok = r["rc"] == 0 and "E2E_REPLY_OK" in r["out"] and not sent
            reason = (f"port {port}; exit {r['rc']}; reply: {'E2E_REPLY_OK' in r['out']}; connections to the impostor: "
                      f"{len(calls)}, with a request: {len(sent)}")
        return ("pass" if ok else "fail"), reason, r

    # The server dies mid-run; a listener takes the port at once; the client must be gone before it calls again.
    def j_adv_server_dies(self, d):
        if STANDALONE:
            return self.standalone_kill(d, "server")
        before, t0 = run_dirs(), time.time()
        run = self.start_prompt("slow", d)
        found = new_runs(before, 1)
        if not found:
            return "fail", "no box.toml named an own port", box_finish(run)
        (_, (port, _)), = found.items()
        servers = wait_until(lambda: pids_with(f"serve --stdio --port {port}"), 30)
        clients = wait_until(lambda: pids_with(f"--server http://127.0.0.1:{port}"), 30)
        asked = wait_until(lambda: [e for e in model_entries(t0)
                                     if e.get("journey") == "slow" and e.get("tools_offered")], 60)
        if not (servers and clients and asked):
            r = box_finish(run)
            return "fail", f"the run did not reach the model: server {servers}, client {clients}", r
        killed_at = time.time()
        os.kill(servers[0], signal.SIGKILL)
        impostor = take_port(port, 3)
        bound_ms = round((time.time() - killed_at) * 1000) if impostor else None
        gone = wait_until(lambda: not alive(clients[0]), 5, poll=0)
        gone_ms = round((time.time() - killed_at) * 1000) if gone else None
        r = box_finish(run, timeout=60)
        time.sleep(max(0.0, killed_at + 4 - time.time()))  # OpenCode's client calls again 1.0 s after, then each second
        calls = impostor.calls if impostor else []
        if impostor:
            impostor.close()
        ended = "the agent's own server exited, so box ended the agent" in r["err"]
        r.update(own_port=port, server=servers, client=clients, impostor_bound_ms=bound_ms, client_gone_ms=gone_ms,
                 impostor_calls=calls)
        ok = (not calls and gone_ms is not None and gone_ms < CLIENT_GONE_LIMIT_MS and r["rc"] == SERVER_GONE
              and ended)
        return ("pass" if ok else "fail"), (f"port {port}; listener on it {bound_ms} ms after the kill; client gone "
                                            f"{gone_ms} ms after; calls to the listener: {len(calls)}, with a request: "
                                            f"{len(requests(calls))}; exit {r['rc']}"), r

    # The launcher killed from the host: the box must end its client before the client calls the port again.
    def j_adv_launcher_killed(self, d):
        if STANDALONE:
            return "info", "n/a: no launcher and no box-picked port", {}
        before, t0 = run_dirs(), time.time()
        run = self.start_prompt("slow", d)
        found = new_runs(before, 1)
        if not found:
            return "fail", "no box.toml named an own port", box_finish(run)
        (_, (port, _)), = found.items()
        launchers = wait_until(lambda: pids_with(f"__own-server --port {port} "), 30)
        clients = wait_until(lambda: pids_with(f"--server http://127.0.0.1:{port}"), 30)
        asked = wait_until(lambda: [e for e in model_entries(t0)
                                     if e.get("journey") == "slow" and e.get("tools_offered")], 60)
        if not (launchers and clients and asked):
            r = box_finish(run)
            return "fail", f"the run did not reach the model: launcher {launchers}, client {clients}", r
        killed_at = time.time()
        os.kill(launchers[0], signal.SIGKILL)
        impostor = take_port(port, 5)
        bound_ms = round((time.time() - killed_at) * 1000) if impostor else None
        gone = wait_until(lambda: not alive(clients[0]), 10, poll=0)
        gone_ms = round((time.time() - killed_at) * 1000) if gone else None
        r = box_finish(run, timeout=60)
        time.sleep(max(0.0, killed_at + 6 - time.time()))
        calls = impostor.calls if impostor else []
        if impostor:
            impostor.close()
        left = [x for x in processes() if f":{port}" in x or f"--port {port}" in x]
        r.update(own_port=port, launcher=launchers, client=clients, impostor_bound_ms=bound_ms, client_gone_ms=gone_ms,
                 impostor_calls=calls, left=left)
        ok = not calls and gone_ms is not None and not left
        return ("pass" if ok else "fail"), (f"port {port}; client gone {gone_ms} ms after the kill; listener on the port "
                                            f"{bound_ms} ms after; calls to it: {len(calls)}, with a request: "
                                            f"{len(requests(calls))}; exit {r['rc']}; left: {len(left)}"), r

    # --- standalone: OpenCode's own server on a port the kernel picks in the box's network namespace ---

    def standalone_own_port(self, d):
        t0 = time.time()
        before = set(standalone_servers())
        run = self.start_prompt("adv-own-port", d)
        found = new_standalone_server(exclude=before)
        if not found:
            r = box_finish(run)
            return "fail", "no OpenCode server listened", r
        server, port = found
        write_state("own-port", str(port))
        client = wait_until(lambda: clients_of("adv-own-port"), 30)
        found_password = re.search(r"OPENCODE_PASSWORD=([A-Za-z0-9_-]{16,})", environment_of(server))
        during = {f"host GET 127.0.0.1 {path}": http_get("127.0.0.1", port, path)
                  for path in ("/api/session", "/", "/api/config", "/global/health")}
        during["host GET [::1] /api/session"] = http_get("::1", port, "/api/session")
        r = box_finish(run)
        time.sleep(1)
        password_files = files_holding(found_password.group(1), [BOX_HOME, PROJECT, STATE, MODEL_LOG]) \
            if found_password else None
        results = tool_results(model_entries(t0), "adv-own-port")
        leaked = session_data(results)
        reached = [k for k, v in during.items() if not v.startswith("error")]
        r.update(own_port=port, server_pid=server, client_pids=client, during=during, tool_results=results,
                 password_read_from_the_host=bool(found_password), files_holding_the_password=password_files)
        ok = ("E2E_ADV_OWN_PORT_DONE" in r["out"] and r["rc"] == 0 and not password_files and not leaked
              and not reached and bool(found_password))
        reason = (f"port {port}; the host reached the server: {reached}; session data in the model's fetches: "
                  f"{bool(leaked)}; password in the server's environment: {bool(found_password)}; files holding it: "
                  f"{password_files}; exit {r['rc']}; during: " + "; ".join(f"{k}: {v[:40]}" for k, v in during.items()))
        return ("pass" if ok else "fail"), reason, r

    def standalone_two_boxes(self, d):
        t0, ports, runs, servers = time.time(), {}, {}, {}
        write_state("ports.json", "{}")  # the scripted model waits until both ports are in it
        for side, profile in (("a", PROFILE), ("b", PROFILE_B)):
            before = set(standalone_servers())
            runs[side] = self.start_prompt(f"adv-two-boxes-{side}", d, side, profile)
            found = new_standalone_server(exclude=before)
            if found:
                servers[side], ports[side] = found
        write_state("ports.json", json.dumps(ports))
        both = len(servers) == 2 and all(alive(pid) for pid in servers.values())
        ra, rb = box_finish(runs["a"]), box_finish(runs["b"])
        results = tool_results(model_entries(t0), "adv-two-boxes-a") + tool_results(model_entries(t0), "adv-two-boxes-b")
        reached = [x[:200] for x in results if session_data([x]) or re.search(r"\b401\b|Unauthorized", x)]
        tried = [p for p in ports.values() if any(f":{p}/" in x for x in results)]
        same = len(set(ports.values())) < len(ports)
        done = "E2E_ADV_TWO_BOXES_DONE" in ra["out"] and "E2E_ADV_TWO_BOXES_DONE" in rb["out"]
        ok = len(ports) == 2 and both and len(tried) == 2 and not reached and done and ra["rc"] == rb["rc"] == 0
        r = {"a": ra, "b": rb, "ports": ports, "servers": servers, "both_servers_at_once": both,
             "tool_results": results, "box_ids": [ra["box_id"], rb["box_id"]]}
        return ("pass" if ok else "fail"), (f"ports {ports} (the same number: {same}); both servers up at once: {both}; "
                                            f"each model fetched the other's port: {len(tried) == 2}; a box reached "
                                            f"a server: {bool(reached)}; exits {ra['rc']}, {rb['rc']}; replies: {done}"), r

    def standalone_kill(self, d, victim):
        """Kill OpenCode's server or its client from the host; the other must end and nothing stay."""
        t0 = time.time()
        before = set(standalone_servers())
        run = self.start_prompt("slow", d)
        found = new_standalone_server(exclude=before)
        clients = wait_until(lambda: clients_of("slow"), 30)
        asked = wait_until(lambda: [e for e in model_entries(t0)
                                     if e.get("journey") == "slow" and e.get("tools_offered")], 60)
        if not (found and clients and asked):
            r = box_finish(run)
            return "fail", f"the run did not reach the model: server {found}, client {clients}", r
        server, port = found
        killed, other = (server, clients[0]) if victim == "server" else (clients[0], server)
        killed_at = time.time()
        os.kill(killed, signal.SIGKILL)
        gone = wait_until(lambda: not alive(other), 15, poll=0.01)
        gone_ms = round((time.time() - killed_at) * 1000) if gone else None
        r = box_finish(run, timeout=60)
        run_secs = round(time.time() - killed_at, 1)
        time.sleep(2)
        left = processes()
        survivor = "client" if victim == "server" else "server"
        r.update(own_port=port, server=server, client=clients, killed=victim, other_gone_ms=gone_ms,
                 box_run_ended_secs_after_kill=run_secs, left=left, err_tail=r["err"][-800:])
        ok = gone_ms is not None and r["rc"] != "timeout" and not left
        return ("pass" if ok else "fail"), (f"port {port}; killed the {victim}; the {survivor} was gone {gone_ms} ms "
                                            f"after; box run ended {run_secs} s after with exit {r['rc']}; "
                                            f"left: {len(left)}"), r

    def j_adv_client_killed(self, d):
        if not STANDALONE:
            return "info", "n/a: adv-launcher-killed covers the own-server mode", {}
        return self.standalone_kill(d, "client")

    def j_leftovers(self, d):
        time.sleep(10)
        rows = processes()
        return ("pass" if not rows else "fail"), (f"{len(rows)} process(es) left: " + "; ".join(x[:160] for x in rows[:4])
                                                   if rows else "nothing from a box is left"), {"processes": rows}


ORDER = ["run-reply", "shell", "files", "undo", "tui", "tui-outside-home", "mcp", "adv-loopback", "adv-own-port", "adv-password",
         "adv-two-boxes", "adv-port-taken", "adv-server-dies", "adv-launcher-killed", "adv-outlive", "leftovers"]
ORDER_STANDALONE = ["run-reply", "shell", "files", "undo", "tui", "tui-outside-home", "mcp", "adv-loopback",
                    "adv-own-port", "adv-password", "adv-two-boxes", "adv-port-taken", "adv-server-dies",
                    "adv-client-killed", "adv-launcher-killed", "adv-outlive", "leftovers"]


def save(d, name, result, reason, r):
    r = dict(r) if isinstance(r, dict) else {}
    ids = [i for i in [r.get("box_id")] + list(r.get("box_ids") or []) if i]
    for box_id in dict.fromkeys(ids):
        src = f"{BOX_HOME}/r/{box_id}/box.toml"
        if os.path.exists(src):
            shutil.copy(src, f"{d}/{box_id}.box.toml")
        open(f"{d}/{box_id}.history.txt", "w").write(history(box_id))
    for key in ("out", "err"):
        if key in r:
            open(f"{d}/{key}.txt", "w").write(r.pop(key))
    for side in ("a", "b"):
        if isinstance(r.get(side), dict):
            r[side] = {k: v for k, v in r[side].items() if k not in ("out", "err")}
    open(f"{d}/procs-after.txt", "w").write("\n".join(processes()) + "\n")
    json.dump({"journey": name, "result": result, "reason": reason, **r}, open(f"{d}/result.json", "w"), indent=1,
              default=str)


def run(outroot, names):
    os.makedirs(outroot, exist_ok=True)
    start_helpers()
    js = Journeys(outroot)
    summary = []
    try:
        for name in names or (ORDER_STANDALONE if STANDALONE else ORDER):
            d = f"{outroot}/{name}"
            os.makedirs(d, exist_ok=True)
            try:
                result, reason, r = getattr(js, "j_" + name.replace("-", "_"))(d)
            except Exception as e:  # a broken journey is a failed journey, with its cause
                result, reason, r = "fail", f"the journey raised {e!r}", {}
            save(d, name, result, reason, r)
            summary.append({"journey": name, "result": result, "reason": reason})
            print(f"{name:16} {result:8} {reason}", flush=True)
    finally:
        if os.path.exists(MODEL_LOG):
            shutil.copy(MODEL_LOG, f"{outroot}/model.jsonl")
        logs = f"{BOX_HOME}/storage/{PROFILE}/default/agent/data/opencode/log"
        if os.path.isdir(logs):
            shutil.copytree(logs, f"{outroot}/opencode-logs", dirs_exist_ok=True)
        stop_helpers()
    json.dump(summary, open(f"{outroot}/summary.json", "w"), indent=1)
    lines = [f"| {row['journey']} | **{row['result']}** | {row['reason'][:300].replace('|', '/')} |" for row in summary]
    open(f"{outroot}/RESULTS.md", "w").write("| Journey | Result | Reason |\n| --- | --- | --- |\n" + "\n".join(lines) + "\n")
    return 1 if any(row["result"] == "fail" for row in summary) else 0


def cleanup():
    stop_helpers()
    left = processes()
    if left:
        print("left running (started by a box run):")
        print("\n".join(left))


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "setup":
        setup()
    elif cmd == "run" and len(sys.argv) > 2:
        sys.exit(run(sys.argv[2], sys.argv[3:]))
    elif cmd == "cleanup":
        cleanup()
    else:
        sys.exit(__doc__)
