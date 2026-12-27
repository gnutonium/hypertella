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
    let text = run(&[
        "run", "--exec", "status", "--exec", "shares", "--exec", "quit",
    ]);
    assert!(text.contains("sample.txt"));
    assert!(text.contains("Public key"));
    assert!(!text.contains(&doc.state.seed));
    let before = fs::read(&path).unwrap();
    assert!(run(&["status"]).contains("0 downloads"));
    assert_eq!(fs::read(path).unwrap(), before);
}
