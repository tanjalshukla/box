# The design "the box opens the listener and holds the rest of P", with a Python agent:
# the box listens on 127.0.0.1:P, binds 0.0.0.0:P and [::]:P without listening, and hands the
# listener to a sandboxed agent whose profile keeps only the inbound rule and refuses address reuse.
import os
import socket
import subprocess
import sys
import time

lan = sys.argv[1] if len(sys.argv) > 1 else ""
here = os.path.dirname(os.path.abspath(__file__))
served = socket.socket()
served.bind(("127.0.0.1", 0))
served.listen(16)
port = served.getsockname()[1]
guards = []
for fam, host in ((socket.AF_INET, "0.0.0.0"), (socket.AF_INET6, "::")):
    g = socket.socket(fam, socket.SOCK_STREAM)
    g.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    if fam == socket.AF_INET6:
        g.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
    g.bind((host, port))
    guards.append(g)
profile = os.path.join(os.environ["TMPDIR"], f"guard-{port}.sb")
with open(profile, "w") as f:
    f.write(
        "(version 1)\n(allow default)\n(deny network*)\n"
        f'(allow network-inbound (local tcp "localhost:{port}"))\n'
        "(deny socket-option-set (socket-option-name SO_REUSEADDR))\n"
        "(deny socket-option-set (socket-option-name SO_REUSEPORT))\n"
    )
fd = served.fileno()
os.set_inheritable(fd, True)
hosts = ["0.0.0.0", "::", "127.0.0.1", "::1", "::ffff:127.0.0.1"] + ([lan, "::ffff:" + lan] if lan else [])
agent = subprocess.Popen(
    ["sandbox-exec", "-f", profile, sys.executable, "-I", os.path.join(here, "guard_agent.py"), str(fd), str(port)] + hosts,
    pass_fds=(fd,),
)
served.close()
time.sleep(1.0)
c = socket.create_connection(("127.0.0.1", port), timeout=3)
print(f"box: the agent's listener on 127.0.0.1:P answered {c.recv(16)!r}", flush=True)
c.close()
agent.wait()
if lan:
    c = socket.socket()
    c.settimeout(3)
    try:
        c.connect((lan, port))
        print("box: a connection to the network address on P was ACCEPTED (a hole)")
    except OSError as e:
        print(f"box: a connection to the network address on P: {type(e).__name__} errno={e.errno}")
