//! Buffer movement tests, grouped by domain.

mod graphemes;
mod home_end_and_scroll;
mod vertical;
mod words;

use unicode_segmentation::UnicodeSegmentation;

const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
const FLAG: &str = "\u{1F1FA}\u{1F1F8}";
const ACCENT_E: &str = "e\u{301}";
fn cluster_boundaries(text: &str) -> Vec<usize> {
    text.graphemes(true)
        .scan(0usize, |acc, g| {
            let start = *acc;
            *acc += g.chars().count();
            Some(start)
        })
        .chain(std::iter::once(text.chars().count()))
        .collect()
}
