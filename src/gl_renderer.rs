//! Reference-grade OpenGL 3.3 Core media renderer for `fuwMediaReproducer`.
//!
//! Bypasses `egui_glow`'s forced gamma-space box mipmaps and dithering to provide:
//! - Exact bit-for-bit 1:1 `texelFetch` at 100% physical zoom (with pixel-grid snapping)
//! - Linear-light Lanczos-2 mipmap pyramid generation via offscreen FBO
//! - Linear-light Lanczos-3 downscaling with anti-ringing
//! - Two-pass linear-light AMD FSR 1.0 (EASU + perceptual RCAS) for GPU video enhancement
//! - GPU YUV420p / YUV444p -> sRGB conversion with 4x4 Catmull-Rom chroma upsampling
//!   and exact BT.601 / BT.709 / BT.2020 matrices and TV/Full range handling.
//! - Lazy GLSL program compilation: compiles only `present_prog` at startup.

use eframe::egui::{self, Pos2};
use eframe::glow::{self, HasContext};
use image::RgbaImage;

use crate::i18n::Language;
use crate::video_player::{ColorMatrix, ColorRange, FrameFormat, VideoFrame};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilterMode {
    #[default]
    SharpLanczos,
    PixelNearest,
}

impl FilterMode {
    pub fn label(self, lang: Language) -> &'static str {
        match (self, lang) {
            (FilterMode::SharpLanczos, _) => "Smart",
            (FilterMode::PixelNearest, Language::En) => "Pixels",
            (FilterMode::PixelNearest, Language::Es) => "Píxeles",
        }
    }

    pub fn description(self, lang: Language) -> &'static str {
        match (self, lang) {
            (FilterMode::SharpLanczos, Language::En) => "Linear Lanczos-3 / Bicubic",
            (FilterMode::SharpLanczos, Language::Es) => "Lanczos-3 / Bicúbico lineal",
            (FilterMode::PixelNearest, Language::En) => "Exact pixels (nearest neighbor)",
            (FilterMode::PixelNearest, Language::Es) => "Píxeles exactos (vecino más cercano)",
        }
    }
}

const QUAD_VERT: &str = r#"#version 330 core
uniform vec2 u_quad[4];
out vec2 v_tc;
void main() {
    const int idx[6] = int[6](0, 1, 2, 0, 2, 3);
    const vec2 uvs[4] = vec2[4](
        vec2(0.0, 0.0),
        vec2(1.0, 0.0),
        vec2(1.0, 1.0),
        vec2(0.0, 1.0)
    );
    int vi = idx[gl_VertexID];
    gl_Position = vec4(u_quad[vi], 0.0, 1.0);
    v_tc = uvs[vi];
}
"#;

const FULLSCREEN_VERT: &str = r#"#version 330 core
out vec2 v_tc;
void main() {
    const vec2 pos[6] = vec2[6](
        vec2(-1.0, -1.0), vec2( 1.0, -1.0), vec2( 1.0,  1.0),
        vec2(-1.0, -1.0), vec2( 1.0,  1.0), vec2(-1.0,  1.0)
    );
    const vec2 uvs[6] = vec2[6](
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
        vec2(0.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0)
    );
    gl_Position = vec4(pos[gl_VertexID], 0.0, 1.0);
    v_tc = uvs[gl_VertexID];
}
"#;

const SRGB_HELPERS: &str = r#"
const float PI = 3.14159265358979323846;

vec3 srgb_to_linear(vec3 c) {
    vec3 lo = c / 12.92;
    vec3 hi = pow(max((c + 0.055) / 1.055, vec3(0.0)), vec3(2.4));
    return mix(lo, hi, step(vec3(0.04045), c));
}

vec3 linear_to_srgb(vec3 c) {
    c = clamp(c, 0.0, 1.0);
    vec3 lo = c * 12.92;
    vec3 hi = 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055;
    return mix(lo, hi, step(vec3(0.0031308), c));
}

float sinc(float x) {
    if (abs(x) < 1e-5) return 1.0;
    float px = PI * x;
    return sin(px) / px;
}

float lanczos(float x, float a) {
    float ax = abs(x);
    if (ax >= a) return 0.0;
    return sinc(x) * sinc(x / a);
}

float catmull_rom(float x) {
    float ax = abs(x);
    if (ax < 1.0) {
        return (1.5 * ax * ax * ax - 2.5 * ax * ax + 1.0);
    } else if (ax < 2.0) {
        return (-0.5 * ax * ax * ax + 2.5 * ax * ax - 4.0 * ax + 2.0);
    }
    return 0.0;
}
"#;

fn mip_frag_src() -> String {
    format!(
        r#"#version 330 core
{SRGB_HELPERS}
uniform sampler2D u_src;
uniform int u_src_level;
uniform ivec2 u_src_size;
uniform ivec2 u_dst_size;
out vec4 frag_color;

void main() {{
    vec2 src_pos = (floor(gl_FragCoord.xy) + 0.5) * (vec2(u_src_size) / vec2(u_dst_size)) - 0.5;
    ivec2 base = ivec2(floor(src_pos));
    vec2 frac = src_pos - vec2(base);

    vec4 wx = vec4(
        lanczos(-1.0 - frac.x, 2.0),
        lanczos( 0.0 - frac.x, 2.0),
        lanczos( 1.0 - frac.x, 2.0),
        lanczos( 2.0 - frac.x, 2.0)
    );
    vec4 wy = vec4(
        lanczos(-1.0 - frac.y, 2.0),
        lanczos( 0.0 - frac.y, 2.0),
        lanczos( 1.0 - frac.y, 2.0),
        lanczos( 2.0 - frac.y, 2.0)
    );

    vec3 sum_rgb = vec3(0.0);
    float sum_a = 0.0;
    float sum_w = 0.0;

    for (int dy = -1; dy <= 2; ++dy) {{
        float yw = wy[dy + 1];
        int py = clamp(base.y + dy, 0, u_src_size.y - 1);
        for (int dx = -1; dx <= 2; ++dx) {{
            float w = wx[dx + 1] * yw;
            int px = clamp(base.x + dx, 0, u_src_size.x - 1);
            vec4 s = texelFetch(u_src, ivec2(px, py), u_src_level);
            vec3 lin = srgb_to_linear(s.rgb);
            sum_rgb += lin * (s.a * w);
            sum_a += s.a * w;
            sum_w += w;
        }}
    }}

    float out_a = (abs(sum_w) > 1e-6) ? clamp(sum_a / sum_w, 0.0, 1.0) : 0.0;
    vec3 out_lin = (abs(sum_a) > 1e-6) ? (sum_rgb / sum_a) : vec3(0.0);
    frag_color = vec4(linear_to_srgb(out_lin), out_a);
}}
"#
    )
}

