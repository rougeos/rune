//! Backdrop blurs inside layers that only move, turn or fade.
//!
//! A layer is drawn into a target of its own before the frame's pass, so a `KIND_BACKDROP_BLUR`
//! inside one used to see only what that layer had drawn so far (CSS's Backdrop Root). For a
//! layer that exists only to fade its contents as one (opacity below 1, a fade transition) or to
//! turn them (`El::rotate_x`, a scale along one axis, `El::perspective`), that leaves a frosted
//! surface showing its tint over the sharp window behind it while it animates, and blurred again
//! once it rests: a window opening or closing loses its material for exactly as long as it moves.
//!
//! Here such a blur reads the window behind its outermost layer instead, as the surface would if
//! it were not in a layer: when the frame's pass reaches that outermost layer, it ends, the part
//! of the window the blurs will read is copied out ([`Renderer::draw_see_through_root`]), and the
//! layer and the layers inside it are drawn then rather than before the pass. At each blur, the
//! copy is drawn into the blur's backdrop under what the layer has drawn so far, through the
//! layers' transforms ([`Renderer::underlay_see_through`]): the backdrop texel at a point of the
//! layer holds the window's pixel that point lands on once the layers composite. So the blur
//! follows the turned shape, and an opacity fades the blurred surface with the rest of the
//! window, as a window fades as one.
//!
//! The decision is taken per frame by the entry point that owns the frame's pass
//! ([`Renderer::begin_see_through`]), only when every outermost layer's split is known to succeed
//! (the same planning the split itself runs), and it lasts for that entry point's call alone.
//! Anywhere else (a caller's pass through [`Renderer::draw_range`], a target that can't be
//! copied, a frame whose copy wasn't prepared) the layers are drawn before the pass as they
//! always were, and the blur reads what its layer has drawn: a fallback that loses the blur,
//! never the layer.
//!
//! Layers that filter or blend what is behind them stay Backdrop Roots, as in CSS: a blur
//! (`El::blur`), an element shader, a mask, a motion or scroll-fade blur, a cache, a cutout hole,
//! a blend mode or a dissolve; so do layers isolated for a drop shadow or by `isolation`, and an
//! outermost layer whose subtree holds anything drawn outside the plain layer passes (the blur
//! atlas, tiles, caches). A layer on the way that draws something of its own before the next
//! layer down the way does too, since the copy holds only the window. The result is exact over an
//! opaque window; over a translucent one, the window shows through the faded layer as well as in
//! the blur. Frames with such a blur are drawn whole (the partial-damage path declines them).
//! On Apple's native Metal backend without the runtime WGSL compiler, whose shaders must all be
//! precompiled, the feature is off.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::plan::Disposition;
use super::*;

/// Uniform slot stride: the largest `min_uniform_buffer_offset_alignment` WebGPU allows.
const SLOT: u64 = 256;
/// Bytes of the underlay's uniform block (six `vec4<f32>`).
const UNDER_BYTES: u64 = 96;
/// Bytes of the copy's uniform block (one `vec4<f32>`).
const COPY_BYTES: u64 = 16;
/// The copy of the window is sized in these steps, so a region that moves makes no texture.
const STEP: u32 = 64;

/// A layer with a backdrop blur that reads the window through its own and its ancestors'
/// transforms.
#[derive(Clone, Copy, Debug)]
pub struct SeenLayer {
    pub layer: usize,
    /// The outermost layer it composites through, the one drawn at its place in the frame.
    pub root: usize,
    /// Row-major 3×3 homography from the layer's device pixels to the window's.
    pub h: [f32; 9],
    pub slot: u32,
}

/// An outermost layer drawn at its place in the frame's pass, after a copy of the window behind it.
#[derive(Clone, Copy, Debug)]
pub struct SeenRoot {
    pub layer: usize,
    /// One past its last descendant in the plan.
    pub end: usize,
    /// The part of the window its blurs read, `[x0, y0, x1, y1]` in device pixels.
    pub read: [u32; 4],
    pub slot: u32,
}

/// The root whose window copy is current, or none.
pub struct Active(AtomicUsize);

