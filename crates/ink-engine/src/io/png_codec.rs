//! Pure-Rust fast lossless RGBA8 PNG encoder & base64 data-URL utilities
//! for 64×64 layer/mask thumbnails, `.ink` previews, and timelapse keyframes.

use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::Write;

const PNG_SIG: &[u8; 8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) -> Result<(), String> {
    let len = u32::try_from(data.len()).map_err(|_| "PNG chunk exceeds 4 GB".to_string())?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(chunk_type);
    hasher.update(data);
    out.extend_from_slice(&hasher.finalize().to_be_bytes());
    Ok(())
}

/// Encodes an RGBA8 image buffer into a valid lossless PNG using Sub row filtering + fast zlib.
pub fn encode_rgba8_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(format!("Invalid PNG dimensions: {width}x{height}"));
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| "PNG row stride overflow".to_string())?;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| "PNG buffer size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "PNG RGBA buffer mismatch: expected {expected}, got {}",
            rgba.len()
        ));
    }

    let mut encoder = ZlibEncoder::new(Vec::with_capacity(expected / 4 + 128), Compression::fast());
    let mut filtered_row = vec![0u8; 1 + row_bytes];
    filtered_row[0] = 1; // PNG Sub filter (bpp = 4)
    for y in 0..(height as usize) {
        let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
        for i in 0..row_bytes {
            let left = if i >= 4 { row[i - 4] } else { 0 };
            filtered_row[1 + i] = row[i].wrapping_sub(left);
        }
        encoder
            .write_all(&filtered_row)
            .map_err(|e| format!("PNG zlib write error: {e}"))?;
    }
    let idat = encoder
        .finish()
        .map_err(|e| format!("PNG zlib finish error: {e}"))?;

    let mut out = Vec::with_capacity(64 + idat.len());
    out.extend_from_slice(PNG_SIG);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit depth
    ihdr[9] = 6; // RGBA
    ihdr[10] = 0; // deflate
    ihdr[11] = 0; // adaptive filtering
    ihdr[12] = 0; // non-interlaced
    write_png_chunk(&mut out, b"IHDR", &ihdr)?;
    write_png_chunk(&mut out, b"IDAT", &idat)?;
    write_png_chunk(&mut out, b"IEND", &[])?;
    Ok(out)
}

/// Standard RFC-4648 Base64 encoder for inline `data:image/png;base64,...` thumbnails.
pub fn to_base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn png_bytes_to_data_url(png: &[u8]) -> String {
    if png.is_empty() {
        return String::new();
    }
    format!("data:image/png;base64,{}", to_base64(png))
}
