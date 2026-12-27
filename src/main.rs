mod commands;
mod terminal;
use anyhow::{Context, Result, bail, ensure};
use commands::Shell;
use hypertella::{Client, Profile};
use std::{
    collections::VecDeque,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::Duration,
};
use tokio::sync::mpsc;
const USAGE: &str = "Hypertella  •  Search and share files over HyperDHT

  hypertella [run]   Start the interactive client
  hypertella init    Create a config and directories without connecting
  hypertella status  Watch downloads in a second terminal

  --config <file>    Use this profile (default hypertella.json)
  --exec <command>   Run a startup command. Repeat for each command.
  -v, --version      Print the version
  -h, --help         Show this guide

Everything in downloads is shared by default, including completed files.";
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut file = PathBuf::from("hypertella.json");
    let mut scripts = VecDeque::new();
    let mut mode = None;
    while let Some(arg) = args.next() {
        let a = arg.to_str().context("invalid argument")?;
        match a {
            "--version" | "-v" => {
                println!("hypertella {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" | "help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--config" => file = args.next().context("expected config path")?.into(),
            "--exec" => scripts.push_back(
                args.next()
                    .context("missing command")?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("invalid command"))?,
            ),
            "init" | "status" | "run" if mode.is_none() => mode = Some(a.to_owned()),
            _ => bail!("unknown argument {a}, see --help"),
        }
    }
    let mode = mode.as_deref().unwrap_or("run");
    ensure!(mode == "run" || scripts.is_empty(), "--exec requires run");
    if mode == "status" {
        return terminal::panel(&file);
    }
    let profile = Profile::load(&file)?;
    if mode == "init" {
        println!("{}", profile.file.display());
        return Ok(());
    }
    println!(
        "Sharing {} including completed downloads",
        profile.shared.display()
    );
    let ignored = profile.cfg().monitor_ignore_events.clone();
    let mut client = Client::start(profile)?;
    println!(
        "Public key {}\nType help for commands.",
        hex::encode(client.public_key())
    );
    let result = tokio::select! {
        result = run(&mut client, scripts, &ignored) => result,
        _ = shutdown() => Ok(()),
    };
    client.shutdown()?;
    result
}
async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::select! {
            _ = sig.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
async fn run(client: &mut Client, mut scripts: VecDeque<String>, ignored: &[String]) -> Result<()> {
    let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    let mut shell = Shell::default();
    let (tx, mut rx) = mpsc::channel(32);
    std::thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    loop {
        let line = if let Some(line) = scripts.pop_front() {
            if line.trim().eq_ignore_ascii_case("shares") {
                while client.status().await?.scan_progress.is_some() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
            while let Some(event) = client.try_event()? {
                shell.report(ignored, event);
            }
            line
        } else {
            if tty {
                print!("hy> ");
                io::stdout().flush()?
            }
            loop {
                tokio::select! {
                    line = rx.recv() => match line {
                        Some(s) => break s,
                        None => return Ok(()),
                    },
                    event = client.event() => shell.report(ignored, event?),
                }
            }
        };
        match shell.execute(client, &line).await {
            Ok(true) => break,
            Ok(false) => {
                if let Some(delay) = shell.sleep.take() {
                    let sleep = tokio::time::sleep(delay);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            _ = &mut sleep => break,
                            event = client.event() => shell.report(ignored, event?),
                        }
                    }
                }
            }
            Err(e) => eprintln!("Error: {e:#}"),
        }
    }
    Ok(())
}
