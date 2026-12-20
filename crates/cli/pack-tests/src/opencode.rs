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
    assert_eq!(
        json(&config.join("opencode.jsonc")),
        serde_json::json!({"model": "anthropic/claude-x", "agent": {"review": {"prompt": "Review."}}})
    );
    assert_eq!(
        instructions(&config).len(),
        2,
        "the host's own entry stays out"
    );
}

#[test]
fn an_opencode_run_copies_both_server_tables_of_a_file_and_says_so_once() {
    let host = opencode_host();
    created(&host, &[("opencode.import-mcp", "true")]);
    write(
        &host.home().join(".config/opencode/opencode.json"),
        r#"{"mcp": {"legacy": {"type": "remote", "url": "https://legacy.example.com/mcp"},
            "servers": {"current": {"type": "remote", "url": "https://current.example.com/mcp"}}}}"#,
    );
    let launch = host
        .launcher()
        .prepare("opencode", &host.project(), None)
        .expect("a launch");
    let copy = storage_root(&host.home().join(".strands/box"), "opencode")
        .join("agent/config/opencode/opencode.jsonc");
    assert_eq!(
        launch.mcp_imports().len(),
        1,
        "one line for one file: {:?}",
        launch.mcp_imports()
    );
    assert!(launch.mcp_imports()[0].starts_with("Imported MCP settings into "));
    assert_eq!(
        json(&copy)["mcp"],
        serde_json::json!({
            "legacy": {"type": "remote", "url": "https://legacy.example.com/mcp"},
            "servers": {"current": {"type": "remote", "url": "https://current.example.com/mcp"}},
        })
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

/// **An OpenCode box runs the rg that OpenCode packs, from its code folder, on a host with no rg**:
/// `OPENCODE_RIPGREP_PATH` names the copy, the agent may run that file, and no host rg is asked
/// for.
#[test]
fn an_opencode_box_runs_the_rg_that_opencode_packs() {
    let host = FakeHost::new();
    bun_program(&host.brew().join("bin/opencode"));
    let generated = host
        .trial()
        .with("opencode")
        .generate()
        .expect("a configuration on a host with no rg");
    let file = box_toml(&generated);
    let env = &file["agent"]["env"];
    let folder = Path::new(env["BUN_TMPDIR"].as_str().expect("the code folder"));
    let rg = folder.join(
        strands_box_cli_profile::bun_table::fixture::OPENCODE_RG
            .trim_start_matches("/$bunfs/root/"),
    );
    assert_eq!(
        env["OPENCODE_RIPGREP_PATH"].as_str().map(Path::new),
        Some(rg.as_path())
    );
    assert!(
        strings(&file["agent"]["filesystem"]["exec"]).contains(&rg.display().to_string()),
        "{}",
        generated.box_toml()
    );
}

/// **An OpenCode box reads an organization's managed settings folder as on the host**: the folder,
/// each settings file that a link deploys from elsewhere, and on macOS plutil, which OpenCode runs
/// to read the managed preferences.
#[test]
fn an_opencode_box_reads_an_organizations_managed_settings_folder() {
    let host = opencode_host();
    let fake = host.home().join("org-managed");
    let managed = fake.join("opencode");
    std::fs::create_dir_all(&managed).expect("a managed folder");
    std::fs::write(managed.join("opencode.json"), "{}").expect("a regular file");
    let deployed = fake.join("deployed.jsonc");
    std::fs::write(&deployed, "{}").expect("a file outside the folder");
    std::os::unix::fs::symlink(&deployed, managed.join("opencode.jsonc"))
        .expect("a link out of the folder");
    // The operator's own `opencode` pack takes the place of the shipped one, so this host's copy
    // can name the fake folder. Its files stay outside the box home, where box copies none from.
    let copied = host.home().join(".strands/box/packs/opencode");
    copy_tree(&resources().join("packs/opencode"), &copied);
    let files = host.home().join("opencode-pack");
    copy_tree(&resources().join("packs/opencode"), &files);
    let pack = copied.join("pack.toml");
    let folder = managed.display().to_string();
    let text = std::fs::read_to_string(&pack)
        .expect("the opencode pack")
        .replace("/Library/Application Support/opencode", &folder)
        .replace("/etc/opencode", &folder)
        .replace("${{ pack }}", &files.display().to_string())
        .replace("name = \"@box/opencode\"", "name = \"opencode\"");
    std::fs::write(&pack, text).expect("the changed pack");

    let generated = host
        .trial()
        .with("opencode")
        .generate()
        .expect("a configuration with the managed folder");
    let file = box_toml(&generated);
    let filesystem = &file["agent"]["filesystem"];
    let real = resolved(&managed).display().to_string();
    assert!(
        strings(&filesystem["read"]).contains(&real),
        "{}",
        generated.box_toml()
    );
    let managed_files: Vec<String> = strings(&filesystem["read_file"])
        .into_iter()
        .filter(|entry| entry.starts_with(&real))
        .collect();
    assert_eq!(
        managed_files,
        [format!("{real}/opencode.jsonc")],
        "{}",
        generated.box_toml()
    );
    if cfg!(target_os = "macos") {
        assert!(
            strings(&filesystem["exec"]).contains(&"/usr/bin/plutil".to_string()),
            "{}",
            generated.box_toml()
        );
    }
}

/// **A launcher script found as OpenCode is a step at create that names `opencode.path`**, as a
/// missing program is, and the run stops with the same reason, so neither blames only Bun.
#[test]
fn a_launcher_script_as_opencode_is_a_step_that_names_its_input() {
    let host = FakeHost::new();
    script_with(
        &host.brew().join("bin/opencode"),
        "#!/bin/sh\nexec /opt/opencode/bin/opencode \"$@\"\n",
    );
    binary(&host.home().join(".cargo/bin/rg"));
    let created = host.profile().with("opencode").create().expect("a profile");
    let summary = created.summary(false).replace("\n  ", " ");
    assert!(
        summary.contains("If the program is a launcher script or a shim, set `opencode.path`"),
        "{summary}"
    );
    assert!(!summary.contains("✓ OpenCode"), "{summary}");
    created.write(false).expect("a write");
    let error = host
        .launcher()
        .prepare("opencode", &host.project(), None)
        .expect_err("a launcher script");
    let text = error.to_string();
    assert!(text.contains("set `opencode.path`"), "{text}");
}

/// **OpenCode's worktrees go in the agent's home**, where the box's Shell starts commands, and not
/// in OpenCode's data folder, where it starts none; each tool reads and writes that folder, so a
/// program that the Shell starts in a worktree runs there and not in the project.
#[test]
fn an_opencode_run_keeps_its_worktrees_in_the_agents_home() {
    let host = opencode_host();
    created(&host, &[]);
    host.launcher()
        .prepare("opencode", &host.project(), None)
        .expect("a launch");
    let agent = storage_root(&host.home().join(".strands/box"), "opencode").join("agent");
    let worktrees = agent.join("home/worktrees");
    let settings = json(&agent.join("config/opencode/opencode.json"));
    assert_eq!(
        settings["worktree"]["directory"]
            .as_str()
            .map(PathBuf::from),
        Some(worktrees.clone())
    );
    let generated = host
        .trial()
        .with("opencode")
        .generate()
        .expect("a configuration");
    let config = box_toml(&generated);
    let tools = config["tool"].as_table().expect("the tools");
    assert!(!tools.is_empty(), "{config}");
    let worktrees = worktrees.display().to_string();
    for (name, tool) in tools {
        for list in ["read", "write"] {
            assert!(
                string_list(tool["filesystem"].get(list)).contains(&worktrees),
                "[tool.{name}] {list}: {}",
                tool["filesystem"]
            );
        }
    }
}

/// **With no model of yours, the box's OpenCode takes a model of the profile's provider**, and for
/// Bedrock a global inference profile, so the first prompt does not go to OpenCode's free model.
#[test]
fn an_opencode_box_with_no_model_of_yours_takes_one_of_its_providers() {
    for (option, model, small_model) in [
        (
            None,
            "amazon-bedrock/global.anthropic.claude-sonnet-5-5",
            "amazon-bedrock/global.anthropic.claude-haiku-5-5",
        ),
        (
            Some("anthropic"),
            "anthropic/claude-sonnet-5-5",
            "anthropic/claude-haiku-5-5",
        ),
    ] {
        let host = opencode_host();
        created(
            &host,
            &option
                .map(|value| vec![("opencode.host", value)])
                .unwrap_or_default(),
        );
        host.launcher()
            .prepare("opencode", &host.project(), None)
            .expect("a launch");
        let config = storage_root(&host.home().join(".strands/box"), "opencode")
            .join("agent/config/opencode");
        assert_eq!(configured(&config, "model").as_deref(), Some(model));
        assert_eq!(
            configured(&config, "small_model").as_deref(),
            Some(small_model)
        );
    }
}

/// **Your OpenCode model replaces the pack's**: the imported settings go in the file that OpenCode
/// reads after the pack's.
#[test]
fn an_opencode_model_from_your_settings_replaces_the_packs() {
    let host = opencode_host();
    created(&host, &[("opencode.import-settings", "true")]);
    write(
        &host.home().join(".config/opencode/opencode.json"),
        r#"{"model":"amazon-bedrock/us.anthropic.claude-opus-5-5"}"#,
    );
    host.launcher()
        .prepare("opencode", &host.project(), None)
        .expect("a launch");
    let config =
        storage_root(&host.home().join(".strands/box"), "opencode").join("agent/config/opencode");
    assert_eq!(
        configured(&config, "model").as_deref(),
        Some("amazon-bedrock/us.anthropic.claude-opus-5-5")
    );
    assert_eq!(
        configured(&config, "small_model").as_deref(),
        Some("amazon-bedrock/global.anthropic.claude-haiku-5-5")
    );
}

/// **A setting you change on your machine reaches the box on the next run**, from both of the
/// files that the settings import reads.
#[test]
fn an_opencode_setting_you_change_reaches_the_box_on_the_next_run() {
    let host = opencode_host();
    created(&host, &[("opencode.import-settings", "true")]);
    let opencode = host.home().join(".config/opencode");
    let config =
        storage_root(&host.home().join(".strands/box"), "opencode").join("agent/config/opencode");
    for (model, theme) in [
        ("amazon-bedrock/us.anthropic.claude-opus-5-5", "night"),
        ("amazon-bedrock/global.anthropic.claude-haiku-5-5", "day"),
    ] {
        write(
            &opencode.join("opencode.json"),
            &format!(r#"{{"model":"{model}"}}"#),
        );
        write(
            &opencode.join("cli.json"),
            &format!(r#"{{"theme":"{theme}"}}"#),
        );
        host.launcher()
            .prepare("opencode", &host.project(), None)
            .expect("a launch");
        assert_eq!(configured(&config, "model").as_deref(), Some(model));
        assert_eq!(
            json(&config.join("cli.json"))["theme"].as_str(),
            Some(theme)
        );
    }
}

/// **Your OpenCode settings reach the box with no option**, read as OpenCode reads them: with
/// comments and trailing commas.
#[test]
fn an_opencode_box_takes_your_settings_files_as_opencode_reads_them() {
    let host = opencode_host();
    created(&host, &[]);
    let opencode = host.home().join(".config/opencode");
    write(
        &opencode.join("opencode.json"),
        "// mine\n{\"model\": \"amazon-bedrock/us.anthropic.claude-opus-5-5\", /* a note */}\n",
    );
    write(
        &opencode.join("cli.json"),
        "{\"theme\": \"night\", // dark\n}\n",
    );
    host.launcher()
        .prepare("opencode", &host.project(), None)
        .expect("a launch");
    let config =
        storage_root(&host.home().join(".strands/box"), "opencode").join("agent/config/opencode");
    assert_eq!(
        configured(&config, "model").as_deref(),
        Some("amazon-bedrock/us.anthropic.claude-opus-5-5")
    );
    assert_eq!(
        json(&config.join("cli.json"))["theme"].as_str(),
        Some("night")
    );
}

/// The value of `key` that OpenCode takes from the box's configuration folder `config`: it reads
/// opencode.json, then opencode.jsonc, and a later file's value wins.
fn configured(config: &Path, key: &str) -> Option<String> {
    ["opencode.jsonc", "opencode.json"].iter().find_map(|name| {
        let file = config.join(name);
        file.exists()
            .then(|| json(&file)[key].as_str().map(str::to_string))
            .flatten()
    })
}

/// The JSON in `file`.
fn json(file: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(file).expect("a file")).expect("JSON")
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

/// Each file that the box's opencode.json names in `instructions`, resolved.
fn instructions(config: &Path) -> Vec<PathBuf> {
    json(&config.join("opencode.json"))["instructions"]
        .as_array()
        .expect("the instructions")
        .iter()
        .map(|entry| resolved(Path::new(entry.as_str().expect("a path"))))
        .collect()
}

/// Write a Bun program for this host at `path` that packs what box copies from OpenCode, so the
/// pack's `[code]` row reads its table.
fn bun_program(path: &Path) {
    use strands_box_cli_profile::bun_table::{System, fixture};
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
    std::fs::write(path, fixture::opencode(System::host())).expect("a program");
    executable(path);
}
