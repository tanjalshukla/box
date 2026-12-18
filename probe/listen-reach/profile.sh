#!/bin/sh
# Writes one Seatbelt profile for port $2 to stdout: $1 = both | bind-only | inbound-only | require-local-remote
port=$2
printf '(version 1)\n(allow default)\n(deny network*)\n'
case "$1" in
  both) printf '(allow network-bind (local tcp "localhost:%s"))\n(allow network-inbound (local tcp "localhost:%s"))\n' "$port" "$port" ;;
  bind-only) printf '(allow network-bind (local tcp "localhost:%s"))\n' "$port" ;;
  inbound-only) printf '(allow network-inbound (local tcp "localhost:%s"))\n' "$port" ;;
  require-local-remote) printf '(allow network-bind (local tcp "localhost:%s"))\n(allow network-inbound (require-all (local tcp "localhost:%s") (remote tcp "localhost:*")))\n' "$port" "$port" ;;
esac
