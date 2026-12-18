#!/usr/bin/env bash
# A private devpts instance in an unprivileged user and mount namespace, outside Box. Never run as root.
set -u
echo "uid $(id -u); apparmor_restrict_unprivileged_userns=$(sysctl -n kernel.apparmor_restrict_unprivileged_userns 2>/dev/null)"
# One terminal on the host first, so the host's /dev/pts has an entry of its own.
python3 -I -c 'import os,time,sys; m,s=os.openpty(); print("host terminal:", os.ttyname(s), "rdev", os.major(os.fstat(s).st_rdev), os.minor(os.fstat(s).st_rdev), flush=True); time.sleep(40)' &
host=$!
sleep 1
echo "host /dev/pts: $(ls /dev/pts | tr '\n' ' ')"
echo "host /dev/pts device: $(stat -c %d /dev/pts)"
unshare --user --map-root-user --mount --propagation private bash -c '
  echo "in the namespace: uid $(id -u) (mapped), cap check:"
  mount -t devpts -o newinstance,ptmxmode=0666,mode=0620 devpts /dev/pts && echo "mount devpts on /dev/pts: OK" || echo "mount devpts: FAILED $?"
  mount --bind /dev/pts/ptmx /dev/ptmx && echo "bind /dev/pts/ptmx over /dev/ptmx: OK" || echo "bind ptmx: FAILED $?"
  echo "private /dev/pts before: $(ls /dev/pts | tr "\n" " ")"
  echo "private /dev/pts device: $(stat -c %d /dev/pts)"
  python3 -I -c "
import os
m, s = os.openpty()
st = os.fstat(s)
print(\"private terminal:\", os.ttyname(s), \"rdev\", os.major(st.st_rdev), os.minor(st.st_rdev), flush=True)
os.write(m, b\"ping\\n\"); print(\"read through it:\", os.read(s, 16), flush=True)
print(\"private /dev/pts while open:\", sorted(os.listdir(\"/dev/pts\")), flush=True)
"
'
echo "unshare exit $?"
echo "host /dev/pts after: $(ls /dev/pts | tr '\n' ' ')"
kill $host 2>/dev/null
