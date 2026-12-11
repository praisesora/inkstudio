//! Windows Imaging Component (WIC) universal image decoder & JPEG encoder,
//! paired with pure-Rust lossless PNG & WebP (`VP8L`) codecs from `ink-engine`.
//!
//! Eliminates all `HTMLCanvasElement` allocations in WebView2 during PNG/JPEG/WebP/BMP/GIF
//! open, import, and export.

/// Encodes straight RGBA8 pixels into PNG, JPEG, or WebP bytes entirely in Rust / Windows WIC.
pub fn encode_image_rgba8(
    width: u32,
    height: u32,
    rgba: &[u8],
    format: &str,
    quality: f32,
) -> Result<Vec<u8>, String> {
    let fmt = format.trim().trim_start_matches('.').to_ascii_lowercase();
    match fmt.as_str() {
        "png" => ink_engine::io::encode_rgba8_to_png(width, height, rgba),
        "webp" => ink_engine::io::encode_rgba8_to_webp(width, height, rgba),
        "jpg" | "jpeg" => encode_jpeg_rgba8(width, height, rgba, quality),
        other => Err(format!("Unsupported export image format: {other}")),
    }
}

/// Decodes PNG, JPEG, WebP, BMP, GIF, ICO, or TIFF bytes into straight RGBA8 `(width, height, rgba)`.
pub fn decode_image_rgba8(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    // Fast pure-Rust PNG path first (handles 8/16-bit Gray/RGB/Palette/GA/RGBA cleanly)
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        if let Ok(decoded) = ink_engine::io::decode_png_rgba8(bytes) {
            return Ok(decoded);
        }
    }
    decode_image_wic(bytes)
}

#[cfg(target_os = "windows")]
struct ComGuard(bool);

#[cfg(target_os = "windows")]
impl ComGuard {
    fn enter_mta() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        // Both S_OK and S_FALSE (`is_ok()`) increment the per-thread COM init count and require
        // a paired `CoUninitialize()`. `RPC_E_CHANGED_MODE` (`is_err()`) means the thread is
        // already initialized in STA — do NOT call `CoUninitialize()` in that case.
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        Self(initialized)
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn encode_jpeg_rgba8(width: u32, height: u32, rgba: &[u8], quality: f32) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
        IWICImagingFactory, WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, PROPBAG2};
    use windows::Win32::System::Com::{
        CoCreateInstance, CLSCTX_INPROC_SERVER, STREAM_SEEK_END, STREAM_SEEK_SET,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows_core::PWSTR;

    let max_dim = ink_engine::MAX_CANVAS_DIM;
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return Err(format!("Invalid JPEG dimensions: {width}x{height}"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| "JPEG buffer size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "JPEG RGBA buffer mismatch: expected {expected}, got {}",
            rgba.len()
        ));
    }

    // Flatten alpha onto white and pack into 24-bit BGR with 4-byte aligned stride
    let w_usize = width as usize;
    let h_usize = height as usize;
    let stride = (w_usize * 3 + 3) & !3;
    let mut bgr = vec![0u8; stride * h_usize];
    let convert_row = |(y, dst_full_row): (usize, &mut [u8])| {
        let src_row = &rgba[y * w_usize * 4..(y + 1) * w_usize * 4];
        let dst_row = &mut dst_full_row[..w_usize * 3];
        for (src_px, dst_px) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(3)) {
            let a = src_px[3] as u32;
            if a == 255 {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
            } else if a == 0 {
                dst_px[0] = 255;
                dst_px[1] = 255;
                dst_px[2] = 255;
            } else {
                let inv_a = 255 - a;
                dst_px[0] = ((src_px[2] as u32 * a + 255 * inv_a + 127) / 255) as u8;
                dst_px[1] = ((src_px[1] as u32 * a + 255 * inv_a + 127) / 255) as u8;
                dst_px[2] = ((src_px[0] as u32 * a + 255 * inv_a + 127) / 255) as u8;
            }
        }
    };
    if w_usize * h_usize >= 65_536 {
        use rayon::prelude::*;
        crate::system_perf::run_on_worker_pool(|| {
            bgr.par_chunks_mut(stride).enumerate().for_each(convert_row);
        });
    } else {
        bgr.chunks_mut(stride).enumerate().for_each(convert_row);
    }

    let _com_guard = ComGuard::enter_mta();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory init failed: {e}"))?;

        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)
            .map_err(|e| format!("WIC CreateStreamOnHGlobal failed: {e}"))?;

        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .map_err(|e| format!("WIC CreateEncoder(JPEG) failed: {e}"))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("WIC encoder Initialize failed: {e}"))?;

        let mut frame_opt = None;
        let mut props_opt = None;
        encoder
            .CreateNewFrame(&mut frame_opt, &mut props_opt)
            .map_err(|e| format!("WIC CreateNewFrame failed: {e}"))?;
        let frame = frame_opt.ok_or_else(|| "WIC CreateNewFrame returned null".to_string())?;

        if let Some(ref props) = props_opt {
            let mut name_utf16: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let pb = PROPBAG2 {
                pstrName: PWSTR(name_utf16.as_mut_ptr()),
                ..Default::default()
            };
            let q = quality.clamp(0.1, 1.0);
            let var = VARIANT::from(q);
            let _ = props.Write(1, &pb, &var);
        }

        frame
            .Initialize(props_opt.as_ref())
            .map_err(|e| format!("WIC frame Initialize failed: {e}"))?;
        frame
            .SetSize(width, height)
            .map_err(|e| format!("WIC frame SetSize failed: {e}"))?;
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        frame
            .SetPixelFormat(&mut fmt)
            .map_err(|e| format!("WIC frame SetPixelFormat failed: {e}"))?;
        frame
            .WritePixels(height, stride as u32, &bgr)
            .map_err(|e| format!("WIC frame WritePixels failed: {e}"))?;
        frame
            .Commit()
            .map_err(|e| format!("WIC frame Commit failed: {e}"))?;
        encoder
            .Commit()
            .map_err(|e| format!("WIC encoder Commit failed: {e}"))?;

        let mut end_pos = 0u64;
        stream
            .Seek(0, STREAM_SEEK_END, Some(&mut end_pos))
            .map_err(|e| format!("WIC stream Seek(END) failed: {e}"))?;
        stream
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|e| format!("WIC stream Seek(SET) failed: {e}"))?;

        let total_len = usize::try_from(end_pos).map_err(|_| "JPEG output too large".to_string())?;
        let mut out = vec![0u8; total_len];
        let mut offset = 0usize;
        while offset < total_len {
            let mut read_now = 0u32;
            let to_read = (total_len - offset).min(u32::MAX as usize) as u32;
            let hr = stream.Read(
                out[offset..].as_mut_ptr() as *mut _,
                to_read,
                Some(&mut read_now),
            );
            if hr.is_err() || read_now == 0 {
                break;
            }
            offset += read_now as usize;
        }
        out.truncate(offset);
        Ok(out)
    }
}

