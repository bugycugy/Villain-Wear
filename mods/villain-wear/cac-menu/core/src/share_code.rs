//! One-line character share codes (`VW1:...`) for clipboard copy/paste.
//!
//! Wire format:
//! ```text
//! VW1:<base64url_nopad(raw_deflate(canonical_impex_v2) || crc32_ieee_le(b"VW1:" || raw_deflate))>
//! ```
//!
//! Security & privacy invariants:
//! - Add-on pieces and `addon` lines are stripped completely during encoding (never emitted as `hidden` lines).
//! - Decoding enforces strict length (`<= 16_384` chars), ASCII base64url alphabet, minimum payload (`>= 6` bytes),
//!   and IEEE CRC-32 verification *before* invoking `miniz_oxide::inflate::decompress_to_vec_with_limit` (`<= 64 KiB`).
//! - Any `hidden` line inside decompressed text is rejected as defense in depth before handing off to `impex::import`,
//!   which enforces all adults-only (`child_signifier`, `is_child_item`), piece-cap, and unknown-piece rules.

use std::fmt;

use crate::impex::{self, Character, Imported};
use crate::outfit::Outfit;

/// Version 1 share code prefix (also domain-separates the IEEE CRC-32 checksum).
pub const PREFIX: &str = "VW1:";
/// Hard ceiling on trimmed input length (in Unicode scalar values / ASCII bytes) before decoding.
pub const MAX_CODE_CHARS: usize = 16_384;
/// Hard ceiling on inflated payload size (64 KiB decompression-bomb cap).
pub const MAX_DECOMPRESSED_BYTES: usize = 65_536;
/// Minimum decoded binary payload length: at least 2 bytes of raw deflate plus 4 bytes of CRC-32.
pub const MIN_PAYLOAD_BYTES: usize = 6;

const DEFLATE_LEVEL: u8 = 10;

/// Result of encoding a character into a 1-line share code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedShareCode {
    /// Complete share code string (`VW1:...`), ASCII-only, single line, URL-safe.
    pub code: String,
    /// `true` if any add-on piece, add-on colourway/material override, or `Character::addon` line was stripped.
    pub stripped_addons: bool,
}

/// Reason a share code string was rejected by [`decode_share_code`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareCodeError {
    /// Trimmed input exceeded [`MAX_CODE_CHARS`].
    TooLong,
    /// Trimmed input did not start with [`PREFIX`] (`VW1:`).
    MissingPrefix,
    /// Body contained non-ASCII or non-base64url characters, or malformed base64url framing.
    InvalidBase64,
    /// Decoded payload was shorter than [`MIN_PAYLOAD_BYTES`].
    TooShort,
    /// Trailing IEEE CRC-32 did not match `b"VW1:" || raw_deflate`.
    ChecksumMismatch,
    /// Decompressed data exceeded [`MAX_DECOMPRESSED_BYTES`] (64 KiB).
    DecompressedTooLarge,
    /// Raw-deflate stream failed to decompress.
    DecompressFailed,
    /// Decompressed bytes were not valid UTF-8.
    InvalidUtf8,
    /// Decompressed text contained forbidden `hidden` add-on data.
    HiddenDataForbidden,
    /// Underlying `impex::import` refused the character text (format/header/adults-only/caps).
    Import(String),
}

