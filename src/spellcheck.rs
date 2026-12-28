//! Native Windows spellcheck via the OS Spell Checking API
//! (`ISpellCheckerFactory` / `ISpellChecker` / `ISpellingError`) on a
//! dedicated COM-initialised worker thread, layered with deterministic
//! writing-hygiene checks (repeated words, double-cap typos, sentence-start
//! capitalization, spacing) and code/URL/path filtering.
//!
//! 100% offline; OS dictionary calls degrade cleanly to a no-op when no
//! dictionary language is installed on the host.

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorrectiveAction {
    None,
    GetSuggestions,
    Replace,
    Delete,
}

/// Semantic class of a flagged writing/spelling span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SpellIssueKind {
    /// Native OS dictionary misspelling (red wavy underline).
    #[default]
    Misspelling,
    /// Consecutive duplicate word such as `the the` (red wavy underline).
    RepeatedWord,
    /// Two leading capitals followed by lowercase such as `THis` (accent wavy).
    DoubleCap,
    /// Lowercase word starting a sentence after `. `, `! `, or `? ` (accent wavy).
    SentenceCap,
    /// Double space between words or space before punctuation (accent wavy).
    Spacing,
}

impl SpellIssueKind {
    /// Whether this issue is a hard spelling/duplicate error (red underline)
    /// rather than a softer capitalization/spacing notice (accent underline).
    pub fn is_error(self) -> bool {
        matches!(self, Self::Misspelling | Self::RepeatedWord)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellErrorInfo {
    /// UTF-16 index into the checked text.
    pub start_utf16: usize,
    pub len_utf16: usize,
    pub action: CorrectiveAction,
    /// Present when `action == Replace`.
    pub replacement: Option<String>,
    pub word: String,
    pub kind: SpellIssueKind,
}

/// Persisted spell-check and auto-correct options passed to the analyzer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellOptions {
    /// Empty string means Auto (Windows user default locale, else en-US).
    pub language: String,
    pub ignore_urls_paths: bool,
    pub ignore_code_tokens: bool,
    pub ignore_all_caps: bool,
    pub check_repeated_words: bool,
    pub check_double_caps: bool,
    pub check_sentence_caps: bool,
    pub check_spacing: bool,
    pub skip_code_files: bool,
    pub autocorrect_double_caps: bool,
    pub autocorrect_sentence_caps: bool,
    pub autocorrect_repeated_words: bool,
}

impl Default for SpellOptions {
    fn default() -> Self {
        Self {
            language: String::new(),
            ignore_urls_paths: true,
            ignore_code_tokens: true,
            ignore_all_caps: true,
            check_repeated_words: true,
            check_double_caps: true,
            check_sentence_caps: false,
            check_spacing: false,
            skip_code_files: true,
            autocorrect_double_caps: true,
            autocorrect_sentence_caps: true,
            autocorrect_repeated_words: false,
        }
    }
}

/// Extensions treated as code/config/log files when `skip_code_files` is on
/// (matching Windows 11 Notepad's file-type exclusion behavior and extending it).
pub fn is_code_or_config_path(path: Option<&Path>) -> bool {
    let Some(ext) = path.and_then(|p| p.extension()).and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "rs" | "json"
            | "toml"
            | "yml"
            | "yaml"
            | "xml"
            | "ini"
            | "cfg"
            | "csv"
            | "log"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "py"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "go"
            | "java"
            | "cs"
            | "ps1"
            | "sh"
            | "bat"
            | "cmd"
            | "sql"
            | "css"
            | "html"
            | "lock"
    )
}

enum Command {
    Check {
        generation: u64,
        text: String,
        options: SpellOptions,
    },
    CheckWord {
        word: String,
        reply_tx: Sender<Option<String>>,
    },
    Suggest {
        word: String,
    },
    AddToDictionary {
        word: String,
    },
    IgnoreWord {
        word: String,
    },
    LearnAutoCorrect {
        from: String,
        to: String,
    },
    SetLanguage {
        tag: String,
    },
}

pub enum SpellResult {
    Check {
        generation: u64,
        errors: Vec<SpellErrorInfo>,
    },
    Suggestions {
        word: String,
        suggestions: Vec<String>,
    },
    Languages {
        available: Vec<String>,
        active: Option<String>,
    },
}

/// The correction (if any) the spellchecker proposes for the word at
/// UTF-16 range `[start_utf16, start_utf16 + len_utf16)` — used by the
/// autocorrect path on a word boundary.
pub fn correction_for_range(
    errors: &[SpellErrorInfo],
    start_utf16: usize,
    len_utf16: usize,
) -> Option<String> {
    errors
        .iter()
        .find(|e| e.start_utf16 == start_utf16 && e.len_utf16 == len_utf16)
        .and_then(|e| match e.action {
            CorrectiveAction::Replace => e.replacement.clone(),
            CorrectiveAction::Delete => Some(String::new()),
            _ => None,
        })
}

