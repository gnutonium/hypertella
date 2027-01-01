# Embedding Hypertella in a Rust application

`Client` runs discovery, file indexing, searches and downloads on a background thread. Your application controls the client through Rust methods and receives events. It owns the user interface and signal handling. You can use the library from a regular thread, a GUI event loop or an async runtime.

Add the local checkout to your application's `Cargo.toml`. Disabling the default features leaves out the CLI.

```toml
[dependencies]
hypertella = { path = "../hypertella", default-features = false }
```

## Open a profile

A profile stores the client’s settings and private identity seed. Give each running client its own profile and data directory. **The downloads folder is shared**, including completed downloads. Check the folder before connecting.

This example creates a profile on first use and prints the client's current role. Peer discovery and the first scan continue after `Client::open` returns.

```no_run
use hypertella::{Client, Result};

fn main() -> Result<()> {
    let client = Client::open("data/hypertella.json")?;
    let status = client.status().wait()?;
    println!("Role: {}", if status.ultra { "ultrapeer" } else { "leaf" });
    client.shutdown()
}
```

Use `.wait()` on a blocking thread. In async code, await the request directly with `client.status().await?`. Startup and `shutdown()` can block, so keep them outside the rendering loop. Shutdown saves the profile and download queue and joins the worker. Dropping the client starts shutdown in the background. Call `shutdown()` before reusing a profile or exiting the application.

## Configure a new client

`Config` sets how a client discovers peers, chooses a role and manages downloads. The default client uses automatic role selection and public HyperDHT discovery. For a low-memory device, you can keep the client in leaf mode and limit it to one active download.

```no_run
use hypertella::{Client, Config, Mode, Profile, Result};
use std::path::Path;

fn start(path: &Path) -> Result<Client> {
    if path.try_exists()? {
        return Client::open(path);
    }
    let config = Config {
        mode: Mode::Leaf,
        download_queue_size: 1,
        ..Config::default()
    };
    Client::start(Profile::configure(path, config)?)
}
```

The example preserves existing settings. Calling `Profile::configure` on an existing profile replaces all settings, including the block list, and keeps the identity. For local tests, use a fresh profile with `bootstrap: Some(vec![])` to skip public bootstrap.

## Poll from a GUI

A GUI can poll a pending command for its reply without blocking the rendering loop. Submit the command once, store the returned `Request<T>` between frames and poll it with `try_recv()`. For example, initialize `pending` with `Some(client.status())` and call this function on each frame.

```rust
use hypertella::{Request, Result, Status};

fn poll_status(pending: &mut Option<Request<Status>>) -> Result<Option<Status>> {
    if let Some(reply) = pending.as_mut().and_then(Request::try_recv) {
        *pending = None;
        return reply.map(Some);
    }
    Ok(None)
}
```

A pending request returns `None`. Once it returns a reply, discard the request. Dropping a request leaves the submitted command in effect. The command queue holds 32 entries. A full queue returns an error through the request.

Read notifications with `client.try_event()?` until it returns `None` or you reach your frame budget. Async callers can use `client.event().await?`. The client retains the latest 128 events. If you receive `Event::Lagged`, refresh the displayed state from the client.

## Search and download

A search finds peers offering a file, and a download job tracks the transfer from one or more of those peers.

1. Wait for a peer connection. Submit `client.search("trumpet")` and keep the search number from the reply. On `Event::Results` for that number, refresh with `client.grouped_results(number)`. Each group has an ordered list of offers and a distinct source count. Use `client.results(number)` for the flat list. For a direct listing, use `client.resolve("p1")` to look up a connected peer’s key, then pass the key to `client.browse(key)`. The reply contains a search number for the listing.
2. Submit `client.download(hit.result_no, None)` for a selected result. The reply gives a job ID. `None` selects the shared downloads folder. Close the search with `client.clear_search(number)` when you no longer need the results. Downloads continue independently.
3. Handle `Event::Download` for status updates. Poll `client.download_summaries()` for progress and source counts. Use `client.job(&id)` for one job’s full source history or `client.downloads()` for every job with its sources. Use `pause` and `resume` with a job ID. **Removing a job deletes any unfinished file.**

`SearchInfo.results` counts distinct SHA-256 and size pairs, while `SearchInfo.offers` counts individual hits. Use `client.sources(hit.result_no)` to list peer and name combinations across all open searches and browses. Each offer keeps its own result number. To save separate files, call `client.download_copy(hit.result_no)` for each desired name. Default downloads of the same file share an unfinished job. Each job can resume from additional peers learned later.

