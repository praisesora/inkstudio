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
fn encode_jpeg_rgba8(width: u32, height: u32, rgba: &[u8], quality: f32) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
        IWICImagingFactory, WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, PROPBAG2};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
        STREAM_SEEK_END, STREAM_SEEK_SET,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows_core::PWSTR;

    if width == 0 || height == 0 || width > 16384 || height > 16384 {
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
        bgr.par_chunks_mut(stride).enumerate().for_each(convert_row);
    } else {
        bgr.chunks_mut(stride).enumerate().for_each(convert_row);
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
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

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn encode_jpeg_rgba8(
    _width: u32,
    _height: u32,
    _rgba: &[u8],
    _quality: f32,
) -> Result<Vec<u8>, String> {
    Err("JPEG encoding requires Windows WIC or macOS ImageIO".to_string())
}

#[cfg(target_os = "macos")]
fn encode_jpeg_rgba8(width: u32, height: u32, rgba: &[u8], quality: f32) -> Result<Vec<u8>, String> {
    image_io::encode_jpeg(width, height, rgba, quality)
}

#[cfg(target_os = "macos")]
fn decode_image_wic(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    image_io::decode(bytes)
}

/// macOS ImageIO (the platform's WIC equivalent): decodes every format the OS can read
/// (JPEG, HEIC/HEIF, AVIF, WebP, TIFF, BMP, GIF, ICO, TGA, JPEG 2000, ...) and encodes JPEG.
#[cfg(target_os = "macos")]
mod image_io {
    use std::ffi::c_void;
    use std::ptr::null;

    type Ref = *const c_void;

    #[repr(C)]
    struct CGRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_FLOAT64: isize = 6;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
    const MAX_DIM: usize = 16384;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFRelease(cf: Ref);
        fn CFDataCreate(alloc: Ref, bytes: *const u8, len: isize) -> Ref;
        fn CFDataCreateMutable(alloc: Ref, capacity: isize) -> Ref;
        fn CFDataGetLength(data: Ref) -> isize;
        fn CFDataGetBytePtr(data: Ref) -> *const u8;
        fn CFStringCreateWithCString(alloc: Ref, s: *const u8, encoding: u32) -> Ref;
        fn CFNumberCreate(alloc: Ref, kind: isize, value: *const c_void) -> Ref;
        fn CFDictionaryCreate(
            alloc: Ref,
            keys: *const Ref,
            values: *const Ref,
            count: isize,
            key_cb: *const c_void,
            value_cb: *const c_void,
        ) -> Ref;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> Ref;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: Ref,
            bitmap_info: u32,
        ) -> Ref;
        fn CGBitmapContextCreateImage(ctx: Ref) -> Ref;
        fn CGContextDrawImage(ctx: Ref, rect: CGRect, image: Ref);
        fn CGImageGetWidth(image: Ref) -> usize;
        fn CGImageGetHeight(image: Ref) -> usize;
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImageDestinationLossyCompressionQuality: Ref;
        fn CGImageSourceCreateWithData(data: Ref, options: Ref) -> Ref;
        fn CGImageSourceCreateImageAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
        fn CGImageDestinationCreateWithData(data: Ref, uti: Ref, count: usize, options: Ref) -> Ref;
        fn CGImageDestinationAddImage(dest: Ref, image: Ref, properties: Ref);
        fn CGImageDestinationFinalize(dest: Ref) -> bool;
    }

    /// Owns one Core Foundation reference and releases it on drop.
    struct Cf(Ref);
    impl Cf {
        fn new(r: Ref, what: &str) -> Result<Self, String> {
            if r.is_null() {
                Err(format!("ImageIO: {what} failed"))
            } else {
                Ok(Self(r))
            }
        }
    }
    impl Drop for Cf {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }

    /// Draws `image` into a new RGBA8 bitmap context backed by `buf`.
    unsafe fn bitmap_context(buf: &mut [u8], w: usize, h: usize, info: u32) -> Result<Cf, String> {
        let cs = Cf::new(CGColorSpaceCreateDeviceRGB(), "color space")?;
        Cf::new(
            CGBitmapContextCreate(buf.as_mut_ptr().cast(), w, h, 8, w * 4, cs.0, info),
            "bitmap context",
        )
    }

    pub fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
        if bytes.is_empty() {
            return Err("Empty image payload".to_string());
        }
        unsafe {
            let data = Cf::new(CFDataCreate(null(), bytes.as_ptr(), bytes.len() as isize), "CFData")?;
            let source = Cf::new(CGImageSourceCreateWithData(data.0, null()), "unrecognized image format")?;
            let image = Cf::new(CGImageSourceCreateImageAtIndex(source.0, 0, null()), "decode")?;
            let (w, h) = (CGImageGetWidth(image.0), CGImageGetHeight(image.0));
            if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
                return Err(format!("Unsupported image dimensions: {w}x{h}"));
            }
            let mut rgba = vec![0u8; w * h * 4];
            let ctx = bitmap_context(&mut rgba, w, h, K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST)?;
            CGContextDrawImage(ctx.0, CGRect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, image.0);
            drop(ctx);
            // CoreGraphics only draws premultiplied alpha; callers expect straight RGBA.
            for px in rgba.chunks_exact_mut(4) {
                let a = px[3] as u32;
                if a != 0 && a != 255 {
                    for c in &mut px[..3] {
                        *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            Ok((w as u32, h as u32, rgba))
        }
    }

    pub fn encode_jpeg(width: u32, height: u32, rgba: &[u8], quality: f32) -> Result<Vec<u8>, String> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM {
            return Err(format!("Invalid JPEG dimensions: {width}x{height}"));
        }
        if rgba.len() != w * h * 4 {
            return Err(format!("JPEG RGBA buffer mismatch: expected {}, got {}", w * h * 4, rgba.len()));
        }
        // Flatten alpha onto white, matching the Windows WIC encoder.
        let mut rgbx = rgba.to_vec();
        for px in rgbx.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a != 255 {
                for c in &mut px[..3] {
                    *c = ((*c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
                }
                px[3] = 255;
            }
        }
        unsafe {
            let ctx = bitmap_context(&mut rgbx, w, h, K_CG_IMAGE_ALPHA_NONE_SKIP_LAST)?;
            let image = Cf::new(CGBitmapContextCreateImage(ctx.0), "image")?;
            let out = Cf::new(CFDataCreateMutable(null(), 0), "CFMutableData")?;
            let uti = Cf::new(
                CFStringCreateWithCString(null(), b"public.jpeg\0".as_ptr(), K_CF_STRING_ENCODING_UTF8),
                "CFString",
            )?;
            let dest = Cf::new(CGImageDestinationCreateWithData(out.0, uti.0, 1, null()), "JPEG encoder")?;
            let q = quality.clamp(0.1, 1.0) as f64;
            let q_num = Cf::new(CFNumberCreate(null(), K_CF_NUMBER_FLOAT64, (&q as *const f64).cast()), "CFNumber")?;
            let keys = [kCGImageDestinationLossyCompressionQuality];
            let values = [q_num.0];
            let props = Cf::new(
                CFDictionaryCreate(
                    null(),
                    keys.as_ptr(),
                    values.as_ptr(),
                    1,
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                ),
                "CFDictionary",
            )?;
            CGImageDestinationAddImage(dest.0, image.0, props.0);
            if !CGImageDestinationFinalize(dest.0) {
                return Err("ImageIO: JPEG encode failed".to_string());
            }
            let len = CFDataGetLength(out.0) as usize;
            Ok(std::slice::from_raw_parts(CFDataGetBytePtr(out.0), len).to_vec())
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn jpeg_round_trip_keeps_size_and_flattens_alpha() {
            let (w, h) = (8u32, 4u32);
            let mut rgba = vec![0u8; (w * h * 4) as usize];
            for px in rgba.chunks_exact_mut(4) {
                px.copy_from_slice(&[200, 30, 30, 255]);
            }
            rgba[3] = 0; // one transparent pixel -> white
            let jpg = super::encode_jpeg(w, h, &rgba, 0.95).unwrap();
            assert_eq!(&jpg[..2], &[0xFF, 0xD8]);
            let (dw, dh, out) = super::decode(&jpg).unwrap();
            assert_eq!((dw, dh), (w, h));
            assert!(out[4] > 150 && out[5] < 90, "red pixel survives: {:?}", &out[4..8]);
            assert!(out[0] > 200 && out[1] > 200, "transparent pixel flattened to white");
            assert!(super::decode(b"not an image").is_err());
        }
    }
}

#[cfg(target_os = "windows")]
fn decode_image_wic(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };

    if bytes.is_empty() {
        return Err("Empty image payload".to_string());
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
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
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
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

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn decode_image_wic(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    ink_engine::io::decode_png_rgba8(bytes)
}
