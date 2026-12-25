# ccs design

`ccs` is a single-binary terminal UI to browse, search and resume Claude Code sessions across all projects.

## 1. Goals

1. List sessions from every project in one place and resume any of them.
2. **Render the conversation preview as Markdown** (headings, lists, tables, syntax-highlighted code).
3. **Full-text search over the conversation only.** Tool output is excluded because it is mostly noise.
4. Stay fast as the number of sessions grows.
5. Group sessions by project.

### Non-goals

- Editing or renaming sessions. (Deleting is supported, see below.)
- Supporting agents other than Claude Code.
- Any network access (for example LLM-generated summaries). `ccs` is fully offline.
- Showing sub-agent transcripts (`<session>/subagents/*.jsonl`).
- Light terminal themes (the colors assume a dark background).
- Sort orders other than "most recently active first".
- Distribution other than `cargo install --path .`.

## 2. Behavior

**Deleting a session** (`ctrl-x`): asks `y/N` in the footer; only `y` proceeds. It removes `<id>.jsonl` and the sibling `<id>/` directory (sub-agent transcripts, tool results) permanently. The directory is removed only if it is a real directory, never through a symlink. The session leaves the list immediately; its path is remembered so that a background index refresh that scanned before the delete cannot bring it back, and the stale cache entry drops out on the next scan.

### 2.1 Command line

```
ccs [QUERY]            start the TUI, optionally with an initial query
  -f, --full-text      start in full-text mode
  -p, --project NAME   only projects whose directory name contains NAME (case-insensitive)
      --here           only sessions started in the current directory or below
      --print          no TUI: print matches as TSV (id, cwd, title)
      --reindex        discard the index cache and rebuild it
```

`-p` and `--here` combine (both must match). They also apply to sessions that arrive from a background refresh.

### 2.2 Screen

```
┌ ccs · [Fuzzy] · 44/44 sessions ───────────────────────────────────────────┐
│ > billing                                                                  │
└────────────────────────────────────────────────────────────────────────────┘
┌──────────────────────────────────┐┌ hit 1/2 ─────────────────────────────┐
│▶ 10/27 10:04  myapp          23  …││ Monthly batch input data             │
│  10/24 18:11  myapp-web       9  …││ myapp · main · 23 prompts            │
│  ...                             ││ ──────────────────────────────────── │
│                                  ││ ▶ USER  10/27 10:04  (colored band)  │
│                                  ││ Explain the monthly batch            │
│                                  ││                                      │
│                                  ││ ◀ CLAUDE  10/27 10:05                │
│                                  ││ ## Overview                          │
│                                  ││ • Runs monthly_runner on day one     │
│                                  ││ ╭─ bash                              │
│                                  ││ │ php cli run_job_monthly            │
│                                  ││ ╰─                                   │
└──────────────────────────────────┘└──────────────────────────────────────┘
 Enter resume · Tab mode · ctrl-g group · wheel/PgUp/PgDn scroll · ? help
```

- Left: the list (date, project, number of prompts, title). Right: the preview.
- Below 100 columns the two panes are stacked (list 40 %, preview 60 %).
- The title bar shows the mode, `matches/total`, and `grouped`, the active scope and `indexing…` when applicable.

### 2.3 Search modes (`Tab`)

| | Fuzzy (default) | Full-text |
|---|---|---|
| Searches | title, project, branch, first prompt | prompts and replies, plus title, project and branch |
| Matching | fuzzy (`nucleo-matcher`), best score first, ties by recency | case-insensitive substring; whitespace-separated words must **all** appear; newest first |
| Preview | starts at the end | starts at the first hit; hits highlighted |

Full-text matching works on text stored lower-cased in the index. Tool calls, tool results, thinking blocks and meta messages are never part of it.

### 2.4 Views

- **Flat** (default): newest first.
- **Grouped** (`ctrl-g`): one header per working directory, ordered by the first (best) session in each group, so without a query the most recently used project comes first. `←` folds, `→` unfolds, `Enter` on a header toggles. **While a query is active, folding is ignored and every hit is shown.**
- Selection follows the *session* (not the row) across mode changes, view changes and background refreshes.

### 2.5 Preview