Use `client.uploads()` for active uploads and the last 100 finished GET requests in this session. Each row identifies the requesting peer, the local file, the requested range and the bytes written to the stream. `UploadState::Acknowledged` indicates transport receipt. Neither this nor `UploadState::Sent` confirms remote verification. `client.status()` includes `active_uploads` and the session counter `uploads_started`.

For local files, `client.shares()` returns a read-only snapshot of the catalog. Refresh it after `Event::ScanComplete` and release old snapshots to free their memory.

### Links and downloads by hash

Use `client.check_latest(peer, "latest_podcast.mp3")` to resolve a filename through that peer's authenticated browse listing. The reply is `Latest::Current(path)` for a matching local copy, `Latest::Queued(id)` for a transfer, or `Latest::Cached { path, reason }` if the check failed and an earlier copy is available. Missing or ambiguous names in a successful listing return an error. Check `client.shares().await?.published(name)` before sharing a filename link. Each check runs once on demand.

For a file link, call `client.download_by_hash(hash)` with the 32-byte digest. The reply gives a persistent download ID even before discovery. `client.download_overview()` returns a single snapshot of transfer summaries and unresolved requests. `pending_downloads()` lists only the latter. `job(id)` and `downloads()` cover transfers with a known offer. The first matching offer from a browse or search converts the request to a transfer with the same ID. Pausing and removing work in both phases.

`client.search_link(text)` and `client.browse_link(key)` return a search number on dispatch. Wait for a search connection before calling `search_link`. Check `SearchInfo.link_attempt` for the current attempt. Each link gets up to three attempts after silence, with 20 seconds per attempt. Clearing the search cancels remaining attempts. Ordinary `search` and `browse` retain their existing behavior.

## Identify a search peer

To connect to a specific peer, call `client.connect(key)`. Check `Event::PeerConnected` or `client.peers()` for success.

`client.peers()` lists each connected search peer by its authenticated public key (`peer.key`). Each entry also includes the software identity the peer reports in HELLO. Read `software.vendor` for the four printable ASCII bytes and `software.version` for the major, minor and patch bytes.

## Open an application stream

DIRECT opens a fresh encrypted stream to a known public key. Either peer can initiate it, including two leaves with no search links. Keep the client running while using its streams.

The receiving application registers an exact, case-sensitive protocol name and version. Wait for a request with `recv().await` or poll with `try_recv()`. Check the peer key and any initialization entries before accepting.

```no_run
use hypertella::{Client, Key, PeerError, Result, wire};

async fn listen(client: &Client, allowed: Key) -> Result<()> {
    let mut listener = client.listen_direct("echo", 1).await?;
    while let Some(incoming) = listener.recv().await {
        if incoming.expired() {
            continue;
        }
        if incoming.peer != allowed {
            incoming.reject(PeerError::new(wire::DENIED, "Invitation required")?)?;
            continue;
        }
        let mut connection = incoming.accept().await?;
        if let Some(message) = connection.stream.read().await? {
            connection.stream.write(&message).await?;
        }
        connection.stream.shutdown().await?;
    }
    Ok(())
}
```

On the initiating side, the request completes when the peer accepts. The two applications can then exchange their own messages. Each nonempty write produces one message for the remote reader.

```no_run
use hypertella::{Client, DirectRequest, Key, Result};

async fn echo(client: &Client, peer: Key) -> Result<()> {
    let mut request = DirectRequest::new("echo", 1)?;
    request.insert("tag", b"example")?;
    let mut connection = client.open_direct(peer, request).await?;
    connection.stream.write(b"hello").await?;
    let reply = connection.stream.read().await?;
    assert_eq!(reply.as_deref(), Some(&b"hello"[..]));
    connection.stream.shutdown().await?;
    Ok(())
}
```

Read an initialization value with `incoming.request.extensions().get("tag")`. To handle a remote rejection, use `error.downcast_ref::<PeerError>()` and check `code`. A `wire::BUSY` reply indicates a temporary limit. The optional `explanation()` is peer-supplied text.

The client allows up to 16 pending or active DIRECT sessions, including up to four per peer. A listener queues up to eight requests. The connection timeout bounds negotiation. Apply your own message limits and idle deadlines after acceptance. Dropping a pending request declines it. Dropping the listener ends its registration. Blocking the peer or stopping the client ends its streams.