impl Default for Active {
    fn default() -> Self { Self(AtomicUsize::new(usize::MAX)) }
}

impl Active {
    pub fn get(&self) -> Option<usize> {
        let v = self.0.load(Ordering::Relaxed);
        (v != usize::MAX).then_some(v)
    }
    pub fn set(&self, v: Option<usize>) { self.0.store(v.unwrap_or(usize::MAX), Ordering::Relaxed); }
}

#[derive(Default)]
pub struct SeeThrough {
    pub layers: Vec<SeenLayer>,
    pub roots: Vec<SeenRoot>,
    /// Per plan index: inside a root's subtree (drawn at the root's place, not before the pass).
    pub deferred: Vec<bool>,
    /// Per plan index: on a blurred layer's way to its root (drawn even when its contents are
    /// unchanged, since what it shows of the window behind it moves).
    pub chain: Vec<bool>,
    /// Set by [`Renderer::begin_see_through`] for one entry point's call, while the roots'
    /// subtrees are left for the frame's pass to draw; restored when its guard drops.
    pub live: AtomicBool,
    /// The root whose window copy the texture holds while its subtree is drawn.
    pub active: Active,
    /// The backdrops this frame's uniforms were written for: the frame's (format, origin) the
    /// copy reads, and the layers' the underlay draws into. Any other backdrop is left alone.
    pub prepared: Option<[(wgpu::TextureFormat, [u32; 2]); 2]>,
    /// A split planned to succeed failed: nothing is deferred until the next release.
    pub broken: AtomicBool,
    pub gpu: Option<Gpu>,
}

pub struct Gpu {
    device: wgpu::Device,
    copy_layout: wgpu::BindGroupLayout,
    /// Plain, and decoding an sRGB-encoded source.
    copy_pipelines: [wgpu::RenderPipeline; 2],
    under_layout: wgpu::BindGroupLayout,
    /// Per backdrop format; one in an 8-bit `Unorm` format encodes to sRGB.
    under: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    slots: usize,
    ext: Option<(wgpu::Texture, wgpu::TextureView)>,
    under_bind: Option<wgpu::BindGroup>,
    scratch: Vec<u8>,
}

/// The window copy holds linear premultiplied colour at 8 bits a channel with sRGB's curve: the
/// precision of the window it copies, at half the memory of a float format.
const EXT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Off on Apple's native Metal backend without a runtime WGSL compiler, which runs only
/// precompiled built-in shaders.
const SHADERS_AVAILABLE: bool =
    !cfg!(all(any(target_os = "macos", target_os = "ios"), feature = "metal-backend", not(feature = "metal-wgsl-compiler")));

/// Restores [`SeeThrough::live`] to what it was when the entry point that set it returns, so an
/// entry point entered inside another's call leaves the outer one's decision as it found it.
pub(crate) struct LiveFrame<'a>(&'a AtomicBool, bool);

impl Drop for LiveFrame<'_> {
    fn drop(&mut self) { self.0.store(self.1, Ordering::Relaxed); }
}

const COPY_WGSL: &str = r#"
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> offset: vec4<f32>;

@vertex fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let points = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(points[index], 0.0, 1.0);
}

fn dec(c: f32) -> f32 { return select(pow((c + 0.055) / 1.055, 2.4), c / 12.92, c <= 0.04045); }

@fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    let p = clamp(vec2<i32>(floor(pos.xy)) + vec2<i32>(offset.xy), vec2(0), size - vec2(1));
    var c = textureLoad(source, p, 0);
    // The source holds sRGB-encoded values (an 8-bit `Unorm` target blended in sRGB): decode.
    if (CONVERT && c.a > 0.0) {
        let rgb = c.rgb / c.a;
        c = vec4(vec3(dec(rgb.r), dec(rgb.g), dec(rgb.b)) * c.a, c.a);
    }
    return c;
}
"#;

const UNDER_WGSL: &str = r#"
struct Under {
    h0: vec4<f32>,
    h1: vec4<f32>,
    h2: vec4<f32>,
    // The copy's corner in the window, then its texture's size.
    ext: vec4<f32>,
    // The backdrop's corner in the window.
    bd: vec4<f32>,
    // The copy's size in the window.
    read: vec4<f32>,
}
@group(0) @binding(0) var ext: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> u: Under;

