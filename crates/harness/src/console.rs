//! Reading what a child wrote, in the encoding it wrote it in.
//!
//! A child's output is not ours to vouch for. On Windows a console program
//! writes in the machine's code page — 936 (GBK) on a Chinese Windows, 1252 on
//! a Western one — unless it is told otherwise, so its Chinese is not UTF-8,
//! and read as such it is a row of replacement characters. On Unix a child
//! writes UTF-8, and that is all there is to read.
//!
//! A window of a stream may also begin or end inside a character (the bytes
//! beyond it were read earlier, or dropped): those halves are dropped rather
//! than shown as replacement characters.

use encoding_rs::Encoding;

/// Decodes what a child wrote.
///
/// `cut_start` / `cut_end` say the window's edges lie inside a character (its
/// other half is outside the window): those halves are dropped, not shown as
/// replacement characters.
pub fn decode(bytes: &[u8], cut_start: bool, cut_end: bool) -> String {
    // The whole characters of the window: a character the edge cut in half is
    // not one of them.
    let whole = whole_characters(bytes, cut_start, cut_end);
    if let Ok(text) = std::str::from_utf8(whole) {
        return text.to_owned();
    }
    // Not UTF-8: the console's code page, where the platform has one.
    if let Some(encoding) = console_encoding() {
        return decode_with(encoding, bytes, cut_start, cut_end);
    }
    // Neither: the bytes are noise, and the halves at the edges are dropped
    // all the same.
    String::from_utf8_lossy(whole).into_owned()
}

