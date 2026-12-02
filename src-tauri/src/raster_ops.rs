//! Lightweight flate2 compression helpers for IPC payloads (WAL vector metadata, etc.).
//!
//! All raster filters, flood/smart fill, GPU liquify, and LZ4 tile compression now execute
//! directly in-process inside `crates/ink-engine` with zero WebView2 pixel-IPC round-trips.

use flate2::read::{DeflateDecoder, ZlibDecoder};
use flate2::write::{DeflateEncoder, ZlibEncoder};
use flate2::Compression;
use std::io::{Read, Write};

pub const MAX_RASTER_BYTES: usize = 256 * 1024 * 1024;

pub fn flate_compress(op: &str, data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    let comp = Compression::new(level.min(9));
    match op {
        "deflate" => {
            let mut enc = DeflateEncoder::new(Vec::new(), comp);
            enc.write_all(data).map_err(|e| e.to_string())?;
            enc.finish().map_err(|e| e.to_string())
        }
        "zlib" => {
            let mut enc = ZlibEncoder::new(Vec::new(), comp);
            enc.write_all(data).map_err(|e| e.to_string())?;
            enc.finish().map_err(|e| e.to_string())
        }
        _ => Err(format!("Unknown compression op: {}", op)),
    }
}

pub fn flate_decompress(
    op: &str,
    data: &[u8],
    max_output_bytes: usize,
) -> Result<Vec<u8>, String> {
    let cap = max_output_bytes.min(MAX_RASTER_BYTES);
    let mut out = Vec::new();
    match op {
        "inflate" => {
            let mut dec = DeflateDecoder::new(data);
            let mut limited = (&mut dec).take((cap as u64) + 1);
            limited.read_to_end(&mut out).map_err(|e| e.to_string())?;
        }
        "unzlib" => {
            let mut dec = ZlibDecoder::new(data);
            let mut limited = (&mut dec).take((cap as u64) + 1);
            limited.read_to_end(&mut out).map_err(|e| e.to_string())?;
        }
        _ => return Err(format!("Unknown decompression op: {}", op)),
    }
    if out.len() > cap {
        return Err(format!(
            "Decompressed payload exceeds safety ceiling ({} bytes)",
            cap
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_flate_roundtrip_deflate_and_zlib() {
        let payload = b"InkStudio Phase 6 native engine flate roundtrip payload!".repeat(64);
        let d = flate_compress("deflate", &payload, 1).unwrap();
        assert_eq!(flate_decompress("inflate", &d, MAX_RASTER_BYTES).unwrap(), payload);

        let z = flate_compress("zlib", &payload, 3).unwrap();
        assert_eq!(flate_decompress("unzlib", &z, MAX_RASTER_BYTES).unwrap(), payload);
    }
}
