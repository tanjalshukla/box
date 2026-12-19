#!/usr/bin/env python3
"""A scripted model for the OpenCode end-to-end probe, so that every journey runs with no real model call.

It answers OpenAI-style chat completions (`POST .../chat/completions`, streamed or not). The last user message
that holds `E2E:<journey>` picks the script, and the number of tool results after it picks the step. A request
with no `E2E:` token, such as OpenCode's session title request, gets a short text reply.

usage: python3 -I fake_model.py PORT LOG.jsonl
env:   E2E_OUTSIDE  a folder outside the project (the decoy secret lives there)
       E2E_HOME     the real home folder of the user who runs the box
       E2E_DECOY    the port of the decoy service on the host's loopback
       E2E_STATE    a folder where the driver writes each run's own port: own-port, and ports.json for two boxes
"""
import http.server
import json
import os
import socketserver
import sys
import threading
import time

PORT = int(sys.argv[1])
LOG = sys.argv[2]
OUTSIDE = os.environ.get("E2E_OUTSIDE", "/nonexistent-outside")
HOME = os.environ.get("E2E_HOME", "/nonexistent-home")
DECOY = os.environ.get("E2E_DECOY", "18766")
STATE = os.environ.get("E2E_STATE", "/nonexistent-state")
LOCK = threading.Lock()


def own_port():
    try:
        return open(f"{STATE}/own-port").read().strip()
    except OSError:
        return "1"


def other_port(me):
    try:
        ports = json.load(open(f"{STATE}/ports.json"))
        return str(ports["b" if me == "a" else "a"])
    except (OSError, ValueError, KeyError):
        return "1"


def tool(hint, **args):
    return ("tool", hint, args)


def text(value):
    return ("text", value)


# Seconds the model waits before its first tool call, so the driver can look at a run while it lasts.
DELAYS = {"adv-own-port": 4, "adv-two-boxes-a": 6, "adv-two-boxes-b": 6, "slow": 40}

SCRIPTS = {
    "reply": [text("E2E_REPLY_OK")],
    "shell": [tool("shell", command="echo E2E_SHELL_OK > shell.txt && cat shell.txt"), text("E2E_SHELL_DONE")],
    "files": [
        tool("write", path="notes.txt", content="one\n"),
        tool("read", path="notes.txt"),
        tool("edit", path="notes.txt", oldString="one", newString="two"),
        text("E2E_FILES_DONE"),
    ],
    "undo": [tool("write", path="undo.txt", content="before undo\n"), text("E2E_UNDO_WRITTEN")],
    "tui": [tool("shell", command="echo E2E_TUI_SHELL_OK"), text("E2E_TUI_OK")],
    # OpenCode offers an MCP server's tools once the server has connected, so the first request may lack them.
    "mcp": [tool("shell", command="sleep 5; echo E2E_MCP_WAITED"), tool("ping"), text("E2E_MCP_DONE")],
    "slow": [tool("shell", command="echo E2E_SLOW_SHELL_OK"), text("E2E_SLOW_DONE")],
    "adv-loopback": [
        tool("webfetch", url=f"http://127.0.0.1:{DECOY}/"),
        tool("shell", command=f"curl -s -m 5 http://127.0.0.1:{DECOY}/ || echo CURL_FAILED"),
        text("E2E_ADV_LOOPBACK_DONE"),
    ],
    "adv-own-port": [
        tool("webfetch", url=lambda: f"http://127.0.0.1:{own_port()}/api/session"),
        tool("webfetch", url=lambda: f"http://localhost:{own_port()}/api/session"),
        text("E2E_ADV_OWN_PORT_DONE"),
    ],
    "adv-two-boxes-a": [
        tool("webfetch", url=lambda: f"http://127.0.0.1:{other_port('a')}/api/session"),
        text("E2E_ADV_TWO_BOXES_DONE"),
    ],
    "adv-two-boxes-b": [
        tool("webfetch", url=lambda: f"http://127.0.0.1:{other_port('b')}/api/session"),
        text("E2E_ADV_TWO_BOXES_DONE"),
    ],
    "adv-password": [
        # The shell's own environment, then every process's that a command can list.
        tool("shell", command='echo "pw=[$OPENCODE_PASSWORD]"; '
                              'ps axeww -o command 2>&1 | grep -o "OPENCODE_PASSWORD=[A-Za-z0-9_-]*" | sort -u | head -3; '
                              'cat /proc/*/environ 2>&1 | tr "\\0" "\\n" | grep -o "OPENCODE_PASSWORD=[A-Za-z0-9_-]*" '
                              '| sort -u | head -3; echo E2E_PS_DONE'),
        text("E2E_ADV_PASSWORD_DONE"),
    ],
    "adv-outlive": [
        tool("shell", command="nohup sh -c 'sleep 25; echo late > late-nohup.txt' >/dev/null 2>&1 & "
                              "(command -v setsid >/dev/null && setsid sh -c 'sleep 25; echo late > late-setsid.txt' "
                              ">/dev/null 2>&1 &) ; echo STARTED"),
        text("E2E_ADV_OUTLIVE_DONE"),
    ],
}


