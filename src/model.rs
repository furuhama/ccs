use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub path: PathBuf,
    pub cwd: String,
    pub project: String,
    pub branch: Option<String>,
    pub title: Option<String>,
    pub first_prompt: String,
    pub prompt_count: usize,
    pub last_ts: Timestamp,
    /// Lower-cased visible conversation text (no tool calls/results) + title/project/branch.
    pub search_text: String,
}

impl SessionMeta {
    /// Title shown in the list: AI title, falling back to the first prompt.
    pub fn display_title(&self) -> &str {
        match &self.title {
            Some(t) if !t.is_empty() => t,
            _ => &self.first_prompt,
        }
    }

    /// Text the fuzzy matcher runs against.
    pub fn haystack(&self) -> String {
        format!(
            "{} {} {} {}",
            self.display_title(),
            self.project,
            self.branch.as_deref().unwrap_or(""),
            self.first_prompt
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub role: Role,
    pub ts: Option<Timestamp>,
    pub text: String,
}
