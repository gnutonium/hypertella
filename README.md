# Hypertella

Hypertella is a small peer-to-peer file sharing app for **Windows, macOS and Linux**. Search by filename, browse a friend’s shared files and download directly from their computer. Pause a transfer and pick it up later. No account or cloud upload required.

**Hypertella is an experimental prototype.** You may be one of only a few people online. The easiest way to try it is to [share a file with a friend](#share-a-file-with-a-friend).

![Remember Gnutella? Well it's back, in HyperDHT form!](docs/pog.jpg)

## Download and install

One download includes both the desktop app and the terminal client.

| System | Download | How to open it |
| --- | --- | --- |
| Windows | [Intel or AMD](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-x64.exe) · [ARM64](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-arm64.exe) | Save the `.exe` and double-click it. |
| macOS | [Apple silicon](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-arm64.tar.gz) · [Intel](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-x64.tar.gz) | Extract the archive, drag `Hypertella.app` into Applications and open it once. |
| Linux | [Intel or AMD](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-x64) · [ARM64](https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-arm64) | In the download folder, run `chmod +x hypertella-linux-x64` and then `./hypertella-linux-x64`. Replace `x64` with `arm64` on ARM. |

<details>
<summary>Which download do I need?</summary>

- **Windows** — Look under **Settings → System → About → System type**. Choose Intel or AMD for an x64-based processor and ARM64 for an ARM-based processor.
- **macOS** — Open **Apple menu → About This Mac**. For an Apple M-series chip, choose Apple silicon.
- **Linux** — Run `uname -m`. Choose Intel or AMD for `x86_64` and ARM64 for `aarch64`. The Linux downloads require glibc 2.39 or newer. The desktop uses X11 or Wayland and OpenGL.

</details>

[Release notes](https://github.com/gnutonium/hypertella/releases/latest) · [SHA-256 checksums](https://github.com/gnutonium/hypertella/releases/latest/download/SHA256SUMS) · [Build from source](CONTRIBUTING.md)

The desktop opens offline. On Linux without a display, Hypertella starts in [terminal mode](#use-the-terminal) and connects immediately.

![Search results for field recordings with one file selected for download](docs/search.png)

## Share a file with a friend

**Treat the shared folder as public.** Clicking **Start** lets anyone who can reach your client browse and download files in that folder, including completed downloads. For a first try, use an empty folder and leave **Role** set to **Auto**.

1. **Both of you** should check the **Shared folder** at the top of the window. To change it, open **Profile**, click **Choose…** and then **Save settings**.
2. Put a small file such as `hello.txt` in your shared folder. Both of you can now click **Start**. Check that your file appears in **Shares**.
3. Open **Diagnostics** and click **Copy** beside your public key. Send the key to your friend. Keep your `hypertella.json` file private.
4. **Your friend** opens **Peers**, pastes the key into **Public key or peer ID** and clicks **Browse**. There’s no need to click **Connect** first.
5. Your friend selects `hello.txt` in the **Search** results and clicks **Download**. Keep both apps running until the transfer finishes.

Click **Stop** to disconnect. To stop sharing just one file, move it out of the shared folder and click **Rescan** in **Shares**.

## Share and open links

Click **Open link…** or press **Ctrl+O** (**⌘O** on macOS), paste a link and check the action before pressing **Enter**. You can also paste a link into **Search** or run `hypertella --open "hypertella://search?q=linux+iso"`. All three work without registering a URL handler.

To publish a podcast, put `latest_podcast.mp3` in your shared folder. Select it in **Shares** and choose **Copy link → Latest version**. Replace the file under the same name for each new episode and click **Rescan**. Keep using the same profile so your public key stays the same.

Listeners can open that link again or select the download and click **Check for updates**. Each check asks the named peer for its current listing. Hypertella reports **Up to date** if the same audio is already in the local library, even under another name. A new episode downloads separately, keeping the old one. If the publisher is unreachable, Hypertella identifies a previous local copy when available. Checks only run on request.

Choose **Copy link → This exact version** for a particular episode. That link can use any peer with matching content. In Search results and Downloads, the menu shows which peer supplies the latest version. A download still waiting for its first source only has an exact link.

**Copy peer link** in Diagnostics lets a friend browse your files. Select a search and click **Copy search link** to share its terms.

| Link | What happens when you open it |
| --- | --- |
| `hypertella://file/sha256/<64 hex digits>` | Adds the file to Downloads. The filename and size appear when a source replies. |
| `hypertella://peer/<64 hex digits>` | Browses the peer's shared files. |
| `hypertella://peer/<64 hex digits>/latest_podcast.mp3` | Checks that peer's current version and downloads it if needed. |
| `hypertella://search?q=linux+iso` | Searches for `linux iso`. |

To open links from other apps on **Linux and Windows**, put the executable in its permanent location and run `hypertella --register-links` once as your normal user. Run it again if you move the executable. On **macOS**, open the app bundle from Applications. Only the `hypertella:` scheme is registered. Your magnet handler stays unchanged.

Opening a link brings the desktop forward. If it's offline, review the shared folder and click **Start**. Browses can begin immediately after Start. Searches wait for a peer connection. A silent search or browse gets two more attempts, each after 20 seconds without a result or error. **Close search** cancels it. An empty listing is a completed browse.

**File links start downloads automatically once a source is available. Completed files are shared by default.** An exact link keeps its download ID while waiting for peers, looking for sources and transferring. Opening the same exact link selects the existing default download. Unresolved files stay queued across restarts and retry with increasing delays. You can pause, remove or retry them from Downloads. A plain SHA-256 URN or SHA-256 magnet pasted into Search only looks for copies.

Latest-version links require a unique filename in the peer's browse listing, which shows up to 1,000 files and omits folders. Use an exact link if the filename is ambiguous or outside the listing.

## Find files on the network

Once you see connections in **Peers**, type a few words such as `field recordings` into **Search** and press Enter. Hypertella matches words in file and folder names. Peers that receive a search can read its terms.

Hypertella shows one row for files with the same SHA-256 and size. **Sources** counts the peers offering the file. **Offers** includes alternate filenames. Click **Download** to save one copy. If a transfer stalls, Hypertella can continue from another known source.

- Click **Sources…** to see all known filenames and peers. Select a name and click **Download copy** to save it separately.
- Click **Find more sources** in that list to search for the same file under any name. Matching replies also help unfinished downloads.
- Select a result and click **Browse source** to see what else that person shares.
- Click **Copy URN** to copy the file’s exact identifier. Paste it into **Search** to find identical copies under different names.
- To keep a download out of your public listing, click **Save as…** and choose a location outside your shared folder.

**No results?** Give the search a few seconds. Each search reaches only part of the network, so trying again can find different sources. If you know who has the file, use their public key to browse directly while they’re online.

## Manage downloads

Open **Downloads** to check progress, pause a transfer or resume it later. Double-click a row to see the destination, sources and any errors. **Remove** deletes an unfinished file, so choose **Pause** if you want to keep your progress.

Open **Uploads** to see which files peers are getting from you. The tab shows the number of active uploads or a dot for new activity since your last visit. Double-click a row for the full peer key, times and requested byte range. **Sent** means Hypertella wrote the requested bytes to the stream. **Acknowledged** means the peer’s transport confirmed receipt. Peers do not report whether they saved or verified the file. The last 100 finished requests stay visible until you stop the client.

![Downloads showing four completed files and a fifth transfer in progress](docs/downloads.png)

Closing the window saves your queue and quits. Minimizing keeps transfers running in the background. On Linux with a visible X11 tray icon, minimizing hides the window in the tray. Click the icon to reopen it. If the panel goes away, Hypertella reopens the window. Without a tray icon, minimizing keeps the window in the taskbar.

## Use the terminal

Run the same executable with `--cli`, for example `./hypertella-linux-x64 --cli`. Terminal mode connects immediately using `hypertella.json` in the current directory. To prepare a profile offline, run `./hypertella-linux-x64 init` first and check the contents of `downloads/`.

To use an existing profile, choose **Profile → Open…** in the desktop app or pass `--config path/to/hypertella.json` on the command line. Stop the first client before opening that profile in another.

<details>
<summary>Where is my desktop profile?</summary>

The **Profile** tab shows the current file. The default locations are

- **Windows** — `%LOCALAPPDATA%\hypertella\hypertella.json`
- **macOS** — `~/Library/Application Support/hypertella/hypertella.json`
- **Linux** — `~/.local/share/hypertella/hypertella.json` or `$XDG_DATA_HOME/hypertella/hypertella.json` if set

</details>

[Terminal commands and examples](CLI.md) · [Profile settings](CLI.md#configuration)

## Help improve Hypertella

[Report a problem or suggest an improvement](https://github.com/gnutonium/hypertella/issues). Include your operating system, Hypertella version and the steps you took. Leave out your profile file and redact personal paths, peer keys and search terms from screenshots or logs.

Hypertella is a fork of [Gnutonium](https://github.com/gnutonium/Gnutonium).

[Rust library](LIBRARY.md) · [Protocol](DEVELOPER.md) · [Contributing](CONTRIBUTING.md) · [GPL v3](LICENSE)
