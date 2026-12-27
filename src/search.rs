//! Find / Replace engine over the document rope (char offsets in, char
//! offsets out). Matching streams through the rope's chunks, so searching
//! a large document never copies it.

use ropey::Rope;

use crate::cancel::CancelFlag;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub wrap_around: bool,
    pub use_regex: bool,
}

/// Build the compiled regex for `query` under `opts`. Returns `Err` when
/// the pattern is syntactically invalid or exceeds the regex size limit.
pub fn compile_regex(query: &str, opts: &FindOptions) -> Result<regex::Regex, String> {
    let pattern = if opts.whole_word {
        format!(r"\b(?:{query})\b")
    } else {
        query.to_owned()
    };
    regex::RegexBuilder::new(&pattern)
        .case_insensitive(!opts.case_sensitive)
        .multi_line(true)
        .build()
        .map_err(|e| e.to_string())
}

/// Validate a search query for the UI counter (only regex mode can fail).
pub fn validate_query(query: &str, opts: &FindOptions) -> Result<(), String> {
    if !opts.use_regex || query.is_empty() {
        return Ok(());
    }
    compile_regex(query, opts).map(|_| ())
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Knuth-Morris-Pratt over the folded text. A char can lowercase to
/// several chars (e.g. 'İ' -> "i\u{0307}"), so each needle position
/// remembers which original char it came from; a match must start and end
/// on original char boundaries.
struct Matcher<'a> {
    text: &'a Rope,
    whole_word: bool,
    needle: Vec<char>,
    /// Longest proper prefix that is also a suffix, per needle length.
    fallback: Vec<usize>,
    /// Needle chars currently matched.
    matched: usize,
    /// Original index and "first of its expansion" for the last
    /// `needle.len()` folded chars, as a ring.
    recent: Vec<(usize, bool)>,
    ring_at: usize,
    out: Vec<(usize, usize)>,
}

impl<'a> Matcher<'a> {
    fn new(text: &'a Rope, needle: Vec<char>, whole_word: bool) -> Self {
        let mut fallback = vec![0usize; needle.len()];
        let mut len = 0;
        for i in 1..needle.len() {
            while len > 0 && needle[len] != needle[i] {
                len = fallback[len - 1];
            }
            if needle[len] == needle[i] {
                len += 1;
            }
            fallback[i] = len;
        }
        Self {
            text,
            whole_word,
            recent: vec![(0, false); needle.len()],
            needle,
            fallback,
            matched: 0,
            ring_at: 0,
            out: Vec::new(),
        }
    }

    #[inline]
    fn push(&mut self, c: char, index: usize, first: bool, last: bool) {
        // Most text matches nothing; `recent` only has to cover the
        // unbroken run that a match is made of.
        if self.matched == 0 && self.needle[0] != c {
            return;
        }
        self.recent[self.ring_at] = (index, first);
        self.ring_at += 1;
        if self.ring_at == self.recent.len() {
            self.ring_at = 0;
        }
        while self.matched > 0 && self.needle[self.matched] != c {
            self.matched = self.fallback[self.matched - 1];
        }
        if self.needle[self.matched] == c {
            self.matched += 1;
        }
        if self.matched < self.needle.len() {
            return;
        }
        // The slot about to be overwritten holds the match's first char.
        let (start, starts_char) = self.recent[self.ring_at];
        let end = index + 1;
        if starts_char && last && (!self.whole_word || self.is_whole_word(start, end)) {
            self.out.push((start, end));
            self.matched = 0;
        } else {
            self.matched = self.fallback[self.matched - 1];
        }
    }

    fn is_whole_word(&self, start: usize, end: usize) -> bool {
        let word_at = |i: usize| self.text.get_char(i).is_some_and(is_word_char);
        !start.checked_sub(1).is_some_and(word_at) && !word_at(end)
    }
}

/// All non-overlapping matches as char ranges `[start, end)`.
pub fn find_all(text: &Rope, query: &str, opts: &FindOptions) -> Vec<(usize, usize)> {
    find_all_cancellable(text, query, opts, &CancelFlag::default()).unwrap_or_default()
}

