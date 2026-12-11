//! Pixel-level 3-way merge for conflict-aware collaborative selective undo/redo.
//!
//! When a peer edited a tile after a local history entry was recorded (`remote_epoch`
//! advanced), swapping the whole 256×256 tile back would wipe the peer's pixels, and skipping the
//! whole tile would leave the local stroke behind. This merges per pixel instead, with the exact
//! rules of `resolveContestedTileDelta` (`src/utils/collabUndoUtils.ts`):
//!
//! * `source` = what the entry produced (`after` for undo, `before` for redo),
//!   `target` = what it should become (`before` for undo, `after` for redo),
//!   `current` = the live tile.
//! * `source[px] == target[px]` → the entry never touched the pixel: keep `current[px]`.
//! * `current[px] == source[px]` → nobody touched it since: write `target[px]`.
//! * otherwise a peer painted over it: keep `current[px]` and count it as overlapped.
//! * Non-invertible neighborhood operations (liquify, filters, …) keep the whole tile as soon
//!   as any pixel overlaps, because a partial inversion would tear seams.

use crate::memory::ScratchBackend;
use crate::tiles::{is_raw_empty, TileData, TileFormat, TileKind};
use std::sync::Arc;

/// History action types whose partial pixel inversion would produce torn seams.
pub const NON_INVERTIBLE_ACTIONS: &[&str] =
    &["liquify", "filter", "retouch", "tonal-correction", "canvas-resize"];

pub fn is_non_invertible_action(action_type: &str) -> bool {
    NON_INVERTIBLE_ACTIONS.contains(&action_type)
}

/// What the caller must do with the live tile.
#[derive(Debug, Clone)]
pub enum MergeOutcome {
    /// Leave the live tile untouched.
    Keep,
    /// Replace the live tile (`None` = the merged tile is empty and must be removed).
    Replace(Option<Arc<TileData>>),
}

#[derive(Debug, Clone)]
pub struct MergeResult {
    pub outcome: MergeOutcome,
    pub applied_pixels: usize,
    pub overlapped_pixels: usize,
    /// Pixels a peer changed on this tile that the merge kept (overlapped ones included).
    pub peer_pixels: usize,
}

/// Raw bytes of `tile` in `format`, or the plane's empty value when the tile is absent.
fn raw_or_empty(
    tile: Option<&Arc<TileData>>,
    format: TileFormat,
    empty_value: u8,
    scratch: Option<&dyn ScratchBackend>,
) -> Result<Vec<u8>, String> {
    match tile {
        None => Ok(vec![empty_value; format.byte_size()]),
        Some(t) if t.format == format => t.materialize_raw(scratch),
        Some(t) => t.to_format_raw(format, 128, false, scratch),
    }
}

