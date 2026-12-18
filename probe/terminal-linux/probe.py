# Opens a pseudo-terminal the ways a program does, and prints each result; run in a box and outside one.
import errno
import os


def show(label, fn):
    try:
        print(f"{label}: OK {fn()}", flush=True)
    except OSError as e:
        print(f"{label}: errno={e.errno} {errno.errorcode.get(e.errno, '?')} ({e.strerror})", flush=True)
    except Exception as e:  # an import the box refuses, for one
        print(f"{label}: {type(e).__name__}: {e}", flush=True)


def open_close(path):
    fd = os.open(path, os.O_RDWR | os.O_NOCTTY)
    os.close(fd)
    return "opened"


def openpty_names():
    master, slave = os.openpty()
    name = os.ttyname(slave)
    os.write(master, b"ping\n")
    echoed = os.read(slave, 16)
    os.close(master)
    os.close(slave)
    return f"slave {name}, read through it: {echoed!r}"


print("uid", os.getuid(), "pid", os.getpid(), flush=True)
show("listdir /dev", lambda: sorted(os.listdir("/dev")))
show("stat /dev/ptmx", lambda: oct(os.stat("/dev/ptmx").st_mode))
show("listdir /dev/pts", lambda: sorted(os.listdir("/dev/pts")))
show("open /dev/ptmx", lambda: open_close("/dev/ptmx"))
show("open /dev/pts/ptmx", lambda: open_close("/dev/pts/ptmx"))
show("os.openpty()", openpty_names)
def pty_openpty():
    import pty
    master, slave = pty.openpty()
    os.close(master)
    os.close(slave)
    return "opened"


show("pty.openpty()", pty_openpty)
try:
    with open("/proc/self/mountinfo") as f:
        rows = [line.split(" - ")[0].split()[4] + " " + line.split(" - ")[1].split()[0] for line in f]
    print("mounts under /dev:", [r for r in rows if r.startswith("/dev")], flush=True)
except OSError as e:
    print("mountinfo:", e, flush=True)
