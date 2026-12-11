//! Page bytes as text: decompressed when they are compressed (gzip, zstd, brotli, zlib), capped
//! at the largest file size against decompression bombs, then decoded: UTF-8, else the encoding
//! of the byte-order mark, the one the page declares, or the one its bytes suggest.

use std::io::Read;
use std::sync::LazyLock;

use brotli_decompressor::{BrotliDecompressStream, BrotliResult, BrotliState, StandardAlloc};
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{Encoding, GB18030, GBK, UTF_8};
use flate2::bufread::GzDecoder;
use flate2::{Decompress, FlushDecompress, Status};

use crate::config::Config;
use crate::pattern::Pattern;

/// The most members a concatenated gzip or zstd stream may hold (bgzip output needs about 320
/// for 20 MB).
pub const MAX_MEMBERS: usize = 1000;

const GZIP_MAGIC: &[u8] = b"\x1f\x8b\x08";
const ZSTD_MAGIC: &[u8] = b"\x28\xb5\x2f\xfd";

/// How far into the page a declared charset is looked for.
const DECLARATION_ZONE: usize = 8192;

/// A charset declared in a meta element or an XML declaration.
static DECLARED_CHARSET: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::compiled_i(
        r#"<meta[^>]*?charset\s*=\s*["']?\s*([A-Za-z0-9_.:\-]+)|<\?xml[^>]*?encoding\s*=\s*["']([A-Za-z0-9_.:\-]+)"#,
    )
});

/// The default largest file size, from the settings file.
fn default_max_size() -> usize {
    Config::default().get_int("MAX_FILE_SIZE").map_or(20_000_000, |size| size.max(0) as usize)
}

/// The bytes decompressed when they are a compressed stream within `max_size` (the settings'
/// MAX_FILE_SIZE by default), else as they are. gzip and zstd are known by their magic number:
/// a stream of theirs that fails to decompress (corrupt, oversized, truncated) stays compressed.
/// Without one, brotli then zlib are tried.
pub fn handle_compressed_file(content: &[u8], max_size: Option<usize>) -> Vec<u8> {
    let max_size = max_size.unwrap_or_else(default_max_size);
    let decompressed = if content.starts_with(GZIP_MAGIC) {
        members(content, max_size, gzip_member)
    } else if content.starts_with(ZSTD_MAGIC) {
        members(content, max_size, zstd_frame)
    } else {
        unbrotli(content, max_size).or_else(|| inflate(content, max_size))
    };
    decompressed.unwrap_or_else(|| content.to_vec())
}

/// A response body decoded by its Content-Encoding (codings applied last first: gzip, deflate,
/// br, zstd; identity and unknown codings left as they are); None past `max_size` or for a body
/// that does not decode.
pub fn decode_content(content_encoding: Option<&str>, body: Vec<u8>, max_size: usize) -> Option<Vec<u8>> {
    let mut data = body;
    let codings: Vec<String> = content_encoding
        .unwrap_or("")
        .split(',')
        .map(|coding| coding.trim().to_ascii_lowercase())
        .filter(|coding| !coding.is_empty())
        .collect();
    for coding in codings.iter().rev() {
        data = match coding.as_str() {
            "gzip" | "x-gzip" => members(&data, max_size, gzip_member)?,
            // a zlib stream as the standard says, else raw deflate as some servers send
            "deflate" => inflate(&data, max_size).or_else(|| inflate_stream(&data, max_size, false))?,
            "br" => unbrotli(&data, max_size)?,
            "zstd" => members(&data, max_size, zstd_frame)?,
            _ => data,
        };
    }
    (data.len() <= max_size).then_some(data)
}

/// A concatenated multi-member stream decompressed, NUL padding between members skipped; None
/// past `max_size`, past `MAX_MEMBERS`, or for a member that does not decompress whole.
/// A member decompressed from the start of a stream: its content and the bytes it took.
type Member = fn(&[u8], usize) -> Option<(Vec<u8>, usize)>;

fn members(content: &[u8], max_size: usize, member: Member) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = content;
    for _ in 0..MAX_MEMBERS {
        let (decompressed, consumed) = member(rest, max_size - out.len())?;
        out.extend_from_slice(&decompressed);
        rest = &rest[consumed..];
        let padding = rest.iter().take_while(|byte| **byte == 0).count();
        rest = &rest[padding..];
        if rest.is_empty() {
            return Some(out);
        }
    }
    None
}

/// Read a whole stream, None past `limit` bytes or when it fails.
fn read_capped(reader: impl Read, limit: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() <= limit).then_some(out)
}

/// One gzip member: its content and the bytes it took.
fn gzip_member(content: &[u8], limit: usize) -> Option<(Vec<u8>, usize)> {
    let mut decoder = GzDecoder::new(content);
    let out = read_capped(&mut decoder, limit)?;
    let rest = decoder.into_inner();
    Some((out, content.len() - rest.len()))
}

/// One zstd frame: its content and the bytes it took.
fn zstd_frame(content: &[u8], limit: usize) -> Option<(Vec<u8>, usize)> {
    // the reserved bit of the frame header descriptor must be 0 (RFC 8878, 3.1.1.1.1.5)
    if content.starts_with(ZSTD_MAGIC) && content.get(4).is_some_and(|descriptor| descriptor & 0x08 != 0) {
        return None;
    }
    let mut rest = content;
    let decoder = ruzstd::decoding::StreamingDecoder::new(&mut rest).ok()?;
    let out = read_capped(decoder, limit)?;
    Some((out, content.len() - rest.len()))
}

/// A single zlib stream, the bytes after its end ignored.
fn inflate(content: &[u8], max_size: usize) -> Option<Vec<u8>> {
    inflate_stream(content, max_size, true)
}

