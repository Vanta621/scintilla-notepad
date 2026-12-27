//! Pure print layout: Notepad header/footer tokens, grapheme-safe line
//! wrapping, tab expansion, and pagination.
//!
//! No Win32 types live here: the printer layer supplies a
//! `measure_width` callback (GDI text extents) and draws the result, so
//! the engine itself is unit-tested with a fake measurer.

use unicode_segmentation::UnicodeSegmentation;

/// Classic Notepad tab stops, in character columns.
pub const DEFAULT_TAB_WIDTH: usize = 8;

/// Page geometry in device pixels, derived from the printer DC and the
/// configured margins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageGeometry {
    /// Printable width between the left and right margins.
    pub width: i32,
    /// Printable height between the top and bottom margins.
    pub height: i32,
    /// Height of one text line.
    pub line_height: i32,
}

impl PageGeometry {
    /// Body lines that fit under the header and above the footer.
    pub fn body_capacity(&self, header_lines: usize, footer_lines: usize) -> usize {
        let line_height = self.line_height.max(1);
        let reserved = (header_lines + footer_lines) as i32 * line_height;
        let usable = (self.height - reserved).max(line_height);
        (usable / line_height).max(1) as usize
    }
}

/// Horizontal alignment of a header/footer segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A header/footer segment before positioning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedText {
    pub text: String,
    pub align: Align,
}

/// A positioned header/footer segment, relative to the printable
/// area's top-left corner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionedText {
    pub text: String,
    pub x: i32,
    pub y: i32,
}

/// Values for the Notepad header/footer codes.
#[derive(Clone, Copy, Debug)]
pub struct TokenContext<'a> {
    pub file_name: &'a str,
    pub page: usize,
    pub date: &'a str,
    pub time: &'a str,
}

/// Wrapped body lines plus header/footer for one printed page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaidOutPage {
    pub header: Vec<PositionedText>,
    pub body: Vec<String>,
    pub footer: Vec<PositionedText>,
}

/// Everything pagination needs besides the text itself.
pub struct LayoutParams<'a> {
    pub geometry: PageGeometry,
    pub tab_width: usize,
    pub header: &'a str,
    pub footer: &'a str,
    pub file_name: &'a str,
    pub date: &'a str,
    pub time: &'a str,
}

/// Expand tabs to stops and remove what cannot reach Win32 UTF-16 APIs:
/// NUL becomes a space (columns stay put) and CR is dropped (the buffer
/// is LF-normalised anyway).
pub fn expand_tabs(line: &str, tab_width: usize) -> String {
    let tab_width = tab_width.max(1);
    let mut out = String::with_capacity(line.len());
    let mut col = 0usize;
    for c in line.chars() {
        match c {
            '\t' => {
                let spaces = tab_width - (col % tab_width);
                for _ in 0..spaces {
                    out.push(' ');
                }
                col += spaces;
            }
            '\0' => {
                out.push(' ');
                col += 1;
            }
            '\r' => {}
            c => {
                out.push(c);
                col += 1;
            }
        }
    }
    out
}

/// Split into logical lines, expand tabs, and hard-wrap at `width`
/// without ever splitting a grapheme cluster. A cluster wider than the
/// page gets its own line instead of being cut.
pub fn wrap_text(
    text: &str,
    width: i32,
    tab_width: usize,
    measure: &dyn Fn(&str) -> i32,
) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let line = expand_tabs(raw, tab_width);
        wrap_line(&line, width, measure, &mut out);
    }
    out
}

fn wrap_line(line: &str, width: i32, measure: &dyn Fn(&str) -> i32, out: &mut Vec<String>) {
    if line.is_empty() {
        out.push(String::new());
        return;
    }
    let width = width.max(1);
    let mut current = String::new();
    let mut current_width = 0i32;
    for grapheme in line.graphemes(true) {
        let grapheme_width = measure(grapheme).max(0);
        if current_width + grapheme_width > width && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current.push_str(grapheme);
        current_width += grapheme_width;
    }
    out.push(current);
}

