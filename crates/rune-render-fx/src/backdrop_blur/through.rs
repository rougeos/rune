//! What is behind a layer that fades or moves, blurred where a backdrop blur inside that layer is.
//!
//! A `Kind::BackdropBlur` inside a layer drawn into a target of its own (an ancestor below full
//! opacity, a turn, a scale along one axis) reads what that layer has drawn so far, CSS's Backdrop
//! Root. Behind the chrome of a window that opens or closes, that is nothing: its blur would be
//! gone for exactly as long as the window moves.
//!
//! So, just before such a layer is laid down, the pass splits as it does for any blur, and what is
//! behind the layer is blurred there first, in the blur's own shape and through the layer's own
//! transform. The layer itself is drawn as it always was, and laid down on top. With `o` the
//! layer's opacity (its clip's coverage in it), `t` its own coverage at a pixel, `i` the opacities
//! between it and the blur and `a` the blur's coverage, what is behind is replaced by its blur by
//! `o a (i - t) / (1 - o t)`. The layer then lets `1 - o t` through, so that `o a (i - t)` of the
//! pixel is the blur: `o i` times what a blur leaves under what is drawn over it. A layer that
//! fades is then, at every pixel, that much of the picture it has at rest.
//!
//! When the pass can't split (a caller's own pass, a target that can't be copied), nothing is drawn
//! here and the blur reads its layer alone.

use std::mem::size_of;
use std::sync::OnceLock;

use rune_paint::{homography_bounds_f64, invert_homography_3x3};

use super::plan::{MAX_BATCH_MEMBERS, PackedTile, pack_batch, single_batch_item};
use super::*;
use crate::layers::plan::{Disposition, Layer};
use crate::layers::{Layers, LayersFxSlotExt as _};

/// `PreparedInput::at` and `Record::at` of what is drawn behind a layer: it has no place of its own
/// in the instance stream, and sorts after everything that has one.
pub const THROUGH_AT: u32 = u32::MAX;

