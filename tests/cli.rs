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
        "publish sample.txt",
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
    let key = text
        .lines()
        .find_map(|s| s.strip_prefix("Public key "))
        .unwrap();
    let link = format!("hypertella://peer/{key}/sample.txt");
    assert!(text.lines().any(|s| s == link));
    let checked = run(&["--exec", &format!("open {link}"), "--exec", "quit"]);
    assert!(checked.contains("Up to date"));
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

#[test]
fn file_links_are_persistent_across_script_and_prompt() {
    use std::io::Write;
    use std::process::Stdio;
    let d = tempfile::tempdir().unwrap();
    let profile = d.path().join("profile.json");
    let mut doc = Document::default();
    doc.config.bootstrap = Some(vec![]);
    save_json(&profile, &doc).unwrap();
    let file = format!("hypertella://file/sha256/{}", "ba".repeat(32));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hypertella"));
    let child = cmd
        .arg("--config")
        .arg(&profile)
        .args([
            "--exec",
            &format!("open {file}"),
            "--exec",
            "pause d1",
            "--exec",
            "quit",
        ])
        .output()
        .unwrap();
    assert!(child.status.success());
    assert!(
        String::from_utf8(child.stdout)
            .unwrap()
            .contains("Queued d1")
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_hypertella"))
        .arg("--config")
        .arg(&profile)
        .arg("--cli")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "downloads\nresume d1\nsearch {file}\nopen {file}\ndownloads\nremove d1\nquit"
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains(&format!("d1  paused  {file}")));
    assert!(stdout.contains(&format!("d1  queued  {file}")));
    assert_eq!(
        stdout.lines().filter(|line| *line == "Queued d1").count(),
        2
    );
    assert!(!stdout.lines().any(|line| line.starts_with("d2  ")));
    assert!(
        fs::read_dir(d.path().join("incomplete"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[cfg(feature = "gui")]
#[test]
fn external_links_never_run_commands_or_open_a_profile_on_invalid_input() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("unused.json");
    for args in [
        vec!["--open", "hypertella://search?q=ok", "--exec", "quit"],
        vec!["--open", "hypertella://file/sha256/x"],
        vec!["--open", "magnet:?xt=urn:sha256:bad"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_hypertella"))
            .arg("--config")
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(!path.exists());
    }
}

#[cfg(all(feature = "gui", target_os = "linux"))]
#[test]
fn link_registration_preserves_the_menu_launcher() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let apps = dir.path().join("applications");
    fs::create_dir(&apps)?;
    let launcher = apps.join("hypertella.desktop");
    fs::write(&launcher, "existing launcher")?;
    // Isolate the test from desktop services and the user's MIME settings.
    let xdg = dir.path().join("xdg-mime");
    fs::write(
        &xdg,
        "#!/bin/sh\n[ \"$*\" = 'default hypertella-links.desktop x-scheme-handler/hypertella' ]\n",
    )?;
    fs::set_permissions(&xdg, fs::Permissions::from_mode(0o755))?;
    for _ in 0..2 {
        let result = Command::new(env!("CARGO_BIN_EXE_hypertella"))
            .env("PATH", dir.path())
            .env("XDG_DATA_HOME", dir.path())
            .arg("--register-links")
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_to_string(&launcher)?, "existing launcher");
        let handler = fs::read_to_string(apps.join("hypertella-links.desktop"))?;
        assert!(handler.contains("NoDisplay=true\n"));
        assert!(handler.contains(" --open %u\n"));
        assert!(handler.contains("MimeType=x-scheme-handler/hypertella;\n"));
    }
    Ok(())
}