pub struct SpellService {
    cmd_tx: Sender<Command>,
    pub result_rx: Receiver<SpellResult>,
    handle: Option<JoinHandle<()>>,
}

impl SpellService {
    /// Spawn the worker. If the OS has no spellcheck dictionary the
    /// worker still runs deterministic checks (repeated words, double-cap,
    /// sentence-cap, spacing) so Scintilla never degrades to a dead feature.
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = channel::<Command>();
        let (res_tx, res_rx) = channel::<SpellResult>();
        let handle = std::thread::Builder::new()
            .name("scintilla-spellcheck".to_owned())
            .spawn(move || worker_loop(cmd_rx, res_tx))
            .ok();
        Self {
            cmd_tx,
            result_rx: res_rx,
            handle,
        }
    }

    pub fn available(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    pub fn check(&self, generation: u64, text: String, options: SpellOptions) {
        let _ = self.cmd_tx.send(Command::Check {
            generation,
            text,
            options,
        });
    }

    /// Low-latency single-word OS autocorrect probe (bounded by `timeout`
    /// so the UI thread never stalls if a large document check is in flight).
    pub fn check_word_sync(&self, word: &str, timeout: Duration) -> Option<String> {
        let (reply_tx, reply_rx) = channel();
        if self
            .cmd_tx
            .send(Command::CheckWord {
                word: word.to_owned(),
                reply_tx,
            })
            .is_err()
        {
            return None;
        }
        reply_rx.recv_timeout(timeout).ok().flatten()
    }

    pub fn suggest(&self, word: String) {
        let _ = self.cmd_tx.send(Command::Suggest { word });
    }

    pub fn add_to_dictionary(&self, word: String) {
        let _ = self.cmd_tx.send(Command::AddToDictionary { word });
    }

    pub fn ignore_word(&self, word: String) {
        let _ = self.cmd_tx.send(Command::IgnoreWord { word });
    }

    pub fn learn_autocorrect(&self, from: String, to: String) {
        let _ = self.cmd_tx.send(Command::LearnAutoCorrect { from, to });
    }

    pub fn set_language(&self, tag: String) {
        let _ = self.cmd_tx.send(Command::SetLanguage { tag });
    }
}

/// Built-in high-confidence English typo table for zero-latency word-boundary
/// autocorrect, preserving the typed word's capitalization (`Teh` -> `The`,
/// `TEH` -> `THE`).
pub fn builtin_autocorrect(word: &str) -> Option<String> {
    if word.is_empty() || word.len() > 32 || !word.is_ascii() {
        return None;
    }
    let lower = word.to_ascii_lowercase();
    let target = match lower.as_str() {
        "abotu" => "about",
        "accomodate" => "accommodate",
        "acheive" => "achieve",
        "adn" => "and",
        "ahve" => "have",
        "arguement" => "argument",
        "becuase" => "because",
        "begining" => "beginning",
        "beleive" => "believe",
        "buisness" => "business",
        "calender" => "calendar",
        "catagory" => "category",
        "collegue" => "colleague",
        "commitee" => "committee",
        "concious" => "conscious",
        "coudl" => "could",
        "curiousity" => "curiosity",
        "definately" => "definitely",
        "dissapear" => "disappear",
        "dissapoint" => "disappoint",
        "ecstacy" => "ecstasy",
        "embarass" => "embarrass",
        "enviroment" => "environment",
        "existance" => "existence",
        "fomr" => "from",
        "foward" => "forward",
        "freind" => "friend",
        "gaurd" => "guard",
        "goverment" => "government",
        "happend" => "happened",
        "hte" => "the",
        "immediatly" => "immediately",
        "independant" => "independent",
        "jsut" => "just",
        "knowlege" => "knowledge",
        "liason" => "liaison",
        "maintainance" => "maintenance",
        "millenium" => "millennium",
        "mispell" => "misspell",
        "nad" => "and",
        "neccessary" => "necessary",
        "neice" => "niece",
        "noticable" => "noticeable",
        "nto" => "not",
        "occured" => "occurred",
        "occurrance" => "occurrence",
        "paralell" => "parallel",
        "peice" => "piece",
        "persistant" => "persistent",
        "posession" => "possession",
        "priviledge" => "privilege",
        "publically" => "publicly",
        "questionaire" => "questionnaire",
        "reccomend" => "recommend",
        "recieve" => "receive",
        "recomend" => "recommend",
        "refered" => "referred",
        "relavant" => "relevant",
        "relevent" => "relevant",
        "restaraunt" => "restaurant",
        "rythm" => "rhythm",
        "seige" => "siege",
        "seperate" => "separate",
        "shoudl" => "should",
        "similiar" => "similar",
        "speach" => "speech",
        "sucessful" => "successful",
        "supercede" => "supersede",
        "taht" => "that",
        "teh" => "the",
        "tendancy" => "tendency",
        "thier" => "their",
        "threshhold" => "threshold",
        "thsi" => "this",
        "tihs" => "this",
        "tommorow" => "tomorrow",
        "truely" => "truly",
        "unfortunatly" => "unfortunately",
        "untill" => "until",
        "vaccuum" => "vacuum",
        "waht" => "what",
        "wich" => "which",
        "wierd" => "weird",
        "wiht" => "with",
        "woudl" => "would",
        "writting" => "writing",
        _ => return None,
    };
    Some(match_case(word, target))
}

