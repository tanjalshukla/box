use crate::support::*;

/// **An OpenCode run starts OpenCode's own server first, on a loopback port that `box` picks for
/// the run**: the agent's command is `box __own-server`, the agent gets that one port, OpenCode's
/// own command follows as the client, and no password is in the configuration.
#[test]
fn an_opencode_run_starts_its_own_server_on_a_port_of_its_own() {
    let host = FakeHost::new();
    let opencode = host.brew().join("bin/opencode");
    bun_program(&opencode);
    binary(&host.home().join(".cargo/bin/rg"));
    let generated = host
        .trial()
        .with("opencode")
        .agent_args(&["run", "hi"])
        .generate()
        .expect("a configuration");
    let file = box_toml(&generated);
    let ports = file["agent"]["loopback_ports"]
        .as_array()
        .expect("the agent's loopback ports");
    let [toml::Value::Integer(port)] = ports.as_slice() else {
        panic!("one loopback port: {ports:?}");
    };
    let port = port.to_string();
    let opencode = text(&opencode);
    let command = agent_command(&generated);
    assert_eq!(
        command[1..],
        [
            "__own-server",
            "--port",
            port.as_str(),
            "--port-flag",
            "--port",
            "--ready-key",
            "url",
            "--client-flag",
            "--server",
            "--password-variable",
            "OPENCODE_PASSWORD",
            "--direct-commands",
            "acp,serve,debug paths,mcp add,plugin add,plugin remove,service,pair,upgrade,update,uninstall",
            "--server-arguments",
            "2",
            "serve",
            "--stdio",
            opencode.as_str(),
            "run",
            "hi",
        ]
    );
    let env = &file["agent"]["env"];
    assert!(env.get("OPENCODE_PASSWORD").is_none(), "{env}");
    assert_eq!(env["OPENCODE_FLAGS"].as_str(), Some("-machines"));
    assert_eq!(env["GIT_CONFIG_NOSYSTEM"].as_str(), Some("1"));
}

#[test]
fn an_opencode_run_names_the_box_guidance_and_the_profile_in_its_instructions() {
    let host = opencode_host();
    created(&host, &[]);
    host.launcher()
        .prepare("opencode", &host.project(), None)
        .expect("a launch");
    let box_home = host.home().join(".strands/box");
    let config = storage_root(&box_home, "opencode").join("agent/config/opencode");
    let guidance = resources().join("packs/opencode/box.md");
    assert_eq!(
        instructions(&config),
        [
            resolved(&guidance),
            resolved(&config.join("box-profile.toml"))
        ]
    );
    let line: toml::Table = toml::from_str(
        &std::fs::read_to_string(config.join("box-profile.toml")).expect("the profile line"),
    )
    .expect("TOML");
    let profile = profiles_root(&box_home).join("opencode");
    let profile = profile.display();
    let expected = format!(
        "This run's box profile is the folder {profile}, and its file is {profile}/profile.toml."
    );
    assert_eq!(line["box_profile"].as_str(), Some(expected.as_str()));
    let written = std::fs::read_to_string(&guidance).expect("the guidance");
    for note in [
        SHELL_NOTE,
        OUTSIDE_FILES_NOTE,
        RESTART_NOTE,
        DNS_NOTE,
        MCP_REFRESH_NOTE,
    ] {
        assert!(written.contains(note), "{note}");
    }
    let generated = host
        .trial()
        .with("opencode")
        .generate()
        .expect("a configuration");
    assert_eq!(
        strings(&box_toml(&generated)["agent"]["filesystem"]["read_file"]),
        [text(&guidance)]
    );
}

#[test]
fn an_opencode_run_copies_the_hosts_instructions_skills_and_kept_settings_and_no_key() {
    let host = opencode_host();
    created(&host, &[("opencode.import-settings", "true")]);
    let opencode = host.home().join(".config/opencode");
    write(&opencode.join("AGENTS.md"), "host instructions");
    write(&opencode.join("skills/review/SKILL.md"), "review");
    write(
        &host.home().join(".claude/CLAUDE.md"),
        "claude instructions",
    );
    write(&host.home().join(".claude/skills/fix/SKILL.md"), "fix");
    write(&host.home().join(".agents/skills/plan/SKILL.md"), "plan");
    write(
        &opencode.join("opencode.json"),
        r#"{"model":"anthropic/claude-x","agent":{"review":{"prompt":"Review."}},
            "provider":{"anthropic":{"options":{"apiKey":"sk-host"}}},
            "plugin":["host-plugin"],"instructions":["~/notes.md"],"share":"auto"}"#,
    );
    host.launcher()
        .prepare("opencode", &host.project(), None)
        .expect("a launch");
    let agent = storage_root(&host.home().join(".strands/box"), "opencode").join("agent");
    let config = agent.join("config/opencode");
    for (copy, expected) in [
        (config.join("AGENTS.md"), "host instructions"),
        (config.join("skills/review/SKILL.md"), "review"),
        (agent.join("home/.claude/CLAUDE.md"), "claude instructions"),
        (agent.join("home/.claude/skills/fix/SKILL.md"), "fix"),
        (agent.join("home/.agents/skills/plan/SKILL.md"), "plan"),
    ] {
        assert_eq!(
            std::fs::read_to_string(&copy).expect("a copy"),
            expected,
            "{}",
            copy.display()
        );
    }
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(config.join("opencode.json")).expect("the settings"),
    )
    .expect("JSON");
    assert_eq!(
        settings,
        serde_json::json!({"model": "anthropic/claude-x", "agent": {"review": {"prompt": "Review."}}})
    );
    assert_eq!(
        instructions(&config).len(),
        2,
        "the host's own entry stays out"
    );
}

