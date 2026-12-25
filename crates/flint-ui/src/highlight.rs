//! Where the query appears inside a result row.
//!
//! The launcher draws the matched part of a title (or a content snippet) in
//! the accent colour, so a row says *why* it matched instead of asking the
//! reader to find the letters again. Only substring hits are marked: a fuzzy
//! match can be spread over the whole name, and lighting up half of it looks
//! like a bug.
//!
//! Byte ranges are what gpui's text runs take, so the scan works on a
//! byte-for-byte copy of the text: `to_ascii_lowercase` only rewrites ASCII
//! letters, which keeps every offset valid in the original string. CJK has no
//! case at all, and non-ASCII bytes are left alone.

use std::ops::Range;

/// Byte ranges of every query term inside `text`, merged and in order.
pub fn ranges(text: &str, terms: &[String]) -> Vec<Range<usize>> {
    if text.is_empty() {
        return Vec::new();
    }
    let haystack = text.to_ascii_lowercase();
    let mut found: Vec<Range<usize>> = Vec::new();
    for term in terms {
        let needle = term.to_ascii_lowercase();
        if needle.is_empty() {
            continue;
        }
        let mut from = 0;
        while let Some(offset) = haystack[from..].find(&needle) {
            let start = from + offset;
            let end = start + needle.len();
            found.push(start..end);
            // Overlaps are merged below, so step past this hit rather than
            // rescanning it from the next byte.
            from = end;
        }
    }
    found.sort_by_key(|range| range.start);

    // Overlapping terms ("ab" and "bc" in "abc") would give the run builder
    // two ranges over the same bytes; one merged range is the same picture.
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(found.len());
    for range in found {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// The query terms of one keystroke, with filters (`kind:app`, `path:...`)
/// and quotes already stripped.
pub fn terms(text: &str) -> Vec<String> {
    let filters = flint_core::query_syntax::parse(text);
    filters
        .text
        .split_whitespace()
        .filter(|term| !term.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, needle: &str) -> Vec<Range<usize>> {
        ranges(text, &[needle.to_string()])
    }

    #[test]
    fn a_hit_is_found_whatever_its_case() {
        assert_eq!(at("Flint Notes.md", "flint"), vec![0..5]);
        assert_eq!(at("flint notes.md", "FLINT"), vec![0..5]);
    }

    #[test]
    fn every_occurrence_is_marked() {
        assert_eq!(at("a/b/a", "a"), vec![0..1, 4..5]);
        assert_eq!(at("notes/notes.md", "notes"), vec![0..5, 6..11]);
    }

    #[test]
    fn a_chinese_term_is_matched_exactly() {
        assert_eq!(at("「大」模块，大屏", "大"), vec![3..6, 18..21]);
    }

    #[test]
    fn overlapping_terms_become_one_range() {
        // Two terms over the same bytes must not produce two runs.
        let ranges = ranges("abc", &["ab".into(), "bc".into()]);
        assert_eq!(ranges, vec![0..3]);
    }

    #[test]
    fn nothing_matched_is_no_ranges() {
        assert!(at("notes.md", "zzz").is_empty());
        assert!(ranges("notes.md", &[]).is_empty());
        assert!(at("notes.md", "").is_empty());
    }

    #[test]
    fn a_multi_byte_text_is_not_split_mid_character() {
        // Every range must start and end on a character boundary, or the text
        // renderer panics.
        let text = "微信读书 · 微信";
        for range in at(text, "微信") {
            assert!(text.is_char_boundary(range.start));
            assert!(text.is_char_boundary(range.end));
        }
        assert_eq!(at(text, "微信").len(), 2);
    }

    #[test]
    fn filters_and_quotes_are_not_terms() {
        assert_eq!(
            terms(r#"kind:app path:/users "annual report""#),
            vec!["annual".to_string(), "report".to_string()]
        );
        assert_eq!(terms("   "), Vec::<String>::new());
    }
}