impl fmt::Display for ShareCodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => f.write_str("share code is too long"),
            Self::MissingPrefix => f.write_str("not a Villain Wear share code (missing VW1: prefix)"),
            Self::InvalidBase64 => f.write_str("share code has invalid characters"),
            Self::TooShort => f.write_str("share code is truncated"),
            Self::ChecksumMismatch => f.write_str("share code is damaged (checksum mismatch)"),
            Self::DecompressedTooLarge => f.write_str("share code exceeds the 64 KiB safety limit"),
            Self::DecompressFailed => f.write_str("share code could not be decompressed"),
            Self::InvalidUtf8 => f.write_str("share code is not valid UTF-8 text"),
            Self::HiddenDataForbidden => f.write_str("share code contains forbidden add-on data"),
            Self::Import(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ShareCodeError {}

/// Encodes `character` into a compact 1-line `VW1:...` share code.
///
/// Omits item display names (`name_of = |_| None`) to shrink output size and strictly strips all add-on pieces
/// (where `is_addon_piece(item)` is `true`), add-on colourway/material entries, and `character.addon` lines so no
/// `hidden` block is ever emitted.
pub fn encode_share_code(character: &Character, is_addon_piece: impl Fn(u32) -> bool) -> EncodedShareCode {
    let had_addon_lines = !character.addon.is_empty();
    let had_addon_pieces = character.look.outfit.pieces().iter().any(|p| is_addon_piece(p.item));
    let had_addon_colourways = character.look.colourways.iter().any(|(item, _)| is_addon_piece(*item));
    let had_addon_mats = character.look.mat_overrides.iter().any(|(item, _, _)| is_addon_piece(*item));
    let stripped_addons = had_addon_lines || had_addon_pieces || had_addon_colourways || had_addon_mats;

    let mut clean = character.clone();
    clean.addon.clear();
    if had_addon_pieces {
        clean.look.outfit = Outfit::from_pieces(
            character.look.outfit.pieces().iter().copied().filter(|p| !is_addon_piece(p.item)),
        );
    }
    if had_addon_colourways {
        clean.look.colourways.retain(|(item, _)| !is_addon_piece(*item));
    }
    if had_addon_mats {
        clean.look.mat_overrides.retain(|(item, _, _)| !is_addon_piece(*item));
    }

    // Export canonical impex v2 with no item names; also pass `is_addon_piece` and filter any `hidden` line so
    // add-on payloads can never appear even if `impex::export_hiding` changes.
    let exported = impex::export_hiding(&clean, |_| None, &is_addon_piece);
    let canonical = strip_hidden_lines(&exported);

    let code = pack_deflate_payload(canonical.as_bytes());
    EncodedShareCode { code, stripped_addons }
}

/// Decodes and validates a 1-line `VW1:...` share code, passing the inflated text through [`impex::import`].
pub fn decode_share_code(input: &str, known_piece: impl Fn(u32) -> bool) -> Result<Imported, ShareCodeError> {
    let trimmed = input.trim();
    // Fast byte-length ceiling before scanning chars: valid codes are ASCII (1 char == 1 byte), and > 4x bytes
    // guarantees > MAX_CODE_CHARS Unicode scalar values.
    if trimmed.len() > MAX_CODE_CHARS * 4 {
        return Err(ShareCodeError::TooLong);
    }
    if trimmed.is_ascii() {
        if trimmed.len() > MAX_CODE_CHARS {
            return Err(ShareCodeError::TooLong);
        }
    } else if trimmed.chars().count() > MAX_CODE_CHARS {
        return Err(ShareCodeError::TooLong);
    }

    let Some(body) = trimmed.strip_prefix(PREFIX) else {
        return Err(ShareCodeError::MissingPrefix);
    };
    if body.is_empty() || !body.is_ascii() {
        return Err(ShareCodeError::InvalidBase64);
    }

    let raw = b64url_decode_nopad(body).ok_or(ShareCodeError::InvalidBase64)?;
    if raw.len() < MIN_PAYLOAD_BYTES {
        return Err(ShareCodeError::TooShort);
    }

    let (deflate_bytes, crc_bytes) = raw.split_at(raw.len() - 4);
    let expected_crc = u32::from_le_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
    let actual_crc = crc32_ieee_parts(&[PREFIX.as_bytes(), deflate_bytes]);
    if actual_crc != expected_crc {
        return Err(ShareCodeError::ChecksumMismatch);
    }

    let inflated = match miniz_oxide::inflate::decompress_to_vec_with_limit(deflate_bytes, MAX_DECOMPRESSED_BYTES) {
        Ok(v) => v,
        Err(err) if err.status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput => {
            return Err(ShareCodeError::DecompressedTooLarge);
        }
        Err(_) => return Err(ShareCodeError::DecompressFailed),
    };

    let text = match String::from_utf8(inflated) {
        Ok(s) => s,
        Err(_) => return Err(ShareCodeError::InvalidUtf8),
    };

    // Defense in depth: share codes never carry `hidden` add-on blobs.
    if contains_hidden_line(&text) {
        return Err(ShareCodeError::HiddenDataForbidden);
    }

    let imported = impex::import(&text, known_piece).map_err(ShareCodeError::Import)?;
    if !imported.character.addon.is_empty() {
        return Err(ShareCodeError::HiddenDataForbidden);
    }
    Ok(imported)
}

fn is_hidden_line(line: &str) -> bool {
    let t = line.trim();
    t == "hidden" || t.starts_with("hidden ") || t.starts_with("hidden\t")
}

fn contains_hidden_line(text: &str) -> bool {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines().any(is_hidden_line)
}

fn strip_hidden_lines(text: &str) -> String {
    if !contains_hidden_line(text) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if !is_hidden_line(line) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn pack_deflate_payload(plain: &[u8]) -> String {
    let deflated = miniz_oxide::deflate::compress_to_vec(plain, DEFLATE_LEVEL);
    pack_raw_deflate(&deflated)
}

fn pack_raw_deflate(deflated: &[u8]) -> String {
    let crc = crc32_ieee_parts(&[PREFIX.as_bytes(), deflated]);
    let mut payload = Vec::with_capacity(deflated.len() + 4);
    payload.extend_from_slice(deflated);
    payload.extend_from_slice(&crc.to_le_bytes());

    let mut code = String::with_capacity(PREFIX.len() + payload.len().div_ceil(3) * 4);
    code.push_str(PREFIX);
    b64url_encode_nopad_into(&payload, &mut code);
    code
}

// ---------------------------------------------------------------------------------------------------- IEEE CRC-32

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if (c & 1) != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn crc32_ieee_parts(parts: &[&[u8]]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for part in parts {
        for &b in *part {
            crc = CRC32_TABLE[((crc ^ u32::from(b)) & 0xff) as usize] ^ (crc >> 8);
        }
    }
    !crc
}

// -------------------------------------------------------------------------------------------- Base64url (no pad)

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url_encode_nopad_into(data: &[u8], out: &mut String) {
    for c in data.chunks(3) {
        let b0 = u32::from(c[0]);
        let b1 = u32::from(*c.get(1).unwrap_or(&0));
        let b2 = u32::from(*c.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL[((n >> 18) & 63) as usize] as char);
        out.push(B64URL[((n >> 12) & 63) as usize] as char);
        if c.len() >= 2 {
            out.push(B64URL[((n >> 6) & 63) as usize] as char);
        }
        if c.len() == 3 {
            out.push(B64URL[(n & 63) as usize] as char);
        }
    }
}

fn b64url_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn b64url_decode_nopad(s: &str) -> Option<Vec<u8>> {
    let (chunks, rem) = s.as_bytes().as_chunks::<4>();
    if rem.len() == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len() * 3 + rem.len().saturating_sub(1));
    for chunk in chunks {
        let v0 = b64url_val(chunk[0])?;
        let v1 = b64url_val(chunk[1])?;
        let v2 = b64url_val(chunk[2])?;
        let v3 = b64url_val(chunk[3])?;
        out.push((v0 << 2) | (v1 >> 4));
        out.push((v1 << 4) | (v2 >> 2));
        out.push((v2 << 6) | v3);
    }
    match rem {
        [] => {}
        [c0, c1] => {
            let v0 = b64url_val(*c0)?;
            let v1 = b64url_val(*c1)?;
            if (v1 & 0x0f) != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
        }
        [c0, c1, c2] => {
            let v0 = b64url_val(*c0)?;
            let v1 = b64url_val(*c1)?;
            let v2 = b64url_val(*c2)?;
            if (v2 & 0x03) != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        }
        _ => unreachable!(),
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::Appearance;
    use crate::colourway::Colourway;
    use crate::faces::{FaceSwapSpec, BASE_VAR};
    use crate::impex::Who;
    use crate::outfit::{Piece, MAX_PIECES};

    fn rich_character() -> Character {
        let mut look = Appearance::new();
        look.model = Some("cs_vicki".into());
        assert!(look.set_height(172.5));
        assert!(look.set_body_size(1.04));
        assert!(look.set_slider(0x0000_002a, 0.75));
        assert!(look.set_slider(0x0000_0010, -0.25));
        look.face_sliders = vec![("eye_s".into(), 0.08), ("jaw_w".into(), -0.12)];
        look.eye_rgb = Some([0x2e, 0x6c, 0xc8]);
        look.hair_col = vec![
            "0 1 200 80 60 0 45 70 85 0".into(),
            "1 1 30 90 50 1 15 60 70 25".into(),
        ];
        look.colourways = vec![(
            0x6df7_e091,
            Colourway { palette: 0x1a5e_6fbf, rows: [0x39, 0x06, 0x00] },
        )];
        look.mat_overrides = vec![(0xc698_79c5, 0, [0xbc, 0x4a, 0x00])];
        look.face_swap = Some(FaceSwapSpec {
            owner_model: 0x1122_3344_5566_7788,
            head: (0x5d78_8b10, BASE_VAR),
            face_part: Some((0xaabb_ccdd, BASE_VAR)),
            teeth: Some((0x2233_4455, BASE_VAR)),
            name: "Mandy".into(),
            brightness: Some(182),
        });
        look.outfit = Outfit::from_pieces([
            Piece { item: 0x9d40_f390, pack: 0x44e2_1c90 },
            Piece { item: 0xc84d_8134, pack: 7 },
        ]);
        Character {
            name: "Vice Sunset".into(),
            who: Who::Lucia,
            female: Some(true),
            look,
            addon: Vec::new(),
        }
    }

    #[test]
    fn crc32_ieee_matches_standard_vector() {
        assert_eq!(crc32_ieee_parts(&[b"123456789"]), 0xcbf4_3926);
        assert_eq!(crc32_ieee_parts(&[b"1234", b"56789"]), 0xcbf4_3926);
    }

    #[test]
    fn b64url_nopad_round_trips_all_remainders_and_rejects_non_canonical() {
        for len in 0..=18 {
            let data: Vec<u8> = (0..len).map(|i| ((i * 53 + 17) & 0xff) as u8).collect();
            let mut enc = String::new();
            b64url_encode_nopad_into(&data, &mut enc);
            assert!(!enc.contains('='), "must omit padding: {enc}");
            assert!(enc.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
            assert_eq!(b64url_decode_nopad(&enc), Some(data));
        }
        // Standard base64 chars and padding are rejected.
        assert_eq!(b64url_decode_nopad("ab+c"), None);
        assert_eq!(b64url_decode_nopad("ab/c"), None);
        assert_eq!(b64url_decode_nopad("ab=="), None);
        assert_eq!(b64url_decode_nopad("a"), None);
        // Non-zero trailing unused bits in 2-char and 3-char final groups are rejected.
        assert_eq!(b64url_decode_nopad("AB"), None); // low 4 bits of 'B' (1) != 0
        assert_eq!(b64url_decode_nopad("AAB"), None); // low 2 bits of 'B' (1) != 0
    }

    #[test]
    fn full_character_round_trip_and_whitespace_trimming() {
        let c = rich_character();
        let enc = encode_share_code(&c, |_| false);
        assert!(!enc.stripped_addons);
        assert!(enc.code.starts_with(PREFIX));
        assert!(!enc.code.contains('\n') && !enc.code.contains(' ') && !enc.code.contains('='));

        let padded = format!("  \r\n\t{} \n ", enc.code);
        let imported = decode_share_code(&padded, |_| true).expect("valid code decodes");
        assert_eq!(imported.character, c);
        assert!(imported.skipped.is_empty());
        assert_eq!(imported.dropped, 0);

        // Unknown pieces are skipped identically to impex::import (hex id since item names are omitted).
        let partial = decode_share_code(&enc.code, |id| id != 0xc84d_8134).expect("partial decodes");
        assert_eq!(partial.character.look.outfit.pieces(), &[Piece { item: 0x9d40_f390, pack: 0x44e2_1c90 }]);
        assert_eq!(partial.skipped, vec!["c84d8134".to_string()]);
    }

    #[test]
    fn addon_pieces_overrides_and_lines_are_strictly_stripped() {
        let addon_item = 0xfffb_3001;
        let mut c = rich_character();
        c.look.outfit = Outfit::from_pieces([
            Piece { item: 0x9d40_f390, pack: 0x44e2_1c90 },
            Piece { item: addon_item, pack: 7 },
        ]);
        c.look.colourways.push((
            addon_item,
            Colourway { palette: 0x1a5e_6fbf, rows: [1, 2, 3] },
        ));
        c.look.mat_overrides.push((addon_item, 2, [0xaa, 0xbb, 0xcc]));
        c.addon = vec!["file villain-wear-areola.txt areola 0123 aabbcc 50 50 50".into()];

        let enc = encode_share_code(&c, |id| id == addon_item);
        assert!(enc.stripped_addons);

        // Inspect raw decompressed text to prove zero add-on traces or `hidden` lines were emitted.
        let raw = b64url_decode_nopad(enc.code.strip_prefix(PREFIX).unwrap()).unwrap();
        let plain = String::from_utf8(
            miniz_oxide::inflate::decompress_to_vec_with_limit(&raw[..raw.len() - 4], MAX_DECOMPRESSED_BYTES).unwrap(),
        )
        .unwrap();
        assert!(!plain.contains("hidden"), "no hidden line in share code: {plain}");
        assert!(!plain.contains("fffb3001"), "no addon item hash in share code: {plain}");
        assert!(!plain.contains("areola"), "no addon text in share code: {plain}");

        // Decoding even with `known_piece = |_| true` yields only the vanilla piece and empty addon list.
        let decoded = decode_share_code(&enc.code, |_| true).unwrap();
        assert!(decoded.character.addon.is_empty());
        assert_eq!(decoded.character.look.outfit.pieces(), &[Piece { item: 0x9d40_f390, pack: 0x44e2_1c90 }]);
        assert!(!decoded.character.look.colourways.iter().any(|(id, _)| *id == addon_item));
        assert!(!decoded.character.look.mat_overrides.iter().any(|(id, _, _)| *id == addon_item));

        // Stripped flag also triggers when ONLY addon lines (no addon pieces) are present.
        let mut lines_only = rich_character();
        lines_only.addon = vec!["tone 1 2 3".into()];
        let enc2 = encode_share_code(&lines_only, |_| false);
        assert!(enc2.stripped_addons);
        assert!(decode_share_code(&enc2.code, |_| true).unwrap().character.addon.is_empty());
    }

    #[test]
    fn crc_corruption_and_domain_mismatch_are_rejected() {
        let enc = encode_share_code(&rich_character(), |_| false);
        let mut raw = b64url_decode_nopad(enc.code.strip_prefix(PREFIX).unwrap()).unwrap();

        // Flip a bit in the compressed payload.
        raw[0] ^= 0x01;
        let mut bad_payload = String::from(PREFIX);
        b64url_encode_nopad_into(&raw, &mut bad_payload);
        assert_eq!(decode_share_code(&bad_payload, |_| true), Err(ShareCodeError::ChecksumMismatch));

        // Flip a bit in the CRC trailer.
        raw[0] ^= 0x01;
        let last = raw.len() - 1;
        raw[last] ^= 0x80;
        let mut bad_crc = String::from(PREFIX);
        b64url_encode_nopad_into(&raw, &mut bad_crc);
        assert_eq!(decode_share_code(&bad_crc, |_| true), Err(ShareCodeError::ChecksumMismatch));

        // CRC computed without `b"VW1:"` domain prefix is rejected.
        let deflate_only = &raw[..raw.len() - 4];
        let undomained_crc = crc32_ieee_parts(&[deflate_only]);
        let mut undomained = deflate_only.to_vec();
        undomained.extend_from_slice(&undomained_crc.to_le_bytes());
        let mut bad_domain = String::from(PREFIX);
        b64url_encode_nopad_into(&undomained, &mut bad_domain);
        assert_eq!(decode_share_code(&bad_domain, |_| true), Err(ShareCodeError::ChecksumMismatch));
    }

    #[test]
    fn truncation_and_short_payloads_are_rejected() {
        let enc = encode_share_code(&rich_character(), |_| false);
        // Every non-empty prefix shorter than the full code must fail cleanly.
        for cut in 0..enc.code.len() {
            assert!(
                decode_share_code(&enc.code[..cut], |_| true).is_err(),
                "truncated share code at {cut} must not decode"
            );
        }
        // Decoded payload of 0..MIN_PAYLOAD_BYTES bytes fails with TooShort.
        for n in 1..MIN_PAYLOAD_BYTES {
            let bytes = vec![0u8; n];
            let mut code = String::from(PREFIX);
            b64url_encode_nopad_into(&bytes, &mut code);
            assert_eq!(decode_share_code(&code, |_| true), Err(ShareCodeError::TooShort));
        }
    }

    #[test]
    fn decompression_bomb_is_rejected_at_64kib_ceiling() {
        // 128 KiB of zeros/ASCII compresses to a few hundred bytes, well under MAX_CODE_CHARS,
        // and carries a valid CRC-32 — must still be stopped by the 64 KiB inflate ceiling.
        let bomb_plain = vec![b'A'; MAX_DECOMPRESSED_BYTES + 1024];
        let bomb_code = pack_deflate_payload(&bomb_plain);
        assert!(bomb_code.len() < 1024, "bomb should be tiny on wire: {} chars", bomb_code.len());
        assert_eq!(
            decode_share_code(&bomb_code, |_| true),
            Err(ShareCodeError::DecompressedTooLarge)
        );
    }

    #[test]
    fn hidden_line_in_crafted_code_is_rejected() {
        let mut c = rich_character();
        c.addon = vec!["secret line".into()];
        let with_hidden = impex::export_hiding(&c, |_| None, |_| false);
        assert!(with_hidden.contains("\nhidden "));
        let crafted = pack_deflate_payload(with_hidden.as_bytes());
        assert_eq!(
            decode_share_code(&crafted, |_| true),
            Err(ShareCodeError::HiddenDataForbidden)
        );

        // Leading whitespace / tab variants are also rejected.
        let spaced = "villain-wear character 2\nwho lucia\n---\n  hidden dmVyc2lvbiA=\n";
        assert_eq!(
            decode_share_code(&pack_deflate_payload(spaced.as_bytes()), |_| true),
            Err(ShareCodeError::HiddenDataForbidden)
        );
        let tabbed = "villain-wear character 2\nwho lucia\n---\nhidden\tdmVyc2lvbiA=\n";
        assert_eq!(
            decode_share_code(&pack_deflate_payload(tabbed.as_bytes()), |_| true),
            Err(ShareCodeError::HiddenDataForbidden)
        );

        // A character whose display name happens to start with "hidden" is still allowed (`name hidden ...`).
        let mut innocent = rich_character();
        innocent.name = "hidden beach".into();
        let ok = encode_share_code(&innocent, |_| false);
        assert_eq!(decode_share_code(&ok.code, |_| true).unwrap().character.name, "hidden beach");
    }

    #[test]
    fn oversized_and_malformed_inputs_are_rejected_before_decode() {
        let oversized_ascii = format!("{PREFIX}{}", "A".repeat(MAX_CODE_CHARS - PREFIX.len() + 1));
        assert_eq!(oversized_ascii.len(), MAX_CODE_CHARS + 1);
        assert_eq!(decode_share_code(&oversized_ascii, |_| true), Err(ShareCodeError::TooLong));

        let oversized_utf8 = format!("{PREFIX}{}", "é".repeat(MAX_CODE_CHARS));
        assert_eq!(decode_share_code(&oversized_utf8, |_| true), Err(ShareCodeError::TooLong));

        assert_eq!(decode_share_code("", |_| true), Err(ShareCodeError::MissingPrefix));
        assert_eq!(decode_share_code("VW2:AAAA", |_| true), Err(ShareCodeError::MissingPrefix));
        assert_eq!(decode_share_code("vw1:AAAA", |_| true), Err(ShareCodeError::MissingPrefix));
        assert_eq!(decode_share_code("VW1:", |_| true), Err(ShareCodeError::InvalidBase64));
        assert_eq!(decode_share_code("VW1:AAAA+BBB", |_| true), Err(ShareCodeError::InvalidBase64));
        assert_eq!(decode_share_code("VW1:AAAA/BBB", |_| true), Err(ShareCodeError::InvalidBase64));
        assert_eq!(decode_share_code("VW1:AAAA====", |_| true), Err(ShareCodeError::InvalidBase64));
        assert_eq!(decode_share_code("VW1:AAAA BBB", |_| true), Err(ShareCodeError::InvalidBase64));
        assert_eq!(decode_share_code("VW1:AAAAéBBB", |_| true), Err(ShareCodeError::InvalidBase64));

        // Corrupt deflate bytes with a valid CRC fail with DecompressFailed.
        let bad_deflate = pack_raw_deflate(&[0xff, 0xff, 0xff, 0xff]);
        assert_eq!(decode_share_code(&bad_deflate, |_| true), Err(ShareCodeError::DecompressFailed));

        // Valid deflate containing invalid UTF-8 fails with InvalidUtf8.
        let bad_utf8 = pack_deflate_payload(&[0xff, 0xfe, 0xfd, 0x80]);
        assert_eq!(decode_share_code(&bad_utf8, |_| true), Err(ShareCodeError::InvalidUtf8));
    }

    #[test]
    fn adults_only_and_piece_cap_rules_apply() {
        let child_item = crate::minor_facts::CHILD_ITEMS[0];
        let with_child_item = format!("villain-wear character 2\nwho lucia\n---\npiece {child_item:08x} 44e21c90\n");
        let err = decode_share_code(&pack_deflate_payload(with_child_item.as_bytes()), |_| true).unwrap_err();
        assert!(matches!(err, ShareCodeError::Import(ref m) if m.contains("adults only")), "{err:?}");

        let with_child_model = "villain-wear character 2\nwho person\n---\nmodel cs_tomas_kid\n";
        let err = decode_share_code(&pack_deflate_payload(with_child_model.as_bytes()), |_| true).unwrap_err();
        assert!(matches!(err, ShareCodeError::Import(ref m) if m.contains("adults only")), "{err:?}");

        let with_child_cousin = "villain-wear character 2\nwho person\n---\nmodel cs_cousin_00\n";
        let err = decode_share_code(&pack_deflate_payload(with_child_cousin.as_bytes()), |_| true).unwrap_err();
        assert!(matches!(err, ShareCodeError::Import(ref m) if m.contains("adults only")), "{err:?}");

        // Exceeding MAX_PIECES is refused by impex::import.
        let mut too_many = String::from("villain-wear character 2\nwho lucia\n---\n");
        for i in 1..=(MAX_PIECES as u32 + 1) {
            too_many.push_str(&format!("piece {i:08x} 44e21c90\n"));
        }
        let err = decode_share_code(&pack_deflate_payload(too_many.as_bytes()), |_| true).unwrap_err();
        assert!(matches!(err, ShareCodeError::Import(ref m) if m.contains("more pieces")), "{err:?}");
    }
}
