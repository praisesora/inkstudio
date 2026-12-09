//! Copy-on-Write (`Arc<TileData>`) tile storage backing L1/L2/L3 tiered memory.
//!
//! - `SolidColor`: 0-byte pixel buffer for uniform tiles (e.g. paper background, flat fills).
//! - `Raw`: uncompressed CPU-resident pixels in the tile's native [`TileFormat`].
//! - `CompressedLz4`: L2 cold tile compressed in CPU RAM via `lz4_flex`.
//! - `PagedToDisk`: L3 tile offloaded to in-process scratch disk (0 bytes of pixel payload in RAM).

use super::format::{
    convert_tile_bytes, detect_solid_color, expand_solid_to_raw, is_raw_empty, rgba8_pixel_to_f16,
    unpack_mask8_to_rgba8,
};
use super::{allocate_tile_version, next_access_seq, TileCoord, TileFormat, TileKind, BYTES_16F, BYTES_32BIT};
use crate::memory::ScratchBackend;

/// Storage backing for a single `256×256` tile.
#[derive(Debug, Clone, PartialEq)]
pub enum TileStorage {
    /// Zero-allocation fast tile when all 65,536 pixels share one exact color/value.
    SolidColor {
        rgba8: [u8; 4],
        rgba16f: [u16; 4],
    },
    /// Uncompressed CPU-resident tile buffer in the owning [`TileData::format`].
    Raw(Vec<u8>),
    /// L2 cold tile compressed in CPU RAM via `lz4_flex::block::compress`.
    CompressedLz4 {
        compressed: Vec<u8>,
        uncompressed_len: u32,
    },
    /// L3 tile paged out to the in-process scratch disk backend (zero pixel RAM).
    PagedToDisk {
        session_id: String,
        layer_key: String,
        tx: i32,
        ty: i32,
        uncompressed_len: u32,
    },
}

/// Immutable-by-default tile unit wrapped in `Arc<TileData>` for O(1) Copy-on-Write
/// layer cloning and undo/redo snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct TileData {
    pub format: TileFormat,
    pub kind: TileKind,
    pub storage: TileStorage,
    pub version: u64,
    pub remote_epoch: u64,
    pub last_access_seq: u64,
}

impl TileData {
    /// Creates a zero-allocation uniform solid tile.
    pub fn new_solid(format: TileFormat, kind: TileKind, rgba8: [u8; 4]) -> Self {
        Self {
            format,
            kind,
            storage: TileStorage::SolidColor {
                rgba8,
                rgba16f: rgba8_pixel_to_f16(rgba8),
            },
            version: allocate_tile_version(),
            remote_epoch: 0,
            last_access_seq: next_access_seq(),
        }
    }

    /// Creates a solid 8-bit mask tile without allocating 64 KB.
    pub fn new_solid_mask(alpha: u8) -> Self {
        let rgba8 = [alpha, alpha, alpha, 255];
        Self {
            format: TileFormat::Grayscale8Bit,
            kind: TileKind::Mask,
            storage: TileStorage::SolidColor {
                rgba8,
                rgba16f: rgba8_pixel_to_f16(rgba8),
            },
            version: allocate_tile_version(),
            remote_epoch: 0,
            last_access_seq: next_access_seq(),
        }
    }

    /// Creates a tile from raw uncompressed bytes, automatically compacting uniform tiles into
    /// [`TileStorage::SolidColor`] so flat fills consume 0 bytes of pixel buffer.
    pub fn from_raw_auto_compact(format: TileFormat, kind: TileKind, raw: Vec<u8>) -> Self {
        debug_assert_eq!(raw.len(), format.byte_size());
        if kind == TileKind::Mask {
            if let Some(&first) = raw.first() {
                if raw.iter().all(|&b| b == first) {
                    return Self::new_solid_mask(first);
                }
            }
        } else if let Some((rgba8, rgba16f)) = detect_solid_color(format, &raw) {
            return Self {
                format,
                kind,
                storage: TileStorage::SolidColor { rgba8, rgba16f },
                version: allocate_tile_version(),
                remote_epoch: 0,
                last_access_seq: next_access_seq(),
            };
        }
        Self {
            format,
            kind,
            storage: TileStorage::Raw(raw),
            version: allocate_tile_version(),
            remote_epoch: 0,
            last_access_seq: next_access_seq(),
        }
    }

