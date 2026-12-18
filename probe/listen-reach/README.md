# Who reaches a program that a macOS listen grant lets listen

Box Core grants a macOS listen port with two Seatbelt rules (`render_profile_with_streams` in
`crates/containment/src/backend/macos/seatbelt.rs`):

    (allow network-bind (local tcp "localhost:P"))
    (allow network-inbound (local tcp "localhost:P"))

`run.sh` puts those rules under `(deny network*)` and measures, on a disposable runner:

- which local addresses a sandboxed program may bind on port P;
- whether it may listen there, and whether a connection to the runner's own network address,
  not its loopback, then reaches it;
- the controls: the same program with no sandbox, and a listener on `127.0.0.1` only.

A connection from the runner to its own network address stands in for another machine: the
accepted socket carries the network address on both ends, not a loopback address. Each listener
lives at most 5 seconds and sends 2 bytes.