/// Like [`find_all`], but returns `None` once `cancel` is set.
pub fn find_all_cancellable(
    text: &Rope,
    query: &str,
    opts: &FindOptions,
    cancel: &CancelFlag,
) -> Option<Vec<(usize, usize)>> {
    if query.is_empty() {
        return Some(Vec::new());
    }
    if opts.use_regex {
        return find_all_regex_cancellable(text, query, opts, cancel);
    }
    let needle: Vec<char> = if opts.case_sensitive {
        query.chars().collect()
    } else {
        query.chars().flat_map(char::to_lowercase).collect()
    };
    if needle.is_empty() {
        return Some(Vec::new());
    }
    let mut matcher = Matcher::new(text, needle, opts.whole_word);
    let mut index = 0usize;
    for chunk in text.chunks() {
        if cancel.is_cancelled() {
            return None;
        }
        for c in chunk.chars() {
            if opts.case_sensitive {
                matcher.push(c, index, true, true);
            } else if c.is_ascii() {
                matcher.push(c.to_ascii_lowercase(), index, true, true);
            } else {
                let folded = c.to_lowercase();
                let last = folded.len() - 1;
                for (i, lc) in folded.enumerate() {
                    matcher.push(lc, index, i == 0, i == last);
                }
            }
            index += 1;
        }
    }
    Some(matcher.out)
}

fn find_all_regex_cancellable(
    text: &Rope,
    query: &str,
    opts: &FindOptions,
    cancel: &CancelFlag,
) -> Option<Vec<(usize, usize)>> {
    let Ok(re) = compile_regex(query, opts) else {
        return Some(Vec::new());
    };
    if cancel.is_cancelled() {
        return None;
    }
    let mut out = Vec::new();
    // Single contiguous slice when the rope is small enough, otherwise
    // materialize per chunk-safe string. `regex` needs contiguous `&str`.
    if let Some(s) = text.slice(..).as_str() {
        for m in re.find_iter(s) {
            if cancel.is_cancelled() {
                return None;
            }
            // Skip zero-width matches so Replace All / stepping cannot
            // spin in place on patterns like `^` or `a*`.
            if m.start() == m.end() {
                continue;
            }
            out.push((text.byte_to_char(m.start()), text.byte_to_char(m.end())));
        }
    } else {
        let owned = text.to_string();
        for m in re.find_iter(&owned) {
            if cancel.is_cancelled() {
                return None;
            }
            if m.start() == m.end() {
                continue;
            }
            out.push((text.byte_to_char(m.start()), text.byte_to_char(m.end())));
        }
    }
    Some(out)
}

/// Index into `matches` of the next match at or after `from_char`
/// (strictly after `from_char` when `from_char` is a match start is the
/// caller's choice — here: first match with start > from_char, falling
/// back to the first match overall when wrapping).
pub fn find_next(
    matches: &[(usize, usize)],
    from_char: usize,
    opts: &FindOptions,
) -> Option<usize> {
    let idx = matches.partition_point(|(s, _)| *s <= from_char);
    if idx < matches.len() {
        return Some(idx);
    }
    (opts.wrap_around && !matches.is_empty()).then_some(0)
}

pub fn find_previous(
    matches: &[(usize, usize)],
    from_char: usize,
    opts: &FindOptions,
) -> Option<usize> {
    let before = matches.partition_point(|(s, _)| *s < from_char);
    if before > 0 {
        return Some(before - 1);
    }
    (opts.wrap_around && !matches.is_empty()).then(|| matches.len() - 1)
}

/// The match the counter points at for a caret position: the first one
/// ending after it, else the first overall.
pub fn current_match(matches: &[(usize, usize)], cursor: usize) -> Option<usize> {
    let idx = matches.partition_point(|(_, e)| *e <= cursor);
    if idx < matches.len() {
        Some(idx)
    } else {
        (!matches.is_empty()).then_some(0)
    }
}

/// Expand `replacement` for a single matched slice (`$1`, `$0`, etc.
/// in regex mode; verbatim otherwise).
pub fn expand_replacement(
    matched_text: &str,
    query: &str,
    replacement: &str,
    opts: &FindOptions,
) -> String {
    if !opts.use_regex {
        return replacement.to_owned();
    }
    let Ok(re) = compile_regex(query, opts) else {
        return replacement.to_owned();
    };
    match re.captures(matched_text) {
        Some(caps) => {
            let mut dst = String::new();
            caps.expand(replacement, &mut dst);
            dst
        }
        None => replacement.to_owned(),
    }
}

