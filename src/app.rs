use crate::fulltext;
use crate::fuzzy::Fuzzy;
use crate::model::{Message, SessionMeta};
use crate::parse::parse_messages;
use crate::scope::Scope;
use crate::transcript;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Padding, Paragraph};
use ratatui::{DefaultTerminal, Frame};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Terminals narrower than this stack the list above the preview.
const NARROW_WIDTH: u16 = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Fuzzy,
    FullText,
}

/// Where the preview should scroll the next time its lines are (re)built.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// First search hit if there is one, otherwise the end of the conversation.
    Auto,
}

struct Rendered {
    session: usize,
    width: usize,
    terms: String,
    lines: Vec<Line<'static>>,
    hits: Vec<usize>,
}

/// One line of the list: a session, or (in the grouped view) a project header.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Row {
    Project { key: String, name: String, count: usize, collapsed: bool },
    Session(usize),
}

/// Stable identity of a row, to keep the selection across list rebuilds.
#[derive(Clone, PartialEq, Eq)]
enum RowKey {
    Project(String),
    Session(String),
}

pub struct App {
    mode: Mode,
    sessions: Vec<SessionMeta>,
    fuzzy: Fuzzy,
    query: String,
    /// Session indices matching the query, in display order.
    filtered: Vec<usize>,
    rows: Vec<Row>,
    grouped: bool,
    collapsed: HashSet<String>,
    list_state: ListState,
    show_preview: bool,
    show_help: bool,
    scope: Scope,
    refresh: Option<Receiver<Vec<SessionMeta>>>,
    /// Messages of the session shown in the preview: (session index, messages).
    messages: Option<(usize, Vec<Message>)>,
    rendered: Option<Rendered>,
    scroll: usize,
    pending: Option<Pending>,
    hit_cursor: Option<usize>,
    preview_height: usize,
    preview_width: usize,
    list_rect: Rect,
    preview_rect: Rect,
    quit: bool,
    chosen: Option<usize>,
    /// Session waiting for the y/N answer to the delete prompt.
    confirm_delete: Option<DeleteTarget>,
    /// Session files already deleted, so a background refresh that scanned earlier
    /// cannot bring them back.
    deleted: HashSet<PathBuf>,
    /// One-line message shown in place of the key hints until the next key.
    notice: Option<String>,
}

struct DeleteTarget {
    id: String,
    path: PathBuf,
    label: String,
}