fn yuv_frag_src() -> String {
    format!(
        r#"#version 330 core
{SRGB_HELPERS}
uniform sampler2D u_tex_y;
uniform sampler2D u_tex_u;
uniform sampler2D u_tex_v;
uniform ivec2 u_luma_size;
uniform ivec2 u_chroma_size;
uniform int u_is_420;
uniform int u_matrix;     // 0 = BT.601, 1 = BT.709, 2 = BT.2020
uniform int u_full_range; // 0 = Limited (TV), 1 = Full (PC)
out vec4 frag_color;

float sample_chroma_bicubic(sampler2D tex, vec2 pos, ivec2 sz) {{
    ivec2 base = ivec2(floor(pos));
    vec2 f = pos - vec2(base);
    vec4 wx = vec4(
        catmull_rom(-1.0 - f.x),
        catmull_rom( 0.0 - f.x),
        catmull_rom( 1.0 - f.x),
        catmull_rom( 2.0 - f.x)
    );
    vec4 wy = vec4(
        catmull_rom(-1.0 - f.y),
        catmull_rom( 0.0 - f.y),
        catmull_rom( 1.0 - f.y),
        catmull_rom( 2.0 - f.y)
    );
    float acc = 0.0;
    float wsum = 0.0;
    for (int dy = -1; dy <= 2; ++dy) {{
        float yw = wy[dy + 1];
        int py = clamp(base.y + dy, 0, sz.y - 1);
        for (int dx = -1; dx <= 2; ++dx) {{
            float w = wx[dx + 1] * yw;
            int px = clamp(base.x + dx, 0, sz.x - 1);
            acc += texelFetch(tex, ivec2(px, py), 0).r * w;
            wsum += w;
        }}
    }}
    return clamp(acc / max(wsum, 1e-5), 0.0, 1.0);
}}

void main() {{
    ivec2 lp = clamp(ivec2(floor(gl_FragCoord.xy)), ivec2(0), u_luma_size - 1);
    float y_raw = texelFetch(u_tex_y, lp, 0).r;
    float u_raw;
    float v_raw;

    if (u_is_420 != 0) {{
        // Standard MPEG-2 / H.264 / H.265 left-cosited 4:2:0 chroma siting.
        vec2 cpos = vec2((gl_FragCoord.x - 0.5) * 0.5, gl_FragCoord.y * 0.5 - 0.5);
        u_raw = sample_chroma_bicubic(u_tex_u, cpos, u_chroma_size);
        v_raw = sample_chroma_bicubic(u_tex_v, cpos, u_chroma_size);
    }} else {{
        u_raw = texelFetch(u_tex_u, lp, 0).r;
        v_raw = texelFetch(u_tex_v, lp, 0).r;
    }}

    float y;
    float cb;
    float cr;
    if (u_full_range != 0) {{
        y = y_raw;
        cb = u_raw - (128.0 / 255.0);
        cr = v_raw - (128.0 / 255.0);
    }} else {{
        y = (y_raw - 16.0 / 255.0) * (255.0 / 219.0);
        cb = (u_raw - 128.0 / 255.0) * (255.0 / 224.0);
        cr = (v_raw - 128.0 / 255.0) * (255.0 / 224.0);
    }}

    float kr;
    float kb;
    if (u_matrix == 0) {{
        kr = 0.2990;
        kb = 0.1140;
    }} else if (u_matrix == 2) {{
        kr = 0.2627;
        kb = 0.0593;
    }} else {{
        kr = 0.2126;
        kb = 0.0722;
    }}
    float kg = 1.0 - kr - kb;

    float r = y + (2.0 * (1.0 - kr)) * cr;
    float b = y + (2.0 * (1.0 - kb)) * cb;
    float g = y - (2.0 * kb * (1.0 - kb) / kg) * cb - (2.0 * kr * (1.0 - kr) / kg) * cr;

    frag_color = vec4(clamp(vec3(r, g, b), 0.0, 1.0), 1.0);
}}
"#
    )
}

fn video_restore_frag_src() -> &'static str {
    r#"#version 330 core
uniform sampler2D u_src;
uniform ivec2 u_size;
uniform float u_strength;
out vec4 frag_color;

float ign(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

vec4 fetch_src(ivec2 p, ivec2 max_c) {
    return texelFetch(u_src, clamp(p, ivec2(0), max_c), 0);
}

void main() {
    ivec2 max_c = max(u_size - 1, ivec2(0));
    ivec2 p = clamp(ivec2(floor(gl_FragCoord.xy)), ivec2(0), max_c);
    vec4 center = texelFetch(u_src, p, 0);
    float strength = clamp(u_strength, 0.0, 1.0);
    if (strength <= 0.001) {
        frag_color = center;
        return;
    }

    // 1. Multi-angle debanding over smooth regions (removes 8-bit MP4 contour bands).
    float seed = ign(gl_FragCoord.xy);
    float base_angle = seed * 6.2831853;
    float radius = mix(6.0, 12.0, fract(seed * 1.6180339));
    vec3 db_sum = vec3(0.0);
    float db_max_diff = 0.0;
    for (int k = 0; k < 4; ++k) {
        float a = base_angle + float(k) * 0.78539816;
        ivec2 off = ivec2(round(vec2(cos(a), sin(a)) * radius));
        vec3 s1 = fetch_src(p + off, max_c).rgb;
        vec3 s2 = fetch_src(p - off, max_c).rgb;
        db_sum += s1 + s2;
        vec3 d = max(abs(s1 - center.rgb), abs(s2 - center.rgb));
        db_max_diff = max(db_max_diff, max(d.r, max(d.g, d.b)));
    }
    float band_thresh = mix(0.012, 0.036, strength);
    float band_blend = (1.0 - smoothstep(0.0, band_thresh, db_max_diff)) * mix(0.45, 0.85, strength);
    vec3 base_rgb = mix(center.rgb, db_sum * 0.125, band_blend);

    // 2. Edge-preserving deblock & dual-scale bilateral detail recovery (zero halo).
    bool on_block = (p.x & 7) == 0 || (p.x & 7) == 7 || (p.y & 7) == 0 || (p.y & 7) == 7;
    float sigma_r = mix(0.025, 0.11, strength) * (on_block ? 1.65 : 1.0);
    float inv_2sr2 = 0.5 / max(sigma_r * sigma_r, 1e-6);
    float inv_2st2 = 0.5 / 0.75;
    float inv_2sw2 = 0.5 / mix(2.2, 4.5, strength);

    vec3 tight_sum = vec3(0.0);
    float tight_w = 0.0;
    vec3 wide_sum = vec3(0.0);
    float wide_w = 0.0;
    vec3 c_min = base_rgb;
    vec3 c_max = base_rgb;

    for (int dy = -2; dy <= 2; ++dy) {
        for (int dx = -2; dx <= 2; ++dx) {
            int d2 = dx * dx + dy * dy;
            if (d2 > 5) continue;
            vec3 nb = (dx == 0 && dy == 0) ? base_rgb : fetch_src(p + ivec2(dx, dy), max_c).rgb;
            if (abs(dx) <= 1 && abs(dy) <= 1) {
                c_min = min(c_min, nb);
                c_max = max(c_max, nb);
            }
            vec3 dc = nb - base_rgb;
            float rw = exp(-dot(dc, dc) * inv_2sr2);
            float wt = rw * exp(-float(d2) * inv_2st2);
            float ww = rw * exp(-float(d2) * inv_2sw2);
            tight_sum += nb * wt;
            tight_w += wt;
            wide_sum += nb * ww;
            wide_w += ww;
        }
    }

    vec3 tight_rgb = tight_sum / max(tight_w, 1e-5);
    vec3 wide_rgb = wide_sum / max(wide_w, 1e-5);
    vec3 out_rgb = clamp(
        tight_rgb + (tight_rgb - wide_rgb) * mix(0.15, 0.55, strength),
        c_min,
        c_max
    );
    frag_color = vec4(out_rgb, center.a);
}
"#
}