/// Pure-Rust JPEG encoder (`image`) for platforms without WIC. Same contract as the Windows
/// encoder: alpha is flattened onto white, quality is clamped to `0.1..=1.0`.
#[cfg(not(target_os = "windows"))]
fn encode_jpeg_rgba8(width: u32, height: u32, rgba: &[u8], quality: f32) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;

    let max_dim = ink_engine::MAX_CANVAS_DIM;
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return Err(format!("Invalid JPEG dimensions: {width}x{height}"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| "JPEG buffer size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "JPEG RGBA buffer mismatch: expected {expected}, got {}",
            rgba.len()
        ));
    }

    let w_usize = width as usize;
    let rgb_len = w_usize
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(3))
        .ok_or_else(|| "JPEG RGB buffer size overflow".to_string())?;
    let mut rgb = vec![0u8; rgb_len];
    let convert_row = |(y, dst_row): (usize, &mut [u8])| {
        let src_row = &rgba[y * w_usize * 4..(y + 1) * w_usize * 4];
        for (src_px, dst_px) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(3)) {
            let a = src_px[3] as u32;
            if a == 255 {
                dst_px.copy_from_slice(&src_px[..3]);
            } else if a == 0 {
                dst_px.fill(255);
            } else {
                let inv_a = 255 - a;
                for c in 0..3 {
                    dst_px[c] = ((src_px[c] as u32 * a + 255 * inv_a + 127) / 255) as u8;
                }
            }
        }
    };
    if w_usize * height as usize >= 65_536 {
        use rayon::prelude::*;
        crate::system_perf::run_on_worker_pool(|| {
            rgb.par_chunks_mut(w_usize * 3).enumerate().for_each(convert_row);
        });
    } else {
        rgb.chunks_mut(w_usize * 3).enumerate().for_each(convert_row);
    }

    let safe_quality = if quality.is_finite() {
        quality.clamp(0.1, 1.0)
    } else {
        0.92
    };
    let q = ((safe_quality * 100.0).round() as u8).clamp(1, 100);
    let mut out = Vec::with_capacity((rgb_len / 6).max(4096));
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q)
        .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok(out)
}

#[cfg(target_os = "windows")]
fn decode_image_wic(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

    if bytes.is_empty() {
        return Err("Empty image payload".to_string());
    }

    let _com_guard = ComGuard::enter_mta();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory init failed: {e}"))?;

        let stream = factory
            .CreateStream()
            .map_err(|e| format!("WIC CreateStream failed: {e}"))?;
        stream
            .InitializeFromMemory(bytes)
            .map_err(|e| format!("WIC InitializeFromMemory failed: {e}"))?;

        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|e| format!("WIC CreateDecoderFromStream failed: {e}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("WIC GetFrame(0) failed: {e}"))?;

        let mut width = 0u32;
        let mut height = 0u32;
        frame
            .GetSize(&mut width, &mut height)
            .map_err(|e| format!("WIC GetSize failed: {e}"))?;
        let max_dim = ink_engine::MAX_CANVAS_DIM;
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            return Err(format!("Unsupported image dimensions: {width}x{height}"));
        }

        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| format!("WIC CreateFormatConverter failed: {e}"))?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("WIC FormatConverter Initialize failed: {e}"))?;

        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "Image stride overflow".to_string())?;
        let byte_len = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "Image buffer size overflow".to_string())?;
        let mut rgba = vec![0u8; byte_len];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut rgba)
            .map_err(|e| format!("WIC CopyPixels failed: {e}"))?;

        Ok((width, height, rgba))
    }
}

