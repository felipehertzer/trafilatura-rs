use std::io::Write;

use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};

use super::*;

const PAGE: &[u8] = b"<html><body><p>Some text of the page.</p></body></html>";

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn compressed_pages_are_decompressed() {
    assert_eq!(handle_compressed_file(&gzip(PAGE), None), PAGE);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(PAGE).unwrap();
    assert_eq!(handle_compressed_file(&encoder.finish().unwrap(), None), PAGE);
    assert_eq!(handle_compressed_file(PAGE, None), PAGE);
}

#[test]
fn gzip_members_are_joined_over_their_padding() {
    let mut joined = gzip(b"<html>part1 ");
    joined.extend_from_slice(&[0, 0, 0]);
    joined.extend(gzip(b"part2</html>"));
    assert_eq!(handle_compressed_file(&joined, None), b"<html>part1 part2</html>");
}

#[test]
fn a_bad_or_oversized_stream_stays_as_it_is() {
    let compressed = gzip(&PAGE.repeat(50));
    let truncated = &compressed[..compressed.len() - 12];
    assert_eq!(handle_compressed_file(truncated, None), truncated);
    assert_eq!(handle_compressed_file(&compressed, Some(100)), compressed);
    assert_eq!(handle_compressed_file(&compressed, Some(PAGE.len() * 50)), PAGE.repeat(50));
}

#[test]
fn the_encoding_is_detected() {
    let text = "高山云雾出好茶";
    assert_eq!(decode_file(text.as_bytes(), None), text);
    let (gb18030, _, _) = GB18030.encode(text);
    assert_eq!(decode_file(&gb18030, None), text);
    assert_eq!(decode_file(&gb18030.repeat(1000), None), text.repeat(1000));
    let latin = b"<html><head><meta charset=\"iso-8859-1\"></head><body>F\xfcr die Stra\xdfe</body></html>";
    assert!(decode_file(latin, None).contains("Für die Straße"));
}

#[test]
fn a_page_declaring_utf8_stays_utf8() {
    let bytes = "<html><head><meta charset=\"UTF-8\"></head><body>So schön \u{2013} ".as_bytes();
    let page = [bytes, b"\xff</body></html>"].concat();
    assert!(decode_file(&page, None).contains("So schön \u{2013} \u{fffd}</body>"));
}

#[test]
fn undecodable_bytes_are_replaced() {
    let bytes = b"<html><body>\xff\xfe\xfd</body></html>";
    assert!(decode_file(bytes, None).starts_with("<html>"));
}

#[test]
fn a_text_that_reads_as_a_short_brotli_stream_stays_as_it_is() {
    // the first byte alone is a whole empty brotli stream
    for text in ["?><!DOCTYPE html><html><body>Text</body></html>", "5 things to know", "= a =", ";;", "9"] {
        let whole_stream = text.len() == 1;
        assert_eq!(decode_file(text.as_bytes(), None), if whole_stream { "" } else { text }, "{text}");
    }
    // in a body declared as brotli, what follows the stream is ignored
    assert_eq!(decode_content(Some("br"), b"?rest".to_vec(), 100), Some(Vec::new()));
}
