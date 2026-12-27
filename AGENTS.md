# Repository guidelines

Hypertella is a Rust CLI and library. Read [CONTRIBUTING.md](CONTRIBUTING.md) for module ownership, [DEVELOPER.md](DEVELOPER.md) for the wire protocol and [CLI.md](CLI.md) for user-facing behavior.

## Development

Run `bash scripts/verify-steps.sh` after changing code, or run the equivalent Cargo commands from the contributor guide. Cover handshake, routing, and transfer changes with focused unit and integration tests. Exercise interactive and `--exec` flows after CLI changes.

Use rustfmt, clear types and small functions. Separate runtime state, persisted data, parsing, transport and CLI code. Prefer focused modules under 800 lines. Refactor files approaching 1,000 lines. Avoid duplicating protocol helpers and unnecessary dependencies. Prefer tests of public behavior or explicit collaborators.

## Git and privacy

You can read Git but do not write commits without asking.

Keep identity seeds, real peer addresses and private state out of version control. Review shared folders before connecting outside localhost.
