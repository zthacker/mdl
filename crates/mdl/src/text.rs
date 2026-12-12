//! Text in a field's encoding, both ways: UTF-8 (the default), ASCII and
//! Latin-1; and bytes written as text, in lowercase hex. Decoding and
//! encoding share these, so they agree on what each encoding allows.

use crate::ir::TextEncoding;

/// A field's encoding: the one it names, or UTF-8, the default.
pub(crate) fn encoding_of(encoding: Option<TextEncoding>) -> TextEncoding {
    encoding.unwrap_or(TextEncoding::Utf8)
}

/// The encoding's name, for messages.
pub(crate) fn name(encoding: TextEncoding) -> &'static str {
    match encoding {
        TextEncoding::Utf8 => "UTF-8",
        TextEncoding::Ascii => "ASCII",
        TextEncoding::Latin1 => "Latin-1",
    }
}

/// The bytes lowercase hex spells, two digits a byte, as MDL writes bytes
/// (`api.md` §1) and as a bytes field's constant or identify value is
/// written (IR 2.6); `None` for any other text.
pub(crate) fn from_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    hex.as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => Some(digit(*high)? << 4 | digit(*low)?),
            _ => None,
        })
        .collect()
}

/// Bytes as text, strictly: UTF-8 must be valid, ASCII below 0x80, and
/// Latin-1 maps each byte to the code point of the same value. `None` if
/// the bytes aren't text in the encoding.
pub(crate) fn decode(bytes: &[u8], encoding: Option<TextEncoding>) -> Option<String> {
    match encoding_of(encoding) {
        TextEncoding::Utf8 => std::str::from_utf8(bytes).ok().map(str::to_string),
        TextEncoding::Ascii => bytes
            .is_ascii()
            .then(|| bytes.iter().map(|&b| char::from(b)).collect()),
        TextEncoding::Latin1 => Some(bytes.iter().map(|&b| char::from(b)).collect()),
    }
}

/// Text as bytes: UTF-8 as it is, ASCII only below 0x80, Latin-1 only up to
/// U+00FF. `None` if the text can't be written in the encoding.
pub(crate) fn encode(text: &str, encoding: Option<TextEncoding>) -> Option<Vec<u8>> {
    match encoding_of(encoding) {
        TextEncoding::Utf8 => Some(text.as_bytes().to_vec()),
        TextEncoding::Ascii => text.is_ascii().then(|| text.as_bytes().to_vec()),
        TextEncoding::Latin1 => text
            .chars()
            .map(|c| u8::try_from(u32::from(c)).ok())
            .collect(),
    }
}
