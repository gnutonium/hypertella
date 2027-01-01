# Hypertella wire protocol

Hypertella is a peer-to-peer network that lets participants search a distributed mesh for resources, usually files, and transfer them directly to one another.

A **peer** is a participant identified by a public key. Each peer keeps a local **catalog** of the files it shares. A search travels from peer to peer through the mesh.

The peer looking for a file is the **requester**. A peer that shares a matching file is a **source**. Each source sends back an **offer** with its public key, the filename, the size and a SHA-256 digest. The requester uses the key to reach the source and the digest to select and verify the file.

Two peers can also agree on an application protocol and exchange messages over their own encrypted stream. This exchange is called [DIRECT](#direct).

Hypertella runs over [HyperDHT](https://github.com/holepunchto/hyperdht#api), which provides peer discovery and authenticated, encrypted connections. This specification defines the messages that peers exchange over those connections.

**Wire version 1 is a research preview.** The format can change without a version increase.

[Roles](#discovery-and-roles) · [Transport](#identity-and-transport) · [Discovery](#finding-peers) · [Frames](#frames) · [Extensions](#extension-blocks) · [Errors](#errors) · [DIRECT](#direct) · [HELLO](#search-handshake) · [ROUTE](#routing-summaries) · [Search](#bounded-searches) · [Transfers](#offers-and-direct-transfers) · [PUSH](#push-callbacks) · [Worked example](#routed-transfer-example) · [Interoperability checks](#interoperability-checks)

## Discovery and roles

Peer discovery identifies potential search partners. A **search link** is a long-lived connection between two peers. Each peer chooses one role for all its search links. At least one endpoint of each search link must be an ultrapeer.

A **leaf** connects to one or more ultrapeers. It sends each ultrapeer a **routing summary** of its catalog. This compact filter helps the ultrapeer decide which queries the leaf might be able to answer.

An **ultrapeer** connects to leaves and other ultrapeers. The links between ultrapeers form the **mesh**. Each ultrapeer combines its own routing summary with those of its leaves and forwards queries, replies and callback requests.

![Two leaves connect to a mesh of three ultrapeers over dotted search links. The file travels directly from one leaf to the other.](docs/protocol/mesh.webp)

Peers in either role can start searches, answer queries from their own catalogs, serve files, request files and open application streams. A peer that changes roles must establish new search links using the [search handshake](#search-handshake).

### Identity and transport

A peer’s identity is its 32-byte Ed25519 public key. The peer derives its key pair from a random 32-byte seed and uses the same key pair for listening, dialing, announcements and signing callback requests. Keeping the seed private and persistent preserves the peer’s identity across restarts.

HyperDHT’s public bootstrap nodes connect peers to the distributed hash table (DHT). A peer [listens](https://github.com/holepunchto/hyperdht#creating-p2p-servers) under its public key while [dialing other peers](https://github.com/holepunchto/hyperdht#connecting-to-p2p-servers). The authenticated remote key on an outgoing connection must match the key dialed. Both endpoints reject self-connections and apply access rules to the authenticated remote key.

A **stream** is an authenticated, encrypted HyperDHT connection that carries ordered messages in both directions. Each search link, browse, file request or application session uses a separate stream. Multiple streams between the same two keys can coexist.

Each Hypertella frame occupies one transport message. The receiver preserves message boundaries and begins decoding at the first nonempty decrypted message. Transport keepalives have empty bodies. Even a Hypertella frame with an empty payload has a three-byte header.

### Finding peers

Hypertella uses two 32-byte HyperDHT targets for discovery. Each peer announces a **listener target** so others can reach it by public key. The listener target is the unkeyed BLAKE2b hash of the raw Ed25519 public key with the output length set to 32 bytes.

Ultrapeers also announce under a shared **public search topic** so peers can find search partners. The topic is the 32-byte SHA-256 digest of the exact UTF-8 bytes of `hypertella/1/public`. Its hexadecimal representation follows.

```text
a31bcf8a97437b26083fd5618df62806be4d9b158eb7f24b2bd21201fc9bd4c7
```

HyperDHT’s `server.listen(keyPair)` advertises the listener target automatically. Transports that require manual registration announce that target with the identity key pair and an empty relay list. Once the listener is active, an ultrapeer [announces its key under the public search topic](https://github.com/holepunchto/hyperdht#additional-peer-discovery). Its announcement can include up to three current relay addresses from the listener.

A peer looking for search partners queries the public search topic. It merges results by public key, retaining up to three distinct relay addresses per key. It excludes its own key, blocked keys and existing search partners. It can shuffle the remaining candidates and dial as many as its capacity permits.

The peer dials by **public key** and may supply known relays. The same operation applies to keys learned from offers or supplied directly. A successful search dial begins the [search handshake](#search-handshake).

Peers renew their announcements while listening, even when all search slots are occupied. Lookups resume when slots open. A lookup with zero replies leaves the set of available peers unknown. A peer can retry after a randomized delay.

A peer withdraws its public topic announcement when it leaves the ultrapeer role and its listener announcement when it shuts down.

### Stream setup

The first frame on a new authenticated stream determines how the peers will use it. The **initiator** opens the stream and sends the frame. The **receiver** reads its type and selects a handler.

Either peer can send [HELLO](#search-handshake) to establish a search link. The peers exchange roles and routing summaries before carrying searches in both directions. To negotiate an application protocol on its own stream, either peer can open with [DIRECT](#direct).

A requester opens with [BROWSE](#browsing) to list shared files or [GET](#range-requests-and-resumption) to retrieve a range of bytes. For a [callback](#push-callbacks), the source opens the stream with PUSH. The requester matches the callback to a pending request, then sends BROWSE or GET on that stream.

## Frames

A **frame** is a Hypertella message with a three-byte header, a payload and an optional extension block. Each encrypted transport message carries exactly one frame and supplies its total length.

```text
type [1]   extension length [2]   payload   extension block
```

All integers are unsigned and little endian. All offsets start at zero. Lengths and field widths count bytes. A numeric field without a width occupies one byte. Public keys, hashes, IDs and signatures are raw bytes. Encode text as UTF-8 unless a field specifies ASCII. Lengths and frame boundaries delimit strings. Hex examples show decrypted bytes, with whitespace for readability.

The largest Hypertella frame is **69,635 bytes**. It contains a three-byte header, a 65,536-byte DATA chunk and a 4,096-byte extension block. Enforce each message type’s own limits as well. After DIRECT acceptance, the agreed application protocol sets its own message limits.

1. Require at least three bytes. Read the type at offset 0 and the extension length `E` at offsets 1–2.
2. For a message of length `N`, require `E ≤ 4096` and `E ≤ N − 3`. The **4 KiB limit** includes all extension entry headers, keys and values. Zero means the block is empty.
3. Split at offset `N − E`. The payload starts at offset 3 and ends just before the split. The final `E` bytes form the [extension block](#extension-blocks).
4. Validate the block and the entire payload before acting on the frame. Choose the payload layout by type and stream phase. Treat truncated fields, extra payload bytes and invalid lengths as [malformed](#errors).

The following DATA frame carries file bytes and one extension entry.

```text
07 05 00   61 62 63   03 00 74 61 67
```

![The DATA header declares five extension bytes. Subtracting five from the frame length of eleven puts the split at offset six.](docs/protocol/data-frame.webp)

The frame is 11 bytes long. Its three payload bytes `61 62 63` are file data. The extension block begins at offset 6 and occupies the remaining five bytes. It contains one key, `tag`, with an empty value.

### Payload reference

The **payload** is the part of a frame between the common header and the extension block. Its layout depends on the message type and the stage of the exchange. The table lists fields in transmission order. Every field called `wire version` carries the byte `01`. A field marked `[n]` occupies `n` bytes.

| Type (decimal) | Message and context | Payload |
| ---: | --- | --- |
| 1 | [HELLO](#search-handshake) | wire version, role, free leaf slots, free mesh slots, vendor [4], major, minor, patch |
| 2 | [ROUTE](#routing-summaries) | replacement bitmap [32768] |
| 3 | [QUERY](#bounded-searches) | TTL, hops, query ID [16], credits [2], query |
| 4 | [HIT on a search link](#replies-and-return-paths) | TTL, hops, query ID [16], result group |
| 4 | [HIT during a browse](#browsing) | result group |
| 5 | [BROWSE](#browsing) | wire version |
| 6 | [GET](#range-requests-and-resumption) | wire version, SHA-256 [32], offset [8], length [8] |
| 7 | DATA ending a browse | empty |
| 7 | DATA acknowledging GET | wire version, SHA-256 [32], offset [8], length [8] |
| 7 | DATA carrying file bytes | chunk [1–65536] |
| 8 | [ERROR](#errors) | code, explanation [0–255] |
| 9 | [PUSH on a search link](#push-callbacks) | TTL, hops, PUSH ID [16], source key [32], requester key [32], signature [64] |
| 9 | [PUSH opening a callback](#callback-exchange) | wire version, PUSH ID [16] |
| 10 | [DIRECT request or acceptance](#direct) | empty |

QUERY, routed HIT and routed PUSH each start with two counters. The [time to live (TTL) and hop count](#distance-and-forwarding) limit how far the message travels. A 16-byte ID follows the counters. It identifies one search round or one callback request.

A **query** specifies the search criterion. After the two-byte credit count (1–256), read a one-byte selector. The rest of the payload is its value.

Selector `00` searches by name. Its value is 1–2,048 bytes of UTF-8 text with at least one [searchable term](#local-matching) and no control characters. Selector `01` searches by content. Its value is the 32-byte SHA-256 digest of the complete file.

A **result group** lists offers from a single source. Each offer describes one file. Decode the count and source key once, then read exactly that many offers in sequence.

```text
group = count [1]   source public key [32]   offer × count
offer = SHA-256 [32]   size [8]   filename length [2]   filename
```

The count is 1–50. The size is the complete file length in bytes. A filename occupies 1–1,024 bytes of UTF-8 and must be free of control characters. For filenames and text queries, control characters are Unicode U+0000–U+001F and U+007F–U+009F. Reject unknown selectors, invalid UTF-8, incomplete fields and trailing payload bytes.

## Extension blocks

An extension block holds a sequence of key-value entries. The entries must occupy exactly the declared block length. Each entry starts with a little-endian 16-bit word, followed immediately by the key and then the value.

| Bits of the word | Meaning | Allowed values |
| --- | --- | --- |
| 0–3 (least significant) | Key length in bytes | 1–15 |
| 4–13 | Value length in bytes | 0–1,023 |
| 14–15 | Reserved | 0 |

```text
word = key_length + (value_length << 4)
entry = little_endian_u16(word) || key || value
```

The operator `||` concatenates bytes. A key is a case-sensitive ASCII string made of letters, digits, hyphens, underscores and periods. Each key may occur once per block. Values are arbitrary bytes. An empty value can signal a capability by the presence of its key.

Before reading an entry, check that the two-byte word fits. Then check that both the key and value fit in the remaining block. A zero key length, an invalid key character, a duplicate key, nonzero reserved bits or an incomplete entry makes the frame malformed.

A receiver skips unfamiliar values using their declared lengths. A peer forwarding a QUERY, HIT or PUSH updates the routing fields in the payload and copies the complete extension block byte for byte, including unfamiliar entries. Replies carry their own extension blocks.

Extensions with the same meaning should reuse the same key and encoding. Each extension definition specifies the applicable frame types, the value format and the meaning of an empty value. A vendor can prefix a private extension key with its four-character code and a period.

### Decoding an entry

The first two bytes of an extension entry encode the key and value lengths. This example encodes the key `version` and the single byte `01`.

```text
17 00   76 65 72 73 69 6f 6e   01
```

![In 0x0017, bits 15–14 are zero, bits 13–4 give the value length of 1 and bits 3–0 give the key length of 7.](docs/protocol/extension-word.webp)

The word `0x0017` gives a seven-byte key and a one-byte value. The entry contributes ten bytes to the block length. A key of length 15 and a value of length 1,023 produce the largest valid word, encoded as `ff 3f`.

## Errors

An ERROR frame explains why a peer rejected a request. Send it before closing the stream. The first payload byte gives the reason code. The rest of the payload is an optional UTF-8 explanation of up to 255 bytes. Use the code for program decisions and the explanation for display. Treat an unfamiliar code as a failed request.

| Code | Name | Meaning |
| ---: | --- | --- |
| 1 | UNSUPPORTED | Unknown request or application protocol |
| 2 | UNAVAILABLE | The requested file is unavailable |
| 3 | RANGE | The requested byte range is invalid |
| 4 | BUSY | All slots for a role are full or another temporary limit applies. The requester can retry later |
| 5 | UNSUPPORTED_VERSION | The requested version of a known protocol is unavailable |
| 6 | DENIED | Local policy denies the request |
| 7 | MALFORMED | The frame, extension block or required fields are invalid |

For example, `08 00 00 04` reports BUSY. Adding the UTF-8 text `Busy` gives `08 00 00 04 42 75 73 79`. The explanation ends at the payload boundary.

Discard a malformed frame before processing or forwarding it. Close the affected stream, sending MALFORMED first when a reply is possible. Use UNSUPPORTED for an unknown opening request. For a BROWSE or GET with a different wire version, use UNSUPPORTED_VERSION. An invalid version in a HELLO or PUSH callback makes the frame malformed. On receiving ERROR, close the stream without replying. A closed stream before a required reply also ends the request in failure.

Peers set their own connection limits, timeouts, memory budgets and rate limits. A peer that cannot accept a request because of a temporary limit may send BUSY and close the stream.

A well-formed routed message can arrive after its route expires, or it can duplicate a message already processed. Drop such messages silently and keep the search link open.

## DIRECT

DIRECT lets two peers agree on an application protocol and use the stream in both directions. To start a session, dial the other peer’s public key on a fresh authenticated HyperDHT stream, independently of any search links. Only the two endpoints participate. DIRECT carries no TTL or hop count and must never be forwarded. If the dial fails, the attempt ends there.

The initiator sends a DIRECT frame with an empty payload and waits for a reply. Its extension block must contain `protocol` and `version` in either order. The application protocol may define additional initialization entries.

The `protocol` value is a case-sensitive name of 1–1,023 ASCII bytes using the same characters as extension keys. The `version` value is one unsigned byte selecting the exact version of that protocol.

Validate the request before selecting a handler. Match the protocol name and version exactly. The receiver chooses one response.

- **Accept** by sending an empty DIRECT frame, `0a 00 00`. Both payload and extension block must be empty. The receiver hands the stream to the application after sending the reply. The initiator does so after reading and validating it.
- **Reject** by sending [ERROR](#errors) and closing the stream. Use UNSUPPORTED for an unknown protocol, UNSUPPORTED_VERSION for an unsupported version, MALFORMED for missing or invalid required entries, DENIED for an access decision and BUSY for temporary overload.

An initiator that receives any other reply treats the negotiation as failed and closes the stream. After acceptance, the first subsequent message in either direction belongs to the application. The application protocol defines its messages and how to end the session.

### Example exchange

In this DIRECT exchange, the initiator requests version 1 of a protocol named `echo`. The three lines below show the header and two entries of a single message.

```text
0a 18 00
48 00  70 72 6f 74 6f 63 6f 6c  65 63 68 6f
17 00  76 65 72 73 69 6f 6e     01
```

The type is 10 (`0a`). The block occupies 24 bytes (`18 00`). The `protocol` entry takes 14 bytes and the `version` entry takes 10. The payload is empty because those 24 bytes consume everything after the header.

The receiver sends `0a 00 00`. The next message belongs to `echo`. A receiver that supports only version 2 would instead send `08 00 00 05` and close.

## Search handshake

The search handshake establishes a link by exchanging HELLO frames and routing summaries. At least one endpoint must be an ultrapeer. Check the wire version, role and available capacity before accepting the link. A peer that lacks a slot can return BUSY.

Every HELLO carries an 11-byte payload. The complete frame is 14 bytes plus the extension block. The offsets below count from the start of the frame.

| Offset | Field | Encoding |
| --- | --- | --- |
| 0 | Type | `01` |
| 1–2 | Extension length | Byte count of the trailing block |
| 3 | Wire version | `01` |
| 4 | Role | `00` for a leaf, `01` for an ultrapeer |
| 5 | Free leaf slots | Available links to leaves. A leaf advertises zero |
| 6 | Free mesh slots | Available links to ultrapeers |
| 7–10 | Vendor | Four printable ASCII bytes, each in `20`–`7e` hex |
| 11–13 | Software release | Major, minor and patch, one unsigned byte each |

Every HELLO must include a stable four-byte vendor code and three release bytes. These fields identify the software the peer reports running. The wire version determines compatibility. Access decisions use the authenticated public key.

Each slot count reports how many additional links the peer can accept in that category, capped at 255 and at the total number of free slots. A leaf’s mesh count describes its remaining connections to ultrapeers. The counts can change during a handshake.

For example, an ultrapeer running `DEMO` version 1.2.3 with 45 leaf slots and three mesh slots free sends this HELLO.

```text
01 00 00  01 01 2d 03  44 45 4d 4f  01 02 03
```

### Establishing a search link

A search link becomes ready once both peers have exchanged HELLOs and each ultrapeer has received the summary it needs from its partner.

![Both handshakes start with a HELLO in each direction. A leaf sends its local ROUTE to its ultrapeer. Two ultrapeers each send an aggregate ROUTE.](docs/protocol/search-handshake.webp)

1. The initiator sends HELLO. The receiver validates it, checks its own capacity for the proposed partner and accepts with a HELLO of its own. A leaf rejects a leaf partner with DENIED. A peer at capacity can return BUSY. The initiator validates the response before proceeding.
2. On a leaf-to-ultrapeer link, the leaf sends its local [ROUTE](#routing-summaries) and the ultrapeer reads it. On a link between two ultrapeers, each sends its aggregate ROUTE before waiting for the other’s ROUTE. An empty local catalog contributes 32,768 zero bytes before aggregation.
3. Once ready, both ends read and write independently. Allow QUERY, HIT and routed PUSH in either direction, along with the updates described below. Check the sender’s role before accepting forwarded traffic.

An ultrapeer may send a complete HELLO to update its capacity. The receiver replaces the stored counts and software identity. A role change requires a new link. Accept ROUTE updates only at an ultrapeer.

Keep one search link per partner. If both peers dial simultaneously, compare the raw public keys in unsigned lexicographic order and keep the link opened by the lower key. Other streams to that key are independent. When a link closes, discard its summary and routes that depend on it, recompute any affected aggregate and make the slot available again.

## Routing summaries

A **routing summary** is a fixed-size bitmap that represents possible matches in a catalog. An ultrapeer uses a neighbor's summary to avoid sending queries that the neighbor can rule out. The summary contains no mapping from filenames to peers.

### Local matching

A peer checks its local catalog for files that match a query by name or SHA-256 digest. A name search covers the path relative to the shared folder, including directory names. For a hash search, compare the requested 32 bytes directly with the SHA-256 digest of the entire file.

Normalize a path and the text of a name query using the same steps.

1. Apply Unicode NFKD normalization.
2. Remove code points U+0300 through U+036F, inclusive.
3. Apply Unicode lowercase mapping to each remaining character.
4. Split at every character outside the Unicode Alphabetic and Number sets. Discard empty words.

Each query word must occur as a substring of a word in the same path. Different query words may match different path components, in any order. For example, `cafe tan` matches `Café/Tango.mp3`. Return only `Tango.mp3` in the offer. An archive contributes its own path and digest.

### Bitmap construction

A peer builds its routing bitmap by setting bits for the words in file paths and the SHA-256 digests of files. The bitmap occupies 32 KiB (262,144 bits). The first 229,376 bits represent text. The last 32,768 represent content hashes. The separate partitions keep large collections of distinct hashes from saturating the text filter.

Start with a zeroed bitmap. For each SHA-256 digest used below, read its first four bytes as an unsigned little-endian integer called `value`. To set bit `i`, apply mask `1 << (i % 8)` with bitwise OR to byte `floor(i / 8)`.

For each normalized word in a file’s path, slide a five-byte window across its UTF-8 encoding one byte at a time. Windows may start or end within a multibyte character. Hash the raw bytes of each window with SHA-256 and set bit `value % 229376`.

For the file itself, take `value` directly from its SHA-256 digest and set bit `229376 + (value % 32768)`. Repeat both steps for every shared file.

For a query, compute only the bits for its selector. A summary passes when every required bit is set. A word shorter than five UTF-8 bytes contributes no bits and still participates in local matching. If all search words are short, every summary passes.

A missing bit rules out a match in the catalog represented by an up-to-date summary. A positive result is provisional. Different inputs can set the same bit, and different files can supply different parts of a query. A saturated filter passes every query. A stale summary can temporarily hide newly shared files.

### Bitmap test vector

The routing summary for a catalog containing just `needle.bin` with contents `61 62 63` has exactly three set bits. The normalized words are `needle` and `bin`. The two five-byte text windows come from `needle`.

| Input | First four digest bytes | Bit index | Byte offset in bitmap | Mask (hex) |
| --- | --- | ---: | ---: | --- |
| `needl` | `98 5c 51 76` | 23,704 | 2,963 | `01` |
| `eedle` | `a2 1b 6d 25` | 105,378 | 13,172 | `04` |
| File bytes `61 62 63` | `ba 78 16 bf` | 260,282 | 32,535 | `04` |

To send this summary, prefix the 32,768 bitmap bytes with `02 00 00`. The offsets above count from the first bitmap byte. A name query for `needle` requires the first two bits. An exact query for the file digest requires only the third.

### Aggregation and updates

An ultrapeer’s aggregate routing summary covers its own catalog and those of its directly attached leaves. To build it, take the bitwise OR of the ultrapeer’s local bitmap and the bitmaps from those leaves.

Suppose an ultrapeer has an empty catalog and two leaves. One shares only `piano.mp3` and the other only `blues.mp3`. The aggregate passes the query `piano blues`, but the ultrapeer can rule out both leaves when it checks their summaries separately. The diagram shows only the two bits this query tests.

![One leaf sets the piano bit and the other sets the blues bit. The bitwise OR sets both bits even though neither file matches both words.](docs/protocol/route-aggregate.webp)

A `ROUTE` frame replaces the previous summary on that link. Recompute the aggregate when the local catalog changes, a leaf joins or leaves, or a leaf replaces its summary. Rebuilding from the current inputs clears bits belonging only to removed files. Keep summaries from other ultrapeers separate for deciding whether to query those neighbors.

Send a changed local or aggregate summary to each connected ultrapeer. Batch frequent updates if needed. A peer that changed its summary during the handshake should send the latest version as soon as the link is ready.

## Bounded searches

A bounded search sends a QUERY through the mesh with limits on how far it can travel and how many copies peers can send. The peer that starts the search is the **origin**. A search can span several rounds, each with its own query ID, distance limit and credit budget.

1. The origin chooses a fresh random 16-byte ID and records it locally before sending any copies. Each copy carries the same ID and search criterion. Each recipient gets its own share of the credits.
2. On receiving a valid QUERY, check the ID against the table of live queries. Ignore a duplicate, including a query that has returned to its origin. For a new query, record the incoming link under the ID as the return path.
3. Check the local catalog. If it contains matches, send a [HIT](#replies-and-return-paths) on the incoming link. Both leaves and ultrapeers answer queries, including a query with just one credit.
4. Only ultrapeers may forward the query. An ultrapeer may send it to eligible neighbors within the distance and credit limits even if its own catalog contains a match.

Each later round uses a new query ID so it can revisit peers reached earlier. Keep the IDs for earlier rounds associated with the same search while they can still receive replies.

### Distance and forwarding

Two one-byte counters track how far a routed frame has traveled and how much farther it can go. Each traversal of a search link counts as one **hop**. The initial sender sets `hops` to zero. Each forwarder increments it by one. At the receiver, the distance from the initial sender is `hops + 1` links. The time to live (`TTL`) limits further forwarding.

For every routed frame, require `TTL ≥ 1` and `TTL + hops ≤ 4`. Compute the sum without byte overflow. These constraints limit a routed frame to **four hops**. For queries, the initial TTL limits the number of links to ultrapeers, including the first link from a leaf. A final delivery to a leaf is permitted within the four-hop limit.

A leaf may originate a routed message with `hops = 0`. Only ultrapeers forward routed messages. Reject a routed frame from a leaf with a nonzero hop count. For each forwarded copy, increment `hops` by one. At `hops = 3` the recipient is already four links from the initial sender and must stop forwarding.

Before dividing the credits, exclude the incoming link and select eligible QUERY recipients. A leaf is eligible when its local summary passes. Send each selected leaf a QUERY with TTL 1.

For ultrapeer destinations, the origin uses the round’s initial TTL. A forwarder subtracts one from the incoming TTL. If the outgoing TTL is zero, skip all ultrapeer destinations.

When the outgoing TTL is 1, an ultrapeer checks each neighboring ultrapeer’s aggregate summary and sends the query only if the summary passes. A leaf starting a search can send to its ultrapeers without checking summaries. With an outgoing TTL greater than 1, all ultrapeer neighbors except the incoming one are eligible because the query can reach beyond their summaries.

For example, an ultrapeer receiving a QUERY with TTL 1 and `hops = 2` can still send it to matching leaves. Each receives TTL 1 and `hops = 3`. A HIT or PUSH with TTL 1 always ends at the current peer.

### Credits and search rounds

A round’s credit budget caps the total number of QUERY deliveries across all branches of the search. Each delivery costs one **credit**. The origin divides a round's budget among its recipients. Each recipient consumes one credit and can distribute only the remainder. Unused credits expire.

For an incoming QUERY with `C` credits, the sum of all forwarded credits must be at most `C − 1`. A sender can choose fewer recipients. Each selected recipient must get at least one credit. One way to distribute the available budget `B` is as follows.

1. Shuffle the eligible leaves and ultrapeers separately.
2. If there are eligible ultrapeers, select up to `floor(B / 2)` leaves. Otherwise select up to `B` leaves. Assign one credit to each selected leaf.
3. Let `R` be the remaining credits. Choose `k = min(4, R, eligible ultrapeer count)` ultrapeers. If `k` is zero, stop.
4. Assign `floor(R / k)` credits to each of the selected ultrapeers. Give one extra credit to each of the first `R mod k` recipients.

For example, a QUERY reaches ultrapeer A with seven credits. That delivery costs one. A gives one credit to the only eligible leaf and splits the remaining five between ultrapeers B and C.

![A receives a QUERY with seven credits, uses one and forwards three copies. The leaf gets one credit, B gets three and C gets two.](docs/protocol/query-credits.webp)

The following example schedule expands a search over three rounds. In this schedule the largest starting TTL is 3, leaving room for a fourth hop to a leaf.

| Round | Elapsed time | Initial TTL | Credit budget | Maximum distance to a leaf |
| --- | ---: | ---: | ---: | ---: |
| 1 | 0 seconds | 1 | 16 | 2 hops |
| 2 | About 1 second | 2 | 64 | 3 hops |
| 3 | About 3 seconds | 3 | 256 | 4 hops |

The three budgets permit at most **336 QUERY transmissions** across cooperating peers. This bound excludes replies, control traffic and transport retries. Random neighbor selection means successive searches can reach different peers.

### QUERY encoding example

This 30-byte QUERY frame searches for `needle` with TTL 2 and 64 credits. The origin assigns the full round budget to one recipient. The example uses a fixed ID to show the field boundaries. Each search round uses a fresh random ID.

```text
03 00 00  02 00  00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f  40 00  00  6e 65 65 64 6c 65
```

| Offset | Bytes | Meaning |
| --- | --- | --- |
| 0 | `03` | QUERY |
| 1–2 | `00 00` | Empty extension block |
| 3–4 | `02 00` | TTL 2, hops 0 |
| 5–20 | `00` through `0f` | Query ID echoed in each HIT |
| 21–22 | `40 00` | 64 credits, little endian |
| 23 | `00` | Search by name |
| 24–29 | `6e 65 65 64 6c 65` | UTF-8 for `needle` |

### Replies and return paths

A `HIT` carries search results back to the origin along the path recorded for the query. Each source sends at most one HIT per query ID, containing its public key and a group of 1–50 offers. An **offer** describes a matching file by its SHA-256 digest, byte length and filename. The offer omits parent directories even when a directory name matched the query.

The HIT echoes the query ID. Its initial TTL is the distance traveled by the query, computed as the received `hops + 1`. The HIT starts its own hop count at zero. On that first link, the source key must match the authenticated sender. Each ultrapeer looks up the query ID and forwards the HIT along the recorded return link, decrementing TTL and incrementing `hops`. A HIT with TTL 1 cannot be forwarded.

A peer discards a HIT if the ID has no live return path or if the HIT arrived on the link it would return to. It also discards a HIT whose source key is blocked or matches its own key. Each peer that sends, forwards or accepts a HIT records the [path back to its source](#route-selection) for possible callback requests.

At the origin, associate each HIT with the search that issued its ID. For an exact hash query, keep only offers with the requested digest. Across rounds, merge offers with identical source key, digest, size and filename. Offers with the same digest and size describe the same content and can provide alternative sources.

A peer with no matches stays silent. The origin can stop sending new rounds while still accepting replies to earlier rounds. Each query ID remains eligible for replies until its return route expires or the origin clears it. Peers set local bounds on the number and lifetime of return routes and the number of offers accepted per route.

## Offers and direct transfers

A direct transfer lets a requester retrieve a file from a peer that offered it. Use the source key from a HIT to open a fresh authenticated stream to that peer. Use the file’s SHA-256 digest to select the content. Treat filenames as untrusted display labels and choose a safe local destination for each file.

Either role can request or serve files. Each stream carries one BROWSE or GET, independently of any search links. The source closes the stream after the last response frame. If a direct dial fails, the requester can try a [PUSH callback](#push-callbacks).

### Browsing

A BROWSE lists files shared by a peer whose public key the requester knows. A BROWSE with an empty extension block is `05 00 00 01`. The source returns zero or more HITs followed by a DATA frame with an empty payload. For an empty catalog, the entire reply can be `07 00 00`.

Each browse HIT contains one [result group](#payload-reference) immediately after the frame header. The source key must equal the authenticated peer’s key. Allow 1–50 offers per group and at most 1,000 offers across the listing. Reject a mismatched key, an excessive count or a stream that ends before the final DATA frame.

### Range requests and resumption

A GET requests a byte range from a file identified by its SHA-256 digest. The range starts at `offset` and includes exactly `length` bytes. To fetch the entire file, use offset zero and the offered size. To resume after saving `n` bytes, use offset `n` and length `size − n`.

1. The source looks up the digest and checks that a matching local file is still available. Send UNAVAILABLE if the file is missing or has changed. Require `offset ≤ size` and `length ≤ size − offset`, in that order. Send RANGE if either test fails. Checking in this order avoids overflow when computing the end offset.
2. The source acknowledges the range with a DATA frame whose payload exactly copies the GET payload. The requester compares the two payloads before saving any bytes. Decode the extension blocks separately. For a zero-length request, the acknowledgment completes the exchange.
3. The source sends the requested bytes in order in DATA payloads of 1–65,536 bytes each. The requester counts only payload bytes and stops at exactly the requested length. Reject empty chunks, excess bytes and premature end of stream.
4. Once the file is complete, check its size and compute SHA-256 over the entire file, including any previously saved prefix. Accept the file only if both the size and digest match the offer.

### Transfer test vector

This example follows a three-byte file from a browse listing through a resumed download. The file is named `needle.bin` and contains the bytes `61 62 63`. The following lines form a single 88-byte browse HIT. They show the header and count, an example source key, the file digest, then the size, filename length and filename.

```text
04 00 00  01
ef9534dba6d97eeeee71117866b19f48359d4cda779b88eb210b647460df0673
ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
03 00 00 00 00 00 00 00  0a 00  6e 65 65 64 6c 65 2e 62 69 6e
```

The source sends `07 00 00` in a separate message to end the listing. The requester already has byte `61`. On a new stream to the same key it sends this 52-byte GET for the last two bytes.

```text
06 00 00  01
ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
01 00 00 00 00 00 00 00  02 00 00 00 00 00 00 00
```

The acknowledgment is identical to this GET with the first byte changed from `06` to `07`. The next frame is `07 00 00 62 63`. Appending its payload to the saved byte produces `61 62 63`, whose SHA-256 matches the offer.

## PUSH callbacks

A `PUSH` asks the source to open a transfer stream back to the requester. This **callback** lets a requester reach a source that can dial out but cannot accept a new incoming connection. The requester still issues the BROWSE or GET on that stream.

### Route selection

A PUSH route records how to reach a source by following a recent HIT in reverse. When handling a HIT, store its source key and the links leading toward the requester and the source.

At a forwarding ultrapeer, the incoming HIT link leads toward the source and the outgoing HIT link leads toward the requester. The source records the source endpoint as local. The search origin records the requester endpoint as local.

Look up a route by the pair `(toward requester, source public key)`. Use the newest matching record less than 120 seconds old. At the requester, prefer an existing search link to the source. Otherwise look up the source with a local requester endpoint. If neither path exists, a callback is unavailable.

At a forwarding ultrapeer, use the incoming PUSH link as the requester side of the lookup. Forward to the single recorded link toward the source. Drop the PUSH if that link is missing, closed or the same as the incoming link. At the source, a PUSH received directly from its requester can be accepted without a prior HIT. A forwarded PUSH requires a matching record with a local source endpoint.

### Callback exchange

A callback connects the source to the requester and uses a 16-byte PUSH ID to match the new stream to a pending transfer.

In the [routed transfer example](#routed-transfer-example), ultrapeers A and B forward the signed PUSH. The source opens a new stream to the requester for the callback and the download.

![After the routed PUSH, the source calls back directly with PUSH. The requester sends GET and the source replies with a DATA acknowledgment followed by file bytes in DATA frames.](docs/protocol/push-callback.webp)

1. The requester attempts a direct connection. If the attempt fails or stalls, the requester can send one PUSH. The requester sets the delay and a common deadline for both attempts.

2. The requester creates a fresh PUSH ID from an eight-byte little-endian Unix timestamp in seconds followed by eight random bytes. Sign the 97 bytes `UTF8("hypertella/1/push") || ID || source || requester` with the requester’s Ed25519 key. Concatenate the raw fields in that order. The two keys occupy 32 bytes each. Record the pending source key and ID before sending the PUSH.
3. The requester sends the PUSH with TTL 4 and zero hops. On the first link the requester key must match the authenticated sender. On later links the sender must be an ultrapeer to which the recipient sent a HIT for this source. Each recipient checks the [hop limits](#distance-and-forwarding) and discards requests with blocked keys, identical endpoints, its own key as requester or a timestamp more than 120 seconds from its local clock. Each forwarder decrements TTL and increments `hops`. Forwarding stops at TTL 1.

4. The source checks the destination key against its own, applies the route checks above and [verifies the signature](#signature-test-vector) under the requester key. Rate-limit callbacks and reject repeated IDs for 240 seconds. Dial only the signed requester key. The signature covers the fields in step 2. The hop counters and extension block are outside it.
5. The source opens the new stream with a PUSH callback. With an empty extension block the frame is `09 00 00 01` followed by the 16-byte ID. The requester accepts it only if both the authenticated source key and the ID match a pending request. Use the first successful connection, clear the pending request and discard late arrivals.
6. The requester sends BROWSE or GET on the accepted stream. The source responds using the [ordinary transfer rules](#offers-and-direct-transfers). A failed callback ends that attempt.

### Signature test vector

This PUSH test vector gives the Ed25519 signature for the message defined in step 2 of the callback exchange. All fields are hexadecimal. The fixed timestamp is for signature verification only.

```text
ID         00f15365000000000102030405060708
source     4242424242424242424242424242424242424242424242424242424242424242
requester  ef9534dba6d97eeeee71117866b19f48359d4cda779b88eb210b647460df0673
signature  d2a8db4296135587f7643fa26656ea2752a249ef74bab0dd2489262180b0fd56561863759e45958e3ed7a562737e69e248027cfc3d255fe9a6bd7add1e4bf303
```

## Visibility of routed traffic

Encryption protects each search link separately. Each ultrapeer on a route can read the queries, offers and extension blocks it forwards. A PUSH also exposes both endpoint keys to the forwarding peers. A routing summary can reveal probable membership of a search term or file hash. Only the two endpoints of a transfer or DIRECT stream see its contents.

## Routed transfer example

In this example, a leaf finds `needle.bin` through ultrapeers A and B and uses a PUSH callback to resume the download. The requester connects to A. The source and a third leaf connect to B. Only the source shares `needle.bin`.

![In round two, QUERY travels from the requester through A and B to the source. B skips its link to the third leaf. HIT follows the same three links in reverse.](docs/protocol/routed-search.webp)

The source advertises its summary to B. B includes the source's bits in the aggregate it advertises to A. The first round of a search for `needle` reaches A with TTL 1. A cannot forward to B in that round.

The second round reaches A with TTL 2 and 64 credits. A consumes one credit and sends B the remaining 63. Because the outgoing TTL is 1, A checks B's aggregate before forwarding. B checks its two leaf summaries individually. Only the source passes, so B sends it one credit and discards the balance.

The source returns a HIT along the reverse path. If the direct connection fails, a PUSH follows the recorded path toward the source. Each column below represents one message in transmission order. Each pair gives `(TTL, hops)` on that link.

| Hop | QUERY | HIT | PUSH if needed |
| --- | --- | --- | --- |
| 1 | Requester → A (2, 0) | Source → B (3, 0) | Requester → A (4, 0) |
| 2 | A → B (1, 1) | B → A (2, 1) | A → B (3, 1) |
| 3 | B → Source (1, 2) | A → Requester (1, 2) | B → Source (2, 2) |

The path spans three links. The PUSH reaches its destination with TTL 2, so no further forwarding is necessary. A path with a third ultrapeer between B and the source would require the third search round and span four links.

Once the transfer stream opens, the requester can resume the file directly. For a 1,500,000-byte file with 12,345 bytes already present, GET requests offset 12,345 and length 1,487,655. The source sends the bytes directly to the requester.

## Interoperability checks

The following interoperability cases specify the expected responses for a leaf sharing the three-byte file in the [transfer test vector](#transfer-test-vector) and an ultrapeer with an empty catalog.

- **Discovery.** The key returned for the ultrapeer by a [public search topic](#finding-peers) lookup must match the authenticated key on the resulting connection.
- **Search.** After the HELLO exchange and the leaf’s [one-file ROUTE](#bitmap-test-vector), a query for the filename and a separate query for its digest each produce a HIT. Removing the file clears all three bits in the leaf’s next ROUTE.
- **Browse.** The leaf’s listing contains one HIT with its own public key. The ultrapeer’s listing contains no HITs. Both listings end with an empty DATA payload.
- **Range boundaries.** A GET at offset 3 with length 0 produces only the acknowledgment. A GET at the same offset with length 1 produces RANGE.
- **Resumption.** In the [resumed transfer](#transfer-test-vector), a saved prefix of `00` instead of `61` causes whole-file verification to fail even when the requested range arrives intact.
- **Malformed extension.** The BROWSE frame `05 02 00 01 00 00` declares a zero-length key. The receiver returns MALFORMED and closes the stream.
- **Negotiation.** In the [DIRECT example](#example-exchange), a peer that accepts `echo` version 1 replies with an empty DIRECT frame. A peer that supports only version 2 replies with UNSUPPORTED_VERSION and closes the stream.

In the [routed example](#routed-transfer-example), each forwarded QUERY retains the original extension block byte for byte, including unfamiliar entries. A duplicate QUERY with the same live ID produces no additional HIT or forwarded QUERY.

A repeated signed PUSH within the 240-second replay window produces no second callback. The requester rejects callbacks with the wrong ID or source key.
