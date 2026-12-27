use super::*;
use ropey::Rope;

fn display_title(text: &str) -> Option<String> {
    derive_untitled_display_title(&Rope::from_str(text))
}

fn save_filename(text: &str) -> Option<String> {
    derive_untitled_save_filename(&Rope::from_str(text))
}

#[test]
fn display_title_allows_printable_punctuation_and_stops_at_line_breaks() {
    let pipe = "| Category | Core Question It Answers |";
    assert_eq!(display_title(pipe), Some(pipe.into()));
    assert_eq!(
        display_title("https://example.com"),
        Some("https://example.com".into())
    );
    assert_eq!(
        display_title("<h1>Title</h1>"),
        Some("<h1>Title</h1>".into())
    );
    assert_eq!(
        display_title("a<b>c:d\"e/f\\g|h?i*j"),
        Some("a<b>c:d\"e/f\\g|h?i*j".into())
    );
    assert_eq!(display_title("Title\nSecond line"), Some("Title".into()));

    for ch in ['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}', '\u{0000}'] {
        assert_eq!(
            display_title(&format!("before{ch}after")),
            Some("before".into()),
            "line break/NUL {:#x} must stop the title",
            ch as u32
        );
        assert_eq!(
            display_title(&format!("{ch}after")),
            None,
            "leading line break/NUL {:#x} yields none",
            ch as u32
        );
    }
}

#[test]
fn display_title_normalizes_tabs_skips_controls_and_trims_whitespace() {
    assert_eq!(display_title(""), None);
    assert_eq!(display_title("      "), None);
    assert_eq!(display_title("\t\t"), None);
    assert_eq!(display_title("\u{00A0}\u{00A0}"), None);
    assert_eq!(display_title("  hello  "), Some("hello".into()));
    assert_eq!(display_title("\t title \t"), Some("title".into()));
    assert_eq!(display_title("before\tafter"), Some("before after".into()));
    assert_eq!(display_title("\u{00A0}hi\u{00A0}"), Some("hi".into()));
    // Other ASCII controls are ignored rather than halting the title.
    assert_eq!(display_title("a\u{01}b\u{1F}c\u{7F}d"), Some("abcd".into()));
    assert_eq!(display_title("a\u{01}\t\u{7F}b"), Some("a b".into()));
    assert_eq!(display_title("\u{01}\t\u{7F}"), None);
}

#[test]
fn display_title_caps_by_chars_and_keeps_multibyte_utf8_intact() {
    assert!((64..=80).contains(&UNTITLED_DISPLAY_TITLE_MAX_CHARS));
    let mixed = "aé🦀".repeat(40);
    let expected: String = mixed
        .chars()
        .take(UNTITLED_DISPLAY_TITLE_MAX_CHARS)
        .collect();
    assert_eq!(expected.chars().count(), UNTITLED_DISPLAY_TITLE_MAX_CHARS);
    assert_eq!(display_title(&mixed), Some(expected));

    let crabs = "🦀".repeat(120);
    let expected_crabs: String = "🦀".repeat(UNTITLED_DISPLAY_TITLE_MAX_CHARS);
    assert_eq!(display_title(&crabs), Some(expected_crabs));

    let exact = "é".repeat(UNTITLED_DISPLAY_TITLE_MAX_CHARS);
    assert_eq!(display_title(&format!("{exact}ignored")), Some(exact));
}

#[test]
fn display_title_huge_single_line_input_stays_bounded() {
    let huge = format!("{} rest", "A".repeat(2 * 1024 * 1024));
    let rope = Rope::from_str(&huge);
    assert_eq!(
        derive_untitled_display_title(&rope),
        Some("A".repeat(UNTITLED_DISPLAY_TITLE_MAX_CHARS))
    );

    let spaces = format!("{}Title", " ".repeat(1024 * 1024));
    assert_eq!(
        derive_untitled_display_title(&Rope::from_str(&spaces)),
        None,
        "oversized leading whitespace run must not scan to later text"
    );
}

#[test]
fn save_filename_rejects_empty_whitespace_and_later_lines() {
    assert_eq!(save_filename(""), None);
    assert_eq!(save_filename("      "), None);
    assert_eq!(save_filename("   \nTitle"), None);
    assert_eq!(save_filename("\nTitle"), None);
    assert_eq!(save_filename("\r\nTitle"), None);
    assert_eq!(save_filename(" \t"), None);

    // Leading-space skipping is capped: a huge run is bounded and yields None.
    assert_eq!(
        save_filename(&format!("{}Title", " ".repeat(64))),
        Some("Title".into())
    );
    assert_eq!(save_filename(&format!("{}Title", " ".repeat(65))), None);
}

