#!/usr/bin/env python3
"""Apply one named mutation to crates/egress-gateway/src in the worktree given as argv[1]."""

import pathlib
import sys

SRC = "crates/egress-gateway/src/"

CONNECT = "intercept/mitm/connect.rs"
SERVER = "proxy/server.rs"
L7 = "intercept/mitm/l7.rs"
MOD = "intercept/mitm/mod.rs"

FORGE = (
    CONNECT,
    "pub(crate) struct Invited(());\n",
    "pub(crate) struct Invited(());\n\n"
    "/// MUTATION: a forged proof.\n"
    "pub(crate) fn forged_invited() -> Invited {\n"
    "    Invited(())\n"
    "}\n",
)

PLAIN_CHECK = r'''    let invited = match caller {
        Ok(invited) => invited,
        Err(uninvited) => {
            // Answered on the request line alone: a refused caller's body is never read.
            let Some((host, port, _)) = connect::parse_absolute_target(&request.uri().to_string())
            else {
                return Ok(WorkloadResponse::bare(400));
            };
            let (connect, _) = connect::plain_destination(&state.config.upgrade_http, host, port);
            return Ok(challenge(state, &connect, uninvited));
        }
    };
'''

MUTATIONS = {
    # The caller check invites every caller.
    "M1": [
        (
            CONNECT,
            r'''    match uninvited(state.config.expected_token.as_deref(), observed) {
        None => Ok(Invited(())),
        Some(refusal) => Err(refusal),
    }
''',
            r'''    // MUTATION M1: the caller check invites every caller.
    match uninvited(state.config.expected_token.as_deref(), observed) {
        None | Some(_) => Ok(Invited(())),
    }
''',
        )
    ],
    # CONNECT: the upstream opens before the caller check.
    "M2a": [
        FORGE,
        (
            SERVER,
            r'''        let connect = ConnectRequest { host, port };
        let invited = match caller {
            Ok(invited) => invited,
            Err(uninvited) => return Ok(challenge(state, &connect, uninvited)),
        };
        let correlation = RequestId::unique();
        // Open the upstream before the CONNECT ack, so a denial opens no socket.
        let (upstream, backend) = match admit(state, &connect, &correlation, None, invited) {
            Ok(opened) => opened,
            Err(refusal) => return Ok(*refusal),
        };
''',
            r'''        let connect = ConnectRequest { host, port };
        let correlation = RequestId::unique();
        // MUTATION M2a: the upstream opens before the caller check.
        let (upstream, backend) =
            match admit(state, &connect, &correlation, None, connect::forged_invited()) {
                Ok(opened) => opened,
                Err(refusal) => return Ok(*refusal),
            };
        if let Err(uninvited) = caller {
            return Ok(challenge(state, &connect, uninvited));
        }
''',
        ),
    ],
    # Plain HTTP: the upstream opens before the caller check.
    "M2b": [
        FORGE,
        (
            SERVER,
            PLAIN_CHECK,
            "    // MUTATION M2b: the caller check moves after the upstream opens.\n",
        ),
        (
            SERVER,
            r'''    let (upstream, backend) = match admit(state, &connect, &correlation, refused, invited) {
        Ok(opened) => opened,
        Err(refusal) => return Ok(*refusal),
    };
''',
            r'''    let (upstream, backend) =
        match admit(state, &connect, &correlation, refused, connect::forged_invited()) {
            Ok(opened) => opened,
            Err(refusal) => return Ok(*refusal),
        };
    if let Err(uninvited) = caller {
        return Ok(challenge(state, &connect, uninvited));
    }
''',
        ),
    ],
    # The scheme is not stripped, so `Basic tok` and `Bearer tok` are refused.
    "M3": [
        (
            CONNECT,
            "    (!same_bytes(presented_credentials(observed), expected)).then_some(Uninvited::OtherCredentials)\n",
            "    // MUTATION M3: the scheme is not stripped.\n"
            "    (!same_bytes(observed, expected)).then_some(Uninvited::OtherCredentials)\n",
        )
    ],
    # The plain WebSocket refusal comes before the caller check.
    "M4": [
        (
            SERVER,
            r'''    if connect_only {
        return Ok(WorkloadResponse::bare(400));
    }
    let invited = match caller {
''',
            r'''    if connect_only {
        return Ok(WorkloadResponse::bare(400));
    }
    // MUTATION M4: the WebSocket refusal comes before the caller check.
    if websocket::classify(&request) != Handshake::None {
        return Ok(WorkloadResponse::refusal(403, b"WebSocket requires TLS"));
    }
    let invited = match caller {
''',
        )
    ],
    # Plain HTTP: the body is read before the caller check.
    "M5": [
        (
            SERVER,
            PLAIN_CHECK
            + r'''
    // A plain `http://` request: the same decisions, with no TLS and no CONNECT ack.
    let handshake =
        (websocket::classify(&request) != Handshake::None).then(|| request.method().clone());
    let max_body = state.config.response_limits.max_body_bytes;
    let Ok(parsed) = http1::read_request(&head, request.into_body(), max_body).await else {
        return Ok(WorkloadResponse::bare(400));
    };
''',
            r'''    // MUTATION M5: the body is read before the caller check.
    let handshake =
        (websocket::classify(&request) != Handshake::None).then(|| request.method().clone());
    let max_body = state.config.response_limits.max_body_bytes;
    let uri = request.uri().to_string();
    let Ok(parsed) = http1::read_request(&head, request.into_body(), max_body).await else {
        return Ok(WorkloadResponse::bare(400));
    };
    let invited = match caller {
        Ok(invited) => invited,
        Err(uninvited) => {
            let Some((host, port, _)) = connect::parse_absolute_target(&uri) else {
                return Ok(WorkloadResponse::bare(400));
            };
            let (connect, _) = connect::plain_destination(&state.config.upgrade_http, host, port);
            return Ok(challenge(state, &connect, uninvited));
        }
    };
''',
        )
    ],
    # A caller with no credentials leaves a record.
    "M6": [
        (
            CONNECT,
            "            Self::NoCredentials => None,\n",
            "            // MUTATION M6: a caller with no credentials leaves a record.\n"
            "            Self::NoCredentials => Some(FOREIGN_PROXY_CREDENTIALS),\n",
        )
    ],
    # A caller with other credentials gets 403, not the challenge.
    "M7": [
        (
            SERVER,
            r'''            RequestId::unique(),
        );
    }
    WorkloadResponse::proxy_authentication_required()
''',
            r'''            RequestId::unique(),
        );
        // MUTATION M7: a caller with other credentials gets 403, not the challenge.
        return WorkloadResponse::refusal(403, reason.as_bytes());
    }
    WorkloadResponse::proxy_authentication_required()
''',
        )
    ],
    # The challenge names another realm.
    "M8": [
        (
            L7,
            r'''        headers.set("proxy-authenticate", r#"Basic realm="strands-box""#);
''',
            r'''        // MUTATION M8: the challenge names another realm.
        headers.set("proxy-authenticate", r#"Basic realm="mutated""#);
''',
        )
    ],
    # A challenged caller raises an effect.
    "M9": [
        (
            MOD,
            "    /// The authorization authority for every outbound effect.\n"
            "    effect_interceptor: Arc<dyn EffectInterceptor>,\n",
            "    /// The authorization authority for every outbound effect.\n"
            "    pub(crate) effect_interceptor: Arc<dyn EffectInterceptor>,\n",
        ),
        (
            SERVER,
            "fn challenge(state: &SharedState, connect: &ConnectRequest, caller: Uninvited) -> WorkloadResponse {\n",
            r'''fn challenge(state: &SharedState, connect: &ConnectRequest, caller: Uninvited) -> WorkloadResponse {
    // MUTATION M9: a challenged caller raises an effect.
    let _ = state
        .effect_interceptor
        .intercept(&crate::effect::EffectAttempt::Resolve {
            host: &connect.host,
            port: connect.port,
        });
''',
        ),
    ],
    # The startup refusal of a faulty expected token is gone.
    "M10": [
        (
            MOD,
            '            return Err(ProxyError::Config(format!("expected_token {fault}")));\n',
            "            // MUTATION M10: the startup refusal is gone.\n"
            "            let _ = fault;\n",
        )
    ],
    # The CONNECT tunnel is spliced un-inspected instead of terminated.
    "M11": [
        (
            SERVER,
            r'''        match tunnel.take() {
            Some(tunnel) => intercept_tls(tunnel, state).await,
            None => Ok(()),
        }
''',
            r'''        match tunnel.take() {
            Some(tunnel) => {
                // MUTATION M11: the tunnel is spliced un-inspected.
                let raw = tunnel
                    .upgrade
                    .await
                    .map_err(|e| ProxyError::Io(format!("CONNECT upgrade: {e}")))?;
                let mut raw = TokioIo::new(raw);
                tunnel
                    .upstream
                    .set_nonblocking(true)
                    .map_err(|e| ProxyError::Io(e.to_string()))?;
                let mut upstream = tokio::net::TcpStream::from_std(tunnel.upstream)
                    .map_err(|e| ProxyError::Io(e.to_string()))?;
                let _ = tokio::io::copy_bidirectional(&mut raw, &mut upstream).await;
                Ok(())
            }
            None => Ok(()),
        }
''',
        )
    ],
    # The AF_UNIX transport refuses CONNECT.
    "M12": [
        (
            SERVER,
            r'''    let caller = connect::check_caller(state, presented);
    if request.method() == Method::CONNECT {
''',
            r'''    let caller = connect::check_caller(state, presented);
    // MUTATION M12: the AF_UNIX transport refuses CONNECT.
    if connect_only {
        return Ok(WorkloadResponse::bare(400));
    }
    if request.method() == Method::CONNECT {
''',
        )
    ],
}


def main() -> None:
    root = pathlib.Path(sys.argv[1])
    name = sys.argv[2]
    for relative, old, new in MUTATIONS[name]:
        path = root / SRC / relative
        text = path.read_text()
        found = text.count(old)
        if found != 1:
            sys.exit(f"{name}: {relative}: expected 1 match, found {found}")
        path.write_text(text.replace(old, new))
    print(f"applied {name}")


if __name__ == "__main__":
    main()