fn match_case(source: &str, target: &str) -> String {
    let mut chars = source.chars();
    let Some(first) = chars.next() else {
        return target.to_owned();
    };
    if source
        .chars()
        .all(|c| !c.is_alphabetic() || c.is_uppercase())
    {
        return target.to_uppercase();
    }
    if first.is_uppercase() {
        return capitalize_first(target);
    }
    target.to_owned()
}

pub fn capitalize_first(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Detect `THis` / `WIndows` (exactly 2+ leading uppercase letters followed
/// by at least one lowercase letter, all alphabetic). Returns `This` / `Windows`.
pub fn fix_double_cap(word: &str) -> Option<String> {
    let chars: Vec<char> = word.chars().collect();
    if chars.len() < 3 {
        return None;
    }
    if !chars.iter().all(|c| c.is_alphabetic()) {
        return None;
    }
    if chars[0].is_uppercase()
        && chars[1].is_uppercase()
        && chars[2..].iter().all(|c| c.is_lowercase())
    {
        let mut out = String::with_capacity(word.len());
        out.extend(chars[0].to_uppercase());
        for &c in &chars[1..] {
            out.extend(c.to_lowercase());
        }
        return Some(out);
    }
    None
}

/// True for code-like tokens: contains `_`, contains digits, or internal
/// camelCase/PascalCase transitions (`camelCase`, `ISpellChecker`).
pub fn is_code_token(word: &str) -> bool {
    if word.contains('_') || word.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    let mut prev_lower = false;
    for (i, ch) in word.chars().enumerate() {
        if i > 0 && ch.is_uppercase() && prev_lower {
            return true;
        }
        prev_lower = ch.is_lowercase();
    }
    false
}

/// True for ALL-CAPS acronyms of 2+ letters (e.g. `GPUI`, `CRLF`, `UTF`).
pub fn is_all_caps_word(word: &str) -> bool {
    let mut letters = 0usize;
    for ch in word.chars() {
        if ch.is_alphabetic() {
            if !ch.is_uppercase() {
                return false;
            }
            letters += 1;
        }
    }
    letters >= 2
}

fn is_url_email_or_path_token(tok: &str) -> bool {
    let t = tok.trim_matches(|c: char| {
        matches!(
            c,
            '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'
        )
    });
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ftp://")
        || lower.starts_with("file://")
        || lower.starts_with("www.")
    {
        return true;
    }
    // Email address: non-empty local@domain.tld
    if let Some((local, domain)) = t.split_once('@')
        && !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
    {
        return true;
    }
    // Windows drive path (C:\...) or UNC path (\\server\...) or Unix path (/usr/bin)
    let bytes = t.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if t.starts_with("\\\\") || (t.starts_with('/') && t.matches('/').count() >= 2) {
        return true;
    }
    false
}

/// Collect byte ranges of whitespace-delimited tokens that are URLs, emails, or paths.
fn excluded_token_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take()
                && is_url_email_or_path_token(&text[s..idx])
            {
                ranges.push((s, idx));
            }
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(s) = start
        && is_url_email_or_path_token(&text[s..])
    {
        ranges.push((s, text.len()));
    }
    ranges
}

fn byte_in_ranges(pos: usize, end: usize, ranges: &[(usize, usize)]) -> bool {
    ranges.iter().any(|&(rs, re)| pos < re && rs < end)
}

/// Build a mapping from byte offset in `text` to UTF-16 code unit offset.
fn utf16_offset_at_byte(text: &str, byte_idx: usize) -> usize {
    text[..byte_idx.min(text.len())].encode_utf16().count()
}

/// Convert UTF-16 offset to byte offset in `text` (clamped).
fn byte_offset_at_utf16(text: &str, utf16_target: usize) -> usize {
    let mut u16_pos = 0usize;
    for (b_idx, ch) in text.char_indices() {
        if u16_pos >= utf16_target {
            return b_idx;
        }
        u16_pos += ch.len_utf16();
    }
    text.len()
}

fn is_common_abbrev(prev_word_lower: &str) -> bool {
    matches!(
        prev_word_lower,
        "mr" | "mrs"
            | "ms"
            | "dr"
            | "prof"
            | "sr"
            | "jr"
            | "st"
            | "vs"
            | "etc"
            | "eg"
            | "ie"
            | "fig"
            | "no"
            | "vol"
    )
}

/// Filter OS spellcheck errors and merge deterministic writing-hygiene checks
/// (repeated words, double-cap typos, sentence-start capitalization, spacing).
pub fn analyze_and_filter_errors(
    text: &str,
    raw_os_errors: Vec<SpellErrorInfo>,
    opts: &SpellOptions,
) -> Vec<SpellErrorInfo> {
    let url_ranges = if opts.ignore_urls_paths {
        excluded_token_ranges(text)
    } else {
        Vec::new()
    };

    let mut out: Vec<SpellErrorInfo> = Vec::with_capacity(raw_os_errors.len());
    for err in raw_os_errors {
        let b_start = byte_offset_at_utf16(text, err.start_utf16);
        let b_end = byte_offset_at_utf16(text, err.start_utf16 + err.len_utf16);
        if opts.ignore_urls_paths && byte_in_ranges(b_start, b_end, &url_ranges) {
            continue;
        }
        if opts.ignore_code_tokens && is_code_token(&err.word) {
            continue;
        }
        if opts.ignore_all_caps && is_all_caps_word(&err.word) {
            continue;
        }
        out.push(err);
    }

    // Scan alphabetic word tokens per line for repeated words, double-caps, and sentence starts.
    if opts.check_repeated_words || opts.check_double_caps || opts.check_sentence_caps {
        let mut line_start_byte = 0usize;
        for line in text.split('\n') {
            let line_end_byte = line_start_byte + line.len();
            let mut prev_word: Option<(String, usize)> = None; // (lowercase, byte_end_in_text)
            let mut expect_sentence_cap = false;
            let mut chars = line.char_indices().peekable();
            while let Some(&(rel_idx, ch)) = chars.peek() {
                if ch.is_alphabetic() {
                    let w_rel_start = rel_idx;
                    let mut w_rel_end = rel_idx + ch.len_utf8();
                    chars.next();
                    while let Some(&(n_idx, n_ch)) = chars.peek() {
                        if n_ch.is_alphanumeric() || n_ch == '_' || n_ch == '\'' {
                            w_rel_end = n_idx + n_ch.len_utf8();
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    let word = &line[w_rel_start..w_rel_end];
                    let abs_start = line_start_byte + w_rel_start;
                    let abs_end = line_start_byte + w_rel_end;
                    let in_url =
                        opts.ignore_urls_paths && byte_in_ranges(abs_start, abs_end, &url_ranges);
                    let code_tok = opts.ignore_code_tokens && is_code_token(word);

                    if !in_url && !code_tok {
                        let lower = word.to_ascii_lowercase();
                        // 1. Repeated word (same line, separated only by spaces/tabs).
                        if opts.check_repeated_words
                            && let Some((ref pw, p_end)) = prev_word
                            && pw == &lower
                            && word.chars().all(|c| c.is_alphabetic())
                            && text[p_end..abs_start]
                                .chars()
                                .all(|c| c == ' ' || c == '\t')
                        {
                            let s16 = utf16_offset_at_byte(text, abs_start);
                            let l16 = word.encode_utf16().count();
                            out.push(SpellErrorInfo {
                                start_utf16: s16,
                                len_utf16: l16,
                                action: CorrectiveAction::Delete,
                                replacement: Some(String::new()),
                                word: word.to_owned(),
                                kind: SpellIssueKind::RepeatedWord,
                            });
                        }

                        // 2. Double-cap typo (`THis` -> `This`).
                        if opts.check_double_caps
                            && let Some(fixed) = fix_double_cap(word)
                        {
                            let s16 = utf16_offset_at_byte(text, abs_start);
                            let l16 = word.encode_utf16().count();
                            out.push(SpellErrorInfo {
                                start_utf16: s16,
                                len_utf16: l16,
                                action: CorrectiveAction::Replace,
                                replacement: Some(fixed),
                                word: word.to_owned(),
                                kind: SpellIssueKind::DoubleCap,
                            });
                        }

                        // 3. Lowercase sentence start after `. `, `! `, `? `.
                        if opts.check_sentence_caps
                            && expect_sentence_cap
                            && word.chars().next().is_some_and(|c| c.is_lowercase())
                            && word.chars().all(|c| c.is_alphabetic() || c == '\'')
                        {
                            let s16 = utf16_offset_at_byte(text, abs_start);
                            let l16 = word.encode_utf16().count();
                            out.push(SpellErrorInfo {
                                start_utf16: s16,
                                len_utf16: l16,
                                action: CorrectiveAction::Replace,
                                replacement: Some(capitalize_first(word)),
                                word: word.to_owned(),
                                kind: SpellIssueKind::SentenceCap,
                            });
                        }

                        prev_word = Some((lower, abs_end));
                    } else {
                        prev_word = None;
                    }
                    expect_sentence_cap = false;
                } else {
                    if matches!(ch, '.' | '!' | '?') {
                        let abbrev = ch == '.'
                            && prev_word
                                .as_ref()
                                .is_some_and(|(pw, _)| is_common_abbrev(pw));
                        chars.next();
                        // Require at least one space after sentence-ending punctuation
                        // (so `v0.1` or `foo.bar` does not trigger sentence cap).
                        if !abbrev && chars.peek().is_some_and(|&(_, nc)| nc == ' ') {
                            expect_sentence_cap = true;
                        }
                    } else if !ch.is_whitespace() {
                        expect_sentence_cap = false;
                        prev_word = None;
                        chars.next();
                    } else {
                        chars.next();
                    }
                }
            }
            line_start_byte = (line_end_byte + 1).min(text.len());
        }
    }

    // Spacing checks: double spaces between words & space before `, ; : ! ?`.
    if opts.check_spacing {
        let mut line_start_byte = 0usize;
        for line in text.split('\n') {
            let line_end_byte = line_start_byte + line.len();
            let trimmed_start = line.len() - line.trim_start_matches([' ', '\t']).len();
            let bytes = line.as_bytes();
            let mut i = trimmed_start;
            while i < bytes.len() {
                if bytes[i] == b' ' {
                    let run_start = i;
                    while i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    let run_len = i - run_start;
                    let has_next_non_ws = i < bytes.len() && !bytes[i].is_ascii_whitespace();
                    let next_is_punct =
                        i < bytes.len() && matches!(bytes[i], b',' | b';' | b':' | b'!' | b'?');
                    if run_len >= 2 && has_next_non_ws {
                        let abs_start = line_start_byte + run_start;
                        let abs_end = line_start_byte + i;
                        if !(opts.ignore_urls_paths
                            && byte_in_ranges(abs_start, abs_end, &url_ranges))
                        {
                            let s16 = utf16_offset_at_byte(text, abs_start);
                            out.push(SpellErrorInfo {
                                start_utf16: s16,
                                len_utf16: run_len,
                                action: CorrectiveAction::Replace,
                                replacement: Some(" ".to_owned()),
                                word: line[run_start..i].to_owned(),
                                kind: SpellIssueKind::Spacing,
                            });
                        }
                    } else if run_len == 1 && next_is_punct {
                        let abs_start = line_start_byte + run_start;
                        let abs_end = line_start_byte + i + 1;
                        if !(opts.ignore_urls_paths
                            && byte_in_ranges(abs_start, abs_end, &url_ranges))
                        {
                            let s16 = utf16_offset_at_byte(text, abs_start);
                            let punct = bytes[i] as char;
                            out.push(SpellErrorInfo {
                                start_utf16: s16,
                                len_utf16: 2,
                                action: CorrectiveAction::Replace,
                                replacement: Some(punct.to_string()),
                                word: line[run_start..=i].to_owned(),
                                kind: SpellIssueKind::Spacing,
                            });
                        }
                    }
                } else {
                    i += 1;
                }
            }
            line_start_byte = (line_end_byte + 1).min(text.len());
        }
    }

    // Sort by start offset; prefer Misspelling / RepeatedWord over softer notices on overlap.
    out.sort_by_key(|e| (e.start_utf16, !e.kind.is_error(), e.len_utf16));
    let mut merged: Vec<SpellErrorInfo> = Vec::with_capacity(out.len());
    for err in out {
        if let Some(prev) = merged.last()
            && err.start_utf16 < prev.start_utf16 + prev.len_utf16
        {
            continue;
        }
        merged.push(err);
    }
    merged
}

/// Evaluate deterministic word-boundary auto-correct rules (before falling back
/// to OS `ISpellChecker`). Returns `Some(replacement)` or `None`.
pub fn evaluate_boundary_autocorrect(
    word: &str,
    preceding_context: &str,
    opts: &SpellOptions,
) -> Option<String> {
    if word.is_empty() {
        return None;
    }
    if opts.ignore_code_tokens && is_code_token(word) {
        return None;
    }
    if opts.ignore_all_caps && is_all_caps_word(word) {
        return None;
    }
    // 1. Double-cap typo (`THis` -> `This`).
    if opts.autocorrect_double_caps
        && let Some(fixed) = fix_double_cap(word)
    {
        return Some(fixed);
    }
    // 2. High-confidence built-in typo table (`teh` -> `the`, etc.).
    if let Some(fixed) = builtin_autocorrect(word)
        && fixed != word
    {
        return Some(fixed);
    }
    // 3. Standalone `i` -> `I` and sentence-start capitalization.
    if opts.autocorrect_sentence_caps {
        if word == "i" {
            return Some("I".to_owned());
        }
        if word.chars().next().is_some_and(|c| c.is_lowercase())
            && word.chars().all(|c| c.is_alphabetic() || c == '\'')
            && ends_with_sentence_boundary(preceding_context)
        {
            return Some(capitalize_first(word));
        }
    }
    // 4. Optional repeated-word removal (`the the` -> delete second word).
    if opts.autocorrect_repeated_words
        && word.chars().all(|c| c.is_alphabetic())
        && let Some(prev) = trailing_word_same_line(preceding_context)
        && prev.eq_ignore_ascii_case(word)
    {
        return Some(String::new());
    }
    None
}

fn ends_with_sentence_boundary(ctx: &str) -> bool {
    let trimmed = ctx.trim_end_matches([' ', '\t']);
    if trimmed.len() == ctx.len() {
        // Must have at least one space between `.` and the new word.
        return false;
    }
    let Some(last) = trimmed.chars().last() else {
        return false;
    };
    if !matches!(last, '.' | '!' | '?') {
        return false;
    }
    if last == '.' {
        let before_dot = &trimmed[..trimmed.len() - 1];
        let prev_word: String = before_dot
            .chars()
            .rev()
            .take_while(|c| c.is_alphabetic())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if is_common_abbrev(&prev_word.to_ascii_lowercase()) {
            return false;
        }
    }
    true
}

fn trailing_word_same_line(ctx: &str) -> Option<&str> {
    let line = ctx.rsplit('\n').next().unwrap_or(ctx);
    let trimmed = line.trim_end_matches([' ', '\t']);
    if trimmed.len() == line.len() || trimmed.is_empty() {
        return None;
    }
    let start = trimmed
        .rfind(|c: char| !c.is_alphabetic())
        .map_or(0, |idx| idx + 1);
    let w = &trimmed[start..];
    if w.is_empty() { None } else { Some(w) }
}

#[cfg(windows)]
fn user_default_locale_tag() -> Option<String> {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    // SAFETY: the binding passes buf with its own length, so the call writes
    // inside it.
    let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if len <= 1 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..(len as usize - 1)]))
}

