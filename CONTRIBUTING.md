# Building and testing

Use stable Rust with Cargo, rustfmt and Clippy. Run these commands from the checkout.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --no-default-features --test headless
cargo build --release --locked
```

On systems with Bash, `bash scripts/verify-steps.sh` runs the checks and a CLI smoke test. The [build workflow](.github/workflows/build.yml) runs on Windows, Linux and macOS for x86-64 and ARM64. Each job runs tests, checks the release executable’s version and prepares a standalone executable on Windows and Linux or a tar.gz archive with the command guide and license on macOS. The final job collects all six downloads and a verified `SHA256SUMS` file in the `hypertella-release` artifact. For a release, include notes in `docs/releases/<version>.md`. Pushing a matching `v<version>` tag publishes the verified files to GitHub Releases after all six builds pass.

To install locally with Cargo, run `cargo install --locked --path .`. After a local release build, the executable is `target/release/hypertella` or `target\release\hypertella.exe` on Windows.

The integration tests start a private HyperDHT on loopback UDP, create temporary profiles, and exchange real messages. They need local sockets. Run `cargo test --locked --test network -- --nocapture` to see which peers handle a search. For manual testing, use separate profiles and share only disposable files.

### Diagnose a live browse

With the desktop running as an ultrapeer, use the two public keys from Diagnostics. The first identifies the desktop and the second identifies the peer to browse.

```sh
cargo run --locked --no-default-features --example browse_peer -- <desktop-public-key> <remote-public-key>
```

This contacts the public HyperDHT with a temporary identity and an empty shared folder. The harness checks both DHT records, tries an `mp3` search through the desktop, and browses each key directly. It prints timings and offer counts without listing filenames or downloading anything. A lookup can succeed even if a peer can no longer accept a direct connection. A successful empty listing means the peer returned zero offers.

To isolate the direct connection from PUSH, use a temporary identity without a search session or shared files. Supply an exact filename to browse first, or add a known byte length and SHA-256 to skip the listing.

```sh
cargo run --locked --no-default-features --example download_peer -- <remote-public-key> image.png [<bytes> <sha256-hex>]
```

The probe verifies the length and digest of a nonempty file up to 64 MiB and discards it. To test automatic callbacks locally, run `cargo test --locked --test headless inbound_leaf_transfers` and `cargo test --locked --test network three_hop_push`. Both tests prevent new connections to the source while allowing connections in the other direction.

## Desktop, terminal and library

The default `gui` feature includes the desktop and terminal in one executable. Run `cargo run -- --cli` to skip window initialization. For a terminal-only source build, use `cargo build --release --locked --no-default-features --features cli`. The container uses this configuration.

The desktop embeds egui and uses the system graphics driver. [build.rs](build.rs) compresses egui’s four fonts for GUI builds. [fonts.rs](src/gui/fonts.rs) loads them once when the desktop opens. Keep the fallback order and emoji scaling in sync with egui when upgrading.

Linux release targets use glibc so the desktop can load X11 or Wayland at runtime. Use a temporary profile and private bootstrap for desktop tests. Check that Start, Stop, search, transfers and closing the window work. On X11, test hiding and restoring with a tray present.

Use `cargo build --release --locked --no-default-features --lib` for the [headless Rust library](LIBRARY.md). Run `cargo test --locked --no-default-features` to exercise the library independently. The [headless integration tests](tests/headless.rs) cover both polling on a regular thread and async control of two live clients.

## Offline search model

Run the model with a leaf count and the number of searches per scenario. The minimum is 1,000 leaves.

```sh
cargo run --locked --release --example simulate -- 1000000 1000
```

The [simulator](examples/simulate.rs) uses a fixed seed, up to three parents per leaf, up to 99 leaves per ultrapeer and up to 40 mesh neighbors. It shares [round budgets and fanout](src/policy.rs) with the client and checks the transmission bound in every round. It runs separately from the client.

Each copy represents one matching leaf. False positives and delivery loss are synthetic probabilities. A saturated filter passes every query. The simulation counts QUERY transmissions, duplicate deliveries, distinct matching leaves and visits to the busiest ultrapeer. It assumes all results return before the next round. It does not model transport overhead, real filenames, DHT load, CPU, queueing, timeouts or evolving membership.

With seed 42, a million leaves and 1,000 trials per scenario on Linux x64, the simulator produced these results. Success means at least one matching source. The first three scenarios assume 1% false positives and zero delivery loss.

| Copies | Successful searches | Mean QUERY frames | Peak QUERY frames |
| ---: | ---: | ---: | ---: |
| 100,000 | 100% | 17.3 | 80 |
| 1,000 | 100% | 105.2 | 214 |
| 1 | 4.7% | 53.4 | 78 |
| 1,000 with saturated filters and 10% loss | 15.7% | 291.3 | 336 |
| 0 with saturated filters and zero loss | 0% | 336.0 | 336 |

The [router tests](src/routing.rs) also check the 336-frame limit with a tree in which every filter passes and no paths overlap.

## Reading order

[links.rs](src/links.rs) parses and formats links. Desktop registration, single-instance forwarding and AppKit callbacks live under [gui](src/gui). [link_requests.rs](src/node/link_requests.rs) tracks search and browse attempts. [pending.rs](src/downloads/pending.rs) stores unresolved downloads. [lookups.rs](src/node/lookups.rs) finds sources without consuming transfer slots.

- [gui](src/gui) contains the desktop window, panels, table widgets and X11 tray. Its [worker](src/gui/worker.rs) processes client requests off the display thread.
- [main.rs](src/main.rs), [commands.rs](src/commands.rs) and [terminal.rs](src/terminal.rs) handle startup, scripting, the prompt and status panel.
- [client.rs](src/client.rs) owns the worker and the public request API. [events.rs](src/events.rs) defines notifications for the CLI and embedded applications.
- [node.rs](src/node.rs) owns connections, discovery and scheduling. [overlay.rs](src/overlay.rs) handles role policy. [transport.rs](src/transport.rs) handles HyperDHT and [session.rs](src/session.rs) separates direct transfers from search traffic.
- [wire.rs](src/wire.rs), [qrp.rs](src/qrp.rs) and [routing.rs](src/routing.rs) implement the [protocol](DEVELOPER.md).
- [catalog.rs](src/catalog.rs), [transfer.rs](src/transfer.rs) and [downloads.rs](src/downloads.rs) cover sharing, transfers and queue persistence.
- [config.rs](src/config.rs) manages profiles and atomic JSON writes.

Keep the lockfile in sync with Cargo.toml. Include tests with protocol changes and document any wire changes. Never include a live seed, download store, or share index in a patch.
