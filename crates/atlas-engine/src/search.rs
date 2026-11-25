//! Keyword search over function names, summaries and keywords. Lengths are counted in characters; the kept characters (ASCII digits and letters,
//! `_`, Hangul syllables) are one UTF-16 unit each, so this matches JS `length`.

use atlas_model::Snapshot;
use atlas_model::schema::Function;

const SUFFIX: [&str; 21] = [
    "에서는",
    "에서",
    "으로",
    "하면",
    "되는",
    "하는",
    "어디야",
    "어디서",
    "까지",
    "부터",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "에",
    "의",
    "도",
    "로",
    "야",
];

fn kept(c: char) -> bool {
    c.is_ascii_digit() || c.is_ascii_lowercase() || c == '_' || ('가'..='힣').contains(&c)
}

/// Lowercased words of the query with one Korean particle or ending removed; words shorter than
/// two characters are dropped.
pub fn tokens(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !kept(c))
        .filter(|t| !t.is_empty())
        .map(|t| {
            let n = t.chars().count();
            for s in SUFFIX {
                if n > s.chars().count() + 1 && t.ends_with(s) {
                    return t[..t.len() - s.len()].to_string();
                }
            }
            t.to_string()
        })
        .filter(|t| t.chars().count() >= 2)
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit<'s> {
    pub function: &'s Function,
    pub score: u32,
}

/// The lowercased text [`search`] looks in, per function of one snapshot: name, summary and
/// keywords, and the keywords alone. Built once, it serves any number of queries.
pub struct SearchIndex<'s> {
    entries: Vec<(&'s Function, String, Vec<String>)>,
}

impl<'s> SearchIndex<'s> {
    pub fn new(snapshot: &Snapshot<'s>) -> Self {
        let entries = snapshot
            .functions
            .values()
            .map(|&f| {
                let keywords = f.keywords.as_deref().unwrap_or_default();
                let hay = format!(
                    "{} {} {}",
                    f.name,
                    f.summary.as_deref().unwrap_or(""),
                    keywords.join(" ")
                )
                .to_lowercase();
                (f, hay, keywords.iter().map(|k| k.to_lowercase()).collect())
            })
            .collect();
        Self { entries }
    }

    /// +3 for each keyword the query contains, +1 for each query token found in the name, summary
    /// or keywords. Top 6 by score, ties in function order.
    pub fn search(&self, query: &str) -> Vec<SearchHit<'s>> {
        let ql = query.to_lowercase();
        let tk = tokens(query);
        let mut hits: Vec<SearchHit<'s>> = Vec::new();
        for (f, hay, keywords) in &self.entries {
            let mut score = 0;
            for k in keywords {
                if ql.contains(k.as_str()) {
                    score += 3;
                }
            }
            for t in &tk {
                if hay.contains(t.as_str()) {
                    score += 1;
                }
            }
            if score > 0 {
                hits.push(SearchHit { function: f, score });
            }
        }
        hits.sort_by_key(|h| std::cmp::Reverse(h.score)); // stable: ties keep function order
        hits.truncate(6);
        hits
    }
}

/// [`SearchIndex::search`] over a snapshot, for one query.
pub fn search<'s>(snapshot: &Snapshot<'s>, query: &str) -> Vec<SearchHit<'s>> {
    SearchIndex::new(snapshot).search(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particles_are_removed_once() {
        assert_eq!(tokens("객체를 삭제하면 어디야?"), ["객체", "삭제", "어디"]);
        assert_eq!(tokens("부터까지"), ["부터"]);
        assert_eq!(tokens("x 😀 Put"), ["put"]);
        assert!(tokens("   ").is_empty());
    }
}