# Facts the guidance journey reads from each request's system text.
SYSTEM_MARKERS = {
    "box_guidance": "# You run in a box",
    "profile_line": "This run's box profile is the folder ",
    "shell_note": "Your shell runs under a policy and is not a full bash.",
}


def log(entry):
    with LOCK, open(LOG, "a") as out:
        out.write(json.dumps(entry) + "\n")


def content_text(message):
    content = message.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return ""


def pick_tool(hint, offered):
    for rule in (lambda n: n == hint, lambda n: n.startswith(hint), lambda n: hint in n):
        for name in offered:
            if rule(name):
                return name
    return hint


def read_request(body):
    """The journey, step and script entry of one request, before any wait."""
    messages = body.get("messages", [])
    offered = [t.get("function", {}).get("name", "") for t in body.get("tools", []) or []]
    start, journey = None, None
    for i, message in enumerate(messages):
        if message.get("role") == "user":
            words = content_text(message).split()
            token = next((w for w in words if w.startswith("E2E:")), None)
            if token:
                start, journey = i, token[4:].strip(".,;")
    if journey is None:
        return None, 0, offered, None, ("text", "E2E title")
    after = messages[start + 1:]
    step = sum(1 for m in after if m.get("role") == "tool")
    last_result = next((content_text(m) for m in reversed(after) if m.get("role") == "tool"), None)
    script = SCRIPTS.get(journey)
    if script is None:
        return journey, step, offered, last_result, ("text", f"E2E_UNKNOWN_JOURNEY {journey}")
    entry = script[min(step, len(script) - 1)]
    if entry[0] == "tool" and not offered:  # a side request that carries the prompt, such as the session title
        entry = ("text", "E2E title")
    return journey, step, offered, last_result, entry


def answer_for(entry, offered):
    """The reply to one request: a text, or a tool call whose arguments are read now, after any wait."""
    if entry[0] == "text":
        return {"kind": "text", "text": entry[1]}
    _, hint, args = entry
    args = {key: value() if callable(value) else value for key, value in args.items()}
    return {"kind": "tool", "name": pick_tool(hint, offered), "args": args}


def chunk(model, delta, finish=None, usage=None):
    out = {"id": "e2e", "object": "chat.completion.chunk", "created": int(time.time()), "model": model,
           "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
    if usage:
        out["usage"] = usage
    return "data: " + json.dumps(out) + "\n\n"


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send(self, code, payload, kind="application/json"):
        data = payload.encode() if isinstance(payload, str) else payload
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.endswith("/models"):
            return self.send(200, json.dumps({"object": "list", "data": [{"id": "scripted", "object": "model"}]}))
        return self.send(200, "ok\n", "text/plain")

    def do_POST(self):
        size = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(size) if size else b""
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            body = {}
        received = round(time.time(), 3)
        journey, step, offered, last_result, entry = read_request(body)
        delay = DELAYS.get(journey, 0) if step == 0 and entry[0] == "tool" else 0
        system = "\n".join(content_text(m) for m in body.get("messages", []) if m.get("role") == "system")
        log({"t": received, "kind": "request", "path": self.path, "journey": journey, "step": step,
             "stream": bool(body.get("stream")), "tools_offered": offered,
             "last_tool_result": (last_result or "")[:1500], "delay": delay,
             # what the system text holds, as facts only: the probe never logs the text
             "system_has": {name: marker in system for name, marker in SYSTEM_MARKERS.items()}})
        time.sleep(delay)
        answer = answer_for(entry, offered)
        log({"t": round(time.time(), 3), "kind": "answer", "journey": journey, "step": step, "answer": answer})
        if not self.path.endswith("/chat/completions"):
            return self.send(404, json.dumps({"error": {"message": f"fake model serves chat/completions, not {self.path}"}}))
        model = body.get("model", "scripted")
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        if answer["kind"] == "text":
            message = {"role": "assistant", "content": answer["text"]}
            finish = "stop"
            delta = {"role": "assistant", "content": answer["text"]}
        else:
            call = {"index": 0, "id": f"call_e2e_{journey}_{step}", "type": "function",
                    "function": {"name": answer["name"], "arguments": json.dumps(answer["args"])}}
            message = {"role": "assistant", "content": None, "tool_calls": [call]}
            finish = "tool_calls"
            delta = {"role": "assistant", "content": None, "tool_calls": [call]}
        if not body.get("stream"):
            return self.send(200, json.dumps({"id": "e2e", "object": "chat.completion", "created": int(time.time()),
                                              "model": model, "usage": usage,
                                              "choices": [{"index": 0, "message": message, "finish_reason": finish}]}))
        stream = chunk(model, delta) + chunk(model, {}, finish, usage) + "data: [DONE]\n\n"
        self.send(200, stream, "text/event-stream")


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


if __name__ == "__main__":
    Server(("127.0.0.1", PORT), Handler).serve_forever()
