//! Whether a file can overflow the Python grammar's scanner (#258).
//!
//! The scanner saves its state in 1,024 bytes: two for flags, one for each
//! string that is open (255 at most) and two for each open indentation level.
//! It writes one byte too many when the count is odd, and the runtime then
//! ends the process, so such a file must not reach the parser.
//!
//! What is open at some point of the file depends on how the parser recovers
//! from errors: after an unclosed bracket it opens levels where Python has
//! none. So nothing is said here about strings, brackets or blocks. An open
//! level is wider than the one around it, and every width is the indentation of
//! some line, with that of the lines joined to it by a backslash: there are
//! never more levels than different widths, nor more strings than quotes.

/// Whether the scanner's state may not fit. Never `false` for a file that
/// overflows it; `true` for one that would not takes 384 different widths.
pub(super) fn may_overflow_the_scanner(source: &str) -> bool {
    let bytes = source.as_bytes();
    let quotes = bytes.iter().filter(|b| matches!(b, b'"' | b'\'' | b'`'));
    let strings = quotes.take(255).count();
    // Without an open string the count is even, and the scanner stops in time.
    strings > 0 && 2 * levels(bytes) + strings >= 1023
}

/// How many different widths a level may have, up to [`ENOUGH`].
fn levels(bytes: &[u8]) -> usize {
    // The scanner counts in 16 bits too.
    let mut seen = vec![false; 1 << 16];
    let mut levels = 0;
    let mut at = 0;
    // The widths there may be so far where a line of nothing but a backslash
    // ends: the next line's is added to them.
    let mut joined: Vec<u16> = Vec::new();
    while at < bytes.len() && levels < ENOUGH {
        let mut width: u16 = 0;
        loop {
            match bytes.get(at) {
                Some(b' ') => width = width.wrapping_add(1),
                Some(b'\t') => width = width.wrapping_add(8),
                Some(b'\r' | b'\x0c') => {
                    width = 0;
                    joined.clear();
                }
                _ => break,
            }
            at += 1;
        }
        for before in &mut joined {
            *before = before.wrapping_add(width);
        }
        joined.push(width);
        joined.sort_unstable();
        joined.dedup();
        // A comment opens no level. The scanner ends it at a NUL as well.
        let is_comment = bytes.get(at) == Some(&b'#');
        for &width in joined.iter().filter(|width| !is_comment && **width > 0) {
            levels += usize::from(!std::mem::replace(&mut seen[usize::from(width)], true));
        }
        let rest = &bytes[at..];
        if !rest.starts_with(b"\\\n") && !rest.starts_with(b"\\\r\n") {
            joined.clear();
        }
        let ends = |b: &u8| *b == b'\n' || (is_comment && *b == 0);
        at += rest.iter().position(ends).map_or(rest.len(), |end| end + 1);
    }
    levels
}

/// The levels that overflow the state with one string open.
const ENOUGH: usize = 511;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_counted_once_for_each_width() {
        for (source, expected) in [
            ("", 0),
            ("a\nb\n", 0),
            ("a\n  b\n  c\n    d\n  e\n", 2),
            ("a\n\tb\n        c\n", 1),
            ("a\r\n  b\r\n    c\r\n", 2),
            ("a\n    \x0c  b\n", 1),
            ("a\n  # b\n    # c\n", 0),
            ("a\n# b\0  c\n", 1),
            // `b` may be at 2, or at 1 + 2.
            ("a\n \\\n  b\n", 3),
            ("a\n\\\n\\\n\\\n    b\n\\\n    c\n", 1),
        ] {
            assert_eq!(levels(source.as_bytes()), expected, "{source:?}");
        }
    }

    /// A width is counted once, and a file of such lines is read in one pass.
    #[test]
    fn lines_joined_by_a_backslash_are_no_levels_of_their_own() {
        let repeated = "x = 'a'\n".to_owned() + &"\\\n    y = 1\n".repeat(5_000);
        assert!(!may_overflow_the_scanner(&repeated));
        let alone = "x = 'a'\n".to_owned() + &"\\\n".repeat(100_000);
        assert!(!may_overflow_the_scanner(&alone));
        let growing = "x = 'a'\n".to_owned() + &" \\\n".repeat(100_000);
        assert!(may_overflow_the_scanner(&growing));
    }

    #[test]
    fn the_limit_is_where_the_state_is_one_byte_too_long() {
        let nested = |levels: usize, last: &str| -> String {
            let lines = (0..levels).map(|n| format!("{}if x:\n", " ".repeat(n)));
            lines.collect::<String>() + &" ".repeat(levels) + last
        };
        assert!(!may_overflow_the_scanner(&nested(510, "x = 'a'\n")));
        assert!(may_overflow_the_scanner(&nested(511, "x = 'a'\n")));
        assert!(!may_overflow_the_scanner(&nested(1500, "x = 1\n")));
        // 255 open strings leave room for 383 levels.
        let strings = "f'{".repeat(300);
        assert!(!may_overflow_the_scanner(&nested(383, &strings)));
        assert!(may_overflow_the_scanner(&nested(384, &strings)));
    }
}