fn present_frag_src() -> String {
    format!(
        r#"#version 330 core
{SRGB_HELPERS}
in vec2 v_tc;
uniform sampler2D u_tex;
uniform vec2 u_tex_size;
uniform float u_phys_scale;
uniform int u_max_lod;
uniform int u_filter_mode; // 0 = SharpLanczos, 1 = PixelNearest
uniform vec3 u_bg_linear;
out vec4 frag_color;

vec4 sample_nearest_exact(vec2 tc) {{
    ivec2 sz = ivec2(u_tex_size);
    ivec2 p = clamp(ivec2(floor(tc * u_tex_size)), ivec2(0), sz - 1);
    vec4 s = texelFetch(u_tex, p, 0);
    return vec4(srgb_to_linear(s.rgb), s.a);
}}

vec4 sample_bicubic_linear(vec2 tc) {{
    ivec2 sz = ivec2(u_tex_size);
    vec2 pos = tc * u_tex_size - 0.5;
    ivec2 base = ivec2(floor(pos));
    vec2 f = pos - vec2(base);

    vec4 wx = vec4(
        catmull_rom(-1.0 - f.x),
        catmull_rom( 0.0 - f.x),
        catmull_rom( 1.0 - f.x),
        catmull_rom( 2.0 - f.x)
    );
    vec4 wy = vec4(
        catmull_rom(-1.0 - f.y),
        catmull_rom( 0.0 - f.y),
        catmull_rom( 1.0 - f.y),
        catmull_rom( 2.0 - f.y)
    );

    vec3 sum_rgb = vec3(0.0);
    float sum_a = 0.0;
    float sum_w = 0.0;

    vec3 c_min = vec3(1e9);
    vec3 c_max = vec3(-1e9);

    for (int dy = -1; dy <= 2; ++dy) {{
        float yw = wy[dy + 1];
        int py = clamp(base.y + dy, 0, sz.y - 1);
        for (int dx = -1; dx <= 2; ++dx) {{
            float w = wx[dx + 1] * yw;
            int px = clamp(base.x + dx, 0, sz.x - 1);
            vec4 s = texelFetch(u_tex, ivec2(px, py), 0);
            vec3 lin = srgb_to_linear(s.rgb);
            if (dx >= 0 && dx <= 1 && dy >= 0 && dy <= 1) {{
                c_min = min(c_min, lin);
                c_max = max(c_max, lin);
            }}
            sum_rgb += lin * (s.a * w);
            sum_a += s.a * w;
            sum_w += w;
        }}
    }}

    float out_a = (abs(sum_w) > 1e-6) ? clamp(sum_a / sum_w, 0.0, 1.0) : 0.0;
    vec3 out_lin = (abs(sum_a) > 1e-6) ? (sum_rgb / sum_a) : vec3(0.0);
    out_lin = mix(out_lin, clamp(out_lin, c_min, c_max), 0.75);
    return vec4(out_lin, out_a);
}}

vec4 sample_lanczos3_downscale(vec2 tc) {{
    float inv_scale = 1.0 / max(u_phys_scale, 0.001);
    int lod = clamp(int(floor(max(0.0, log2(inv_scale * 0.5)))), 0, u_max_lod);
    ivec2 lvl_size = max(ivec2(u_tex_size) >> lod, ivec2(1));
    float ratio = clamp(inv_scale * (float(lvl_size.x) / u_tex_size.x), 1.0, 2.5);
    int radius = clamp(int(ceil(3.0 * ratio)), 3, 7);

    vec2 pos = tc * vec2(lvl_size) - 0.5;
    ivec2 base = ivec2(floor(pos));
    vec2 f = pos - vec2(base);

    vec3 sum_rgb = vec3(0.0);
    float sum_a = 0.0;
    float sum_w = 0.0;

    vec3 c00 = srgb_to_linear(texelFetch(u_tex, clamp(base, ivec2(0), lvl_size - 1), lod).rgb);
    vec3 c10 = srgb_to_linear(texelFetch(u_tex, clamp(base + ivec2(1, 0), ivec2(0), lvl_size - 1), lod).rgb);
    vec3 c01 = srgb_to_linear(texelFetch(u_tex, clamp(base + ivec2(0, 1), ivec2(0), lvl_size - 1), lod).rgb);
    vec3 c11 = srgb_to_linear(texelFetch(u_tex, clamp(base + ivec2(1, 1), ivec2(0), lvl_size - 1), lod).rgb);
    vec3 c_min = min(min(c00, c10), min(c01, c11));
    vec3 c_max = max(max(c00, c10), max(c01, c11));

    for (int dy = -radius + 1; dy <= radius; ++dy) {{
        float yw = lanczos((float(dy) - f.y) / ratio, 3.0);
        if (abs(yw) < 1e-6) continue;
        int py = clamp(base.y + dy, 0, lvl_size.y - 1);
        for (int dx = -radius + 1; dx <= radius; ++dx) {{
            float xw = lanczos((float(dx) - f.x) / ratio, 3.0);
            float w = xw * yw;
            if (abs(w) < 1e-6) continue;
            int px = clamp(base.x + dx, 0, lvl_size.x - 1);
            vec4 s = texelFetch(u_tex, ivec2(px, py), lod);
            vec3 lin = srgb_to_linear(s.rgb);
            sum_rgb += lin * (s.a * w);
            sum_a += s.a * w;
            sum_w += w;
        }}
    }}

    float out_a = (abs(sum_w) > 1e-6) ? clamp(sum_a / sum_w, 0.0, 1.0) : 0.0;
    vec3 out_lin = (abs(sum_a) > 1e-6) ? (sum_rgb / sum_a) : vec3(0.0);
    out_lin = mix(out_lin, clamp(out_lin, c_min, c_max), 0.75);
    return vec4(out_lin, out_a);
}}

void main() {{
    vec4 lin_rgba;
    if (u_filter_mode == 1 || abs(u_phys_scale - 1.0) < 0.002) {{
        lin_rgba = sample_nearest_exact(v_tc);
    }} else if (u_phys_scale > 1.0) {{
        lin_rgba = sample_bicubic_linear(v_tc);
    }} else {{
        lin_rgba = sample_lanczos3_downscale(v_tc);
    }}

    vec3 final_lin = lin_rgba.rgb;
    if (lin_rgba.a < 0.999) {{
        ivec2 cell = ivec2(floor(gl_FragCoord.xy / 10.0));
        bool even = ((cell.x + cell.y) & 1) == 0;
        vec3 chk = even ? vec3(0.086, 0.098, 0.133) : vec3(0.133, 0.153, 0.212);
        vec3 bg = mix(u_bg_linear, srgb_to_linear(chk), 0.85);
        final_lin = mix(bg, final_lin, lin_rgba.a);
    }}

    frag_color = vec4(linear_to_srgb(final_lin), 1.0);
}}
"#
    )
}