- Consecutive messages of the same role are merged.
- **User prompts** are drawn verbatim as a full-width band with a dark blue background (header line included). Lines are padded with spaces because a line style only colors the cells its text occupies.
- **Claude's replies** are rendered as Markdown:
  - headings (colored by level), bold, italic, strikethrough, inline code
  - bullet and numbered lists (nested), block quotes, task list markers, horizontal rules
  - code blocks: `╭─ lang` / `│ code` / `╰─` with syntax highlighting when the language is known (a left bar only; a right border cannot be aligned reliably)
  - tables: column widths aligned with box-drawing characters, shrunk (and cell text wrapped) to fit
  - links: text followed by the URL in a dim color
  - source line breaks (soft breaks) are kept as line breaks; Claude's output uses them deliberately
- Wrapping is by display width (`unicode-width`; full-width CJK characters take two cells) and prefers word boundaries. Control characters (including `ESC`) are dropped before drawing, so a transcript can never inject terminal escape sequences.
- Not shown: tool calls and results, thinking, user texts that start with `<` (system reminders, command wrappers), `isMeta` and `isSidechain` records.
- Initial scroll position: the end of the conversation, or the first hit in full-text mode.
- Search hits are highlighted per style run, so a match that spans a style change (for example into bold text) or a wrapped line break is not highlighted, although the session still matches.

### 2.6 Keys

| Key | Action |
|---|---|
| typing, `Backspace` | edit the query |
| `↑` `↓` / `ctrl-p` `ctrl-n` | move in the list |
| `Enter` | resume; on a project header fold/unfold |
| `Tab` | Fuzzy ⇄ Full-text |
| `ctrl-g` | flat ⇄ grouped; `←` `→` fold / unfold |
| `PgUp` `PgDn` / `ctrl-u` `ctrl-d` | scroll the preview by a page / half a page |
| mouse wheel | over the preview: scroll 3 lines; over the list: move the selection |
| `ctrl-f` / `ctrl-r` | next / previous hit in the preview |
| `ctrl-/` | show/hide the preview (many terminals send `ctrl-_`; both work) |
| `?` / `F1` | help overlay (`?` only while the query is empty; any key closes it) |
| `Esc` / `ctrl-c` | quit |

Hit navigation uses `ctrl-f`/`ctrl-r` because plain letters such as `n`/`N` would collide with typing a query, and `ctrl-b` is the tmux prefix.

Mouse capture is enabled while the UI runs, which disables the terminal's own text selection (hold `Option` in iTerm2, usually `Shift` elsewhere).

### 2.7 Resuming

On `Enter` on a session:

1. Leave the alternate screen and disable mouse capture.
2. `chdir` to the session's working directory (if it no longer exists, warn and stay where we are).
3. `exec` `claude --resume <sessionId>`, replacing the `ccs` process.

## 3. Input data

### 3.1 Location

`$CLAUDE_PROJECTS_DIR` (default `~/.claude/projects`) `/<encoded-cwd>/<sessionId>.jsonl`. Only `*.jsonl` files at depth 2 are read, so `memory/` and `<session>/subagents/` are ignored.

### 3.2 Records used

One JSON object per line:

| `type` | Fields | Used for |
|---|---|---|
| `user` | `message.content` (string or block array), `timestamp`, `cwd`, `gitBranch`, `sessionId`, `isMeta`, `isSidechain` | prompts, metadata |
| `assistant` | `message.content[]` blocks of type `text` | replies |
| `ai-title` | `aiTitle` (the last one wins) | title |
| anything else (`system`, `attachment`, `api-request`, …) | — | ignored |

### 3.3 Robustness

The format is an implementation detail of Claude Code and changes between versions, so parsing is defensive: every field is optional, unknown record types and block types are ignored, and a line that fails to parse (for example one being written right now) is skipped. A file with no messages or no timestamp is not listed.

## 4. Architecture

### 4.1 Modules

```
src/
  main.rs        CLI, wiring, background refresh, resume (exec)
  model.rs       SessionMeta, Message, Role
  parse.rs       JSONL -> SessionMeta (+ search text) / Vec<Message>
  index.rs       scan, parallel parse (rayon), on-disk cache, incremental refresh
  fuzzy.rs       fuzzy filtering (nucleo-matcher)
  fulltext.rs    AND-of-words substring filtering
  scope.rs       -p / --here filtering
  markdown.rs    pulldown-cmark events -> wrapped, styled ratatui lines (+ syntect)
  transcript.rs  messages -> preview lines (bands, headers, hit highlighting)
  app.rs         state, input handling, drawing (ratatui)
```