/// Expand the Notepad header/footer codes for one page into up to three
/// aligned segments. `&l`/`&c`/`&r` switch alignment, `&&` is a
/// literal ampersand, `&f` file name, `&p` page number, `&d` date and
/// `&t` time; unknown codes are kept literally. Codes are
/// case-insensitive, like Notepad.
pub fn expand_header_footer(template: &str, ctx: &TokenContext<'_>) -> Vec<PlacedText> {
    let mut segments: [String; 3] = Default::default();
    let mut current = 0usize;
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        if c != '&' {
            segments[current].push(c);
            continue;
        }
        match chars.next() {
            Some('&') => segments[current].push('&'),
            Some('l') | Some('L') => current = 0,
            Some('c') | Some('C') => current = 1,
            Some('r') | Some('R') => current = 2,
            Some('f') | Some('F') => segments[current].push_str(ctx.file_name),
            Some('p') | Some('P') => segments[current].push_str(&ctx.page.to_string()),
            Some('d') | Some('D') => segments[current].push_str(ctx.date),
            Some('t') | Some('T') => segments[current].push_str(ctx.time),
            Some(other) => {
                segments[current].push('&');
                segments[current].push(other);
            }
            None => segments[current].push('&'),
        }
    }
    let aligns = [Align::Left, Align::Center, Align::Right];
    let mut out = Vec::new();
    for (idx, text) in segments.into_iter().enumerate() {
        // One line only: a template cannot inject extra printed lines.
        let text = text.replace(['\r', '\n'], " ");
        if !text.is_empty() {
            out.push(PlacedText {
                text,
                align: aligns[idx],
            });
        }
    }
    out
}

/// Position one segment inside `width`.
pub fn position_segment(
    segment: &PlacedText,
    width: i32,
    measure: &dyn Fn(&str) -> i32,
) -> PositionedText {
    let text_width = measure(&segment.text);
    let x = match segment.align {
        Align::Left => 0,
        Align::Center => (width - text_width) / 2,
        Align::Right => width - text_width,
    };
    PositionedText {
        text: segment.text.clone(),
        x,
        y: 0,
    }
}

/// Lay the whole document out into pages, header/footer included.
pub fn layout_document(
    text: &str,
    params: &LayoutParams<'_>,
    measure: &dyn Fn(&str) -> i32,
) -> Vec<LaidOutPage> {
    let body = wrap_text(text, params.geometry.width, params.tab_width, measure);
    let base = TokenContext {
        file_name: params.file_name,
        page: 1,
        date: params.date,
        time: params.time,
    };
    // Reserve a line only when the template actually prints something.
    let header_lines = usize::from(!expand_header_footer(params.header, &base).is_empty());
    let footer_lines = usize::from(!expand_header_footer(params.footer, &base).is_empty());
    let capacity = params.geometry.body_capacity(header_lines, footer_lines);
    let total_pages = body.len().div_ceil(capacity).max(1);
    let line_height = params.geometry.line_height.max(1);
    let footer_y = params.geometry.height - footer_lines as i32 * line_height;

    let mut pages = Vec::with_capacity(total_pages);
    for page_idx in 0..total_pages {
        let ctx = TokenContext {
            page: page_idx + 1,
            ..base
        };
        let header = expand_header_footer(params.header, &ctx)
            .iter()
            .map(|segment| position_segment(segment, params.geometry.width, measure))
            .collect();
        let footer = expand_header_footer(params.footer, &ctx)
            .iter()
            .map(|segment| {
                let mut placed = position_segment(segment, params.geometry.width, measure);
                placed.y = footer_y;
                placed
            })
            .collect();
        let start = page_idx * capacity;
        let end = (start + capacity).min(body.len());
        let body_lines = if start < body.len() {
            body[start..end].to_vec()
        } else {
            Vec::new()
        };
        pages.push(LaidOutPage {
            header,
            body: body_lines,
            footer,
        });
    }
    pages
}

