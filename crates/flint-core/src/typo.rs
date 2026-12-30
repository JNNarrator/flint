//! Typo tolerance for the name side of a search.
//!
//! Only a search that finds nothing is examined: the words of the query that
//! matched nothing on their own are replaced by the words that exist and are
//! nearest to them, and the search is run again with those replacements. A
//! search that already has results costs nothing - this is a second look, not
//! a first one, so a query that matches anything is left exactly as typed.
//!
//! "Near" is measured in edits (a letter changed, added, dropped, or two
//! neighbours swapped): one edit for words of four letters or more, two for
//! words of eight or more. Shorter words are too ambiguous to guess.
//!
//! The module is deliberately pure - no index, no IO. It is given the words
//! the search could have matched and decides what the search *would* have
//! matched had one letter been different. The provider turns that into a
//! second query and answers from its own index.

use rustc_hash::FxHashMap;

/// A word of the query that was replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Correction {
    /// The word that found nothing, in lower case.
    pub typed: String,
    /// Existing words used instead, most common first.
    pub used: Vec<String>,
    /// The word was not misspelt: it is no word's beginning, and was found
    /// inside other words. Every word that holds it is searched for, and
    /// `used` names the most common of them.
    pub inside: bool,
}

/// The distance between `typed` and `word`, or `None` when the pair is too
/// far apart to be a misspelling: one edit for four letters or more, two for
/// eight or more.
fn edit_distance_ok(typed: &str, word: &str) -> Option<usize> {
    let limit = if typed.len() >= 8 { 2 } else { 1 };
    // A word more than two letters away cannot be within the limit.
    if word.len() + 2 < typed.len() || typed.len() + 2 < word.len() {
        return None;
    }
    let d = damerau_levenshtein(typed.as_bytes(), word.as_bytes());
    (d <= limit).then_some(d)
}