fn easu_frag_src() -> String {
    format!(
        r#"#version 330 core
{SRGB_HELPERS}
in vec2 v_tc;
uniform sampler2D u_tex;
uniform vec2 u_tex_size;
uniform vec3 u_bg_linear;
uniform vec2 u_clip_origin;
out vec4 frag_color;

float easu_luma(vec3 lin_rgb) {{
    vec3 g = linear_to_srgb(lin_rgb);
    return 0.299 * g.r + 0.587 * g.g + 0.114 * g.b;
}}

void easu_set(inout vec2 dir, inout float len, float w, float lA, float lB, float lC, float lD, float lE) {{
    float len_x = max(abs(lD - lA), abs(lA - lC));
    float dir_x = lD - lC;
    dir.x += dir_x * w;
    len_x = clamp(abs(dir_x) / max(len_x, 1e-5), 0.0, 1.0);
    len += len_x * len_x * w;

    float len_y = max(abs(lE - lA), abs(lA - lB));
    float dir_y = lE - lB;
    dir.y += dir_y * w;
    len_y = clamp(abs(dir_y) / max(len_y, 1e-5), 0.0, 1.0);
    len += len_y * len_y * w;
}}

vec4 fetch_lin(ivec2 base, int dx, int dy, ivec2 sz) {{
    ivec2 c = clamp(base + ivec2(dx, dy), ivec2(0), sz - 1);
    vec4 s = texelFetch(u_tex, c, 0);
    return vec4(srgb_to_linear(s.rgb), s.a);
}}

void easu_tap(
    inout vec3 acc_rgb,
    inout float acc_a,
    inout float acc_w,
    vec2 off,
    vec2 dir,
    vec2 len2,
    float lob,
    float clp,
    vec4 c
) {{
    vec2 v;
    v.x = (off.x * dir.x) + (off.y * dir.y);
    v.y = (off.x * (-dir.y)) + (off.y * dir.x);
    v *= len2;
    float d2 = min(dot(v, v), clp);
    float w_base = 1.5625 * pow(0.4 * d2 - 1.0, 2.0) - 0.5625;
    float w_win = lob * d2 - 1.0;
    float w = w_base * w_win * w_win;
    acc_rgb += c.rgb * (c.a * w);
    acc_a += c.a * w;
    acc_w += w;
}}

void main() {{
    ivec2 sz = ivec2(u_tex_size);
    vec2 pp = v_tc * u_tex_size - 0.5;
    vec2 fp = floor(pp);
    ivec2 base = ivec2(fp);
    vec2 p = pp - fp;

    // 12-tap neighborhood:
    //      b   c
    //  e   f   g   h
    //  i   j   k   l
    //      n   o
    vec4 b = fetch_lin(base,  0, -1, sz);
    vec4 c = fetch_lin(base,  1, -1, sz);
    vec4 e = fetch_lin(base, -1,  0, sz);
    vec4 f = fetch_lin(base,  0,  0, sz);
    vec4 g = fetch_lin(base,  1,  0, sz);
    vec4 h = fetch_lin(base,  2,  0, sz);
    vec4 i = fetch_lin(base, -1,  1, sz);
    vec4 j = fetch_lin(base,  0,  1, sz);
    vec4 k = fetch_lin(base,  1,  1, sz);
    vec4 l = fetch_lin(base,  2,  1, sz);
    vec4 n = fetch_lin(base,  0,  2, sz);
    vec4 o = fetch_lin(base,  1,  2, sz);

    float lB = easu_luma(b.rgb);
    float lC = easu_luma(c.rgb);
    float lE = easu_luma(e.rgb);
    float lF = easu_luma(f.rgb);
    float lG = easu_luma(g.rgb);
    float lH = easu_luma(h.rgb);
    float lI = easu_luma(i.rgb);
    float lJ = easu_luma(j.rgb);
    float lK = easu_luma(k.rgb);
    float lL = easu_luma(l.rgb);
    float lN = easu_luma(n.rgb);
    float lO = easu_luma(o.rgb);

    vec2 dir = vec2(0.0);
    float len = 0.0;
    float s_w = (1.0 - p.x) * (1.0 - p.y);
    float t_w = p.x * (1.0 - p.y);
    float u_w = (1.0 - p.x) * p.y;
    float v_w = p.x * p.y;

    easu_set(dir, len, s_w, lF, lB, lE, lG, lJ);
    easu_set(dir, len, t_w, lG, lC, lF, lH, lK);
    easu_set(dir, len, u_w, lJ, lF, lI, lK, lN);
    easu_set(dir, len, v_w, lK, lG, lJ, lL, lO);

    float dir2 = dot(dir, dir);
    if (dir2 < (1.0 / 32768.0)) {{
        dir = vec2(1.0, 0.0);
    }} else {{
        dir *= inversesqrt(dir2);
    }}

    len = clamp(len * 0.5, 0.0, 1.0);
    len *= len;

    float stretch = 1.0 / max(abs(dir.x), abs(dir.y));
    vec2 len2 = vec2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    float clp = 1.0 / lob;

    vec3 c_min = min(min(f.rgb, g.rgb), min(j.rgb, k.rgb));
    vec3 c_max = max(max(f.rgb, g.rgb), max(j.rgb, k.rgb));

    vec3 acc_rgb = vec3(0.0);
    float acc_a = 0.0;
    float acc_w = 0.0;

    easu_tap(acc_rgb, acc_a, acc_w, vec2( 0.0, -1.0) - p, dir, len2, lob, clp, b);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 1.0, -1.0) - p, dir, len2, lob, clp, c);
    easu_tap(acc_rgb, acc_a, acc_w, vec2(-1.0,  0.0) - p, dir, len2, lob, clp, e);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 0.0,  0.0) - p, dir, len2, lob, clp, f);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 1.0,  0.0) - p, dir, len2, lob, clp, g);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 2.0,  0.0) - p, dir, len2, lob, clp, h);
    easu_tap(acc_rgb, acc_a, acc_w, vec2(-1.0,  1.0) - p, dir, len2, lob, clp, i);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 0.0,  1.0) - p, dir, len2, lob, clp, j);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 1.0,  1.0) - p, dir, len2, lob, clp, k);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 2.0,  1.0) - p, dir, len2, lob, clp, l);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 0.0,  2.0) - p, dir, len2, lob, clp, n);
    easu_tap(acc_rgb, acc_a, acc_w, vec2( 1.0,  2.0) - p, dir, len2, lob, clp, o);

    float out_a = (abs(acc_w) > 1e-6) ? clamp(acc_a / acc_w, 0.0, 1.0) : 0.0;
    vec3 out_lin = (abs(acc_a) > 1e-6) ? clamp(acc_rgb / acc_a, c_min, c_max) : f.rgb;

    if (out_a < 0.999) {{
        ivec2 cell = ivec2(floor((gl_FragCoord.xy + u_clip_origin) / 10.0));
        bool even = ((cell.x + cell.y) & 1) == 0;
        vec3 chk = even ? vec3(0.086, 0.098, 0.133) : vec3(0.133, 0.153, 0.212);
        vec3 bg = mix(u_bg_linear, srgb_to_linear(chk), 0.85);
        out_lin = mix(bg, out_lin, out_a);
    }}

    frag_color = vec4(out_lin, 1.0);
}}
"#
    )
}

fn rcas_frag_src() -> String {
    format!(
        r#"#version 330 core
{SRGB_HELPERS}
uniform sampler2D u_upscaled;
uniform ivec2 u_clip_size;
uniform vec2 u_clip_origin;
uniform float u_phys_scale;
uniform float u_sharpness;
out vec4 frag_color;

vec3 fetch_nb(ivec2 coord, ivec2 max_c, vec3 fallback_lin) {{
    ivec2 c = clamp(coord, ivec2(0), max_c);
    vec4 s = texelFetch(u_upscaled, c, 0);
    vec3 lin = (s.a < 0.5) ? fallback_lin : s.rgb;
    return linear_to_srgb(lin);
}}

float rcas_luma(vec3 c) {{
    return 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
}}

void main() {{
    ivec2 max_c = max(u_clip_size - 1, ivec2(0));
    ivec2 p = clamp(ivec2(floor(gl_FragCoord.xy - u_clip_origin)), ivec2(0), max_c);
    vec4 ce = texelFetch(u_upscaled, p, 0);
    if (ce.a < 0.5 || u_sharpness <= 0.001) {{
        frag_color = vec4(linear_to_srgb(ce.rgb), 1.0);
        return;
    }}

    int step_px = max(1, int(round(clamp(u_phys_scale * 0.42, 1.0, 3.5))));
    vec3 e = linear_to_srgb(ce.rgb);
    vec3 b = fetch_nb(p + ivec2(0, -step_px), max_c, ce.rgb);
    vec3 d = fetch_nb(p + ivec2(-step_px, 0), max_c, ce.rgb);
    vec3 f = fetch_nb(p + ivec2(step_px, 0), max_c, ce.rgb);
    vec3 h = fetch_nb(p + ivec2(0, step_px), max_c, ce.rgb);

    vec3 min4 = min(min(b, d), min(f, h));
    vec3 max4 = max(max(b, d), max(f, h));
    vec3 mn = min(min4, e);
    vec3 mx = max(max4, e);

    vec3 hit_min = mn / max(4.0 * max4, vec3(1e-5));
    vec3 hit_max = (1.0 - mx) / max(4.0 * (1.0 - min4), vec3(1e-5));
    vec3 limit_vec = min(hit_min, hit_max);
    float limit_amp = min(limit_vec.r, min(limit_vec.g, limit_vec.b));

    float l_e = rcas_luma(e);
    float l_min = min(min(rcas_luma(b), rcas_luma(d)), min(rcas_luma(f), rcas_luma(h)));
    float l_max = max(max(rcas_luma(b), rcas_luma(d)), max(rcas_luma(f), rcas_luma(h)));
    float l_avg = 0.25 * (rcas_luma(b) + rcas_luma(d) + rcas_luma(f) + rcas_luma(h));
    float nz = clamp(1.0 - 0.5 * abs(l_e - l_avg) / max(l_max - l_min, 1e-4), 0.25, 1.0);

    float max_lobe = 0.1875 * clamp(u_sharpness, 0.0, 1.0);
    float lobe = -min(limit_amp, max_lobe) * nz;
    vec3 out_srgb = clamp((lobe * (b + d + f + h) + e) / (4.0 * lobe + 1.0), 0.0, 1.0);

    frag_color = vec4(out_srgb, 1.0);
}}
"#
    )
}

struct ShaderProgram {
    program: glow::Program,
}

impl ShaderProgram {
    unsafe fn new(gl: &glow::Context, vert_src: &str, frag_src: &str) -> Result<Self, String> {
        let vs = compile_shader(gl, glow::VERTEX_SHADER, vert_src)?;
        let fs = match compile_shader(gl, glow::FRAGMENT_SHADER, frag_src) {
            Ok(s) => s,
            Err(e) => {
                gl.delete_shader(vs);
                return Err(e);
            }
        };
        let program = gl.create_program().map_err(|e| format!("create_program: {e}"))?;
        gl.attach_shader(program, vs);
        gl.attach_shader(program, fs);
        gl.link_program(program);
        let ok = gl.get_program_link_status(program);
        let log = gl.get_program_info_log(program);
        gl.detach_shader(program, vs);
        gl.detach_shader(program, fs);
        gl.delete_shader(vs);
        gl.delete_shader(fs);
        if !ok {
            gl.delete_program(program);
            return Err(format!("program link failed: {log}"));
        }
        Ok(Self { program })
    }
}