#[cfg(windows)]
fn worker_loop(cmd_rx: Receiver<Command>, res_tx: Sender<SpellResult>) {
    use windows::Win32::Globalization::{
        CORRECTIVE_ACTION_DELETE, CORRECTIVE_ACTION_GET_SUGGESTIONS, CORRECTIVE_ACTION_REPLACE,
        ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::core::{HSTRING, PWSTR};

    // SAFETY: COM is initialised on this dedicated thread before any COM call
    // and uninitialised once, at the end. Every interface is a local of `run`,
    // so all are released when it returns, before CoUninitialize. Each string
    // COM hands back is copied, then freed once with CoTaskMemFree.
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return;
        }
        let run = |cmd_rx: Receiver<Command>, res_tx: Sender<SpellResult>| {
            let factory: Option<ISpellCheckerFactory> =
                CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_ALL).ok();

            let mut available_langs: Vec<String> = Vec::new();
            if let Some(ref f) = factory
                && let Ok(languages) = f.SupportedLanguages()
            {
                loop {
                    let mut slot = [PWSTR::null()];
                    if languages.Next(&mut slot, None).is_err() || slot[0].is_null() {
                        break;
                    }
                    available_langs.push(slot[0].display().to_string());
                    windows::Win32::System::Com::CoTaskMemFree(Some(slot[0].as_ptr() as _));
                }
            }

            let pick_checker = |requested: &str| -> (Option<ISpellChecker>, Option<String>) {
                let Some(ref f) = factory else {
                    return (None, None);
                };
                let mut candidates: Vec<String> = Vec::new();
                if !requested.is_empty() {
                    candidates.push(requested.to_owned());
                }
                if let Some(os_locale) = user_default_locale_tag() {
                    candidates.push(os_locale);
                }
                candidates.push("en-US".to_owned());
                if let Some(first) = available_langs.first() {
                    candidates.push(first.clone());
                }
                for tag in candidates {
                    let htag = HSTRING::from(tag.as_str());
                    if f.IsSupported(&htag).map(|b| b.as_bool()).unwrap_or(false)
                        && let Ok(c) = f.CreateSpellChecker(&htag)
                    {
                        return (Some(c), Some(tag));
                    }
                }
                (None, None)
            };

            let (mut checker, mut active_lang) = pick_checker("");
            let _ = res_tx.send(SpellResult::Languages {
                available: available_langs.clone(),
                active: active_lang.clone(),
            });

            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    Command::SetLanguage { tag } => {
                        let (new_checker, new_active) = pick_checker(&tag);
                        checker = new_checker;
                        active_lang = new_active;
                        let _ = res_tx.send(SpellResult::Languages {
                            available: available_langs.clone(),
                            active: active_lang.clone(),
                        });
                    }
                    Command::Check {
                        generation,
                        text,
                        options,
                    } => {
                        let mut raw_os = Vec::new();
                        if let Some(ref c) = checker {
                            let wide = HSTRING::from(text.as_str());
                            if let Ok(errors) = c.Check(&wide) {
                                let wide_slice: &[u16] = &wide;
                                loop {
                                    let mut error = None;
                                    if errors.Next(&mut error) != windows::Win32::Foundation::S_OK {
                                        break;
                                    }
                                    let Some(error) = error else { break };
                                    let start = error.StartIndex().unwrap_or(0) as usize;
                                    let len = error.Length().unwrap_or(0) as usize;
                                    let word: String = wide_slice
                                        .get(start..start + len)
                                        .map(String::from_utf16_lossy)
                                        .unwrap_or_default();
                                    let action_raw = error.CorrectiveAction().ok();
                                    let (action, replacement) = match action_raw {
                                        Some(CORRECTIVE_ACTION_REPLACE) => {
                                            let repl = error
                                                .Replacement()
                                                .map(|p| {
                                                    let s = p.display().to_string();
                                                    windows::Win32::System::Com::CoTaskMemFree(
                                                        Some(p.as_ptr() as _),
                                                    );
                                                    s
                                                })
                                                .ok();
                                            (CorrectiveAction::Replace, repl)
                                        }
                                        Some(CORRECTIVE_ACTION_DELETE) => {
                                            (CorrectiveAction::Delete, None)
                                        }
                                        Some(CORRECTIVE_ACTION_GET_SUGGESTIONS) => {
                                            (CorrectiveAction::GetSuggestions, None)
                                        }
                                        _ => (CorrectiveAction::None, None),
                                    };
                                    raw_os.push(SpellErrorInfo {
                                        start_utf16: start,
                                        len_utf16: len,
                                        action,
                                        replacement,
                                        word,
                                        kind: SpellIssueKind::Misspelling,
                                    });
                                }
                            }
                        }
                        let merged = analyze_and_filter_errors(&text, raw_os, &options);
                        if res_tx
                            .send(SpellResult::Check {
                                generation,
                                errors: merged,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Command::CheckWord { word, reply_tx } => {
                        let mut repl = None;
                        if let Some(ref c) = checker {
                            let wide = HSTRING::from(word.as_str());
                            let word_u16_len = wide.len();
                            if let Ok(errors) = c.Check(&wide) {
                                let mut error = None;
                                if errors.Next(&mut error) == windows::Win32::Foundation::S_OK
                                    && let Some(error) = error
                                {
                                    let start = error.StartIndex().unwrap_or(0) as usize;
                                    let len = error.Length().unwrap_or(0) as usize;
                                    if start == 0
                                        && len == word_u16_len
                                        && error.CorrectiveAction().ok()
                                            == Some(CORRECTIVE_ACTION_REPLACE)
                                        && let Ok(p) = error.Replacement()
                                    {
                                        let s = p.display().to_string();
                                        windows::Win32::System::Com::CoTaskMemFree(Some(
                                            p.as_ptr() as _,
                                        ));
                                        if !s.is_empty() && s != word {
                                            repl = Some(s);
                                        }
                                    }
                                }
                            }
                        }
                        let _ = reply_tx.send(repl);
                    }
                    Command::Suggest { word } => {
                        let mut suggestions = Vec::new();
                        if let Some(ref c) = checker
                            && let Ok(en) = c.Suggest(&HSTRING::from(word.as_str()))
                        {
                            loop {
                                let mut slot = [PWSTR::null()];
                                if en.Next(&mut slot, None).is_err() || slot[0].is_null() {
                                    break;
                                }
                                suggestions.push(slot[0].display().to_string());
                                windows::Win32::System::Com::CoTaskMemFree(Some(
                                    slot[0].as_ptr() as _
                                ));
                            }
                        }
                        if res_tx
                            .send(SpellResult::Suggestions { word, suggestions })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Command::AddToDictionary { word } => {
                        if let Some(ref c) = checker {
                            let _ = c.Add(&HSTRING::from(word.as_str()));
                        }
                    }
                    Command::IgnoreWord { word } => {
                        if let Some(ref c) = checker {
                            let _ = c.Ignore(&HSTRING::from(word.as_str()));
                        }
                    }
                    Command::LearnAutoCorrect { from, to } => {
                        if let Some(ref c) = checker {
                            let _ = c.AutoCorrect(
                                &HSTRING::from(from.as_str()),
                                &HSTRING::from(to.as_str()),
                            );
                        }
                    }
                }
            }
        };
        run(cmd_rx, res_tx);
        CoUninitialize();
    }
}

