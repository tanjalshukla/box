#!/bin/bash
# Measures where Box's macOS listen grant lets a sandboxed program listen, and who then reaches it.
# The profile holds the two rules Box Core writes for a listen port, under (deny network*).
set -u
here=$(cd "$(dirname "$0")" && pwd)
iface=$(route -n get default 2>/dev/null | awk '/interface:/{print $2}')
v4=$(ipconfig getifaddr "$iface" 2>/dev/null || true)
v6=$(ifconfig "$iface" 2>/dev/null | awk '/inet6 / && $2 !~ /^fe80/ {print $2; exit}')
echo "macOS $(sw_vers -productVersion) $(uname -m), python $(python3 -I -c 'import platform; print(platform.python_version())')"
echo "default interface $iface: IPv4 $([ -n "$v4" ] && echo yes || echo no), global IPv6 $([ -n "$v6" ] && echo yes || echo no)"
/usr/libexec/ApplicationFirewall/socketfilterfw --getglobalstate
echo

label() { sed -e "s/${v4:-NO-V4}/<$iface IPv4>/g" -e "s/${v6:-NO-V6}/<$iface IPv6>/g"; }
port() { python3 -I -c 'import random; print(random.randint(40000, 59000))'; }

# One case: PROFILE (none = no sandbox) LISTEN_HOST CONNECT_HOST.
reach() {
  local p
  p=$(port)
  echo "case: profile=$1, listen on $2, connect to $3" | label
  if [ "$1" = none ]; then
    python3 -I "$here/server.py" "$2" "$p" &
  else
    sh "$here/profile.sh" "$1" "$p" > "$TMPDIR/reach-$p.sb"
    sandbox-exec -f "$TMPDIR/reach-$p.sb" python3 -I "$here/server.py" "$2" "$p" &
  fi
  local server=$!
  python3 -I "$here/client.py" "$3" "$p"
  wait "$server"
  echo
}

# Bind only, never listen: which local addresses the rule admits.
binds() {
  local p
  p=$(port)
  sh "$here/profile.sh" "$1" "$p" > "$TMPDIR/bind-$p.sb"
  echo "binds under profile=$1"
  for h in 127.0.0.1 0.0.0.0 ::1 :: 192.0.2.1 ${v4:+"$v4"} ${v6:+"$v6"}; do
    sandbox-exec -f "$TMPDIR/bind-$p.sb" python3 -I "$here/bindonly.py" "$h" "$p" | label
  done
  echo
}

binds both
reach none 127.0.0.1 127.0.0.1
reach both 127.0.0.1 127.0.0.1
reach bind-only 127.0.0.1 127.0.0.1
reach inbound-only 127.0.0.1 127.0.0.1
reach require-local-remote 127.0.0.1 127.0.0.1
if [ -n "$v4" ]; then
  reach none 0.0.0.0 "$v4"
  reach both 0.0.0.0 "$v4"
  reach both "$v4" "$v4"
  reach inbound-only 0.0.0.0 "$v4"
  reach both 127.0.0.1 "$v4"
fi
if [ -n "$v6" ]; then
  reach none :: "$v6"
  reach both :: "$v6"
  reach both "$v6" "$v6"
fi

echo "guard design: the box opens the listener and holds the rest of P"
python3 -I "$here/guard.py" "${v4:-}" 2>&1 | label
