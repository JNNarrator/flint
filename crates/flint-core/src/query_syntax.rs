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
//! | `modified:today` / `modified:2026-12-01` / `modified:>2026-12-01` | mtime window |
//! | `size:>10mb` / `size:<500kb` | file size window |
//! | `"annual report"` | name contains this phrase |
//! | anything else | free text, searched as before |
//!
//! Unknown `key:value` pairs are treated as free text rather than errors: a
//! plugin may legitimately search for a string that contains a colon, and a
//! launcher should not argue with what was typed.
//!
//! `modified:` and `size:` are honored against real metadata: the index stores
//! each file's `(mtime, size)` (`FLNTSLB7`). Time windows are interpreted
//! against the user's **local** calendar day. "Now" and the UTC offset are
//! injected by the caller, so this module stays a pure, testable function over
//! strings and numbers - it never reads the system clock itself.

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
    /// Modification-time window, if `modified:` was given.
    pub modified: Option<ModifiedFilter>,
    /// File-size windows. All must hold, so a contradictory pair such as
    /// `size:>1mb size:<1kb` matches nothing rather than silently widening.
    pub sizes: Vec<SizeFilter>,
    /// Free text, lowercased and space-joined.
    pub text: String,
}

/// A `modified:` window. Day-aligned variants are interpreted in local time;
/// rolling variants count back from "now" in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModifiedFilter {
    /// The current local calendar day.
    Today,
    /// The last 7 days, rolling.
    Week,
    /// The last 30 days, rolling.
    Month,
    /// The last 365 days, rolling.
    Year,
    /// Exactly this local calendar day.
    On { y: i32, m: u32, d: u32 },
    /// A local calendar day strictly after this one.
    After { y: i32, m: u32, d: u32 },
    /// A local calendar day strictly before this one.
    Before { y: i32, m: u32, d: u32 },
}

impl ModifiedFilter {
    /// Does `mtime_secs` fall in this window, given the current time and the
    /// machine's UTC offset (both in seconds)? Pure: the caller supplies both.
    pub fn matches(self, mtime_secs: u64, now_secs: u64, utc_offset_secs: i32) -> bool {
        // A file cannot have been modified in the future by more than clock
        // skew; treat any future mtime as "now" so `today` still matches it.
        let mtime = mtime_secs.min(now_secs);
        match self {
            ModifiedFilter::Today => {
                local_day(mtime, utc_offset_secs) == local_day(now_secs, utc_offset_secs)
            }
            ModifiedFilter::Week => now_secs.saturating_sub(mtime) <= 7 * 86_400,
            ModifiedFilter::Month => now_secs.saturating_sub(mtime) <= 30 * 86_400,
            ModifiedFilter::Year => now_secs.saturating_sub(mtime) <= 365 * 86_400,
            ModifiedFilter::On { y, m, d } => {
                local_day(mtime, utc_offset_secs) == days_from_civil(y, m, d)
            }
            ModifiedFilter::After { y, m, d } => {
                local_day(mtime, utc_offset_secs) > days_from_civil(y, m, d)
            }
            ModifiedFilter::Before { y, m, d } => {
                local_day(mtime, utc_offset_secs) < days_from_civil(y, m, d)
            }
        }
    }
}

/// A `size:` window. `>` and `<` are the only operators - an exact byte match is
/// not something anyone types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeFilter {
    pub op: CmpOp,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Greater,
    Less,
}

impl SizeFilter {
    pub fn matches(self, size: u64) -> bool {
        match self.op {
            CmpOp::Greater => size > self.bytes,
            CmpOp::Less => size < self.bytes,
        }
    }
}