    /// Creates a tile from raw uncompressed bytes without solid compaction.
    pub fn from_raw(format: TileFormat, kind: TileKind, raw: Vec<u8>) -> Self {
        debug_assert_eq!(raw.len(), format.byte_size());
        Self {
            format,
            kind,
            storage: TileStorage::Raw(raw),
            version: allocate_tile_version(),
            remote_epoch: 0,
            last_access_seq: next_access_seq(),
        }
    }

    /// Returns true if stored as a zero-allocation uniform `SolidColor` tile.
    #[inline]
    pub fn is_solid(&self) -> bool {
        matches!(self.storage, TileStorage::SolidColor { .. })
    }

    /// Returns the solid RGBA8 color if this tile is stored as `SolidColor`.
    #[inline]
    pub fn solid_rgba8(&self) -> Option<[u8; 4]> {
        match self.storage {
            TileStorage::SolidColor { rgba8, .. } => Some(rgba8),
            _ => None,
        }
    }

    /// Returns the solid `Rgba16Float` half-float bit pattern if this tile is stored as `SolidColor`.
    #[inline]
    pub fn solid_rgba16f(&self) -> Option<[u16; 4]> {
        match self.storage {
            TileStorage::SolidColor { rgba16f, .. } => Some(rgba16f),
            _ => None,
        }
    }

    /// Returns true if stored in L2 LZ4-compressed RAM.
    #[inline]
    pub fn is_compressed_lz4(&self) -> bool {
        matches!(self.storage, TileStorage::CompressedLz4 { .. })
    }

    /// Returns true if paged out to L3 scratch disk.
    #[inline]
    pub fn is_paged_to_disk(&self) -> bool {
        matches!(self.storage, TileStorage::PagedToDisk { .. })
    }

    /// Heap pixel bytes currently held in CPU RAM by this tile.
    #[inline]
    pub fn ram_bytes(&self) -> usize {
        match &self.storage {
            TileStorage::SolidColor { .. } => 0,
            TileStorage::Raw(v) => v.len(),
            TileStorage::CompressedLz4 { compressed, .. } => compressed.len(),
            TileStorage::PagedToDisk { .. } => 0,
        }
    }

    /// Logical uncompressed byte size if materialized.
    #[inline]
    pub fn logical_bytes(&self) -> usize {
        self.format.byte_size()
    }

    /// Returns true if this tile represents completely transparent / empty pixels.
    pub fn is_empty(&self, scratch: Option<&dyn ScratchBackend>) -> bool {
        match &self.storage {
            TileStorage::SolidColor { rgba8, rgba16f } => match self.kind {
                TileKind::Mask => rgba8[0] == 0,
                TileKind::Raster => rgba8[3] == 0,
                TileKind::ImpastoHeight => (rgba16f[0] & 0x7FFF) == 0,
            },
            TileStorage::Raw(raw) => {
                if self.kind == TileKind::Mask {
                    raw.iter().all(|&b| b == 0)
                } else {
                    is_raw_empty(self.format, raw)
                }
            }
            TileStorage::CompressedLz4 { .. } | TileStorage::PagedToDisk { .. } => {
                match self.materialize_raw(scratch) {
                    Ok(raw) => {
                        if self.kind == TileKind::Mask {
                            raw.iter().all(|&b| b == 0)
                        } else {
                            is_raw_empty(self.format, &raw)
                        }
                    }
                    Err(_) => false,
                }
            }
        }
    }

    /// Materializes a standalone uncompressed `Vec<u8>` in this tile's native [`TileFormat`],
    /// promoting transparently from `SolidColor`, L2 `CompressedLz4`, or L3 `PagedToDisk`.
    pub fn materialize_raw(&self, scratch: Option<&dyn ScratchBackend>) -> Result<Vec<u8>, String> {
        match &self.storage {
            TileStorage::SolidColor { rgba8, rgba16f } => {
                if self.kind == TileKind::Mask {
                    Ok(vec![rgba8[0]; self.format.byte_size()])
                } else {
                    Ok(expand_solid_to_raw(self.format, *rgba8, *rgba16f))
                }
            }
            TileStorage::Raw(buf) => Ok(buf.clone()),
            TileStorage::CompressedLz4 {
                compressed,
                uncompressed_len,
            } => lz4_flex::block::decompress(compressed, *uncompressed_len as usize)
                .map_err(|e| format!("Failed to LZ4-decompress tile: {e}")),
            TileStorage::PagedToDisk {
                session_id,
                layer_key,
                tx,
                ty,
                uncompressed_len,
            } => {
                let backend = scratch.ok_or_else(|| {
                    format!(
                        "Tile ({layer_key} [{tx},{ty}]) is paged to scratch disk but no ScratchBackend was provided"
                    )
                })?;
                let raw = backend.read_tile_versioned(session_id, layer_key, *tx, *ty, self.version)?;
                if raw.len() != *uncompressed_len as usize {
                    return Err(format!(
                        "Scratch disk tile length mismatch: expected {}, got {}",
                        uncompressed_len,
                        raw.len()
                    ));
                }
                Ok(raw)
            }
        }
    }

