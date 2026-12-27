use crate::commands::COMMANDS;
use anyhow::Result;
use crossterm::{
    cursor,
    event::{self, Event, KeyCode as K, KeyEventKind, KeyModifiers},
    execute,
    terminal::{self, Clear, ClearType},
};
use hypertella::{
    config::{Document, read_json},
    downloads::{STATES, Store},
    node::Node,
};
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    path::Path,
    time::{Duration, Instant},
};
struct Raw(bool);
impl Raw {
    fn start(panel: bool) -> Result<Self> {
        terminal::enable_raw_mode()?;
        let guard = Self(panel);
        if panel {
            execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?
        }
        Ok(guard)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        if self.0 {
            let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        }
        let _ = terminal::disable_raw_mode();
    }
}
fn complete(line: &mut String, n: &Node) -> Vec<String> {
    let (cmd, part) = line.rsplit_once([' ', ',']).unwrap_or(("", line));
    let mut options = vec![];
    match cmd.split_whitespace().next().unwrap_or("") {
        "" => options.extend(COMMANDS.split_whitespace().map(String::from)),
        "browse" | "block" => options.extend(n.router.peers.keys().map(|id| format!("p{id}"))),
        "unblock" => options.extend(n.profile.cfg().blocked_keys.clone()),
        "monitor" => options.extend(["on".into(), "off".into(), "downloads".into()]),
        c => {
            if matches!(c, "info" | "download" | "magnet") {
                options.extend(
                    n.router
                        .searches
                        .iter()
                        .flat_map(|s| &s.hits)
                        .map(|h| h.result_no.to_string()),
                )
            }
            if matches!(c, "clear" | "results") {
                options.extend(n.router.searches.iter().map(|s| format!("q{}", s.number)))
            }
            if matches!(
                c,
                "clear" | "downloads" | "pause" | "resume" | "info" | "remove"
            ) {
                options.extend(n.queue.store.jobs.iter().map(|j| j.id.clone()));
                if c != "info" {
                    options.extend(STATES.iter().map(|s| s.to_string()))
                }
            }
        }
    }
    options.retain(|s| s.starts_with(part));
    if options.len() == 1 {
        line.push_str(&options[0][part.len()..]);
        line.push(' ');
        options.clear();
    }
    options
}
#[derive(Default)]
pub struct Prompt {
    line: String,
    history: Vec<String>,
    offset: usize,
    raw: Option<Raw>,
    progress: Option<String>,
}
impl Prompt {
    fn draw(&self) -> Result<()> {
        let cols = terminal::size()?.0.saturating_sub(6) as usize;
        let progress = self
            .progress
            .as_deref()
            .filter(|s| s.len() + self.line.len() + 4 < cols);
        let start = self.line.chars().count().saturating_sub(cols);
        execute!(
            io::stdout(),
            cursor::MoveToColumn(0),
            Clear(ClearType::CurrentLine)
        )?;
        if let Some(progress) = progress {
            print!("[{progress}] ")
        }
        print!("hy> {}", self.line.chars().skip(start).collect::<String>());
        io::stdout().flush()?;
        Ok(())
    }
    pub fn message(&self, s: &str) -> Result<()> {
        if self.raw.is_some() {
            execute!(
                io::stdout(),
                cursor::MoveToColumn(0),
                Clear(ClearType::CurrentLine)
            )?;
            print!("{s}\r\n");
            self.draw()?
        } else {
            println!("{s}")
        }
        Ok(())
    }
    pub fn poll(&mut self, n: &Node) -> Result<Option<String>> {
        let progress = n.scan_progress();
        if self.raw.is_none() || self.progress != progress {
            self.progress = progress;
            if self.raw.is_none() {
                self.raw = Some(Raw::start(false)?)
            }
            self.draw()?
        }
        while event::poll(Duration::ZERO)? {
            let Event::Key(k) = event::read()? else {
                continue;
            };
            if k.kind == KeyEventKind::Release {
                continue;
            }
            match k.code {
                K::Char('c' | 'd') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.raw = None;
                    println!();
                    return Ok(Some("quit".into()));
                }
                K::Enter => {
                    self.raw = None;
                    println!();
                    self.offset = 0;
                    let line = std::mem::take(&mut self.line);
                    if !line.is_empty() {
                        if self.history.len() == 200 {
                            self.history.remove(0);
                        }
                        self.history.push(line.clone())
                    }
                    return Ok(Some(line));
                }
                K::Backspace => {
                    self.line.pop();
                }
                K::Up | K::Down => {
                    self.offset = if k.code == K::Up {
                        (self.offset + 1).min(self.history.len())
                    } else {
                        self.offset.saturating_sub(1)
                    };
                    self.line = self
                        .history
                        .get(self.history.len() - self.offset)
                        .cloned()
                        .unwrap_or_default();
                }
                K::Tab => {
                    let options = complete(&mut self.line, n);
                    if !options.is_empty() {
                        self.message(&options.join("  "))?
                    }
                }
                K::Char(c) if !c.is_control() => self.line.push(c),
                _ => continue,
            }
            self.draw()?;
        }
        Ok(None)
    }
}
pub fn panel(config: &Path) -> Result<()> {
    let doc: Document = read_json(config)?;
    let path = config
        .parent()
        .unwrap_or(Path::new("."))
        .join(doc.config.data_dir)
        .join("hypertella-downloads.json");
    let interactive = io::stdout().is_terminal() && io::stdin().is_terminal();
    let _guard = if interactive {
        Some(Raw::start(true)?)
    } else {
        None
    };
    let mut offset = 0usize;
    let mut previous = HashMap::<String, (u64, Instant, u64)>::new();
    loop {
        let store = Store::load(&path)?;
        let (width, height) = if interactive {
            terminal::size()?
        } else {
            (160, u16::MAX)
        };
        let page = height.saturating_sub(3).max(1) as usize;
        offset = offset.min(store.jobs.len().saturating_sub(page));
        if interactive {
            execute!(io::stdout(), cursor::MoveTo(0, 0), Clear(ClearType::All))?
        }
        print!(
            "Hypertella   {} downloads   [q] quit\r\n\r\n",
            store.jobs.len()
        );
        for j in store.jobs.iter().skip(offset).take(page) {
            let pos = j.bytes_completed;
            let size = u64::from(j.file_size);
            let entry = previous
                .entry(j.id.clone())
                .or_insert((pos, Instant::now(), 0));
            if entry.1.elapsed() >= Duration::from_millis(750) {
                *entry = (
                    pos,
                    Instant::now(),
                    (pos.saturating_sub(entry.0) as f64 / entry.1.elapsed().as_secs_f64()) as u64,
                )
            }
            let speed = entry.2;
            let eta = if speed > 0 {
                format!("{}s", size.saturating_sub(pos) / speed)
            } else {
                "--".into()
            };
            let pct = pos.saturating_mul(100) / size.max(1);
            let details = if width >= 90 {
                format!("{pos}/{size}  {} KiB/s  ETA {eta}  ", speed / 1024)
            } else {
                String::new()
            };
            let line = format!(
                "{:<5} {:<19} {pct:3}%  {details}{}",
                j.id, j.status, j.file_name
            );
            print!(
                "{}\r\n",
                line.chars()
                    .filter(|c| !c.is_control())
                    .take(width.saturating_sub(1) as usize)
                    .collect::<String>()
            );
        }
        io::stdout().flush()?;
        if !interactive {
            return Ok(());
        }
        if event::poll(Duration::from_secs(1))?
            && let Event::Key(k) = event::read()?
            && k.kind != KeyEventKind::Release
        {
            offset = match k.code {
                K::Char('q') | K::Esc => return Ok(()),
                K::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
                K::Up | K::Char('k') => offset.saturating_sub(1),
                K::Down | K::Char('j') => offset + 1,
                K::PageUp => offset.saturating_sub(page),
                K::PageDown => offset + page,
                K::Home => 0,
                K::End => store.jobs.len(),
                _ => offset,
            }
        }
    }
}