@vertex fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let points = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(points[index], 0.0, 1.0);
}

fn enc(c: f32) -> f32 { return select(1.055 * pow(c, 1.0 / 2.4) - 0.055, c * 12.92, c <= 0.0031308); }

@fragment fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec3(pos.xy + u.bd.xy, 1.0);
    let w = dot(u.h2.xyz, p);
    if (w <= 1e-6) { return vec4(0.0); }
    var s = vec2(dot(u.h0.xyz, p), dot(u.h1.xyz, p)) / w;
    // Past the copy (the window's edge), its edge repeats, as a blur at the window's edge does.
    s = clamp(s, u.ext.xy + vec2(0.5), u.ext.xy + u.read.xy - vec2(0.5));
    var c = textureSampleLevel(ext, samp, (s - u.ext.xy) / u.ext.zw, 0.0);
    // The copy is linear; a backdrop in an 8-bit `Unorm` format holds sRGB-encoded values.
    if (CONVERT && c.a > 0.0) {
        let rgb = c.rgb / c.a;
        c = vec4(vec3(enc(rgb.r), enc(rgb.g), enc(rgb.b)) * c.a, c.a);
    }
    return c;
}
"#;

/// `source` with its `CONVERT` constant.
fn with_convert(source: &str, convert: bool) -> String {
    format!("const CONVERT: bool = {convert};\n{source}")
}

/// Row-major 3×3 product `a · b` (`b` applied first).
fn mul(a: [f32; 9], b: [f32; 9]) -> [f32; 9] {
    let mut out = [0.0f32; 9];
    for r in 0..3 {
        for c in 0..3 {
            out[r * 3 + c] = a[r * 3] * b[c] + a[r * 3 + 1] * b[3 + c] + a[r * 3 + 2] * b[6 + c];
        }
    }
    out
}

const IDENTITY: [f32; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

/// The bounds of `r` (`[x0, y0, x1, y1]`) through `h`, or `None` if a corner goes behind the eye
/// (the caller then reads the whole window: the visible part of such a region is unbounded).
fn mapped_bounds(h: [f32; 9], r: [f32; 4]) -> Option<[f32; 4]> {
    let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for (x, y) in [(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])] {
        let w = h[6] * x + h[7] * y + h[8];
        if !(w > 1e-6) { return None; }
        let (sx, sy) = ((h[0] * x + h[1] * y + h[2]) / w, (h[3] * x + h[4] * y + h[5]) / w);
        if !(sx.is_finite() && sy.is_finite()) { return None; }
        b = [b[0].min(sx), b[1].min(sy), b[2].max(sx), b[3].max(sy)];
    }
    Some(b)
}

/// Whether a layer that renders into a target of its own only moves, turns or fades its contents
/// (so a blur inside it may read the window behind it).
fn see_through_layer(l: &Layer) -> bool {
    !l.isolated
        && l.drop_shadow.is_none()
        && l.blur <= 0.0
        && !l.blur_atlas
        && l.shader.is_none()
        && l.mask.is_none()
        && l.motion_blur.is_none()
        && l.scroll_fade_blur.is_none()
        && l.cache.is_none()
        && l.blend == Blend::SourceOver
        && l.blend_mode.is_normal()
        && l.hole == [0.0; 4]
        && l.turn.is_none_or(|t| t.is_finite() && !t.is_singular())
}

/// A format whose values the renderer keeps sRGB-encoded (an 8-bit `Unorm` target; `Renderer`
/// blends in sRGB there). The `Srgb` and float formats hold linear values.
fn is_unorm8(f: wgpu::TextureFormat) -> bool {
    matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm)
}

fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

