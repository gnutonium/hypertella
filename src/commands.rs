use anyhow::{Context, Result, bail, ensure};
use hypertella::{
    downloads::{Hit, STATES},
    node::Node,
    wire::MAX_HOPS,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::{path::Path, time::Duration};

pub const COMMANDS: &str = "help status peers connect block blocked unblock search query queries results browse info magnet download downloads pause resume remove clear shares rescan monitor sleep save quit exit";
const HELP: &str = "Search    search <text or URN>   queries   results [q1]   browse <p1 or key>
Files     info <1 or d1>   magnet <1>   download <1> [path]   downloads [status]
Queue     pause <d1>   resume <d1>   remove <d1>   clear complete
Network   status   peers   connect <key>   block <key>   blocked   unblock <key>
Library   shares   rescan
Session   monitor [on|downloads|off]   sleep <seconds>   save   quit

Use commas or ranges to select several items, e.g. download 1,3-5.
Use clear q1 to close one search, or clear to close all searches.
Removing a download deletes its partial file.";
#[derive(Default)]
pub struct Shell {
    pub monitor: String,
    pub sleep: Option<Duration>,
}
fn parse(line: &str) -> Result<Vec<String>> {
    let mut quote = None;
    let mut word = String::new();
    let mut args = vec![];
    for c in line.chars() {
        if quote == Some(c) {
            quote = None
        } else if quote.is_none() && word.is_empty() && matches!(c, '\'' | '"') {
            quote = Some(c)
        } else if quote.is_none() && c.is_whitespace() {
            if !word.is_empty() {
                args.push(std::mem::take(&mut word))
            }
        } else {
            word.push(c)
        }
    }
    ensure!(quote.is_none(), "unclosed quote");
    if !word.is_empty() {
        args.push(word)
    }
    Ok(args)
}
fn selector(s: &str, prefix: &str, items: &[(u64, &str)], states: &[&str]) -> Result<Vec<u64>> {
    let mut ids = vec![];
    let parse_id = |v: &str| -> Result<u64> {
        Ok(v.strip_prefix(prefix)
            .context("wrong selector type")?
            .parse()?)
    };
    for part in s.split(',').map(str::trim) {
        ensure!(!part.is_empty(), "missing selector");
        let mut add = |id| {
            if !ids.contains(&id) {
                ids.push(id)
            }
        };
        if part == "all" || states.contains(&part) {
            for &(n, status) in items {
                if part == "all" || part == status {
                    add(n)
                }
            }
        } else if let Some((start, end)) = part.split_once('-') {
            let (a, b) = (parse_id(start)?, parse_id(end)?);
            ensure!(a <= b, "descending range");
            for &(n, _) in items {
                if (a..=b).contains(&n) {
                    add(n)
                }
            }
        } else {
            let id = parse_id(part)?;
            ensure!(items.iter().any(|(n, _)| *n == id), "unknown ID {part}");
            add(id)
        }
    }
    Ok(ids)
}
fn magnet(h: &Hit) -> String {
    let encode = |s: &str| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string();
    let xt = h
        .offer
        .sha1_urn
        .as_ref()
        .map(|u| format!("xt={}&", encode(u)))
        .unwrap_or_default();
    format!(
        "magnet:?{xt}xl={}&dn={}",
        h.offer.file_size,
        encode(&h.offer.file_name)
    )
}
fn role(ultra: bool) -> &'static str {
    if ultra { "ultrapeer" } else { "leaf" }
}
fn result(h: &Hit) {
    println!(
        "  {}  {} bytes  {}",
        h.result_no, h.offer.file_size, h.offer.file_name
    )
}
fn selections(args: &[String]) -> (String, &[String]) {
    if args.is_empty() {
        return (String::new(), args);
    }
    let mut i = 1;
    while i < args.len() && (args[i - 1].ends_with(',') || args[i].starts_with(',')) {
        i += 1
    }
    (args[..i].join(""), &args[i..])
}
impl Shell {
    pub fn show(&self, node: &Node, msg: &str) -> bool {
        (matches!(self.monitor.as_str(), "on" | "all")
            || self.monitor == "downloads" && msg.starts_with("DOWNLOAD "))
            && !node
                .profile
                .cfg()
                .monitor_ignore_events
                .iter()
                .any(|e| msg.split_whitespace().next() == Some(e))
    }
    pub async fn execute(&mut self, n: &mut Node, line: &str) -> Result<bool> {
        let words = parse(line)?;
        let Some((cmd, args)) = words.split_first() else {
            return Ok(false);
        };
        let cmd = cmd.to_ascii_lowercase();
        let cmd = cmd.as_str();
        let arg = || -> Result<&str> {
            ensure!(args.len() == 1, "expected one argument");
            Ok(&args[0])
        };
        if matches!(
            cmd,
            "quit"
                | "exit"
                | "help"
                | "status"
                | "peers"
                | "shares"
                | "queries"
                | "blocked"
                | "rescan"
                | "save"
        ) {
            ensure!(args.is_empty(), "unexpected argument")
        }
        match cmd {
            "quit" | "exit" => return Ok(true),
            "help" => println!("{HELP}"),
            "status" => {
                let ultras = n.router.peers.values().filter(|p| p.ultra).count();
                println!(
                    "key {}\nrole {}  ultrapeers {}  leaves {}  shares {}  downloads {}",
                    hex::encode(n.router.local),
                    role(n.router.ultra),
                    ultras,
                    n.router.peers.len() - ultras,
                    n.router.catalog.files.len(),
                    n.queue.store.jobs.len()
                );
                if let Some(progress) = n.scan_progress() {
                    println!("{progress}")
                }
            }
            "peers" => {
                for p in n.router.peers.values() {
                    println!(
                        "p{}  {}  {}  {}",
                        p.id,
                        if p.outbound { "out" } else { "in " },
                        role(p.ultra),
                        hex::encode(p.key)
                    )
                }
                if n.router.peers.is_empty() {
                    println!("No peers connected")
                }
            }
            "blocked" => {
                for k in &n.profile.cfg().blocked_keys {
                    println!("{k}")
                }
            }
            "shares" => {
                if let Some(progress) = n.scan_progress() {
                    println!("{progress} • showing indexed files")
                }
                for s in &n.router.catalog.files {
                    println!(
                        "{}  {} bytes  {}",
                        s.offer.file_index, s.offer.file_size, s.offer.file_name
                    )
                }
            }
            "rescan" => {
                n.request_scan();
                println!("Scanning in the background. Use status to check progress.")
            }
            "save" => {
                n.profile.save()?;
                n.queue.save()?;
                println!("Saved")
            }
            "connect" | "block" | "unblock" | "browse" => {
                let k = n.resolve(arg()?)?;
                match cmd {
                    "connect" => {
                        n.connect(k)?;
                        println!("Remembered {}", hex::encode(k))
                    }
                    "browse" => {
                        let id = n.browse(k).await?;
                        println!(
                            "q{id}  {} results",
                            n.router.searches.last().unwrap().hits.len()
                        )
                    }
                    _ => {
                        n.block(k, cmd == "block").await?;
                        println!("{cmd} {}", hex::encode(k))
                    }
                }
            }
            "search" | "query" => {
                let q = args.join(" ");
                // Leave room for the final ultrapeer to reach a matching leaf.
                let id = n.router.search(&q, MAX_HOPS - 1)?;
                println!("q{id}  {q}")
            }
            "queries" => {
                for s in &n.router.searches {
                    println!(
                        "q{}  {}  {} results  {}",
                        s.number,
                        s.status,
                        s.hits.len(),
                        s.text
                    )
                }
            }
            "sleep" => {
                let v = arg()?.parse::<f64>()?;
                ensure!((0.0..=2147483.0).contains(&v), "invalid sleep duration");
                self.sleep = Some(Duration::from_secs_f64(v))
            }
            "monitor" => {
                if !args.is_empty() {
                    let mode = arg()?;
                    ensure!(
                        matches!(mode, "on" | "all" | "off" | "downloads"),
                        "expected on, downloads or off"
                    );
                    self.monitor = mode.into()
                }
                println!(
                    "monitor {}",
                    if self.monitor.is_empty() {
                        "off"
                    } else {
                        &self.monitor
                    }
                )
            }
            "clear" | "remove" | "pause" | "resume" | "results" | "info" | "magnet"
            | "download" | "downloads" => select(n, cmd, args).await?,
            _ => bail!("unknown command, type help"),
        }
        Ok(false)
    }
}
async fn select(n: &mut Node, cmd: &str, args: &[String]) -> Result<()> {
    let explicit = if cmd == "clear" {
        args.first()
            .map(String::as_str)
            .filter(|s| matches!(*s, "downloads" | "searches"))
    } else {
        None
    };
    let (mut s, rest) = selections(if explicit.is_some() { &args[1..] } else { args });
    ensure!(
        rest.is_empty() || cmd == "download" && rest.len() == 1,
        "too many arguments"
    );
    let searches = cmd == "results"
        || cmd == "clear"
            && (explicit == Some("searches")
                || explicit.is_none()
                    && (s.is_empty() || s.starts_with('q') && !s.starts_with("queued")));
    if s.is_empty() {
        ensure!(
            cmd == "results" || cmd == "downloads" || cmd == "clear" && explicit.is_none(),
            "missing selector"
        );
        s = "all".into()
    } else if cmd == "clear" && explicit.is_none() {
        ensure!(
            !s.split(',').any(|v| v == "all"),
            "specify clear searches all or clear downloads all"
        )
    }
    if searches {
        let items: Vec<_> = n
            .router
            .searches
            .iter()
            .map(|q| (q.number, q.status))
            .collect();
        let ids = selector(&s, "q", &items, &["active", "complete", "failed"])?;
        for id in ids {
            if cmd == "clear" {
                n.router.clear(id)
            } else if let Some(q) = n.router.searches.iter().find(|q| q.number == id) {
                println!("q{id}  {}  {} results", q.text, q.hits.len());
                for h in &q.hits {
                    result(h)
                }
            }
        }
    } else if matches!(cmd, "download" | "magnet") || cmd == "info" && !s.starts_with('d') {
        let hits: Vec<_> = n.router.searches.iter().flat_map(|q| &q.hits).collect();
        let items: Vec<_> = hits.iter().map(|h| (h.result_no, "")).collect();
        let ids = selector(&s, "", &items, &[])?;
        ensure!(
            rest.is_empty() || ids.len() == 1,
            "a destination requires one result"
        );
        for id in ids {
            let h = hits.iter().find(|h| h.result_no == id).unwrap();
            match cmd {
                "magnet" => println!("{}", magnet(h)),
                "info" => {
                    result(h);
                    println!(
                        "source {}\nvia {}  hops {}\n{}",
                        h.public_key,
                        h.via_peer_key,
                        h.query_hops,
                        magnet(h)
                    )
                }
                _ => {
                    let job =
                        n.queue
                            .enqueue(&n.profile, (*h).clone(), rest.first().map(Path::new))?;
                    println!("{job}  {}", h.offer.file_name)
                }
            }
        }
    } else {
        let items: Vec<_> = n
            .queue
            .store
            .jobs
            .iter()
            .filter_map(|j| Some((j.id.strip_prefix('d')?.parse().ok()?, j.status.as_str())))
            .collect();
        let ids = selector(&s, "d", &items, STATES)?;
        for id in ids {
            let id = format!("d{id}");
            if matches!(cmd, "info" | "downloads") {
                let j = n
                    .queue
                    .store
                    .jobs
                    .iter()
                    .find(|j| j.id == id)
                    .context("missing job")?;
                println!(
                    "{}  {}  {}/{}  {}",
                    j.id, j.status, j.bytes_completed, j.file_size, j.file_name
                );
                if cmd == "info" {
                    println!(
                        "destination {}\npartial {}",
                        j.dest_path.display(),
                        j.incomplete_path.display()
                    );
                    if let Some(e) = &j.error {
                        println!("error {e}")
                    }
                    for src in &j.sources {
                        println!(
                            "{}  {}  {} attempts  {}",
                            src.id,
                            src.hit.public_key,
                            src.attempts,
                            src.last_error.as_deref().unwrap_or("")
                        )
                    }
                }
            } else {
                n.queue
                    .action(&id, if cmd == "clear" { "remove" } else { cmd })
                    .await?;
                println!("{cmd} {id}")
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_paths() {
        assert_eq!(
            parse(r#"download 1 "folder with spaces\name""#).unwrap(),
            ["download", "1", r"folder with spaces\name"]
        );
        let items = [(1, "paused"), (3, "active"), (5, "paused")];
        assert_eq!(
            selector("d1-d4,paused", "d", &items, STATES).unwrap(),
            [1, 3, 5]
        );
        assert!(selector("d1,d2", "d", &items, STATES).is_err());
        assert!(selector("d1-5", "d", &items, STATES).is_err());
    }
}