/// `text` with every match replaced. `matches` must come from
/// [`find_all`] on the same text; unchanged parts stay shared with it.
pub fn replaced(text: &Rope, matches: &[(usize, usize)], replacement: &str) -> Rope {
    let mut out = text.clone();
    for &(start, end) in matches.iter().rev() {
        out.remove(start..end);
        out.insert(start, replacement);
    }
    out
}

/// Like [`replaced`], expanding regex capture groups (`$1`, `$0`, ...)
/// when `opts.use_regex` is enabled.
pub fn replaced_with_opts(
    text: &Rope,
    matches: &[(usize, usize)],
    query: &str,
    replacement: &str,
    opts: &FindOptions,
) -> (Rope, usize) {
    if !opts.use_regex {
        let caret = matches
            .first()
            .map(|&(s, _)| s + replacement.chars().count())
            .unwrap_or(0);
        return (replaced(text, matches, replacement), caret);
    }
    let Ok(re) = compile_regex(query, opts) else {
        return (text.clone(), 0);
    };
    let mut out = text.clone();
    let mut first_caret = 0usize;
    for (idx, &(start, end)) in matches.iter().enumerate().rev() {
        let slice = out.slice(start..end).to_string();
        let expanded = match re.captures(&slice) {
            Some(caps) => {
                let mut dst = String::new();
                caps.expand(replacement, &mut dst);
                dst
            }
            None => replacement.to_owned(),
        };
        if idx == 0 {
            first_caret = start + expanded.chars().count();
        }
        out.remove(start..end);
        out.insert(start, &expanded);
    }
    (out, first_caret)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str, query: &str, opts: &FindOptions) -> Vec<(usize, usize)> {
        find_all(&Rope::from_str(text), query, opts)
    }

    #[test]
    fn find_case_and_whole_word() {
        let text = "Cat cat scatter CAT";
        let ci = find(text, "cat", &FindOptions::default());
        assert_eq!(ci.len(), 4);
        let cs = find(
            text,
            "cat",
            &FindOptions {
                case_sensitive: true,
                ..Default::default()
            },
        );
        // "cat" standalone plus the "cat" inside "s[cat]ter".
        assert_eq!(cs, vec![(4, 7), (9, 12)]);
        let ww = find(
            text,
            "cat",
            &FindOptions {
                whole_word: true,
                ..Default::default()
            },
        );
        // Cat, cat, CAT (case-insensitive whole words), not "s[cat]ter".
        assert_eq!(ww.len(), 3);
    }

    #[test]
    fn next_prev_wrap() {
        let m = vec![(0, 2), (5, 7), (10, 12)];
        let wrap = FindOptions {
            wrap_around: true,
            ..Default::default()
        };
        assert_eq!(find_next(&m, 0, &wrap), Some(1));
        assert_eq!(find_next(&m, 10, &wrap), Some(0));
        assert_eq!(find_previous(&m, 0, &wrap), Some(2));
        assert_eq!(find_previous(&m, 5, &wrap), Some(0));
        let nowrap = FindOptions::default();
        assert_eq!(find_next(&m, 10, &nowrap), None);
        assert_eq!(find_previous(&m, 0, &nowrap), None);
        assert_eq!(find_next(&[], 0, &wrap), None);
        assert_eq!(find_previous(&[], 0, &wrap), None);
    }

    #[test]
    fn current_match_is_the_first_ending_after_the_caret() {
        let m = vec![(0, 2), (5, 7)];
        assert_eq!(current_match(&m, 1), Some(0));
        assert_eq!(current_match(&m, 2), Some(1));
        assert_eq!(current_match(&m, 9), Some(0));
        assert_eq!(current_match(&[], 0), None);
    }

    #[test]
    fn replaced_swaps_every_match() {
        let text = Rope::from_str("a a a");
        let matches = find_all(&text, "a", &FindOptions::default());
        assert_eq!(matches.len(), 3);
        assert_eq!(replaced(&text, &matches, "bb"), "bb bb bb");
        assert_eq!(text, "a a a", "the source is untouched");
    }

    #[test]
    fn find_case_insensitive_expanded_chars() {
        let opts = FindOptions::default(); // case-insensitive
        // 'İ' (U+0130) lowercases to 'i' + U+0307 (two chars); match
        // indices must map back to original char indices.
        assert_eq!(find("İİa", "a", &opts), vec![(2, 3)]);
        // Match at EOF: mapping back must not index past the haystack.
        assert_eq!(find("İa", "a", &opts), vec![(1, 2)]);
        assert_eq!(find("aİ", "a", &opts), vec![(0, 1)]);
        // A match ending mid-expansion ("i" inside 'İ') is not aligned
        // to an original char boundary and is skipped...
        assert!(find("İ", "i", &opts).is_empty());
        // ...while the full expansion matches the whole original char.
        assert_eq!(find("İ", "i\u{0307}", &opts), vec![(0, 1)]);
    }

    /// Reference implementation: try every start, skip past each match.
    fn naive(text: &str, query: &str, whole_word: bool) -> Vec<(usize, usize)> {
        let hay: Vec<char> = text.chars().collect();
        let needle: Vec<char> = query.chars().collect();
        let word = |i: usize| hay.get(i).copied().is_some_and(is_word_char);
        let (mut out, mut i) = (Vec::new(), 0);
        while i + needle.len() <= hay.len() {
            let end = i + needle.len();
            let whole = !whole_word || !((i > 0 && word(i - 1)) || word(end));
            if hay[i..end] == needle[..] && whole {
                out.push((i, end));
                i = end;
            } else {
                i += 1;
            }
        }
        out
    }

    #[test]
    fn self_overlapping_needles_match_a_plain_scan_across_chunks() {
        // Long enough for many rope chunks, with near-misses throughout.
        let text = "aab aabaab ababa aaaa abab_ba aba ".repeat(300);
        for query in ["a", "aa", "aab", "aba", "abab", "aabaab", "aaaa ", "zz"] {
            for whole_word in [false, true] {
                let opts = FindOptions {
                    case_sensitive: true,
                    whole_word,
                    ..Default::default()
                };
                assert_eq!(
                    find(&text, query, &opts),
                    naive(&text, query, whole_word),
                    "query {query:?}, whole word {whole_word}"
                );
            }
        }
    }

    #[test]
    fn a_cancelled_search_returns_nothing() {
        let owner = crate::cancel::CancelOnDrop::default();
        let flag = owner.flag();
        let text = Rope::from_str("abc");
        let opts = FindOptions::default();
        assert!(find_all_cancellable(&text, "b", &opts, &flag).is_some());
        drop(owner);
        assert!(find_all_cancellable(&text, "b", &opts, &flag).is_none());
    }

    #[test]
    fn regex_search_options_and_capture_replace() {
        let text = Rope::from_str("foo12 bar34\nFOO56");
        let opts = FindOptions {
            use_regex: true,
            ..Default::default()
        };
        assert_eq!(find_all(&text, r"foo(\d+)", &opts), vec![(0, 5), (12, 17)]);

        let cs = FindOptions {
            case_sensitive: true,
            use_regex: true,
            ..Default::default()
        };
        assert_eq!(find_all(&text, r"foo(\d+)", &cs), vec![(0, 5)]);

        let ww = FindOptions {
            whole_word: true,
            use_regex: true,
            ..Default::default()
        };
        assert_eq!(
            find_all(&Rope::from_str("cat scatter cat"), "cat", &ww),
            vec![(0, 3), (12, 15)]
        );

        let matches = find_all(&text, r"([a-z]+)(\d+)", &opts);
        let (out, caret) = replaced_with_opts(&text, &matches, r"([a-z]+)(\d+)", "$2-$1", &opts);
        assert_eq!(out, "12-foo 34-bar\n56-FOO");
        assert_eq!(caret, 6);

        assert!(validate_query("[unclosed", &opts).is_err());
        assert!(find_all(&text, "[unclosed", &opts).is_empty());
    }
}