/// Decodes bytes in a code page, with the halves a window's edges cut in two
/// dropped.
pub fn decode_with(
    encoding: &'static Encoding,
    bytes: &[u8],
    cut_start: bool,
    cut_end: bool,
) -> String {
    // A code page cannot say which byte of a cut character is the broken one,
    // so the halves are tried off, the least trimmed first.
    for candidate in candidates(bytes, cut_start, cut_end) {
        let (text, _, had_errors) = encoding.decode(candidate);
        if !had_errors {
            return text.into_owned();
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// The code page a child on this machine writes in, when the platform has one
/// and we have a table for it. `None` on Unix, where everything a child writes
/// is UTF-8.
pub fn console_encoding() -> Option<&'static Encoding> {
    #[cfg(windows)]
    {
        // A console program writes in the console's OEM code page; the shell's
        // own messages are in the ANSI one. On a Chinese Windows both are 936
        // (GBK).
        let pages = [
            unsafe { windows_sys::Win32::Globalization::GetOEMCP() },
            unsafe { windows_sys::Win32::Globalization::GetACP() },
        ];
        pages.iter().find_map(|page| encoding_for_code_page(*page))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The encoding of a Windows code page, when we have a table for it.
#[cfg(windows)]
fn encoding_for_code_page(code_page: u32) -> Option<&'static Encoding> {
    match code_page {
        936 => Some(encoding_rs::GBK),
        949 => Some(encoding_rs::EUC_KR),
        950 => Some(encoding_rs::BIG5),
        932 => Some(encoding_rs::SHIFT_JIS),
        874 => Some(encoding_rs::WINDOWS_874),
        1250 => Some(encoding_rs::WINDOWS_1250),
        1251 => Some(encoding_rs::WINDOWS_1251),
        1252 => Some(encoding_rs::WINDOWS_1252),
        1253 => Some(encoding_rs::WINDOWS_1253),
        1254 => Some(encoding_rs::WINDOWS_1254),
        1255 => Some(encoding_rs::WINDOWS_1255),
        1256 => Some(encoding_rs::WINDOWS_1256),
        1257 => Some(encoding_rs::WINDOWS_1257),
        1258 => Some(encoding_rs::WINDOWS_1258),
        _ => None,
    }
}

/// The bytes of a window, with the halves of a character its edges cut in two
/// tried off: the least trimmed first.
fn candidates(bytes: &[u8], cut_start: bool, cut_end: bool) -> Vec<&[u8]> {
    let mut out = vec![bytes];
    if cut_start && bytes.len() > 1 {
        out.push(&bytes[1..]);
    }
    if cut_end && bytes.len() > 1 {
        out.push(&bytes[..bytes.len() - 1]);
    }
    if cut_start && cut_end && bytes.len() > 2 {
        out.push(&bytes[1..bytes.len() - 1]);
    }
    out
}

/// The bytes of a window that are whole characters: the halves of a
/// character the window's edges cut in two are not among them.
fn whole_characters(bytes: &[u8], cut_start: bool, cut_end: bool) -> &[u8] {
    let mut start = 0;
    let mut end = bytes.len();
    if cut_start {
        // The window begins inside a character: its leading continuation
        // bytes belong to a character that started before it.
        while start < end && bytes[start] & 0xC0 == 0x80 {
            start += 1;
        }
    }
    if cut_end {
        // The window ends inside a character: the last bytes are the start of
        // one that continues past it.
        end = before_incomplete_char(bytes, start, end);
    }
    &bytes[start..end]
}

/// The end of the last whole character in `bytes[..end]`: a character that
/// continues past `end` is not among them.
fn before_incomplete_char(bytes: &[u8], start: usize, end: usize) -> usize {
    // A character is at most four bytes, so its first byte is at most three
    // bytes back from the end.
    let from = end.saturating_sub(4).max(start);
    let mut index = end;
    while index > from {
        index -= 1;
        let length = utf8_char_length(bytes[index]);
        if length == 0 {
            // A continuation byte: the character it belongs to started
            // further back.
            continue;
        }
        if length == 1 || index + length <= end {
            // An ASCII byte, or a whole character.
            return end;
        }
        // The character continues past the window: it is not whole.
        return index;
    }
    end
}

/// How many bytes the character starting with `lead` takes, or 0 when the
/// byte does not start a character.
fn utf8_char_length(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_is_read_as_it_is() {
        assert_eq!(
            decode("你好，世界 😀\n".as_bytes(), false, false),
            "你好，世界 😀\n"
        );
    }

    #[test]
    fn a_window_cut_inside_a_character_drops_the_half() {
        // The window begins in the middle of 你 (its second and third bytes)
        // and ends in the middle of 界.
        let text = "你好世界".as_bytes();
        let window = &text[1..text.len() - 1];
        assert_eq!(decode(window, true, true), "好世");
    }

    #[test]
    fn a_window_cut_at_a_character_boundary_keeps_its_characters() {
        let text = "你好世界".as_bytes();
        // The window begins at 世's first byte, though the flag says the
        // window was cut: a character that is whole is kept.
        let window = &text[6..];
        assert_eq!(decode(window, true, false), "世界");
    }

    #[test]
    fn chinese_in_a_code_page_is_read_as_chinese() {
        let (bytes, _, had_errors) = encoding_rs::GBK.encode("你好，世界\n");
        assert!(!had_errors);
        assert_eq!(
            decode_with(&encoding_rs::GBK, &bytes, false, false),
            "你好，世界\n"
        );
    }

    #[test]
    fn a_code_page_cut_at_its_edge_drops_the_half() {
        let (bytes, _, _) = encoding_rs::GBK.encode("你好");
        // The window begins with the second byte of 你: the half is dropped
        // and 好 is what is left.
        let window = &bytes[1..];
        assert_eq!(decode_with(&encoding_rs::GBK, window, true, false), "好");
    }

    #[test]
    fn a_code_page_that_cannot_read_the_bytes_leaves_them_alone() {
        // Not a code page's text at all: nothing better to read it as.
        let noise: Vec<u8> = (0u8..=255).collect();
        let text = decode_with(&encoding_rs::GBK, &noise, false, false);
        assert!(text.contains('\u{FFFD}'));
    }
}
