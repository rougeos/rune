//! Sharper downscale for embedded colour glyphs.
//!
//! An emoji strike is usually drawn at half to four fifths of its own size, where averaging the
//! covered area softens eyes, mouths and other strokes one or two pixels wide. A windowed sinc
//! (Lanczos, three lobes) keeps them. It is used for glyphs only: `rune_image::downsample_rgba`
//! stays the filter of pictures and video.

use std::f32::consts::PI;
use std::sync::LazyLock;

use rune_core::color::{srgb_decode, srgb_encode};

/// Lobes of the window on each side of the centre.
const LOBES: f32 = 3.0;

/// Largest source side (px) filtered here, which bounds the working memory.
const MAX_SRC: u32 = 1024;

/// Linear light of each 8-bit sRGB value.
static DECODE: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|v| srgb_decode(v as f32 / 255.0)));

/// Steps of [`ENCODE`] over linear light 0 to 1.
const ENCODE_STEPS: usize = 4096;

/// sRGB (0 to 255) of linear light, read between two entries: within 0.1 of the curve.
static ENCODE: LazyLock<Vec<f32>> = LazyLock::new(|| {
    // One entry past the end, so that 1.0 has a next one.
    (0..=ENCODE_STEPS + 1)
        .map(|i| srgb_encode((i as f32 / ENCODE_STEPS as f32).min(1.0)) * 255.0)
        .collect()
});

/// `sinc(x) * sinc(x / 3)` within three lobes, zero beyond, with `sinc(x) = sin(πx) / (πx)`.
fn lanczos(x: f32) -> f32 {
    if x.abs() < 1e-6 {
        return 1.0;
    }
    if x.abs() >= LOBES {
        return 0.0;
    }
    let px = PI * x;
    LOBES * px.sin() * (px / LOBES).sin() / (px * px)
}

/// The source samples and weights of every destination sample along one axis.
struct Axis {
    /// First source sample and range in `weights`, for each destination sample.
    spans: Vec<(usize, std::ops::Range<usize>)>,
    weights: Vec<f32>,
}

impl Axis {
    /// The window is widened by the scale, cut at the image's edges, and its weights add up to 1.
    fn new(src: u32, dst: u32) -> Self {
        let scale = src as f32 / dst as f32;
        let reach = LOBES * scale;
        let mut spans = Vec::with_capacity(dst as usize);
        let mut weights = Vec::new();
        for i in 0..dst {
            let centre = (i as f32 + 0.5) * scale;
            let first = (centre - reach).floor().max(0.0) as u32;
            let last = ((centre + reach).ceil() as u32).min(src);
            let from = weights.len();
            weights.extend((first..last).map(|s| lanczos((s as f32 + 0.5 - centre) / scale)));
            let sum: f32 = weights[from..].iter().sum();
            weights[from..].iter_mut().for_each(|w| *w /= sum);
            spans.push((first as usize, from..weights.len()));
        }
        Self { spans, weights }
    }
}

/// Scales straight-alpha sRGB `src` down to `dw` x `dh` in premultiplied linear light. `None` when
/// a side is zero, grows or exceeds [`MAX_SRC`], or when `src` is not `sw * sh` pixels.
pub(super) fn downscale_rgba(sw: u32, sh: u32, src: &[u8], dw: u32, dh: u32) -> Option<Vec<u8>> {
    let fits = |s: u32, d: u32| d > 0 && d <= s && s <= MAX_SRC;
    if !fits(sw, dw) || !fits(sh, dh) || src.len() != sw as usize * sh as usize * 4 {
        return None;
    }
    let (across, down) = (Axis::new(sw, dw), Axis::new(sh, dh));
    let (decode, encode) = (&*DECODE, ENCODE.as_slice());

    // Each source row, premultiplied in linear light, then filtered across.
    let mut row = vec![[0f32; 4]; sw as usize];
    let mut rows = Vec::with_capacity(dw as usize * sh as usize);
    for line in src.chunks_exact(sw as usize * 4) {
        for (out, px) in row.iter_mut().zip(line.chunks_exact(4)) {
            let a = f32::from(px[3]) / 255.0;
            let [r, g, b] = [px[0], px[1], px[2]].map(|v| decode[usize::from(v)] * a);
            *out = [r, g, b, a];
        }
        rows.extend(across.spans.iter().map(|(first, range)| {
            let mut sum = [0f32; 4];
            for (px, w) in row[*first..].iter().zip(&across.weights[range.clone()]) {
                add_weighted(&mut sum, px, *w);
            }
            sum
        }));
    }

    // Down the filtered rows, a whole row at a time, then back to straight 8-bit sRGB.
    let mut out = Vec::with_capacity(dw as usize * dh as usize * 4);
    let mut sums = vec![[0f32; 4]; dw as usize];
    for (first, range) in &down.spans {
        sums.fill([0.0; 4]);
        let filtered = rows[first * dw as usize..].chunks_exact(dw as usize);
        for (line, w) in filtered.zip(&down.weights[range.clone()]) {
            for (sum, px) in sums.iter_mut().zip(line) {
                add_weighted(sum, px, *w);
            }
        }
        out.extend(sums.iter().flat_map(|px| straight_srgb(*px, encode)));
    }
    Some(out)
}

#[inline]
fn add_weighted(sum: &mut [f32; 4], px: &[f32; 4], w: f32) {
    for (s, p) in sum.iter_mut().zip(px) {
        *s += p * w;
    }
}

/// The filter's negative lobes can leave values a little outside `[0, 1]`: they are cut off here.
#[inline]
fn straight_srgb([r, g, b, a]: [f32; 4], encode: &[f32]) -> [u8; 4] {
    let a = a.clamp(0.0, 1.0);
    let alpha = (a * 255.0 + 0.5) as u8;
    if alpha == 0 {
        return [0; 4];
    }
    let [r, g, b] = [r, g, b].map(|c| {
        let at = (c / a).clamp(0.0, 1.0) * ENCODE_STEPS as f32;
        let (low, high) = (encode[at as usize], encode[at as usize + 1]);
        (low + (high - low) * at.fract() + 0.5) as u8
    });
    [r, g, b, alpha]
}

#[cfg(test)]
#[path = "lanczos_tests.rs"]
mod tests;
