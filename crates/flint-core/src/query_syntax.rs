//! The small query language the file provider understands.
//!
//! Everything here is a pure function over a string: no index, no IO. That
//! keeps the grammar testable on its own, and lets the provider stay a thin
//! adapter over `SlabIndex`.
//!
//! Grammar (all tokens optional, any order):
//!
//! | token | meaning |
//! | --- | --- |
//! | `kind:app` / `kind:file` / `kind:folder` | keep one kind; repeatable |
//! | `path:~/Downloads` | parent directory starts with this prefix |
//! | `ext:pdf` or `.pdf` | name ends with this extension |
//! | `"annual report"` | name contains this phrase |
//! | anything else | free text, searched as before |
//!
//! Unknown `key:value` pairs are treated as free text rather than errors: a
//! plugin may legitimately search for a string that contains a colon, and a
//! launcher should not argue with what was typed.
//!
//! `modified:` and `size:` are deliberately **not** here. They are useful, but
//! the index stores neither mtime nor size (the scan never calls `metadata`,
//! which is what keeps a full-disk walk cheap). Parsing them without honoring
//! them would silently return unfiltered results, which is worse than not
//! offering the syntax at all.

use crate::Kind;

/// What the user asked to narrow by, plus the text left to search for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    pub kinds: Vec<Kind>,
    /// Lowercase directory prefixes, compared against the parent path.
    pub path_prefixes: Vec<String>,
    /// Lowercase extensions, without the dot.
    pub extensions: Vec<String>,
    /// Lowercase phrases, each of which must appear in the name.
    pub phrases: Vec<String>,
    /// Free text, lowercased and space-joined.
    pub text: String,
}

impl Filters {
    /// Whether any narrowing was asked for.
    pub fn is_filtered(&self) -> bool {
        !self.kinds.is_empty()
            || !self.path_prefixes.is_empty()
            || !self.extensions.is_empty()
            || !self.phrases.is_empty()
    }

    /// Replace a leading `~` in path prefixes with the user's home directory.
    ///
    /// The parser stays pure: it does not know where home is, and should not.
    pub fn expand_home(&mut self, home: &str) {
        let home = home.trim_end_matches('/');
        for prefix in &mut self.path_prefixes {
            if let Some(rest) = prefix.strip_prefix('~') {
                // Prefixes are compared folded, so the home directory must be
                // folded too - macOS hands it over as `/Users/Name`.
                *prefix = format!("{home}{rest}").to_ascii_lowercase();
            }
        }
    }

    /// Does one entry survive the filters?
    ///
    /// `dir` is the containing directory (not the full path), already in the
    /// same case as the user's input is compared against - both sides are
    /// folded here.
    pub fn matches(&self, kind: Kind, name: &str, dir: &str) -> bool {
        if !self.kinds.is_empty() && !self.kinds.contains(&kind) {
            return false;
        }
        if !self.extensions.is_empty() {
            let extension = name.rsplit_once('.').map(|(_, ext)| ext);
            if !extension.is_some_and(|ext| {
                self.extensions
                    .iter()
                    .any(|wanted| ext.eq_ignore_ascii_case(wanted))
            }) {
                return false;
            }
        }
        if !self.path_prefixes.is_empty() {
            let dir = dir.to_ascii_lowercase();
            if !self
                .path_prefixes
                .iter()
                .any(|prefix| dir.starts_with(prefix))
            {
                return false;
            }
        }
        if !self.phrases.is_empty() {
            let name = name.to_ascii_lowercase();
            if !self.phrases.iter().all(|phrase| name.contains(phrase)) {
                return false;
            }
        }
        true
    }
}

/// Parse one query into filters and free text.
pub fn parse(input: &str) -> Filters {
    let mut filters = Filters::default();
    let mut words: Vec<String> = Vec::new();

    for token in tokens(input) {
        if token.quoted {
            let phrase = token.text.trim().to_lowercase();
            if !phrase.is_empty() {
                filters.phrases.push(phrase.clone());
                words.push(phrase);
            }
            continue;
        }

        let text = token.text.as_str();
        if let Some((key, value)) = text.split_once(':') {
            let value = value.trim();
            match key.to_ascii_lowercase().as_str() {
                "kind" => {
                    if let Some(kind) = kind_of(value) {
                        if !filters.kinds.contains(&kind) {
                            filters.kinds.push(kind);
                        }
                    } else {
                        words.push(text.to_string());
                    }
                }
                "path" if !value.is_empty() => {
                    filters.path_prefixes.push(value.to_lowercase());
                }
                "ext" => match extension(value) {
                    Some(extension) => filters.extensions.push(extension),
                    None => words.push(text.to_string()),
                },
                _ => words.push(text.to_string()),
            }
            continue;
        }

        if let Some(extension) = text.strip_prefix('.').and_then(extension) {
            filters.extensions.push(extension);
            continue;
        }

        words.push(text.to_string());
    }

    // Free text is folded here so `Filters` has one case convention: the
    // provider hands the same string to `SlabIndex`, which searches folded.
    filters.text = words.join(" ").to_ascii_lowercase();
    filters
}

struct Token {
    text: String,
    /// Quoted tokens are phrases: they must appear verbatim, not as loose
    /// words the ranker may match in any order.
    quoted: bool,
}

