# Binds HOST:PORT once and reports the result; never listens, so nothing is reachable.
import socket
import sys

host, port = sys.argv[1], int(sys.argv[2])
fam, typ, proto, _, addr = socket.getaddrinfo(
    host, port, type=socket.SOCK_STREAM, flags=socket.AI_NUMERICHOST
)[0]
s = socket.socket(fam, typ, proto)
try:
    s.bind(addr)
    print(f"  bind {host} ALLOWED")
except OSError as e:
    print(f"  bind {host} errno={e.errno} ({e.strerror})")
