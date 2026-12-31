#![cfg(feature = "cli")]
use hypertella::config::{Document, read_json, save_json};
use std::{fs, process::Command};
#[test]
fn init_run_status() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile with spaces").join("settings.json");
    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_hypertella"))
            .args(args)
            .arg("--config")
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    run(&["init"]);
    let mut doc: Document = read_json(&path).unwrap();
    doc.config.bootstrap = Some(vec![]);
    save_json(&path, &doc).unwrap();
    fs::write(
        path.parent().unwrap().join("downloads").join("sample.txt"),
        b"hello",
    )
    .unwrap();
    let queue = path.parent().unwrap().join("hypertella-downloads.json");
    let cache = path.parent().unwrap().join("share-index.json");
    for file in [&queue, &cache] {
        fs::write(file, b"existing data").unwrap()
    }
    let script = [
        "run",
        "--exec",
        "monitor on",
        "--exec",
        "status",
        "--exec",
        "rescan",
        "--exec",
        "SHARES",
        "--exec",
        "quit",
    ];
    let text = run(&script);
    assert!(text.contains("SCAN_COMPLETE 1"));
    assert!(text.contains("sample.txt"));
    assert!(
        text.contains(
            "urn:sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        )
    );
    assert!(text.contains("route occupancy"));
    for file in [&queue, &cache] {
        assert_eq!(fs::read(file).unwrap(), b"existing data")
    }
    assert!(text.contains("Public key"));
    assert!(!text.contains(&doc.state.seed));
    doc.config
        .monitor_ignore_events
        .push("SCAN_COMPLETE".into());
    save_json(&path, &doc).unwrap();
    let filtered = run(&script);
    assert!(filtered.contains("sample.txt"));
    assert!(!filtered.contains("SCAN_COMPLETE"));
    let before = fs::read(&path).unwrap();
    assert!(run(&["status"]).contains("0 downloads"));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn terminal_modes_ignore_desktop_environment() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("terminal.json");
    let mut doc = Document::default();
    doc.config.bootstrap = Some(vec![]);
    save_json(&profile, &doc).unwrap();

    let connect = format!("connect {}", hex::encode([5; 32]));
    for args in [
        vec!["--cli"],
        vec!["--exec", &connect, "--exec", "status", "--exec", "quit"],
    ] {
        let interactive = args == ["--cli"];
        let mut child = Command::new(env!("CARGO_BIN_EXE_hypertella"))
            .args(args)
            .arg("--config")
            .arg(&profile)
            .env("DISPLAY", "invalid")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if interactive {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(format!("{connect}\nstatus\nquit\n").as_bytes())
                .unwrap();
        }
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        let text = String::from_utf8_lossy(&result.stdout);
        assert!(text.contains("route occupancy"));
        assert!(text.contains("Connection requested for"));
        let saved: serde_json::Value = read_json(&profile).unwrap();
        assert_eq!(saved["state"], serde_json::json!({"seed": doc.state.seed}));
    }
}
