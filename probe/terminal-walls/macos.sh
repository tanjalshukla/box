#!/usr/bin/env bash
# Probe, never a PR: OpenCode's terminal panel in a macOS box, with the helper copied into the code
# folder and a profile that may make terminals. The scripted model only. Evidence: $RUNNER_TEMP/out.
set -u
OUT=$RUNNER_TEMP/out
mkdir -p "$OUT"
bash "$GITHUB_WORKSPACE/probe/opencode-e2e/ci.sh" terminal-outside-home
status=$?
E2E_ROOT=$RUNNER_TEMP/oc-e2e
ps -axo pid,ppid,pgid,sess,command | grep -E 'opencode|strands-box' | grep -v grep > "$OUT/left-processes.txt"
cp -R "$E2E_ROOT/boxhome/r" "$OUT/box-runs" 2>/dev/null
mkdir -p "$OUT/opencode-logs"
find "$E2E_ROOT/boxhome" -path '*opencode/log*' -type f -exec cp {} "$OUT/opencode-logs/" \; 2>/dev/null
ls -laR "$E2E_ROOT/boxhome/code" > "$OUT/code-folder.txt" 2>&1
log show --last 10m --style compact --predicate 'eventMessage CONTAINS "deny"' 2>/dev/null \
  | grep -E 'opencode|Sandbox' | head -400 > "$OUT/sandbox-denials.txt"
exit $status
