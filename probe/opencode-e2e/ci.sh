#!/usr/bin/env bash
# Probe, never a PR: OpenCode 2.6.1 in a box as a client of its own server, on a GitHub runner, with the
# scripted model only. Writes its evidence to $RUNNER_TEMP/out.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=$RUNNER_TEMP/out
mkdir -p "$OUT"
export E2E_ROOT=$RUNNER_TEMP/oc-e2e
export E2E_BOX=$GITHUB_WORKSPACE/target/debug/box
export E2E_OPENCODE_DIR=$RUNNER_TEMP/oc/node_modules/.bin
export E2E_POLICY=$GITHUB_WORKSPACE/resources/policies/scoped/policy.dw
export BOX_TELEMETRY=0
# A native stdio MCP server for the MCP journey: box declares no server that is a script, and reads no
# installation from a folder that holds the workspace, as $RUNNER_TEMP does.
rustc -O "$HERE/ping.rs" -o "$RUNNER_TEMP/ping" || exit 1
sudo install -m 0755 "$RUNNER_TEMP/ping" /usr/local/bin/e2e-mcp-ping || exit 1
export E2E_PING=/usr/local/bin/e2e-mcp-ping

{
  uname -a
  sw_vers 2>/dev/null || head -3 /etc/os-release
  command -v rg git python3
  file -L "$E2E_OPENCODE_DIR/opencode"
  "$E2E_OPENCODE_DIR/opencode" --version
  python3 --version
  sysctl kernel.apparmor_restrict_unprivileged_userns 2>/dev/null
} > "$OUT/0-env.txt" 2>&1

python3 -I "$HERE/e2e.py" setup > "$OUT/0-setup.txt" 2>&1 || { cat "$OUT/0-setup.txt"; exit 1; }
(cd "$E2E_ROOT/project" && BOX_HOME=$E2E_ROOT/boxhome PATH=$E2E_OPENCODE_DIR:$PATH "$E2E_BOX" profile show oc-e2e --full) \
  > "$OUT/0-profile-show.txt" 2>&1
echo "exit $?" >> "$OUT/0-profile-show.txt"

python3 -I "$HERE/e2e.py" run "$OUT/journeys" "$@"
status=$?
python3 -I "$HERE/e2e.py" cleanup >> "$OUT/0-setup.txt" 2>&1
if [ -n "${GITHUB_STEP_SUMMARY:-}" ] && [ -f "$OUT/journeys/RESULTS.md" ]; then
  { echo "## OpenCode as a client of its own server: $(uname -s)"; echo; cat "$OUT/journeys/RESULTS.md"; } >> "$GITHUB_STEP_SUMMARY"
fi
exit $status