#[test]
fn save_filename_halts_at_invalid_chars_and_trims_trailing_space_dots() {
    assert_eq!(
        save_filename("| Category | Core Question It Answers |"),
        None,
        "a leading pipe cannot start a Save As filename"
    );
    assert_eq!(save_filename("https://example.com"), Some("https".into()));
    assert_eq!(save_filename("Note 12/16"), Some("Note 12".into()));
    assert_eq!(save_filename("<h1>Title</h1>"), None);
    assert_eq!(save_filename("before\tafter"), Some("before".into()));
    assert_eq!(
        save_filename("Shopping list\ngroceries"),
        Some("Shopping list".into())
    );
    assert_eq!(
        save_filename("  indented title  "),
        Some("indented title".into())
    );
    assert_eq!(save_filename("foo. . "), Some("foo".into()));
    assert_eq!(save_filename("foo..."), Some("foo".into()));
    assert_eq!(save_filename("foo . bar. . "), Some("foo . bar".into()));
    assert_eq!(save_filename("..."), None);
    assert_eq!(save_filename(" . . "), None);
    assert_eq!(
        save_filename("first line only"),
        Some("first line only".into())
    );

    for ch in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
        assert_eq!(
            save_filename(&format!("ab{ch}cd")),
            Some("ab".into()),
            "char {ch:?} must halt after prefix"
        );
        assert_eq!(
            save_filename(&format!("{ch}abc")),
            None,
            "leading {ch:?} yields none"
        );
    }
    for ch in [
        '\u{00}', '\u{01}', '\t', '\n', '\r', '\u{1F}', '\u{7F}', '\u{0085}', '\u{2028}',
        '\u{2029}',
    ] {
        assert_eq!(
            save_filename(&format!("ab{ch}cd")),
            Some("ab".into()),
            "control/break {:#x} must halt after prefix",
            ch as u32
        );
        assert_eq!(
            save_filename(&format!("{ch}abc")),
            None,
            "leading control/break {:#x} yields none",
            ch as u32
        );
    }
}

#[test]
fn save_filename_truncates_by_chars_and_keeps_multibyte_utf8_intact() {
    let mixed = "aé🦀".repeat(40);
    let expected: String = mixed
        .chars()
        .take(UNTITLED_SAVE_FILENAME_MAX_CHARS)
        .collect();
    assert_eq!(expected.chars().count(), UNTITLED_SAVE_FILENAME_MAX_CHARS);
    assert_eq!(save_filename(&mixed), Some(expected));

    let crabs = "🦀".repeat(80);
    let expected_crabs: String = "🦀".repeat(UNTITLED_SAVE_FILENAME_MAX_CHARS);
    assert_eq!(save_filename(&crabs), Some(expected_crabs));

    let exact = "é".repeat(UNTITLED_SAVE_FILENAME_MAX_CHARS);
    assert_eq!(save_filename(&format!("{exact}ignored")), Some(exact));
}

#[test]
fn save_filename_rejects_reserved_dos_device_names_case_insensitively() {
    for name in [
        "CON",
        "con",
        "PrN",
        "AUX",
        "NUL",
        "nul.txt",
        "NUL.tar.gz",
        "COM1",
        "com9.log",
        "LPT1",
        "lpt9.log",
        "NUL. . ",
        "COM1...",
    ] {
        assert_eq!(save_filename(name), None, "{name:?} must be rejected");
    }

    for name in [
        "console", "nulify", "CONN", "COM0", "COM10", "LPT0", "LPT10", "my con",
    ] {
        assert_eq!(
            save_filename(name),
            Some(name.to_owned()),
            "{name:?} is allowed"
        );
    }
}

#[test]
fn save_filename_huge_single_line_input_stays_bounded() {
    let huge = format!("{}:ignored tail", "A".repeat(2 * 1024 * 1024));
    let rope = Rope::from_str(&huge);
    assert_eq!(
        derive_untitled_save_filename(&rope),
        Some("A".repeat(UNTITLED_SAVE_FILENAME_MAX_CHARS))
    );

    let spaces = format!("{}Title", " ".repeat(1024 * 1024));
    assert_eq!(
        derive_untitled_save_filename(&Rope::from_str(&spaces)),
        None,
        "oversized leading space run must not scan to later text"
    );
}

#[test]
fn editor_buffer_exposes_both_untitled_helpers() {
    let buffer = EditorBuffer::new("  https://example.com  ");
    assert_eq!(
        buffer.untitled_display_title(),
        Some("https://example.com".into())
    );
    assert_eq!(buffer.untitled_save_filename(), Some("https".into()));

    let buffer = EditorBuffer::new("| Category | Core Question It Answers |");
    assert_eq!(
        buffer.untitled_display_title(),
        Some("| Category | Core Question It Answers |".into())
    );
    assert_eq!(buffer.untitled_save_filename(), None);

    assert_eq!(EditorBuffer::new("   ").untitled_display_title(), None);
    assert_eq!(EditorBuffer::new("   ").untitled_save_filename(), None);
}
