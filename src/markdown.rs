//! Markdown -> wrapped, styled ratatui lines (dark theme).
//!
//! Soft line breaks are kept as line breaks: Claude's output uses them deliberately.
//! Wrapping is by display width (CJK = 2 cells) and prefers word boundaries.

use crate::transcript::wrap;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::sync::OnceLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::{Theme, ThemeSet};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn render(src: &str, width: usize) -> Vec<Line<'static>> {
    let mut w = Writer::new(width.max(10));
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for ev in Parser::new_ext(src, opts) {
        w.event(ev);
    }
    w.finish()
}

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn syntaxes() -> &'static SyntaxSet {
    static SS: OnceLock<SyntaxSet> = OnceLock::new();
    SS.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn theme() -> &'static Theme {
    static TH: OnceLock<Theme> = OnceLock::new();
    TH.get_or_init(|| {
        let mut ts = ThemeSet::load_defaults();
        ts.themes
            .remove("base16-ocean.dark")
            .or_else(|| ts.themes.into_values().next())
            .expect("syntect ships default themes")
    })
}

struct Entry {
    cont: String,
    style: Style,
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<String>>,
    header_rows: usize,
    row: Vec<String>,
    cell: String,
}

enum Tok<'a> {
    Newline,
    Space,
    Word(&'a str),
}

fn tokens(s: &str) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut word_start: Option<usize> = None;
    for (i, ch) in s.char_indices() {
        let is_nl = ch == '\n';
        let is_ws = ch.is_whitespace();
        let wide = ch.width().unwrap_or(0) >= 2;
        if is_nl || is_ws || wide || ch.is_control() {
            if let Some(st) = word_start.take() {
                out.push(Tok::Word(&s[st..i]));
            }
            if is_nl {
                out.push(Tok::Newline);
            } else if is_ws {
                if !matches!(out.last(), Some(Tok::Space)) {
                    out.push(Tok::Space);
                }
            } else if wide {
                out.push(Tok::Word(&s[i..i + ch.len_utf8()]));
            }
            // other control characters are dropped
        } else if word_start.is_none() {
            word_start = Some(i);
        }
    }
    if let Some(st) = word_start {
        out.push(Tok::Word(&s[st..]));
    }
    out
}

struct Writer {
    width: usize,
    lines: Vec<Line<'static>>,
    cur: Vec<Span<'static>>,
    cur_w: usize,
    started: bool,
    entries: Vec<Entry>,
    marker: Option<(usize, String)>,
    styles: Vec<Style>,
    links: Vec<(String, String)>,
    lists: Vec<Option<u64>>,
    code: Option<(String, String)>,
    table: Option<Table>,
}

impl Writer {
    fn new(width: usize) -> Self {
        Self {
            width,
            lines: Vec::new(),
            cur: Vec::new(),
            cur_w: 0,
            started: false,
            entries: Vec::new(),
            marker: None,
            styles: Vec::new(),
            links: Vec::new(),
            lists: Vec::new(),
            code: None,
            table: None,
        }
    }

