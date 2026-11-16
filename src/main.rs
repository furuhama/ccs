mod app;
mod fulltext;
mod fuzzy;
mod index;
mod markdown;
mod model;
mod parse;
mod scope;
mod transcript;

use clap::Parser;
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

/// Browse, search and resume Claude Code sessions across all projects.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Initial query
    query: Option<String>,

    /// Start in full-text mode (search the conversation text; all words must match)
    #[arg(short = 'f', long)]
    full_text: bool,

    /// Only sessions whose project (directory) name contains this text
    #[arg(short = 'p', long, value_name = "NAME")]
    project: Option<String>,

    /// Only sessions started in the current directory or below it
    #[arg(long)]
    here: bool,

    /// Print matching sessions as TSV (id, cwd, title) instead of starting the TUI
    #[arg(long)]
    print: bool,

    /// Discard the index cache and rebuild it
    #[arg(long)]
    reindex: bool,
}

fn projects_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("CLAUDE_PROJECTS_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".claude").join("projects")
}

fn main() {
    let cli = Cli::parse();
    let dir = projects_dir();
    if !dir.is_dir() {
        eprintln!("ccs: not found: {}", dir.display());
        std::process::exit(1);
    }
    let cache = index::default_cache_path();
    if cli.reindex
        && let Some(c) = &cache
    {
        let _ = std::fs::remove_file(c);
    }
    let scope = scope::Scope::new(cli.project.clone(), cli.here);
    let query = cli.query.clone().unwrap_or_default();

    if cli.print {
        let (sessions, _) = index::refresh(&dir, cache.as_deref());
        let sessions: Vec<_> = sessions.into_iter().filter(|s| scope.matches(s)).collect();
        let hits = if cli.full_text {
            fulltext::filter(&sessions, &fulltext::terms(&query))
        } else {
            fuzzy::Fuzzy::new(&sessions).filter(&query)
        };
        let mut out = std::io::stdout().lock();
        for i in hits {
            let s = &sessions[i];
            // Stop quietly on a closed pipe (`ccs --print | head`).
            if writeln!(out, "{}\t{}\t{}", s.id, s.cwd, s.display_title()).is_err() {
                break;
            }
        }
        return;
    }

    // Show what the cache has right away; the real index refresh runs in the background
    // and replaces the list when it is done.
    let cached = index::cached(&dir, cache.as_deref());
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let dir = dir.clone();
        let cache = cache.clone();
        std::thread::spawn(move || {
            let (sessions, _) = index::refresh(&dir, cache.as_deref());
            let _ = tx.send(sessions);
        });
    }

    let mode = if cli.full_text { app::Mode::FullText } else { app::Mode::Fuzzy };
    let app = app::App::new(cached, query, mode).with_scope(scope).with_refresh(rx);

    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    let result = app.run(&mut terminal);
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();

    match result {
        Ok(Some(s)) => resume(&s),
        Ok(None) => {}
        Err(e) => {
            eprintln!("ccs: {e}");
            std::process::exit(1);
        }
    }
}

fn resume(s: &model::SessionMeta) -> ! {
    if std::path::Path::new(&s.cwd).is_dir() {
        let _ = std::env::set_current_dir(&s.cwd);
    } else {
        eprintln!("ccs: directory not found ({}); resuming from current directory", s.cwd);
    }
    eprintln!("→ cd {} && claude --resume {}", s.cwd, s.id);
    let err = Command::new("claude").arg("--resume").arg(&s.id).exec();
    eprintln!("ccs: failed to run claude: {err}");
    std::process::exit(1);
}