    /// Promotes this tile in-place into [`TileStorage::Raw`] and returns a mutable slice.
    /// Intended to be called after `Arc::make_mut` during Copy-on-Write edits.
    pub fn make_raw_mut(&mut self, scratch: Option<&dyn ScratchBackend>) -> Result<&mut Vec<u8>, String> {
        if !matches!(self.storage, TileStorage::Raw(_)) {
            let raw = self.materialize_raw(scratch)?;
            self.storage = TileStorage::Raw(raw);
        }
        self.version = allocate_tile_version();
        self.last_access_seq = next_access_seq();
        match &mut self.storage {
            TileStorage::Raw(v) => Ok(v),
            _ => unreachable!(),
        }
    }

    /// Attempts to compact a `Raw` tile into `SolidColor` if all pixels are uniform.
    pub fn try_compact_solid(&mut self) -> bool {
        let TileStorage::Raw(raw) = &self.storage else {
            return self.is_solid();
        };
        if self.kind == TileKind::Mask {
            if let Some(&first) = raw.first() {
                if raw.iter().all(|&b| b == first) {
                    let rgba8 = [first, first, first, 255];
                    self.storage = TileStorage::SolidColor {
                        rgba8,
                        rgba16f: rgba8_pixel_to_f16(rgba8),
                    };
                    return true;
                }
            }
            return false;
        }
        if let Some((rgba8, rgba16f)) = detect_solid_color(self.format, raw) {
            self.storage = TileStorage::SolidColor { rgba8, rgba16f };
            return true;
        }
        false
    }

    /// Demotes a `Raw` tile in-place to L2 `CompressedLz4` RAM (or `SolidColor` if uniform).
    /// Returns bytes freed in CPU RAM.
    pub fn demote_to_lz4(&mut self) -> usize {
        let before_ram = self.ram_bytes();
        if before_ram == 0 {
            return 0;
        }
        if self.try_compact_solid() {
            return before_ram.saturating_sub(self.ram_bytes());
        }
        let TileStorage::Raw(raw) = &self.storage else {
            return 0;
        };
        let old_len = raw.len();
        let compressed = lz4_flex::block::compress(raw);
        if compressed.len() < old_len {
            let freed = old_len - compressed.len();
            self.storage = TileStorage::CompressedLz4 {
                compressed,
                uncompressed_len: old_len as u32,
            };
            freed
        } else {
            0
        }
    }

    /// Builds a demoted L2 `CompressedLz4` (or `SolidColor`) copy of this tile WITHOUT cloning
    /// the raw pixel buffer first, returning `(new_tile, bytes_freed)` if RAM actually shrinks.
    pub fn to_demoted_lz4(&self) -> Option<(TileData, usize)> {
        let before_ram = self.ram_bytes();
        if before_ram == 0 {
            return None;
        }
        let TileStorage::Raw(raw) = &self.storage else {
            return None;
        };
        if self.kind == TileKind::Mask {
            if let Some(&first) = raw.first() {
                if raw.iter().all(|&b| b == first) {
                    let rgba8 = [first, first, first, 255];
                    return Some((
                        TileData {
                            format: self.format,
                            kind: self.kind,
                            storage: TileStorage::SolidColor {
                                rgba8,
                                rgba16f: rgba8_pixel_to_f16(rgba8),
                            },
                            version: self.version,
                            remote_epoch: self.remote_epoch,
                            last_access_seq: self.last_access_seq,
                        },
                        before_ram,
                    ));
                }
            }
        } else if let Some((rgba8, rgba16f)) = detect_solid_color(self.format, raw) {
            return Some((
                TileData {
                    format: self.format,
                    kind: self.kind,
                    storage: TileStorage::SolidColor { rgba8, rgba16f },
                    version: self.version,
                    remote_epoch: self.remote_epoch,
                    last_access_seq: self.last_access_seq,
                },
                before_ram,
            ));
        }

        let old_len = raw.len();
        let compressed = lz4_flex::block::compress(raw);
        if compressed.len() < old_len {
            let freed = old_len - compressed.len();
            Some((
                TileData {
                    format: self.format,
                    kind: self.kind,
                    storage: TileStorage::CompressedLz4 {
                        compressed,
                        uncompressed_len: old_len as u32,
                    },
                    version: self.version,
                    remote_epoch: self.remote_epoch,
                    last_access_seq: self.last_access_seq,
                },
                freed,
            ))
        } else {
            None
        }
    }

