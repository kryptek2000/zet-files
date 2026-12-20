struct Globals {
    base: vec4<f32>,
    glow_a: vec4<f32>,
    glow_b: vec4<f32>,
    glow_c: vec4<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vid & 2u) * 2.0 - 1.0;
    var out: VsOut;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let aspect = globals.params.x;
    let strength = globals.params.y;
    var col = globals.base.rgb;

    let p1 = vec2<f32>(0.10, 0.00);
    let d1 = length((in.uv - p1) * vec2<f32>(aspect, 1.0));
    let i1 = exp(-d1 * d1 * 2.1) * strength * 0.72;

    let p2 = vec2<f32>(1.02, 0.42);
    let d2 = length((in.uv - p2) * vec2<f32>(aspect, 1.0));
    let i2 = exp(-d2 * d2 * 2.8) * strength * 0.62;

    let p3 = vec2<f32>(1.00, 1.02);
    let d3 = length((in.uv - p3) * vec2<f32>(aspect, 1.0));
    let i3 = exp(-d3 * d3 * 2.6) * strength * 0.72;

    col = mix(col, globals.glow_a.rgb, clamp(i1, 0.0, 1.0));
    col = mix(col, globals.glow_b.rgb, clamp(i2, 0.0, 1.0));
    col = mix(col, globals.glow_c.rgb, clamp(i3, 0.0, 1.0));
    return vec4<f32>(col, 1.0);
}