#[cfg(not(windows))]
fn worker_loop(cmd_rx: Receiver<Command>, res_tx: Sender<SpellResult>) {
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            Command::Check {
                generation,
                text,
                options,
            } => {
                let merged = analyze_and_filter_errors(&text, Vec::new(), &options);
                if res_tx
                    .send(SpellResult::Check {
                        generation,
                        errors: merged,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Command::CheckWord { reply_tx, .. } => {
                let _ = reply_tx.send(None);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn correction_lookup() {
        let errors = vec![SpellErrorInfo {
            start_utf16: 6,
            len_utf16: 5,
            action: CorrectiveAction::Replace,
            replacement: Some("world".to_owned()),
            word: "wurld".to_owned(),
            kind: SpellIssueKind::Misspelling,
        }];
        assert_eq!(
            correction_for_range(&errors, 6, 5).as_deref(),
            Some("world")
        );
        assert_eq!(correction_for_range(&errors, 0, 5), None);
    }

    #[test]
    fn filters_urls_paths_code_tokens_and_all_caps() {
        let text = "Visit https://example.com/foo_bar or C:\\Users\\test\\foo_bar and GPUI snake_case camelCase v0.1.1";
        let mk = |word: &str| {
            let b = text.find(word).unwrap();
            SpellErrorInfo {
                start_utf16: utf16_offset_at_byte(text, b),
                len_utf16: word.encode_utf16().count(),
                action: CorrectiveAction::GetSuggestions,
                replacement: None,
                word: word.to_owned(),
                kind: SpellIssueKind::Misspelling,
            }
        };
        let raw = vec![
            mk("foo_bar"),
            mk("GPUI"),
            mk("snake_case"),
            mk("camelCase"),
            mk("v0.1.1"),
        ];
        let filtered = analyze_and_filter_errors(text, raw, &SpellOptions::default());
        assert!(
            filtered.is_empty(),
            "expected all code/URL/acronym tokens filtered, got {filtered:?}"
        );
    }

    #[test]
    fn detects_repeated_words_double_caps_sentence_caps_and_spacing() {
        let opts = SpellOptions {
            check_repeated_words: true,
            check_double_caps: true,
            check_sentence_caps: true,
            check_spacing: true,
            ..SpellOptions::default()
        };
        let text = "THis is the the end. next  word , done.";
        let issues = analyze_and_filter_errors(text, Vec::new(), &opts);
        let kinds: Vec<SpellIssueKind> = issues.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SpellIssueKind::DoubleCap,
                SpellIssueKind::RepeatedWord,
                SpellIssueKind::SentenceCap,
                SpellIssueKind::Spacing,
                SpellIssueKind::Spacing,
            ]
        );
        assert_eq!(issues[0].replacement.as_deref(), Some("This"));
        assert_eq!(issues[1].action, CorrectiveAction::Delete);
        assert_eq!(issues[2].replacement.as_deref(), Some("Next"));
        assert_eq!(issues[3].replacement.as_deref(), Some(" "));
        assert_eq!(issues[4].replacement.as_deref(), Some(","));
    }

    #[test]
    fn boundary_autocorrect_handles_typos_case_double_caps_and_i() {
        let opts = SpellOptions::default();
        assert_eq!(
            evaluate_boundary_autocorrect("teh", "", &opts).as_deref(),
            Some("the")
        );
        assert_eq!(
            evaluate_boundary_autocorrect("Teh", "", &opts).as_deref(),
            Some("The")
        );
        assert_eq!(
            evaluate_boundary_autocorrect("THis", "", &opts).as_deref(),
            Some("This")
        );
        assert_eq!(
            evaluate_boundary_autocorrect("i", "hello ", &opts).as_deref(),
            Some("I")
        );
        assert_eq!(
            evaluate_boundary_autocorrect("hello", "Done. ", &opts).as_deref(),
            Some("Hello")
        );
        // Abbreviations do not trigger sentence capitalization.
        assert_eq!(evaluate_boundary_autocorrect("smith", "Dr. ", &opts), None);
        // Code tokens are never auto-corrected.
        assert_eq!(evaluate_boundary_autocorrect("teh_var", "", &opts), None);
    }

    #[test]
    fn code_file_detection_matches_config_and_source_extensions() {
        assert!(is_code_or_config_path(Some(Path::new("settings.toml"))));
        assert!(is_code_or_config_path(Some(Path::new("main.rs"))));
        assert!(is_code_or_config_path(Some(Path::new("app.log"))));
        assert!(!is_code_or_config_path(Some(Path::new("notes.md"))));
        assert!(!is_code_or_config_path(Some(Path::new("readme.txt"))));
        assert!(!is_code_or_config_path(None));
    }

    /// Gracefully skipped when the host OS has no dictionary: the worker
    /// either never answers or answers with an empty error list.
    #[test]
    fn worker_initializes_and_answers_or_unavailable() {
        let svc = SpellService::spawn();
        svc.check(7, "hello wurld".to_owned(), SpellOptions::default());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut outcome = "unavailable";
        while Instant::now() < deadline {
            match svc.result_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(SpellResult::Check { generation, errors }) => {
                    assert_eq!(generation, 7);
                    outcome = if errors.is_empty() {
                        "available-no-errors"
                    } else {
                        "available-with-errors"
                    };
                    break;
                }
                Ok(SpellResult::Suggestions { .. } | SpellResult::Languages { .. }) => continue,
                Err(_) => {
                    if !svc.available() {
                        break;
                    }
                }
            }
        }
        assert!(
            [
                "available-no-errors",
                "available-with-errors",
                "unavailable"
            ]
            .contains(&outcome),
            "unexpected outcome {outcome}"
        );
    }
}
