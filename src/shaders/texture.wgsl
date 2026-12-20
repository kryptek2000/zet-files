// Shared glyph / icon quad renderer.
// mode 0: glyph alpha mask filled with color.rgb.
// mode 1: texture color multiplied by color.rgb (sRGB icon atlas or emoji).
// clip: physical-pixel rectangle (x0, y0, x1, y1); all zeros disables clipping.

struct Frame {
    viewport: vec4<f32>,
};
@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct TexIn {
    @location(0) rect: vec4<f32>,  // center.x, center.y, half_w, half_h (px)
    @location(1) uv: vec4<f32>,    // u0, v0, u1, v1
    @location(2) color: vec4<f32>,
    @location(3) clip: vec4<f32>,  // x0, y0, x1, y1
    @location(4) mode: f32,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(flat) clip: vec4<f32>,
    @location(3) @interpolate(flat) mode: f32,
};

@vertex
fn vs_main(in: TexIn, @builtin(vertex_index) vid: u32) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let c = corners[vid];
    let px = in.rect.xy + c * in.rect.zw;
    var out: VsOut;
    out.pos = vec4<f32>(
        px.x / frame.viewport.x * 2.0 - 1.0,
        1.0 - px.y / frame.viewport.y * 2.0,
        0.0,
        1.0,
    );
    let t = c * 0.5 + vec2<f32>(0.5);
    out.uv = mix(in.uv.xy, in.uv.zw, t);
    out.color = in.color;
    out.clip = in.clip;
    out.mode = in.mode;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if (in.clip.z > in.clip.x
        && (in.pos.x < in.clip.x || in.pos.x > in.clip.z
            || in.pos.y < in.clip.y || in.pos.y > in.clip.w)) {
        discard;
    }
    let tex = textureSample(atlas, atlas_sampler, in.uv);
    var col: vec4<f32>;
    if (in.mode < 0.5) {
        col = vec4<f32>(in.color.rgb, in.color.a * tex.a);
    } else {
        col = vec4<f32>(tex.rgb * in.color.rgb, tex.a * in.color.a);
    }
    return vec4<f32>(col.rgb * col.a, col.a);
}
