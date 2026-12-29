# Hypertella wire protocol

Hypertella is a peer-to-peer protocol for locating shared files by name or SHA-256 hash and retrieving them from a peer that holds a copy. This document describes wire version 1.

[Discovery](#discovery-and-roles) · [Routing summaries](#routing-summaries) · [Search](#bounded-searches) · [Transfers](#offers-and-direct-transfers) · [Callbacks](#push-callbacks) · [Frame layouts](#frames) · [Client policy](#local-resource-and-download-policy) · [Example](#routed-transfer-example)

## Design goals

- **Keep file indexes local.** Each peer maintains a catalog of its own shared files. Peers exchange compact summaries to route searches and check their own catalogs to confirm matches.
- **Bound search traffic.** A search starts with nearby peers and expands in rounds. Limits on distance and the number of query copies keep traffic predictable at the cost of incomplete coverage. An empty result cannot establish that a file is absent from the network.
- **Transfer files directly.** The requester obtains file bytes directly from a peer offering the file, called the source. Either endpoint can open the connection. Requests identify content by hash and byte range, so a download can resume from a different source.

Peer discovery supplies the information needed to contact a peer by public key. File search identifies which peers offer particular content. A requester that already knows a source's key can browse its shares without searching the network.

## Discovery and roles

Each peer derives a stable 32-byte public key from a private 32-byte seed. [HyperDHT](src/transport.rs) provides a distributed hash table (DHT) for peer discovery and authenticated, encrypted streams between peers. The DHT contains no Hypertella file records. A successful lookup identifies a candidate for connection, but the peer may no longer be reachable.

Peers maintain long-lived connections called **search links**. Together these links form the search network, or overlay. Each peer has one of two roles in the overlay.

| Role | Search links | Responsibilities |
| --- | --- | --- |
| Leaf | Connects to ultrapeers | Originates searches and answers queries against its local catalog |
| Ultrapeer | Connects to leaves and other ultrapeers | Performs the same operations as a leaf, aggregates routing summaries and forwards queries and replies |

The links between ultrapeers form the **mesh**. A leaf can attach to several ultrapeers but never forwards traffic between them. This division lets a leaf participate in searches without maintaining connections to every peer it can reach. Both roles can provide and download files.

Every peer announces its listener under the HyperDHT hash of its public key. A requester can use that key to contact a specific peer. Ultrapeers also announce on a common discovery topic, the SHA-256 of the UTF-8 string `hypertella/1/public`. A new peer can look up this topic to find its first search links.

### Stream setup

Each Hypertella message is a **frame** carried on an encrypted stream. The first frame selects the purpose of the stream. A search stream begins with `HELLO` and carries many searches in both directions. A separate transfer stream carries a single request for a list of shares or a range of file bytes.

The [search handshake](src/session.rs) proceeds in two stages.

1. **Role and capacity.** The initiator sends `HELLO` with the wire version, role and available slots for leaves and ultrapeers. The receiver checks compatibility and capacity. If it accepts, it replies with its own `HELLO`. Two leaves cannot establish a search link.
2. **Routing information.** A `ROUTE` frame carries a summary of possible matches. On a leaf–ultrapeer link, only the leaf sends a summary. On a mesh link, both ultrapeers send one. Search traffic can begin once the required summaries have arrived.

Later `HELLO` frames from ultrapeers update capacity. Roles remain fixed for the life of a search link. A peer that changes role renegotiates its search links while existing transfers continue independently.

## Routing summaries

A **routing summary** is a fixed-size bitmap that represents possible matches in a catalog. An ultrapeer uses a neighbor's summary to avoid sending queries that the neighbor can rule out. The summary contains no mapping from filenames to peers.

### Local matching

A name search applies to the file's path relative to the shared folder, including folder names. The [catalog](src/catalog.rs) and [query parser](src/qrp.rs) normalize paths and queries identically. They apply Unicode NFKD normalization, remove characters U+0300 through U+036F, convert to lowercase, split on non-alphanumeric characters and discard empty terms.

Each query term must occur as a substring of a word in the same path. For example, `cafe tan` matches `Café/Tango.mp3`. The catalog excludes archive contents. An exact hash search compares the requested SHA-256 digest with the digest of the file's contents, independent of its path.

### Bitmap construction

Each bitmap occupies 32 KiB (262,144 bits). The first 229,376 bits represent text. The last 32,768 represent content hashes. The separate partitions keep large collections of distinct hashes from saturating the text filter.

| Search type | Input | Bit position |
| --- | --- | --- |
| Name | SHA-256 of each overlapping five-byte window within each normalized UTF-8 word | `value % 229376` |
| Exact hash | The file's SHA-256 digest | `229376 + (value % 32768)` |

In both cases, `value` is the unsigned little-endian integer in the first four bytes of the digest. Bit `i` uses mask `1 << (i % 8)` in byte `floor(i / 8)`.

The catalog sets the bits for every file. A query computes the same positions and passes the filter if all required bits are set. For example, `needle.bin` contributes text bits for `needl` and `eedle`. The term `bin` is shorter than five bytes and contributes no bits. It still participates in local matching.

A missing bit rules out a match in the catalog represented by that summary. A positive result is provisional. Two inputs can set the same bit, or different files can supply different parts of a query. A saturated filter passes every query. A stale summary can temporarily hide newly shared files.

### Aggregation and updates

An ultrapeer takes the bitwise OR of its own bitmap and the bitmaps of its directly attached leaves. It excludes summaries received from other ultrapeers. An aggregate therefore covers exactly one ultrapeer and its leaves, regardless of the size of the mesh.

A `ROUTE` frame replaces the previous summary on that link. The [node](src/node.rs) batches changes and publishes changed summaries at most once per second, except during initialization and catch-up. Peers keep received summaries for the lifetime of the search link.

## Bounded searches

The peer initiating a search is the **origin**. At the start of each round, the origin sends a `QUERY` containing the search text or exact hash and a random 16-byte ID. Copies in the same round share the ID. Each subsequent round uses a new ID so it can revisit peers reached in an earlier round.

On the first accepted copy, the [router](src/routing.rs) records the incoming link under the query ID. This establishes a return path for replies. The peer checks its local catalog and, if it is an ultrapeer, considers forwarding the query. It ignores subsequent copies with the same ID while the route exists. This prevents a query from circulating through cycles in the mesh.

### Distance and forwarding

A **hop** is one traversal of a search link. Routed frames carry two one-byte counters. The initial sender sets `hops` to zero. Each forwarder increments it by one. At the receiver, the distance from the initial sender is `hops + 1` links. The time to live (`TTL`) limits further forwarding.

The [wire decoder](src/wire.rs) requires `TTL ≥ 1` and `TTL + hops ≤ 4`. These constraints limit a routed frame to **four hops**. For queries, the initial TTL limits the number of links to ultrapeers, including the first link from a leaf. A final delivery to a leaf is permitted within the four-hop limit.

When forwarding a QUERY, an ultrapeer excludes the incoming link. It reduces TTL by one for a copy sent to another ultrapeer. A copy sent to a leaf always carries TTL 1. An incoming TTL of 1 therefore permits only leaf delivery. A frame arriving on the fourth hop has `(TTL, hops) = (1, 3)` and cannot be forwarded.

The outgoing TTL determines whether a neighbor's summary covers all possible destinations for that copy.

| Destination | Outgoing TTL | Routing decision |
| --- | --- | --- |
| Leaf | 1 | Require a match against the leaf's summary. The leaf cannot forward. |
| Ultrapeer | 1 | Require a match against its aggregate. Only that ultrapeer and its leaves remain reachable. |
| Ultrapeer | Greater than 1 | The query can travel beyond the aggregate's coverage, so the summary cannot rule out a match farther along the route. |

### Credits and search rounds

A distance limit alone allows the number of copies to grow exponentially as each ultrapeer forwards to multiple neighbors. A **credit** pays for one QUERY delivery. The origin divides a round's budget among its recipients. Each recipient consumes one credit and can distribute only the remainder. Unused credits expire.

The [credit allocation policy](src/policy.rs) assigns one credit to each selected leaf. When eligible ultrapeers exist, at most half the available credits go to leaves. The client divides the remaining credits as evenly as possible among up to four randomly selected eligible ultrapeers.

The [Rust client](src/client.rs) schedules up to three rounds. The largest initial QUERY TTL is 3, leaving room for a fourth hop to a leaf.

| Round | Elapsed time | Initial TTL | Credit budget | Maximum distance to a leaf |
| --- | ---: | ---: | ---: | ---: |
| 1 | 0 seconds | 1 | 16 | 2 hops |
| 2 | About 1 second | 2 | 64 | 3 hops |
| 3 | About 3 seconds | 3 | 256 | 4 hops |

The three budgets permit at most **336 QUERY transmissions** across cooperating peers. This bound excludes replies, control traffic and transport retries. Random neighbor selection means successive searches can reach different peers.

### Replies and return paths

An **offer** describes a matching file by its SHA-256 digest, byte length and filename. The source sends at most one `HIT` per query ID, containing its public key and a group of 1–50 offers. The offer omits parent directories even when a directory name matched the query.

The HIT echoes the query ID. Its initial TTL is the distance traveled by the query, computed as the received `hops + 1`. The HIT starts its own hop count at zero. On that first link, the source key must match the authenticated sender. Each ultrapeer looks up the query ID and forwards the HIT along the recorded return link, decrementing TTL and incrementing `hops`. A HIT with TTL 1 cannot be forwarded.

The router retains up to 8,192 query routes for up to 120 seconds and permits up to 1,000 returned offers per route. The origin merges duplicate offers from the same source and retains up to 1,000 offers across all rounds.

Before each scheduled round the origin checks the results received so far. A name search stops expanding at ten distinct files, counted by SHA-256 and size. An exact hash search targets a single file, so it stops expanding at ten distinct source keys. Replies from earlier rounds can still arrive. Clearing a search removes its local return routes and cancels pending rounds.

## Offers and direct transfers

The source key identifies the peer to contact. The digest identifies the content to request. A requester can therefore retrieve the same bytes from different sources even when their filenames differ.

The requester normally opens a new authenticated stream to the source key. The [transfer protocol](src/transfer.rs) allows one request per stream. A transfer requires no search link between the endpoints.

### Browsing

A requester that knows a peer's public key can send `BROWSE` to list its shares. The source returns zero or more HIT groups containing at most 1,000 offers in total. Each group must identify the authenticated source. A browse HIT omits the routing header because the reply travels directly to the requester.

The source terminates the listing with a one-byte `DATA` frame. An empty listing consists of that frame alone.

### Range requests and resumption

A `GET` specifies a SHA-256 digest, a zero-based byte offset and a length. The requested range includes the byte at `offset` and ends immediately before `offset + length`. To resume an incomplete file, the requester uses its current length as the offset and requests the remaining bytes.

1. The source rejects arithmetic overflow and ranges extending past the file size. It checks that a local copy still matches the indexed file identity, size and modification time.
2. The source acknowledges the range by echoing the GET frame with its type byte changed to DATA. The requester checks the acknowledgement before appending any bytes.
3. Each subsequent DATA frame carries 1–65,536 file bytes. The requested length determines completion. The requester rejects empty chunks, excess bytes and premature end of stream.
4. The [download queue](src/downloads.rs) checks the final size and, by default, verifies the SHA-256 of the entire file. Whole-file verification detects an incorrect prefix even when the resumed range arrived intact.

## PUSH callbacks

A source may have an established search link while being unable to accept a new incoming connection. A `PUSH` requests a **callback**, a transfer stream opened by the source. The requester still issues the BROWSE or GET on that stream.

### Route selection

A requester can send a PUSH over an existing search link to the source. Otherwise, it needs a recent HIT from that source. The [router](src/routing/push.rs) records the path as it handles the HIT. The two routing decisions use different keys because the original query can produce replies from many sources.

| Route established by | Lookup key | Destination |
| --- | --- | --- |
| QUERY | Query ID | Link toward the search origin for returning HITs |
| HIT | Link toward the requester and source public key | Link toward the source for forwarding PUSH |

The router uses the newest matching PUSH route for up to 120 seconds. Each forwarding ultrapeer sends the request over one recorded link. If neither a direct search link nor a matching route exists, only the ordinary connection attempt is available.

### Callback exchange

1. The [requester](src/transport/push.rs) attempts a direct connection. On failure it requests a callback immediately. If the attempt stalls, the client sends one PUSH after the shorter of two seconds and one quarter of the connection timeout. Both attempts share the original deadline.
2. The requester creates a fresh PUSH ID from an eight-byte little-endian Unix timestamp in seconds followed by eight random bytes. It signs `UTF8("hypertella/1/push") || ID || source || requester` with its Ed25519 identity. The operator `||` denotes raw byte concatenation without length prefixes. The signature binds both public keys and the ID while allowing forwarders to update the hop counters.
3. The PUSH starts with TTL 4 and zero hops. On the first link the requester key must match the authenticated sender. On later links the sender must be an ultrapeer to which the recipient sent a HIT for this source. Each forwarder decrements TTL and increments `hops`. Forwarding stops at TTL 1. Recipients reject invalid hop counts, blocked keys, identical endpoint keys and timestamps more than 120 seconds from the local clock.
4. The source checks that the destination key is its own and [verifies the signature](#signature-test-vector) under the requester key. It rate-limits callbacks and rejects repeated IDs for 240 seconds. It connects to the requester once via HyperDHT, sends `[9, 1] || ID` as the first frame and waits for BROWSE or GET. A callback cannot initiate another callback.
5. The requester accepts a callback only if the authenticated source key and PUSH ID match a pending request. It uses the first successful connection and discards late arrivals.

## Visibility of routed traffic

Encryption applies to each stream. An ultrapeer can read the queries and offers it forwards. A PUSH also exposes both endpoint keys to the forwarding peers. A routing summary can reveal probable membership of a search term or file hash. The transfer request, browse listing and file bytes are visible only to the two endpoints of the transfer stream.

## Frames

The [wire format](src/wire.rs) assigns one frame to each encrypted message. The first byte selects the frame type. The stream and the current phase of the exchange determine the interpretation of HIT, DATA and PUSH. All version fields carry the value `1`.

A suffix `[n]` gives the field width in bytes. Integers are unsigned and little endian, with a width of one byte unless specified. Keys, hashes and signatures are raw bytes.

### Search streams

| Type byte | Message | Fields in order after the type byte |
| ---: | --- | --- |
| 1 | HELLO | version, role, free leaf slots, free mesh slots |
| 2 | ROUTE | replacement bitmap [32768] |
| 3 | QUERY | TTL, hops, query ID [16], credits [2], query |
| 4 | HIT | TTL, hops, query ID [16], result group |
| 9 | PUSH | TTL, hops, PUSH ID [16], source key [32], requester key [32], signature [64] |

- **HELLO** is exactly five bytes. Role 0 is a leaf and role 1 is an ultrapeer. Free slot counts saturate at 255. A leaf must advertise zero free leaf slots.
- **QUERY** carries 1–256 credits. The query starts with byte 0 for a name or byte 1 for a hash. A name fills the rest of the frame with up to 2,048 bytes of UTF-8, without control characters and with at least one searchable term. A hash uses exactly 32 bytes. The [CLI](CLI.md#find-files) accepts the text form `urn:sha256:<64 hex digits>`.
- **Result group** encodes a count (1–50), source key [32] and that many offers. Each offer contains SHA-256 [32], file size [8], filename byte count [2] and 1–1,024 bytes of UTF-8 filename without control characters.

### Transfer streams

| Type byte | Message | Fields in order after the type byte |
| ---: | --- | --- |
| 9 | PUSH callback | version, PUSH ID [16] |
| 5 | BROWSE | version |
| 4 | HIT for BROWSE | result group |
| 7 | DATA ending BROWSE | none |
| 6 | GET | version, SHA-256 [32], offset [8], length [8] |
| 7 | DATA acknowledging GET | version, SHA-256 [32], offset [8], length [8] |
| 7 | DATA carrying file bytes | chunk [1–65536] |

### Errors

Both stream types can return a two-byte `ERROR` frame. The first byte is 8. The second byte gives the reason. A malformed frame can also cause the peer to close the stream without a reply.

| Code | Reason |
| ---: | --- |
| 1 | Unsupported request |
| 2 | File unavailable |
| 3 | Invalid byte range |
| 4 | No free slots for the requested role |

### QUERY encoding example

This 28-byte frame encodes a name query for `needle` with TTL 2 and 64 credits. The origin assigns the full round budget to one recipient. The sequential ID illustrates field boundaries. The protocol uses random query IDs.

```text
03 02 00  00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f  40 00  00  6e 65 65 64 6c 65
```

| Byte offsets from zero | Bytes | Meaning |
| --- | --- | --- |
| 0 | `03` | QUERY |
| 1–2 | `02 00` | TTL 2, hops 0 |
| 3–18 | `00` through `0f` | Query ID echoed in each HIT |
| 19–20 | `40 00` | 64 credits, little endian |
| 21 | `00` | Search by name |
| 22–27 | `6e 65 65 64 6c 65` | UTF-8 for `needle` |

### Signature test vector

The following PUSH signature was generated with Node.js `crypto.sign(null, message, privateKey)` and is [verified in Rust](src/wire.rs). All fields are hexadecimal. The fixed timestamp is for signature verification only.

```text
ID         00f15365000000000102030405060708
source     4242424242424242424242424242424242424242424242424242424242424242
requester  ef9534dba6d97eeeee71117866b19f48359d4cda779b88eb210b647460df0673
signature  d2a8db4296135587f7643fa26656ea2752a249ef74bab0dd2489262180b0fd56561863759e45958e3ed7a562737e69e248027cfc3d255fe9a6bd7add1e4bf303
```

## Local resource and download policy

The Rust client applies the following policies locally. Peers exchange capacity and routing information, while each client independently manages discovery, role selection and download state.

### Discovery and connection limits

At startup the [node](src/node.rs) tries explicit keys and a shuffled cache of up to 32 recent ultrapeers. It deduplicates and shuffles discovery results and retains up to three distinct HyperDHT relay addresses per key for the connection attempt.

| Connection state | Next refresh | What happens |
| --- | --- | --- |
| Disconnected with room for peers | 5–10 seconds | Renew announcements and look up ultrapeers |
| Connected with spare mesh slots | 45–75 seconds | Renew announcements and look up ultrapeers |
| No spare mesh slots | 180–240 seconds | Renew announcements only |

Losing a peer can bring the next refresh forward. The default limit for a leaf is three ultrapeer connections. An ultrapeer accepts up to 40 mesh neighbors and 100 leaves. If a full mesh has at least four neighbors, an incoming ultrapeer with spare mesh capacity can replace a neighbor. A randomized 60–180 second cooldown limits turnover. Role and total connection caps still apply.

### Automatic role selection

In [automatic mode](src/overlay.rs) a peer starts as a leaf. A lookup succeeds if at least one DHT node replies, even if the result contains no eligible peers. A failed lookup resets the election timer and suspends automatic role changes until the next successful lookup.

- **Immediate promotion** is possible when an isolated leaf gets a successful lookup with no eligible peers and has no pending outbound attempts.
- **Delayed promotion** requires 20–90 seconds during which every attached ultrapeer advertises zero free leaf slots. Having no connections also qualifies.
- **Demotion** to a leaf requires an ultrapeer to have no attached leaves and at least three mesh neighbors, each with at least eight free leaf slots. At least one neighbor must have a lower public key. This keeps the peer with the lowest key in an isolated group from demoting. These conditions must hold for 10 minutes plus 20–90 seconds.

Automatic promotion to ultrapeer requires more than 2 GiB of [available RAM](src/memory.rs) at the time of promotion. If memory is insufficient or the reading is unavailable, an isolated leaf can retry at the next successful empty lookup. Delayed promotion requires another full interval. The check does not affect existing connections or manual roles. A network of peers that all fail the check requires a manually configured ultrapeer.

### Resource limits

- Incoming and search streams start with 256 KiB per direction for libudx buffers. Transfers use 1 MiB per direction. Encryption, message queues and other client state use additional memory.
- At default capacity an ultrapeer holds 142 bitmaps (100 leaves, 40 neighbors, its local table and its aggregate). Their payloads use 4.4375 MiB. Handshake snapshots and queued updates take additional memory.
- QUERY and PUSH share limits of 10 incoming messages per second per peer (burst 40) and 200 forwarded per second per node (burst 800). The client keeps up to 8,192 recent PUSH routes separately from query routes.

### Local files and downloads

The client groups offers by SHA-256 and byte length, preserving every distinct peer and filename. An unfinished job can collect up to 64 sources automatically from open searches and browses, including later replies. It tries one source at a time and requests the remaining range after a failure. Paused jobs stay paused. Searching for more sources sends an ordinary exact-hash QUERY only when the user requests it.

The local index caches each digest against the canonical shared root, relative path, file identity, size and modification time. Multiple paths with identical content remain available for GET if one disappears. Exact searches return distinct filenames within the normal group limit.

The queue records the volume, file number and creation time when available for each partial. A mismatched or unknown identity prevents appending to or clearing the existing file. Removing the job leaves a replacement in place. If the partial is absent, the client can create a new one exclusively.

## Routed transfer example

In this example, two ultrapeers, A and B, connect three leaves. The requester connects to A. The source and a third leaf connect to B. Only the source shares `needle.bin`.

```text
Requester ─── A ─── B ─── Source
                    │
                    └──── Third leaf
```

The source advertises its summary to B. B includes the source's bits in the aggregate it advertises to A. The first round of a search for `needle` reaches A with TTL 1. A cannot forward to B in that round.

The second round reaches A with TTL 2 and 64 credits. A consumes one credit and sends B the remaining 63. Because the outgoing TTL is 1, A checks B's aggregate before forwarding. B checks its two leaf summaries individually. Only the source passes, so B sends it one credit and discards the balance.

The source returns a HIT along the reverse path. If the direct connection fails, a PUSH follows the recorded path toward the source. Each column below represents one message in transmission order. Each pair gives `(TTL, hops)` on that link.

| Hop | QUERY | HIT | PUSH if needed |
| --- | --- | --- | --- |
| 1 | Requester → A (2, 0) | Source → B (3, 0) | Requester → A (4, 0) |
| 2 | A → B (1, 1) | B → A (2, 1) | A → B (3, 1) |
| 3 | B → Source (1, 2) | A → Requester (1, 2) | B → Source (2, 2) |

The path spans three links. The PUSH reaches its destination with TTL 2, so no further forwarding is necessary. A path with a third ultrapeer between B and the source would require the third search round and span four links.

Once the transfer stream opens, the requester can resume the file directly. For a 1,500,000-byte file with 12,345 bytes already present, GET requests offset 12,345 and length 1,487,655. Neither ultrapeer participates in the exchange.

### Local verification

The [network integration test](tests/network.rs) reproduces this topology with temporary profiles and a private DHT on loopback. It limits the search to two rounds and stalls incoming connection attempts to the source to exercise callbacks.

```sh
cargo test --locked --test network three_hop_push -- --nocapture
```

The event log identifies A as node 0, B as node 1, the requester as node 2 and the source as node 3. A receives `needle` twice because the two rounds use different IDs. B and the source receive it only in the second round. The test checks that the third leaf receives neither query.

The test also checks browsing, a successful resumed download and a second download with a deliberately corrupt prefix. The final `verification_failed` event confirms that verification covered the entire file.