/// The local calendar day (days since the Unix epoch) of a Unix timestamp.
fn local_day(secs: u64, utc_offset_secs: i32) -> i64 {
    (secs as i64 + utc_offset_secs as i64).div_euclid(86_400)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`, valid for any `y`). Pure integer math, so it is fully
/// testable and needs no date crate.
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64; // March-based month
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146097 + doe - 719468
}

impl Filters {
    /// Whether any narrowing was asked for.
    pub fn is_filtered(&self) -> bool {
        !self.kinds.is_empty()
            || !self.path_prefixes.is_empty()
            || !self.extensions.is_empty()
            || !self.phrases.is_empty()
            || self.modified.is_some()
            || !self.sizes.is_empty()
    }

    /// Do this entry's `(mtime, size)` satisfy the metadata filters? Called by
    /// the provider after name/kind/extension filters pass. Both `now` and the
    /// UTC offset are supplied by the caller so this stays pure.
    pub fn matches_metadata(
        &self,
        size: u64,
        mtime_secs: u64,
        now_secs: u64,
        utc_offset_secs: i32,
    ) -> bool {
        if !self.sizes.iter().all(|f| f.matches(size)) {
            return false;
        }
        if let Some(modified) = self.modified {
            return modified.matches(mtime_secs, now_secs, utc_offset_secs);
        }
        true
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
                "modified" => match parse_modified(value) {
                    Some(window) => filters.modified = Some(window),
                    None => words.push(text.to_string()),
                },
                "size" => match parse_size(value) {
                    Some(window) => filters.sizes.push(window),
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

/// `today` / `week` / `month` / `year`, or `YYYY-MM-DD` with an optional
/// leading `>` / `<`. Anything else returns `None`, so the token falls back to
/// free text instead of being silently dropped.
fn parse_modified(value: &str) -> Option<ModifiedFilter> {
    let value = value.trim();
    match value.to_ascii_lowercase().as_str() {
        "today" => return Some(ModifiedFilter::Today),
        "week" => return Some(ModifiedFilter::Week),
        "month" => return Some(ModifiedFilter::Month),
        "year" => return Some(ModifiedFilter::Year),
        _ => {}
    }
    let (op, date) = if let Some(rest) = value.strip_prefix('>') {
        (Some(CmpOp::Greater), rest)
    } else if let Some(rest) = value.strip_prefix('<') {
        (Some(CmpOp::Less), rest)
    } else {
        (None, value)
    };
    let (y, m, d) = parse_date(date.trim())?;
    Some(match op {
        None => ModifiedFilter::On { y, m, d },
        Some(CmpOp::Greater) => ModifiedFilter::After { y, m, d },
        Some(_) => ModifiedFilter::Before { y, m, d },
    })
}

/// `YYYY-MM-DD`, validated into a real calendar day.
fn parse_date(value: &str) -> Option<(i32, u32, u32)> {
    let mut parts = value.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || y < 1970 {
        return None;
    }
    Some((y, m, d))
}

/// `>10mb` / `<500kb`, with `b` / `kb` / `mb` / `gb` (1024-based) or a bare
/// byte count. The operator is required: `size:10mb` is ambiguous, so it stays
/// free text.
fn parse_size(value: &str) -> Option<SizeFilter> {
    let value = value.trim();
    let (op, rest) = if let Some(rest) = value.strip_prefix('>') {
        (CmpOp::Greater, rest)
    } else {
        (CmpOp::Less, value.strip_prefix('<')?)
    };
    let rest = rest.trim().to_ascii_lowercase();
    let split = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let (number, unit) = rest.split_at(split);
    let number: f64 = number.parse().ok()?;
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    let multiplier: u64 = match unit.trim() {
        "" | "b" => 1,
        "k" | "kb" => 1024,
        "m" | "mb" => 1024 * 1024,
        "g" | "gb" => 1024 * 1024 * 1024,
        _ => return None,
    };
    Some(SizeFilter {
        op,
        bytes: (number * multiplier as f64) as u64,
    })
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

    #[test]
    fn size_parses_units_and_operators() {
        assert_eq!(
            parse("size:>10mb report").sizes,
            vec![SizeFilter {
                op: CmpOp::Greater,
                bytes: 10 * 1024 * 1024
            }]
        );
        assert_eq!(
            parse("size:<500kb").sizes,
            vec![SizeFilter {
                op: CmpOp::Less,
                bytes: 500 * 1024
            }]
        );
        // Bare bytes.
        assert_eq!(parse("size:>1000").sizes[0].bytes, 1000);
        // No operator is ambiguous: stays text.
        let filters = parse("size:10mb");
        assert!(filters.sizes.is_empty());
        assert_eq!(filters.text, "size:10mb");
        // An unknown unit is not a filter either.
        assert!(parse("size:>10zb").sizes.is_empty());
    }

    #[test]
    fn size_filters_all_must_hold() {
        // Contradictory windows match nothing rather than widening.
        let filters = parse("size:>1mb size:<1kb");
        assert_eq!(filters.sizes.len(), 2);
        assert!(!filters.matches_metadata(2 * 1024 * 1024, 0, 0, 0));
        assert!(!filters.matches_metadata(512, 0, 0, 0));
        // A consistent pair still matches.
        let filters = parse("size:>1kb size:<1mb");
        assert!(filters.matches_metadata(2 * 1024, 0, 0, 0));
        assert!(!filters.matches_metadata(2 * 1024 * 1024, 0, 0, 0));
    }

    #[test]
    fn modified_relative_windows() {
        let now = 1_800_000_000u64; // arbitrary fixed instant
        // week = last 7 days.
        assert!(
            parse("modified:week")
                .modified
                .unwrap()
                .matches(now - 86_400, now, 0)
        );
        assert!(
            !parse("modified:week")
                .modified
                .unwrap()
                .matches(now - 8 * 86_400, now, 0)
        );
        // month / year.
        assert!(
            parse("modified:month")
                .modified
                .unwrap()
                .matches(now - 29 * 86_400, now, 0)
        );
        assert!(
            parse("modified:year")
                .modified
                .unwrap()
                .matches(now - 300 * 86_400, now, 0)
        );
    }

    #[test]
    fn modified_today_uses_local_calendar_day() {
        // 2026-12-28 00:30 UTC = 2026-12-28 08:30 at UTC+8: both "today".
        let now = 1_798_417_800u64; // 2026-12-28T00:30:00Z
        let offset = 8 * 3600;
        let earlier_today = now - 3600; // 23:30 UTC prev day = 07:30 local same day
        let yesterday_local = now - 12 * 3600; // 12:30 local *previous* day
        let today = parse("modified:today").modified.unwrap();
        assert!(today.matches(earlier_today, now, offset));
        assert!(!today.matches(yesterday_local, now, offset));
    }

    #[test]
    fn modified_explicit_dates() {
        // 2026-12-28 is 20_750-ish days after the epoch; just check the three
        // operators agree on ordering for a fixed mtime on that day.
        let day = days_from_civil(2026, 12, 28) * 86_400;
        let mtime = (day + 3600) as u64;
        let now = mtime + 86_400;
        assert!(
            parse("modified:2026-12-28")
                .modified
                .unwrap()
                .matches(mtime, now, 0)
        );
        assert!(
            parse("modified:>2026-12-27")
                .modified
                .unwrap()
                .matches(mtime, now, 0)
        );
        assert!(
            !parse("modified:<2026-12-27")
                .modified
                .unwrap()
                .matches(mtime, now, 0)
        );
        assert!(
            parse("modified:<2026-12-29")
                .modified
                .unwrap()
                .matches(mtime, now, 0)
        );
    }

    #[test]
    fn days_from_civil_known_values() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1970, 1, 2), 1);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        assert_eq!(days_from_civil(2026, 12, 28), 20_815);
    }
}
