//! Read-only download monitor. Redirected output is a single snapshot.
use anyhow::Result;
use hypertella::{
    config::{Document, QUEUE_FILE, read_json},
    downloads::Store,
};
use std::{
    fmt::Write,
    io::{self, IsTerminal},
    path::Path,
    sync::mpsc,
    time::Duration,
};

pub fn panel(config: &Path) -> Result<()> {
    let doc: Document = read_json(config)?;
    let path = config
        .parent()
        .unwrap_or(Path::new("."))
        .join(doc.config.data_dir)
        .join(QUEUE_FILE);
    let interactive = io::stdout().is_terminal() && io::stdin().is_terminal();
    let (tx, rx) = mpsc::channel();
    if interactive {
        println!("Watching downloads. Type q and press Enter to close.");
        std::thread::spawn(move || {
            for line in io::stdin().lines().map_while(Result::ok) {
                if line.trim() == "q" {
                    break;
                }
            }
            let _ = tx.send(());
        });
    }
    let mut previous = String::new();
    loop {
        let store = Store::load(&path)?;
        let mut view = format!(
            "Hypertella  {} downloads\n",
            store.jobs.len() + store.pending.len()
        );
        for p in store.pending {
            writeln!(
                view,
                "{}  {}  {}",
                p.id,
                p.status(),
                hypertella::wire::urn(p.sha256)
            )?;
        }
        for j in store.jobs {
            writeln!(
                view,
                "{}  {}  {}/{}  {}",
                j.id, j.status, j.bytes_completed, j.file_size, j.file_name
            )?;
        }
        if view != previous {
            print!("{view}");
            previous = view
        }
        if !interactive || rx.recv_timeout(Duration::from_secs(1)).is_ok() {
            return Ok(());
        }
    }
}
