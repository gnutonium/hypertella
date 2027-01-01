# Hypertella

<center>
  <img src="docs/search.png" alt="Hypertella screenshot: Searching for field recordings with one file selected for download">
  <table align="center">
    <thead>
      <tr>
        <th>System</th>
        <th>Download</th>
      </tr>
    </thead>
    <tbody>
      <tr>
        <td>Windows</td>
        <td>
          <a href="https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-x64.exe">x64</a> ·
          <a href="https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-windows-arm64.exe">ARM64</a>
        </td>
      </tr>
      <tr>
        <td>macOS</td>
        <td>
          <a href="https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-arm64.tar.gz">Apple silicon</a> ·
          <a href="https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-macos-x64.tar.gz">Intel</a>
        </td>
      </tr>
      <tr>
        <td>Linux</td>
        <td>
          <a href="https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-x64">x64</a> ·
          <a href="https://github.com/gnutonium/hypertella/releases/latest/download/hypertella-linux-arm64">ARM64</a>
        </td>
      </tr>
    </tbody>
  </table>
</center>

Hypertella lets you transfer and publicly share files between **Windows, macOS and Linux** systems. You can search files shared by other users and host links to your files via the `hypertella://` protocol handler.

**Hypertella is an experimental prototype** and you may be one of only a few peers in the initial network. Try [sharing a file with a friend](#share-a-file).

Learn how the protocol works [here](DEVELOPER.md)

## Share a File

**Files in your share directory are publicly viewable.**

1. Put a file in your shared folder and click **Start**.
2. In **Shares**, select the file, click **Copy link** and choose a version.
3. Send the link to your friend. They can click **Start** and paste the link into **Open link…**.

## Download a File

Search by filename and click "Download". **Files you have previously downloaded are publicly seeded.**

## Share Hypertella Links

Hypertella has a URL scheme to allow for content sharing. It's kind of like a [magnet link](https://en.wikipedia.org/wiki/Magnet_URI_scheme).

| URL | Action |
| --- | --- |
| `hypertella://peer/<public-key>` | Browse a peer's files. |
| `hypertella://peer/<public-key>/<filename>` | Download a file a peer has by filename. |
| `hypertella://file/sha256/<checksum>` | Download an exact version of a file. |
| `hypertella://search?q=<query>` | Search the entire network for a certain file. |

<details>
<summary>Live example links you can try</summary>

<pre>hypertella://peer/806b06b1301bdf03d19502e5497792ad3cbe086fe47006747ef290b348ec95de</pre>

<pre>hypertella://peer/806b06b1301bdf03d19502e5497792ad3cbe086fe47006747ef290b348ec95de/welcome-to-hypertella.mp3</pre>

<pre>hypertella://file/sha256/76fafa423854f395dea0074a927e163ce88353d2081514869822ef8e6630f4ec</pre>

<pre>hypertella://search?q=welcome-to-hypertella.mp3</pre>

</details>

On Windows and Linux, run `hypertella --register-links` to open links from other apps. On macOS, open Hypertella from Applications once.

---

Hypertella is a fork of [Gnutonium](https://github.com/gnutonium/Gnutonium).

[Rust library](LIBRARY.md) · [Protocol](DEVELOPER.md) · [Contributing](CONTRIBUTING.md) · [GPL v3](LICENSE)