/// 0-based page indices selected by 1-based inclusive ranges; empty
/// ranges select every page, and out-of-range pages are clamped away.
pub fn selected_pages(total: usize, ranges: &[(usize, usize)]) -> Vec<usize> {
    if ranges.is_empty() {
        return (0..total).collect();
    }
    let mut out = Vec::new();
    for &(from, to) in ranges {
        let from = from.max(1);
        let to = to.min(total);
        if from > to {
            continue;
        }
        for page in (from - 1)..to {
            if !out.contains(&page) {
                out.push(page);
            }
        }
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";

    /// One column per char, 10 px per column.
    fn measure_mono(s: &str) -> i32 {
        s.chars().count() as i32 * 10
    }

    fn ctx() -> TokenContext<'static> {
        TokenContext {
            file_name: "notes.txt",
            page: 3,
            date: "12/16/2026",
            time: "4:05 PM",
        }
    }

    #[test]
    fn header_footer_tokens_expand_like_notepad() {
        assert_eq!(
            expand_header_footer("&f", &ctx()),
            vec![PlacedText {
                text: "notes.txt".to_owned(),
                align: Align::Left
            }]
        );
        assert_eq!(
            expand_header_footer("&d &t - &p", &ctx()),
            vec![PlacedText {
                text: "12/16/2026 4:05 PM - 3".to_owned(),
                align: Align::Left
            }]
        );
        // Left / center / right segments, in that order.
        assert_eq!(
            expand_header_footer("&lL&cC&rR", &ctx()),
            vec![
                PlacedText {
                    text: "L".to_owned(),
                    align: Align::Left
                },
                PlacedText {
                    text: "C".to_owned(),
                    align: Align::Center
                },
                PlacedText {
                    text: "R".to_owned(),
                    align: Align::Right
                },
            ]
        );
        // Literal ampersand, case-insensitive codes, unknown codes kept.
        assert_eq!(
            expand_header_footer("&& &F &P &x", &ctx()),
            vec![PlacedText {
                text: "& notes.txt 3 &x".to_owned(),
                align: Align::Left
            }]
        );
        // A template cannot inject extra printed lines.
        assert_eq!(
            expand_header_footer("a\nb", &ctx()),
            vec![PlacedText {
                text: "a b".to_owned(),
                align: Align::Left
            }]
        );
        assert!(expand_header_footer("", &ctx()).is_empty());
    }

    #[test]
    fn segments_position_left_center_right() {
        let width = 100;
        let placed = |text: &str, align| PlacedText {
            text: text.to_owned(),
            align,
        };
        assert_eq!(
            position_segment(&placed("abc", Align::Left), width, &measure_mono).x,
            0
        );
        assert_eq!(
            position_segment(&placed("abc", Align::Center), width, &measure_mono).x,
            35
        );
        assert_eq!(
            position_segment(&placed("abc", Align::Right), width, &measure_mono).x,
            70
        );
    }

    #[test]
    fn tab_expansion_uses_stops_and_sanitizes_nul() {
        assert_eq!(expand_tabs("a\tb", 8), "a       b");
        assert_eq!(expand_tabs("\tX", 4), "    X");
        assert_eq!(expand_tabs("abcd\tX", 4), "abcd    X");
        assert_eq!(expand_tabs("a\0b", 8), "a b");
        assert_eq!(expand_tabs("a\rb", 8), "ab");
    }

    #[test]
    fn wrapping_is_grapheme_safe() {
        let text = format!("ab{FAMILY}cd");
        let lines = wrap_text(&text, 30, 8, &measure_mono);
        assert_eq!(lines.concat(), text);
        for line in &lines {
            assert!(
                measure_mono(line) <= 30 || line.graphemes(true).count() == 1,
                "row {line:?}"
            );
        }
        assert_eq!(lines[0], "ab");
        assert_eq!(lines[1], FAMILY);
        assert_eq!(lines[2], "cd");

        // Combining accents wrap with their base, never split.
        let accented = "e\u{301}e\u{301}";
        let lines = wrap_text(accented, 10, 8, &measure_mono);
        assert_eq!(lines, vec!["e\u{301}".to_owned(), "e\u{301}".to_owned()]);
    }

    #[test]
    fn pagination_reserves_header_and_footer_and_filters_ranges() {
        let text = (0..10)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let params = LayoutParams {
            geometry: PageGeometry {
                width: 200,
                height: 50,
                line_height: 10,
            },
            tab_width: 8,
            header: "&f",
            footer: "&p",
            file_name: "t.txt",
            date: "d",
            time: "t",
        };
        let pages = layout_document(&text, &params, &measure_mono);
        // 50 px - header 10 - footer 10 = 30 px => 3 body lines per page.
        assert_eq!(pages.len(), 4);
        assert_eq!(pages[0].body.len(), 3);
        assert_eq!(pages[0].header[0].text, "t.txt");
        assert_eq!(pages[0].header[0].y, 0);
        assert_eq!(pages[1].footer[0].text, "2");
        assert_eq!(pages[1].footer[0].y, 40);
        assert_eq!(pages[3].body.len(), 1);

        assert_eq!(selected_pages(pages.len(), &[]), vec![0, 1, 2, 3]);
        assert_eq!(selected_pages(pages.len(), &[(2, 3)]), vec![1, 2]);
        assert_eq!(selected_pages(pages.len(), &[(3, 99)]), vec![2, 3]);
        assert_eq!(selected_pages(pages.len(), &[(9, 12)]), Vec::<usize>::new());
        // Overlapping ranges print a page once, in order.
        assert_eq!(
            selected_pages(pages.len(), &[(3, 3), (1, 2)]),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn empty_document_prints_one_page() {
        let params = LayoutParams {
            geometry: PageGeometry {
                width: 200,
                height: 50,
                line_height: 10,
            },
            tab_width: 8,
            header: "",
            footer: "",
            file_name: "t.txt",
            date: "d",
            time: "t",
        };
        let pages = layout_document("", &params, &measure_mono);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].body, vec![String::new()]);
        assert!(pages[0].header.is_empty());
    }
}
