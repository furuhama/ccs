mod fulltext;
mod fuzzy;
mod index;
mod markdown;
mod model;
mod parse;
mod scope;
mod transcript;

use clap::Parser;
use std::io::Write;
use std::path::PathBuf;

/// Browse, search and resume Claude Code sessions across all projects.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Query
    query: Option<String>,

    /// Search the conversation text (all words must match) instead of fuzzy matching
    #[arg(short = 'f', long)]
    full_text: bool,

    /// Only sessions whose project (directory) name contains this text
    #[arg(short = 'p', long, value_name = "NAME")]
    project: Option<String>,

    /// Only sessions started in the current directory or below it
    #[arg(long)]
    here: bool,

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
        // Stop quietly on a closed pipe (`ccs | head`).
        if writeln!(out, "{}\t{}\t{}", s.id, s.cwd, s.display_title()).is_err() {
            break;
        }
    }
}
