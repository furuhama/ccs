use crate::model::SessionMeta;
use std::path::{Path, PathBuf};

/// Restricts which sessions are shown (`-p <name>` / `--here`).
#[derive(Default, Clone)]
pub struct Scope {
    project: Option<String>,
    here: Option<PathBuf>,
}

impl Scope {
    pub fn new(project: Option<String>, here: bool) -> Self {
        let here = here
            .then(|| std::env::current_dir().ok())
            .flatten()
            .map(|d| d.canonicalize().unwrap_or(d));
        Self { project: project.map(|p| p.to_lowercase()), here }
    }

    /// `-p`: case-insensitive substring of the project (directory) name.
    /// `--here`: the session started in the current directory or somewhere below it.
    /// Both given: both must match.
    pub fn matches(&self, s: &SessionMeta) -> bool {
        if let Some(p) = &self.project
            && !s.project.to_lowercase().contains(p.as_str())
        {
            return false;
        }
        if let Some(h) = &self.here
            && !Path::new(&s.cwd).starts_with(h)
        {
            return false;
        }
        true
    }

    pub fn label(&self) -> Option<String> {
        match (&self.project, &self.here) {
            (None, None) => None,
            (Some(p), None) => Some(format!("project~{p}")),
            (None, Some(h)) => Some(format!("here:{}", h.display())),
            (Some(p), Some(h)) => Some(format!("project~{p} here:{}", h.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_meta_from;
    use std::io::Cursor;

    fn session(cwd: &str) -> SessionMeta {
        let line = format!(
            r#"{{"type":"user","timestamp":"2026-01-02T03:04:05.000Z","cwd":"{cwd}","sessionId":"s","message":{{"content":"x"}}}}"#
        );
        parse_meta_from(Cursor::new(line), Path::new("/x/s.jsonl")).unwrap()
    }

    #[test]
    fn project_filter_is_case_insensitive_substring() {
        let sc = Scope::new(Some("MYAPP".into()), false);
        assert!(sc.matches(&session("/w/myapp-server")));
        assert!(sc.matches(&session("/w/MyApp-Web")));
        assert!(!sc.matches(&session("/w/dotfiles")));
        assert_eq!(sc.label().as_deref(), Some("project~myapp"));
    }

    #[test]
    fn here_matches_dir_and_below_only() {
        let sc = Scope { project: None, here: Some(PathBuf::from("/w/repo")) };
        assert!(sc.matches(&session("/w/repo")));
        assert!(sc.matches(&session("/w/repo/sub/dir")));
        assert!(!sc.matches(&session("/w/repo-other")), "component-wise, not string prefix");
        assert!(!sc.matches(&session("/w")));
    }

    #[test]
    fn default_matches_everything() {
        assert!(Scope::default().matches(&session("/anything")));
        assert!(Scope::default().label().is_none());
    }
}