#[test]
fn an_opencode_box_gets_only_the_listed_host_variables_that_the_shell_sets() {
    const LISTED: [&str; 6] = [
        "OPENCODE_DISABLE_CLAUDE_CODE",
        "OPENCODE_DISABLE_CLAUDE_CODE_PROMPT",
        "OPENCODE_DISABLE_CLAUDE_CODE_SKILLS",
        "OPENCODE_DISABLE_PROJECT_CONFIG",
        "OPENCODE_DISABLE_FREE_MODELS",
        "OPENCODE_LOG_LEVEL",
    ];
    let host = opencode_host();
    let env = |set: bool, option: Option<&str>| {
        let mut trial = host.trial().with("opencode");
        if let Some(value) = option {
            trial = trial.option("opencode.import-env", value);
        }
        if set {
            for name in LISTED {
                trial = trial.variable(name, "1");
            }
            for name in ["OPENCODE_API_KEY", "OPENCODE_CONFIG"] {
                trial = trial.variable(name, "/elsewhere");
            }
            trial = trial.variable("OPENCODE_FLAGS", "machines");
        }
        let generated = trial.generate().expect("a configuration");
        box_toml(&generated)["agent"]["env"]
            .as_table()
            .expect("an env table")
            .clone()
    };
    let baseline = env(false, None);
    let mut expected = baseline.clone();
    for name in LISTED {
        expected.insert(name.to_string(), toml::Value::String("1".to_string()));
    }
    assert_eq!(env(true, None), expected);
    assert_eq!(env(true, Some("false")), baseline);
}

/// **OpenCode's worktrees go in the agent's home**, where the box's Shell starts commands, and not
/// in OpenCode's data folder, where it starts none.
#[test]
fn an_opencode_run_keeps_its_worktrees_in_the_agents_home() {
    let host = opencode_host();
    created(&host, &[]);
    host.launcher()
        .prepare("opencode", &host.project(), None)
        .expect("a launch");
    let agent = storage_root(&host.home().join(".strands/box"), "opencode").join("agent");
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(agent.join("config/opencode/opencode.jsonc"))
            .expect("the box's settings"),
    )
    .expect("JSON");
    assert_eq!(
        settings["worktree"]["directory"]
            .as_str()
            .map(PathBuf::from),
        Some(agent.join("home/worktrees"))
    );
}

/// A host with OpenCode installed by Homebrew and the rg that `@box/rg` finds.
fn opencode_host() -> FakeHost {
    let host = FakeHost::new();
    bun_program(&host.brew().join("bin/opencode"));
    binary(&host.home().join(".cargo/bin/rg"));
    host
}

/// Write the `opencode` profile of `host` with `options`.
fn created(host: &FakeHost, options: &[(&str, &str)]) {
    let mut profile = host.profile().with("opencode");
    for (name, value) in options {
        profile = profile.option(*name, *value);
    }
    profile
        .create()
        .expect("a profile")
        .write(false)
        .expect("a write");
}

/// Each file that the box's opencode.jsonc names in `instructions`, resolved.
fn instructions(config: &Path) -> Vec<PathBuf> {
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(config.join("opencode.jsonc")).expect("the box's settings"),
    )
    .expect("JSON");
    settings["instructions"]
        .as_array()
        .expect("the instructions")
        .iter()
        .map(|entry| resolved(Path::new(entry.as_str().expect("a path"))))
        .collect()
}

/// Write a Bun program for this host at `path` that packs one native library, as OpenCode does, so
/// the pack's `[code]` row reads its table.
fn bun_program(path: &Path) {
    use strands_box_cli_profile::bun_table::{System, fixture};
    let system = System::host();
    let library = fixture::library(system, b"opentui");
    let name = format!("/$bunfs/root/libopentui.{}", system.library_extension());
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
    std::fs::write(path, fixture::program(system, &[(&name, 5, &library)])).expect("a program");
    executable(path);
}