/// The full Damerau-Levenshtein distance between two byte strings, including
/// adjacent transposition. The words here are short (names and stems), so the
/// O(n*m) table is cheap and the code stays obvious.
pub fn damerau_levenshtein(a: &[u8], b: &[u8]) -> usize {
    let (n, m) = (a.len(), b.len());
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    // Rows are reused across the outer loop; `prev` is row i-1, `curr` is
    // row i. The transposition check reads row i-2 through `prev2`.
    let mut prev2 = vec![0usize; m + 1];
    let mut prev = vec![0usize; m + 1];
    let mut curr = vec![0usize; m + 1];
    // Row 0 is the identity for a pure insertion: the distance to an empty
    // string is the other string's length.
    for (j, cell) in prev.iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        curr[0] = i;
        for j in 1..=m {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            let substitution = prev[j - 1] + cost;
            let deletion = prev[j] + 1;
            let insertion = curr[j - 1] + 1;
            let mut best = substitution.min(deletion).min(insertion);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            curr[j] = best;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[m]
}

/// Split a name into the words a search could have been about: runs of
/// ASCII letters and digits. Dots, dashes and the rest are separators -
/// `report.pdf` gives `report` and `pdf`.
fn words_of(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            current.extend(ch.to_lowercase());
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// A frequency-sorted vocabulary: every word the searched corpus contains,
/// with how often it occurs. Used to rank the replacements and to decide
/// whether a near candidate is a real word or just another misspelling.
pub struct Dictionary {
    words: Vec<String>,
    counts: FxHashMap<String, u64>,
}

impl Dictionary {
    /// Build the vocabulary from every name the corpus can hold. The names
    /// are scanned once; for a full-disk index this is the same pass the
    /// name index itself already makes.
    pub fn new<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        let mut counts: FxHashMap<String, u64> = FxHashMap::default();
        for name in names {
            for word in words_of(name) {
                *counts.entry(word).or_insert(0) += 1;
            }
        }
        let mut words: Vec<String> = counts.keys().cloned().collect();
        // Most common first; ties go by word order so the answer is stable.
        words.sort_by(|a, b| {
            counts[b]
                .cmp(&counts[a])
                .then_with(|| a.as_str().cmp(b.as_str()))
        });
        Self { words, counts }
    }

    /// Every word, most common first.
    pub fn words(&self) -> &[String] {
        &self.words
    }

    /// How often a word occurs. Zero for a word the corpus never holds.
    pub fn count(&self, word: &str) -> u64 {
        self.counts.get(word).copied().unwrap_or(0)
    }

    /// Does any word of the vocabulary start with `prefix`?
    pub fn starts_with(&self, prefix: &str) -> bool {
        self.words.iter().any(|word| word.starts_with(prefix))
    }

    /// Is `word` a whole word of the vocabulary, or does it appear inside
    /// one (as `accountbalance` appears in `fetchaccountbalance`)?
    pub fn inside_word(&self, word: &str) -> bool {
        self.words.iter().any(|candidate| candidate.contains(word))
    }
}

/// The replacements for one word of a query that found nothing.
fn correct_one(typed: &str, dictionary: &Dictionary) -> Option<Correction> {
    // Too short to guess, or already a word the corpus holds: leave it.
    if typed.len() < 4 || dictionary.count(typed) > 0 {
        return None;
    }

    // A prefix of something: `reciev` is on its way to `receive`. The
    // replacement is the closest whole word that starts with it.
    if dictionary.starts_with(typed) {
        let mut used = dictionary
            .words
            .iter()
            .filter(|word| word.starts_with(typed))
            .cloned()
            .collect::<Vec<_>>();
        used.truncate(3);
        return Some(Correction {
            typed: typed.to_string(),
            used,
            inside: false,
        });
    }

    // Found inside other words but nowhere at the front: the spelling is
    // right, the *search* is the problem. Search the containing words.
    if dictionary.inside_word(typed) {
        let used = dictionary
            .words
            .iter()
            .filter(|word| word.contains(typed))
            .take(1)
            .cloned()
            .collect();
        return Some(Correction {
            typed: typed.to_string(),
            used,
            inside: true,
        });
    }

    // A misspelling: the nearest words that exist. Ties are broken by how
    // often they occur - a rare near word is usually another misspelling.
    let mut candidates: Vec<(usize, u64, String)> = dictionary
        .words
        .iter()
        .filter_map(|word| {
            edit_distance_ok(typed, word).map(|d| (d, dictionary.count(word), word.clone()))
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

    // The best one sets the bar: a near word that is four times rarer is
    // dropped, because it is more likely itself the mistake.
    let best = candidates[0].1;
    let floor = best / 4;
    let mut used = candidates
        .into_iter()
        .filter(|(_, count, _)| *count >= floor)
        .map(|(_, _, word)| word)
        .take(3)
        .collect::<Vec<_>>();
    used.truncate(3);
    (!used.is_empty()).then(|| Correction {
        typed: typed.to_string(),
        used,
        inside: false,
    })
}

/// Correct the words of a query that found nothing. Returns one entry per
/// word that found nothing and has a replacement; the caller replaces those
/// words in the query and searches again.
///
/// `typed_words` must be the words of the search in order, lower-cased and
/// already split the way the search splits them. Words that found something
/// are skipped: an empty search can be empty because the words never occur
/// together, and correcting those words would be wrong.
pub fn correct_query(typed_words: &[String], dictionary: &Dictionary) -> Vec<Correction> {
    typed_words
        .iter()
        .filter_map(|word| correct_one(word, dictionary))
        .collect()
}

/// A word of the query was replaced. Used to render the "did you mean" line.
pub fn rewrite(query: &str, corrections: &[Correction]) -> String {
    let mut out = query.to_string();
    for correction in corrections {
        let replacement = match correction.used.first() {
            Some(word) => word,
            None => continue,
        };
        out = out.replace(&correction.typed, replacement);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dictionary(names: &[&str]) -> Dictionary {
        Dictionary::new(names.iter().copied())
    }

    #[test]
    fn a_word_that_found_nothing_is_corrected_to_the_nearest_existing_one() {
        let dict = dictionary(&["receive.md", "receipt.pdf"]);
        let corrections = correct_query(&["recieve".to_string()], &dict);
        assert_eq!(corrections.len(), 1);
        assert_eq!(corrections[0].typed, "recieve");
        assert!(corrections[0].used.contains(&"receive".to_string()));
    }

    #[test]
    fn a_prefix_of_a_word_is_completed_not_guessed() {
        let dict = dictionary(&["receive.md", "receipt.pdf"]);
        // `receiv` is `receive` cut short, so the prefix branch answers.
        let corrections = correct_query(&["receiv".to_string()], &dict);
        assert_eq!(corrections.len(), 1);
        assert_eq!(corrections[0].typed, "receiv");
        assert!(corrections[0].used.contains(&"receive".to_string()));
        assert!(!corrections[0].inside);

        // `recieve` has the two letters swapped, not cut short: the near-spelling
        // branch answers instead.
        let corrections = correct_query(&["recieve".to_string()], &dict);
        assert_eq!(corrections.len(), 1);
        assert!(corrections[0].used.contains(&"receive".to_string()));
        assert!(!corrections[0].inside);
    }

    #[test]
    fn a_word_inside_other_words_is_marked_inside_not_misspelt() {
        let dict = dictionary(&["fetchAccountBalance.rs", "balance.md"]);
        let corrections = correct_query(&["accountbalance".to_string()], &dict);
        assert_eq!(corrections.len(), 1);
        assert!(corrections[0].inside, "the spelling is right");
        assert!(
            corrections[0]
                .used
                .contains(&"fetchaccountbalance".to_string())
        );
    }

    #[test]
    fn words_that_found_something_are_left_alone() {
        // An empty search is not always a misspelling: `annual report` can
        // be empty because the words never occur together.
        let dict = dictionary(&["annual.md", "report.pdf"]);
        let corrections = correct_query(&["annual".to_string(), "report".to_string()], &dict);
        assert!(corrections.is_empty(), "both words exist");
    }

    #[test]
    fn short_words_are_never_guessed() {
        let dict = dictionary(&["receipt.md"]);
        let corrections = correct_query(&["rec".to_string()], &dict);
        assert!(corrections.is_empty(), "too short to guess");
    }

    #[test]
    fn a_rare_near_word_is_dropped() {
        // `receive` is common; `rereceive` is not a real word.
        let dict = dictionary(&["receive.md", "rereceive.txt"]);
        let corrections = correct_query(&["recieve".to_string()], &dict);
        assert_eq!(corrections.len(), 1);
        assert!(corrections[0].used.contains(&"receive".to_string()));
        assert!(!corrections[0].used.contains(&"rereceive".to_string()));
    }

    #[test]
    fn transposition_counts_as_one_edit() {
        // Two neighbours swapped: one edit.
        assert_eq!(damerau_levenshtein(b"abcd", b"abdc"), 1);
        assert_eq!(damerau_levenshtein(b"recieve", b"receive"), 1);
        assert_eq!(damerau_levenshtein(b"abcd", b"abcd"), 0);
    }

    #[test]
    fn the_rewrite_puts_the_replacement_in_place() {
        let corrections = vec![Correction {
            typed: "recieve".to_string(),
            used: vec!["receive".to_string()],
            inside: false,
        }];
        assert_eq!(rewrite("recieve report", &corrections), "receive report");
    }
}
