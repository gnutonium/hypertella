# Hypertella protocol

Hypertella implements a deliberately incompatible subset of Gnutella. Start with [the public API](src/lib.rs) and [node composition](src/node.rs).

## Transport

[Network](src/transport.rs) uses HyperDHT directly. A persistent 32-byte random seed determines the node’s key pair. The public key is a 32-byte value on the wire and 64 hexadecimal digits in the CLI. Every node announces its listening key for direct connections. Only ultrapeers announce on the discovery topic. Both roles look up that topic. The public topic is SHA-256 of the UTF-8 string `hypertella/1/public`. Saved keys are dialed directly. Discovery supplies peers, never filenames or search results.

The [session handler](src/session.rs) reads the first encrypted message on each stream. A search session opens with `HYPERTELLA CONNECT/1.0\r\nX-Ultrapeer: False\r\n\r\n`. The answer is `HYPERTELLA/1.0 200 OK\r\nX-Ultrapeer: True\r\n\r\n`. Each end sets its own header to `True` for an ultrapeer or `False` for a leaf. Leaf-to-leaf search connections are rejected. HTTP requests on the same key go to the [HTTP handler](src/http.rs) without a search handshake.

## Search

Each Noise write on a search session contains one [Gnutella descriptor](src/wire.rs). The 23-byte header contains a 16-byte random ID, one byte each for type, TTL and hops, then the payload length as a little-endian uint32. The maximum TTL plus hops is four. A CLI search starts with TTL three to reserve one hop for a terminal leaf. Each mesh relay decrements TTL and increments hops. A matching leaf can receive a final copy with TTL one within the four-hop bound. Repeated queries are suppressed by ID and replies use the first return route. Routes expire after two minutes.

| Type                    | Payload                                                                        |
| ----------------------- | ------------------------------------------------------------------------------ |
| 0x30 ROUTE_TABLE_UPDATE | Mandatory QRP1 RESET and PATCH, TTL 1, hops 0                                  |
| 0x80 QUERY              | Two zero bytes, UTF-8 search text, NUL, then optional URNs separated by 0x1c   |
| 0x81 QUERY_HIT          | One-byte result count, 32-byte source public key, then up to 50 result records |

A result record contains two little-endian uint32 values for file index and byte length, a NUL-terminated UTF-8 filename and a NUL-terminated SHA-1 URN or empty field. Files larger than 4,294,967,295 bytes are excluded from the catalog. The source key doubles as the peer identity. A forwarded result is a referral. The downloader connects to the advertised key and verifies the content against the supplied URN when available.

## Query routing

The fork uses the established 1-bit XOR extension to [Gnutella QRP](https://github.com/gnutonium/Gnutonium/blob/main/docs/QRP). There is one supported profile. The RESET bytes are `00 00 00 01 00 01` for 65,536 slots and infinity 1. PATCH begins with `01 01 01 00 01` for a single uncompressed 1-bit patch, followed by 8,192 bytes. Slot zero is the high bit of the first byte. A set bit toggles that slot. Initial publication and each changed table use a fresh RESET and full PATCH. Subsequent XOR patches can also update an initialized table. Other patch formats and queries before initialization close the connection.

The [hash](src/qrp.rs) and [keyword rules](src/qrp.rs) come from Gnutonium. Tables include ZIP member names. Leaves send their own tables to their ultrapeers. They answer searches locally and never relay them. Ultrapeers exchange the bitwise union of their own table and their attached leaves’ tables. They recompute the union when a leaf joins, changes its table or disconnects. Neighboring ultrapeer tables are excluded from the union.

The [router](src/routing.rs) checks the recipient’s table on every delivery to a leaf and when sending to another ultrapeer with an outgoing TTL of one. An earlier hop can reach files outside the next ultrapeer’s aggregate, so a miss there cannot rule out a match. It passes URN-only and short queries through when there are no eligible terms. The source checks actual filenames and URNs.

## HTTP

- `GET /` with `Accept: application/x-gnutella-packets` returns concatenated QUERY_HIT descriptors for up to 1,000 shares.
- `GET /uri-res/N2R?urn:sha1:…` looks up a file by content. `GET /get/<index>/<encoded-name>` handles offers without a URN.
- File requests support HEAD and single byte ranges. Resume requires a matching 206 response, Content-Range and Content-Length. Completed files are size checked and SHA-1 checked when enabled and supplied.

HTTP connections use the same public key as search. Each request opens its own encrypted HyperDHT stream. No TCP fallback or reverse connection request exists.
