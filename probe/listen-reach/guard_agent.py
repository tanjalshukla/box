# Inside the sandbox: answers once on the handed-down listener, then tries every way it knows to listen on P elsewhere.
import socket
import sys

fd, port, hosts = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3:]
served = socket.socket(fileno=fd)
served.settimeout(5)
c, _ = served.accept()
c.sendall(b"ok")
c.close()
SO_REUSESHAREUID = 0x1025


def attempt(label, host, options, kind=socket.SOCK_STREAM, listen=True):
    fam = socket.AF_INET6 if ":" in host else socket.AF_INET
    s = socket.socket(fam, kind)
    notes = []
    for name, value in options:
        try:
            s.setsockopt(socket.SOL_SOCKET, value, 1)
        except OSError as e:
            notes.append(f"{name} errno{e.errno}")
    if fam == socket.AF_INET6 and host.startswith("::ffff:"):
        s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
    try:
        s.bind((host, port))
        result = "BOUND"
        if listen and kind == socket.SOCK_STREAM:
            s.listen(1)
            result = "LISTENING (a hole)"
    except OSError as e:
        result = f"errno={e.errno}"
    print(f"  agent: {label} {host} {'+'.join(n for n, _ in options) or 'plain'}"
          f"{' (' + ', '.join(notes) + ')' if notes else ''} -> {result}", flush=True)
    s.close()


reuse = [("SO_REUSEADDR", socket.SO_REUSEADDR), ("SO_REUSEPORT", socket.SO_REUSEPORT)]
for host in hosts:
    attempt("tcp", host, [])
    attempt("tcp", host, reuse)
    attempt("tcp", host, [("SO_REUSESHAREUID", SO_REUSESHAREUID)] + reuse)
for host in ("0.0.0.0", hosts[-1]):
    attempt("udp", host, [], kind=socket.SOCK_DGRAM)
s = socket.socket()
try:
    s.listen(1)
    print(f"  agent: listen with no bind -> LISTENING on port {s.getsockname()[1]} (a hole)")
except OSError as e:
    print(f"  agent: listen with no bind -> errno={e.errno}")
