# Hypertella wire protocol

The [node](src/node.rs) uses [HyperDHT](src/transport.rs) for discovery and authenticated encrypted streams. Only the owner indexes its files. Peers retain lossy routing summaries for the life of a search connection. The DHT carries no file records. A peer that receives a query, hit or browse response can see its contents.

## Discovery and roles

Each persistent 32-byte seed identifies a node by a 32-byte public key. Every node announces its listener under the HyperDHT hash of its public key. Only ultrapeers announce on the discovery topic, SHA-256 of the UTF-8 string `hypertella/2/public`.

On startup the node tries explicit keys and a shuffled cache of up to 32 recent ultrapeers. It deduplicates and shuffles discovery results and retains up to three distinct HyperDHT relay addresses per key for the connection attempt. With no spare mesh slots it skips the topic lookup and renews announcements every 180–240 seconds. With spare slots it refreshes after 45–75 seconds, or 5–10 seconds when disconnected. Losing a peer can accelerate this schedule.

A leaf maintains up to three ultrapeer connections by default. An ultrapeer accepts up to 40 mesh neighbors and 100 leaves. When at least four mesh neighbors occupy a full mesh, an incoming ultrapeer with spare mesh capacity can replace a neighbor. A randomized 60–180 second cooldown limits turnover. Role and overall caps still apply at admission.

A lookup needs at least one reply from a DHT node to count as successful. A failed lookup resets the election timer and suspends automatic promotion until a lookup succeeds. In auto mode an isolated leaf can promote immediately after a successful lookup returns no eligible peers and there are no pending outbound attempts. Otherwise an uninterrupted shortage of leaf slots across all attached ultrapeers, including no connections, triggers promotion after 20–90 seconds. An automatic ultrapeer with no leaves can demote after 10 minutes plus 20–90 seconds if it has at least three neighbors, all have at least eight leaf slots and at least one has a lower key. This avoids simultaneous demotion of every member of an isolated group. A role change renegotiates search links. Direct transfers have independent streams. See [overlay.rs](src/overlay.rs).

Both automatic promotion paths sample [available RAM](src/memory.rs) only when promotion is due. A reading of 2 GiB or less, or an unavailable reading, prevents promotion. An isolated leaf can retry at the next successful empty lookup. A sustained shortage must wait another randomized interval. This check does not disconnect an existing ultrapeer or override a manually selected role. A network made up entirely of low-memory clients needs a manually configured ultrapeer.

## Frames

Each encrypted message is one frame. Integers are unsigned and little endian. Numbers in brackets below are byte counts. Single-byte fields omit the count. The first byte selects the type. The version byte is `2`.

| Type | Fields following the type byte |
| --- | --- |
| 1 HELLO | version, role (0 leaf or 1 ultra), free leaf slots, free mesh slots |
| 2 ROUTE | replacement bitmap [32768] |
| 3 QUERY | TTL, hops, random ID [16], credits [2], query |
| 4 HIT | TTL, hops, query ID [16], result group on search streams. Only the result group on browse streams |
| 5 BROWSE | version |
| 6 GET | version, SHA-256 [32], offset [8], length [8] |
| 7 DATA | GET acknowledgement, chunk bytes, or empty browse terminator as described below |
| 8 ERROR | reason (1 unsupported request, 2 unavailable file, 3 bad range, 4 full role) |
| 9 PUSH | On a search stream, TTL, hops, ID [16], source key [32], requester key [32], signature [64]. As the first frame of a new stream, version, ID [16] |

The initiator sends HELLO, GET, BROWSE or a PUSH callback. For search, both peers send HELLO. Leaf-to-leaf search sessions are invalid. Free slot counts saturate at 255. A leaf must advertise zero free leaf slots. HELLO is exactly five bytes. Later HELLO frames from ultrapeers update capacity only. Roles are fixed during a session.

After HELLO, a leaf sends its ROUTE to its ultrapeer. Two ultrapeers exchange ROUTE frames. Search traffic follows this exchange. Malformed frames can close the stream. See [session.rs](src/session.rs) and [wire.rs](src/wire.rs).

## Routing summaries

[Tokenization](src/qrp.rs) applies NFKD, strips U+0300 through U+036F, lowercases, splits on non-alphanumeric characters and drops empty terms. Every query term must be a substring of a token from the same relative file path. Archive contents are excluded.

Each peer uses one fixed 32 KiB bitmap. For each overlapping five-byte window in a normalized token’s UTF-8 encoding, read the first four SHA-256 bytes as a little-endian integer and reduce modulo 229,376. Set that bit, least significant bit first within a byte. Reserve the top 32,768 bits for exact content searches. Set bit 229,376 plus the low 15 bits of the first little-endian 32 bits of the content hash. Unique file hashes cannot saturate the text partition.

A name query requires every five-byte window bit. Terms under five bytes impose no routing restriction. The local filename matcher still checks them. An exact query requires its hash bit. Collisions, saturation and combining multiple files can give false positives. Stale summaries can temporarily hide new shares. Summaries can reveal probable term or hash membership.

An ultrapeer ORs its local table with those of attached leaves only. The node batches changes and sends changed aggregates at most once per second, apart from session initialization and catch-up. Only terminal leaf deliveries and the last mesh hop use the recipient filter. Earlier mesh hops can reach files outside the next neighbor's summary.

At the default limits of 100 leaves and 40 ultrapeer neighbors, an ultrapeer retains 142 bitmaps including its local and aggregate tables. Their payloads use 4.4375 MiB regardless of how many bits are set. Handshake snapshots and queued updates take additional memory while in flight.

## Bounded searches

A query is byte 0 followed by up to 2,048 bytes of UTF-8 text, or byte 1 followed by a raw 32-byte SHA-256. The CLI accepts `urn:sha256:<64 hex digits>`. Control characters and queries without a searchable term are invalid.

