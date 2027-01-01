# Hypertella command guide

[First download](README.md) · [Search](#find-files) · [Downloads](#manage-downloads) · [Sharing](#share-files) · [Connections](#connect-to-peers) · [Settings](#configuration) · [Scripts](#scripted-usage)

## Start Hypertella

The examples use `hypertella` as the executable name. Substitute the path to your download, such as `./hypertella-linux-x64`. Use `hypertella --cli` in the directory where you want to keep your profile. This connects immediately. Without arguments Hypertella opens the desktop on graphical systems. On Linux without a display it starts the terminal. Use `init` to create a config without connecting, `status` for the download monitor, or `run` as an alias for `--cli`. These commands and `--exec` bypass the desktop. Add `--config path/to/hypertella.json` to select a profile. Use `--help` for startup options.

**Hypertella shares the downloads folder by default.** Check its contents before connecting.

### Desktop links

Use **Open link…** (**Ctrl+O** or **⌘O**) or run `hypertella --open "hypertella://search?q=linux+iso"` without registering a handler. Specify `--config <file>` before `--open` to target a desktop launched with that profile. A new desktop waits for **Start** before connecting.

To open links from other apps on Linux or Windows, register the installed executable for the current user with `hypertella --register-links`. On macOS, open `Hypertella.app` once.

On Linux, registration writes a separate hidden `hypertella-links.desktop` under `$XDG_DATA_HOME/applications` (normally `~/.local/share/applications`) and uses `xdg-mime` from xdg-utils. Check the association and try a link with these commands.

```sh
xdg-mime query default x-scheme-handler/hypertella
xdg-open 'hypertella://search?q=linux+iso'
```

## Find files

Type these commands at the Hypertella prompt. Press **Enter** to run a command. Type `help` for a command list.

| Command | What you get |
| --- | --- |
| `search linux iso` | A new search, such as `q1`. You can also use `query linux iso`. |
| `queries` | Open searches and how many matches each has. |
| `results` | Files grouped by search, with a number beside each file. |
| `sources 2` | All known filenames, result numbers and source keys for the same file across open searches and browses. |
| `results q1` | Just the files from search `q1`. |
| `info 2` | The size, source and other details of result 2. |
| `magnet 2` | A magnet link for result 2. |
| `link 2` | A Hypertella file link containing only the SHA-256. |
| `publish latest_podcast.mp3` | Print a stable link to this filename in your current shares. |
| `open hypertella://peer/<public-key>/latest_podcast.mp3` | Check the publisher's current episode. Download it if needed. |
| `open hypertella://search?q=linux+iso` | Open a search for `linux iso`. Use `%2B` for a literal plus sign. |
| `open hypertella://peer/<public-key>` | Start a browse and return its search ID. |
| `open hypertella://file/sha256/<hash>` | Queue a download immediately, even before a peer connects. |
| `clear q1` | Close search `q1` and remove its results. |
| `clear` | Close all searches. Downloads keep running. |

Search by words or by a complete `urn:sha256:<64 hex digits>`. The `shares` and `info` commands display these identifiers. Word searches match parts of words in filenames and folder names. Every search term must match the same relative path. For example, `search cafe tan` matches `Café/Tango.mp3`. A search starts nearby and expands after roughly one and three seconds if fewer than ten distinct files have arrived. An exact hash search counts distinct peers instead. It samples the network, so repeating a rare search may find different sources. `clear q1` cancels later rounds.

If you have no peers yet, wait for a connection and repeat your search. Once you see a search ID, you can run `results` again as more replies arrive.

Link searches and browses retry twice after 20 seconds of silence per attempt. A result, an empty listing or an explicit error ends the retries. A SHA-256 magnet or URN runs an exact search without downloading. File links take only 64 hexadecimal digits after `/sha256/`. Extra metadata is rejected. The peer supplies the name and size.

Use `publish "my show.mp3"` for a name with spaces. This prints a link for an already shared file. To update the episode, replace it in the shared folder and run `rescan`. The filename must match exactly, including case. A publisher's listing omits directories and includes up to 1,000 files. Conflicting files with the same name cause an error.

Each `open` checks that peer again. The shared library can satisfy the request under any filename with the same SHA-256. New versions keep older downloads intact. The local queue remembers up to 128 recent combinations of peer key, filename and hash so it can identify the last available copy when the publisher cannot be reached.

For a queued file link, `downloads` and `status` show the download ID and hash until a source replies. `pause`, `resume` and `remove` work during lookup. The download keeps the same ID when the transfer starts. If the first three searches find no source, automatic retries back off from 30 seconds to a maximum of five minutes. Use `resume d1` to retry sooner.

### Browse one person's files

If you like a file in the results, you can ask the person sharing it what else they have.

1. Type `info 2`, replacing `2` with the file's result number.
2. Copy the public key from the `source` line and type `browse <key>`.
3. Type `results` to see the listing. Download any file by its result number.

To browse someone you're already connected to, type `peers` and use an ID from the first column, such as `browse p1`.

## Manage downloads

Use the **result number** to start a download. Hypertella gives the download its own **ID** so you can manage it even after you close the search.

| Command | What it does |
| --- | --- |
| `download 2` | Queue result 2 or reuse its unfinished default download. |
| `download-copy 2` | Start a separate download under the selected filename. |
| `downloads` | List downloads with their IDs, progress and status. |
| `info d1` | Show the save location, sources and any errors for download `d1`. |
| `pause d1` | Stop temporarily and keep the partial file. |
| `resume d1` | Continue a paused download or retry a failed one. |
| `clear complete` | Remove finished downloads from the list and keep the files. |
| `remove d1` | Remove the download and delete its incomplete file, if any. |

Results with identical SHA-256 and size share a row. Use `sources 2` to see alternate names. If their result numbers are 2, 7 and 9, `download-copy 2,7,9` saves three files. A job tries one peer at a time and can resume from another matching source. To find more peers, run `info 2` and search for the full SHA-256 URN. New replies automatically supply matching jobs with more sources.

**Removing a download deletes unfinished work immediately.** Use `pause` if you want to continue later. `clear d1` does the same thing as `remove d1`.

### Choose where to save a file

Finished files normally go in `downloads`. To pick a different name or folder for a single result, put the path after the number. Quote paths with spaces.

```text
download 2 "Images/Linux desktop.iso"
```

Relative paths start in the directory where you launched Hypertella. Choose a new filename unless you're resuming the same file. Hypertella accepts an existing file only if it’s a regular file with a single link, smaller than the expected download and unused by other jobs. **Removing the unfinished job deletes that file.** If verification fails, resuming clears its contents and starts the download from scratch.

Hypertella records the file’s identity. If another file takes its place, removing the job leaves the replacement alone. If a queue from an earlier version lacks that record, Hypertella leaves the existing partial untouched. To continue, check the partial, remove the old job, then download the same result using the partial’s path.

### Work with several items at once

Choose individual files with commas or a range with a dash. For searches and downloads, include the letter at both ends of the range.

| Example | What it does |
| --- | --- |
| `download 1,3-5` | Download results 1, 3, 4 and 5. |
| `results q1,q3` | Show two searches together. |
| `pause d1-d3` | Pause downloads d1 through d3. |
| `downloads active,queued` | List files in progress or waiting to start. |
| `resume paused` | Continue every paused download. |

Use `download 2,3` for two files. A space changes the meaning. `download 2 3` saves result 2 to a file named `3`.

Ranges skip gaps. If you name a missing ID individually, Hypertella stops before making any changes. If several results point to the same file, they can become sources for a single download.

### Check a download's status

| Status | What it means |
| --- | --- |
| `queued` | Waiting for a free slot or another attempt. |
| `active` | Trying to get the file from a peer. |
| `paused` | Waiting for you to run `resume`. |
| `verifying` | Checking the downloaded file. |
| `complete` | The file is ready. Use `info d1` to find it. |
| `failed` | Transfers stopped. Check `info d1` for the error and retry with `resume d1`. |
| `verification_failed` | The file didn't match the expected checksum. Resuming discards that copy and starts over. |

To find both kinds of failure, use `downloads failed,verification_failed`.

### Clear a list

Check the list with `downloads` or `queries` first. A status after `clear` applies to downloads. Include `searches` to close searches by status.

| Command | Effect |
| --- | --- |
| `clear searches failed` | Close failed searches. Search filters also include `active` and `complete`. |
| `clear searches all` | Close every search, just like `clear`. |
| `clear downloads all` | Cancel all downloads and clear the list. **Deletes every incomplete file in the list.** Finished files stay on disk. |

## Watch downloads

Keep Hypertella running. In a second terminal, use the same folder and config file to run `hypertella status`. The monitor checks the saved queue once a second and prints the list when it changes. Hypertella saves byte progress about once a second and saves status changes immediately. After a restart, it reads progress from each partial file.

Each row shows the download ID, status, completed and total bytes, and filename. Type `q` and press **Enter** to close the monitor. Redirecting input or output prints a single snapshot.

For a log in the main window, type `monitor downloads`. Use `monitor on` for all activity and `monitor off` to stop logging.

## Share files

Put files you want to share in the downloads folder shown at startup. Move files out to stop sharing them. The first scan runs in the background. `status` shows its progress and `shares` lists files as they become available. Use `rescan` to start a new scan when one is not already running. Quitting keeps the completed file hashes for next time.

Searches match an archive’s own path or SHA-256. Files inside an archive are excluded from the index.

## Connect to peers

HyperDHT discovers ultrapeers automatically. Leaves connect to ultrapeers and can browse or download directly from any source. Two leaves cannot open a search session with each other. Public keys have 64 hexadecimal digits. Run `status` for your public key and `peers` for connected public keys. The direction column shows who opened the search connection. Short IDs such as `p1` last for one session.

Either side can open the connection for a browse or download. Hypertella can request a callback over a search link or along a recent result’s route. Peers forwarding the request see both public keys. File data goes directly between the two endpoints.

| Command | Effect |
| --- | --- |
| `connect <key>` | Try one search connection now. If all slots are full, try again later. |
| `browse p1` | List up to 1,000 shares directly from that peer. |
| `block <key>` | Drop that key’s connections and reject future ones. |
| `blocked` | Show blocked keys. |
| `unblock <key>` | Permit that key again. |
| `save` | Save the profile and download queue. |
| `quit` | Save and close the client. |

The prompt’s `status` shows the percentage of routing bits in use and counts of sent, filtered, dropped and duplicate queries. High occupancy means the filter may pass more unrelated traffic. A routing update can take about a second per link to propagate.

## Configuration

Edit `config` in `hypertella.json` while stopped. Leave `state` alone and keep it private. The identity seed determines your key. Use a different config and data directory for each instance. For example, start two clients with `hypertella --cli --config alice/hypertella.json` and `hypertella --cli --config bob/hypertella.json`.

| Setting | Default and meaning |
| --- | --- |
| `dataDir` | The config directory. Relative folder settings resolve here. |
| `downloadsDir` | `downloads`, the shared folder and default destination. |
| `incompleteDownloadsDir` | `incomplete`, outside the shared folder. |
| `downloadQueueSize` | 6 concurrent transfers. |
| `downloadMaxActivePerHost` | 2 per source public key. |
| `verifyDownloads` | Verify the complete SHA-256, including any resumed prefix. Enabled by default. |
| `mode` | `auto` selects the role. Use `leaf` or `ultra` to keep a fixed role. |
| `blockedKeys` | Public keys to reject. Empty by default. |
| `monitorIgnoreEvents` | Event names to hide from the CLI monitor and desktop Diagnostics log. Use `["SCAN_COMPLETE"]` to hide successful scans. Scan errors are always shown. Empty by default. |
| `maxUltrapeerConnections` | 3 for a leaf, 40 for an ultrapeer. |
| `maxLeafConnections` | 100 leaf slots on an ultrapeer. |
| `rescanSharesSec` | 30 seconds between automatic scans. |
| `downloadRetryLimit` | 10 attempts without progress per source. |
| `downloadRetryBackoffSec` | 60 seconds before retrying a source. |
| `downloadIdleTimeoutMs` | 60,000 milliseconds of inactivity. |
| `connectTimeoutMs` | 30,000 milliseconds to connect. The direct attempt and any PUSH callback share this deadline. |
| `maxConnections` | 140 search peers in total across both roles. |
| `bootstrap` | Optional array of HyperDHT bootstrap addresses in host:port form. Omit for the public DHT. |

### Automatic role selection

In `auto` mode the client starts as a leaf. After a successful discovery it can become an ultrapeer if it finds no peers or if the available ultrapeers stay full. Promotion requires **more than 2 GiB of available RAM**. If the reading is low or unavailable, the client stays a leaf and tries again later. A drop in available memory alone does not demote an existing ultrapeer.

Use `leaf` on a device that should never route other clients’ searches. Use `ultra` to provide routing even when the memory check would prevent automatic promotion.

## Scripted usage

In a terminal, use one `--exec` per command. This example allows five seconds for discovery and five seconds for replies.

```sh
hypertella run \
  --exec 'sleep 5' \
  --exec 'search linux iso' \
  --exec 'sleep 5' \
  --exec 'results' \
  --exec 'quit'
```

Increase the delays on a slow network. `sleep` accepts fractions of a second. Commands run in order, even after an error. End with `quit` if you want Hypertella to close.