/// A single zlib stream (with `zlib`) or raw deflate stream, the bytes after its end ignored.
fn inflate_stream(content: &[u8], max_size: usize, zlib: bool) -> Option<Vec<u8>> {
    let mut decompress = Decompress::new(zlib);
    let mut out = Vec::new();
    loop {
        out.reserve(1 << 16);
        let (consumed, produced) = (decompress.total_in() as usize, decompress.total_out());
        let status = decompress.decompress_vec(&content[consumed..], &mut out, FlushDecompress::None).ok()?;
        if out.len() > max_size {
            return None;
        }
        if status == Status::StreamEnd {
            return Some(out);
        }
        // with room for output, no progress means the input ended before the stream did
        if decompress.total_in() as usize == consumed && decompress.total_out() == produced {
            return None;
        }
    }
}

/// A brotli stream, None when the bytes are not one, it is truncated or past `max_size`.
fn unbrotli(content: &[u8], max_size: usize) -> Option<Vec<u8>> {
    let mut state = BrotliState::new(StandardAlloc::default(), StandardAlloc::default(), StandardAlloc::default());
    let mut out = Vec::new();
    let mut buffer = vec![0u8; 1 << 16];
    let (mut available_in, mut input_offset) = (content.len(), 0);
    let mut total_out = 0;
    loop {
        let (mut available_out, mut output_offset) = (buffer.len(), 0);
        let result = BrotliDecompressStream(
            &mut available_in,
            &mut input_offset,
            content,
            &mut available_out,
            &mut output_offset,
            &mut buffer,
            &mut total_out,
            &mut state,
        );
        out.extend_from_slice(&buffer[..output_offset]);
        if out.len() > max_size {
            return None;
        }
        match result {
            BrotliResult::ResultSuccess => return Some(out),
            BrotliResult::NeedsMoreOutput => continue,
            BrotliResult::NeedsMoreInput | BrotliResult::ResultFailure => return None,
        }
    }
}

/// The encodings the bytes may be in, most likely first: UTF-8 when they are valid UTF-8, else
/// the encoding of their byte-order mark, the one the page declares and the one their byte
/// patterns suggest. A page declaring UTF-8 is taken as UTF-8 with a few invalid bytes.
pub fn detect_encoding(bytes: &[u8]) -> Vec<&'static Encoding> {
    if std::str::from_utf8(bytes).is_ok() {
        return vec![UTF_8];
    }
    let mut guesses = named_encodings(bytes);
    if guesses.first() != Some(&UTF_8) {
        add_guess(&mut guesses, detected_encoding(bytes));
    }
    guesses
}

/// A guess added once; the GBK decoder is the GB18030 one.
fn add_guess(guesses: &mut Vec<&'static Encoding>, encoding: &'static Encoding) {
    let encoding = if encoding == GBK { GB18030 } else { encoding };
    if !guesses.contains(&encoding) {
        guesses.push(encoding);
    }
}

/// The encodings a page names: its byte order mark's, then the charset it declares (an ASCII-compatible one).
fn named_encodings(bytes: &[u8]) -> Vec<&'static Encoding> {
    let mut guesses: Vec<&'static Encoding> = Vec::new();
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        add_guess(&mut guesses, encoding);
    }
    let zone = String::from_utf8_lossy(&bytes[..bytes.len().min(DECLARATION_ZONE)]);
    if let Some(groups) = DECLARED_CHARSET.captures(&zone)
        && let Some((start, end)) = groups[1].or(groups[2])
        && let Some(encoding) = Encoding::for_label(zone[start..end].trim().as_bytes())
        // a page in UTF-16 cannot declare it in ASCII
        && encoding.is_ascii_compatible()
    {
        add_guess(&mut guesses, encoding);
    }
    guesses
}

/// The encoding the bytes' statistics point to (UTF-8 aside).
fn detected_encoding(bytes: &[u8]) -> &'static Encoding {
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    detector.guess(None, Utf8Detection::Deny)
}

/// The name of an encoding as the detection reports it: lowercase.
pub fn encoding_name(encoding: &'static Encoding) -> String {
    encoding.name().to_lowercase()
}

/// The bytes as text: decompressed if need be (see `handle_compressed_file`), decoded as UTF-8
/// or the first encoding detected that decodes them without error; else, and for a page
/// declaring UTF-8, as UTF-8 with each invalid sequence replaced by U+FFFD.
pub fn decode_file(bytes: &[u8], max_size: Option<usize>) -> String {
    let content = handle_compressed_file(bytes, max_size);
    let content = match String::from_utf8(content) {
        Ok(text) => return text,
        Err(error) => error.into_bytes(),
    };
    // The guesses of `detect_encoding`, in its order; the statistics only read when what the page names does
    // not decode it (it is the last guess).
    let decode = |encoding: &'static Encoding| match Encoding::for_bom(&content) {
        Some((bom_encoding, length)) if bom_encoding == encoding => {
            encoding.decode_without_bom_handling_and_without_replacement(&content[length..])
        }
        _ => encoding.decode_without_bom_handling_and_without_replacement(&content),
    };
    let named = named_encodings(&content);
    for &encoding in &named {
        if encoding == UTF_8 {
            return String::from_utf8_lossy(&content).into_owned();
        }
        if let Some(text) = decode(encoding) {
            return text.into_owned();
        }
    }
    let mut detected = named.clone();
    add_guess(&mut detected, detected_encoding(&content));
    if let Some(&encoding) = detected.get(named.len())
        && encoding != UTF_8
        && let Some(text) = decode(encoding)
    {
        return text.into_owned();
    }
    String::from_utf8_lossy(&content).into_owned()
}

#[cfg(test)]
mod tests;
