mod commands;
mod terminal;
use anyhow::{Context, Result, bail, ensure};
use commands::Shell;
use hypertella::{config::Profile, node::Node};
use std::{
    collections::VecDeque,
    io::{self, IsTerminal},
    path::PathBuf,
    time::{Duration, Instant},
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
#[tokio::main(worker_threads = 3)]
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
    let mut node = Node::start(profile).await?;
    println!(
        "Public key {}\nType help for commands.",
        hex::encode(node.router.local)
    );
    let result = tokio::select! {
        result=run(&mut node,scripts)=>result,
        _=shutdown()=>Ok(()),
    };
    node.stop().await?;
    result
}
async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::select! {_=sig.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
async fn run(n: &mut Node, mut scripts: VecDeque<String>) -> Result<()> {
    let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    let mut prompt = terminal::Prompt::default();
    let mut shell = Shell::default();
    let (tx, mut rx) = mpsc::channel(32);
    if !tty {
        std::thread::spawn(move || {
            for line in io::stdin().lines().map_while(Result::ok) {
                if tx.blocking_send(line).is_err() {
                    break;
                }
            }
        });
    }
    let mut wake = Instant::now();
    let mut timer = tokio::time::interval(Duration::from_millis(25));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        for msg in n.tick().await? {
            if msg.starts_with("SCAN_ERROR ") || shell.show(n, &msg) {
                prompt.message(&msg)?
            }
        }
        if Instant::now() < wake {
            continue;
        }
        // A scripted listing expects a complete snapshot. Interactive
        // commands stay available throughout the scan.
        if scripts.front().is_some_and(|s| s.trim() == "shares") && n.scan_progress().is_some() {
            continue;
        }
        let line = if let Some(s) = scripts.pop_front() {
            s
        } else if tty {
            let Some(s) = prompt.poll(n)? else { continue };
            s
        } else {
            match rx.try_recv() {
                Ok(s) => s,
                Err(mpsc::error::TryRecvError::Empty) => continue,
                Err(_) => break,
            }
        };
        match shell.execute(n, &line).await {
            Ok(true) => break,
            Ok(false) => {
                if let Some(d) = shell.sleep.take() {
                    wake = Instant::now() + d
                }
            }
            Err(e) => eprintln!("Error: {e:#}"),
        }
    }
    Ok(())
}