unsafe fn compile_shader(
    gl: &glow::Context,
    kind: u32,
    src: &str,
) -> Result<glow::Shader, String> {
    let sh = gl.create_shader(kind).map_err(|e| format!("create_shader: {e}"))?;
    gl.shader_source(sh, src);
    gl.compile_shader(sh);
    if !gl.get_shader_compile_status(sh) {
        let log = gl.get_shader_info_log(sh);
        gl.delete_shader(sh);
        return Err(format!("shader compile failed: {log}"));
    }
    Ok(sh)
}

fn mip_levels_for(w: u32, h: u32) -> i32 {
    if w.max(h) <= 256 {
        return 0;
    }
    let mut levels = 0;
    let (mut cw, mut ch) = (w, h);
    while cw > 64 && ch > 64 && levels < 6 {
        cw = (cw / 2).max(1);
        ch = (ch / 2).max(1);
        levels += 1;
    }
    levels
}

struct ImageSlot {
    tex: glow::Texture,
    frame_id: u64,
    w: u32,
    h: u32,
    max_lod: i32,
}

struct VideoSlot {
    tex_rgba: glow::Texture,
    tex_enhanced: glow::Texture,
    tex_y: glow::Texture,
    tex_u: glow::Texture,
    tex_v: glow::Texture,
    seq: u64,
    enhanced_seq: u64,
    enhanced_strength_q: i32,
    w: u32,
    h: u32,
    chroma_w: u32,
    chroma_h: u32,
    max_lod: i32,
    mips_built: bool,
    enhanced_mips_built: bool,
    allocated_rgba: bool,
    allocated_enhanced: bool,
    allocated_yuv: bool,
}

struct MipShader {
    prog: ShaderProgram,
    u_src: Option<glow::UniformLocation>,
    u_src_level: Option<glow::UniformLocation>,
    u_src_size: Option<glow::UniformLocation>,
    u_dst_size: Option<glow::UniformLocation>,
}

struct YuvShader {
    prog: ShaderProgram,
    u_y: Option<glow::UniformLocation>,
    u_u: Option<glow::UniformLocation>,
    u_v: Option<glow::UniformLocation>,
    u_luma_size: Option<glow::UniformLocation>,
    u_chroma_size: Option<glow::UniformLocation>,
    u_is_420: Option<glow::UniformLocation>,
    u_matrix: Option<glow::UniformLocation>,
    u_full_range: Option<glow::UniformLocation>,
}

struct EasuShader {
    prog: ShaderProgram,
    u_quad: Option<glow::UniformLocation>,
    u_tex: Option<glow::UniformLocation>,
    u_tex_size: Option<glow::UniformLocation>,
    u_bg_linear: Option<glow::UniformLocation>,
    u_clip_origin: Option<glow::UniformLocation>,
}

struct RcasShader {
    prog: ShaderProgram,
    u_quad: Option<glow::UniformLocation>,
    u_upscaled: Option<glow::UniformLocation>,
    u_clip_size: Option<glow::UniformLocation>,
    u_clip_origin: Option<glow::UniformLocation>,
    u_phys_scale: Option<glow::UniformLocation>,
    u_sharpness: Option<glow::UniformLocation>,
}

struct RestoreShader {
    prog: ShaderProgram,
    u_src: Option<glow::UniformLocation>,
    u_size: Option<glow::UniformLocation>,
    u_strength: Option<glow::UniformLocation>,
}

pub struct MediaGlRenderer {
    max_texture_side: u32,
    vao: glow::VertexArray,
    fbo: glow::Framebuffer,

    present_prog: ShaderProgram,
    u_quad: Option<glow::UniformLocation>,
    u_tex: Option<glow::UniformLocation>,
    u_tex_size: Option<glow::UniformLocation>,
    u_phys_scale: Option<glow::UniformLocation>,
    u_max_lod: Option<glow::UniformLocation>,
    u_filter_mode: Option<glow::UniformLocation>,
    u_bg_linear: Option<glow::UniformLocation>,

    mip_shader: Option<MipShader>,
    yuv_shader: Option<YuvShader>,
    easu_shader: Option<EasuShader>,
    rcas_shader: Option<RcasShader>,
    restore_shader: Option<RestoreShader>,

    upscale_tex: Option<(glow::Texture, i32, i32)>,
    image_slot: Option<ImageSlot>,
    video_slot: Option<VideoSlot>,
    destroyed: bool,
}

