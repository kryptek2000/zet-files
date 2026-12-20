// Rounded-rectangle SDF renderer: solid/gradient fill, inner border and soft
// outer glow in a single instanced draw call. Colors arrive pre-converted to
// linear RGBA; output is premultiplied for the shared blend state.

struct Frame {
    viewport: vec4<f32>, // width, height (physical px), scale, unused
};
@group(0) @binding(0) var<uniform> frame: Frame;

struct RectIn {
    @location(0) rect: vec4<f32>,       // center.x, center.y, half_w, half_h (px)
    @location(1) params: vec4<f32>,     // radius, border_width, glow_px, gradient_mode
    @location(2) color1: vec4<f32>,
    @location(3) color2: vec4<f32>,
    @location(4) border_color: vec4<f32>,
    @location(5) glow_color: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) half: vec2<f32>,
    @location(2) @interpolate(flat) params: vec4<f32>,
    @location(3) @interpolate(flat) color1: vec4<f32>,
    @location(4) @interpolate(flat) color2: vec4<f32>,
    @location(5) @interpolate(flat) border_color: vec4<f32>,
    @location(6) @interpolate(flat) glow_color: vec4<f32>,
};

@vertex
fn vs_main(in: RectIn, @builtin(vertex_index) vid: u32) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let c = corners[vid];
    let glow = in.params.z;
    let local = c * (in.rect.zw + vec2<f32>(glow));
    let px = in.rect.xy + local;
    var out: VsOut;
    out.pos = vec4<f32>(
        px.x / frame.viewport.x * 2.0 - 1.0,
        1.0 - px.y / frame.viewport.y * 2.0,
        0.0,
        1.0,
    );
    out.local = local;
    out.half = in.rect.zw;
    out.params = in.params;
    out.color1 = in.color1;
    out.color2 = in.color2;
    out.border_color = in.border_color;
    out.glow_color = in.glow_color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let half = max(in.half, vec2<f32>(0.01, 0.01));
    let radius = clamp(in.params.x, 0.0, min(half.x, half.y));
    let border_w = in.params.y;
    let glow_px = in.params.z;
    let grad = in.params.w;
    let p = in.local;

    let q = abs(p) - half + vec2<f32>(radius);
    let sd = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
    let aa = 0.75;
    let inside = 1.0 - smoothstep(-aa, aa, sd);

    var t = 0.0;
    if (grad > 1.5) {
        t = clamp((p.y + half.y) / max(2.0 * half.y, 1.0), 0.0, 1.0);
    } else if (grad > 0.5) {
        t = clamp((p.x + half.x) / max(2.0 * half.x, 1.0), 0.0, 1.0);
    }
    var fill = mix(in.color1, in.color2, t);
    if (border_w > 0.0) {
        let bt = smoothstep(-border_w - aa, -border_w + aa, sd);
        fill = mix(fill, in.border_color, bt);
    }

    var out_a = fill.a * inside;
    var out_rgb = fill.rgb * out_a;

    if (glow_px > 0.0) {
        let g = clamp(1.0 - max(sd, 0.0) / glow_px, 0.0, 1.0);
        let ga = g * g * in.glow_color.a * (1.0 - inside);
        out_rgb = out_rgb + in.glow_color.rgb * ga;
        out_a = out_a + ga;
    }
    return vec4<f32>(out_rgb, out_a);
}
