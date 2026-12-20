use super::*;

/// **The launcher reads back exactly the command that `box run` writes**, whatever the agent's
/// own arguments hold, and the agent gets the one port the command names.
#[test]
fn the_launcher_reads_the_command_that_box_run_writes() {
    let own = OwnServer {
        arguments: vec!["serve".into(), "--stdio".into()],
        port_flag: "--port".into(),
        ready_key: "url".into(),
        client_flag: "--server".into(),
        password_variable: "OPENCODE_PASSWORD".into(),
        direct_commands: vec![vec!["acp".into()], vec!["debug".into(), "paths".into()]],
    };
    let mut agent = Process::default();
    agent.command = ["/opt/opencode", "run", "--port", "--"]
        .map(String::from)
        .to_vec();
    give_the_agent_its_own_server(&mut agent, &own, Path::new("/opt/box"), None).expect("wrapped");

    assert_eq!(agent.command[..2], ["/opt/box", VERB]);
    let [port] = agent.loopback_ports[..] else {
        panic!("one loopback port: {:?}", agent.loopback_ports);
    };
    let request = Request::parse(agent.command[2..].iter().map(OsString::from).collect())
        .expect("the launcher reads its command");
    assert_eq!(
        request,
        Request {
            port,
            port_flag: "--port".into(),
            ready_key: "url".into(),
            client_flag: "--server".into(),
            password_variable: "OPENCODE_PASSWORD".into(),
            direct_commands: vec![vec!["acp".into()], vec!["debug".into(), "paths".into()]],
            server_arguments: vec!["serve".into(), "--stdio".into()],
            client: ["/opt/opencode", "run", "--port", "--"]
                .map(OsString::from)
                .to_vec(),
        }
    );
}

/// **Only a JSON line whose key names exactly `127.0.0.1:<port>` starts the client.** A port that
/// the run's port begins with, `localhost`, and `[::1]` are other listeners.
#[test]
fn only_the_runs_own_url_starts_the_client() {
    let url = "http://127.0.0.1:5012";
    for (line, starts) in [
        (r#"{"url":"http://127.0.0.1:5012"}"#, true),
        (r#"{"url":"http://127.0.0.1:5012/","pid":7}"#, true),
        (r#"{"url":"http://127.0.0.1:50123"}"#, false),
        (r#"{"url":"http://localhost:5012"}"#, false),
        (r#"{"url":"http://[::1]:5012"}"#, false),
        (r#"{"address":"http://127.0.0.1:5012"}"#, false),
        (r#"{"url":5012}"#, false),
        ("http://127.0.0.1:5012", false),
    ] {
        assert_eq!(names(line, "url", url), starts, "{line}");
    }
}

/// **A direct command matches the words after the agent's leading flags, and only all of them**:
/// `debug paths` runs `debug paths --json` and `--print-logs debug paths` as given, not `debug`,
/// `debug agents`, `run acp`, or `-- acp`.
#[test]
fn a_direct_command_matches_its_own_words_only() {
    let request = |arguments: &[&str]| {
        let mut written: Vec<OsString> = [
            "--port",
            "5012",
            "--port-flag",
            "--port",
            "--ready-key",
            "url",
            "--client-flag",
            "--server",
            "--password-variable",
            "P",
            "--direct-commands",
            "acp,debug paths",
            "--server-arguments",
            "1",
            "serve",
            "/opt/opencode",
        ]
        .map(OsString::from)
        .to_vec();
        written.extend(arguments.iter().map(OsString::from));
        Request::parse(written).expect("the launcher reads its command")
    };
    for (arguments, direct) in [
        (&["acp"][..], true),
        (&["debug", "paths"], true),
        (&["debug", "paths", "--json"], true),
        (&["debug"], false),
        (&["debug", "agents"], false),
        (&["run", "acp"], false),
        (&["--print-logs", "acp"], true),
        (&["--print-logs", "debug", "paths"], true),
        (&["--print-logs", "run", "acp"], false),
        (&["--", "acp"], false),
        (&[], false),
    ] {
        assert_eq!(request(arguments).runs_as_given(), direct, "{arguments:?}");
    }
}