impl MediaGlRenderer {
    /// Initializes VAO, FBO, and ONLY `present_prog`; secondary programs compile lazily.
    pub fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            let max_side = (gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) as u32).clamp(2048, 16384);
            let vao = gl.create_vertex_array().map_err(|e| format!("create_vao: {e}"))?;
            let fbo = gl.create_framebuffer().map_err(|e| format!("create_fbo: {e}"))?;

            let present_prog = ShaderProgram::new(gl, QUAD_VERT, &present_frag_src())?;
            let u_quad = gl.get_uniform_location(present_prog.program, "u_quad");
            let u_tex = gl.get_uniform_location(present_prog.program, "u_tex");
            let u_tex_size = gl.get_uniform_location(present_prog.program, "u_tex_size");
            let u_phys_scale = gl.get_uniform_location(present_prog.program, "u_phys_scale");
            let u_max_lod = gl.get_uniform_location(present_prog.program, "u_max_lod");
            let u_filter_mode = gl.get_uniform_location(present_prog.program, "u_filter_mode");
            let u_bg_linear = gl.get_uniform_location(present_prog.program, "u_bg_linear");

            Ok(Self {
                max_texture_side: max_side,
                vao,
                fbo,
                present_prog,
                u_quad,
                u_tex,
                u_tex_size,
                u_phys_scale,
                u_max_lod,
                u_filter_mode,
                u_bg_linear,
                mip_shader: None,
                yuv_shader: None,
                easu_shader: None,
                rcas_shader: None,
                restore_shader: None,
                upscale_tex: None,
                image_slot: None,
                video_slot: None,
                destroyed: false,
            })
        }
    }

    pub fn max_texture_side(&self) -> u32 {
        self.max_texture_side
    }

    pub fn uploaded_image_frame_id(&self) -> Option<u64> {
        self.image_slot.as_ref().map(|s| s.frame_id)
    }

    pub fn release_image_slot(&mut self, gl: &glow::Context) {
        if let Some(s) = self.image_slot.take() {
            unsafe { gl.delete_texture(s.tex) };
        }
    }

    pub fn release_video_slot(&mut self, gl: &glow::Context) {
        if let Some((t, _, _)) = self.upscale_tex.take() {
            unsafe { gl.delete_texture(t) };
        }
        if let Some(s) = self.video_slot.take() {
            unsafe {
                gl.delete_texture(s.tex_rgba);
                gl.delete_texture(s.tex_enhanced);
                gl.delete_texture(s.tex_y);
                gl.delete_texture(s.tex_u);
                gl.delete_texture(s.tex_v);
            }
        }
    }

    unsafe fn ensure_mip_shader(&mut self, gl: &glow::Context) -> Option<&MipShader> {
        if self.mip_shader.is_none() {
            let prog = ShaderProgram::new(gl, FULLSCREEN_VERT, &mip_frag_src()).ok()?;
            self.mip_shader = Some(MipShader {
                u_src: gl.get_uniform_location(prog.program, "u_src"),
                u_src_level: gl.get_uniform_location(prog.program, "u_src_level"),
                u_src_size: gl.get_uniform_location(prog.program, "u_src_size"),
                u_dst_size: gl.get_uniform_location(prog.program, "u_dst_size"),
                prog,
            });
        }
        self.mip_shader.as_ref()
    }

    unsafe fn ensure_yuv_shader(&mut self, gl: &glow::Context) -> Option<&YuvShader> {
        if self.yuv_shader.is_none() {
            let prog = ShaderProgram::new(gl, FULLSCREEN_VERT, &yuv_frag_src()).ok()?;
            self.yuv_shader = Some(YuvShader {
                u_y: gl.get_uniform_location(prog.program, "u_tex_y"),
                u_u: gl.get_uniform_location(prog.program, "u_tex_u"),
                u_v: gl.get_uniform_location(prog.program, "u_tex_v"),
                u_luma_size: gl.get_uniform_location(prog.program, "u_luma_size"),
                u_chroma_size: gl.get_uniform_location(prog.program, "u_chroma_size"),
                u_is_420: gl.get_uniform_location(prog.program, "u_is_420"),
                u_matrix: gl.get_uniform_location(prog.program, "u_matrix"),
                u_full_range: gl.get_uniform_location(prog.program, "u_full_range"),
                prog,
            });
        }
        self.yuv_shader.as_ref()
    }

    unsafe fn ensure_restore_shader(&mut self, gl: &glow::Context) -> Option<&RestoreShader> {
        if self.restore_shader.is_none() {
            let prog = ShaderProgram::new(gl, FULLSCREEN_VERT, video_restore_frag_src()).ok()?;
            self.restore_shader = Some(RestoreShader {
                u_src: gl.get_uniform_location(prog.program, "u_src"),
                u_size: gl.get_uniform_location(prog.program, "u_size"),
                u_strength: gl.get_uniform_location(prog.program, "u_strength"),
                prog,
            });
        }
        self.restore_shader.as_ref()
    }

    unsafe fn ensure_easu_rcas_shaders(&mut self, gl: &glow::Context) -> bool {
        if self.easu_shader.is_none() {
            if let Ok(prog) = ShaderProgram::new(gl, QUAD_VERT, &easu_frag_src()) {
                self.easu_shader = Some(EasuShader {
                    u_quad: gl.get_uniform_location(prog.program, "u_quad"),
                    u_tex: gl.get_uniform_location(prog.program, "u_tex"),
                    u_tex_size: gl.get_uniform_location(prog.program, "u_tex_size"),
                    u_bg_linear: gl.get_uniform_location(prog.program, "u_bg_linear"),
                    u_clip_origin: gl.get_uniform_location(prog.program, "u_clip_origin"),
                    prog,
                });
            }
        }
        if self.rcas_shader.is_none() {
            if let Ok(prog) = ShaderProgram::new(gl, QUAD_VERT, &rcas_frag_src()) {
                self.rcas_shader = Some(RcasShader {
                    u_quad: gl.get_uniform_location(prog.program, "u_quad"),
                    u_upscaled: gl.get_uniform_location(prog.program, "u_upscaled"),
                    u_clip_size: gl.get_uniform_location(prog.program, "u_clip_size"),
                    u_clip_origin: gl.get_uniform_location(prog.program, "u_clip_origin"),
                    u_phys_scale: gl.get_uniform_location(prog.program, "u_phys_scale"),
                    u_sharpness: gl.get_uniform_location(prog.program, "u_sharpness"),
                    prog,
                });
            }
        }
        self.easu_shader.is_some() && self.rcas_shader.is_some()
    }

    unsafe fn upload_into_slot(
        &mut self,
        gl: &glow::Context,
        slot_opt: &mut Option<ImageSlot>,
        id: u64,
        w: u32,
        h: u32,
        img: &RgbaImage,
    ) -> Option<(glow::Texture, u32, u32, i32)> {
        let need_upload = slot_opt
            .as_ref()
            .map(|s| s.frame_id != id || s.w != w || s.h != h)
            .unwrap_or(true);
        if need_upload {
            let tex = match slot_opt.take() {
                Some(slot) => slot.tex,
                None => gl.create_texture().ok()?,
            };
            let max_lod = mip_levels_for(w, h);
            upload_rgba_with_levels(gl, tex, w, h, max_lod, img.as_raw());
            if max_lod > 0 {
                self.build_linear_mips(gl, tex, w, h, max_lod);
            }
            *slot_opt = Some(ImageSlot {
                tex,
                frame_id: id,
                w,
                h,
                max_lod,
            });
        }
        slot_opt.as_ref().map(|s| (s.tex, s.w, s.h, s.max_lod))
    }

    /// Draws an image frame onto the viewport using native OpenGL 3.3 presentation.
    /// When `frame_id` is already resident on GPU, draws directly without CPU pixels (`img: None`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        quad: [Pos2; 4],
        phys_scale: f32,
        filter: FilterMode,
        bg_linear: [f32; 3],
        frame_id: u64,
        img: Option<&RgbaImage>,
    ) {
        if self.destroyed {
            return;
        }
        unsafe {
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.vao));
            if let Some(s) = self.image_slot.as_ref().filter(|s| s.frame_id == frame_id) {
                let (tex, sw, sh, max_lod) = (s.tex, s.w, s.h, s.max_lod);
                self.present_texture(
                    gl, info, quad, tex, sw, sh, max_lod, phys_scale, filter, false, 0.0, bg_linear,
                );
                return;
            }
            let Some(img) = img else {
                return;
            };
            let w = img.width().min(self.max_texture_side);
            let h = img.height().min(self.max_texture_side);
            if w == 0 || h == 0 || img.width() != w || img.height() != h {
                return;
            }
            let mut slot_opt = self.image_slot.take();
            let uploaded = self.upload_into_slot(gl, &mut slot_opt, frame_id, w, h, img);
            self.image_slot = slot_opt;
            if let Some((tex, sw, sh, max_lod)) = uploaded {
                self.present_texture(
                    gl, info, quad, tex, sw, sh, max_lod, phys_scale, filter, false, 0.0, bg_linear,
                );
            }
        }
    }

    /// Uploads (when `frame.seq` changes) and draws a decoded video frame.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_video_frame(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        quad: [Pos2; 4],
        phys_scale: f32,
        filter: FilterMode,
        enable_fsr: bool,
        video_restore_strength: f32,
        bg_linear: [f32; 3],
        frame: &VideoFrame,
    ) {
        if self.destroyed || frame.width == 0 || frame.height == 0 {
            return;
        }
        let w = frame.width.min(self.max_texture_side);
        let h = frame.height.min(self.max_texture_side);

        unsafe {
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.vao));

            if self.video_slot.is_none() {
                let (Ok(tex_rgba), Ok(tex_enhanced), Ok(tex_y), Ok(tex_u), Ok(tex_v)) = (
                    gl.create_texture(),
                    gl.create_texture(),
                    gl.create_texture(),
                    gl.create_texture(),
                    gl.create_texture(),
                ) else {
                    return;
                };
                for t in [tex_rgba, tex_enhanced, tex_y, tex_u, tex_v] {
                    configure_tex_nearest(gl, t);
                }
                self.video_slot = Some(VideoSlot {
                    tex_rgba,
                    tex_enhanced,
                    tex_y,
                    tex_u,
                    tex_v,
                    seq: 0,
                    enhanced_seq: 0,
                    enhanced_strength_q: -1,
                    w: 0,
                    h: 0,
                    chroma_w: 0,
                    chroma_h: 0,
                    max_lod: 0,
                    mips_built: false,
                    enhanced_mips_built: false,
                    allocated_rgba: false,
                    allocated_enhanced: false,
                    allocated_yuv: false,
                });
            }

            let Some(mut slot) = self.video_slot.take() else {
                return;
            };

            let seq_changed = slot.seq != frame.seq;
            let size_changed = slot.w != w || slot.h != h;
            let max_lod = mip_levels_for(w, h);

            if seq_changed {
                slot.seq = frame.seq;
                slot.mips_built = false;
                slot.enhanced_mips_built = false;

                match frame.format {
                    FrameFormat::Rgba => {
                        if frame.data.len() == (w as usize) * (h as usize) * 4 {
                            upload_rgba_with_levels(gl, slot.tex_rgba, w, h, max_lod, &frame.data);
                            slot.w = w;
                            slot.h = h;
                            slot.max_lod = max_lod;
                            slot.allocated_rgba = true;
                        }
                    }
                    FrameFormat::Yuv420p | FrameFormat::Yuv444p => {
                        let is_420 = frame.format == FrameFormat::Yuv420p;
                        let cw = if is_420 { (w / 2).max(1) } else { w };
                        let ch = if is_420 { (h / 2).max(1) } else { h };
                        let y_len = (w as usize) * (h as usize);
                        let c_len = (cw as usize) * (ch as usize);
                        if frame.data.len() == y_len + c_len * 2 {
                            let y_plane = &frame.data[..y_len];
                            let u_plane = &frame.data[y_len..y_len + c_len];
                            let v_plane = &frame.data[y_len + c_len..];

                            let reallocate_yuv =
                                size_changed || !slot.allocated_yuv || slot.chroma_w != cw || slot.chroma_h != ch;

                            upload_r8(gl, slot.tex_y, w, h, y_plane, reallocate_yuv);
                            upload_r8(gl, slot.tex_u, cw, ch, u_plane, reallocate_yuv);
                            upload_r8(gl, slot.tex_v, cw, ch, v_plane, reallocate_yuv);
                            slot.allocated_yuv = true;
                            slot.chroma_w = cw;
                            slot.chroma_h = ch;

                            if size_changed || !slot.allocated_rgba || slot.max_lod != max_lod {
                                alloc_rgba_with_levels(gl, slot.tex_rgba, w, h, max_lod);
                                slot.w = w;
                                slot.h = h;
                                slot.max_lod = max_lod;
                                slot.allocated_rgba = true;
                                slot.allocated_enhanced = false;
                            }

                            self.run_yuv_to_rgba(
                                gl,
                                &slot,
                                is_420,
                                frame.matrix,
                                frame.range,
                            );
                        }
                    }
                }
            }

            if slot.allocated_rgba {
                let restore_active =
                    video_restore_strength > 0.001 && filter == FilterMode::SharpLanczos;
                if restore_active {
                    let strength_q = (video_restore_strength.clamp(0.0, 1.0) * 1000.0).round() as i32;
                    if !slot.allocated_enhanced || slot.max_lod != max_lod {
                        alloc_rgba_with_levels(gl, slot.tex_enhanced, slot.w, slot.h, slot.max_lod);
                        slot.allocated_enhanced = true;
                        slot.enhanced_seq = 0;
                        slot.enhanced_mips_built = false;
                    }
                    if slot.enhanced_seq != slot.seq || slot.enhanced_strength_q != strength_q {
                        self.run_video_restore(gl, &slot, video_restore_strength);
                        slot.enhanced_seq = slot.seq;
                        slot.enhanced_strength_q = strength_q;
                        slot.enhanced_mips_built = false;
                    }
                    if !slot.enhanced_mips_built && slot.max_lod > 0 && phys_scale < 0.5 {
                        self.build_linear_mips(gl, slot.tex_enhanced, slot.w, slot.h, slot.max_lod);
                        slot.enhanced_mips_built = true;
                    }
                    self.present_texture(
                        gl,
                        info,
                        quad,
                        slot.tex_enhanced,
                        slot.w,
                        slot.h,
                        if slot.enhanced_mips_built { slot.max_lod } else { 0 },
                        phys_scale,
                        filter,
                        enable_fsr,
                        video_restore_strength,
                        bg_linear,
                    );
                } else {
                    if let Some((utex, _, _)) = self.upscale_tex.take() {
                        gl.delete_texture(utex);
                    }
                    if !slot.mips_built && slot.max_lod > 0 && phys_scale < 0.5 {
                        self.build_linear_mips(gl, slot.tex_rgba, slot.w, slot.h, slot.max_lod);
                        slot.mips_built = true;
                    }
                    self.present_texture(
                        gl,
                        info,
                        quad,
                        slot.tex_rgba,
                        slot.w,
                        slot.h,
                        if slot.mips_built { slot.max_lod } else { 0 },
                        phys_scale,
                        filter,
                        enable_fsr,
                        0.0,
                        bg_linear,
                    );
                }
            }

            self.video_slot = Some(slot);
        }
    }

    unsafe fn run_video_restore(&mut self, gl: &glow::Context, slot: &VideoSlot, strength: f32) {
        let Some(prog_id) = self.ensure_restore_shader(gl).map(|s| s.prog.program) else {
            return;
        };
        let (u_vr_src, u_vr_size, u_vr_strength) = {
            let s = self.restore_shader.as_ref().expect("just created");
            (s.u_src, s.u_size, s.u_strength)
        };
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(slot.tex_enhanced),
            0,
        );
        gl.viewport(0, 0, slot.w as i32, slot.h as i32);

        gl.use_program(Some(prog_id));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(slot.tex_rgba));
        gl.uniform_1_i32(u_vr_src.as_ref(), 0);
        gl.uniform_2_i32(u_vr_size.as_ref(), slot.w as i32, slot.h as i32);
        gl.uniform_1_f32(u_vr_strength.as_ref(), strength);
        gl.draw_arrays(glow::TRIANGLES, 0, 6);

        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
    }

    unsafe fn run_yuv_to_rgba(
        &mut self,
        gl: &glow::Context,
        slot: &VideoSlot,
        is_420: bool,
        matrix: ColorMatrix,
        range: ColorRange,
    ) {
        let Some(prog_id) = self.ensure_yuv_shader(gl).map(|s| s.prog.program) else {
            return;
        };
        let (u_y, u_u, u_v, u_ls, u_cs, u_420, u_mat, u_rng) = {
            let s = self.yuv_shader.as_ref().expect("just created");
            (
                s.u_y,
                s.u_u,
                s.u_v,
                s.u_luma_size,
                s.u_chroma_size,
                s.u_is_420,
                s.u_matrix,
                s.u_full_range,
            )
        };
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(slot.tex_rgba),
            0,
        );
        gl.viewport(0, 0, slot.w as i32, slot.h as i32);

        gl.use_program(Some(prog_id));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(slot.tex_y));
        gl.uniform_1_i32(u_y.as_ref(), 0);

        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(slot.tex_u));
        gl.uniform_1_i32(u_u.as_ref(), 1);

        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, Some(slot.tex_v));
        gl.uniform_1_i32(u_v.as_ref(), 2);

        gl.uniform_2_i32(u_ls.as_ref(), slot.w as i32, slot.h as i32);
        gl.uniform_2_i32(u_cs.as_ref(), slot.chroma_w as i32, slot.chroma_h as i32);
        gl.uniform_1_i32(u_420.as_ref(), is_420 as i32);
        gl.uniform_1_i32(u_mat.as_ref(), matrix as i32);
        gl.uniform_1_i32(u_rng.as_ref(), (range == ColorRange::Full) as i32);

        gl.draw_arrays(glow::TRIANGLES, 0, 6);

        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
    }

    unsafe fn build_linear_mips(
        &mut self,
        gl: &glow::Context,
        tex: glow::Texture,
        w: u32,
        h: u32,
        max_lod: i32,
    ) {
        let Some(prog_id) = self.ensure_mip_shader(gl).map(|s| s.prog.program) else {
            return;
        };
        let (u_src, u_lvl, u_ssz, u_dsz) = {
            let s = self.mip_shader.as_ref().expect("just created");
            (s.u_src, s.u_src_level, s.u_src_size, s.u_dst_size)
        };
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        gl.use_program(Some(prog_id));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.uniform_1_i32(u_src.as_ref(), 0);

        let mut sw = w as i32;
        let mut sh = h as i32;

        for level in 1..=max_lod {
            let dw = (sw / 2).max(1);
            let dh = (sh / 2).max(1);

            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, level - 1);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, level - 1);

            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(tex),
                level,
            );
            gl.viewport(0, 0, dw, dh);

            gl.uniform_1_i32(u_lvl.as_ref(), level - 1);
            gl.uniform_2_i32(u_ssz.as_ref(), sw, sh);
            gl.uniform_2_i32(u_dsz.as_ref(), dw, dh);

            gl.draw_arrays(glow::TRIANGLES, 0, 6);

            sw = dw;
            sh = dh;
        }

        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, 0);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, max_lod);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
    }

    unsafe fn ensure_upscale_tex(&mut self, gl: &glow::Context, w: i32, h: i32) -> Option<glow::Texture> {
        if w <= 0 || h <= 0 {
            return None;
        }
        if let Some((tex, tw, th)) = self.upscale_tex {
            if tw == w && th == h {
                return Some(tex);
            }
        }
        let tex = match self.upscale_tex.take() {
            Some((t, _, _)) => t,
            None => gl.create_texture().ok()?,
        };
        configure_tex_nearest(gl, tex);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, 0);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA16F as i32,
            w,
            h,
            0,
            glow::RGBA,
            glow::FLOAT,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(tex),
            0,
        );
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    None,
                    0,
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                gl.delete_texture(tex);
                return None;
            }
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        self.upscale_tex = Some((tex, w, h));
        Some(tex)
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn present_texture(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        quad: [Pos2; 4],
        tex: glow::Texture,
        w: u32,
        h: u32,
        max_lod: i32,
        phys_scale: f32,
        filter: FilterMode,
        enable_fsr: bool,
        sharpness: f32,
        bg_linear: [f32; 3],
    ) {
        self.present_texture_with_wipe(
            gl, info, quad, tex, w, h, max_lod, phys_scale, filter, enable_fsr, sharpness,
            bg_linear, None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn present_texture_with_wipe(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        quad: [Pos2; 4],
        tex: glow::Texture,
        w: u32,
        h: u32,
        max_lod: i32,
        phys_scale: f32,
        filter: FilterMode,
        enable_fsr: bool,
        sharpness: f32,
        bg_linear: [f32; 3],
        wipe_x_points: Option<f32>,
    ) {
        let vp = info.viewport_in_pixels();
        if vp.width_px <= 0 || vp.height_px <= 0 {
            return;
        }
        let clip = info.clip_rect_in_pixels();
        if clip.width_px <= 0 || clip.height_px <= 0 {
            return;
        }
        let (sc_left, sc_width) = if let Some(wx) = wipe_x_points {
            let wipe_px = (wx * info.pixels_per_point).round() as i32;
            let left = clip.left_px.max(wipe_px);
            let right = clip.left_px + clip.width_px;
            let width = right - left;
            if width <= 0 {
                return;
            }
            (left, width)
        } else {
            (clip.left_px, clip.width_px)
        };

        let mut vp_ndc = [0.0f32; 8];
        for i in 0..4 {
            let qx_px = quad[i].x * info.pixels_per_point;
            let qy_px = quad[i].y * info.pixels_per_point;
            vp_ndc[i * 2] = ((qx_px - vp.left_px as f32) / vp.width_px as f32) * 2.0 - 1.0;
            vp_ndc[i * 2 + 1] = 1.0 - ((qy_px - vp.top_px as f32) / vp.height_px as f32) * 2.0;
        }

        if enable_fsr && filter == FilterMode::SharpLanczos && phys_scale > 1.002 && self.ensure_easu_rcas_shaders(gl) {
            if let Some(up_tex) = self.ensure_upscale_tex(gl, clip.width_px, clip.height_px) {
                let mut fbo_ndc = [0.0f32; 8];
                for i in 0..4 {
                    let qx_px = quad[i].x * info.pixels_per_point;
                    let qy_px = quad[i].y * info.pixels_per_point;
                    fbo_ndc[i * 2] =
                        ((qx_px - clip.left_px as f32) / clip.width_px as f32) * 2.0 - 1.0;
                    fbo_ndc[i * 2 + 1] =
                        1.0 - ((qy_px - clip.top_px as f32) / clip.height_px as f32) * 2.0;
                }

                let easu = self.easu_shader.as_ref().expect("easu ready");
                let rcas = self.rcas_shader.as_ref().expect("rcas ready");

                // Pass 1: Linear-light edge-directed FSR 1.0 EASU into offscreen clip FBO.
                gl.disable(glow::SCISSOR_TEST);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(up_tex),
                    0,
                );
                gl.viewport(0, 0, clip.width_px, clip.height_px);
                gl.clear_color(bg_linear[0], bg_linear[1], bg_linear[2], 0.0);
                gl.clear(glow::COLOR_BUFFER_BIT);

                gl.use_program(Some(easu.prog.program));
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                gl.uniform_2_f32_slice(easu.u_quad.as_ref(), &fbo_ndc);
                gl.uniform_1_i32(easu.u_tex.as_ref(), 0);
                gl.uniform_2_f32(easu.u_tex_size.as_ref(), w as f32, h as f32);
                gl.uniform_3_f32(
                    easu.u_bg_linear.as_ref(),
                    bg_linear[0],
                    bg_linear[1],
                    bg_linear[2],
                );
                gl.uniform_2_f32(
                    easu.u_clip_origin.as_ref(),
                    clip.left_px as f32,
                    clip.from_bottom_px as f32,
                );
                gl.draw_arrays(glow::TRIANGLES, 0, 6);

                // Pass 2: Perceptual RCAS sharpening onto default framebuffer.
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(sc_left, clip.from_bottom_px, sc_width, clip.height_px);

                gl.use_program(Some(rcas.prog.program));
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(up_tex));
                gl.uniform_2_f32_slice(rcas.u_quad.as_ref(), &vp_ndc);
                gl.uniform_1_i32(rcas.u_upscaled.as_ref(), 0);
                gl.uniform_2_i32(rcas.u_clip_size.as_ref(), clip.width_px, clip.height_px);
                gl.uniform_2_f32(
                    rcas.u_clip_origin.as_ref(),
                    clip.left_px as f32,
                    clip.from_bottom_px as f32,
                );
                gl.uniform_1_f32(rcas.u_phys_scale.as_ref(), phys_scale);
                gl.uniform_1_f32(rcas.u_sharpness.as_ref(), sharpness);
                gl.draw_arrays(glow::TRIANGLES, 0, 6);

                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.bind_vertex_array(None);
                gl.use_program(None);
                return;
            }
        }

        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(sc_left, clip.from_bottom_px, sc_width, clip.height_px);

        gl.use_program(Some(self.present_prog.program));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));

        gl.uniform_2_f32_slice(self.u_quad.as_ref(), &vp_ndc);
        gl.uniform_1_i32(self.u_tex.as_ref(), 0);
        gl.uniform_2_f32(self.u_tex_size.as_ref(), w as f32, h as f32);
        gl.uniform_1_f32(self.u_phys_scale.as_ref(), phys_scale);
        gl.uniform_1_i32(self.u_max_lod.as_ref(), max_lod);
        gl.uniform_1_i32(
            self.u_filter_mode.as_ref(),
            match filter {
                FilterMode::SharpLanczos => 0,
                FilterMode::PixelNearest => 1,
            },
        );
        gl.uniform_3_f32(
            self.u_bg_linear.as_ref(),
            bg_linear[0],
            bg_linear[1],
            bg_linear[2],
        );

        gl.draw_arrays(glow::TRIANGLES, 0, 6);

        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.bind_vertex_array(None);
        gl.use_program(None);
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        self.release_image_slot(gl);
        self.release_video_slot(gl);
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.present_prog.program);
            if let Some(s) = self.mip_shader.take() {
                gl.delete_program(s.prog.program);
            }
            if let Some(s) = self.yuv_shader.take() {
                gl.delete_program(s.prog.program);
            }
            if let Some(s) = self.easu_shader.take() {
                gl.delete_program(s.prog.program);
            }
            if let Some(s) = self.rcas_shader.take() {
                gl.delete_program(s.prog.program);
            }
            if let Some(s) = self.restore_shader.take() {
                gl.delete_program(s.prog.program);
            }
        }
    }
}