### 4.2 Data flow

```
start
 ├─ index::cached()     read the cache; show it immediately
 ├─ thread: index::refresh()
 │     scan files -> compare (path, mtime, size) with the cache
 │     ├─ unchanged  -> reuse the cached entry
 │     └─ changed    -> parse in parallel, rewrite the cache
 │     -> send the fresh list over a channel; the UI swaps it in (selection kept)
 │
 ├─ selection changes -> (after 60 ms without input) parse that transcript
 │                       -> Markdown + wrapping for the current pane width
 └─ query changes     -> filter in place (fuzzy or full-text), rebuild rows
```

### 4.3 Index and cache

- Location: `$XDG_CACHE_HOME/ccs/index.bin`, falling back to `~/.cache/ccs/index.bin`. Format: `postcard`. `--reindex` deletes it.
- One entry per session file, keyed by `(path, mtime, size)`: the `SessionMeta` (id, cwd, project, branch, title, first prompt, prompt count, last timestamp) plus `search_text`, the lower-cased visible conversation text followed by title, project and branch.
- A cache is ignored when its format version or its source directory differs from the current one. Entries of deleted files are dropped. The cache is rewritten only when something changed.
- **The cache holds conversation text, so it is as sensitive as the session logs.** The directory is created `0700` and the file `0600`; writes go to a temporary file that is renamed into place, so readers never see a partial cache.
- Full-text search is a linear `contains` over `search_text` in memory. That is a few milliseconds at the current scale; revisit it (and move it off the UI thread) if the number of sessions grows into the thousands.

### 4.4 Markdown rendering

- `markdown.rs` converts `pulldown-cmark` events into `ratatui` lines with its own writer: it tracks block prefixes (list indentation, quote bars), wraps by display width with word-boundary preference, and emits code blocks and tables as pre-laid-out lines.
- Syntax highlighting uses `syntect` with its bundled syntaxes and the `base16-ocean.dark` theme, loaded lazily on the first code block. Languages that are not bundled (for example TypeScript) are drawn without colors.
- Search hits are highlighted after rendering, on the finished spans.

### 4.5 Crates

| Purpose | Crate |
|---|---|
| TUI | `ratatui` (re-exports `crossterm`) |
| Fuzzy matching | `nucleo-matcher` |
| JSON | `serde`, `serde_json` |
| Parallelism | `rayon` |
| Markdown | `pulldown-cmark` |
| Code highlighting | `syntect` (pure-Rust regex backend) |
| Display width | `unicode-width` |
| Command line | `clap` |
| Time | `jiff` |
| Cache format | `postcard` |

## 5. Performance

Measured on macOS with a release build, 45 sessions, 61 MB of logs:

| Operation | Time |
|---|---|
| Index without cache (`--print`, whole process) | ≈ 39 ms |
| Index with cache (`--print`, whole process) | ≈ 15–28 ms |
| Parse the largest session (15 MB) | ≈ 12 ms |
| Markdown + wrapping of that session | ≈ 36 ms |
| One `ctrl-d` frame (state update + frame preparation, 200×50) | ≈ 0.5 ms |
| Bytes written to the terminal per scrolling frame | ≈ 11 KB |

At this scale the cache saves little; it is there for much larger histories. Per-frame cost in `ccs` is well under a millisecond, so perceived scrolling speed is dominated by the terminal emulator.

Reproduce with `cargo test --release perf_ -- --ignored --nocapture` (uses your real sessions and prints timings only).

## 6. Testing

Unit tests cover the parser (fixtures built in the tests), full-text and scope filtering, wrapping, Markdown rendering, hit highlighting, the incremental cache (including permissions and foreign or corrupt caches) and the UI state machine. UI tests draw into ratatui's `TestBackend` and assert on the resulting cells (text and colors). Real sessions are never used as fixtures.

Not covered by automated tests: how the UI looks in a real terminal, and the final `exec` into `claude`.

## 7. Known limitations and ideas

- No toggle for showing tool calls in the preview (it would need a key that does not collide with typing).
- No pager export of a whole transcript.
- Search is synchronous and unindexed (see 4.3).
- Only Claude Code's own sessions are supported; sub-agent transcripts are not shown.
