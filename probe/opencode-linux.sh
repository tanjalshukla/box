#!/usr/bin/env bash
# Probe, never a PR: does OpenCode 2.6.1's CLI start in a box on Linux?
set -u
OUT=$RUNNER_TEMP/out
mkdir -p "$OUT"
export BOX_HOME=$RUNNER_TEMP/boxhome
export PATH=$RUNNER_TEMP/oc/node_modules/.bin:$PATH
BOX=$GITHUB_WORKSPACE/target/debug/box
P=$RUNNER_TEMP/project
mkdir -p "$P" && cd "$P" && git init -q && echo hi > README.md

{
  uname -a; head -3 /etc/os-release
  command -v opencode rg git
  file -L "$(command -v opencode)"
  opencode --version
  sysctl kernel.apparmor_restrict_unprivileged_userns 2>/dev/null
} > "$OUT/0-env.txt" 2>&1

mkdir -p "$BOX_HOME/profiles/opencode"
cat > "$BOX_HOME/profiles/opencode/profile.toml" <<'TOML'
packs = ["@box/opencode", "@box/git", "@box/rg"]
policies = ["policy.dw"]

[project]
access = "write"
TOML
cat > "$BOX_HOME/profiles/opencode/policy.dw" <<'DW'
// No network permit: a model call must be refused, which shows the run got past its server start.
@id("shell_commands")
permit (principal, action == Box::Action::"shell:exec", resource);

@id("dev_null")
permit (principal, action in [Box::Action::"fs:read", Box::Action::"fs:write"], resource)
when { context.input.path == "/dev/null" };
DW
"$BOX" profile show opencode > "$OUT/0-profile-show.txt" 2>&1
echo "exit $?" >> "$OUT/0-profile-show.txt"

latest_run() { ls -td "$BOX_HOME"/r/b-* 2>/dev/null | head -1; }
collect() {
  local name=$1 r
  r=$(latest_run)
  [ -n "$r" ] || return 0
  "$BOX" runs history "$(basename "$r")" > "$OUT/$name.history" 2>&1
  mkdir -p "$OUT/$name.run"
  find "$r" -maxdepth 5 -type f \( -name '*.jsonl' -o -name 'box.toml' -o -name 'policy.dw' \) \
    -exec cp {} "$OUT/$name.run/" \; 2>/dev/null
}
step() {
  local name=$1 secs=$2
  shift 2
  echo "== $name: box run opencode -- $*"
  timeout -k 5 "$secs" "$BOX" run opencode -- "$@" > "$OUT/$name.out" 2> "$OUT/$name.err" < /dev/null
  echo "exit $?" >> "$OUT/$name.err"
  collect "$name"
}

step 1-version 60 --version
step 2-run-default 120 run --print-logs "say hi"
step 3-run-standalone 120 run --standalone --print-logs "say hi"

# A server in one box, and a client in a second box, which has its own loopback.
timeout -k 5 60 "$BOX" run opencode -- serve --port 4096 --print-logs > "$OUT/4-serve.out" 2> "$OUT/4-serve.err" < /dev/null &
SERVE=$!
sleep 20
step 5-client-other-box 60 run --server http://127.0.0.1:4096 --print-logs "say hi"
wait "$SERVE"; echo "exit $?" >> "$OUT/4-serve.err"
r=$(ls -td "$BOX_HOME"/r/b-* | sed -n 2p); [ -n "$r" ] && "$BOX" runs history "$(basename "$r")" > "$OUT/4-serve.history" 2>&1

# The full-screen interface, in a pseudo-terminal.
( sleep 30 ) | timeout -k 5 40 script -qfec "$BOX run opencode" "$OUT/6-tui.typescript" > /dev/null 2>&1
echo "exit $?" > "$OUT/6-tui.exit"
collect 6-tui

cp -r "$BOX_HOME/storage/opencode/default/agent/data/opencode/log" "$OUT/opencode-logs" 2>/dev/null
ls -la "$BOX_HOME/storage/opencode/default/agent/tmp" > "$OUT/storage-tmp.txt" 2>&1
exit 0
