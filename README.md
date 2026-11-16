# ccs — Claude Code Sessions

A terminal UI to **browse, search and resume [Claude Code](https://claude.com/claude-code) sessions across all projects**.

Claude Code stores every session under `~/.claude/projects/`, but `claude --resume` only lists the sessions of the current directory. `ccs` reads all of them, lets you search by title or by conversation text, previews the conversation as rendered Markdown, and resumes the one you pick in the directory it was started in.

Everything runs locally and offline.

## Features

- One list for every project, newest first, or grouped by project (foldable)
- **Fuzzy** search over titles, project names, branches and first prompts
- **Full-text** search over the conversation itself (your prompts and Claude's replies; tool output and thinking are excluded)
- Preview with Markdown rendering: headings, lists, tables, syntax-highlighted code blocks, links
- User prompts are shown as a full-width colored band, so they are easy to tell from replies
- Search hits are highlighted in the preview, with jump to next/previous hit
- Fast: sessions are indexed in parallel and cached on disk; a background refresh keeps the list current
- Mouse wheel scrolling, narrow-terminal layout, built-in help (`?`)

## Install

```sh
cargo install --path .
```

Requires a recent stable Rust toolchain (the crate uses edition 2024 and let-chains) and the `claude` CLI on your `PATH` (used when you resume a session).

## Usage

```sh
ccs                   # browse all sessions
ccs -f "billing job"  # start in full-text mode with a query
ccs -p myapp          # only projects whose directory name contains "myapp"
ccs --here            # only sessions started in the current directory or below
ccs --print [-f] foo  # no TUI: print matches as TSV (id, cwd, title)
ccs --reindex         # discard the index cache and rebuild it
```

### Keys

| Key | Action |
|---|---|
| type | Filter the list |
| `Tab` | Switch between Fuzzy and Full-text |
| `↑` `↓` / `ctrl-p` `ctrl-n` | Move in the list |
| `Enter` | Resume the session (`cd` to its directory, then `claude --resume <id>`); on a project header: fold/unfold |
| `PgUp` `PgDn` / `ctrl-u` `ctrl-d` / mouse wheel | Scroll the preview (wheel over the list moves the selection) |
| `ctrl-f` / `ctrl-r` | Next / previous search hit in the preview |
| `ctrl-g` | Group by project (`←` fold, `→` unfold) |
| `ctrl-/` | Show/hide the preview |
| `?` (empty query) / `F1` | Help |
| `Esc` / `ctrl-c` | Quit |

### Search modes

| | Fuzzy (default) | Full-text |
|---|---|---|
| Searches | title, project name, branch, first prompt | prompts and replies, plus title, project name and branch |
| Matching | fuzzy (`bch` finds "batch") | substring; whitespace-separated words must **all** appear; case-insensitive |
| Order | best match first | newest first |
| Preview | starts at the end of the conversation | starts at the first hit, hits highlighted |

## Notes

- **The index cache contains conversation text.** It is stored at `$XDG_CACHE_HOME/ccs/index.bin` (default `~/.cache/ccs/index.bin`) with mode `0600` in a `0700` directory. Treat it like the session logs themselves. `ccs --reindex` rebuilds it.
- While the mouse is captured, the terminal's own text selection is disabled. In iTerm2 hold `Option` while dragging; most other terminals use `Shift`.
- Set `CLAUDE_PROJECTS_DIR` to read sessions from somewhere other than `~/.claude/projects`.
- Claude Code deletes old sessions (30 days by default). To keep more history, set `cleanupPeriodDays` in `~/.claude/settings.json`.
- The JSONL format is not a public interface. `ccs` ignores unknown fields and skips lines it cannot parse, but a future Claude Code version may still change what is shown.
- Sub-agent transcripts (`<session>/subagents/`) are not shown.

## Development

```sh
cargo test                                            # unit and UI tests
cargo test --release perf_ -- --ignored --nocapture   # timings against your real sessions
```

See [docs/design.md](docs/design.md) for the design.

## Shell prototype

`ccs` (the executable script at the repository root) is the original `fzf` + `jq` + `ripgrep` prototype that the Rust version replaces. It is kept for comparison.

```sh
ln -s "$PWD/ccs" ~/.local/bin/ccs-sh   # needs fzf, jq and rg
ccs-sh [query]                         # list, or full-text search then list
```

`Enter` resumes, `ctrl-o` opens the transcript in `less`, `ctrl-/` toggles the preview. `CCS_SHOW_TOOLS=1` also shows tool calls in the preview. Unlike the Rust version, its full-text search also matches tool output.