const IDENTITY: [f64; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

/// One backdrop blur drawn behind one of the layers around it.
#[derive(Clone, Copy, Debug)]
pub struct Through {
    /// The layer it is drawn behind, in `Layers::plan`.
    pub layer: usize,
    /// The pass the layer is laid down in: `None` for the frame's own.
    pub target: Option<usize>,
    /// The blur's own record.
    pub at: u32,
    /// The blur's shape in that pass, inside its clips: `[x0, y0, x1, y1]`.
    pub bounds: [f32; 4],
    pub plan: Plan,
    /// The blur's place from the pass's, and the layer's from the pass's: row-major homographies.
    to_blur: [f32; 9],
    to_layer: [f32; 9],
    /// The layer's target in the layer's own pixels: `[x, y, w, h]`.
    held: [f32; 4],
    /// The clips between the blur's own and the layer, in the blur's own pixels.
    clip: [f32; 4],
    /// The clip and fade the layer is laid down with (`Layer::clip`, `Layer::fade`).
    layer_clip: ([f32; 4], [u32; 4]),
    /// The blur's own opacity.
    strength: f32,
    /// The opacities of the layers between the blur and the layer.
    inner: f32,
    /// The layer's own.
    opacity: f32,
}

/// Whether all `l` does to what is inside it is to fade it, move it and clip it, so that a blur
/// inside it means what is behind it.
fn only_fades_or_moves(l: &Layer) -> bool {
    l.opacity > 0.0
        && l.opacity <= 1.0
        && l.blend == Blend::SourceOver
        && l.blend_mode.is_normal()
        && !l.isolated
        && !l.mips
        && l.blur == 0.0
        && !l.blur_atlas
        && l.shader.is_none()
        && l.mask.is_none()
        && l.motion_blur.is_none()
        && l.scroll_fade_blur.is_none()
        && l.drop_shadow.is_none()
        && l.fade_stops.is_none()
        && l.cache.is_none()
        && l.hole == [0.0; 4]
}

fn mul(a: [f64; 9], b: [f64; 9]) -> [f64; 9] {
    std::array::from_fn(|i| {
        let (r, c) = (i / 3 * 3, i % 3);
        a[r] * b[c] + a[r + 1] * b[c + 3] + a[r + 2] * b[c + 6]
    })
}

fn meet(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn empty(r: [f32; 4]) -> bool {
    !(r[2] > r[0] && r[3] > r[1])
}

/// The clips met between a blur and the pass a layer around it is laid down in, in that pass's own
/// pixels: a square one, and one with corners or a fade.
#[derive(Clone, Copy)]
struct Clips {
    square: [f32; 4],
    soft: Option<([f32; 4], [u32; 4])>,
}

impl Clips {
    const NONE: Self = Self { square: NO_CLIP, soft: None };

    /// Adds a layer's clip. `None` when it can't be said together with those before it.
    fn with(mut self, l: &Layer) -> Option<Self> {
        if rune_paint::is_scissor_clip(l.clip, l.fade) {
            self.square = meet(self.square, l.clip);
        } else if *self.soft.get_or_insert((l.clip, l.fade)) != (l.clip, l.fade) {
            return None;
        }
        Some(self)
    }

    fn bounds(self) -> [f32; 4] {
        self.soft.map_or(self.square, |(clip, _)| meet(self.square, clip))
    }
}

/// Calls `each` for every layer around the blur `blur` at `at` that it is to be drawn behind, the
/// innermost first. Nothing for a blur no layer isolates, which reads the frame itself.
pub fn each_through(layers: &Layers, at: u32, blur: &Instance, viewport: (u32, u32), mut each: impl FnMut(Through)) {
    let mut next = layers.plan.iter().rposition(|l| at > l.begin && at < l.end);
    let r = blur.rect;
    let own = meet([r[0], r[1], r[0] + r[2], r[1] + r[3]], blur.clip);
    // The blur's place in the pass the walk has reached, and the clips on the way: `clip` in the
    // blur's own pixels, `clips` in the pass's.
    let (mut to_pass, mut clip, mut clips, mut inner) = (IDENTITY, NO_CLIP, Clips::NONE, 1.0);
    // What is found for a layer waits here for the pass that layer is laid down in.
    let mut found: Option<Through> = None;
    while let Some(index) = next {
        let l = &layers.plan[index];
        next = l.parent;
        match layers.planner.dispositions.get(index) {
            // Its clip, always a square one, is the pass's scissor when a layer inside it is laid
            // down, and cuts what is found further out.
            Some(Disposition::Inline) => clips.square = meet(clips.square, l.clip),
            Some(Disposition::Render { rect, cache: None }) if layers.targets[index].is_some() => {
                if let Some(mut t) = found.take() {
                    t.target = Some(index);
                    each(t);
                }
                if !(blur.fill[3] > 0.0) || !only_fades_or_moves(l) {
                    return;
                }
                let turn = l.turn.map_or(IDENTITY, |t| t.to_homography().map(f64::from));
                if turn != IDENTITY {
                    // The clips so far turn with the layer. In the blur's own pixels they stay
                    // upright; further out they matter only where they cut the blur.
                    let reached = homography_bounds_f64(meet(own, clip), to_pass);
                    if clips.soft.is_none() && to_pass == IDENTITY {
                        clip = clips.square;
                    } else if clips.soft.is_some() || reached.is_none_or(|b| meet(b, clips.square) != b) {
                        return;
                    }
                    clips = Clips::NONE;
                }
                let Some(c) = clips.with(l) else { return };
                clips = c;
                let whole = mul(turn, to_pass);
                let edges = meet(own, clip);
                let inverse = |m: [f64; 9]| invert_homography_3x3(m.map(|v| v as f32)).map(|m| m.map(|v| v as f32));
                let (Some(to_blur), Some(to_layer)) = (inverse(whole), inverse(turn)) else { return };
                let bounds = if empty(edges) { None } else { homography_bounds_f64(edges, whole) };
                let bounds = bounds
                    .map(|b| meet(meet(b, clips.bounds()), [0.0, 0.0, viewport.0 as f32, viewport.1 as f32]))
                    .filter(|b| !empty(*b));
                if let Some(bounds) = bounds {
                    let mut read = *blur;
                    read.rect = [bounds[0], bounds[1], bounds[2] - bounds[0], bounds[3] - bounds[1]];
                    found = plan_region(&read, viewport).map(|plan| Through {
                        layer: index, target: None, at, bounds, plan, to_blur, to_layer, held: *rect, clip,
                        layer_clip: clips.soft.unwrap_or((NO_CLIP, [0; 4])),
                        strength: blur.fill[3], inner, opacity: l.opacity,
                    });
                }
                inner *= l.opacity;
                to_pass = whole;
            }
            // Nothing is laid down here from its own target this frame, or it is kept from another.
            _ => return,
        }
    }
    if let Some(t) = found {
        each(t);
    }
}

/// Whether anything is drawn between the instances `from` and `to` but blurs, which draw nothing
/// over nothing.
pub fn draws_between(instances: &[Instance], surfaces: &[u32], from: u32, to: u32) -> bool {
    surfaces.iter().any(|&before| before > from && before <= to)
        || instances.get(from as usize + 1..to as usize).is_none_or(|between| {
            between
                .iter()
                .any(|i| !matches!(i.kind(), Some(Kind::Layer | Kind::LayerEnd | Kind::BackdropBlur)))
        })
}

/// Groups what is drawn behind each layer into batches, all of one layer's blurs in one split
/// where they fit. `throughs` is sorted by layer, and its first is input `first`.
pub fn plan_groups(throughs: &[Through], first: usize, mut need: [u32; 2], max_dim: u32, max_area: u64, out: &mut Vec<plan::BatchGroup>) {
    let mut start = 0;
    while start < throughs.len() {
        let layer = throughs[start].layer;
        let len = throughs[start..].iter().take(MAX_BATCH_MEMBERS).take_while(|t| t.layer == layer).count();
        let plans: Vec<Plan> = throughs[start..start + len].iter().map(|t| t.plan).collect();
        for p in &plans {
            need = [need[0].max(p.size[0]), need[1].max(p.size[1])];
        }
        if let Some(packed) = pack_batch(&plans, need, max_dim, max_area) {
            out.push(plan::BatchGroup {
                members: (first + start..first + start + len).collect(),
                tiles: packed.tiles,
                total_size: packed.total_size,
            });
        } else {
            out.extend(plans.iter().enumerate().map(|(k, p)| plan::BatchGroup {
                members: single_batch_item(first + start + k),
                tiles: single_batch_item(PackedTile { origin: p.origin, tile_origin: [0, 0], tile_size: p.size }),
                total_size: p.size,
            }));
        }
        start += len;
    }
}

/// The shader's uniforms: see `WGSL`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Uniform {
    place: [f32; 4],
    /// Beside the rows: the opacities inside the layer, the layer's own, and 1 when the matrix
    /// below is applied.
    to_blur: [[f32; 4]; 3],
    /// Beside the first row: the blur's own opacity.
    to_layer: [[f32; 4]; 3],
    held: [f32; 4],
    clip: [f32; 4],
    layer_clip: [f32; 4],
    layer_fade: [u32; 4],
    rows: [[f32; 4]; 4],
    bias: [f32; 4],
}

const _: () = assert!(size_of::<Uniform>() == 256 && size_of::<Uniform>() <= SLOT as usize);
crate::pod::impl_pod_zeroable!(Uniform {
    place: [f32; 4], to_blur: [[f32; 4]; 3], to_layer: [[f32; 4]; 3], held: [f32; 4], clip: [f32; 4],
    layer_clip: [f32; 4], layer_fade: [u32; 4], rows: [[f32; 4]; 4], bias: [f32; 4]
});

impl Uniform {
    /// `place` is where the pyramid sits in the pass; `matrix` is the blur's own color filter.
    pub fn new(t: &Through, place: [f32; 4], matrix: Option<rune_core::ColorMatrix>) -> Self {
        let rows = |m: [f32; 9], w: [f32; 3]| [[m[0], m[1], m[2], w[0]], [m[3], m[4], m[5], w[1]], [m[6], m[7], m[8], w[2]]];
        let m = matrix.map_or([0.0; 20], |m| m.to_array());
        Self {
            place,
            to_blur: rows(t.to_blur, [t.inner, t.opacity, if matrix.is_some() { 1.0 } else { 0.0 }]),
            to_layer: rows(t.to_layer, [t.strength, 0.0, 0.0]),
            held: t.held,
            clip: t.clip,
            layer_clip: t.layer_clip.0,
            layer_fade: t.layer_clip.1,
            rows: std::array::from_fn(|r| std::array::from_fn(|c| m[r * 5 + c])),
            bias: std::array::from_fn(|r| m[r * 5 + 4]),
        }
    }
}

/// Appended to `clip.wgsl`. Group 0 is the layer's own composite: its picture, in the pass it is
/// laid down in. The instance is the blur's record, so the shape is the one it has at rest.
pub const WGSL: &str = r#"
struct Globals {
    viewport: vec2<f32>,
    pad: vec2<f32>,
    flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(2) var layer: texture_2d<f32>;
@group(0) @binding(3) var<uniform> projection: vec4<f32>;
@group(1) @binding(0) var blurred: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;

struct Through {
    place: vec4<f32>,
    to_blur: array<vec4<f32>, 3>,
    to_layer: array<vec4<f32>, 3>,
    held: vec4<f32>,
    clip: vec4<f32>,
    layer_clip: vec4<f32>,
    layer_fade: vec4<u32>,
    rows: array<vec4<f32>, 4>,
    bias: vec4<f32>,
};
@group(1) @binding(2) var<uniform> u: Through;

struct In {
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) radii: vec4<f32>,
    @location(6) clip: vec4<f32>,
    @location(7) fade: vec4<u32>,
};

struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) rect: vec4<f32>,
    @location(1) @interpolate(flat) radii: vec4<f32>,
    @location(2) @interpolate(flat) clip: vec4<f32>,
    @location(3) @interpolate(flat) fade: vec4<u32>,
};

