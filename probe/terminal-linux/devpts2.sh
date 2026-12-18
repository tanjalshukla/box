#!/usr/bin/env bash
# A private devpts instance, outside Box, in an unprivileged user and mount namespace: which mount options a
# terminal needs, and whether a program with no capabilities, as in a box, can open one. Never run as root.
set -u
echo "uid $(id -u); apparmor_restrict_unprivileged_userns=$(sysctl -n kernel.apparmor_restrict_unprivileged_userns 2>/dev/null)"
python3 -I -c 'import os,time; m,s=os.openpty(); print("host terminal:", os.ttyname(s), flush=True); time.sleep(60)' &
host=$!
sleep 1
echo "host /dev/pts: $(ls /dev/pts | tr '\n' ' ')"
cat > "$RUNNER_TEMP/opener.py" <<'PY'
import errno, os, sys
try:
    m, s = os.openpty()
    os.write(m, b"ping\n")
    print("  openpty:", os.ttyname(s), "read:", os.read(s, 16), "| /dev/pts:", sorted(os.listdir("/dev/pts")), flush=True)
except OSError as e:
    print(f"  openpty: errno={e.errno} {errno.errorcode.get(e.errno)} ({e.strerror})", flush=True)
for name in sys.argv[1:]:
    try:
        os.close(os.open(name, os.O_RDWR | os.O_NOCTTY)); print(f"  open {name}: opened", flush=True)
    except OSError as e:
        print(f"  open {name}: errno={e.errno} {errno.errorcode.get(e.errno)} ({e.strerror})", flush=True)
PY
hostpty=$(ls /dev/pts | grep -E '^[0-9]+$' | tail -1)
nocaps="setpriv --bounding-set=-all --inh-caps=-all --securebits=+noroot,+noroot_locked --"
for opts in "newinstance,ptmxmode=0666,mode=0620" "newinstance,mode=0620" "newinstance,ptmxmode=0666,mode=0620,nodev"; do
  echo "== devpts -o $opts"
  unshare --user --map-root-user --mount --propagation private bash -c "
    mount -t devpts -o $opts devpts /dev/pts || { echo '  mount devpts: FAILED'; exit 0; }
    mount --bind /dev/pts/ptmx /dev/ptmx || echo '  bind ptmx: FAILED'
    echo '  with the namespace root capabilities:'; python3 -I $RUNNER_TEMP/opener.py /dev/pts/$hostpty
    echo '  with every capability dropped, as in a box:'; $nocaps python3 -I $RUNNER_TEMP/opener.py
  "
done
kill $host 2>/dev/null
