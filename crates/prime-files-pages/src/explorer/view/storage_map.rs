//! The shapes of the storage analysis's two pictures: blocks (a squarified
//! treemap, as WizTree and SpaceSniffer draw a drive) and rings (a
//! sunburst: the folder in the middle, its subfolders around it, theirs
//! around those). Pure geometry, so it is tested without a window;
//! `view::storage` draws it.

use std::f32::consts::TAU;

use gpui::{Hsla, hsla};

use crate::explorer::storage::Scan;

/// A rectangle in the picture's own coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn inset(self, left: f32, top: f32, right: f32, bottom: f32) -> Rect {
        Rect { x: self.x + left, y: self.y + top, w: (self.w - left - right).max(0.0), h: (self.h - top - bottom).max(0.0) }
    }
}

/// Lays `sizes` (largest first, all above zero) out in `rect`, each in a
/// rectangle of its share of the area, as close to square as the row it
/// is in allows (Bruls, Huizing and van Wijk's squarified treemap).
pub(crate) fn squarify(sizes: &[f64], rect: Rect) -> Vec<Rect> {
    let total: f64 = sizes.iter().sum();
    let mut out = Vec::with_capacity(sizes.len());
    if total <= 0.0 || rect.w <= 0.0 || rect.h <= 0.0 {
        out.resize(sizes.len(), Rect { x: rect.x, y: rect.y, w: 0.0, h: 0.0 });
        return out;
    }
    let scale = f64::from(rect.w) * f64::from(rect.h) / total;
    let areas: Vec<f64> = sizes.iter().map(|size| size * scale).collect();
    let mut free = rect;
    let mut start = 0;
    while start < areas.len() {
        let side = f64::from(free.w.min(free.h)).max(f64::EPSILON);
        // The worst aspect ratio in a row of these areas along `side`.
        let worst = |row: &[f64]| {
            let sum: f64 = row.iter().sum();
            let (most, least) = row.iter().fold((0.0f64, f64::MAX), |(most, least), &area| (most.max(area), least.min(area)));
            let side = side * side;
            (side * most / (sum * sum)).max(sum * sum / (side * least.max(f64::EPSILON)))
        };
        let mut end = start + 1;
        while end < areas.len() && worst(&areas[start..=end]) <= worst(&areas[start..end]) {
            end += 1;
        }
        let row = &areas[start..end];
        let sum: f64 = row.iter().sum();
        if free.w >= free.h {
            // A column at the left, as tall as the free space.
            let width = (sum / f64::from(free.h).max(f64::EPSILON)) as f32;
            let mut y = free.y;
            for &area in row {
                let height = (area / f64::from(width).max(f64::EPSILON)) as f32;
                out.push(Rect { x: free.x, y, w: width, h: height });
                y += height;
            }
            free = Rect { x: free.x + width, w: (free.w - width).max(0.0), ..free };
        } else {
            let height = (sum / f64::from(free.w).max(f64::EPSILON)) as f32;
            let mut x = free.x;
            for &area in row {
                let width = (area / f64::from(height).max(f64::EPSILON)) as f32;
                out.push(Rect { x, y: free.y, w: width, h: height });
                x += width;
            }
            free = Rect { y: free.y + height, h: (free.h - height).max(0.0), ..free };
        }
        start = end;
    }
    out
}

/// What a block stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Folder(u32),
    /// The files directly in this folder, as one block.
    Files(u32),
    /// The smallest subfolders of this folder past [`MOST_PER_LEVEL`], as one.
    Rest(u32),
}

/// One rectangle of the blocks picture.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Block {
    pub item: Item,
    pub rect: Rect,
    pub depth: u8,
    /// The colour family: that of the focus's child it is inside.
    pub hue: usize,
    pub size: u64,
}

// More than this many blocks side by side are slivers nobody can read; the
// rest of a folder goes into one.
const MOST_PER_LEVEL: usize = 60;
// The whole picture, so a drive with deep trees still draws at once.
const MOST_BLOCKS: usize = 1_500;
/// The title strip of an opened block.
pub(crate) const TITLE: f32 = 18.0;
const SMALLEST_OPENED: (f32, f32) = (64.0, 44.0);