    /// Builds a demoted L3 `PagedToDisk` copy of this tile WITHOUT cloning via `Arc::make_mut`,
    /// returning `Ok(Some((new_tile, bytes_freed)))` if paged out.
    pub fn to_demoted_disk(
        &self,
        session_id: &str,
        layer_key: &str,
        coord: TileCoord,
        scratch: &dyn ScratchBackend,
    ) -> Result<Option<(TileData, usize)>, String> {
        if self.is_solid() || self.is_paged_to_disk() {
            return Ok(None);
        }
        let old_ram = self.ram_bytes();
        let raw = self.materialize_raw(Some(scratch))?;
        let uncompressed_len = raw.len() as u32;
        scratch.write_tiles(
            session_id,
            vec![crate::memory::ScratchTileWrite {
                layer_key: layer_key.to_string(),
                tx: coord.tx,
                ty: coord.ty,
                version: self.version,
                data: raw,
            }],
        )?;
        Ok(Some((
            TileData {
                format: self.format,
                kind: self.kind,
                storage: TileStorage::PagedToDisk {
                    session_id: session_id.to_string(),
                    layer_key: layer_key.to_string(),
                    tx: coord.tx,
                    ty: coord.ty,
                    uncompressed_len,
                },
                version: self.version,
                remote_epoch: self.remote_epoch,
                last_access_seq: self.last_access_seq,
            },
            old_ram,
        )))
    }

    /// Demotes a `Raw` or `CompressedLz4` tile to L3 `PagedToDisk` via `scratch`.
    /// Returns bytes freed in CPU RAM.
    pub fn demote_to_disk(
        &mut self,
        session_id: &str,
        layer_key: &str,
        coord: TileCoord,
        scratch: &dyn ScratchBackend,
    ) -> Result<usize, String> {
        if self.is_solid() || self.is_paged_to_disk() {
            return Ok(0);
        }
        let old_ram = self.ram_bytes();
        let raw = self.materialize_raw(Some(scratch))?;
        let uncompressed_len = raw.len() as u32;
        scratch.write_tiles(
            session_id,
            vec![crate::memory::ScratchTileWrite {
                layer_key: layer_key.to_string(),
                tx: coord.tx,
                ty: coord.ty,
                version: self.version,
                data: raw,
            }],
        )?;
        self.storage = TileStorage::PagedToDisk {
            session_id: session_id.to_string(),
            layer_key: layer_key.to_string(),
            tx: coord.tx,
            ty: coord.ty,
            uncompressed_len,
        };
        Ok(old_ram)
    }

    /// Materializes this tile as 262,144-byte RGBA8 (dithered if converting from `Rgba16Float`
    /// when `dither = true`).
    pub fn to_rgba8(
        &self,
        scratch: Option<&dyn ScratchBackend>,
        dither: bool,
    ) -> Result<Vec<u8>, String> {
        if let TileStorage::SolidColor { rgba8, .. } = self.storage {
            return Ok(expand_solid_to_raw(
                TileFormat::Color32Bit,
                rgba8,
                [0, 0, 0, 0],
            ));
        }
        let raw = self.materialize_raw(scratch)?;
        if self.kind == TileKind::Mask {
            let mut out = vec![0u8; BYTES_32BIT];
            unpack_mask8_to_rgba8(&raw, &mut out);
            return Ok(out);
        }
        Ok(convert_tile_bytes(
            &raw,
            self.format,
            TileFormat::Color32Bit,
            128,
            dither,
        ))
    }

