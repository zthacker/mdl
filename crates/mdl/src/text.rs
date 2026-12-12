//! Text in a field's encoding, both ways: UTF-8 (the default), ASCII and
//! Latin-1; and bytes written as text, in lowercase hex or a UUID's
//! groups. Decoding and encoding share these, so they agree on what each
//! encoding allows.

use crate::ir::{BytesForm, TextEncoding};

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

/// Bytes as lowercase hex, two digits a byte.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A `bytes` locator's bytes as text in its form: lowercase hex, or a
/// UUID's 8-4-4-4-12 groups of it (`decoding.md` §3.1). The caller reads
/// 16 bytes for a UUID, as validation requires.
pub(crate) fn bytes_text(bytes: &[u8], form: BytesForm) -> String {
    let digits = hex(bytes);
    match form {
        BytesForm::Hex => digits,
        BytesForm::Uuid => {
            let mut text = String::with_capacity(digits.len() + 4);
            for (index, digit) in digits.chars().enumerate() {
                if matches!(index, 8 | 12 | 16 | 20) {
                    text.push('-');
                }
                text.push(digit);
            }
            text
        }
    }
}

/// The `length` bytes `text` names in a `bytes` locator's form, if it is
/// that form's one spelling of them: the inverse of [`bytes_text`].
pub(crate) fn from_bytes_text(text: &str, form: BytesForm, length: usize) -> Option<Vec<u8>> {
    let bytes = match form {
        BytesForm::Hex => from_hex(text)?,
        BytesForm::Uuid => {
            let groups: Vec<&str> = text.split('-').collect();
            let sizes: Vec<usize> = groups.iter().map(|group| group.len()).collect();
            if sizes != [8, 4, 4, 4, 12] {
                return None;
            }
            from_hex(&groups.concat())?
        }
    };
    (bytes.len() == length).then_some(bytes)
}

/// What a `bytes` locator reads, for messages: `12 bytes, read as 24
/// lowercase hex digits`, or the UUID form.
pub(crate) fn bytes_text_rule(length: u32, form: BytesForm) -> String {
    match form {
        BytesForm::Hex => format!(
            "{length} {}, read as {} lowercase hex digits",
            if length == 1 { "byte" } else { "bytes" },
            u64::from(length) * 2
        ),
        BytesForm::Uuid => "a UUID, read as lowercase hex in groups of 8, 4, 4, 4 and 12 digits \
                            joined by -"
            .to_string(),
    }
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

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_bytes_locator_has_one_spelling_of_its_bytes() {
        let uuid: Vec<u8> = (0..16).map(|n| n * 0x11).collect();
        assert_eq!(
            bytes_text(&uuid, BytesForm::Uuid),
            "00112233-4455-6677-8899-aabbccddeeff"
        );
        assert_eq!(bytes_text(&[0x0a, 0xff], BytesForm::Hex), "0aff");
        for (text, form, length) in [
            ("0AFF", BytesForm::Hex, 2),
            ("0aff", BytesForm::Hex, 3),
            ("0af", BytesForm::Hex, 2),
            ("00112233-4455-6677-8899-AABBCCDDEEFF", BytesForm::Uuid, 16),
            ("00112233445566778899aabbccddeeff", BytesForm::Uuid, 16),
            (
                "{00112233-4455-6677-8899-aabbccddeeff}",
                BytesForm::Uuid,
                16,
            ),
            ("0011223-34455-6677-8899-aabbccddeeff", BytesForm::Uuid, 16),
            ("00112233-4455-6677-8899-aabbccddee+f", BytesForm::Uuid, 16),
        ] {
            assert_eq!(from_bytes_text(text, form, length), None, "{text:?}");
        }
    }

    proptest! {
        #[test]
        fn bytes_text_reads_back(bytes in proptest::collection::vec(any::<u8>(), 1..40)) {
            let text = bytes_text(&bytes, BytesForm::Hex);
            prop_assert_eq!(from_bytes_text(&text, BytesForm::Hex, bytes.len()), Some(bytes));
        }

        #[test]
        fn a_uuid_reads_back(bytes in proptest::array::uniform16(any::<u8>())) {
            let text = bytes_text(&bytes, BytesForm::Uuid);
            prop_assert_eq!(text.len(), 36);
            prop_assert_eq!(from_bytes_text(&text, BytesForm::Uuid, 16), Some(bytes.to_vec()));
        }
    }
}
