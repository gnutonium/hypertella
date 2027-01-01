use crate::links::Link;
use anyhow::{Context, Result, bail, ensure};
use hypertella::{
    Client, Event,
    downloads::{Hit, STATES},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::{path::PathBuf, time::Duration};

const HELP: &str =
    "Search    search <text or URN>   open <link>   queries   results [q1]   browse <p1 or key>
Files     info <1 or d1>   link <1>   magnet <1>   sources <1>   download <1> [path]
Copies    download-copy <1>   downloads [status]
Queue     pause <d1>   resume <d1>   remove <d1>   clear complete
Network   status   peers   connect <key>   block <key>   blocked   unblock <key>
Library   shares   publish <shared filename>   rescan
Session   monitor [on|downloads|off]   sleep <seconds>   save   quit

Use commas or ranges to select several items, e.g. download 1,3-5.
Use clear q1 to close one search, or clear to close all searches.
Removing a download deletes its partial file.";
#[derive(Default)]
pub struct Shell {
    monitor: String,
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
    let xt = format!("xt={}&", encode(&hypertella::wire::urn(h.offer.sha256)));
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
    pub fn report(&self, ignored: &[String], event: Event) {
        let enabled = match self.monitor.as_str() {
            "on" | "all" => true,
            "downloads" => matches!(event, Event::Download { .. }),
            _ => false,
        };
        if crate::monitor_visible(&event, ignored, enabled) {
            println!("{event}");
        }
    }

    pub async fn execute(&mut self, n: &Client, line: &str) -> Result<bool> {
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
                let status = n.status().await?;
                println!(
                    "key {}\nrole {}  ultrapeers {}  leaves {}  shares {}  downloads {}",
                    hex::encode(status.public_key),
                    role(status.ultra),
                    status.ultrapeers,
                    status.leaves,
                    status.shares,
                    status.downloads
                );
                let stats = status.stats;
                println!(
                    "route occupancy {}%  queries sent {}  filtered {}  dropped {}  duplicates {}",
                    status.route_occupancy,
                    stats.sent,
                    stats.filtered,
                    stats.dropped,
                    stats.duplicates
                );
                if let Some(progress) = status.scan_progress {
                    println!("{progress}")
                }
            }
            "peers" => {
                let peers = n.peers().await?;
                for p in &peers {
                    println!(
                        "p{}  {}  {}  {}",
                        p.id,
                        if p.outbound { "out" } else { "in " },
                        role(p.ultra),
                        hex::encode(p.key)
                    )
                }
                if peers.is_empty() {
                    println!("No peers connected")
                }
            }
            "blocked" => {
                for k in n.blocked().await? {
                    println!("{}", hex::encode(k))
                }
            }
            "shares" => {
                if let Some(progress) = n.status().await?.scan_progress {
                    println!("{progress} • showing indexed files")
                }
                for s in &n.shares().await?.files {
                    println!(
                        "{}  {} bytes  {}",
                        hypertella::wire::urn(s.offer.sha256),
                        s.offer.file_size,
                        s.offer.file_name
                    )
                }
            }
            "publish" => {
                let name = arg()?;
                while n.status().await?.scan_progress.is_some() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                n.shares().await?.published(name)?;
                println!("{}", Link::Latest(n.public_key(), name.to_owned()));
            }
            "rescan" => {
                n.rescan().await?;
                println!("Scanning in the background. Use status to check progress.")
            }
            "save" => {
                n.save().await?;
                println!("Saved")
            }
            "connect" | "block" | "unblock" | "browse" => {
                let k = n.resolve(arg()?).await?;
                match cmd {
                    "connect" => {
                        n.connect(k).await?;
                        println!("Connection requested for {}", hex::encode(k))
                    }
                    "browse" => {
                        let id = n.browse(k).await?;
                        println!("q{id}  {} results", n.grouped_results(id).await?.len())
                    }
                    _ => {
                        if cmd == "block" {
                            n.block(k).await?
                        } else {
                            n.unblock(k).await?
                        }
                        println!("{cmd} {}", hex::encode(k))
                    }
                }
            }
            "search" | "query" | "open" => {
                let link = if cmd == "open" {
                    Link::uri(arg()?)?
                } else {
                    Link::input(&args.join(" "))?
                };
                match link {
                    Link::Search(q) => {
                        let id = if cmd == "open"
                            || args.first().is_some_and(|text| Link::is_link(text))
                        {
                            n.search_link(&q).await?
                        } else {
                            n.search(&q).await?
                        };
                        println!("q{id}  {q}")
                    }
                    Link::Peer(key) => {
                        let id = n.browse_link(key).await?;
                        println!("q{id}  Requesting file list")
                    }
                    Link::Latest(key, name) => {
                        println!("Checking {name}…");
                        println!("{}", n.check_latest(key, name).await?);
                    }
                    Link::File(hash) => println!("Queued {}", n.download_by_hash(hash).await?),
                }
            }
            "queries" => {
                for s in n.searches().await? {
                    println!(
                        "q{}  {}  {} results  {}",
                        s.number, s.status, s.results, s.text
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
            "clear" | "remove" | "pause" | "resume" | "results" | "info" | "magnet" | "link"
            | "download" | "download-copy" | "sources" | "downloads" => {
                select(n, cmd, args).await?
            }
            _ => bail!("unknown command, type help"),
        }
        Ok(false)
    }
}
async fn select(n: &Client, cmd: &str, args: &[String]) -> Result<()> {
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
        let queries = n.searches().await?;
        let items: Vec<_> = queries.iter().map(|q| (q.number, q.status)).collect();
        let ids = selector(&s, "q", &items, &["active", "complete", "failed"])?;
        for id in ids {
            if cmd == "clear" {
                n.clear_search(id).await?
            } else if let Some(q) = queries.iter().find(|q| q.number == id) {
                let hits = n.grouped_results(id).await?;
                println!("q{id}  {}  {} results", q.text, hits.len());
                for group in hits {
                    let h = &group.offers[0];
                    println!(
                        "  {}  {} bytes  {}  (sources {}, offers {})",
                        h.result_no,
                        h.offer.file_size,
                        h.offer.file_name,
                        group.sources,
                        group.offers.len()
                    );
                }
            }
        }
    } else if matches!(
        cmd,
        "download" | "magnet" | "link" | "download-copy" | "sources"
    ) || cmd == "info" && !s.starts_with('d')
    {
        let items: Vec<_> = n
            .result_numbers()
            .await?
            .into_iter()
            .map(|id| (id, ""))
            .collect();
        let ids = selector(&s, "", &items, &[])?;
        ensure!(
            rest.is_empty() || ids.len() == 1,
            "a destination requires one result"
        );
        for id in ids {
            let h = &n.result(id).await?;
            match cmd {
                "sources" => {
                    for offer in n.sources(id).await? {
                        println!(
                            "  {}  {}  {}",
                            offer.result_no, offer.offer.file_name, offer.public_key
                        );
                    }
                }
                "download-copy" => {
                    let job = n.download_copy(id).await?;
                    println!("{job}  {}", h.offer.file_name)
                }
                "magnet" => println!("{}", magnet(h)),
                "link" => println!("{}", Link::File(h.offer.sha256)),
                "info" => {
                    result(h);
                    println!(
                        "source {}\nvia {}  hops {}\n{}\n{}",
                        h.public_key,
                        h.via_peer_key,
                        h.query_hops,
                        hypertella::wire::urn(h.offer.sha256),
                        magnet(h)
                    )
                }
                _ => {
                    let job = n.download(id, rest.first().map(PathBuf::from)).await?;
                    println!("{job}  {}", h.offer.file_name)
                }
            }
        }
    } else {
        let (jobs, pending) = n.download_overview().await?;
        let items: Vec<_> = jobs
            .iter()
            .filter_map(|j| Some((j.id.strip_prefix('d')?.parse().ok()?, j.status.as_str())))
            .chain(
                pending
                    .iter()
                    .filter_map(|p| Some((p.id.strip_prefix('d')?.parse().ok()?, p.status()))),
            )
            .collect();
        let ids = selector(&s, "d", &items, STATES)?;
        for id in ids {
            let id = format!("d{id}");
            if matches!(cmd, "info" | "downloads") {
                if let Some(p) = pending.iter().find(|p| p.id == id) {
                    println!("{}  {}  {}", p.id, p.status(), Link::File(p.sha256));
                    continue;
                }
                let j = jobs.iter().find(|j| j.id == id).context("missing job")?;
                println!(
                    "{}  {}  {}/{}  {}",
                    j.id, j.status, j.bytes_completed, j.file_size, j.file_name
                );
                if cmd == "info" {
                    let j = n.job(&id).await?;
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
                match cmd {
                    "pause" => n.pause(&id).await?,
                    "resume" => n.resume(&id).await?,
                    "clear" | "remove" => n.remove(&id).await?,
                    _ => bail!("invalid download action"),
                }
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