impl Renderer {
    /// The outermost layer a blur in `layer` reads the window through, and the homography from
    /// `layer`'s pixels to the window's; `None` when a layer on the way is a Backdrop Root or is
    /// not drawn into a target of its own.
    fn see_through_chain(&self, layer: usize) -> Option<(usize, [f32; 9])> {
        let plan = &self.layers.plan;
        let mut h = IDENTITY;
        let mut index = layer;
        let mut root = layer;
        let mut below: Option<usize> = None;
        // Something on the way drew before the next layer down. Inside a rendered layer it lands
        // in that layer's target, which the copy doesn't hold; above the outermost one it is in
        // the frame's pass before the copy is made, so it is read.
        let mut drew_before = false;
        loop {
            let l = plan.get(index)?;
            if let Some(b) = below && plan[b].begin != l.begin + 1 { drew_before = true; }
            match self.layers.planner.dispositions.get(index).copied() {
                Some(Disposition::Render { .. }) if self.layers.targets.get(index).is_some_and(Option::is_some) => {
                    if !see_through_layer(l) || drew_before { return None; }
                    if let Some(t) = l.turn { h = mul(t.to_homography(), h); }
                    root = index;
                }
                Some(Disposition::Inline) if l.turn.is_none() => {}
                _ => return None,
            }
            below = Some(index);
            match l.parent {
                Some(p) => index = p,
                None => break,
            }
        }
        (h.iter().all(|v| v.is_finite()) && self.root_subtree_plain(root)).then_some((root, h))
    }

    /// Whether everything in `root`'s subtree is drawn by the layer passes the frame's pass
    /// re-runs for it: no blur atlas (its passes read layer targets at their depth, before the
    /// subtree would be drawn), tiles or caches.
    fn root_subtree_plain(&self, root: usize) -> bool {
        let plan = &self.layers.plan;
        let end = root + 1 + plan[root + 1..].partition_point(|l| l.begin < plan[root].end);
        (root..end).all(|i| {
            !plan[i].blur_atlas
                && matches!(
                    self.layers.planner.dispositions.get(i),
                    Some(Disposition::Render { .. } | Disposition::Inline | Disposition::Skip)
                )
        })
    }

    /// Finds this frame's blurs inside layers that only move, turn or fade (after the layers are
    /// planned, before the backdrops are sized).
    pub(crate) fn plan_see_through(&mut self, (vw, vh): (u32, u32)) {
        let mut layers: Vec<SeenLayer> = std::mem::take(&mut self.layers.see_through.layers);
        let mut roots: Vec<SeenRoot> = std::mem::take(&mut self.layers.see_through.roots);
        layers.clear();
        roots.clear();
        let mut reads: Vec<(usize, [f32; 4])> = Vec::new();
        if SHADERS_AVAILABLE && vw > 0 && vh > 0 && backdrop_blur::hooks::get().is_some() {
            for (at, i) in &self.effects {
                if i.kind() != Some(Kind::BackdropBlur) { continue; }
                let Some((Some(layer), clip)) = self.effect_target(*at) else { continue };
                // What it shows is its rectangle inside its clips; it reads that, out to its reach.
                let shown = [
                    i.rect[0].max(i.clip[0]),
                    i.rect[1].max(i.clip[1]),
                    (i.rect[0] + i.rect[2]).min(i.clip[2]),
                    (i.rect[1] + i.rect[3]).min(i.clip[3]),
                ];
                let shown = clip.map_or(shown, |c| [shown[0].max(c[0]), shown[1].max(c[1]), shown[2].min(c[2]), shown[3].min(c[3])]);
                if !(shown[2] > shown[0] && shown[3] > shown[1]) { continue; }
                let mut visible = *i;
                visible.rect = [shown[0], shown[1], shown[2] - shown[0], shown[3] - shown[1]];
                let Some(plan) = backdrop_blur::plan_region(&visible, (vw, vh)) else { continue };
                let region = plan.region;
                let seen = match layers.iter().find(|s| s.layer == layer) {
                    Some(s) => *s,
                    None => {
                        let Some((root, h)) = self.see_through_chain(layer) else { continue };
                        let s = SeenLayer { layer, root, h, slot: 0 };
                        layers.push(s);
                        s
                    }
                };
                let b = mapped_bounds(seen.h, region).unwrap_or([0.0, 0.0, vw as f32, vh as f32]);
                reads.push((seen.root, b));
            }
        }
        for &(root, b) in &reads {
            let edge = |v: f32, max: u32| v.clamp(0.0, max as f32);
            let r = [
                edge((b[0] - 2.0).floor(), vw) as u32,
                edge((b[1] - 2.0).floor(), vh) as u32,
                edge((b[2] + 2.0).ceil(), vw) as u32,
                edge((b[3] + 2.0).ceil(), vh) as u32,
            ];
            match roots.iter_mut().find(|s| s.layer == root) {
                Some(s) => s.read = union(s.read, r),
                None => {
                    let begin_end = self.layers.plan[root].end;
                    let end = root + 1 + self.layers.plan[root + 1..].partition_point(|l| l.begin < begin_end);
                    roots.push(SeenRoot { layer: root, end, read: r, slot: 0 });
                }
            }
        }
        roots.retain(|r| r.read[2] > r.read[0] && r.read[3] > r.read[1]);
        layers.retain(|s| roots.iter().any(|r| r.layer == s.root));
        let n = self.layers.plan.len();
        let st = &mut self.layers.see_through;
        st.deferred.clear();
        st.chain.clear();
        if !roots.is_empty() {
            st.deferred.resize(n, false);
            st.chain.resize(n, false);
            for (k, r) in roots.iter_mut().enumerate() {
                r.slot = k as u32;
                for d in &mut st.deferred[r.layer..r.end] { *d = true; }
            }
            for (k, s) in layers.iter_mut().enumerate() {
                s.slot = (roots.len() + k) as u32;
                let mut index = s.layer;
                loop {
                    st.chain[index] = true;
                    if index == s.root { break; }
                    match self.layers.plan[index].parent {
                        Some(p) => index = p,
                        None => break,
                    }
                }
            }
        }
        // The window copy is kept only while such a blur is drawn: an animation's frames reuse it,
        // and a window at rest gives it back.
        if roots.is_empty() && let Some(gpu) = st.gpu.as_mut() {
            gpu.ext = None;
            gpu.under_bind = None;
        }
        st.layers = layers;
        st.roots = roots;
    }

