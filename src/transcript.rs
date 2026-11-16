//! Message list -> wrapped, styled lines for the preview pane.

use crate::markdown;
use crate::model::{Message, Role, SessionMeta};
use jiff::tz::TimeZone;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Wrap by display width (CJK = 2 cells). Control characters are dropped so that
/// escape sequences inside a transcript can never reach the terminal.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let mut out = Vec::new();
    for raw in text.replace('\t', "    ").split('\n') {
        let mut cur = String::new();
        let mut w = 0;
        for ch in raw.chars() {
            if ch.is_control() {
                continue;
            }
            let cw = ch.width().unwrap_or(0);
            if w + cw > width {
                out.push(std::mem::take(&mut cur));
                w = 0;
            }
            cur.push(ch);
            w += cw;
        }
        out.push(cur);
    }
    out
}

/// Background + text color of user prompts (dark theme).
const USER_BAND: Style = Style::new().bg(Color::Rgb(34, 46, 74)).fg(Color::Rgb(235, 240, 250));

fn band(mut spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    spans.push(Span::raw(" ".repeat(width.saturating_sub(used))));
    Line::from(spans).style(USER_BAND)
}

/// Builds the preview. Assistant text is rendered as Markdown, user text verbatim.
/// Returns the lines plus the indices of lines containing a search hit.
pub fn build(
    meta: &SessionMeta,
    messages: &[Message],
    width: usize,
    terms: &[Vec<char>],
) -> (Vec<Line<'static>>, Vec<usize>) {
    let dim = Style::default().fg(Color::DarkGray);
    let mut lines: Vec<Line<'static>> = Vec::new();

    lines.push(Line::from(Span::styled(
        meta.display_title().to_string(),
        Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD),
    )));
    let mut info = vec![meta.project.clone()];
    if let Some(b) = &meta.branch {
        info.push(b.clone());
    }
    info.push(format!("{} prompts", meta.prompt_count));
    lines.push(Line::from(Span::styled(info.join(" · "), dim)));
    lines.push(Line::from(Span::styled("─".repeat(width.min(200)), dim)));

    for m in messages {
        lines.push(Line::raw(""));
        let (label, color) = match m.role {
            Role::User => ("▶ USER", Color::Cyan),
            Role::Assistant => ("◀ CLAUDE", Color::Yellow),
        };
        let mut head = vec![Span::styled(
            label,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )];
        if let Some(ts) = m.ts {
            let t = ts.to_zoned(TimeZone::system()).strftime("%m/%d %H:%M").to_string();
            head.push(Span::styled(format!("  {t}"), dim));
        }
        match m.role {
            Role::User => {
                // The whole user prompt (header included) is a full-width colored band.
                // Padded with spaces: a Line style only covers the cells its text occupies.
                lines.push(band(head, width));
                lines.extend(
                    wrap(&m.text, width)
                        .into_iter()
                        .map(|l| band(vec![Span::raw(l)], width)),
                );
            }
            Role::Assistant => lines.push(Line::from(head)),
        }
        match m.role {
            Role::User => {}
            Role::Assistant => lines.extend(markdown::render(&m.text, width)),
        }
    }
    let hits = highlight(&mut lines, terms);
    (lines, hits)
}

/// Lower-cases one char 1:1 (keeps char indices aligned with the original text).
fn lower1(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

pub fn term_chars(terms: &[String]) -> Vec<Vec<char>> {
    terms.iter().map(|t| t.chars().map(lower1).collect()).collect()
}

/// Highlights case-insensitive matches inside each span (a match spanning a style
/// change or a wrapped line break is not found). Returns indices of lines with hits.
pub fn highlight(lines: &mut [Line<'static>], terms: &[Vec<char>]) -> Vec<usize> {
    let mut hits = Vec::new();
    if terms.iter().all(|t| t.is_empty()) {
        return hits;
    }
    let mark = Style::default().bg(Color::Yellow).fg(Color::Black);
    for (li, line) in lines.iter_mut().enumerate() {
        let mut hit = false;
        let mut out: Vec<Span<'static>> = Vec::with_capacity(line.spans.len());
        for span in line.spans.drain(..) {
            let chars: Vec<char> = span.content.chars().collect();
            let lower: Vec<char> = chars.iter().copied().map(lower1).collect();
            let mut mask = vec![false; chars.len()];
            let mut i = 0;
            while i < lower.len() {
                let found = terms
                    .iter()
                    .find(|t| !t.is_empty() && lower[i..].starts_with(t.as_slice()));
                match found {
                    Some(t) => {
                        mask[i..i + t.len()].fill(true);
                        i += t.len();
                    }
                    None => i += 1,
                }
            }
            if !mask.iter().any(|&m| m) {
                out.push(span);
                continue;
            }
            hit = true;
            let mut j = 0;
            while j < chars.len() {
                let k = (j..chars.len()).find(|&k| mask[k] != mask[j]).unwrap_or(chars.len());
                let text: String = chars[j..k].iter().collect();
                let style = if mask[j] { span.style.patch(mark) } else { span.style };
                out.push(Span::styled(text, style));
                j = k;
            }
        }
        line.spans = out;
        if hit {
            hits.push(li);
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_by_display_width() {
        let v = wrap("あいうえお", 6);
        assert_eq!(v, vec!["あいう", "えお"]);
        assert_eq!(wrap("ab\ncd", 10), vec!["ab", "cd"]);
    }

    #[test]
    fn highlights_case_insensitively() {
        let mut lines = vec![Line::raw("Hello World"), Line::raw("nothing")];
        let hits = highlight(&mut lines, &term_chars(&["world".to_string()]));
        assert_eq!(hits, vec![0]);
        let texts: Vec<&str> = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(texts, vec!["Hello ", "World"]);
        assert_eq!(lines[0].spans[1].style.bg, Some(Color::Yellow));
    }

    #[test]
    fn user_prompts_are_banded_assistant_is_not() {
        use crate::model::{Message, Role};
        use std::path::PathBuf;
        let meta = crate::model::SessionMeta {
            id: "i".into(),
            path: PathBuf::new(),
            cwd: String::new(),
            project: "p".into(),
            branch: None,
            title: Some("t".into()),
            first_prompt: String::new(),
            prompt_count: 1,
            last_ts: jiff::Timestamp::UNIX_EPOCH,
            search_text: String::new(),
        };
        let msgs = vec![
            Message { role: Role::User, ts: None, text: "q1\nq2".into() },
            Message { role: Role::Assistant, ts: None, text: "answer".into() },
        ];
        let (lines, _) = build(&meta, &msgs, 20, &[]);
        let banded = |l: &Line| l.style.bg == Some(Color::Rgb(34, 46, 74));
        let text = |l: &Line| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>();
        let user: Vec<_> = lines.iter().filter(|l| banded(l)).map(text).collect();
        let user: Vec<_> = user.iter().map(|l| l.trim_end().to_string()).collect();
        assert_eq!(user, vec!["▶ USER", "q1", "q2"]);
        // padded to the full width so the band reaches the right edge
        assert!(lines.iter().filter(|l| banded(l)).all(|l| text(l).width() == 20));
        assert!(lines.iter().filter(|l| text(l).contains("answer")).all(|l| !banded(l)));
    }

    #[test]
    fn strips_control_chars() {
        assert_eq!(wrap("a\u{1b}[31mb", 10), vec!["a[31mb"]);
    }
}
