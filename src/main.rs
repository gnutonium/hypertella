mod commands;
#[cfg(feature = "gui")]
mod gui;
mod links;
mod terminal;
use anyhow::{Context, Result, bail, ensure};
use commands::Shell;
use hypertella::{Client, Event, Profile};
use std::{
    collections::VecDeque,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::Duration,
};
use tokio::sync::mpsc;
const USAGE: &str = "Hypertella  •  Search and share files over HyperDHT

  hypertella         Open the desktop client when available
  hypertella --cli   Start the terminal client (also: hypertella run)
  hypertella init    Create a config and directories without connecting
  hypertella status  Watch downloads in a second terminal

  --config <file>    Choose a profile (terminal default: hypertella.json)
  --exec <command>   Run a startup command. Repeat for each command.
  -v, --version      Print the version
  -h, --help         Show this guide

Everything in downloads is shared by default, including completed files.";
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut file = None;
    let mut cli = false;
    let mut scripts = VecDeque::new();
    let mut mode = None;
    while let Some(arg) = args.next() {
        let a = arg.to_str().context("invalid argument")?;
        match a {
            #[cfg(feature = "gui")]
            "--register-links" => {
                ensure!(
                    file.is_none()
                        && !cli
                        && scripts.is_empty()
                        && mode.is_none()
                        && args.next().is_none(),
                    "Use --register-links alone"
                );
                return gui::register();
            }
            #[cfg(feature = "gui")]
            "--open" => {
                let raw = args.next().context("Expected a Hypertella link")?;
                ensure!(
                    !cli && scripts.is_empty() && mode.is_none() && args.next().is_none(),
                    "Expected --open <uri> without other commands"
                );
                let link = links::Link::parse(raw.to_str().context("Invalid link")?)?;
                return gui::launch(file, Some(link));
            }
            "--version" | "-v" => {
                println!("hypertella {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" | "help" => {
                println!("{USAGE}");
                #[cfg(feature = "gui")]
                println!(
                    "\n  --open <uri>       Open a hypertella:// link in the desktop\n  --register-links   Register the desktop for hypertella:// links"
                );
                return Ok(());
            }
            "--cli" => cli = true,
            "--config" => file = Some(PathBuf::from(args.next().context("expected config path")?)),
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
    let terminal = cli || mode.is_some() || !scripts.is_empty();
    #[cfg(feature = "gui")]
    if !terminal && gui::desktop_available() {
        return gui::launch(file, None);
    }
    #[cfg(not(feature = "gui"))]
    let _ = terminal;
    terminal_main(
        file.unwrap_or_else(|| "hypertella.json".into()),
        mode,
        scripts,
    )
}

#[tokio::main(flavor = "current_thread")]
async fn terminal_main(
    file: PathBuf,
    mode: Option<String>,
    scripts: VecDeque<String>,
) -> Result<()> {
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
fn monitor_visible(event: &Event, ignored: &[String], enabled: bool) -> bool {
    matches!(event, Event::ScanError(_))
        || (enabled && !ignored.iter().any(|name| name == event.name()))
}

#[test]
fn monitor_always_shows_scan_errors() {
    let ignored = ["SCAN_ERROR".into(), "SCAN_COMPLETE".into()];
    let error = Event::ScanError("unreadable folder".into());
    assert!(monitor_visible(&error, &ignored, false));
    assert!(monitor_visible(&error, &ignored, true));
    assert!(monitor_visible(
        &Event::RoleChanged { ultra: true },
        &ignored,
        true
    ));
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
