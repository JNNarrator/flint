/// Fuzzy subsequence match with a boundary bonus.
///
/// Returns `None` when `needle` is not a subsequence of `hay`. The caller is
/// responsible for lowercasing both sides — doing it here would allocate once
/// per candidate on the hot path.
pub fn fuzzy_score(hay: &str, needle: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.is_ascii() && hay.is_ascii() {
        fuzzy_score_ascii(hay, needle)
    } else {
        fuzzy_score_chars(hay, needle)
    }
}

fn fuzzy_score_ascii(hay: &str, needle: &str) -> Option<i32> {
    let hay_bytes = hay.as_bytes();
    let needle_bytes = needle.as_bytes();
    let mut hi = 0usize;
    let mut score: i32 = 0;
    let mut run: i32 = 0;
    let mut boundary = true;
    let mut skipped: i32 = 0;

    for &nc in needle_bytes {
        let mut found = false;
        while hi < hay_bytes.len() {
            let hc = hay_bytes[hi];
            if hc == nc {
                score += 10;
                if run > 0 {
                    score += (run * 12).min(48);
                }
                if boundary {
                    score += 15;
                }
                run += 1;
                boundary = false;
                hi += 1;
                found = true;
                break;
            }
            run = 0;
            skipped += 1;
            boundary = !hay_bytes[hi].is_ascii_alphanumeric();
            hi += 1;
        }
        if !found {
            return None;
        }
    }

    // Distance costs score but never rejects. Contiguity is enforced by the
    // substring prefilter, so this is a quality signal, not a filter.
    score -= skipped.min(40);
    if hay_bytes.starts_with(needle_bytes) {
        score += 60;
    }
    Some(score)
}

fn fuzzy_score_chars(hay: &str, needle: &str) -> Option<i32> {
    let wanted: Vec<char> = needle.chars().collect();
    let mut idx = 0usize;
    let mut score: i32 = 0;
    let mut run: i32 = 0;
    let mut boundary = true;
    let mut span = 0i32;

    for hc in hay.chars() {
        span += 1;
        if idx < wanted.len() && hc == wanted[idx] {
            score += 2;
            if run > 0 {
                score += (run * 3).min(12);
            }
            if boundary {
                score += 8;
            }
            run += 1;
            boundary = false;
            idx += 1;
            if idx == wanted.len() {
                score -= (span / 8).min(20);
                if hay.starts_with(needle) {
                    score += 40;
                }
                return Some(score);
            }
        } else {
            run = 0;
            boundary = !hc.is_alphanumeric();
        }
    }
    None
}

/// Case-insensitive variant used by the compact index, which stores names in
/// their original case. Matching folds ASCII on the fly rather than keeping a
/// second lowercased copy of every name - at 2.6M entries that copy would cost
/// another 40 MB for no benefit.
pub fn fuzzy_score_ci(hay: &str, needle: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    if hay.is_ascii() && needle.is_ascii() {
        fuzzy_score_ascii_ci(hay.as_bytes(), needle.as_bytes())
    } else {
        fuzzy_score_chars_ci(hay, needle)
    }
}

fn fuzzy_score_ascii_ci(hay: &[u8], needle: &[u8]) -> Option<i32> {
    let mut hi = 0usize;
    let mut score: i32 = 0;
    let mut run: i32 = 0;
    let mut boundary = true;
    let mut skipped: i32 = 0;

    for &nc in needle {
        let want = nc.to_ascii_lowercase();
        let mut found = false;
        while hi < hay.len() {
            let hc = hay[hi];
            if hc.to_ascii_lowercase() == want {
                score += 10;
                if run > 0 {
                    score += (run * 12).min(48);
                }
                if boundary {
                    score += 15;
                }
                run += 1;
                boundary = false;
                hi += 1;
                found = true;
                break;
            }
            run = 0;
            skipped += 1;
            boundary = !hc.is_ascii_alphanumeric();
            hi += 1;
        }
        if !found {
            return None;
        }
    }

    if skipped > needle.len() as i32 * 2 + 4 {
        return None;
    }
    score -= skipped.min(40);
    if hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle) {
        score += 60;
    }
    Some(score)
}

fn fuzzy_score_chars_ci(hay: &str, needle: &str) -> Option<i32> {
    let wanted: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    let mut idx = 0usize;
    let mut score: i32 = 0;
    let mut run: i32 = 0;
    let mut boundary = true;
    let mut span = 0i32;
    let mut skipped = 0i32;

    for hc in hay.chars() {
        span += 1;
        let folded = hc.to_lowercase().next().unwrap_or(hc);
        if idx < wanted.len() && folded == wanted[idx] {
            score += 10;
            if run > 0 {
                score += (run * 12).min(48);
            }
            if boundary {
                score += 15;
            }
            run += 1;
            boundary = false;
            idx += 1;
            if idx == wanted.len() {
                // No rejection here: the substring prefilter upstream already
                // guarantees the query appears contiguously, and the prefix view
                // guarantees it appears at the start. Rejecting on distance
                // would only drop real matches like "Flint-项目技术方案.md" for
                // the query "方案".
                score -= skipped.min(40);
                return Some(score);
            }
        } else {
            run = 0;
            skipped += 1;
            boundary = !hc.is_alphanumeric();
        }
    }
    let _ = span;
    None
}

/// A provider's raw proposal, before frecency and cross-provider blending.
#[derive(Debug, Clone)]
pub struct RankInput<'a> {
    pub haystack: &'a str,
    pub frecency: f32,
    pub field_weight: f32,
}

impl<'a> RankInput<'a> {
    pub fn new(haystack: &'a str) -> Self {
        Self {
            haystack,
            frecency: 0.0,
            field_weight: 1.0,
        }
    }

    pub fn frecency(mut self, value: f32) -> Self {
        self.frecency = value;
        self
    }

    pub fn weight(mut self, value: f32) -> Self {
        self.field_weight = value;
        self
    }

    pub fn score(&self, needle: &str) -> Option<f32> {
        let hay = self.haystack.to_lowercase();
        fuzzy_score(&hay, needle).map(|s| s as f32 * self.field_weight + self.frecency)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_prefix_beats_scattered_match() {
        let a = fuzzy_score("report.md", "rep").unwrap();
        let b = fuzzy_score("readme_project.md", "rep").unwrap();
        assert!(a > b, "{a} vs {b}");
    }

    #[test]
    fn non_subsequence_is_none() {
        assert_eq!(fuzzy_score("report.md", "xyz"), None);
        assert_eq!(fuzzy_score("abc", "cba"), None);
        assert_eq!(fuzzy_score("abc", "abcd"), None);
    }

    #[test]
    fn cjk_matches() {
        assert!(fuzzy_score("技术方案.md", "技术").is_some());
        assert!(fuzzy_score("技术方案.md", "方案").is_some());
        assert_eq!(fuzzy_score("技术方案.md", "英语"), None);
        // Mixed script: ascii needle against cjk haystack.
        assert!(fuzzy_score("技术方案.md", "md").is_some());
    }

    #[test]
    fn empty_needle_matches_everything() {
        assert_eq!(fuzzy_score("anything", ""), Some(0));
    }

    #[test]
    fn boundary_bonus() {
        let boundary = fuzzy_score("my-project", "mp").unwrap();
        let inner = fuzzy_score("samplep", "mp").unwrap();
        assert!(boundary > inner, "{boundary} vs {inner}");
    }
}