    /// RGBA8 pixels (262,144 bytes, straight alpha) for an `Rgba8Unorm` GPU atlas upload.
    ///
    /// Borrows the buffer of an uncompressed `Color32Bit` tile (zero copy, zero allocation) and
    /// decodes every other storage / format into `tmp` (reused by the caller across tiles).
    pub fn rgba8_for_upload<'a>(
        &'a self,
        scratch: Option<&dyn ScratchBackend>,
        tmp: &'a mut Vec<u8>,
    ) -> Result<&'a [u8], String> {
        if self.kind != TileKind::Mask && self.format == TileFormat::Color32Bit {
            if let TileStorage::Raw(v) = &self.storage {
                if v.len() == BYTES_32BIT {
                    return Ok(v.as_slice());
                }
            }
        }
        if let TileStorage::SolidColor { rgba8, .. } = self.storage {
            tmp.resize(BYTES_32BIT, 0);
            for px in tmp.chunks_exact_mut(4) {
                px.copy_from_slice(&rgba8);
            }
            return Ok(tmp.as_slice());
        }
        let raw = self.materialize_raw(scratch)?;
        if self.kind == TileKind::Mask {
            tmp.resize(BYTES_32BIT, 0);
            unpack_mask8_to_rgba8(&raw, tmp);
        } else if self.format == TileFormat::Color32Bit {
            *tmp = raw;
        } else {
            *tmp = convert_tile_bytes(&raw, self.format, TileFormat::Color32Bit, 128, false);
        }
        if tmp.len() != BYTES_32BIT {
            return Err(format!(
                "tile decoded to {} bytes, expected {BYTES_32BIT} RGBA8 bytes",
                tmp.len()
            ));
        }
        Ok(tmp.as_slice())
    }

    /// Writes this tile's 524,288-byte `Rgba16Float` pixel payload into `out_16f` reusing
    /// caller-owned scratch buffers (zero 512 KB heap allocation per uploaded tile!).
    pub fn write_rgba16f_into(
        &self,
        scratch: Option<&dyn ScratchBackend>,
        out_16f: &mut Vec<u8>,
        tmp_rgba8: &mut Vec<u8>,
    ) -> Result<(), String> {
        out_16f.resize(BYTES_16F, 0);
        if let TileStorage::SolidColor { rgba16f, .. } = self.storage {
            let mut px = [0u8; 8];
            px[0..2].copy_from_slice(&rgba16f[0].to_le_bytes());
            px[2..4].copy_from_slice(&rgba16f[1].to_le_bytes());
            px[4..6].copy_from_slice(&rgba16f[2].to_le_bytes());
            px[6..8].copy_from_slice(&rgba16f[3].to_le_bytes());
            for chunk in out_16f.chunks_exact_mut(8) {
                chunk.copy_from_slice(&px);
            }
            return Ok(());
        }

        let owned_raw: Vec<u8>;
        let raw: &[u8] = match &self.storage {
            TileStorage::Raw(v) => v.as_slice(),
            _ => {
                owned_raw = self.materialize_raw(scratch)?;
                &owned_raw
            }
        };

        if self.kind == TileKind::Mask {
            tmp_rgba8.resize(BYTES_32BIT, 0);
            unpack_mask8_to_rgba8(raw, tmp_rgba8);
            super::format::rgba8_to_rgba16f(tmp_rgba8, out_16f);
            return Ok(());
        }

        match self.format {
            TileFormat::Rgba16Float => {
                out_16f.copy_from_slice(raw);
            }
            TileFormat::Color32Bit => {
                super::format::rgba8_to_rgba16f(raw, out_16f);
            }
            TileFormat::Monochrome1Bit => {
                tmp_rgba8.resize(BYTES_32BIT, 0);
                super::format::unpack_1bit_to_rgba8(
                    raw,
                    tmp_rgba8,
                    [0, 0, 0, 255],
                    [0, 0, 0, 0],
                );
                super::format::rgba8_to_rgba16f(tmp_rgba8, out_16f);
            }
            TileFormat::Grayscale8Bit => {
                tmp_rgba8.resize(BYTES_32BIT, 0);
                super::format::unpack_8bit_to_rgba8(raw, tmp_rgba8);
                super::format::rgba8_to_rgba16f(tmp_rgba8, out_16f);
            }
            TileFormat::Height16Float => {
                let converted = convert_tile_bytes(
                    raw,
                    self.format,
                    TileFormat::Rgba16Float,
                    128,
                    false,
                );
                out_16f.copy_from_slice(&converted);
            }
        }
        Ok(())
    }

    /// Writes this tile's 65,536-byte `R8Unorm` mask payload into `out_mask8` reusing `out_mask8`.
    pub fn write_mask8_into(
        &self,
        scratch: Option<&dyn ScratchBackend>,
        out_mask8: &mut Vec<u8>,
    ) -> Result<(), String> {
        let len = self.format.byte_size();
        out_mask8.resize(len, 0);
        match &self.storage {
            TileStorage::SolidColor { rgba8, .. } => {
                out_mask8.fill(rgba8[0]);
                Ok(())
            }
            TileStorage::Raw(v) => {
                out_mask8.copy_from_slice(v);
                Ok(())
            }
            _ => {
                let raw = self.materialize_raw(scratch)?;
                out_mask8.copy_from_slice(&raw);
                Ok(())
            }
        }
    }

    /// Writes this tile's 131,072-byte `R16Float` impasto height payload into `out_r16f`.
    pub fn write_r16f_into(
        &self,
        scratch: Option<&dyn ScratchBackend>,
        out_r16f: &mut Vec<u8>,
    ) -> Result<(), String> {
        out_r16f.resize(super::BYTES_R16F, 0);
        if let TileStorage::SolidColor { rgba16f, .. } = self.storage {
            let px = rgba16f[0].to_le_bytes();
            for chunk in out_r16f.chunks_exact_mut(2) {
                chunk.copy_from_slice(&px);
            }
            return Ok(());
        }
        let owned_raw: Vec<u8>;
        let raw: &[u8] = match &self.storage {
            TileStorage::Raw(v) => v.as_slice(),
            _ => {
                owned_raw = self.materialize_raw(scratch)?;
                &owned_raw
            }
        };
        if self.format == TileFormat::Height16Float {
            out_r16f.copy_from_slice(raw);
            return Ok(());
        }
        let converted = convert_tile_bytes(
            raw,
            self.format,
            TileFormat::Height16Float,
            128,
            false,
        );
        out_r16f.copy_from_slice(&converted);
        Ok(())
    }

    /// Materializes this tile as 524,288-byte `Rgba16Float` for lossless GPU atlas upload.
    pub fn to_rgba16f(&self, scratch: Option<&dyn ScratchBackend>) -> Result<Vec<u8>, String> {
        if let TileStorage::SolidColor { rgba16f, .. } = self.storage {
            return Ok(expand_solid_to_raw(
                TileFormat::Rgba16Float,
                [0, 0, 0, 0],
                rgba16f,
            ));
        }
        let raw = self.materialize_raw(scratch)?;
        if self.kind == TileKind::Mask {
            let mut rgba8 = vec![0u8; BYTES_32BIT];
            unpack_mask8_to_rgba8(&raw, &mut rgba8);
            let mut out = vec![0u8; BYTES_16F];
            super::format::rgba8_to_rgba16f(&rgba8, &mut out);
            return Ok(out);
        }
        Ok(convert_tile_bytes(
            &raw,
            self.format,
            TileFormat::Rgba16Float,
            128,
            false,
        ))
    }

    /// Materializes this tile as 131,072-byte `R16Float` impasto heightfield for GPU upload.
    pub fn to_r16f(&self, scratch: Option<&dyn ScratchBackend>) -> Result<Vec<u8>, String> {
        if let TileStorage::SolidColor { rgba16f, .. } = self.storage {
            return Ok(expand_solid_to_raw(
                TileFormat::Height16Float,
                [0, 0, 0, 0],
                rgba16f,
            ));
        }
        let raw = self.materialize_raw(scratch)?;
        if self.format == TileFormat::Height16Float {
            return Ok(raw);
        }
        Ok(convert_tile_bytes(
            &raw,
            self.format,
            TileFormat::Height16Float,
            128,
            false,
        ))
    }

    /// Materializes this tile into the requested [`TileFormat`] (used at `.ink` save boundaries).
    pub fn to_format_raw(
        &self,
        target: TileFormat,
        mono_threshold: u8,
        dither: bool,
        scratch: Option<&dyn ScratchBackend>,
    ) -> Result<Vec<u8>, String> {
        let raw = self.materialize_raw(scratch)?;
        if self.format == target {
            return Ok(raw);
        }
        Ok(convert_tile_bytes(
            &raw,
            self.format,
            target,
            mono_threshold,
            dither,
        ))
    }
}
