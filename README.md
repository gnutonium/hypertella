# Hypertella

Search for files by name or SHA-256, browse a peer’s shared folder and resume interrupted downloads. Hypertella is a decentralized file sharing client for Windows, macOS and Linux. Each download includes the desktop app and [terminal client](CLI.md).

![Hypertella searching for field recordings on a private test network](docs/search.png)

## Download

Choose a build for your operating system and processor. The links point to the latest published release. Windows and Linux builds are single executables. Extract the macOS archive before running the client.

| System | Intel or AMD (x64) | ARM64 |
| --- | --- | --- |
| Windows | [Windows x64 · EXE](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-x64.exe) | [Windows ARM64 · EXE](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-arm64.exe) |
| macOS | [Intel Mac · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-x64.tar.gz) | [Apple silicon · tar.gz](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-arm64.tar.gz) |
| Linux | [Linux x64 · binary](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-x64) | [Linux ARM64 · binary](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-arm64) |

- **Windows** — Check **Settings → System → About → System type**. Choose x64 for an x64-based processor or ARM64 for an ARM-based processor.
- **macOS** — Open **Apple menu → About This Mac**. Choose Apple silicon for an M-series chip or Intel Mac for an Intel processor.
- **Linux** — Run `uname -m`. Choose x64 for `x86_64` or ARM64 for `aarch64`. Linux builds use glibc. The desktop requires X11 or Wayland and OpenGL.

[Release notes](https://github.com/gnutonium/hypertella/releases/latest) · [SHA-256 checksums](https://github.com/gnutonium/hypertella/releases/latest/download/SHA256SUMS) · [Build from source](CONTRIBUTING.md)

## First run

Open the executable. On Linux, first run `chmod +x hypertella-linux-x64` and then `./hypertella-linux-x64`. Substitute `arm64` for `x64` on ARM.

1. Check the **Shared folder** at the top of the window. To change it, choose **Profile → Choose** and **Save settings**. To reuse an existing identity and queue, select **Profile → Open** and choose your `hypertella.json`.
2. Click **Start** to connect and share everything in that folder, including completed downloads. Use **Shares** to check the catalog and **Peers** to see your connections.
3. Once connected, type a filename in **Search** and press Enter. Select a result and click **Download**. Searches expand in rounds and sample part of the network. Repeating a search can reach different sources.
4. Use **Downloads** to pause or resume transfers. Double-click a download to see its destination, sources and errors.

![Hypertella showing four completed transfers and one download in progress](docs/downloads.png)

**Stop** disconnects and lets you edit settings. Closing the window saves the queue and quits. On Linux with an X11 notification area, **To tray** keeps the client running. Click its icon to bring the window back.

### Profiles and terminal use

The desktop opens offline. Its default profile is `hypertella/hypertella.json` under the following directory.

| System | Data directory |
| --- | --- |
| Windows | `%LOCALAPPDATA%` |
| macOS | `~/Library/Application Support` |
| Linux | `$XDG_DATA_HOME` or `~/.local/share` |

Run `hypertella --cli` to start the terminal client. It connects immediately using `hypertella.json` in the working directory. Use `hypertella init` to prepare a profile offline. Linux automatically uses terminal mode when no display is configured.

Both interfaces accept `--config path/to/hypertella.json`. Keep this file private because it contains your identity seed. Stop one client before using the same profile in another.

## Connect to a friend

If neither client finds peers, stop one client and set its role to **Ultra** in **Profile**. Save settings and start again. Copy the public key from **Diagnostics** and send it to your friend. They can paste it into **Peers** and click **Connect**. Double-click a connected peer to browse their shared files.

## How the network works

Hypertella is a fork of [Gnutonium](https://github.com/gnutonium/Gnutonium). It uses [HyperDHT](https://github.com/holepunchto/hyperdht) to find peers and open encrypted connections. Each client keeps its own file catalog. Ultrapeers use compact summaries to route searches to leaves that may have a match. Downloads go directly to the source.

Peers can read the searches they receive. Anyone who can connect to your client can request a listing of shared files. Use a dedicated folder for files you intend to make public.

[Commands and settings](CLI.md) · [Rust library](LIBRARY.md) · [Protocol](DEVELOPER.md) · [Building and testing](CONTRIBUTING.md) · [GPL v3](LICENSE)
