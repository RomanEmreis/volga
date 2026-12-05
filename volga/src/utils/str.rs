//! Utilities for `String`, `str`, `[u8]`

use memchr::memchr_iter;

/// Search for the first occurrence of a byte in a slice using [`memchr::memchr`]
#[inline(always)]
pub fn memchr_contains(needle: u8, haystack: &[u8]) -> bool {
    memchr::memchr(needle, haystack).is_some()
}

/// Splits a byte slice into lines at `\n`, `\r` and `\r\n`, the line breaks of an event
/// stream (HTML Living Standard, "Parsing an event stream"), using [`memchr::memchr2`].
///
/// A `\r\n` is one line break. There is always at least one line: an empty slice is one
/// empty line, and a line break at the end is followed by one.
#[inline]
pub(crate) fn memchr_split_lines(value: &[u8]) -> MemchrSplitLines<'_> {
    MemchrSplitLines { rest: Some(value) }
}

/// Splits a string slice by an ASCII delimiter using [`memchr::memchr_iter`], excluding
/// empty substrings.
///
/// The substrings are sliced out of `value` at the positions the delimiter was found at,
/// which are always character boundaries for an ASCII byte - so, unlike splitting the bytes
/// and reading each part back as UTF-8, nothing is validated twice.
#[inline]
pub(crate) fn memchr_split_nonempty(delimiter: u8, value: &str) -> MemchrSplitNonEmpty<'_> {
    debug_assert!(
        delimiter.is_ascii(),
        "the delimiter has to be an ASCII byte"
    );

    MemchrSplitNonEmpty {
        value,
        iter: memchr_iter(delimiter, value.as_bytes()),
        last: 0,
    }
}

/// An iterator over the lines of a byte slice, see [`memchr_split_lines`].
pub(crate) struct MemchrSplitLines<'a> {
    /// What follows the last line break found, `None` once the last line is yielded.
    rest: Option<&'a [u8]>,
}

/// An iterator over the substrings of a string slice separated by an ASCII delimiter,
/// excluding empty substrings.
#[derive(Clone)]
pub(crate) struct MemchrSplitNonEmpty<'a> {
    value: &'a str,
    iter: memchr::Memchr<'a>,
    last: usize,
}

impl<'a> Iterator for MemchrSplitNonEmpty<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        for pos in self.iter.by_ref() {
            let start = self.last;
            let end = pos;
            self.last = pos + 1;

            if end > start {
                return Some(&self.value[start..end]);
            }
        }

        let start = self.last;
        if start < self.value.len() {
            self.last = self.value.len();
            return Some(&self.value[start..]);
        }

        None
    }
}

impl<'a> Iterator for MemchrSplitLines<'a> {
    type Item = &'a [u8];

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.rest?;
        let Some(end) = memchr::memchr2(b'\n', b'\r', rest) else {
            self.rest = None;
            return Some(rest);
        };

        let (line, tail) = rest.split_at(end);
        self.rest = Some(match tail {
            [b'\r', b'\n', tail @ ..] | [_, tail @ ..] => tail,
            [] => &[],
        });
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(value: &str) -> Vec<&str> {
        memchr_split_lines(value.as_bytes())
            .map(|line| std::str::from_utf8(line).unwrap())
            .collect()
    }

    #[test]
    fn it_splits_lines() {
        assert_eq!(lines("a\nb\rc\r\nd"), ["a", "b", "c", "d"]);
    }

    #[test]
    fn it_splits_lines_at_breaks_next_to_each_other() {
        assert_eq!(lines("a\n\rb"), ["a", "", "b"]);
        assert_eq!(lines("a\n\nb"), ["a", "", "b"]);
        assert_eq!(lines("a\r\rb"), ["a", "", "b"]);
        assert_eq!(lines("a\r\n\r\nb"), ["a", "", "b"]);
        assert_eq!(lines("a\r\r\nb"), ["a", "", "b"]);
    }

    #[test]
    fn it_splits_lines_with_breaks_at_the_ends() {
        assert_eq!(lines("\na\r"), ["", "a", ""]);
        assert_eq!(lines("a\r\n"), ["a", ""]);
        assert_eq!(lines("\r\n"), ["", ""]);
        assert_eq!(lines("\r"), ["", ""]);
    }

    #[test]
    fn it_splits_lines_around_multibyte_characters() {
        assert_eq!(
            lines("\u{447}\u{430}\r\u{1f980}\n\u{2028}"),
            ["\u{447}\u{430}", "\u{1f980}", "\u{2028}"]
        );
    }

    #[test]
    fn it_splits_non_empty_str() {
        let str = "asdsa,faf,dfd,,dfffffff,fdfsdfdsfd,";

        let parts = memchr_split_nonempty(b',', str).collect::<Vec<_>>();

        assert_eq!(parts, ["asdsa", "faf", "dfd", "dfffffff", "fdfsdfdsfd"]);
    }

    #[test]
    fn it_splits_empty_str_into_one_empty_line() {
        assert_eq!(lines(""), [""]);
        assert_eq!(lines("abc"), ["abc"]);
    }

    #[test]
    fn it_splits_non_empty_empty_str() {
        let str = "";

        let parts = memchr_split_nonempty(b',', str).collect::<Vec<_>>();

        assert_eq!(parts.len(), 0);
    }

    #[test]
    fn it_splits_non_empty_str_around_multibyte_characters() {
        let str = "/\u{447}\u{430}\u{441}\u{442}\u{44c}//\u{1f980}/x/";

        let parts = memchr_split_nonempty(b'/', str).collect::<Vec<_>>();

        assert_eq!(
            parts,
            ["\u{447}\u{430}\u{441}\u{442}\u{44c}", "\u{1f980}", "x"]
        );
    }
}
