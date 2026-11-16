use crate::model::SessionMeta;

/// Lower-cased, whitespace-separated terms. A session matches when it contains ALL of them.
pub fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(|t| t.to_lowercase()).collect()
}

/// Indices into `sessions` (keeps the newest-first input order).
pub fn filter(sessions: &[SessionMeta], terms: &[String]) -> Vec<usize> {
    sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| terms.iter().all(|t| s.search_text.contains(t.as_str())))
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_meta_from;
    use std::io::Cursor;
    use std::path::Path;

    fn session(text: &str) -> SessionMeta {
        let line = format!(
            r#"{{"type":"user","timestamp":"2026-01-02T03:04:05.000Z","cwd":"/w/p","sessionId":"s","message":{{"content":"{text}"}}}}"#
        );
        parse_meta_from(Cursor::new(line), Path::new("/x/s.jsonl")).unwrap()
    }

    #[test]
    fn and_semantics_case_insensitive() {
        let ss = vec![session("Billing batch runs monthly"), session("something else"), session("batch only")];
        assert_eq!(filter(&ss, &terms("BILLING batch")), vec![0]);
        assert_eq!(filter(&ss, &terms("batch")), vec![0, 2]);
        assert_eq!(filter(&ss, &terms("")), vec![0, 1, 2]);
        assert!(filter(&ss, &terms("nope")).is_empty());
    }

    #[test]
    fn japanese() {
        let ss = vec![session("月次バッチについて"), session("別の話")];
        assert_eq!(filter(&ss, &terms("月次")), vec![0]);
    }
}