// The whole pass: the scissor is the shape's bounds.
@vertex
fn vs(i: In) -> Out {
    var o: Out;
    o.pos = vec4<f32>(f32(i.vi & 1u) * 2.0 - 1.0, 1.0 - f32(i.vi >> 1u) * 2.0, 0.0, 1.0);
    o.rect = i.rect;
    o.radii = i.radii;
    o.clip = i.clip;
    o.fade = i.fade;
    return o;
}

fn layer_alpha(t: vec2<i32>) -> f32 {
    if (any(t < vec2<i32>(0)) || any(t >= vec2<i32>(u.held.zw))) { return 0.0; }
    return clamp(textureLoad(layer, t, 0).a, 0.0, 1.0);
}

// How much of what is behind the layer its blur replaces, at `screen`.
fn share_at(screen: vec2<f32>, i: Out) -> f32 {
    let s = vec3<f32>(screen, 1.0);
    let b = vec3<f32>(dot(u.to_blur[0].xyz, s), dot(u.to_blur[1].xyz, s), dot(u.to_blur[2].xyz, s));
    let p = b.xy / max(b.z, 1e-6);
    let half = i.rect.zw * 0.5;
    let d = sd_rounded(p - (i.rect.xy + half), half, i.radii);
    // A pixel of the pass in the blur's own pixels: 1 where nothing turns or scales.
    let px = max(length(vec2<f32>(dpdx(d), dpdy(d))), 1e-4);
    let dp = max(fwidth(p), vec2<f32>(1e-4));
    let edge = min((p - u.clip.xy) / dp, (u.clip.zw - p) / dp);
    var a = clamp(0.5 - d / px, 0.0, 1.0) * clamp(min(edge.x, edge.y) + 0.5, 0.0, 1.0);
    a = a * clip_alpha_stops(p, i.clip, i.fade, g.flags.zw) * u.to_layer[0].w;

    let l = vec3<f32>(dot(u.to_layer[0].xyz, s), dot(u.to_layer[1].xyz, s), dot(u.to_layer[2].xyz, s));
    if (b.z <= 1e-6 || l.z <= 1e-6) { return 0.0; }
    let q = l.xy / l.z - u.held.xy - vec2<f32>(0.5);
    let base = floor(q);
    let f = q - base;
    let t0 = vec2<i32>(base);
    let t = mix(
        mix(layer_alpha(t0), layer_alpha(t0 + vec2<i32>(1, 0)), f.x),
        mix(layer_alpha(t0 + vec2<i32>(0, 1)), layer_alpha(t0 + vec2<i32>(1, 1)), f.x),
        f.y,
    );
    let o = u.to_blur[1].w * clip_alpha_stops(screen, u.layer_clip, u.layer_fade, g.flags.zw);
    return clamp(o * a * max(u.to_blur[0].w - t, 0.0) / max(1.0 - o * t, 1e-4), 0.0, 1.0);
}

