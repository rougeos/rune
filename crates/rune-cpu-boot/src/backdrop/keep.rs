//! A backdrop blur's result kept across frames. A record whose geometry is unchanged, over window
//! pixels that are byte for byte the ones it last blurred, takes its last result instead of
//! running the pyramid again: the pyramid is a pure function of those pixels and that geometry, so
//! the result is bit-identical. A record that moves costs one comparison of its geometry: its
//! pixels are kept only once it has stood still for a frame.

use super::{Blurred, Level, Record};

/// Results kept at most.
const MAX_ENTRIES: usize = 8;
/// Bytes kept at most, the sampled pixels and the results together.
const MAX_BYTES: usize = 48 * 1024 * 1024;

/// `RUNE_CPU_BLUR_KEEP=0` blurs every record every frame, as before: for comparing the two.
static ON: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("RUNE_CPU_BLUR_KEEP").is_none_or(|v| v != "0"));

/// What the pyramid depends on beside the pixels: the record's plan and the viewport.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    levels: usize,
    share: u32,
    region: [u32; 4],
    origin: [u32; 2],
    size: [u32; 2],
    viewport: (u32, u32),
}

impl Key {
    pub(super) fn of(rec: &Record, viewport: (u32, u32)) -> Self {
        Key {
            levels: rec.levels,
            share: rec.share.to_bits(),
            region: rec.region.map(f32::to_bits),
            origin: rec.origin.map(f32::to_bits),
            size: rec.size,
            viewport,
        }
    }
}

/// The window pixels a record's first down pass reads: its region, widened by the bilinear taps'
/// reach (one pixel each way), inside the viewport. `[x0, y0, x1, y1)`.
pub(super) fn sampled(rec: &Record, viewport: (u32, u32)) -> [u32; 4] {
    let lo = |v: f32, n: u32| ((v.floor() as i64 - 1).clamp(0, n as i64)) as u32;
    let hi = |v: f32, n: u32| ((v.ceil() as i64 + 1).clamp(0, n as i64)) as u32;
    [lo(rec.region[0], viewport.0), lo(rec.region[1], viewport.1), hi(rec.region[2], viewport.0), hi(rec.region[3], viewport.1)]
}

/// The window's 4-byte pixels, `stride` bytes a row.
#[derive(Clone, Copy)]
pub(crate) struct Window<'a> {
    pub(crate) px: &'a [u8],
    pub(crate) stride: usize,
}

impl Window<'_> {
    fn row(&self, r: [u32; 4], y: u32) -> &[u8] {
        let at = y as usize * self.stride;
        &self.px[at + r[0] as usize * 4..at + r[2] as usize * 4]
    }
}

struct Kept {
    key: Key,
    rect: [u32; 4],
    /// The sampled pixels, row after row.
    input: Vec<u8>,
    blurred: Blurred,
    /// The frame it was last used in.
    used: u64,
}

impl Kept {
    fn bytes(&self) -> usize {
        self.input.capacity() + self.blurred.up.px.capacity() * std::mem::size_of::<[u16; 4]>()
    }

    fn same_pixels(&self, w: Window<'_>) -> bool {
        let rw = (self.rect[2] - self.rect[0]) as usize * 4;
        (self.rect[1]..self.rect[3]).enumerate().all(|(i, y)| w.row(self.rect, y) == &self.input[i * rw..(i + 1) * rw])
    }
}

#[derive(Default)]
pub(super) struct Keep {
    entries: Vec<Kept>,
    /// Geometries blurred last frame, and this frame, with nothing kept for them yet.
    seen_before: Vec<Key>,
    seen_now: Vec<Key>,
    frame: u64,
    /// Since the last trim.
    used_since_trim: bool,
}

/// What [`Keep::find`] found.
pub(super) enum Found {
    /// The result for these pixels, copied into the slot.
    Kept,
    /// Not kept: blur, then call [`Keep::store`] if `store`.
    Blur { store: bool },
}

impl Keep {
    pub(super) fn begin_frame(&mut self) {
        self.frame += 1;
        self.seen_before = std::mem::take(&mut self.seen_now);
    }

    /// Looks for `key` over `w`'s pixels; on a hit, copies the kept result into `out`.
    pub(super) fn find(&mut self, key: Key, rect: [u32; 4], w: Window<'_>, out: &mut Blurred) -> Found {
        if !*ON {
            return Found::Blur { store: false };
        }
        self.used_since_trim = true;
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key && e.rect == rect) {
            e.used = self.frame;
            if e.same_pixels(w) {
                copy(&mut out.up, &e.blurred.up);
                out.place = e.blurred.place;
                return Found::Kept;
            }
            return Found::Blur { store: true };
        }
        // A record that stood still since last frame is worth keeping; one that moves is not.
        let store = self.seen_before.contains(&key);
        if !store && !self.seen_now.contains(&key) {
            self.seen_now.push(key);
        }
        Found::Blur { store }
    }

    /// Keeps `blurred`, the result for `key` over `w`'s pixels in `rect`.
    pub(super) fn store(&mut self, key: Key, rect: [u32; 4], w: Window<'_>, blurred: &Blurred) {
        let i = match self.entries.iter().position(|e| e.key == key && e.rect == rect) {
            Some(i) => i,
            None => {
                if self.entries.len() == MAX_ENTRIES {
                    self.evict_oldest();
                }
                self.entries.push(Kept { key, rect, input: Vec::new(), blurred: Blurred::default(), used: self.frame });
                self.entries.len() - 1
            }
        };
        let e = &mut self.entries[i];
        e.used = self.frame;
        e.input.clear();
        for y in rect[1]..rect[3] {
            e.input.extend_from_slice(w.row(rect, y));
        }
        copy(&mut e.blurred.up, &blurred.up);
        e.blurred.place = blurred.place;
        while self.bytes() > MAX_BYTES && self.entries.len() > 1 {
            self.evict_oldest();
        }
        if self.bytes() > MAX_BYTES {
            self.release_all();
        }
    }

    fn evict_oldest(&mut self) {
        if let Some(i) = self.entries.iter().enumerate().min_by_key(|(_, e)| e.used).map(|(i, _)| i) {
            self.entries.swap_remove(i);
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.entries.iter().map(Kept::bytes).sum::<usize>() + self.entries.capacity() * std::mem::size_of::<Kept>()
    }

    #[cfg_attr(
        not(any(target_os = "windows", target_os = "linux", target_os = "macos", test)),
        allow(dead_code)
    )]
    /// The periodic trim: drops everything when no blur ran since the last one, else the results
    /// not used since the last frame.
    pub(super) fn trim_unused(&mut self) {
        if !self.used_since_trim {
            self.release_all();
            return;
        }
        self.used_since_trim = false;
        let frame = self.frame;
        self.entries.retain(|e| e.used + 1 >= frame);
        self.entries.shrink_to_fit();
    }

    pub(super) fn release_all(&mut self) {
        self.entries = Vec::new();
        self.seen_before = Vec::new();
        self.seen_now = Vec::new();
        self.used_since_trim = false;
    }
}

fn copy(dst: &mut Level, src: &Level) {
    dst.w = src.w;
    dst.h = src.h;
    dst.px.clone_from(&src.px);
    dst.peak_px = dst.peak_px.max(dst.px.len());
}
