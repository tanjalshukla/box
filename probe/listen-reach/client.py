# Connects to HOST:PORT, retrying while nothing listens, and prints what it receives.
import socket
import sys
import time

host, port = sys.argv[1], int(sys.argv[2])
fam, typ, proto, _, addr = socket.getaddrinfo(
    host, port, type=socket.SOCK_STREAM, flags=socket.AI_NUMERICHOST
)[0]
for _ in range(30):
    s = socket.socket(fam, typ, proto)
    s.settimeout(3)
    try:
        s.connect(addr)
    except ConnectionRefusedError:
        s.close()
        time.sleep(0.1)
        continue
    except OSError as e:
        print(f"  client: connect error errno={e.errno}")
        sys.exit(0)
    try:
        print(f"  client: connected to {host}, received {s.recv(16)!r}")
    except OSError as e:
        print(f"  client: connected to {host}, then {type(e).__name__}: {e}")
    sys.exit(0)
print(f"  client: nothing listened on {host}")