/// Merges one contested tile. `format` is the plane's storage format (layer format for raster,
/// `Grayscale8Bit` for masks, `Height16Float` for impasto); `empty_value` is what an absent tile
/// reads as (`0`, or the mask default value).
#[allow(clippy::too_many_arguments)]
pub fn merge_contested_tile(
    format: TileFormat,
    kind: TileKind,
    empty_value: u8,
    source: Option<&Arc<TileData>>,
    target: Option<&Arc<TileData>>,
    current: Option<&Arc<TileData>>,
    non_invertible: bool,
    scratch: Option<&dyn ScratchBackend>,
) -> Result<MergeResult, String> {
    let src = raw_or_empty(source, format, empty_value, scratch)?;
    let tgt = raw_or_empty(target, format, empty_value, scratch)?;
    let mut out = raw_or_empty(current, format, empty_value, scratch)?;
    let expected = format.byte_size();
    if src.len() != expected || tgt.len() != expected || out.len() != expected {
        return Ok(MergeResult {
            outcome: MergeOutcome::Keep,
            applied_pixels: 0,
            overlapped_pixels: 1,
            peer_pixels: 1,
        });
    }

    let mut applied = 0usize;
    let mut overlapped = 0usize;
    let mut peer = 0usize;

    if format == TileFormat::Monochrome1Bit {
        // One bit per pixel: evaluate the three rules on whole bytes with bit masks.
        for i in 0..expected {
            let s = src[i];
            let t = tgt[i];
            let c = out[i];
            let changed = s ^ t; // bits the entry touched
            let take_target = changed & !(c ^ s); // touched and untouched since
            let overlap = changed & (c ^ s); // touched, then a peer changed them
            applied += take_target.count_ones() as usize;
            overlapped += overlap.count_ones() as usize;
            peer += (c ^ s).count_ones() as usize;
            out[i] = c ^ ((c ^ t) & take_target);
        }
    } else {
        let bpp = (expected / (crate::tiles::TILE_SIZE * crate::tiles::TILE_SIZE)).max(1);
        for ((o, s), t) in out
            .chunks_exact_mut(bpp)
            .zip(src.chunks_exact(bpp))
            .zip(tgt.chunks_exact(bpp))
        {
            if s == t {
                if o != s {
                    peer += 1;
                }
                continue;
            }
            if o == s {
                o.copy_from_slice(t);
                applied += 1;
            } else {
                overlapped += 1;
                peer += 1;
            }
        }
    }

    if (non_invertible && overlapped > 0) || applied == 0 {
        return Ok(MergeResult {
            outcome: MergeOutcome::Keep,
            applied_pixels: 0,
            overlapped_pixels: overlapped,
            peer_pixels: peer,
        });
    }

    let is_empty = if kind == TileKind::Mask {
        out.iter().all(|&b| b == empty_value)
    } else {
        is_raw_empty(format, &out)
    };
    let merged = if is_empty {
        None
    } else {
        Some(Arc::new(TileData::from_raw_auto_compact(format, kind, out)))
    };
    Ok(MergeResult {
        outcome: MergeOutcome::Replace(merged),
        applied_pixels: applied,
        overlapped_pixels: overlapped,
        peer_pixels: peer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(px: [u8; 4]) -> Arc<TileData> {
        Arc::new(TileData::new_solid(TileFormat::Color32Bit, TileKind::Raster, px))
    }

    fn raw_tile(raw: Vec<u8>) -> Arc<TileData> {
        Arc::new(TileData::from_raw(TileFormat::Color32Bit, TileKind::Raster, raw))
    }

    #[test]
    fn undo_reverts_own_pixels_and_keeps_peer_pixels() {
        let n = TileFormat::Color32Bit.byte_size();
        // after: local stroke painted pixels 0 and 1 red
        let mut after = vec![0u8; n];
        after[0..4].copy_from_slice(&[255, 0, 0, 255]);
        after[4..8].copy_from_slice(&[255, 0, 0, 255]);
        // current: a peer painted pixel 1 blue and pixel 2 green afterwards
        let mut current = after.clone();
        current[4..8].copy_from_slice(&[0, 0, 255, 255]);
        current[8..12].copy_from_slice(&[0, 255, 0, 255]);

        let r = merge_contested_tile(
            TileFormat::Color32Bit,
            TileKind::Raster,
            0,
            Some(&raw_tile(after)),
            None,
            Some(&raw_tile(current)),
            false,
            None,
        )
        .unwrap();
        assert_eq!(r.applied_pixels, 1);
        assert_eq!(r.overlapped_pixels, 1);
        let MergeOutcome::Replace(Some(tile)) = r.outcome else {
            panic!("expected merged tile");
        };
        let px = tile.materialize_raw(None).unwrap();
        assert_eq!(&px[0..4], &[0, 0, 0, 0], "own pixel reverted");
        assert_eq!(&px[4..8], &[0, 0, 255, 255], "peer overwrite kept");
        assert_eq!(&px[8..12], &[0, 255, 0, 255], "peer-only pixel kept");
    }

    #[test]
    fn fully_reverted_tile_becomes_empty() {
        let r = merge_contested_tile(
            TileFormat::Color32Bit,
            TileKind::Raster,
            0,
            Some(&solid([9, 9, 9, 255])),
            None,
            Some(&solid([9, 9, 9, 255])),
            false,
            None,
        )
        .unwrap();
        assert!(matches!(r.outcome, MergeOutcome::Replace(None)));
    }

    #[test]
    fn non_invertible_overlap_keeps_whole_tile() {
        let n = TileFormat::Color32Bit.byte_size();
        let mut current = vec![0u8; n];
        current[0..4].copy_from_slice(&[1, 2, 3, 255]);
        let r = merge_contested_tile(
            TileFormat::Color32Bit,
            TileKind::Raster,
            0,
            Some(&solid([9, 9, 9, 255])),
            None,
            Some(&raw_tile(current)),
            true,
            None,
        )
        .unwrap();
        assert!(matches!(r.outcome, MergeOutcome::Keep));
        assert!(r.overlapped_pixels > 0);
    }

    #[test]
    fn monochrome_bits_merge_independently() {
        let n = TileFormat::Monochrome1Bit.byte_size();
        let mk = |b0: u8| {
            let mut v = vec![0u8; n];
            v[0] = b0;
            Arc::new(TileData::from_raw(TileFormat::Monochrome1Bit, TileKind::Raster, v))
        };
        // entry set bits 0b0000_0011; a peer then cleared bit 0 and set bit 2
        let r = merge_contested_tile(
            TileFormat::Monochrome1Bit,
            TileKind::Raster,
            0,
            Some(&mk(0b0000_0011)),
            None,
            Some(&mk(0b0000_0110)),
            false,
            None,
        )
        .unwrap();
        assert_eq!(r.applied_pixels, 1);
        assert_eq!(r.overlapped_pixels, 1);
        let MergeOutcome::Replace(Some(tile)) = r.outcome else {
            panic!("expected merged tile");
        };
        assert_eq!(tile.materialize_raw(None).unwrap()[0], 0b0000_0100);
    }
}