// A folder's parts, largest first: its subfolders, its own files, and the
// rest lumped.
fn parts(scan: &Scan, id: u32, least: u64) -> Vec<(Item, u64)> {
    let mut parts: Vec<(Item, u64)> = scan
        .children(id)
        .iter()
        .filter_map(|&child| scan.folder(child).map(|folder| (Item::Folder(child), folder.allocated)))
        .filter(|(_, size)| *size > 0 && *size >= least)
        .collect();
    let own = scan.folder(id).map_or(0, |folder| folder.own_allocated);
    if own > 0 {
        parts.push((Item::Files(id), own));
    }
    parts.sort_by_key(|part| std::cmp::Reverse(part.1));
    if parts.len() > MOST_PER_LEVEL {
        let rest: u64 = parts[MOST_PER_LEVEL - 1..].iter().map(|(_, size)| size).sum();
        parts.truncate(MOST_PER_LEVEL - 1);
        parts.push((Item::Rest(id), rest));
    }
    parts
}

/// The blocks of `focus` in `rect`, `depth` levels down, parents before
/// what is drawn inside them.
pub(crate) fn treemap(scan: &Scan, focus: u32, rect: Rect, least: u64, depth: u8) -> Vec<Block> {
    let mut blocks = Vec::new();
    lay(scan, focus, rect, least, 0, depth, None, &mut blocks);
    blocks
}

#[allow(clippy::too_many_arguments)]
fn lay(scan: &Scan, id: u32, rect: Rect, least: u64, level: u8, depth: u8, hue: Option<usize>, blocks: &mut Vec<Block>) {
    let parts = parts(scan, id, least);
    let sizes: Vec<f64> = parts.iter().map(|(_, size)| *size as f64).collect();
    for (index, ((item, size), place)) in parts.into_iter().zip(squarify(&sizes, rect)).enumerate() {
        if blocks.len() >= MOST_BLOCKS || place.w < 2.0 || place.h < 2.0 {
            continue;
        }
        let hue = hue.unwrap_or(index);
        let inner = place.inset(1.5, 1.5, 1.5, 1.5);
        let opens = matches!(item, Item::Folder(_))
            && level + 1 < depth
            && inner.w >= SMALLEST_OPENED.0
            && inner.h >= SMALLEST_OPENED.1;
        blocks.push(Block { item, rect: inner, depth: level, hue, size });
        if let (true, Item::Folder(child)) = (opens, item) {
            lay(scan, child, inner.inset(2.0, TITLE, 2.0, 2.0), least, level + 1, depth, Some(hue), blocks);
        }
    }
}

/// One arc of the rings picture, angles in radians from twelve o'clock,
/// clockwise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Segment {
    pub id: u32,
    /// 0 is the ring just around the middle.
    pub ring: u8,
    pub start: f32,
    pub end: f32,
    pub hue: usize,
}

// An arc thinner than this is not drawn: a hair nobody can point at.
const SMALLEST_ARC: f32 = 0.006;

/// The arcs of `focus`'s subfolders, `rings` levels out.
pub(crate) fn sunburst(scan: &Scan, focus: u32, rings: u8, least: u64) -> Vec<Segment> {
    let mut segments = Vec::new();
    let total = scan.folder(focus).map_or(0, |folder| folder.allocated);
    if total > 0 {
        arcs(scan, focus, 0.0, TAU, total, 0, rings, least, None, &mut segments);
    }
    segments
}

#[allow(clippy::too_many_arguments)]
fn arcs(
    scan: &Scan,
    id: u32,
    start: f32,
    span: f32,
    size: u64,
    ring: u8,
    rings: u8,
    least: u64,
    hue: Option<usize>,
    segments: &mut Vec<Segment>,
) {
    if ring >= rings || size == 0 {
        return;
    }
    let mut at = start;
    for (index, &child) in scan.children(id).iter().enumerate() {
        let Some(folder) = scan.folder(child) else {
            continue;
        };
        let sweep = span * (folder.allocated as f64 / size as f64) as f32;
        // Not the end of the list: a folder sent to the Recycle Bin keeps
        // its place with nothing in it, ahead of larger ones.
        if sweep < SMALLEST_ARC || folder.allocated < least {
            continue;
        }
        let hue = hue.unwrap_or(index);
        segments.push(Segment { id: child, ring, start: at, end: at + sweep, hue });
        arcs(scan, child, at, sweep, folder.allocated, ring + 1, rings, least, Some(hue), segments);
        at += sweep;
    }
}

