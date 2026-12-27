# Hypertella

![Remember Gnutella? Well it's back, in HyperDHT form!](docs/pog.jpg)

Hypertella is a command-line file sharing client for Windows, macOS, and Linux. Search by filename or SHA-1 URN, browse a peer’s collection, and resume downloads across restarts.

It’s a fork of [Gnutonium](https://github.com/gnutonium/Gnutonium) that runs a subset of Gnutella over [HyperDHT](https://github.com/holepunchto/hyperdht). Hypertella peers form their own network. Classic Gnutella clients can’t join it.

## Download

Choose your operating system and processor. Each archive contains a standalone executable, the command guide and the license. No Rust installation is required.

| System | Intel or AMD (x64) | ARM64 |
| --- | --- | --- |
| Windows | [Windows x64 · ZIP](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-x64.zip) | [Windows ARM64 · ZIP](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-arm64.zip) |
| macOS | [Intel Mac · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-x64.tar.gz) | [Apple silicon · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-arm64.tar.gz) |
| Linux | [Linux x64 · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-x64.tar.gz) | [Linux ARM64 · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-arm64.tar.gz) |

- **Windows** — Check **Settings → System → About → System type**. Choose x64 for an x64-based processor or ARM64 for an ARM-based processor.
- **macOS** — Open **Apple menu → About This Mac**. Choose Apple silicon for an M-series chip or Intel Mac for an Intel processor.
- **Linux** — Run `uname -m`. Choose x64 for `x86_64` or ARM64 for `aarch64`. Both Linux builds are statically linked.

[Release notes](https://github.com/gnutonium/hypertella/releases/latest) · [SHA-256 checksums](https://github.com/gnutonium/hypertella/releases/latest/download/SHA256SUMS) · [Build from source](CONTRIBUTING.md)

## Run it

Extract the archive into a fresh folder and open a terminal there. On Windows, run `.\hypertella.exe init` in PowerShell. On macOS or Linux, run `./hypertella init`. You can also put the executable on your `PATH` to use `hypertella` from any folder.

## Choose what to share

**Everything in the downloads folder is shared, including completed downloads.** Open `hypertella.json` to change `config.downloadsDir` before connecting. Keep this file private. Its seed controls your identity.

Put a file in `downloads/`, then run the same command without `init`. Type `shares` to check the list. Use `rescan` after adding or removing files, or wait for the next scan.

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