fn encode(v: vec3<f32>) -> vec3<f32> {
    let a = abs(v);
    let e = select(1.055 * pow(max(a, vec3<f32>(1e-6)), vec3<f32>(1.0 / 2.4)) - 0.055, a * 12.92, a <= vec3<f32>(0.0031308));
    return select(e, -e, v < vec3<f32>(0.0));
}

fn decode(v: vec3<f32>) -> vec3<f32> {
    return select(pow((v + 0.055) / 1.055, vec3<f32>(2.4)), v / 12.92, v <= vec3<f32>(0.04045));
}

// The blur's color filter, on straight sRGB values as `rune_core::ColorMatrix::apply_premul`.
fn filtered(c: vec4<f32>) -> vec4<f32> {
    let srgb = g.flags.x > 0.5;
    var v = vec4<f32>(0.0);
    if (c.a > 1e-6) {
        let rgb = c.rgb / c.a;
        v = vec4<f32>(select(encode(rgb), rgb, srgb), clamp(c.a, 0.0, 1.0));
    }
    let m = vec4<f32>(dot(u.rows[0], v), dot(u.rows[1], v), dot(u.rows[2], v), dot(u.rows[3], v)) + u.bias;
    let r = clamp(m, vec4<f32>(0.0), vec4<f32>(1.0));
    return vec4<f32>(select(decode(r.rgb), r.rgb, srgb) * r.a, r.a);
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> {
    let screen = i.pos.xy + projection.xy;
    let share = share_at(screen, i);
    var col = textureSampleLevel(blurred, smp, (screen - u.place.xy) / u.place.zw, 0.0);
    if (u.to_blur[2].w > 0.5) { col = filtered(col); }
    return col * share;
}

@fragment
fn fs_erase(i: Out) -> @location(0) vec4<f32> {
    return vec4<f32>(share_at(i.pos.xy + projection.xy, i));
}
"#;

type Base = crate::pipelines::cache::BackdropFilterBase;

fn base(device: &rune_gpu::Device, uber: &rune_gpu::BindGroupLayout, uber_key: crate::pipelines::cache::UberKey) -> Base {
    use crate::pipelines::cache;
    let device_cache = cache::for_device(device);
    let precompiled = cache::pass_precompiled();
    if let Some(base) = device_cache.as_ref().and_then(|c| c.get_backdrop_through_base(uber_key, precompiled)) {
        return base;
    }
    let mut entries = filter::filter_bind_entries();
    entries[2].ty = rune_gpu::BindingType::Buffer {
        ty: rune_gpu::BufferBindingType::Uniform,
        has_dynamic_offset: true,
        min_binding_size: rune_gpu::BufferSize::new(size_of::<Uniform>() as u64),
    };
    let bind_layout = device.create_bind_group_layout(&rune_gpu::BindGroupLayoutDescriptor {
        label: Some("backdrop blur through a layer"),
        entries: &entries,
    });
    let pipeline_layout = device.create_pipeline_layout(&rune_gpu::PipelineLayoutDescriptor {
        label: Some("backdrop blur through a layer"),
        bind_group_layouts: &[Some(uber), Some(&bind_layout)],
        immediate_size: 0,
    });
    let base = Base { bind_layout, pipeline_layout, shaders: None, shaders_precompiled: false };
    if let Some(c) = &device_cache {
        c.put_backdrop_through_base(uber_key, precompiled, base.clone());
    }
    base
}

/// What a pipeline does: all of it over an opaque pass, or one of the two steps any other takes.
#[derive(Clone, Copy)]
enum Step {
    Over,
    Erase,
    Add,
}

/// What drawing behind a layer needs of the GPU, made by the first frame that does.
pub struct ThroughGpu {
    device: rune_gpu::Device,
    uber_key: crate::pipelines::cache::UberKey,
    base: Base,
    shaders: OnceLock<crate::dxbc::Shaders>,
    /// One pipeline a [`Step`], made as it is first drawn: a motion over an opaque pass takes one.
    composites: Vec<(rune_gpu::TextureFormat, [OnceLock<rune_gpu::RenderPipeline>; 3])>,
    pub uniforms: rune_staging::OwnedBuffer,
    capacity: usize,
    pub result: Option<rune_gpu::BindGroup>,
    /// The pyramid `result` reads.
    generation: u64,
    scratch: Vec<u8>,
    /// Set by a frame that drew nothing here while an earlier one was in flight.
    pub(super) rotate_pending: bool,
}

impl ThroughGpu {
    fn buffer(device: &rune_gpu::Device, capacity: usize) -> rune_staging::OwnedBuffer {
        device
            .create_buffer(&rune_gpu::BufferDescriptor {
                label: Some("backdrop blur through a layer"),
                size: capacity as u64 * SLOT,
                usage: rune_gpu::BufferUsages::UNIFORM | rune_gpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
            .into()
    }

    pub fn new(device: &rune_gpu::Device, uber: &rune_gpu::BindGroupLayout, uber_key: crate::pipelines::cache::UberKey) -> Self {
        let capacity = MAX_BACKDROP_BLURS;
        Self {
            device: device.clone(),
            uber_key,
            base: base(device, uber, uber_key),
            shaders: OnceLock::new(),
            composites: Vec::new(),
            uniforms: Self::buffer(device, capacity),
            capacity,
            result: None,
            generation: 0,
            scratch: Vec::new(),
            rotate_pending: false,
        }
    }

    /// Makes room for `format`'s pipelines.
    pub fn ensure_composite(&mut self, format: rune_gpu::TextureFormat) {
        if !self.composites.iter().any(|(f, _)| *f == format) {
            self.composites.push((format, Default::default()));
        }
    }

    /// The pipeline for `step` on `format`, from the device's cache or compiled now.
    fn pipeline(&self, format: rune_gpu::TextureFormat, step: Step) -> Option<&rune_gpu::RenderPipeline> {
        let (_, made) = self.composites.iter().find(|(f, _)| *f == format)?;
        Some(made[step as usize].get_or_init(|| self.compile(format, step)))
    }

    fn compile(&self, format: rune_gpu::TextureFormat, step: Step) -> rune_gpu::RenderPipeline {
        use crate::pipelines::{cache, fullscreen::{FullscreenPipeline, fullscreen_pipeline}};
        let device = &self.device;
        let device_cache = cache::for_device(device);
        let precompiled = cache::pass_precompiled();
        if let Some(p) = device_cache.as_ref().and_then(|c| c.get_backdrop_through_pipeline(self.uber_key, format, precompiled, step as u8)) {
            return p;
        }
        let shaders = self.shaders.get_or_init(|| {
            crate::dxbc::Shaders::from_effect_wgsl(device, Some("backdrop blur through a layer"), &[CLIP_WGSL, "\n", WGSL].concat())
        });
        let (label, entry, blend) = match step {
            Step::Over => ("backdrop blur through a layer", "fs", crate::blend_state(Blend::SourceOver)),
            Step::Erase => ("backdrop blur through a layer erase", "fs_erase", super::pipelines::ERASE_BLEND),
            Step::Add => ("backdrop blur through a layer add", "fs", super::pipelines::ADD_BLEND),
        };
        let made = fullscreen_pipeline(
            device,
            FullscreenPipeline::shaders(label, &self.base.pipeline_layout, shaders, format)
                .fragment_entry(entry)
                .uber(&[Some(metallib::uber_vertex_layout())], metallib::uber_primitive())
                .blend(blend),
        );
        if let Some(c) = &device_cache {
            c.put_backdrop_through_pipeline(self.uber_key, format, precompiled, step as u8, made.clone());
        }
        made
    }

    /// Writes this frame's uniforms and binds them with the pyramid. `in_flight` says that an
    /// earlier frame's writes may not be submitted yet, so they get a buffer of their own.
    pub fn prepare(&mut self, device: &rune_gpu::Device, staging: &rune_staging::Staging, pyramid: &Pyramid, sampler: &rune_gpu::Sampler, uniforms: &[Uniform], in_flight: bool) {
        if in_flight || std::mem::take(&mut self.rotate_pending) || uniforms.len() > self.capacity {
            self.capacity = self.capacity.max(uniforms.len().next_power_of_two());
            self.uniforms = Self::buffer(device, self.capacity);
            self.result = None;
        }
        self.scratch.clear();
        self.scratch.resize(uniforms.len() * SLOT as usize, 0);
        for (slot, u) in self.scratch.chunks_exact_mut(SLOT as usize).zip(uniforms) {
            slot[..size_of::<Uniform>()].copy_from_slice(bytemuck::bytes_of(u));
        }
        staging.write_buffer(&self.uniforms, 0, &self.scratch);
        if self.result.is_some() && self.generation == pyramid.generation {
            return;
        }
        self.generation = pyramid.generation;
        self.result = Some(device.create_bind_group(&rune_gpu::BindGroupDescriptor {
            label: Some("backdrop blur through a layer"),
            layout: &self.base.bind_layout,
            entries: &[
                rune_gpu::BindGroupEntry { binding: 0, resource: rune_gpu::BindingResource::TextureView(&pyramid.up[0]) },
                rune_gpu::BindGroupEntry { binding: 1, resource: rune_gpu::BindingResource::Sampler(sampler) },
                rune_gpu::BindGroupEntry {
                    binding: 2,
                    resource: rune_gpu::BindingResource::Buffer(rune_gpu::BufferBinding {
                        buffer: &self.uniforms,
                        offset: 0,
                        size: rune_gpu::BufferSize::new(size_of::<Uniform>() as u64),
                    }),
                },
            ],
        }));
    }

    pub fn drop_result(&mut self) {
        self.result = None;
        self.scratch = Vec::new();
    }

    pub fn drop_shader_module(&mut self) {
        self.shaders = OnceLock::new();
    }

    pub fn cpu_heap_bytes(&self) -> usize {
        self.composites.capacity() * size_of::<(rune_gpu::TextureFormat, [OnceLock<rune_gpu::RenderPipeline>; 3])>() + self.scratch.capacity()
    }
}

/// Draws, in the pass `layer` is about to be laid down in, the blur of what is behind it.
/// `picture` is the layer's own composite bind group.
pub(crate) fn draw_through(renderer: &crate::Renderer, pass: &mut ActivePass<'_, '_>, format: rune_gpu::TextureFormat, layer: usize, target: Option<usize>, picture: &rune_gpu::BindGroup) {
    let Some(blur) = renderer.backdrop_blur.blur_ref() else { return };
    let first = blur.throughs.partition_point(|t| t.layer < layer);
    let count = blur.throughs[first..].iter().take_while(|t| t.layer == layer && t.target == target).count();
    if count == 0 {
        return;
    }
    let Some(gpu) = &blur.through else { return };
    let Some(result) = &gpu.result else { return };
    let (origin, size) = renderer.target_frame(target);
    let pass_size = draw::active_pass_size(pass, size);
    // The throughs' records are the last ones, in the same order.
    let records = &blur.records[blur.records.len() - blur.throughs.len()..];
    for index in first..first + count {
        let (t, record) = (&blur.throughs[index], &records[index]);
        let b = t.bounds;
        let rect = [b[0], b[1], b[2] - b[0], b[3] - b[1]];
        let Some(([x, y, w, h], scope)) = draw::clamp_blur_scissor(rect, NO_CLIP, origin, pass_size, pass.scissor(), pass.bound()) else {
            continue;
        };
        if pass.blur_batch() != Some(record.batch) {
            let range = record.batch_pos as usize..blur.batches[record.batch as usize].end as usize;
            let (members, regions) = (&blur.batch_members[range.clone()], &blur.batch_regions[range]);
            if let ActivePass::Owned(owned) = &mut *pass {
                owned.scissor = scope;
            }
            let ctx = renderer.live_descriptor_ctx();
            let mut encoded = false;
            let split = pass.split_raw(renderer, format, origin, size, target.is_some(), Some(regions), |encoder, behind| {
                encoded = blur.encode_batch(encoder, &renderer.layers.encode_tracker, behind.format, target.is_some(), members, None, None, ctx);
            });
            if split.is_none() || !encoded {
                return;
            }
            pass.set_blur_batch(Some(record.batch));
        }
        let offset = [(index as u64 * SLOT) as u32];
        pass.set_scissor_rect(x, y, w, h);
        pass.set_bind_group(0, picture, &[]);
        pass.set_vertex_buffer(0, renderer.instances.slice(..));
        pass.set_bind_group(1, result, &offset);
        let steps: &[Step] = if target.is_none() && pass.is_opaque() { &[Step::Over] } else { &[Step::Erase, Step::Add] };
        for step in steps {
            let Some(pipeline) = gpu.pipeline(format, *step) else { break };
            pass.set_pipeline(pipeline);
            pass.draw(0..4, t.at..t.at + 1);
        }
        pass.set_scissor(scope, pass_size);
    }
}

/// The blurs of this frame that are to be drawn behind a layer, sorted by layer.
pub(crate) fn find(renderer: &crate::Renderer, viewport: (u32, u32), instances: &[Instance], surfaces: &[u32], out: &mut Vec<Through>) {
    out.clear();
    let Some(layers) = renderer.layers.fx.layers_ref() else { return };
    for (at, blur) in &renderer.effects {
        if blur.kind() == Some(Kind::BackdropBlur) {
            each_through(layers, *at, blur, viewport, |t| {
                // Inside another layer, only when that one has drawn something behind this one.
                let behind = |p: usize| draws_between(instances, surfaces, layers.plan[p].begin, layers.plan[t.layer].begin);
                if t.target.is_none_or(behind) {
                    out.push(t);
                }
            });
        }
    }
    rune_core::sort::small_sort_unstable_by(out, |a, b| (a.layer, a.at) < (b.layer, b.at));
}
