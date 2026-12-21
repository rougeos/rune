//! A soft clip's inset and bands (`El::clip_inset`, `El::clip_band`).
//!
//! The inset moves the clip rectangle a node gives its subtree in from its box. A band limits a
//! side's fade and inset to part of the other axis. On a side with a band the node gives its
//! subtree the clip it would have without its soft edge there (clipped hard at the box), so that
//! nothing past the inset is culled as it is drawn; when the walk leaves the subtree, each piece
//! drawn within the band gets that side's inset clip and fade. A piece is judged once, by its
//! centre on the other axis, so a piece straddling the band's edge is in or out whole. A side a
//! descendant tightened past the inset is the descendant's and is left alone.
use super::*;

/// What a piece drawn within a band gets on one side.
#[derive(Clone, Copy, Debug)]
pub(in crate::runtime) struct BandSide {
    /// The band on the other axis, device pixels.
    lo: f32,
    hi: f32,
    /// The side's clip edge with the node's inset, and its fade packed against it: the 16-bit
    /// width and the offset byte of `pack_fade`'s word for that side.
    inner: f32,
    half: u32,
    byte: u32,
}

/// A node whose bands wait for the walk to leave its subtree.
#[derive(Clone, Copy, Debug)]
pub(in crate::runtime) struct OpenBand {
    node: usize,
    start: usize,
    sides: [Option<BandSide>; 4],
}

impl RuntimeCore {
    /// Node `i`'s child clip rect `r` (edges, device px) moved in by its `El::clip_inset`.
    #[inline]
    pub(in crate::runtime::paint) fn clip_inset_rect(&self, i: usize, r: [f32; 4], k: f32) -> [f32; 4] {
        let Some(inset) = self.tree.nodes[i].vis.cold.get().and_then(|vc| vc.clip_inset) else { return r };
        let x0 = (r[0] + inset[0] * k).min(r[2]);
        let y0 = (r[1] + inset[1] * k).min(r[3]);
        [x0, y0, (r[2] - inset[2] * k).max(x0), (r[3] - inset[3] * k).max(y0)]
    }

    /// Opens node `i`'s bands, if it has any, over the instances its subtree draws from here on.
    /// `outer` is the clip, fade and fade origin before the node's own soft edge, `box_rs` its
    /// child clip rect before the inset; `inner` the clip, fade and origin the node gives its
    /// subtree, which on each banded side are put back to what they would be without the node's
    /// soft edge there.
    pub(in crate::runtime::paint) fn open_clip_bands(
        &mut self,
        i: usize,
        axes: crate::el::ClipAxes,
        box_rs: [f32; 4],
        k: f32,
        (outer_clip, outer_fade, outer_origin): ([f32; 4], [f32; 4], [f32; 4]),
        (clip, fade, origin): (&mut [f32; 4], &mut [f32; 4], &mut [f32; 4]),
    ) {
        // A frame snapshot records commands, not this frame's instances: the bands' sides keep
        // the inset fade over the whole side there.
        if self.paint.is_snapshot() { return; }
        let Some(bands) = self.tree.nodes[i].vis.cold.get().and_then(|vc| vc.clip_bands) else { return };
        let plain = axes.intersect(outer_clip, box_rs);
        let packed = crate::render::pack_fade(*fade, *origin, *clip);
        let mut sides = [None; 4];
        for (side, band) in bands.iter().enumerate() {
            let Some(band) = band else { continue };
            // The other axis: the top and bottom for the left and right sides, else left and right.
            let (a0, a1) = if side % 2 == 0 { (box_rs[1], box_rs[3]) } else { (box_rs[0], box_rs[2]) };
            let len = (band.length * k).min(a1 - a0).max(0.0);
            let (lo, hi) = if band.from_end { (a1 - len, a1) } else { (a0, a0 + len) };
            let half = (packed[side / 2] >> ((side % 2) * 16)) & 0xffff;
            let byte = (packed[2] >> (side * 8)) & 0xff;
            sides[side] = Some(BandSide { lo, hi, inner: clip[side], half, byte });
            clip[side] = plain[side];
            fade[side] = outer_fade[side];
            origin[side] = outer_origin[side];
        }
        if sides.iter().any(Option::is_some) {
            let start = self.instances.len();
            self.paint.open_bands.push(OpenBand { node: i, start, sides });
        }
    }

    /// Closes the open bands outside `to_parent` (all of them for `None` or a root), as the walk
    /// leaves their subtrees: see the module's notes.
    pub(in crate::runtime::paint) fn close_clip_bands(&mut self, to_parent: Option<Option<usize>>) {
        while let Some(&band) = self.paint.open_bands.last() {
            if let Some(Some(mut p)) = to_parent {
                let inside = loop {
                    if p == band.node { break true; }
                    match self.tree.nodes.get(p).and_then(|n| n.parent()) {
                        Some(q) => p = q,
                        None => break false,
                    }
                };
                if inside { break; }
            }
            self.paint.open_bands.pop();
            let end = self.instances.len();
            for inst in &mut self.instances[band.start.min(end)..] {
                for (side, b) in band.sides.iter().enumerate() {
                    let Some(b) = b else { continue };
                    let c = if side % 2 == 0 { inst.rect[1] + inst.rect[3] * 0.5 } else { inst.rect[0] + inst.rect[2] * 0.5 };
                    let looser = if side < 2 { inst.clip[side] <= b.inner } else { inst.clip[side] >= b.inner };
                    if !(b.lo..=b.hi).contains(&c) || !looser { continue; }
                    inst.clip[side] = b.inner;
                    let shift = (side % 2) * 16;
                    inst.fade[side / 2] = (inst.fade[side / 2] & !(0xffff << shift)) | (b.half << shift);
                    inst.fade[2] = (inst.fade[2] & !(0xff << (side * 8))) | (b.byte << (side * 8));
                }
            }
        }
    }
}
