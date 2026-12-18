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