/// Deletes a session: its `<id>.jsonl` and the sibling `<id>/` directory that holds its
/// sub-agent transcripts and tool results. A missing file or directory is not an error.
fn delete_session_files(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let dir = path.with_extension("");
    // Never follow a symlink: only a real directory next to the log is ours to remove.
    if dir != path
        && std::fs::symlink_metadata(&dir).map(|m| m.file_type().is_dir()).unwrap_or(false)
    {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

impl App {
    pub fn new(sessions: Vec<SessionMeta>, query: String, mode: Mode) -> Self {
        let fuzzy = Fuzzy::new(&sessions);
        let mut app = Self {
            mode,
            sessions,
            fuzzy,
            query,
            filtered: Vec::new(),
            rows: Vec::new(),
            grouped: false,
            collapsed: HashSet::new(),
            list_state: ListState::default(),
            show_preview: true,
            show_help: false,
            scope: Scope::default(),
            refresh: None,
            messages: None,
            rendered: None,
            scroll: 0,
            pending: Some(Pending::Auto),
            hit_cursor: None,
            preview_height: 20,
            preview_width: 60,
            list_rect: Rect::default(),
            preview_rect: Rect::default(),
            quit: false,
            chosen: None,
            confirm_delete: None,
            deleted: HashSet::new(),
            notice: None,
        };
        app.filtered = app.compute_filtered();
        app.rebuild_rows();
        app.select_first_session();
        app
    }

    /// Only show sessions matching `scope` (also applied to later refreshes).
    pub fn with_scope(mut self, scope: Scope) -> Self {
        let sessions = std::mem::take(&mut self.sessions);
        self.scope = scope;
        self.replace_sessions(sessions);
        self.select_first_session();
        self
    }

    /// A fresh session list will arrive on `rx` (index refresh running in the background).
    pub fn with_refresh(mut self, rx: Receiver<Vec<SessionMeta>>) -> Self {
        self.refresh = Some(rx);
        self
    }

    /// Runs the UI; returns the session to resume, if any.
    pub fn run(mut self, terminal: &mut DefaultTerminal) -> std::io::Result<Option<SessionMeta>> {
        while !self.quit {
            terminal.draw(|f| self.draw(f))?;
            if self.poll_refresh() {
                continue;
            }
            let stale = self.preview_stale();
            let wait = if stale {
                // Debounce: only parse the transcript once the user stops moving.
                Some(Duration::from_millis(60))
            } else if self.refresh.is_some() {
                Some(Duration::from_millis(50))
            } else {
                None
            };
            match wait {
                Some(t) => {
                    if event::poll(t)? {
                        self.handle(event::read()?);
                    } else if stale {
                        self.load_preview();
                    }
                }
                None => self.handle(event::read()?),
            }
        }
        Ok(self.chosen.map(|i| self.sessions.swap_remove(i)))
    }

    /// Applies a finished background refresh. Returns true if the list changed.
    fn poll_refresh(&mut self) -> bool {
        let Some(rx) = &self.refresh else { return false };
        match rx.try_recv() {
            Ok(new) => {
                self.refresh = None;
                self.replace_sessions(new);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.refresh = None;
                false
            }
        }
    }

    /// Swaps in a new session list, keeping the selection (and the open preview when
    /// that session did not change).
    fn replace_sessions(&mut self, new: Vec<SessionMeta>) {
        let new: Vec<SessionMeta> = new
            .into_iter()
            .filter(|s| self.scope.matches(s) && !self.deleted.contains(&s.path))
            .collect();
        let key = self.current_key();
        if let Some((i, msgs)) = self.messages.take() {
            let old = &self.sessions[i];
            if let Some(ni) = new.iter().position(|s| s.id == old.id && s.last_ts == old.last_ts) {
                self.messages = Some((ni, msgs));
            }
            self.rendered = None;
        }
        self.sessions = new;
        self.fuzzy = Fuzzy::new(&self.sessions);
        self.filtered = self.compute_filtered();
        self.rebuild_rows();
        self.restore_selection(key);
    }

    fn compute_filtered(&mut self) -> Vec<usize> {
        match self.mode {
            Mode::Fuzzy => self.fuzzy.filter(&self.query),
            Mode::FullText => fulltext::filter(&self.sessions, &self.active_terms()),
        }
    }

    // ---- rows / selection -------------------------------------------------

    fn rebuild_rows(&mut self) {
        if !self.grouped {
            self.rows = self.filtered.iter().map(|&i| Row::Session(i)).collect();
            return;
        }
        // Groups appear in the order of their first (best) session; with an empty query
        // that is "most recently active project first".
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for &i in &self.filtered {
            let key = group_key(&self.sessions[i]);
            groups
                .entry(key.clone())
                .or_insert_with(|| {
                    order.push(key.clone());
                    Vec::new()
                })
                .push(i);
        }
        self.rows.clear();
        for key in order {
            let members = &groups[&key];
            // Collapsing only applies to the plain list; a search shows every hit.
            let collapsed = self.query.is_empty() && self.collapsed.contains(&key);
            self.rows.push(Row::Project {
                name: self.sessions[members[0]].project.clone(),
                count: members.len(),
                collapsed,
                key,
            });
            if !collapsed {
                self.rows.extend(members.iter().map(|&i| Row::Session(i)));
            }
        }
    }

    fn current_row(&self) -> Option<&Row> {
        self.list_state.selected().and_then(|i| self.rows.get(i))
    }

    fn current_key(&self) -> Option<RowKey> {
        match self.current_row()? {
            Row::Session(i) => self.sessions.get(*i).map(|s| RowKey::Session(s.id.clone())),
            Row::Project { key, .. } => Some(RowKey::Project(key.clone())),
        }
    }

    fn select_first_session(&mut self) {
        let first = self.rows.iter().position(|r| matches!(r, Row::Session(_)));
        self.list_state.select(first.or(if self.rows.is_empty() { None } else { Some(0) }));
    }

    fn restore_selection(&mut self, key: Option<RowKey>) {
        let found = key.and_then(|k| {
            self.rows.iter().position(|r| match (r, &k) {
                (Row::Session(i), RowKey::Session(id)) => self.sessions[*i].id == *id,
                (Row::Project { key, .. }, RowKey::Project(k)) => key == k,
                _ => false,
            })
        });
        match found {
            Some(i) => self.list_state.select(Some(i)),
            None => self.select_first_session(),
        }
    }

    fn selected_session(&self) -> Option<usize> {
        match self.current_row() {
            Some(Row::Session(i)) => Some(*i),
            _ => None,
        }
    }

    /// Asks for confirmation to delete the selected session (no-op on a project header).
    fn ask_delete(&mut self) {
        let Some(i) = self.selected_session() else { return };
        let s = &self.sessions[i];
        self.confirm_delete = Some(DeleteTarget {
            id: s.id.clone(),
            path: s.path.clone(),
            label: format!("{} ({})", s.display_title().replace('\n', " "), s.project),
        });
    }

    fn delete_confirmed(&mut self) {
        let Some(t) = self.confirm_delete.take() else { return };
        match delete_session_files(&t.path) {
            Ok(()) => {
                self.deleted.insert(t.path);
                let pos = self.list_state.selected().unwrap_or(0);
                self.sessions.retain(|s| s.id != t.id);
                self.messages = None;
                self.rendered = None;
                self.fuzzy = Fuzzy::new(&self.sessions);
                self.filtered = self.compute_filtered();
                self.rebuild_rows();
                // The cursor stays at the same position, i.e. moves on to the next row.
                let last = self.rows.len().saturating_sub(1);
                self.list_state.select(if self.rows.is_empty() { None } else { Some(pos.min(last)) });
                if self.selected_session().is_none() {
                    self.select_first_session();
                }
                self.notice = Some(format!("Deleted: {}", t.label));
            }
            Err(e) => self.notice = Some(format!("Delete failed: {e}")),
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            return;
        }
        let cur = self.list_state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, self.rows.len() as isize - 1);
        self.list_state.select(Some(next as usize));
    }

    /// Project the selected row belongs to (grouped view only).
    fn current_project_key(&self) -> Option<String> {
        if !self.grouped {
            return None;
        }
        match self.current_row()? {
            Row::Project { key, .. } => Some(key.clone()),
            Row::Session(i) => Some(group_key(&self.sessions[*i])),
        }
    }

    /// Collapse (`Some(true)`), expand (`Some(false)`) or toggle (`None`) the current project.
    fn set_collapsed(&mut self, collapse: Option<bool>) {
        let Some(key) = self.current_project_key() else { return };
        let was = self.collapsed.contains(&key);
        let now = collapse.unwrap_or(!was);
        if now {
            self.collapsed.insert(key.clone());
        } else {
            self.collapsed.remove(&key);
        }
        self.rebuild_rows();
        // After collapsing, the cursor lands on the header it was inside.
        self.restore_selection(Some(RowKey::Project(key)));
    }

    fn toggle_grouped(&mut self) {
        let key = self.current_key();
        self.grouped = !self.grouped;
        self.rebuild_rows();
        self.restore_selection(key);
    }

    // ---- preview ----------------------------------------------------------

    fn preview_stale(&self) -> bool {
        self.show_preview
            && match (self.selected_session(), &self.messages) {
                (Some(s), Some((loaded, _))) => s != *loaded,
                (Some(_), None) => true,
                _ => false,
            }
    }

    fn load_preview(&mut self) {
        if let Some(i) = self.selected_session() {
            self.messages = Some((i, parse_messages(&self.sessions[i].path)));
            self.rendered = None;
            self.pending = Some(Pending::Auto);
        }
    }

    fn active_terms(&self) -> Vec<String> {
        match self.mode {
            Mode::FullText => fulltext::terms(&self.query),
            Mode::Fuzzy => Vec::new(),
        }
    }

    fn requery(&mut self) {
        self.filtered = self.compute_filtered();
        self.rebuild_rows();
        self.select_first_session();
        self.pending = Some(Pending::Auto);
    }

    fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            Mode::Fuzzy => Mode::FullText,
            Mode::FullText => Mode::Fuzzy,
        };
        self.requery();
    }

    /// Jump to the next/previous search hit in the preview.
    fn jump_hit(&mut self, forward: bool) {
        let Some(r) = &self.rendered else { return };
        if r.hits.is_empty() {
            return;
        }
        let n = r.hits.len();
        let next = match (self.hit_cursor, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(c), true) => (c + 1) % n,
            (Some(c), false) => (c + n - 1) % n,
        };
        self.hit_cursor = Some(next);
        self.scroll = r.hits[next].saturating_sub(2);
    }

    fn scroll_by(&mut self, delta: isize) {
        self.pending = None;
        self.scroll = (self.scroll as isize + delta).max(0) as usize;
    }

    // ---- input ------------------------------------------------------------

    /// Wheel over the preview scrolls it; over the list it moves the selection.
    fn handle_mouse(&mut self, m: MouseEvent) {
        let dir: isize = match m.kind {
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            _ => return,
        };
        let pos = Position::new(m.column, m.row);
        if self.show_preview && self.preview_rect.contains(pos) {
            self.scroll_by(dir * 3);
        } else if self.list_rect.contains(pos) {
            self.move_selection(dir);
        }
    }

    fn handle(&mut self, ev: Event) {
        if let Event::Mouse(m) = ev {
            if !self.show_help {
                self.handle_mouse(m);
            }
            return;
        }
        let Event::Key(KeyEvent { code, modifiers, kind, .. }) = ev else {
            return;
        };
        if kind == KeyEventKind::Release {
            return;
        }
        if self.show_help {
            // Any key closes the help; ctrl-c still quits.
            if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
                self.quit = true;
            }
            self.show_help = false;
            return;
        }
        self.notice = None;
        if self.confirm_delete.is_some() {
            // Only an explicit `y` deletes; any other key cancels. ctrl-c still quits.
            if code == KeyCode::Char('y') && modifiers.is_empty() {
                self.delete_confirmed();
            } else {
                self.confirm_delete = None;
                if code == KeyCode::Char('c') && modifiers.contains(KeyModifiers::CONTROL) {
                    self.quit = true;
                }
            }
            return;
        }
        let ctrl = modifiers.contains(KeyModifiers::CONTROL);
        let half = (self.preview_height / 2).max(1) as isize;
        match code {
            KeyCode::Esc => self.quit = true,
            KeyCode::Tab => self.toggle_mode(),
            KeyCode::F(1) => self.show_help = true,
            // `?` opens help only on an empty query, so it can still be typed in a search.
            KeyCode::Char('?') if self.query.is_empty() => self.show_help = true,
            KeyCode::Char('f') if ctrl => self.jump_hit(true),
            KeyCode::Char('r') if ctrl => self.jump_hit(false),
            KeyCode::Char('g') if ctrl => self.toggle_grouped(),
            KeyCode::Char('x') if ctrl => self.ask_delete(),
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Enter => match self.current_row() {
                Some(Row::Session(i)) => {
                    self.chosen = Some(*i);
                    self.quit = true;
                }
                Some(Row::Project { .. }) => self.set_collapsed(None),
                None => {}
            },
            KeyCode::Left => self.set_collapsed(Some(true)),
            KeyCode::Right => self.set_collapsed(Some(false)),
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Down => self.move_selection(1),
            KeyCode::Char('p') if ctrl => self.move_selection(-1),
            KeyCode::Char('n') if ctrl => self.move_selection(1),
            KeyCode::PageUp => self.scroll_by(-half * 2),
            KeyCode::PageDown => self.scroll_by(half * 2),
            KeyCode::Char('u') if ctrl => self.scroll_by(-half),
            KeyCode::Char('d') if ctrl => self.scroll_by(half),
            // ctrl-/ arrives as ctrl-_ on many terminals.
            KeyCode::Char('/' | '_') if ctrl => self.show_preview = !self.show_preview,
            KeyCode::Backspace => {
                self.query.pop();
                self.requery();
            }
            KeyCode::Char(c) if !ctrl => {
                self.query.push(c);
                self.requery();
            }
            _ => {}
        }
    }

    // ---- drawing ----------------------------------------------------------

    fn draw(&mut self, f: &mut Frame) {
        let [input_area, body, help_area] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(f.area());

        // Query box
        let mode = match self.mode {
            Mode::Fuzzy => "Fuzzy",
            Mode::FullText => "Full-text",
        };
        let mut title = format!(
            " ccs · [{mode}] · {}/{} sessions",
            self.filtered.len(),
            self.sessions.len()
        );
        if self.grouped {
            title.push_str(" · grouped");
        }
        if let Some(label) = self.scope.label() {
            title.push_str(&format!(" · {label}"));
        }
        if self.refresh.is_some() {
            title.push_str(" · indexing…");
        }
        title.push(' ');
        let input_block = Block::bordered().title(title);
        let inner = input_block.inner(input_area);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("> ", Style::default().fg(Color::Cyan)),
                Span::raw(self.query.clone()),
            ]))
            .block(input_block),
            input_area,
        );
        f.set_cursor_position(Position::new(
            inner.x + 2 + self.query.width() as u16,
            inner.y,
        ));

        // Body: side by side, or stacked on a narrow terminal.
        let (list_area, preview_area) = if !self.show_preview {
            (body, None)
        } else if f.area().width < NARROW_WIDTH {
            let [l, p] =
                Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(body);
            (l, Some(p))
        } else {
            let [l, p] = Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)])
                .areas(body);
            (l, Some(p))
        };

        self.list_rect = list_area;
        self.preview_rect = preview_area.unwrap_or_default();

        let items: Vec<ListItem> = self
            .rows
            .iter()
            .map(|r| match r {
                Row::Session(i) => session_row(&self.sessions[*i], self.grouped),
                Row::Project { name, count, collapsed, .. } => project_row(name, *count, *collapsed),
            })
            .collect();
        let list = List::new(items)
            .block(Block::bordered())
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
            .highlight_symbol("▶ ");
        f.render_stateful_widget(list, list_area, &mut self.list_state);

        if let Some(area) = preview_area {
            self.draw_preview(f, area);
        }

        let footer = if let Some(t) = &self.confirm_delete {
            Span::styled(
                format!(" Delete {} and its sub-agent logs? This cannot be undone. [y/N]", t.label),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )
        } else if let Some(n) = &self.notice {
            Span::styled(format!(" {n}"), Style::default().fg(Color::Yellow))
        } else {
            Span::styled(
                " Enter resume · Tab mode · ctrl-g group · ctrl-x delete · wheel/PgUp/PgDn scroll · ctrl-f/r hits · ? help · Esc quit",
                Style::default().fg(Color::DarkGray),
            )
        };
        f.render_widget(Paragraph::new(footer), help_area);

        if self.show_help {
            draw_help(f);
        }
    }

    fn draw_preview(&mut self, f: &mut Frame, area: Rect) {
        let block = Block::bordered().padding(Padding::horizontal(1));
        let inner = block.inner(area);
        self.preview_height = inner.height as usize;
        self.preview_width = inner.width as usize;

        let selected = self.selected_session();
        let terms = self.active_terms();
        let terms_key = terms.join("\u{1}");
        let mut title = String::new();
        let body: Vec<Line> = match (&self.messages, selected) {
            (Some((loaded, msgs)), Some(sel)) if *loaded == sel => {
                let fresh = matches!(&self.rendered, Some(r)
                    if r.session == sel && r.width == self.preview_width && r.terms == terms_key);
                if !fresh {
                    let (lines, hits) = transcript::build(
                        &self.sessions[sel],
                        msgs,
                        self.preview_width,
                        &transcript::term_chars(&terms),
                    );
                    self.rendered = Some(Rendered {
                        session: sel,
                        width: self.preview_width,
                        terms: terms_key,
                        lines,
                        hits,
                    });
                }
                let r = self.rendered.as_ref().unwrap();
                let max_scroll = r.lines.len().saturating_sub(self.preview_height);
                if self.pending.take().is_some() {
                    match r.hits.first() {
                        Some(&h) => {
                            self.scroll = h.saturating_sub(2);
                            self.hit_cursor = Some(0);
                        }
                        None => {
                            self.scroll = max_scroll;
                            self.hit_cursor = None;
                        }
                    }
                }
                self.scroll = self.scroll.min(max_scroll);
                if !r.hits.is_empty() {
                    let cur = self.hit_cursor.map_or(0, |c| c + 1);
                    title = format!(" hit {cur}/{} ", r.hits.len());
                }
                r.lines.iter().skip(self.scroll).take(self.preview_height).cloned().collect()
            }
            (_, Some(_)) => vec![Line::styled("loading…", Style::default().fg(Color::DarkGray))],
            _ => match self.current_row() {
                Some(Row::Project { name, key, count, .. }) => vec![
                    Line::styled(
                        name.clone(),
                        Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD),
                    ),
                    Line::styled(key.clone(), Style::default().fg(Color::DarkGray)),
                    Line::raw(format!("{count} sessions")),
                    Line::raw(""),
                    Line::styled(
                        "Enter: collapse/expand · ←: collapse · →: expand",
                        Style::default().fg(Color::DarkGray),
                    ),
                ],
                _ if self.refresh.is_some() => {
                    vec![Line::styled("indexing…", Style::default().fg(Color::DarkGray))]
                }
                _ => vec![Line::styled("no sessions", Style::default().fg(Color::DarkGray))],
            },
        };
        let block = block.title(title);
        f.render_widget(Paragraph::new(body).block(block), area);
    }
}

