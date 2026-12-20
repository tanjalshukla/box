# OpenCode in a box (`@box/opencode`)

The `@box/opencode` [pack](../../../docs/cli/how-box-works.md#packs) runs OpenCode in a box, with
its model on Amazon Bedrock or the Anthropic API. Use OpenCode 2.5 or later: the pack is tested with
2.5.1, 2.6.1, and 2.6.4, and OpenCode 1.x doesn't start in a box.

This page covers what's specific to OpenCode. If you haven't used `box` before, start with
[Get started](../../../docs/cli/getting-started.md), and for profiles in general, see
[Profiles](../../../docs/cli/profiles.md).

## Make a profile and run OpenCode

```sh
box profile create opencode
```

This makes a profile named `opencode`. `box` asks you:

1. Which provider OpenCode uses: Amazon Bedrock or the Anthropic API. Bedrock is the default.
2. For Bedrock, the region and how the box signs in ([Sign in](../bedrock/README.md#sign-in)).
   The region starts as `AWS_REGION` if you've set it.
3. Whether to bring in your MCP servers.
4. Which [policy](../../../docs/cli/how-box-works.md#policy) to use.

To give the profile another name, or to skip the provider question, list the packs with `--with`:

```sh
box profile create oc-bedrock --with opencode,bedrock
box profile create oc-anthropic --with opencode,anthropic
```

For the Anthropic API, export your key as `ANTHROPIC_API_KEY` in the terminal you run `box run`
from. The box adds the key to each request, and OpenCode gets a stand-in value, never your key.

Then start OpenCode from your project directory, where it works on your files. Arguments after
`--` go to OpenCode:

```sh
box run opencode
box run opencode -- run "Explain this repository"
```

Sessions stay in the box between runs, so
`box run opencode -- run --continue "Now add the tests"` goes on with the last one.

## Which model OpenCode uses

If you haven't set a model, OpenCode in the box uses Claude Sonnet 5.5 from the profile's
provider: `amazon-bedrock/global.anthropic.claude-sonnet-5-5` on Bedrock, or
`anthropic/claude-sonnet-5-5` on the Anthropic API. A model in your OpenCode settings replaces it,
and a project's `opencode.json` replaces both.

On Bedrock, pick a model whose name starts with `global.`, because every region serves those. The
`/models` picker also lists names with a regional prefix, such as `us.` and `jp.`, but those fail
outside their regions with "The provided model identifier is invalid".

A model you pick with `/models` lasts until you quit: the next `box run` starts on the configured
model again. OpenCode does the same on your machine when your settings name a model.

## What comes into the box

Your OpenCode folder is `OPENCODE_CONFIG_DIR` when you set it, or else `~/.config/opencode`. If
`XDG_CONFIG_HOME` moves it, set `opencode.config` under `[options]` to the full path of that folder,
such as `"/Users/you/.xdg/opencode"`.

The first run brings these into the box from that folder, and each run after it brings in what
you've changed since:

- from `opencode.json`: your model and `small_model`, agents, commands,
  permission rules, tools, and the compaction, snapshot, and file watcher settings;
- from `cli.json`: your theme, keybinds, and the rest of the interface's look;
- your global `AGENTS.md`, and the `agents`, `commands`, `skills`, and `themes` folders;
- Claude Code's `~/.claude/CLAUDE.md` when you have no global `AGENTS.md`, and the skills in
  `~/.claude/skills` and `~/.agents/skills`;
- OpenCode's own switches in your environment, such as `OPENCODE_DISABLE_CLAUDE_CODE`.

Under `[options]`, three options turn parts of this off: `opencode.import-settings = false` for
`opencode.json` and `cli.json`, `opencode.import-skills = false` for the skills, and
`opencode.import-env = false` for the switches. The rest always comes in.

A setting that you change only in the box, such as a theme you pick there, lasts until you change
that setting on your machine. So to run another model in the box only, set `model` in the box's
copy, `~/.strands/box/storage/opencode/default/agent/config/opencode/opencode.jsonc` for the
`opencode` profile.

Some settings don't come in, on purpose: `provider`, because it can hold an API key; `plugin`,
`formatter`, and `lsp` entries, because they install or run programs; `instructions` in your
global settings, because they name paths on your machine; and `share`, because it sends your
sessions out. OpenCode in the box still reads your project's own `opencode.json` and `.opencode/`
folder.

Your global `opencode.jsonc` brings in only its MCP servers. If your settings live there, rename
the file to `opencode.json`: OpenCode reads either name, with or without comments.

## MCP servers

To bring in the MCP servers from your OpenCode settings, answer yes when `box profile create` asks,
or set this in `profile.toml`:

```toml
[options]
opencode.import-mcp = true
```

`box` reads the `mcp` section of `opencode.json` and `opencode.jsonc` in your OpenCode folder.
When `box run` starts, it prints a line for every server it runs, and the reason for any server it
skips. A server runs in a sandbox of its own, where your policy checks every start and every call.

For a remote server, put a reference to the key in its header, not the key itself, such as
`"Authorization": "Bearer {env:GITHUB_TOKEN}"`, and set `GITHUB_TOKEN` in the terminal that runs
`box run`. The agent's copy of your settings never holds the key.

An MCP server in your project's `opencode.json` doesn't start, because the agent can write that
file. To use it in the box, move it to your global settings.

The agent reaches your servers even though `box run opencode -- mcp list` prints "No MCP servers
configured". `opencode mcp list` prints the same on your machine. To check a server, ask OpenCode
to call its tool.

## OpenCode knows it runs in a box

Each run adds the box's guidance to OpenCode's instructions, so when the box blocks something,
OpenCode can name what the box blocked and the change to make in your profile.

## Limitations

- If your settings pick a model from a provider that the profile doesn't include, such as an
  `anthropic/` model in a Bedrock profile or an OpenRouter model, OpenCode can't reach it and
  quietly runs a different one. Check the `> build · <model>` line that OpenCode prints before each
  reply.
- `opencode auth login` in the box saves the key where the agent can read it. Give the key to the
  box instead: `ANTHROPIC_API_KEY`, or Bedrock's sign-in.
- The agent in the box can change `opencode.json`, `opencode.jsonc`, and `.opencode/` in your
  project, and OpenCode on your machine uses them the next time you start it in that project.
  Check them with `git status` and `git diff` first, because a new file shows only in
  `git status`. See
  [The agent can plant code that runs outside the box later](../../../docs/cli/limitations.md#the-agent-can-plant-code-that-runs-outside-the-box-later).
- OpenCode's terminal panel doesn't open a shell: it shows "Unable to load terminal". Shell
  commands that you start with `!` work.
- A project's formatter doesn't run after an edit.
- `opencode acp`, which connects OpenCode to an editor, isn't supported in a box.
- A model that runs on your machine, such as Ollama on `127.0.0.1:11434`, isn't reachable from the
  box.
- A repository's OpenCode settings above your project, such as a monorepo's `.opencode` folder,
  don't apply in the box. To use them, start the box from the repository's root.

## Troubleshooting

### OpenCode isn't found

`box` looks for `opencode` on your `PATH`. Install it with `npm i -g @opencode/cli`; OpenCode from
Homebrew works too. If your `opencode` is a launcher script or a shim, such as one from pnpm or
Volta, `box profile create` saves the profile and ends with a step to set `opencode.path`. Set it
under `[options]` to the real program, `bin/opencode.exe` in the `@opencode/cli` package that the
launcher runs. For pnpm, that is `$(pnpm root -g)/@opencode/cli/bin/opencode.exe`, written out as a
full path.

### A run on Linux stops on `needs the shared library 'libc.so'`

Example output:

```text
strands-box-contain-trampoline: error[H0401]: apply failed: backend 'namespace' failed to apply: '/home/you/.strands/box/code/8d9d02c4.../.bun-0-b8d64bd028763898.so' needs the shared library 'libc.so', which is not in its DT_RUNPATH, its DT_RPATH, or any standard system library directory; the view would be missing it and exec would fail with ENOENT
```

OpenCode bundles a copy of one library that needs `libc.so`, and a Linux system has `libc.so` only
with its C development package. Install that package, then run again: `sudo apt install libc6-dev`
on Debian and Ubuntu, or `sudo dnf install glibc-devel` on Fedora.
