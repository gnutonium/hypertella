# Embedding Hypertella in a Rust application

`Client` runs discovery, file indexing, searches and downloads on a background thread. Your application controls the client through Rust methods and receives events. It owns the user interface and signal handling. You can use the library from a regular thread, a GUI event loop or an async runtime.

Add the local checkout to your application's `Cargo.toml`. Disabling the default features leaves out the CLI.

```toml
[dependencies]
hypertella = { path = "../hypertella", default-features = false }
```

## Open a profile

Give each running client its own profile and data directory. **The downloads folder is shared**, including completed downloads. Check the folder before connecting. The profile contains a private identity seed.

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

The default client uses automatic role selection and public HyperDHT discovery. For a low-memory device, you can keep the client in leaf mode and limit it to one active download.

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

The example preserves existing settings. Calling `Profile::configure` on an existing profile replaces all settings, including the block list, and keeps the identity and cached peers. For local tests, use a fresh profile with `bootstrap: Some(vec![])` to skip public bootstrap.

## Poll from a GUI

A command returns a `Request<T>`. Submit it once, store it between frames and poll it with `try_recv()`. For example, initialize `pending` with `Some(client.status())` and call this function on each frame.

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

1. Wait for a peer connection. Submit `client.search("trumpet")` and keep the search number from the reply. On `Event::Results` for that number, refresh with `client.grouped_results(number)`. Each group has an ordered list of offers and a distinct source count. Use `client.results(number)` for the flat list. For a direct listing, use `client.resolve("p1")` to look up a connected peer’s key, then pass the key to `client.browse(key)`. The reply contains a search number for the listing.
2. Submit `client.download(hit.result_no, None)` for a selected result. The reply gives a job ID. `None` selects the shared downloads folder. Close the search with `client.clear_search(number)` when you no longer need the results. Downloads continue independently.
3. Handle `Event::Download` for status updates. Poll `client.download_summaries()` for progress and source counts. Use `client.job(&id)` for one job’s full source history or `client.downloads()` for every job with its sources. Use `pause` and `resume` with a job ID. **Removing a job deletes any unfinished file.**

`SearchInfo.results` counts distinct SHA-256 and size pairs, while `SearchInfo.offers` counts individual hits. Use `client.sources(hit.result_no)` to list peer and name combinations across all open searches and browses. Each offer keeps its own result number. To save separate files, call `client.download_copy(hit.result_no)` for each desired name. Default downloads of the same file share an unfinished job. Each job can resume from additional peers learned later.

Use `client.uploads()` for active uploads and the last 100 finished GET requests in this session. Each row identifies the requesting peer, the local file, the requested range and the bytes written to the stream. `UploadState::Acknowledged` indicates transport receipt. Neither this nor `UploadState::Sent` confirms remote verification. `client.status()` includes `active_uploads` and the session counter `uploads_started`.

For local files, `client.shares()` returns a read-only snapshot of the catalog. Refresh it after `Event::ScanComplete` and release old snapshots to free their memory.