fn group_key(s: &SessionMeta) -> String {
    if s.cwd.is_empty() { s.project.clone() } else { s.cwd.clone() }
}

fn draw_help(f: &mut Frame) {
    const HELP: &[(&str, &str)] = &[
        ("Enter", "resume the session (cd + claude --resume); on a project header: fold/unfold"),
        ("type", "filter the list"),
        ("Tab", "Fuzzy (title/project/branch) <-> Full-text (conversation, all words must match)"),
        ("↑ ↓  ctrl-p/n", "move in the list"),
        ("PgUp PgDn", "scroll the preview by a page"),
        ("ctrl-u ctrl-d", "scroll the preview by half a page"),
        ("mouse wheel", "scroll the preview / move in the list"),
        ("ctrl-f ctrl-r", "next / previous search hit in the preview"),
        ("ctrl-g", "group sessions by project"),
        ("ctrl-x", "delete the selected session and its sub-agent logs (asks y/N)"),
        ("← →", "fold / unfold the project (grouped view)"),
        ("ctrl-/", "show / hide the preview"),
        ("? or F1", "this help (`?` only while the query is empty)"),
        ("Esc  ctrl-c", "quit"),
    ];
    let area = f.area();
    let w = area.width.saturating_sub(4).min(100);
    let h = (HELP.len() as u16 + 4).min(area.height);
    let rect = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(k, d)| {
            Line::from(vec![
                Span::styled(
                    format!("{k:<15}"),
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ),
                Span::raw(*d),
            ])
        })
        .collect();
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines)
            .block(
                Block::bordered()
                    .title(" ccs help — any key closes ")
                    .padding(Padding::horizontal(1)),
            )
            .wrap(ratatui::widgets::Wrap { trim: false }),
        rect,
    );
}

