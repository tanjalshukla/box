#!/usr/bin/env bash
# Probe, never a PR: OpenCode's terminal panel in a Linux box, with the helper copied into the code
# folder, under strace. The scripted model only. Evidence: $RUNNER_TEMP/out.
set -u
OUT=$RUNNER_TEMP/out
mkdir -p "$OUT"
export E2E_ROOT=$RUNNER_TEMP/oc-e2e
export E2E_BOX=$GITHUB_WORKSPACE/target/debug/box
export E2E_OPENCODE_DIR=$RUNNER_TEMP/oc/node_modules/.bin
export E2E_POLICY=$GITHUB_WORKSPACE/resources/policies/scoped/policy.dw
export BOX_TELEMETRY=0
E2E=$GITHUB_WORKSPACE/probe/opencode-e2e/e2e.py
{ uname -a; head -3 /etc/os-release; "$E2E_OPENCODE_DIR/opencode" --version; } > "$OUT/0-env.txt" 2>&1
python3 -I "$E2E" setup > "$OUT/0-setup.txt" 2>&1 || { cat "$OUT/0-setup.txt"; exit 1; }
strace -f -qq -e trace=execve,openat,ioctl,socket,bind,connect,setsid -e signal=none \
  -o "$RUNNER_TEMP/strace-panel.txt" python3 -I "$E2E" run "$OUT/panel" terminal > "$OUT/panel.txt" 2>&1
echo "e2e exit $?" >> "$OUT/panel.txt"
grep -E 'opencode-pty|ptmx|/dev/pts|TIOC|setsid|AF_UNIX|sun_path' "$RUNNER_TEMP/strace-panel.txt" \
  | grep -v ENOENT.*node_modules | head -600 > "$OUT/strace-panel-calls.txt"
wc -l < "$RUNNER_TEMP/strace-panel.txt" > "$OUT/strace-size.txt"
grep -E 'execve\(' "$RUNNER_TEMP/strace-panel.txt" | grep -v -E '"/(usr/)?s?bin/(git|rg)' | head -300 > "$OUT/strace-execve.txt"
gzip -c "$RUNNER_TEMP/strace-panel.txt" > "$OUT/strace-panel.txt.gz"
python3 -I "$E2E" cleanup >> "$OUT/0-setup.txt" 2>&1
ps -eo pid,ppid,pgid,sid,cmd | grep -E 'opencode|strands-box' | grep -v grep > "$OUT/left-processes.txt"
cp -R "$E2E_ROOT/boxhome/r" "$OUT/box-runs" 2>/dev/null
mkdir -p "$OUT/opencode-logs"
find "$E2E_ROOT/boxhome" -path '*opencode/log*' -type f -exec cp {} "$OUT/opencode-logs/" \; 2>/dev/null
ls -laR "$E2E_ROOT/boxhome/code" > "$OUT/code-folder.txt" 2>&1
