# Hypertella

Hypertella is a peer-to-peer file sharing client for Windows, macOS and Linux. Search by filename or SHA-256, browse a peer’s shared files and resume interrupted downloads. Use the [command line](CLI.md) or [embed the Rust library](LIBRARY.md) in your own application.

![Remember Gnutella? Well it's back, in HyperDHT form!](docs/pog.jpg)

## Download

Choose a build for your operating system and processor. The links point to the latest published release. Windows and Linux builds are single executables. Extract the macOS archive before running the client.

| System | Intel or AMD (x64) | ARM64 |
| --- | --- | --- |
| Windows | [Windows x64 · EXE](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-x64.exe) | [Windows ARM64 · EXE](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-arm64.exe) |
| macOS | [Intel Mac · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-x64.tar.gz) | [Apple silicon · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-arm64.tar.gz) |
| Linux | [Linux x64 · binary](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-x64) | [Linux ARM64 · binary](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-arm64) |

- **Windows** — Check **Settings → System → About → System type**. Choose x64 for an x64-based processor or ARM64 for an ARM-based processor.
- **macOS** — Open **Apple menu → About This Mac**. Choose Apple silicon for an M-series chip or Intel Mac for an Intel processor.
- **Linux** — Run `uname -m`. Choose x64 for `x86_64` or ARM64 for `aarch64`. Both Linux builds are statically linked.

[Release notes](https://github.com/gnutonium/hypertella/releases/latest) · [SHA-256 checksums](https://github.com/gnutonium/hypertella/releases/latest/download/SHA256SUMS) · [Build from source](CONTRIBUTING.md)

## Start sharing

Save the executable in a new folder and open a terminal there. Run `init` once to create a profile and folders without connecting to the network.

| System | Create the profile | Start the client |
| --- | --- | --- |
| Windows (PowerShell) | `.\hypertella-windows-x64.exe init` | `.\hypertella-windows-x64.exe` |
| Linux | `chmod +x hypertella-linux-x64` then `./hypertella-linux-x64 init` | `./hypertella-linux-x64` |
| macOS | `./hypertella init` | `./hypertella` |

For Windows or Linux on ARM64, replace `x64` with `arm64`.

**Check the shared folder before starting the client.** Hypertella shares the contents of `downloads/`, including completed downloads. Leave it empty to start with no files, or put a file there to share it. To choose a different folder, edit `config.downloadsDir` in `hypertella.json`. Keep the profile private because it contains your identity seed.

Start the client using the last column above. At the `hy>` prompt, type `status` to check indexing progress, `shares` to see what others can find and `peers` to see who’s connected.

## Find and download a file

Once a peer connects, type `search linux iso`. Wait a few seconds, then type `results`. Searches expand in rounds and sample only part of the network. Run `results` again for late replies, or repeat the search to reach different peers.

Use the number beside a result to inspect it and start a download. For example, if you want result 1, enter these commands at the prompt.

```text
info 1
download 1
downloads
```

Each download gets its own ID. For a job named `d1`, use `pause d1` and `resume d1`. Type `help` for more commands or `quit` to save and exit.

## Connect to a friend

If neither client finds peers, set `config.mode` to `"ultra"` on one computer while its client is stopped. Start it again, type `status` and send your friend the public key shown on the `key` line. Your friend can then run `connect <key>`, replacing `<key>` with the 64 hexadecimal digits of your public key.

Once connected, your friend can type `peers`, look up your peer ID and use it with `browse`. For example, if your ID is `p1`, your friend can run `browse p1` followed by `results`.

## How the network works

Hypertella is a fork of [Gnutonium](https://github.com/gnutonium/Gnutonium). It uses [HyperDHT](https://github.com/holepunchto/hyperdht) to find peers and open encrypted connections. Each client keeps its own file catalog. Ultrapeers use compact summaries to route searches to leaves that may have a match. Downloads go directly to the source.

Peers can read the searches they receive. Anyone who can connect to your client can request a listing of shared files. Use a dedicated folder for files you intend to make public.

[Commands and settings](CLI.md) · [Rust library](LIBRARY.md) · [Protocol](DEVELOPER.md) · [Building and testing](CONTRIBUTING.md) · [GPL v3](LICENSE)
