# Hypertella

![Remember Gnutella? Well it's back, in HyperDHT form!](docs/pog.jpg)

Hypertella is a command-line file sharing client for Windows, macOS, and Linux. Search by filename or SHA-1 URN, browse a peer’s collection, and resume downloads across restarts.

It’s a fork of [Gnutonium](https://github.com/gnutonium/Gnutonium) that runs a subset of Gnutella over [HyperDHT](https://github.com/holepunchto/hyperdht). Hypertella peers form their own network. Classic Gnutella clients can’t join it.

## Install

With [Rust](https://rustup.rs/) installed, run this from the checkout.

```sh
cargo install --locked --path .
```

To build a standalone executable without installing it, run `cargo build --release --locked`. The executable is `target/release/hypertella` on macOS and Linux or `target\release\hypertella.exe` on Windows.

## Choose what to share

**Everything in the downloads folder is shared, including completed downloads.** Start in a fresh directory and run `hypertella init`. Open `hypertella.json` to change `config.downloadsDir` before connecting. Keep this file private. Its seed controls your identity.

Put a file in `downloads/`, then run `hypertella`. Type `shares` to check the list. Use `rescan` after adding or removing files, or wait for the next scan.

## Find a file

Type `peers` at the prompt. Once you have a connection, start a search and give peers a few seconds to reply.

```text
search linux iso
results
```

If result 1 looks promising, inspect it and queue the download.

```text
info 1
download 1
downloads
```

Use `pause d1` and `resume d1` to manage the first download. Run `hypertella status` in a second terminal to watch progress. Type `quit` at the main prompt to save and exit.

## Try it with a friend

If the network is quiet, one of you can set `config.mode` to `"ultra"` before starting. Run `status` at that client’s prompt and share the **public key**. The other person can use `connect <key>`, then `peers` and `browse p1` with the peer ID shown. Run `results` to see their files.

To try both sides on one machine, start two clients with different profiles, such as `hypertella --config alice/hypertella.json` and `hypertella --config bob/hypertella.json`.

HyperDHT discovers ultrapeers and opens encrypted streams using public keys. Ultrapeers route searches and use query routing tables to spare leaves unrelated traffic. File transfers go directly to the source over HTTP/1.1. Peers can see the queries they receive and the files you share.

[Commands and settings](CLI.md) · [Protocol](DEVELOPER.md) · [Building and testing](CONTRIBUTING.md) · [GPL v3](LICENSE)
