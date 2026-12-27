# Building and testing

Use stable Rust with Cargo, rustfmt and Clippy. Run these commands from the checkout.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

On systems with Bash, `bash scripts/verify-steps.sh` runs the checks and a CLI smoke test. The [build workflow](.github/workflows/build.yml) runs on Windows, Linux and macOS for x86-64 and ARM64. Each job runs tests, checks the release executable’s version and prepares a standalone executable on Windows and Linux or a tar.gz archive with the command guide and license on macOS. The final job collects all six downloads and a verified `SHA256SUMS` file in the `hypertella-release` artifact.

To install locally with Cargo, run `cargo install --locked --path .`. The release executable is `target/release/hypertella` or `target\release\hypertella.exe` on Windows.

The integration tests start a private HyperDHT on loopback UDP, create temporary profiles, and exchange real messages. They need local sockets. Run `cargo test --locked --test network -- --nocapture` to see which peers handle a search. For manual testing, use separate profiles and share only disposable files.

## Reading order

- [main.rs](src/main.rs), [commands.rs](src/commands.rs) and [terminal.rs](src/terminal.rs) handle startup, scripting, the prompt and status panel.
- [node.rs](src/node.rs) owns connections, discovery and scheduling. [transport.rs](src/transport.rs) handles HyperDHT and [session.rs](src/session.rs) separates HTTP and search traffic.
- [wire.rs](src/wire.rs), [qrp.rs](src/qrp.rs) and [routing.rs](src/routing.rs) implement the [protocol](DEVELOPER.md).
- [catalog.rs](src/catalog.rs), [http.rs](src/http.rs) and [downloads.rs](src/downloads.rs) cover sharing, transfers and queue persistence.
- [config.rs](src/config.rs) manages profiles and atomic JSON writes.

Keep the lockfile in sync with Cargo.toml. Include tests with protocol changes and document any wire changes. Never include a live seed, download store, or share index in a patch.
