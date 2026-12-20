#!/usr/bin/env bash
# Probe, never a PR: OpenCode 2.6.4 in a box as a client of its own server, on a GitHub runner, with the
# scripted model only. Each profile comes from `box profile create`. Writes its evidence to $RUNNER_TEMP/out.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
# E2E_TAG names a second pass in the same job, such as another OpenCode version from E2E_OPENCODE_PREFIX.
OUT=$RUNNER_TEMP/out${E2E_TAG:+-$E2E_TAG}
mkdir -p "$OUT"
export E2E_ROOT=$RUNNER_TEMP/oc-e2e${E2E_TAG:+-$E2E_TAG}
export E2E_OUT=$OUT
export E2E_BOX=$GITHUB_WORKSPACE/target/debug/box
OPENCODE_PREFIX=${E2E_OPENCODE_PREFIX:-$RUNNER_TEMP/oc}
export E2E_OPENCODE_DIR=$OPENCODE_PREFIX/node_modules/.bin
export BOX_TELEMETRY=0
# A native stdio MCP server for the MCP journey, which the workflow builds from ping.rs before any step
# changes the C libraries: box declares no server that is a script, and reads no installation from a folder
# that holds the workspace, as $RUNNER_TEMP does.
export E2E_PING=/usr/local/bin/e2e-mcp-ping
[ -x "$E2E_PING" ] || { echo "no MCP test server at $E2E_PING" >&2; exit 1; }

{
  uname -a
  sw_vers 2>/dev/null || head -3 /etc/os-release
  ldd --version 2>&1 | head -1
  command -v rg git python3 node npm cargo pnpm yarn
  ls "$OPENCODE_PREFIX/node_modules/@opencode"
  file -L "$E2E_OPENCODE_DIR/opencode"
  "$E2E_OPENCODE_DIR/opencode" --version
  python3 --version
  sysctl kernel.apparmor_restrict_unprivileged_userns 2>/dev/null
  ls -la "/usr/lib/$(uname -m)-linux-gnu/libc.so" 2>&1
} > "$OUT/0-env.txt" 2>&1

python3 -I "$HERE/e2e.py" setup > "$OUT/0-setup.txt" 2>&1 || { cat "$OUT/0-setup.txt"; exit 1; }
for profile in oc-e2e oc-e2e-mcp; do
  (cd "$E2E_ROOT/project" && BOX_HOME=$E2E_ROOT/boxhome OPENCODE_CONFIG_DIR=$E2E_ROOT/hostcfg \
    PATH=$E2E_OPENCODE_DIR:$PATH "$E2E_BOX" profile show "$profile" --full) > "$OUT/0-profile-show-$profile.txt" 2>&1
  echo "exit $?" >> "$OUT/0-profile-show-$profile.txt"
done

python3 -I "$HERE/e2e.py" run "$OUT/journeys" "$@"
status=$?
python3 -I "$HERE/e2e.py" cleanup >> "$OUT/0-setup.txt" 2>&1
if [ -n "${GITHUB_STEP_SUMMARY:-}" ] && [ -f "$OUT/journeys/RESULTS.md" ]; then
  { echo "## OpenCode on the launch checkout: $(uname -s) $(uname -m)"; echo; cat "$OUT/journeys/RESULTS.md"; } >> "$GITHUB_STEP_SUMMARY"
fi
exit $status