unsafe fn configure_tex_nearest(gl: &glow::Context, tex: glow::Texture) {
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
}

unsafe fn upload_r8(
    gl: &glow::Context,
    tex: glow::Texture,
    w: u32,
    h: u32,
    data: &[u8],
    reallocate: bool,
) {
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    if reallocate {
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, 0);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::R8 as i32,
            w as i32,
            h as i32,
            0,
            glow::RED,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(data)),
        );
    } else {
        gl.tex_sub_image_2d(
            glow::TEXTURE_2D,
            0,
            0,
            0,
            w as i32,
            h as i32,
            glow::RED,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(data)),
        );
    }
}

unsafe fn alloc_rgba_with_levels(
    gl: &glow::Context,
    tex: glow::Texture,
    w: u32,
    h: u32,
    max_lod: i32,
) {
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, 0);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, max_lod);

    let mut lw = w as i32;
    let mut lh = h as i32;
    for level in 0..=max_lod {
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            level,
            glow::RGBA8 as i32,
            lw,
            lh,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        lw = (lw / 2).max(1);
        lh = (lh / 2).max(1);
    }
}

unsafe fn upload_rgba_with_levels(
    gl: &glow::Context,
    tex: glow::Texture,
    w: u32,
    h: u32,
    max_lod: i32,
    data: &[u8],
) {
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, 0);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, max_lod);

    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA8 as i32,
        w as i32,
        h as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(Some(data)),
    );

    let mut lw = w as i32;
    let mut lh = h as i32;
    for level in 1..=max_lod {
        lw = (lw / 2).max(1);
        lh = (lh / 2).max(1);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            level,
            glow::RGBA8 as i32,
            lw,
            lh,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
    }
}
