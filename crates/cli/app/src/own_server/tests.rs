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

/// **A port that any socket uses is not free, whatever the address**: a listener's, a port that
/// a connection was opened from, and the port of a closed connection that still waits in the
/// kernel, each of which Box Core's holds on macOS conflict with.
#[test]
fn a_port_that_any_socket_uses_is_not_free() {
    let listener =
        std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("a listener");
    let server = listener.local_addr().expect("the listener's address");
    assert!(
        !unused_on_every_address(server.port()).expect("the check"),
        "a listener's port"
    );

    let client = std::net::TcpStream::connect(server).expect("a connection");
    let opened_from = client.local_addr().expect("the client's address").port();
    assert!(
        !unused_on_every_address(opened_from).expect("the check"),
        "the port a connection was opened from"
    );

    let (accepted, _) = listener.accept().expect("the server accepts");
    // The side that closes first keeps the port until the kernel's wait ends.
    drop(client);
    drop(accepted);
    assert!(
        !unused_on_every_address(opened_from).expect("the check"),
        "the port of a closed connection"
    );

    match std::net::TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)) {
        Ok(v6) => assert!(
            !unused_on_every_address(v6.local_addr().expect("its address").port())
                .expect("the check"),
            "a port used on IPv6 alone"
        ),
        Err(error) => println!("skipping the IPv6 case: no [::1] on this host: {error}"),
    }
}

/// **`box run` gives an own server a port below the ones that connections take**, so that no
/// connection takes it between the pick and Box Core's holds.
#[test]
fn an_own_servers_port_is_below_the_ports_that_connections_take() {
    for _ in 0..20 {
        let port = free_loopback_port().expect("a free port");
        assert!(OWN_PORTS.contains(&port), "{port}");
        let kernels = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("a port the kernel picks")
            .port();
        assert!(
            kernels > *OWN_PORTS.end(),
            "the kernel gives connections ports above the own-server range: {kernels}"
        );
    }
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