/// Pure-Rust decoder (`image`) for JPEG, WebP, BMP, GIF (first frame), ICO, TIFF and PNG on
/// platforms without WIC. Dimensions are capped at `MAX_CANVAS_DIM`, like the WIC path.
#[cfg(not(target_os = "windows"))]
fn decode_image_wic(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.is_empty() {
        return Err("Empty image payload".to_string());
    }
    let max_dim = ink_engine::MAX_CANVAS_DIM;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("Image format detection failed: {e}"))?;
    if reader.format().is_none() {
        return Err("Unsupported image format".to_string());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_dim);
    limits.max_image_height = Some(max_dim);
    // Room for a 16-bit RGBA intermediate at the largest canvas size.
    limits.max_alloc = Some(max_dim as u64 * max_dim as u64 * 8);
    reader.limits(limits);

    let img = reader
        .decode()
        .map_err(|e| format!("Image decode failed: {e}"))?;
    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 || width > max_dim || height > max_dim {
        return Err(format!("Unsupported image dimensions: {width}x{height}"));
    }
    Ok((width, height, img.into_rgba8().into_raw()))
}

#[cfg(all(test, not(target_os = "windows")))]
mod pure_rust_codec_tests {
    use super::*;

    fn sample_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                px.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 96, 255]);
            }
        }
        px
    }

    fn encode_with(format: image::ImageFormat, w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_raw(w, h, sample_rgba(w, h)).unwrap();
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img).write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn jpeg_encode_then_decode_round_trips_dimensions() {
        let (w, h) = (64, 40);
        let jpeg = encode_image_rgba8(w, h, &sample_rgba(w, h), "jpg", 0.9).unwrap();
        assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF], "JPEG SOI marker");
        let (dw, dh, rgba) = decode_image_rgba8(&jpeg).unwrap();
        assert_eq!((dw, dh), (w, h));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert!(rgba.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn jpeg_flattens_alpha_onto_white() {
        let (w, h) = (16, 16);
        // Fully transparent black everywhere: must come out white, not black.
        let rgba = vec![0u8; (w * h * 4) as usize];
        let jpeg = encode_image_rgba8(w, h, &rgba, "jpeg", 1.0).unwrap();
        let (_, _, decoded) = decode_image_rgba8(&jpeg).unwrap();
        assert!(
            decoded.chunks_exact(4).all(|p| p[..3].iter().all(|&c| c >= 250)),
            "transparent pixels were not flattened onto white"
        );
    }

    #[test]
    fn jpeg_rejects_bad_dimensions_and_buffers() {
        assert!(encode_image_rgba8(0, 10, &[], "jpg", 0.9).is_err());
        assert!(encode_image_rgba8(4, 4, &[0u8; 10], "jpg", 0.9).is_err());
        let too_wide = ink_engine::MAX_CANVAS_DIM + 1;
        assert!(encode_image_rgba8(too_wide, 1, &[], "jpg", 0.9).is_err());
    }

    #[test]
    fn decodes_bmp_gif_webp_tiff_ico() {
        for format in [
            image::ImageFormat::Bmp,
            image::ImageFormat::Gif,
            image::ImageFormat::WebP,
            image::ImageFormat::Tiff,
            image::ImageFormat::Ico,
        ] {
            let bytes = encode_with(format, 32, 24);
            let (w, h, rgba) = decode_image_rgba8(&bytes)
                .unwrap_or_else(|e| panic!("{format:?} decode failed: {e}"));
            assert_eq!((w, h), (32, 24), "{format:?}");
            assert_eq!(rgba.len(), 32 * 24 * 4, "{format:?}");
        }
    }

    #[test]
    fn lossless_formats_keep_exact_pixels() {
        let src = sample_rgba(20, 12);
        for format in [image::ImageFormat::Bmp, image::ImageFormat::Tiff, image::ImageFormat::WebP] {
            let (_, _, rgba) = decode_image_rgba8(&encode_with(format, 20, 12)).unwrap();
            assert_eq!(rgba, src, "{format:?} changed pixels");
        }
    }

    #[test]
    fn rejects_empty_and_unknown_payloads() {
        assert!(decode_image_rgba8(&[]).is_err());
        assert!(decode_image_rgba8(b"definitely not an image").is_err());
    }
}