    /// The window region the frame's backdrop copies must also hold, for the roots' reads.
    pub(crate) fn see_through_reads(&self) -> Option<[u32; 4]> {
        self.layers.see_through.roots.iter().map(|r| r.read).reduce(union)
    }

    /// Makes the pipelines, the window copy's texture and this frame's uniforms (after the
    /// backdrops are sized). A frame whose copy can't be made keeps its layers drawn before the pass.
    pub(crate) fn prepare_see_through_gpu(&mut self, device: &wgpu::Device, staging: &rune_staging::Staging) {
        self.layers.see_through.prepared = None;
        if self.layers.see_through.roots.is_empty() { return; }
        let layer_fmt = self.layer_format();
        let main_format = self.format;
        let main_bd = self.backdrops.iter().find(|b| b.format == main_format).map(|b| b.origin);
        let layer_bd = self.backdrops.iter().find(|b| b.format == layer_fmt).map(|b| b.origin);
        let limits = device.limits();
        let st = &mut self.layers.see_through;
        let need = st.roots.iter().fold([1u32, 1u32], |a, r| [a[0].max(r.read[2] - r.read[0]), a[1].max(r.read[3] - r.read[1])]);
        let max = limits.max_texture_dimension_2d;
        let slots = st.roots.len() + st.layers.len();
        let fits_device = need[0] <= max && need[1] <= max && (slots as u64).next_power_of_two().max(4) * SLOT <= limits.max_buffer_size.min(u32::MAX as u64);
        let (Some(main_bd), Some(layer_bd), true) = (main_bd, layer_bd, fits_device) else {
            st.clear_frame();
            return;
        };
        st.prepared = Some([(main_format, main_bd), (layer_fmt, layer_bd)]);
        let gpu = st.gpu.get_or_insert_with(|| Gpu::new(device));
        gpu.ensure_under(layer_fmt);
        // Sized in steps (so a region that moves makes no texture), within the device's limit.
        let need = need.map(|v| v.next_multiple_of(STEP).min(max));
        let have = gpu.ext.as_ref().map(|(t, _)| [t.width(), t.height()]);
        let fits = have.is_some_and(|h| h[0] >= need[0] && h[1] >= need[1] && (h[0] as u64 * h[1] as u64) <= (need[0] as u64 * need[1] as u64) * 4);
        if !fits {
            gpu.ext = None;
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("see-through window copy"),
                size: wgpu::Extent3d { width: need[0], height: need[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: EXT_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            gpu.ext = Some((texture, view));
            gpu.under_bind = None;
        }
        if gpu.slots < slots {
            gpu.slots = slots.next_power_of_two().max(4);
            gpu.uniforms = Gpu::uniforms(device, gpu.slots);
            gpu.under_bind = None;
        }
        let ext_size = gpu.ext.as_ref().map_or([1, 1], |(t, _)| [t.width(), t.height()]);
        if gpu.under_bind.is_none() {
            let (_, ext_view) = gpu.ext.as_ref().unwrap();
            gpu.under_bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("see-through underlay"),
                layout: &gpu.under_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(ext_view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&gpu.sampler) },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &gpu.uniforms,
                            offset: 0,
                            size: std::num::NonZeroU64::new(UNDER_BYTES),
                        }),
                    },
                ],
            }));
        }
        gpu.scratch.clear();
        gpu.scratch.resize(slots * SLOT as usize, 0);
        for r in &st.roots {
            let at = r.slot as usize * SLOT as usize;
            let v = [r.read[0] as f32 - main_bd[0] as f32, r.read[1] as f32 - main_bd[1] as f32, 0.0, 0.0];
            gpu.scratch[at..at + COPY_BYTES as usize].copy_from_slice(bytemuck::cast_slice(&v));
        }
        for s in &st.layers {
            let Some(r) = st.roots.iter().find(|r| r.layer == s.root) else { continue };
            let h = s.h;
            let v: [f32; 24] = [
                h[0], h[1], h[2], 0.0,
                h[3], h[4], h[5], 0.0,
                h[6], h[7], h[8], 0.0,
                r.read[0] as f32, r.read[1] as f32, ext_size[0] as f32, ext_size[1] as f32,
                layer_bd[0] as f32, layer_bd[1] as f32, 0.0, 0.0,
                (r.read[2] - r.read[0]) as f32, (r.read[3] - r.read[1]) as f32, 0.0, 0.0,
            ];
            let at = s.slot as usize * SLOT as usize;
            gpu.scratch[at..at + UNDER_BYTES as usize].copy_from_slice(bytemuck::cast_slice(&v));
        }
        staging.write_buffer(&gpu.uniforms, 0, &gpu.scratch);
    }

    /// Called by an entry point that owns the frame's pass, drawing into `view` in `format`, before
    /// it encodes the layers: leaves the roots' subtrees for that pass to draw when every root's
    /// split is known to succeed, for as long as the returned guard lives. Otherwise every layer
    /// is drawn before the pass, as without this module.
    pub(crate) fn begin_see_through(&self, view: &wgpu::TextureView, format: wgpu::TextureFormat) -> LiveFrame<'_> {
        let st = &self.layers.see_through;
        let ready = !st.roots.is_empty()
            && !st.broken.load(Ordering::Relaxed)
            // The split hands over the frame's backdrop of `format`: the one the copy was planned for.
            && st.prepared.is_some_and(|[(f, _), _]| f == format)
            && st.gpu.as_ref().is_some_and(|g| {
                g.ext.is_some() && g.under_bind.is_some() && g.under.iter().any(|(f, _)| *f == self.layer_format())
            });
        let (origin, size) = self.target_frame(None);
        let live = ready
            && st.roots.iter().all(|r| {
                let read = [[r.read[0] as f32, r.read[1] as f32, r.read[2] as f32, r.read[3] as f32]];
                pass::can_split_from(self, view.texture(), format, origin, size, Some(&read))
            });
        LiveFrame(&st.live, st.live.swap(live, Ordering::Relaxed))
    }

    /// Whether the layer at `index` is in a root's subtree, drawn at the root's place in the
    /// frame's pass in this entry point's call.
    #[inline]
    pub(crate) fn is_deferred(&self, index: usize) -> bool {
        self.layers.see_through.live.load(Ordering::Relaxed) && self.layers.see_through.deferred.get(index).copied().unwrap_or(false)
    }

    /// Whether the layer at `index` is a root to draw here, in the frame's pass.
    #[inline]
    pub(crate) fn is_see_through_root(&self, index: usize) -> bool {
        self.is_deferred(index) && self.layers.see_through.roots.iter().any(|r| r.layer == index)
    }

    /// In the frame's pass, at a root's place: ends the pass, copies the window its blurs read and
    /// draws the root's subtree into its targets, then re-opens the pass for its composite.
    pub(crate) fn draw_see_through_root(
        &self,
        pass: &mut ActivePass<'_, '_>,
        format: wgpu::TextureFormat,
        index: usize,
        hook: &mut EffectBackdropHook<'_>,
    ) {
        let st = &self.layers.see_through;
        let Some(root) = st.roots.iter().find(|r| r.layer == index).copied() else { return };
        let Some(gpu) = st.gpu.as_ref() else { return };
        let (origin, size) = self.target_frame(None);
        let read = [[root.read[0] as f32, root.read[1] as f32, root.read[2] as f32, root.read[3] as f32]];
        let done = pass.split_raw(self, format, origin, size, false, Some(&read), |encoder, bd| {
            // Only into the backdrop the copy's uniforms were written for; otherwise the blurs
            // read their layer alone, and the layers are drawn all the same.
            if st.prepared.is_some_and(|[main, _]| main == (bd.format, bd.origin)) && gpu.copy(encoder, bd, root) {
                st.active.set(Some(index));
            }
            self.frame_draw_counters.add_pass();
            self.encode_layers_loop(encoder, None, hook, None, Some((root.layer, root.end)));
            st.active.set(None);
        });
        // `begin_see_through` ran the split's own planning on this target before deferring, so
        // this is not expected. If it happens, the subtree wasn't drawn this frame: defer nothing
        // more until the next release, so it is drawn from the next frame on.
        if done.is_none() && !st.broken.swap(true, Ordering::Relaxed) {
            eprintln!("[rune gpu] see-through: the frame's pass could not split at layer {index}; layers are drawn before the pass until the window rests");
        }
    }

    /// At a blur inside a layer whose root's window copy is current: draws the window, through
    /// the layers' transforms, into the blur's backdrop under what the layer has drawn so far,
    /// once over the union of the regions the blurs read.
    pub(crate) fn underlay_see_through(&self, encoder: &mut wgpu::CommandEncoder, bd: &Backdrop, layer: usize, regions: &[[f32; 4]]) {
        let st = &self.layers.see_through;
        let Some(root) = st.active.get() else { return };
        let Some(seen) = st.layers.iter().find(|s| s.layer == layer && s.root == root) else { return };
        let Some(gpu) = st.gpu.as_ref() else { return };
        if !st.prepared.is_some_and(|[_, under]| under == (bd.format, bd.origin)) { return; }
        let Some((_, pipeline)) = gpu.under.iter().find(|(f, _)| *f == bd.format) else { return };
        let Some(bind) = gpu.under_bind.as_ref() else { return };
        let (w, h) = (bd.texture.width(), bd.texture.height());
        let o = [bd.origin[0] as f32, bd.origin[1] as f32];
        let Some(r) = regions.iter().copied().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]) else { return };
        let x0 = (r[0].floor() - o[0]).clamp(0.0, w as f32) as u32;
        let y0 = (r[1].floor() - o[1]).clamp(0.0, h as f32) as u32;
        let x1 = (r[2].ceil() - o[0]).clamp(0.0, w as f32) as u32;
        let y1 = (r[3].ceil() - o[1]).clamp(0.0, h as f32) as u32;
        if x1 <= x0 || y1 <= y0 { return; }
        self.frame_draw_counters.add_pass();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("see-through underlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &bd.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bind, &[(seen.slot as u64 * SLOT) as u32]);
        pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
        self.frame_draw_counters.add_draws(1);
        pass.draw(0..3, 0..1);
    }

    /// Bytes the window copy holds (counted with the backdrop copies).
    pub(crate) fn see_through_bytes(&self) -> u64 {
        self.layers.see_through.gpu.as_ref().and_then(|g| g.ext.as_ref()).map_or(0, |(t, _)| crate::residency::texture_logical_bytes(t))
    }
}

