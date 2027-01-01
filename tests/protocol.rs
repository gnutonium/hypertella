//! Feed independently constructed frames to live peers on a private DHT.
use anyhow::{Context, Result};
use hypertella::{
    Client, Config, DirectRequest, Event, Mode, Profile, direct, transfer,
    transport::{Connection, Transport},
    wire::{self, Extensions, Frame, Offer, PeerError},
};
use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
use std::{fs, time::Duration};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(5);

async fn message(conn: &mut Connection) -> Result<Vec<u8>> {
    conn.stream.read().await?.context("missing reply")
}

// Capacity updates can arrive at any time while waiting for a routed reply.
async fn search_reply(conn: &mut Connection) -> Result<Vec<u8>> {
    loop {
        let reply = message(conn).await?;
        if reply[0] != wire::HELLO {
            return Ok(reply);
        }
        assert_eq!(&reply[..11], b"\x01\0\0\x01\x01\0\0HYPR");
        assert_eq!(&reply[11..], wire::LOCAL_SOFTWARE.version);
    }
}

#[tokio::test]
async fn stream_dispatch_and_capacity() -> Result<()> {
    timeout(Duration::from_secs(25), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, stalled) = spawn(&runtime, cfg).await?;
        let nodes = Some(vec![format!("127.0.0.1:{}", root.local_port().await?)]);
        let dir = tempfile::tempdir()?;
        let profile = Profile::configure(
            &dir.path().join("peer.json"),
            Config {
                mode: Mode::Ultra,
                max_connections: 1,
                connect_timeout_ms: 2000,
                bootstrap: nodes.clone(),
                ..Config::default()
            },
        )?;
        fs::write(profile.shared.join("test.txt"), b"abc")?;
        let mut peer = Client::start(profile)?;
        let key = peer.public_key();
        let mut listener = peer.listen_direct("echo", 1).await?;
        while !matches!(peer.event().await?, Event::ScanComplete { files: 1 }) {}
        let (raw, _rx) = Transport::start(rand::random(), nodes, 8).await?;
        while !raw.discover(false).await?.contains(&key) {
            sleep(Duration::from_millis(20)).await;
        }
        let dial = || raw.connect(key, WAIT);
        let mut ext = Extensions::default();
        ext.insert("tag", &[])?;
        for (bytes, code) in [
            (vec![1, 0, 0, 1, 0, 0, 2], wire::MALFORMED),
            (vec![10, 0, 0], wire::MALFORMED),
            (vec![10, 0, 0, 42], wire::MALFORMED),
            (vec![5, 2, 0, 1, 0, 0], wire::MALFORMED),
            (vec![5, 0, 0, 1, 2], wire::MALFORMED),
            (vec![5, 0, 0, 2], wire::UNSUPPORTED_VERSION),
            (vec![255, 0, 0], wire::UNSUPPORTED),
        ] {
            let mut c = dial().await?;
            c.stream.write(&bytes).await?;
            assert_eq!(message(&mut c).await?, [8, 0, 0, code]);
            assert_eq!(c.stream.read().await?, None);
        }

        let mut search = dial().await?;
        let hello = ext.frame(1, b"\x01\0\0\x02TEST\x03\x04\x05");
        search.stream.write(&hello).await?;
        let reply = message(&mut search).await?;
        assert_eq!(&reply[..11], b"\x01\0\0\x01\x01\x01\x01HYPR");
        assert_eq!(&reply[11..], wire::LOCAL_SOFTWARE.version);
        search.stream.write(&ext.frame(2, &[0; 32768])).await?;
        while !matches!(peer.event().await?, Event::PeerConnected { .. }) {}
        let remote = &peer.peers().await?[0];
        assert_eq!(remote.software.vendor, *b"TEST");
        assert_eq!(remote.software.version, [3, 4, 5]);
        let mut full = dial().await?;
        full.stream.write(&hello).await?;
        assert_eq!(message(&mut full).await?, [8, 0, 0, 4]);

        // BROWSE and GET are independent of the full search link.
        let mut browse = dial().await?;
        browse.stream.write(&ext.frame(5, &[1])).await?;
        let hit = message(&mut browse).await?;
        let (source, offers) = wire::parse_hits(Frame::parse(&hit)?.payload)?;
        assert_eq!(source, key);
        assert_eq!(message(&mut browse).await?, [7, 0, 0]);
        let mut payload = vec![1];
        payload.extend(offers[0].sha256);
        payload.extend(1u64.to_le_bytes());
        payload.extend(2u64.to_le_bytes());
        let mut get = dial().await?;
        get.stream.write(&ext.frame(6, &payload)).await?;
        assert_eq!(message(&mut get).await?, wire::frame(7, &payload));
        assert_eq!(message(&mut get).await?, b"\x07\0\0bc");
        let mut invalid = dial().await?;
        payload[33..41].copy_from_slice(&u64::MAX.to_le_bytes());
        invalid.stream.write(&ext.frame(6, &payload)).await?;
        assert_eq!(message(&mut invalid).await?, [8, 0, 0, 3]);

        // Hold a dial to this key at the only DHT forwarder. A transfer
        // would send a PUSH on the search link, which we drain below.
        root.register_server(&peeroxide_dht::crypto::hash(&raw.key()));
        assert!(
            peer.open_direct(raw.key(), DirectRequest::new("echo", 1)?)
                .await
                .is_err()
        );
        assert!(!stalled.is_empty());
        assert_eq!(peer.peers().await?[0].id, remote.id);

        // Four live applications on the same key exhaust its DIRECT allowance.
        let request = DirectRequest::new("echo", 1)?.encode();
        let mut active = vec![];
        for _ in 0..4 {
            let mut c = dial().await?;
            c.stream.write(&request).await?;
            let incoming = listener.recv().await.unwrap();
            let server = incoming.accept().await?;
            assert_eq!(message(&mut c).await?, [10, 0, 0]);
            active.push((c, server));
        }
        let mut busy = dial().await?;
        busy.stream.write(&request).await?;
        assert_eq!(message(&mut busy).await?, [8, 0, 0, 4]);
        assert_eq!(busy.stream.read().await?, None);

        // DIRECT is only valid on a fresh stream. A capacity update may be queued.
        search.stream.write(&request).await?;
        assert_eq!(search_reply(&mut search).await?, [8, 0, 0, 7]);
        assert_eq!(search.stream.read().await?, None);
        assert!(listener.is_empty());
        drop(active);
        while !matches!(peer.event().await?, Event::PeerDropped { .. }) {}

        // A fresh result uses its own extension block. An invalid query
        // selector on the same link must end it before a second result.
        let mut next = dial().await?;
        next.stream.write(&hello).await?;
        assert_eq!(message(&mut next).await?[0], 1);
        next.stream.write(&ext.frame(2, &[0; 32768])).await?;
        let mut query = vec![1, 0];
        query.extend([7; 16]);
        query.extend([1, 0, 0]);
        query.extend(b"test");
        next.stream.write(&ext.frame(3, &query)).await?;
        let reply = search_reply(&mut next).await?;
        let hit = wire::packet(&reply)?;
        assert_eq!(hit.kind, wire::HIT);
        assert!(hit.extensions.as_bytes().is_empty());
        query[2] = 8;
        query[20] = 99;
        next.stream.write(&ext.frame(3, &query)).await?;
        assert_eq!(search_reply(&mut next).await?, [8, 0, 0, 7]);
        assert_eq!(next.stream.read().await?, None);
        peer.shutdown()?;
        raw.stop().await;
        root.destroy().await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn extension_bearing_transfer_replies_and_invalid_acceptance() -> Result<()> {
    timeout(Duration::from_secs(20), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = spawn(&runtime, cfg).await?;
        let nodes = Some(vec![format!("127.0.0.1:{}", root.local_port().await?)]);
        let (raw, mut requests) = Transport::start(rand::random(), nodes.clone(), 4).await?;
        raw.discover(false).await?;
        let (client, _rx) = Transport::start(rand::random(), nodes, 4).await?;
        let key = raw.key();
        let offer = Offer {
            file_size: 3,
            file_name: "file".into(),
            sha256: [42; 32],
        };
        let mut ext = Extensions::default();
        ext.insert("tag", &[])?;
        let serve = async {
            let mut c = requests.recv().await.unwrap();
            assert_eq!(message(&mut c).await?, [5, 0, 0, 1]);
            c.stream
                .write(&ext.frame(4, &wire::hits(key, &[&offer])))
                .await?;
            c.stream.write(&ext.frame(7, &[])).await?;
            let mut c = requests.recv().await.unwrap();
            let req = message(&mut c).await?;
            assert_eq!(&req[..4], &[6, 0, 0, 1]);
            c.stream.write(&ext.frame(7, &req[3..])).await?;
            c.stream.write(b"\x07\x05\0abc\x03\0tag").await?;
            for reply in [
                ext.frame(10, &[]),
                wire::frame(10, &[1]),
                ext.frame(8, b"\x04Busy"),
            ] {
                let mut c = requests.recv().await.unwrap();
                assert_eq!(message(&mut c).await?[0], 10);
                c.stream.write(&reply).await?;
                if reply[0] == 10 {
                    assert_eq!(message(&mut c).await?, [8, 0, 0, 7]);
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let run = async {
            let config = Config::default();
            assert_eq!(
                transfer::browse(&client, &config, key).await?,
                std::slice::from_ref(&offer)
            );
            let file = tempfile::NamedTempFile::new()?;
            transfer::download(&client, &config, key, &offer, file.reopen()?).await?;
            assert_eq!(fs::read(file.path())?, b"abc");
            let request = DirectRequest::new("echo", 1)?;
            for _ in 0..2 {
                assert!(direct::open(&client, key, &request, WAIT).await.is_err());
            }
            let err = direct::open(&client, key, &request, WAIT)
                .await
                .unwrap_err();
            assert_eq!(
                err.downcast::<PeerError>()?,
                PeerError::new(wire::BUSY, "Busy")?
            );
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(serve, run)?;
        raw.stop().await;
        client.stop().await;
        root.destroy().await?;
        Ok(())
    })
    .await?
}
