#!/usr/bin/env python3
"""Drive a full-screen program in a pseudo-terminal: send keys on a schedule, quit with Ctrl-C, and time how long
the program takes to exit by itself. Prints one JSON line.

usage: python3 -I tui_drive.py OUT CWD 'DELAY:KEYS' ... -- COMMAND...
KEYS use Python escapes: \\r Enter, \\x1b Escape, \\x03 Ctrl-C. A step with no keys only waits.
env:   TUI_QUIT_GAP  seconds to wait for the exit after each Ctrl-C before the next (default 2)
"""
import fcntl
import json
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import time

out, cwd = sys.argv[1], sys.argv[2]
sep = sys.argv.index("--")
steps = []
for s in sys.argv[3:sep]:
    delay, _, keys = s.partition(":")
    steps.append((float(delay), keys.encode().decode("unicode_escape").encode("latin1")))
cmd = sys.argv[sep + 1:]
pid, fd = pty.fork()
if pid == 0:
    os.chdir(cwd)
    os.environ["TERM"] = "xterm-256color"
    os.execvp(cmd[0], cmd)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
buf = bytearray()
status = {"exited": None}


def pump(seconds):
    end = time.time() + seconds
    while time.time() < end:
        r, _, _ = select.select([fd], [], [], 0.2)
        if r:
            try:
                data = os.read(fd, 65536)
            except OSError:
                data = b""
            if data:
                buf.extend(data)
        done, code = os.waitpid(pid, os.WNOHANG)
        if done:
            status["exited"] = code
            return False
    return True


alive = True
for delay, keys in steps:
    alive = pump(delay)
    if not alive:
        break
    if keys:
        os.write(fd, keys)
        buf.extend(b"\n[[sent %r]]\n" % keys)
info = {"alive_before_quit": alive}
gap = float(os.environ.get("TUI_QUIT_GAP", "2"))
if alive:
    quit_at = time.time()
    info["quit_at"] = round(quit_at, 3)
    info["ctrl_c_at"] = []
    for _ in range(2):
        try:
            os.write(fd, b"\x03")
        except OSError:
            break
        info["ctrl_c_at"].append(round(time.time(), 3))
        buf.extend(b"\n[[sent Ctrl-C]]\n")
        if not pump(gap):
            break
    if status["exited"] is None:
        pump(330)
    info["exit_after_quit_secs"] = round(time.time() - quit_at, 1) if status["exited"] is not None else None
    if status["exited"] is None:
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.kill(pid, sig)
            except OSError:
                pass
            pump(3)
info["exit_status"] = status["exited"]
open(out, "wb").write(bytes(buf))
plain = re.sub(rb"\x1b\[[0-9;?<>=]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[()][0-9A-B]|\x1b[=>PX^_]", b"", bytes(buf))
open(out + ".plain.txt", "w").write(plain.decode("utf-8", "replace"))
info["bytes"] = len(buf)
print(json.dumps(info))