impl SeeThrough {
    /// Forgets this frame's roots: every layer is drawn before the pass.
    fn clear_frame(&mut self) {
        self.prepared = None;
        self.roots.clear();
        self.layers.clear();
        self.deferred.clear();
        self.chain.clear();
    }

    /// Gives back the window copy where the other backdrop copies are given back (a window at
    /// rest, hidden or parked), and with `all` the pipelines too. The next frame with such a blur
    /// makes them again.
    pub(crate) fn release(&mut self, all: bool) {
        self.clear_frame();
        self.broken.store(false, Ordering::Relaxed);
        if all {
            self.gpu = None;
        } else if let Some(gpu) = self.gpu.as_mut() {
            gpu.ext = None;
            gpu.under_bind = None;
        }
    }
}

impl Gpu {
    fn uniforms(device: &wgpu::Device, slots: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("see-through uniforms"),
            size: slots as u64 * SLOT,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn new(device: &wgpu::Device) -> Self {
        let uniform = |binding: u32, size: u64| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(size),
            },
            count: None,
        };
        let texture = |binding: u32, filterable: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let copy_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("see-through copy"),
            entries: &[texture(0, false), uniform(1, COPY_BYTES)],
        });
        let under_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("see-through underlay"),
            entries: &[
                texture(0, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                uniform(2, UNDER_BYTES),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("see-through copy"),
            bind_group_layouts: &[Some(&copy_layout)],
            immediate_size: 0,
        });
        let copy_pipeline = |convert: bool| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("see-through copy"),
                source: wgpu::ShaderSource::Wgsl(with_convert(COPY_WGSL, convert).into()),
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("see-through copy"),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: EXT_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let copy_pipelines = [copy_pipeline(false), copy_pipeline(true)];
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("see-through"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            device: device.clone(),
            copy_layout,
            copy_pipelines,
            under_layout,
            under: Vec::new(),
            sampler,
            uniforms: Self::uniforms(device, 4),
            slots: 4,
            ext: None,
            under_bind: None,
            scratch: Vec::new(),
        }
    }

    fn ensure_under(&mut self, format: wgpu::TextureFormat) {
        if self.under.iter().any(|(f, _)| *f == format) { return; }
        let device = &self.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("see-through underlay"),
            source: wgpu::ShaderSource::Wgsl(with_convert(UNDER_WGSL, is_unorm8(format)).into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("see-through underlay"),
            bind_group_layouts: &[Some(&self.under_layout)],
            immediate_size: 0,
        });
        // Under what the layer has drawn so far: `src · (1 − dst.a) + dst`.
        let under = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("see-through underlay"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState { color: under, alpha: under }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        self.under.push((format, pipeline));
    }

    /// Copies the window region `root` reads out of the frame's backdrop copy `bd` into the
    /// texture its blurs sample, as linear colour whatever `bd`'s format.
    fn copy(&self, encoder: &mut wgpu::CommandEncoder, bd: &Backdrop, root: SeenRoot) -> bool {
        let Some((_, ext_view)) = self.ext.as_ref() else { return false };
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("see-through copy"),
            layout: &self.copy_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&bd.view) },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniforms,
                        offset: 0,
                        size: std::num::NonZeroU64::new(COPY_BYTES),
                    }),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("see-through copy"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ext_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.copy_pipelines[usize::from(is_unorm8(bd.format))]);
        pass.set_bind_group(0, &bind, &[(root.slot as u64 * SLOT) as u32]);
        pass.set_scissor_rect(0, 0, root.read[2] - root.read[0], root.read[3] - root.read[1]);
        pass.draw(0..3, 0..1);
        true
    }
}
