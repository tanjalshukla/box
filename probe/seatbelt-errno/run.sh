#!/bin/bash
set -u
D=${1:?a scratch folder}
H=$D/hidden
rm -rf "$H" && mkdir -p "$H" && echo hi > "$H/exists" && echo hi > "$H/granted"
profile() {  # $1 = "" or " (with errno 2)"
  printf '(version 1)\n(allow default)\n(deny file-test-existence (subpath "%s")%s)\n(deny file-read* (subpath "%s")%s)\n(deny file-write* (subpath "%s"))\n(allow file-test-existence file-read* (literal "%s/granted"))\n' "$H" "$1" "$H" "$1" "$H" "$H"
}
profile "" > "$D/plain.sb"
profile " (with errno 2)" > "$D/errno2.sb"
for p in plain errno2; do
  rm -f "$H"/new-*
  echo "== $p"
  /usr/bin/sandbox-exec -f "$D/$p.sb" /usr/bin/python3 -I "$D/scripts/ops.py" "$H" 2>&1
done
echo "== no sandbox"
rm -f "$H"/new-*
/usr/bin/python3 -I "$D/scripts/ops.py" "$H" 2>&1
rm -f "$H"/new-*
sw_vers 2>/dev/null | tr '\n' ' '; echo