fn pad_to(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > width {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push_str(&" ".repeat(width - w));
    out
}

fn project_row(name: &str, count: usize, collapsed: bool) -> ListItem<'static> {
    let arrow = if collapsed { "▸" } else { "▾" };
    ListItem::new(Line::from(vec![
        Span::styled(format!("{arrow} "), Style::default().fg(Color::DarkGray)),
        Span::styled(
            name.to_string(),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  ({count})"), Style::default().fg(Color::DarkGray)),
    ]))
}

fn session_row(s: &SessionMeta, grouped: bool) -> ListItem<'static> {
    let dim = Style::default().fg(Color::DarkGray);
    let date = s
        .last_ts
        .to_zoned(jiff::tz::TimeZone::system())
        .strftime("%m/%d %H:%M")
        .to_string();
    let mut spans = Vec::new();
    if grouped {
        spans.push(Span::raw("  "));
    }
    spans.push(Span::styled(date, dim));
    spans.push(Span::raw("  "));
    if !grouped {
        spans.push(Span::styled(pad_to(&s.project, 16), Style::default().fg(Color::Cyan)));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(format!("{:>3}", s.prompt_count), dim));
    spans.push(Span::raw("  "));
    spans.push(Span::styled(
        s.display_title().to_string(),
        Style::default().add_modifier(Modifier::BOLD),
    ));
    ListItem::new(Line::from(spans))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_meta;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn fixture() -> std::path::PathBuf {
        let md = "## 全体の流れ\\n\\n- 月初に **monthly_runner** を実行\\n- `php cli run_job` を呼ぶ\\n\\n```bash\\nphp cli run_job_monthly\\n```\\n\\n| 項目 | 内容 |\\n|---|---|\\n| 入力 | usage_log |";
        let mut s = String::new();
        s.push_str(r#"{"type":"user","timestamp":"2026-10-27T01:04:00.000Z","cwd":"/w/myapp","gitBranch":"master","sessionId":"s1","message":{"content":"月次バッチについて教えて"}}"#);
        s.push('\n');
        s.push_str(&format!(r#"{{"type":"assistant","timestamp":"2026-10-27T01:05:00.000Z","sessionId":"s1","message":{{"content":[{{"type":"text","text":"{md}"}}]}}}}"#));
        s.push('\n');
        for i in 0..40 {
            s.push_str(&format!(r#"{{"type":"user","timestamp":"2026-10-27T01:06:00.000Z","sessionId":"s1","message":{{"content":"filler question {i}"}}}}"#));
            s.push('\n');
            s.push_str(&format!(r#"{{"type":"assistant","timestamp":"2026-10-27T01:07:00.000Z","sessionId":"s1","message":{{"content":[{{"type":"text","text":"filler answer {i}"}}]}}}}"#));
            s.push('\n');
        }
        s.push_str(r#"{"type":"ai-title","aiTitle":"月次バッチの入力データ","sessionId":"s1"}"#);
        s.push('\n');
        // Unique per call: tests run in parallel and must not share one file.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("ccs-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s1.jsonl");
        std::fs::write(&p, s).unwrap();
        p
    }

    fn screen(app: &mut App, w: u16, h: u16) -> (Vec<String>, usize) {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        if app.preview_stale() {
            app.load_preview();
            t.draw(|f| app.draw(f)).unwrap();
        }
        let buf = t.backend().buffer();
        let marked = buf.content().iter().filter(|c| c.bg == Color::Yellow).count();
        let rows = (0..h)
            .map(|y| {
                let mut row = String::new();
                let mut skip = 0;
                for x in 0..w {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    let sym = buf[(x, y)].symbol();
                    skip = sym.width().saturating_sub(1);
                    row.push_str(sym);
                }
                row.trim_end().to_string()
            })
            .collect();
        (rows, marked)
    }

    #[test]
    fn preview_starts_at_end_in_fuzzy_mode() {
        let p = fixture();
        let m = parse_meta(&p).unwrap();
        let mut app = App::new(vec![m], String::new(), Mode::Fuzzy);
        let (rows, marked) = screen(&mut app, 110, 24);
        assert_eq!(marked, 0, "no highlight without a search");
        println!("{}", rows.join("\n"));
        assert!(rows.iter().any(|r| r.contains("filler answer 39")));
        assert!(!rows.iter().any(|r| r.contains("全体の流れ")));
    }

    #[test]
    fn user_prompt_band_is_full_width_and_wheel_scrolls() {
        let p = fixture();
        let m = parse_meta(&p).unwrap();
        let mut app = App::new(vec![m], String::new(), Mode::Fuzzy);
        let mut t = Terminal::new(TestBackend::new(110, 24)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        app.load_preview();
        t.draw(|f| app.draw(f)).unwrap();

        // Find the row of a user prompt and check the band reaches the pane's right edge.
        let band = Color::Rgb(34, 46, 74);
        let buf = t.backend().buffer().clone();
        let right = app.preview_rect.right() - 2; // last inner column (1 border + 1 padding... inner ends before padding)
        let band_rows = (0..24u16).filter(|&y| buf[(right - 1, y)].bg == band).count();
        assert!(band_rows >= 2, "expected banded user rows reaching the right edge, got {band_rows}");

        // Wheel: over the preview scrolls it up, over the list does not.
        let before = app.scroll;
        let wheel = |app: &mut App, kind, column, row| {
            app.handle(Event::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }))
        };
        let pcol = app.preview_rect.x + 5;
        wheel(&mut app, MouseEventKind::ScrollUp, pcol, 8);
        assert_eq!(app.scroll, before - 3);
        wheel(&mut app, MouseEventKind::ScrollDown, pcol, 8);
        assert_eq!(app.scroll, before);
        wheel(&mut app, MouseEventKind::ScrollUp, 2, 8); // list: single session, selection stays
        assert_eq!(app.scroll, before);
        assert_eq!(app.list_state.selected(), Some(0));
    }

    #[test]
    fn fulltext_scrolls_to_first_hit_and_renders_markdown() {
        let p = fixture();
        let m = parse_meta(&p).unwrap();
        let mut app = App::new(vec![m], "run_job".into(), Mode::FullText);
        let (rows, marked) = screen(&mut app, 110, 30);
        println!("{}", rows.join("\n"));
        let all = rows.join("\n");
        assert!(all.contains("[Full-text]"));
        assert!(all.contains("• php cli run_job"));
        assert!(all.contains("╭─ bash"));
        assert!(all.contains("hit 1/2"));
        assert!(all.contains("│ 入力 │ usage_log │"));
        // "run_job" appears in the bullet and in the code block (7 cells each; the code line contains it as a prefix of run_job_monthly)
        assert_eq!(marked, 2 * "run_job".len(), "highlighted cells");
    }

    /// Manual perf check against the real session directory (prints timings only):
    /// `cargo test --release perf_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn perf_real_sessions() {
        let dir = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".claude/projects");
        if !dir.is_dir() {
            return;
        }
        let t0 = std::time::Instant::now();
        let sessions = crate::index::refresh(&dir, None).0;
        println!("index: {} sessions in {:?}", sessions.len(), t0.elapsed());
        let biggest = sessions
            .iter()
            .max_by_key(|s| std::fs::metadata(&s.path).map(|m| m.len()).unwrap_or(0))
            .unwrap();
        let size = std::fs::metadata(&biggest.path).unwrap().len();
        let t1 = std::time::Instant::now();
        let msgs = crate::parse::parse_messages(&biggest.path);
        let t2 = t1.elapsed();
        let (lines, _) = crate::transcript::build(biggest, &msgs, 80, &[]);
        println!(
            "largest session {} MB: parse {:?}, markdown+wrap {:?} ({} messages, {} lines)",
            size / 1_000_000,
            t2,
            t1.elapsed() - t2,
            msgs.len(),
            lines.len()
        );
    }

    // ---- M4/M5 behaviour ----------------------------------------------------

    fn meta(id: &str, cwd: &str, ts: &str, text: &str) -> SessionMeta {
        let line = format!(
            r#"{{"type":"user","timestamp":"{ts}","cwd":"{cwd}","sessionId":"{id}","message":{{"content":"{text}"}}}}"#
        );
        crate::parse::parse_meta_from(
            std::io::Cursor::new(line),
            std::path::Path::new(&format!("/nonexistent/{id}.jsonl")),
        )
        .unwrap()
    }

    /// a(alpha, newest), b(beta), c(alpha, oldest) — already newest first, like the index.
    fn three() -> Vec<SessionMeta> {
        vec![
            meta("a", "/w/alpha", "2026-03-01T00:00:00Z", "first alpha"),
            meta("b", "/w/beta", "2026-02-01T00:00:00Z", "the beta one"),
            meta("c", "/w/alpha", "2026-01-01T00:00:00Z", "second alpha"),
        ]
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn ctrl(app: &mut App, c: char) {
        app.handle(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)));
    }

    fn row_labels(app: &App) -> Vec<String> {
        app.rows
            .iter()
            .map(|r| match r {
                Row::Session(i) => app.sessions[*i].id.clone(),
                Row::Project { name, count, collapsed, .. } => {
                    format!("[{name} {count}{}]", if *collapsed { " folded" } else { "" })
                }
            })
            .collect()
    }

    fn select_label(app: &mut App, label: &str) {
        let i = row_labels(app).iter().position(|l| l == label).expect("row exists");
        app.list_state.select(Some(i));
    }

    fn selected_id(app: &App) -> Option<String> {
        app.selected_session().map(|i| app.sessions[i].id.clone())
    }

    // ---- delete ---------------------------------------------------------------

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ccs-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn on_disk(dir: &std::path::Path, id: &str, ts: &str, text: &str) -> SessionMeta {
        let path = dir.join(format!("{id}.jsonl"));
        let line = format!(
            r#"{{"type":"user","timestamp":"{ts}","cwd":"/w/p","sessionId":"{id}","message":{{"content":"{text}"}}}}"#
        );
        std::fs::write(&path, line).unwrap();
        std::fs::create_dir_all(dir.join(id).join("subagents")).unwrap();
        std::fs::write(dir.join(id).join("subagents/agent-1.jsonl"), "{}").unwrap();
        crate::parse::parse_meta(&path).unwrap()
    }

    #[test]
    fn ctrl_x_deletes_session_and_subagent_logs_after_confirmation() {
        let dir = temp_dir("delete");
        let sessions = vec![
            on_disk(&dir, "a", "2026-03-01T00:00:00Z", "first"),
            on_disk(&dir, "b", "2026-02-01T00:00:00Z", "second"),
        ];
        let mut app = App::new(sessions, String::new(), Mode::Fuzzy);

        // Anything but `y` cancels.
        ctrl(&mut app, 'x');
        assert!(app.confirm_delete.is_some());
        press(&mut app, KeyCode::Char('n'));
        assert!(app.confirm_delete.is_none());
        assert!(dir.join("a.jsonl").exists() && dir.join("a/subagents").exists());
        assert_eq!(app.query, "", "the answer key must not leak into the query");

        // `y` deletes the log and the sub-agent directory, and only for that session.
        ctrl(&mut app, 'x');
        press(&mut app, KeyCode::Char('y'));
        assert!(!dir.join("a.jsonl").exists() && !dir.join("a").exists());
        assert!(dir.join("b.jsonl").exists() && dir.join("b/subagents").exists());
        assert_eq!(row_labels(&app), vec!["b"]);
        assert_eq!(selected_id(&app).as_deref(), Some("b"));

        // A background refresh that scanned before the delete must not resurrect it.
        let stale = vec![
            on_disk(&dir, "a", "2026-03-01T00:00:00Z", "first"),
            crate::parse::parse_meta(&dir.join("b.jsonl")).unwrap(),
        ];
        std::fs::remove_file(dir.join("a.jsonl")).unwrap();
        app.replace_sessions(stale);
        assert_eq!(row_labels(&app), vec!["b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ctrl_x_on_a_project_header_does_nothing() {
        let mut app = App::new(three(), String::new(), Mode::Fuzzy);
        ctrl(&mut app, 'g');
        select_label(&mut app, "[alpha 2]");
        ctrl(&mut app, 'x');
        assert!(app.confirm_delete.is_none());
    }

    #[test]
    fn delete_reports_failure_and_keeps_the_session() {
        // The fixture paths do not exist: deleting is a no-op success, so use a path
        // whose parent is a file to force an error.
        let dir = temp_dir("delete-fail");
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        let mut m = meta("a", "/w/alpha", "2026-03-01T00:00:00Z", "x");
        m.path = blocker.join("a.jsonl");
        let mut app = App::new(vec![m], String::new(), Mode::Fuzzy);
        ctrl(&mut app, 'x');
        press(&mut app, KeyCode::Char('y'));
        assert!(app.notice.as_deref().unwrap_or("").starts_with("Delete failed"));
        assert_eq!(row_labels(&app), vec!["a"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grouped_view_folds_and_unfolds() {
        let mut app = App::new(three(), String::new(), Mode::Fuzzy);
        assert_eq!(row_labels(&app), ["a", "b", "c"]);
        press(&mut app, KeyCode::Down); // select b
        ctrl(&mut app, 'g');
        // groups ordered by their newest session; the selection follows the session
        assert_eq!(row_labels(&app), ["[alpha 2]", "a", "c", "[beta 1]", "b"]);
        assert_eq!(selected_id(&app).as_deref(), Some("b"));

        // Left folds the project the cursor is in and lands on its header
        press(&mut app, KeyCode::Left);
        assert_eq!(row_labels(&app), ["[alpha 2]", "a", "c", "[beta 1 folded]"]);
        assert_eq!(selected_id(&app), None);
        press(&mut app, KeyCode::Right);
        assert_eq!(row_labels(&app), ["[alpha 2]", "a", "c", "[beta 1]", "b"]);

        // Enter on a header toggles it; Enter on a session resumes it
        select_label(&mut app, "[alpha 2]");
        press(&mut app, KeyCode::Enter);
        assert_eq!(row_labels(&app), ["[alpha 2 folded]", "[beta 1]", "b"]);
        press(&mut app, KeyCode::Enter);
        assert_eq!(row_labels(&app), ["[alpha 2]", "a", "c", "[beta 1]", "b"]);
        select_label(&mut app, "c");
        press(&mut app, KeyCode::Enter);
        assert!(app.quit);
        assert_eq!(app.sessions[app.chosen.unwrap()].id, "c");
    }

    #[test]
    fn search_shows_every_hit_even_in_folded_projects() {
        let mut app = App::new(three(), String::new(), Mode::Fuzzy);
        ctrl(&mut app, 'g');
        press(&mut app, KeyCode::Left); // fold alpha (cursor starts on session a)
        assert_eq!(row_labels(&app), ["[alpha 2 folded]", "[beta 1]", "b"]);
        for ch in "alpha".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        assert_eq!(row_labels(&app), ["[alpha 2]", "a", "c"]);
        assert_eq!(selected_id(&app).as_deref(), Some("a"), "first session, not the header");
    }

    #[test]
    fn replacing_sessions_keeps_the_selection() {
        let mut app = App::new(three(), String::new(), Mode::Fuzzy);
        press(&mut app, KeyCode::Down);
        assert_eq!(selected_id(&app).as_deref(), Some("b"));

        let mut newer = three();
        newer.insert(0, meta("d", "/w/gamma", "2026-04-01T00:00:00Z", "brand new"));
        app.replace_sessions(newer);
        assert_eq!(row_labels(&app), ["d", "a", "b", "c"]);
        assert_eq!(selected_id(&app).as_deref(), Some("b"), "same session, new position");

        let mut without_b = three();
        without_b.remove(1);
        app.replace_sessions(without_b);
        assert_eq!(selected_id(&app).as_deref(), Some("a"), "falls back to the first session");
    }

    #[test]
    fn background_refresh_replaces_the_list() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new(Vec::new(), String::new(), Mode::Fuzzy).with_refresh(rx);
        assert!(app.rows.is_empty());
        assert!(!app.poll_refresh(), "nothing yet");
        assert!(app.refresh.is_some());
        tx.send(three()).unwrap();
        assert!(app.poll_refresh());
        assert!(app.refresh.is_none());
        assert_eq!(row_labels(&app), ["a", "b", "c"]);
        assert_eq!(selected_id(&app).as_deref(), Some("a"));
    }

    #[test]
    fn scope_limits_sessions_including_refreshes() {
        let sc = Scope::new(Some("alpha".into()), false);
        let mut app = App::new(three(), String::new(), Mode::Fuzzy).with_scope(sc);
        assert_eq!(row_labels(&app), ["a", "c"]);
        app.replace_sessions(three());
        assert_eq!(row_labels(&app), ["a", "c"]);
    }

    #[test]
    fn narrow_terminals_stack_list_and_preview() {
        let mut app = App::new(three(), String::new(), Mode::Fuzzy);
        let mut t = Terminal::new(TestBackend::new(80, 30)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        assert!(app.preview_rect.y >= app.list_rect.bottom(), "preview below the list");
        assert_eq!(app.preview_rect.width, app.list_rect.width);

        let mut t = Terminal::new(TestBackend::new(140, 30)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        assert!(app.preview_rect.x >= app.list_rect.right(), "preview beside the list");
    }

    #[test]
    fn help_overlay() {
        let mut app = App::new(three(), String::new(), Mode::Fuzzy);
        let mut t = Terminal::new(TestBackend::new(120, 30)).unwrap();
        press(&mut app, KeyCode::Char('?'));
        assert!(app.show_help);
        assert!(app.query.is_empty(), "`?` is not typed into the query");
        t.draw(|f| app.draw(f)).unwrap();
        let text: String = t.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(text.contains("ccs help"));
        assert!(text.contains("group sessions by project"));

        press(&mut app, KeyCode::Char('x')); // any key just closes it
        assert!(!app.show_help);
        assert!(app.query.is_empty());

        // with a query already typed, `?` is a normal character
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Char('?'));
        assert!(!app.show_help);
        assert_eq!(app.query, "a?");
        press(&mut app, KeyCode::F(1));
        assert!(app.show_help);
    }

    /// Cost of one ctrl-d frame on the largest real session, and how many bytes a
    /// terminal has to receive for it: `cargo test --release perf_scroll -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn perf_scroll_frame() {
        use ratatui::backend::CrosstermBackend;
        use ratatui::{TerminalOptions, Viewport};
        use std::{cell::Cell, io::Write, rc::Rc};
        struct Counter(Rc<Cell<usize>>);
        impl Write for Counter {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.set(self.0.get() + b.len());
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let count = Rc::new(Cell::new(0usize));
        let dir = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".claude/projects");
        let sessions = crate::index::refresh(&dir, None).0;
        let big = sessions
            .iter()
            .enumerate()
            .max_by_key(|(_, s)| std::fs::metadata(&s.path).map(|m| m.len()).unwrap_or(0))
            .map(|(i, _)| i)
            .unwrap();
        let mut app = App::new(sessions, String::new(), Mode::Fuzzy);
        app.list_state.select(Some(big));
        let area = Rect::new(0, 0, 200, 50);
        let mut t = Terminal::with_options(
            CrosstermBackend::new(Counter(count.clone())),
            TerminalOptions { viewport: Viewport::Fixed(area) },
        )
        .unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        app.load_preview();
        t.draw(|f| app.draw(f)).unwrap();
        t.draw(|f| app.draw(f)).unwrap(); // settle (no more changes expected)
        app.scroll = app.scroll.saturating_sub(500);

        let mut times = Vec::new();
        let mut bytes = Vec::new();
        for i in 0..20 {
            count.set(0);
            let t0 = std::time::Instant::now();
            // alternate down/up so every frame really scrolls
            let key = if i % 2 == 0 { 'd' } else { 'u' };
            app.handle(Event::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL)));
            t.draw(|f| app.draw(f)).unwrap();
            times.push(t0.elapsed());
            bytes.push(count.get());
        }
        times.sort();
        println!(
            "ctrl-d/u frame (200x50): median {:?}, max {:?}; bytes sent to terminal per frame: median {}",
            times[times.len() / 2],
            times[times.len() - 1],
            { bytes.sort(); bytes[bytes.len() / 2] }
        );
    }
}