[Policy](src/policy.rs) permits three rounds. The client starts at TTL 1 with 16 credits, then uses TTL 2 with 64 after one second and TTL 3 with 256 two seconds later. Expansion stops after ten distinct files for a name search or ten distinct source keys for a hash search. A fresh ID per round permits revisiting a neighborhood with a greater TTL. The origin merges identical offers from the same source. Clearing the search cancels later rounds.

The origin divides the budget among recipients. Every recipient spends one credit and may distribute only the remainder. A leaf never relays. Each matching terminal leaf gets one credit. With mesh candidates, at most half the available credits go to leaves. The rest split evenly across up to four randomly selected ultrapeers. Unused credits expire. Cooperating nodes therefore send at most 336 QUERY frames per search, excluding replies, control traffic and transport retries.

QUERY credits must be in the range 1–256. TTL must be positive and TTL plus hops cannot exceed four. Mesh forwarding decrements TTL and increments hops. A matching leaf can receive a final copy with TTL 1 within the hop bound. The first arrival establishes a reverse route for up to 120 seconds. [Routing](src/routing.rs) bounds this cache at 8,192 IDs and limits each route to 1,000 returned offers. The origin keeps up to 1,000 offers across all rounds of a search. Each peer can submit 10 queries per second with a burst of 40. The node forwards up to 200 queries per second with a burst of 800.

## Offers and direct transfers

Each responding peer sends at most one result group per query ID. A result group contains a count (1–50), source key [32] and that many offers. Each offer has SHA-256 [32], file size [8], filename length [2] and 1–1,024 UTF-8 bytes without controls. A direct hit must identify its sender. Routed hits start at zero hops with TTL equal to the query distance and follow the reverse route.

[Transfers](src/transfer.rs) use separate encrypted streams to the source key. BROWSE returns up to 1,000 offers in HIT groups and ends with a one-byte DATA frame. GET specifies a half-open byte range. The server checks for overflow, file changes and out-of-bounds requests. On success it echoes the entire request with the GET byte replaced by DATA. Subsequent DATA frames each carry 1–65,536 file bytes. The requested length ends the transfer. A downloader checks the acknowledgement before appending, rejects excess or truncated data, checks final size and by default verifies the SHA-256 of the entire file including any resumed prefix.

## PUSH callbacks

PUSH asks the source to open the transfer stream. For a search result three hops away, the HIT travels `source → B → A → requester`, PUSH takes `requester → A → B → source`, and the source connects directly to the requester. A and B see both public keys. Only the two endpoints see the subsequent BROWSE or GET and its response.

1. **Requester.** Try a normal HyperDHT connection. If it fails or stalls, send one PUSH with TTL 4 and hops 0 over the search link to the source, or back along a recent HIT for that source. Use a fresh ID consisting of Unix seconds [8] followed by random bytes [8]. Sign the concatenation `UTF8("hypertella/2/push") || ID || source || requester` with the requester's Ed25519 identity. Use raw bytes without length prefixes.
2. **Routing.** When sending a HIT, remember which link received it and which link it came from, keyed by the recipient link and source key. Keep the newest route for up to 120 seconds. A neighbor can request a callback directly without a HIT. At zero hops the requester must match the authenticated sender. At later hops require an ultrapeer that received a HIT for this source. Only ultrapeers forward, to one recorded link, decrementing TTL and incrementing hops. Drop expired requests, blocked keys and invalid hop counts. Never forward with TTL 1.
3. **Source.** Check that the source key is yours, the timestamp is within 120 seconds of your clock and the signature verifies under the requester key. Reject repeated IDs for 240 seconds and rate-limit callbacks. Dial the requester key once via HyperDHT. Send exactly `[9, 2] || ID` and wait for the ordinary BROWSE or GET. Never request a callback for a callback.

Accept a callback only for a pending pair of authenticated source key and ID. Use the first successful stream once and discard late arrivals. The reference client starts PUSH after the smaller of two seconds and a quarter of the connect timeout, or immediately on failure. Both attempts share the original deadline. With no route, only the direct attempt is possible.

### Signature test vector

This example uses Node.js `crypto.sign(null, message, privateKey)` and is [verified in Rust](src/wire.rs). All fields are hexadecimal. The fixed timestamp is for signature testing only.

```text
ID         00f15365000000000102030405060708
source     4242424242424242424242424242424242424242424242424242424242424242
requester  b346e29b09041ce21b2abf18f2641da15a5c575be77b716940d98eb4bec9e8ca
signature  79ed90cc10fe70946ac8c712cf0c6ff7bba1ccc520824b789a2d55ee9255e3e326e91651f27681345298980bdf5df064a414f4909da88093366c5773600f4a08
```

## Local resource and download policy

Search streams use 256 KiB read and write buffer limits in libudx. Incoming streams start with those limits. BROWSE and GET streams use 1 MiB per direction. These settings apply to transport buffers alone. Encryption, message queues and other client state use additional memory.

The client groups offers by SHA-256 and byte length, preserving every distinct peer and filename. An unfinished job can collect up to 64 sources automatically from open searches and browses, including later replies. It tries one source at a time and requests the remaining range after a failure. Paused jobs stay paused. Searching for more sources sends an ordinary exact-hash QUERY only when the user requests it.

The local index caches each digest against the canonical shared root, relative path, file identity, size and modification time. Multiple paths with identical content remain available for GET if one disappears. Exact searches return distinct filenames within the normal group limit.

The queue records the volume, file number and creation time when available for each partial. A mismatched or unknown identity prevents appending to or clearing the existing file. Removing the job leaves a replacement in place. If the partial is absent, the client can create a new one exclusively.