fn tokens(input: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;

    for ch in input.chars() {
        match ch {
            '"' => {
                if in_quote {
                    out.push(Token {
                        text: std::mem::take(&mut current),
                        quoted: true,
                    });
                    in_quote = false;
                } else {
                    if !current.is_empty() {
                        out.push(Token {
                            text: std::mem::take(&mut current),
                            quoted: false,
                        });
                    }
                    in_quote = true;
                }
            }
            ch if ch.is_whitespace() && !in_quote => {
                if !current.is_empty() {
                    out.push(Token {
                        text: std::mem::take(&mut current),
                        quoted: false,
                    });
                }
            }
            ch => current.push(ch),
        }
    }
    // An unclosed quote is not an error: the rest of the input is the phrase.
    if !current.is_empty() {
        out.push(Token {
            text: current,
            quoted: in_quote,
        });
    }
    out
}

fn kind_of(value: &str) -> Option<Kind> {
    match value.to_ascii_lowercase().as_str() {
        "app" | "apps" | "application" | "applications" => Some(Kind::App),
        "file" | "files" | "doc" | "docs" | "document" | "documents" => Some(Kind::File),
        "folder" | "folders" | "dir" | "dirs" | "directory" | "directories" => Some(Kind::Dir),
        _ => None,
    }
}

fn extension(value: &str) -> Option<String> {
    let value = value.trim().trim_start_matches('.');
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(value.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_untouched() {
        let filters = parse("visual studio");
        assert_eq!(filters.text, "visual studio");
        assert!(!filters.is_filtered());
    }

    #[test]
    fn kind_narrows_to_one_type() {
        let filters = parse("kind:app chrome");
        assert_eq!(filters.kinds, vec![Kind::App]);
        assert_eq!(filters.text, "chrome");
        assert!(filters.matches(Kind::App, "Google Chrome.app", "/Applications"));
        assert!(!filters.matches(Kind::File, "chrome.txt", "/Applications"));
    }

    #[test]
    fn kind_accepts_the_words_people_type() {
        for value in ["kind:folder", "kind:dir", "kind:directory"] {
            assert_eq!(parse(value).kinds, vec![Kind::Dir], "{value}");
        }
        for value in ["kind:doc", "kind:document", "kind:file"] {
            assert_eq!(parse(value).kinds, vec![Kind::File], "{value}");
        }
    }

    #[test]
    fn path_prefix_is_a_directory_prefix() {
        let filters = parse("path:~/downloads invoice");
        assert_eq!(filters.path_prefixes, vec!["~/downloads"]);
        assert_eq!(filters.text, "invoice");
        assert!(filters.matches(Kind::File, "a.pdf", "~/Downloads/2026"));
        assert!(!filters.matches(Kind::File, "a.pdf", "~/Documents"));
    }

    #[test]
    fn extension_can_be_written_two_ways() {
        assert_eq!(parse("ext:pdf report").extensions, vec!["pdf"]);
        assert_eq!(parse("report .PDF").extensions, vec!["pdf"]);
        let filters = parse(".pdf");
        assert_eq!(filters.extensions, vec!["pdf"]);
        assert!(filters.text.is_empty());
        assert!(filters.matches(Kind::File, "Q1.PDF", "/tmp"));
        assert!(!filters.matches(Kind::File, "Q1.pdf.txt", "/tmp"));
    }

    #[test]
    fn a_quoted_phrase_is_searched_as_a_phrase() {
        let filters = parse("\"annual report\" q1");
        assert_eq!(filters.phrases, vec!["annual report"]);
        assert_eq!(filters.text, "annual report q1");
        assert!(filters.matches(Kind::File, "Annual Report 2026.md", "/tmp"));
        assert!(!filters.matches(Kind::File, "annual.txt", "/tmp"));
    }

    #[test]
    fn home_expands_in_path_prefixes() {
        let mut filters = parse("path:~/Downloads invoice");
        filters.expand_home("/Users/me");
        assert_eq!(filters.path_prefixes, vec!["/users/me/downloads"]);
        assert!(filters.matches(Kind::File, "a.pdf", "/Users/me/Downloads/2026"));
    }

    #[test]
    fn an_unknown_key_is_just_text() {
        let filters = parse("foo:bar");
        assert_eq!(filters.text, "foo:bar");
        assert!(!filters.is_filtered());
    }

    #[test]
    fn a_windows_path_is_not_a_filter() {
        // `C:` is not one of ours, so the token survives as text.
        let filters = parse(r"C:\Users\me\notes.txt");
        assert_eq!(filters.text, r"c:\users\me\notes.txt");
        assert!(!filters.is_filtered());
    }

    #[test]
    fn filters_combine() {
        let filters = parse("kind:file path:/users/me .md \"weekly\"");
        assert_eq!(filters.kinds, vec![Kind::File]);
        assert_eq!(filters.path_prefixes, vec!["/users/me"]);
        assert_eq!(filters.extensions, vec!["md"]);
        assert_eq!(filters.phrases, vec!["weekly"]);
        assert_eq!(filters.text, "weekly");
        assert!(filters.matches(Kind::File, "Weekly Notes.md", "/Users/me/work"));
        assert!(!filters.matches(Kind::File, "Weekly Notes.md", "/Users/other"));
    }

    #[test]
    fn an_unclosed_quote_is_the_rest_of_the_input() {
        let filters = parse("\"annual report");
        assert_eq!(filters.phrases, vec!["annual report"]);
    }

    #[test]
    fn empty_input_is_empty() {
        assert_eq!(parse("   "), Filters::default());
    }
}
