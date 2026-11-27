//! A minimal PNG encoder for images that only consist of an alpha channel.

// the biggest block of uncompressed data in a deflate stream
const MAX_BLOCK_SIZE: usize = 0xffff;

/// Returns a black image with the given opacity for each pixel as data URL.
///
/// The pixels are given in rows from top to bottom. The image is encoded here instead of letting
/// a canvas do it, as browsers that protect against fingerprinting don't allow reading back from
/// a canvas without asking the user, and return garbage otherwise.
pub(crate) fn alpha_image_data_url(width: usize, height: usize, alpha: &[u8]) -> String {
    // `btoa` takes a string with one character per byte
    let png: String = alpha_image_png(width, height, alpha)
        .into_iter()
        .map(char::from)
        .collect();
    // it only fails for characters that are not a byte
    let png = gloo_utils::window().btoa(&png).unwrap_or_default();
    format!("data:image/png;base64,{png}")
}

/// Encodes the image as PNG with a palette and without compression.
fn alpha_image_png(width: usize, height: usize, alpha: &[u8]) -> Vec<u8> {
    debug_assert!(width > 0 && alpha.len() == width * height);

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();

    // 8 bits per pixel that are an index into the palette
    let mut header = Vec::new();
    header.extend((width as u32).to_be_bytes());
    header.extend((height as u32).to_be_bytes());
    header.extend([8, 3, 0, 0, 0]);
    add_chunk(&mut png, b"IHDR", &header);

    // all colors of the palette are black, they only differ in their opacity
    add_chunk(&mut png, b"PLTE", &[0; 256 * 3]);
    let opacities: Vec<u8> = (0..=255).collect();
    add_chunk(&mut png, b"tRNS", &opacities);

    // each row starts with its filter type, which is none
    let mut rows = Vec::with_capacity((width + 1) * height);
    for row in alpha.chunks(width) {
        rows.push(0);
        rows.extend(row);
    }

    // a zlib stream with blocks that are stored and not compressed
    let mut data = vec![0x78, 0x01];
    let mut blocks = rows.chunks(MAX_BLOCK_SIZE).peekable();
    while let Some(block) = blocks.next() {
        data.push(blocks.peek().is_none() as u8);
        data.extend((block.len() as u16).to_le_bytes());
        data.extend((!(block.len() as u16)).to_le_bytes());
        data.extend(block);
    }
    data.extend(adler32(&rows).to_be_bytes());
    add_chunk(&mut png, b"IDAT", &data);

    add_chunk(&mut png, b"IEND", &[]);
    png
}

fn add_chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend(kind);
    png.extend(data);
    let checksum = crc32(&png[start..]);
    png.extend(checksum.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod test {
    use super::{adler32, alpha_image_png, crc32};

    #[test]
    fn test_checksums() {
        // the checksum of the chunk that ends every PNG
        assert_eq!(crc32(b"IEND"), 0xae42_6082);
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
    }

    #[test]
    fn test_alpha_image() {
        // two rows of three pixels
        let png = alpha_image_png(3, 2, &[0, 128, 255, 255, 128, 0]);
        // signature, header, palette, opacities, data and end, each chunk with 12 bytes around it
        let size: usize = 8 + (12 + 13) + (12 + 768) + (12 + 256) + (12 + 2 + 5 + 8 + 4) + 12;
        assert_eq!(png.len(), size);
        // the signature and the start of the header with the width and the height
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x03\0\0\0\x02"));
    }
}
