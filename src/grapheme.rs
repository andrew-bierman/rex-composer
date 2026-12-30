//! What a reader sees as one character may be several code points: a family
//! emoji, a flag, an accent typed as a combining mark. The editor library counts
//! code points, so these helpers find where such a character starts and ends.
//! Columns here are code points, as in the library's cursor.

use ratatui::buffer::CellWidth;
use unicode_segmentation::UnicodeSegmentation;

/// The characters of `line`, each with its first and one-past-last column.
pub fn clusters(line: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    line.graphemes(true).scan(0, |col, g| {
        let start = *col;
        *col += g.chars().count();
        Some((start, *col, g))
    })
}

/// `col`, or the start of the character it is inside.
pub fn floor(line: &str, col: usize) -> usize {
    clusters(line).find(|&(_, end, _)| col < end).map_or(col, |(start, ..)| start)
}

/// `col`, or the end of the character it is inside.
pub fn ceil(line: &str, col: usize) -> usize {
    clusters(line).find(|&(_, end, _)| col <= end).map_or(col, |(start, end, _)| if col == start { col } else { end })
}

/// The start of the character drawn at cell `x` of `line`, or the line's end.
/// `cursor` is the cursor's column when it is on this line: the library draws the
/// code point under it on its own, which breaks up a joined character.
pub fn col_at_cell(line: &str, x: usize, cursor: Option<usize>, tab_len: usize) -> usize {
    let offset = |col: usize| line.char_indices().nth(col).map_or(line.len(), |(i, _)| i);
    let (a, b) = cursor.map_or((line.len(), line.len()), |c| (offset(c), offset(c + 1)));
    // `drawn` counts cells on screen. `counted` is the library's own sum of code
    // point widths, which decides how far a tab reaches.
    let (mut col, mut drawn, mut counted) = (0, 0, 0);
    for g in [&line[..a], &line[a..b], &line[b..]].into_iter().flat_map(|piece| piece.graphemes(true)) {
        if g == "\t" {
            let w = if tab_len == 0 { 0 } else { tab_len - counted % tab_len };
            drawn += w;
            counted += w;
        } else if !g.contains(char::is_control) {
            drawn += usize::from(g.cell_width());
            counted += g.chars().map(|c| usize::from(c.encode_utf8(&mut [0; 4]).cell_width())).sum::<usize>();
        }
        if x < drawn {
            return floor(line, col);
        }
        col += g.chars().count();
    }
    col
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a, e + acute, family of three, flag, b
    const MIXED: &str = "ae\u{301}👨\u{200d}👩\u{200d}👧🇫🇷b";

    #[test]
    fn floor_and_ceil_find_the_edges_of_a_character() {
        let edges: Vec<_> = clusters(MIXED).map(|(s, e, _)| (s, e)).collect();
        assert_eq!(edges, [(0, 1), (1, 3), (3, 8), (8, 10), (10, 11)]);
        for (start, end) in edges {
            assert_eq!((floor(MIXED, start), ceil(MIXED, start)), (start, start));
            for inside in start + 1..end {
                assert_eq!((floor(MIXED, inside), ceil(MIXED, inside)), (start, end));
            }
        }
        assert_eq!((floor(MIXED, 11), ceil(MIXED, 11)), (11, 11));
        assert_eq!((floor("", 0), ceil("", 0)), (0, 0));
    }

    #[test]
    fn a_tab_reaches_the_next_stop() {
        let at = |x| col_at_cell("a\tb", x, None, 4);
        assert_eq!([at(0), at(1), at(3), at(4), at(5)], [0, 1, 1, 2, 3]);
    }
}
