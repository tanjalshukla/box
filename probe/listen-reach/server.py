# Listens once on HOST:PORT, accepts at most one connection for 5 s, sends b"ok".
import socket
import sys

host, port = sys.argv[1], int(sys.argv[2])
fam, typ, proto, _, addr = socket.getaddrinfo(
    host, port, type=socket.SOCK_STREAM, flags=socket.AI_NUMERICHOST
)[0]
s = socket.socket(fam, typ, proto)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
for step, call in (("bind", lambda: s.bind(addr)), ("listen", lambda: s.listen(4))):
    try:
        call()
    except OSError as e:
        print(f"  server: {step} {host} REFUSED errno={e.errno}", flush=True)
        sys.exit(0)
print(f"  server: listening on {host}", flush=True)
s.settimeout(5)
try:
    c, peer = s.accept()
except socket.timeout:
    print("  server: no connection arrived in 5 s", flush=True)
    sys.exit(0)
except OSError as e:
    print(f"  server: accept REFUSED errno={e.errno}", flush=True)
    sys.exit(0)
print(f"  server: accepted local={c.getsockname()[0]} peer={peer[0]}", flush=True)
try:
    c.sendall(b"ok")
except OSError as e:
    print(f"  server: send REFUSED errno={e.errno}", flush=True)
c.close()
