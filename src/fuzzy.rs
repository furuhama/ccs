use crate::model::SessionMeta;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

pub struct Fuzzy {
    matcher: Matcher,
    haystacks: Vec<String>,
}

impl Fuzzy {
    pub fn new(sessions: &[SessionMeta]) -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            haystacks: sessions.iter().map(|s| s.haystack()).collect(),
        }
    }

    /// Indices into `sessions`. Empty query keeps the (newest-first) input order;
    /// otherwise best score first, ties broken by recency (= lower index).
    pub fn filter(&mut self, query: &str) -> Vec<usize> {
        if query.trim().is_empty() {
            return (0..self.haystacks.len()).collect();
        }
        let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        let mut buf = Vec::new();
        let mut scored: Vec<(usize, u32)> = self
            .haystacks
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                pattern
                    .score(Utf32Str::new(h, &mut buf), &mut self.matcher)
                    .map(|s| (i, s))
            })
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        scored.into_iter().map(|(i, _)| i).collect()
    }
}