/// The arc at `ring` and `angle`, if any.
pub(crate) fn segment_at(segments: &[Segment], ring: u8, angle: f32) -> Option<&Segment> {
    segments.iter().find(|segment| segment.ring == ring && angle >= segment.start && angle < segment.end)
}

// Soft hues around the accent's orange, far enough apart to tell
// neighbours: orange, blue, green, violet, amber, rose, teal, lime.
const HUES: [f32; 8] = [24.0, 208.0, 148.0, 268.0, 44.0, 342.0, 178.0, 92.0];

/// The fill of a block or arc of colour family `hue`, `depth` levels in:
/// deeper is lighter in the dark theme and darker in the light one, so a
/// folder's parts read as its own. Flat colours, no gradient.
pub(crate) fn tone(hue: usize, depth: u8, dark: bool) -> Hsla {
    let h = HUES[hue % HUES.len()] / 360.0;
    let step = f32::from(depth.min(5));
    if dark { hsla(h, 0.38, 0.34 + step * 0.06, 1.0) } else { hsla(h, 0.52, 0.70 - step * 0.05, 1.0) }
}

/// The colour of loose files and lumped rests: no family of their own.
pub(crate) fn neutral(depth: u8, dark: bool) -> Hsla {
    let step = f32::from(depth.min(5));
    if dark { hsla(0.0, 0.0, 0.27 + step * 0.04, 1.0) } else { hsla(0.0, 0.0, 0.84 - step * 0.03, 1.0) }
}

/// Text over a fill.
pub(crate) fn ink(dark: bool) -> Hsla {
    if dark { hsla(0.0, 0.0, 0.95, 0.92) } else { hsla(0.0, 0.0, 0.10, 0.85) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_fill_the_rectangle_in_proportion() {
        let rect = Rect { x: 10.0, y: 20.0, w: 600.0, h: 400.0 };
        let sizes = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0];
        let placed = squarify(&sizes, rect);
        assert_eq!(placed.len(), sizes.len());
        let total: f64 = sizes.iter().sum();
        let area = f64::from(rect.w * rect.h);
        for (size, place) in sizes.iter().zip(&placed) {
            let share = f64::from(place.w * place.h) / area;
            assert!((share - size / total).abs() < 1e-3, "{place:?} holds {share}, not {}", size / total);
            assert!(place.x >= rect.x - 0.01 && place.y >= rect.y - 0.01);
            assert!(place.x + place.w <= rect.x + rect.w + 0.01 && place.y + place.h <= rect.y + rect.h + 0.01);
        }
        // Squarified: no sliver among blocks of near sizes.
        let worst = placed.iter().map(|place| (place.w / place.h).max(place.h / place.w)).fold(0.0f32, f32::max);
        assert!(worst < 4.0, "aspect ratio {worst}");
    }

    #[test]
    fn nothing_to_lay_out_gives_empty_places() {
        assert!(squarify(&[], Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }).is_empty());
        let placed = squarify(&[1.0], Rect { x: 0.0, y: 0.0, w: 0.0, h: 10.0 });
        assert_eq!(placed[0].w, 0.0);
    }

    #[test]
    fn the_arc_under_the_pointer_is_found() {
        let segments = [
            Segment { id: 1, ring: 0, start: 0.0, end: 1.0, hue: 0 },
            Segment { id: 2, ring: 0, start: 1.0, end: 3.0, hue: 1 },
            Segment { id: 3, ring: 1, start: 0.0, end: 0.5, hue: 0 },
        ];
        assert_eq!(segment_at(&segments, 0, 1.5).map(|segment| segment.id), Some(2));
        assert_eq!(segment_at(&segments, 1, 0.2).map(|segment| segment.id), Some(3));
        assert_eq!(segment_at(&segments, 1, 2.0), None);
    }
}
