//! JSONL transcript parsing. Every field is optional and unknown records/blocks are
//! ignored, because the on-disk format changes between Claude Code versions.

use crate::model::{Message, Role, SessionMeta};
use jiff::Timestamp;
use serde::Deserialize;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "gitBranch")]
    git_branch: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    #[serde(rename = "isSidechain")]
    is_sidechain: Option<bool>,
    #[serde(rename = "isMeta")]
    is_meta: Option<bool>,
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
    message: Option<Msg>,
}

#[derive(Deserialize)]
struct Msg {
    content: Option<Content>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Blocks(Vec<Block>),
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
}

impl Record {
    fn role(&self) -> Option<Role> {
        if self.is_sidechain == Some(true) || self.is_meta == Some(true) {
            return None;
        }
        match self.kind.as_deref() {
            Some("user") => Some(Role::User),
            Some("assistant") => Some(Role::Assistant),
            _ => None,
        }
    }

    /// Visible text pieces. Tool calls/results and thinking blocks are dropped, and so
    /// are user texts starting with `<` (system reminders, command wrappers, ...).
    fn texts(&self, role: Role) -> Vec<&str> {
        let mut out = Vec::new();
        match self.message.as_ref().and_then(|m| m.content.as_ref()) {
            Some(Content::Text(s)) => out.push(s.as_str()),
            Some(Content::Blocks(bs)) => {
                for b in bs {
                    if let (Some("text"), Some(t)) = (b.kind.as_deref(), &b.text) {
                        out.push(t.as_str());
                    }
                }
            }
            _ => {}
        }
        out.retain(|t| !t.trim().is_empty());
        if role == Role::User {
            out.retain(|t| !t.trim_start().starts_with('<'));
        }
        out
    }
}

pub fn sanitize_line(s: &str, max_chars: usize) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max_chars)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_meta(path: &Path) -> Option<SessionMeta> {
    let file = File::open(path).ok()?;
    parse_meta_from(BufReader::new(file), path)
}

pub fn parse_meta_from<R: BufRead>(mut reader: R, path: &Path) -> Option<SessionMeta> {
    let mut id = None;
    let mut cwd = None;
    let mut branch = None;
    let mut title = None;
    let mut first_prompt = None;
    let mut prompt_count = 0usize;
    let mut last_ts: Option<Timestamp> = None;
    let mut search_text = String::new();

    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(rec) = serde_json::from_str::<Record>(&line) else {
            continue;
        };
        if rec.kind.as_deref() == Some("ai-title") {
            if let Some(t) = rec.ai_title {
                title = Some(sanitize_line(&t, 200));
            }
            continue;
        }
        let Some(role) = rec.role() else { continue };
        if let Some(ts) = rec.timestamp.as_deref().and_then(|s| s.parse::<Timestamp>().ok()) {
            last_ts = Some(last_ts.map_or(ts, |p| p.max(ts)));
        }
        if id.is_none() {
            id = rec.session_id.clone();
        }
        if cwd.is_none() {
            cwd = rec.cwd.clone();
        }
        if rec.git_branch.is_some() {
            branch = rec.git_branch.clone();
        }
        let texts = rec.texts(role);
        for t in &texts {
            search_text.push_str(&t.to_lowercase());
            search_text.push('\n');
        }
        if role == Role::User
            && let Some(t) = texts.first()
        {
            prompt_count += 1;
            if first_prompt.is_none() {
                first_prompt = Some(sanitize_line(t, 200));
            }
        }
    }

    let cwd = cwd.unwrap_or_default();
    let project = Path::new(&cwd)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "?".into());
    let branch = branch.filter(|b| !b.is_empty() && b != "HEAD");
    for extra in [title.as_deref(), Some(project.as_str()), branch.as_deref()].into_iter().flatten() {
        search_text.push_str(&extra.to_lowercase());
        search_text.push('\n');
    }
    Some(SessionMeta {
        id: id?,
        path: path.to_path_buf(),
        cwd,
        project,
        branch,
        title,
        first_prompt: first_prompt.unwrap_or_else(|| "(no prompt)".into()),
        prompt_count,
        last_ts: last_ts?,
        search_text,
    })
}

/// Visible conversation, with consecutive same-role messages merged.
pub fn parse_messages(path: &Path) -> Vec<Message> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    parse_messages_from(BufReader::new(file))
}

pub fn parse_messages_from<R: BufRead>(mut reader: R) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(rec) = serde_json::from_str::<Record>(&line) else {
            continue;
        };
        let Some(role) = rec.role() else { continue };
        let texts = rec.texts(role);
        if texts.is_empty() {
            continue;
        }
        let text = texts.join("\n\n");
        match out.last_mut() {
            Some(last) if last.role == role => {
                last.text.push_str("\n\n");
                last.text.push_str(&text);
            }
            _ => out.push(Message {
                role,
                ts: rec.timestamp.as_deref().and_then(|s| s.parse().ok()),
                text,
            }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const FIXTURE: &str = r#"{"type":"mode","mode":"x"}
{"type":"user","timestamp":"2026-01-02T03:04:05.000Z","cwd":"/work/proj","gitBranch":"main","sessionId":"abc","message":{"role":"user","content":"hello world"}}
not json at all
{"type":"user","timestamp":"2026-01-02T03:04:06.000Z","sessionId":"abc","message":{"content":[{"type":"text","text":"<system-reminder>skip</system-reminder>"}]}}
{"type":"assistant","timestamp":"2026-01-02T03:04:07.000Z","sessionId":"abc","message":{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"hi there"},{"type":"tool_use","name":"Bash","input":{}}]}}
{"type":"assistant","timestamp":"2026-01-02T03:04:08.000Z","sessionId":"abc","message":{"content":[{"type":"text","text":"more"}]}}
{"type":"user","timestamp":"2026-01-02T03:04:09.000Z","sessionId":"abc","isSidechain":true,"message":{"content":"sub"}}
{"type":"user","timestamp":"2026-01-02T03:04:10.000Z","sessionId":"abc","message":{"content":[{"type":"tool_result","content":"out"}]}}
{"type":"ai-title","aiTitle":"My Title","sessionId":"abc"}
{"type":"future-type","x":1}
"#;

    #[test]
    fn meta() {
        let m = parse_meta_from(Cursor::new(FIXTURE), Path::new("/x/abc.jsonl")).unwrap();
        assert_eq!(m.id, "abc");
        assert_eq!(m.project, "proj");
        assert_eq!(m.title.as_deref(), Some("My Title"));
        assert_eq!(m.first_prompt, "hello world");
        assert_eq!(m.prompt_count, 1);
        assert_eq!(m.branch.as_deref(), Some("main"));
        // visible conversation + title are searchable; tool calls/thinking/reminders are not
        assert!(m.search_text.contains("hi there"));
        assert!(m.search_text.contains("my title"));
        assert!(!m.search_text.contains("system-reminder"));
        assert!(!m.search_text.contains("hmm"));
        assert!(!m.search_text.contains("bash"));
    }

    #[test]
    fn messages_are_merged_and_filtered() {
        let ms = parse_messages_from(Cursor::new(FIXTURE));
        assert_eq!(ms.len(), 2);
        assert_eq!(ms[0].role, Role::User);
        assert_eq!(ms[1].text, "hi there\n\nmore");
    }

    #[test]
    fn empty_session_is_none() {
        let r = r#"{"type":"mode","mode":"x"}"#;
        assert!(parse_meta_from(Cursor::new(r), Path::new("/x/a.jsonl")).is_none());
    }
}