    fn finish(mut self) -> Vec<Line<'static>> {
        self.flush_line();
        while self.lines.last().is_some_and(|l| l.spans.is_empty()) {
            self.lines.pop();
        }
        self.lines
    }

    fn prefix_width(&self) -> usize {
        self.entries.iter().map(|e| e.cont.width()).sum()
    }

    fn style(&self) -> Style {
        self.styles.iter().fold(Style::default(), |a, s| a.patch(*s))
    }

    fn begin_line(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let marker = self.marker.take();
        for (i, e) in self.entries.iter().enumerate() {
            let text = match &marker {
                Some((mi, m)) if *mi == i => m.clone(),
                _ => e.cont.clone(),
            };
            self.cur_w += text.width();
            self.cur.push(Span::styled(text, e.style));
        }
    }

    fn flush_line(&mut self) {
        if self.started {
            // Drop trailing spaces left behind by wrapping.
            while let Some(last) = self.cur.last_mut() {
                let t = last.content.trim_end_matches(' ').len();
                if t == last.content.len() {
                    break;
                }
                if t == 0 {
                    self.cur.pop();
                } else {
                    last.content.to_mut().truncate(t);
                    break;
                }
            }
            self.lines.push(Line::from(std::mem::take(&mut self.cur)));
            self.started = false;
            self.cur_w = 0;
        }
    }

    fn blank(&mut self) {
        self.flush_line();
        if self.lines.last().is_some_and(|l| !l.spans.is_empty()) {
            self.lines.push(Line::default());
        }
    }

    fn raw_line(&mut self, spans: Vec<Span<'static>>) {
        self.flush_line();
        self.begin_line();
        self.cur.extend(spans);
        self.flush_line();
    }

    fn emit(&mut self, s: &str, style: Style, w: usize) {
        match self.cur.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push_str(s),
            _ => self.cur.push(Span::styled(s.to_string(), style)),
        }
        self.cur_w += w;
    }

    fn push_text(&mut self, text: &str, style: Style) {
        for tok in tokens(text) {
            match tok {
                Tok::Newline => self.flush_line(),
                Tok::Space => {
                    if !self.started || self.cur_w <= self.prefix_width() {
                        continue;
                    }
                    if self.cur_w + 1 > self.width {
                        self.flush_line();
                    } else {
                        self.emit(" ", style, 1);
                    }
                }
                Tok::Word(w) => self.push_word(w, style),
            }
        }
    }

    fn push_word(&mut self, s: &str, style: Style) {
        let ww = s.width();
        self.begin_line();
        let pw = self.prefix_width();
        if self.cur_w + ww > self.width && self.cur_w > pw {
            self.flush_line();
            self.begin_line();
        }
        if self.cur_w + ww <= self.width {
            self.emit(s, style, ww);
            return;
        }
        // Longer than a whole line: split by character.
        for ch in s.chars() {
            let cw = ch.width().unwrap_or(0);
            if self.cur_w + cw > self.width && self.cur_w > pw {
                self.flush_line();
                self.begin_line();
            }
            let mut b = [0u8; 4];
            self.emit(ch.encode_utf8(&mut b), style, cw);
        }
    }

    fn event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.text(&t),
            Event::Code(c) => {
                if let Some(t) = &mut self.table {
                    t.cell.push_str(&c);
                } else {
                    let st = self.style().patch(Style::default().fg(Color::Rgb(255, 184, 108)));
                    self.link_text(&c);
                    self.push_text(&c, st);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(t) = &mut self.table {
                    t.cell.push(' ');
                } else {
                    self.flush_line();
                }
            }
            Event::Html(h) | Event::InlineHtml(h) => {
                if self.code.is_some() {
                    self.text(&h);
                } else if let Some(t) = &mut self.table {
                    t.cell.push_str(&h);
                } else {
                    self.push_text(&h, dim());
                }
            }
            Event::Rule => {
                self.blank();
                let n = self.width.saturating_sub(self.prefix_width()).min(40);
                self.raw_line(vec![Span::styled("─".repeat(n), dim())]);
            }
            Event::TaskListMarker(done) => {
                let s = if done { "[x] " } else { "[ ] " };
                self.push_text(s, dim());
            }
            Event::FootnoteReference(s) => self.push_text(&format!("[{s}]"), dim()),
            _ => {}
        }
    }

    fn link_text(&mut self, s: &str) {
        if let Some((_, t)) = self.links.last_mut() {
            t.push_str(s);
        }
    }

    fn text(&mut self, t: &str) {
        if let Some((_, buf)) = &mut self.code {
            buf.push_str(t);
        } else if let Some(tb) = &mut self.table {
            tb.cell.push_str(t);
        } else {
            self.link_text(t);
            let st = self.style();
            self.push_text(t, st);
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                if self.marker.is_none() {
                    self.blank();
                }
            }
            Tag::Heading { level, .. } => {
                self.blank();
                let (n, color) = match level {
                    HeadingLevel::H1 => (1, Color::LightMagenta),
                    HeadingLevel::H2 => (2, Color::LightBlue),
                    HeadingLevel::H3 => (3, Color::LightCyan),
                    HeadingLevel::H4 => (4, Color::White),
                    HeadingLevel::H5 => (5, Color::White),
                    HeadingLevel::H6 => (6, Color::White),
                };
                self.begin_line();
                let prefix = format!("{} ", "#".repeat(n));
                let w = prefix.width();
                self.emit(&prefix, dim(), w);
                self.styles.push(Style::default().fg(color).add_modifier(Modifier::BOLD));
            }
            Tag::BlockQuote(_) => {
                if self.entries.is_empty() {
                    self.blank();
                }
                self.flush_line();
                self.entries.push(Entry { cont: "│ ".into(), style: dim() });
            }
            Tag::CodeBlock(kind) => {
                self.blank();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                if let Some((_, m)) = self.marker.take() {
                    // Item that starts with a nested list: show its bullet on its own line.
                    let st = self.entries.last().map(|e| e.style).unwrap_or_default();
                    self.raw_line_with_marker(m, st);
                }
                if self.lists.is_empty() {
                    self.blank();
                }
                self.lists.push(start);
            }
            Tag::Item => {
                let depth = self.lists.len().saturating_sub(1);
                let m = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{n}. ");
                        *n += 1;
                        s
                    }
                    _ => if depth.is_multiple_of(2) { "• " } else { "◦ " }.to_string(),
                };
                self.flush_line();
                self.entries.push(Entry {
                    cont: " ".repeat(m.width()),
                    style: Style::default().fg(Color::Gray),
                });
                self.marker = Some((self.entries.len() - 1, m));
            }
            Tag::Table(_) => {
                self.blank();
                self.table = Some(Table::default());
            }
            Tag::TableRow => {
                if let Some(t) = &mut self.table {
                    t.row.clear();
                }
            }
            Tag::TableCell => {
                if let Some(t) = &mut self.table {
                    t.cell.clear();
                }
            }
            Tag::Emphasis => self.styles.push(Style::default().add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.styles.push(Style::default().add_modifier(Modifier::BOLD)),
            Tag::Strikethrough => {
                self.styles.push(Style::default().add_modifier(Modifier::CROSSED_OUT))
            }
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((dest_url.to_string(), String::new()));
                self.styles.push(Style::default().fg(Color::LightBlue).add_modifier(Modifier::UNDERLINED));
            }
            _ => {}
        }
    }

    fn raw_line_with_marker(&mut self, m: String, style: Style) {
        self.flush_line();
        // Prefix of all outer entries, then the marker in place of the innermost one.
        self.started = true;
        let n = self.entries.len().saturating_sub(1);
        for (i, e) in self.entries.iter().enumerate() {
            let text = if i == n { m.clone() } else { e.cont.clone() };
            self.cur_w += text.width();
            self.cur.push(Span::styled(text, if i == n { style } else { e.style }));
        }
        self.flush_line();
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush_line(),
            TagEnd::Heading(_) => {
                self.flush_line();
                self.styles.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.flush_line();
                self.entries.pop();
            }
            TagEnd::CodeBlock => {
                if let Some((lang, buf)) = self.code.take() {
                    self.emit_code(&lang, &buf);
                }
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Item => {
                if let Some((_, m)) = self.marker.take() {
                    // Empty item: still show the bullet.
                    let st = self.entries.last().map(|e| e.style).unwrap_or_default();
                    self.raw_line_with_marker(m, st);
                }
                self.flush_line();
                self.entries.pop();
            }
            TagEnd::TableCell => {
                if let Some(t) = &mut self.table {
                    let c = std::mem::take(&mut t.cell);
                    t.row.push(c);
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = &mut self.table {
                    let r = std::mem::take(&mut t.row);
                    t.rows.push(r);
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = &mut self.table {
                    let r = std::mem::take(&mut t.row);
                    t.rows.push(r);
                    t.header_rows = 1;
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.render_table(t);
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                self.styles.pop();
                if let Some((url, text)) = self.links.pop()
                    && !url.is_empty()
                    && !url.starts_with('#')
                    && url != text
                {
                    self.push_text(&format!(" ({url})"), dim());
                }
            }
            _ => {}
        }
    }

    fn emit_code(&mut self, lang: &str, buf: &str) {
        let code = buf.replace('\t', "    ");
        let code = code.trim_end_matches('\n');
        let bar = dim();

        let head = if lang.is_empty() { "╭─".to_string() } else { format!("╭─ {lang}") };
        self.raw_line(vec![Span::styled(head, bar)]);

        let avail = self.width.saturating_sub(self.prefix_width() + 2).max(4);
        for row in highlight_code(lang, code) {
            for chunk in wrap_segments(row, avail) {
                let mut spans = vec![Span::styled("│ ", bar)];
                spans.extend(chunk);
                self.raw_line(spans);
            }
        }
        self.raw_line(vec![Span::styled("╰─", bar)]);
    }

    fn render_table(&mut self, t: Table) {
        let ncols = t.rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if ncols == 0 {
            return;
        }
        let mut cw = vec![1usize; ncols];
        for r in &t.rows {
            for (i, c) in r.iter().enumerate() {
                cw[i] = cw[i].max(c.width());
            }
        }
        let avail = self
            .width
            .saturating_sub(self.prefix_width())
            .saturating_sub(3 * ncols + 1);
        while cw.iter().sum::<usize>() > avail {
            let (i, m) = cw.iter().copied().enumerate().max_by_key(|(_, w)| *w).unwrap();
            if m <= 3 {
                break;
            }
            cw[i] -= 1;
        }

        let border = |l: &str, mid: &str, r: &str| -> Vec<Span<'static>> {
            let body = cw.iter().map(|w| "─".repeat(w + 2)).collect::<Vec<_>>().join(mid);
            vec![Span::styled(format!("{l}{body}{r}"), dim())]
        };

        self.raw_line(border("┌", "┬", "┐"));
        for (ri, row) in t.rows.iter().enumerate() {
            let is_head = ri < t.header_rows;
            let cells: Vec<Vec<String>> =
                (0..ncols).map(|i| wrap(row.get(i).map_or("", |s| s.as_str()), cw[i])).collect();
            let height = cells.iter().map(|c| c.len()).max().unwrap_or(1);
            for k in 0..height {
                let mut spans = vec![Span::styled("│", dim())];
                for (i, c) in cells.iter().enumerate() {
                    let text = c.get(k).map_or("", |s| s.as_str());
                    let pad = cw[i].saturating_sub(text.width());
                    let style = if is_head {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    spans.push(Span::styled(format!(" {text}{} ", " ".repeat(pad)), style));
                    spans.push(Span::styled("│", dim()));
                }
                self.raw_line(spans);
            }
            if is_head && ri + 1 == t.header_rows {
                self.raw_line(border("├", "┼", "┤"));
            }
        }
        self.raw_line(border("└", "┴", "┘"));
    }
}

fn highlight_code(lang: &str, code: &str) -> Vec<Vec<(Style, String)>> {
    let plain = Style::default().fg(Color::Gray);
    let syntax = if lang.is_empty() { None } else { syntaxes().find_syntax_by_token(lang) };
    let Some(syntax) = syntax else {
        return code.lines().map(|l| vec![(plain, l.to_string())]).collect();
    };
    let ss = syntaxes();
    let mut h = HighlightLines::new(syntax, theme());
    let mut rows = Vec::new();
    for line in LinesWithEndings::from(code) {
        match h.highlight_line(line, ss) {
            Ok(regions) => rows.push(
                regions
                    .into_iter()
                    .map(|(s, t)| {
                        let c = s.foreground;
                        (
                            Style::default().fg(Color::Rgb(c.r, c.g, c.b)),
                            t.trim_end_matches(['\n', '\r']).to_string(),
                        )
                    })
                    .collect(),
            ),
            Err(_) => rows.push(vec![(plain, line.trim_end().to_string())]),
        }
    }
    rows
}

fn wrap_segments(row: Vec<(Style, String)>, avail: usize) -> Vec<Vec<Span<'static>>> {
    let mut out = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    let mut w = 0;
    for (st, t) in row {
        let mut buf = String::new();
        for ch in t.chars() {
            if ch.is_control() {
                continue;
            }
            let cw = ch.width().unwrap_or(0);
            if w + cw > avail {
                if !buf.is_empty() {
                    cur.push(Span::styled(std::mem::take(&mut buf), st));
                }
                out.push(std::mem::take(&mut cur));
                w = 0;
            }
            buf.push(ch);
            w += cw;
        }
        if !buf.is_empty() {
            cur.push(Span::styled(buf, st));
        }
    }
    out.push(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect()
    }

    #[test]
    fn headings_lists_code_tables() {
        let md = "# Title\n\n- a\n- b\n  - nested\n\n1. one\n2. two\n\n```rust\nlet x = 1;\n```\n\n| h1 | h2 |\n|----|----|\n| 1  | 2  |\n";
        let out = plain(&render(md, 40));
        let has = |s: &str| out.iter().any(|l| l == s);
        assert!(has("# Title"), "{out:#?}");
        assert!(has("• a"), "{out:#?}");
        assert!(has("• b"), "{out:#?}");
        assert!(has("  ◦ nested"), "{out:#?}");
        assert!(has("1. one"), "{out:#?}");
        assert!(has("╭─ rust"), "{out:#?}");
        assert!(has("│ let x = 1;"), "{out:#?}");
        assert!(has("│ h1 │ h2 │"), "{out:#?}");
        assert!(has("│ 1  │ 2  │"), "{out:#?}");
        assert!(has("┌────┬────┐"), "{out:#?}");
    }

    #[test]
    fn wraps_words_and_cjk() {
        let out = plain(&render("hello wonderful world", 12));
        assert_eq!(out, vec!["hello", "wonderful", "world"]);
        let out = plain(&render("あいうえおかきくけこ", 10));
        assert_eq!(out, vec!["あいうえお", "かきくけこ"]);
    }

    #[test]
    fn list_continuation_is_indented() {
        let out = plain(&render("- aaa bbb ccc ddd", 10));
        assert_eq!(out, vec!["• aaa bbb", "  ccc ddd"]);
    }

    #[test]
    fn link_shows_url_and_escape_is_dropped() {
        let out = plain(&render("[docs](https://x.y) \u{1b}[31mred", 60));
        assert_eq!(out, vec!["docs (https://x.y) [31mred"]);
    }

    #[test]
    fn table_shrinks_to_width() {
        let md = "| a | b |\n|---|---|\n| aaaaaaaaaaaaaaaaaaaaaaaa | bbbbbbbbbbbbbbbbbbbbbbbbbbbb |\n";
        for l in plain(&render(md, 30)) {
            assert!(l.width() <= 30, "{l:?} is {} wide", l.width());
        }
    }
}
