//! Reference-grade OpenGL 3.3 Core media renderer for `fuwMediaReproducer`.
//!
//! Bypasses `egui_glow`'s forced gamma-space box mipmaps and dithering to provide:
//! - Exact bit-for-bit 1:1 `texelFetch` at 100% physical zoom (with pixel-grid snapping)
//! - Linear-light Lanczos-2 mipmap pyramid generation via offscreen FBO
//! - Linear-light Lanczos-3 downscaling with anti-ringing
//! - Linear-light Catmull-Rom bicubic upscaling with anti-ringing (and pixel grid at >=6x)
//! - GPU YUV420p / YUV444p -> sRGB conversion with 4x4 Catmull-Rom chroma upsampling
//!   and exact BT.601 / BT.709 / BT.2020 matrices and TV/Full range handling.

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
            (FilterMode::SharpLanczos, _) => "Lanczos",
            (FilterMode::PixelNearest, Language::En) => "Pixels",
            (FilterMode::PixelNearest, Language::Es) => "Píxeles",
        }
    }

    pub fn description(self, lang: Language) -> &'static str {
        match (self, lang) {
            (FilterMode::SharpLanczos, Language::En) => "Linear Lanczos-3 + anti-ringing",
            (FilterMode::SharpLanczos, Language::Es) => "Lanczos-3 lineal + anti-ringing",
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
    }} else if (u_phys_scale >= 6.0) {{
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
    tex_y: glow::Texture,
    tex_u: glow::Texture,
    tex_v: glow::Texture,
    seq: u64,
    w: u32,
    h: u32,
    chroma_w: u32,
    chroma_h: u32,
    max_lod: i32,
    mips_built: bool,
    allocated_rgba: bool,
    allocated_yuv: bool,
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

    mip_prog: ShaderProgram,
    u_mip_src: Option<glow::UniformLocation>,
    u_mip_src_level: Option<glow::UniformLocation>,
    u_mip_src_size: Option<glow::UniformLocation>,
    u_mip_dst_size: Option<glow::UniformLocation>,

    yuv_prog: ShaderProgram,
    u_yuv_y: Option<glow::UniformLocation>,
    u_yuv_u: Option<glow::UniformLocation>,
    u_yuv_v: Option<glow::UniformLocation>,
    u_yuv_luma_size: Option<glow::UniformLocation>,
    u_yuv_chroma_size: Option<glow::UniformLocation>,
    u_yuv_is_420: Option<glow::UniformLocation>,
    u_yuv_matrix: Option<glow::UniformLocation>,
    u_yuv_full_range: Option<glow::UniformLocation>,

    image_slot: Option<ImageSlot>,
    video_slot: Option<VideoSlot>,
    destroyed: bool,
}

impl MediaGlRenderer {
    pub fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            let max_side = (gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) as u32).clamp(2048, 16384);
            let vao = gl.create_vertex_array().map_err(|e| format!("create_vao: {e}"))?;
            let fbo = gl.create_framebuffer().map_err(|e| format!("create_fbo: {e}"))?;

            let present_prog = ShaderProgram::new(gl, QUAD_VERT, &present_frag_src())?;
            let mip_prog = ShaderProgram::new(gl, FULLSCREEN_VERT, &mip_frag_src())?;
            let yuv_prog = ShaderProgram::new(gl, FULLSCREEN_VERT, &yuv_frag_src())?;

            let u_quad = gl.get_uniform_location(present_prog.program, "u_quad");
            let u_tex = gl.get_uniform_location(present_prog.program, "u_tex");
            let u_tex_size = gl.get_uniform_location(present_prog.program, "u_tex_size");
            let u_phys_scale = gl.get_uniform_location(present_prog.program, "u_phys_scale");
            let u_max_lod = gl.get_uniform_location(present_prog.program, "u_max_lod");
            let u_filter_mode = gl.get_uniform_location(present_prog.program, "u_filter_mode");
            let u_bg_linear = gl.get_uniform_location(present_prog.program, "u_bg_linear");

            let u_mip_src = gl.get_uniform_location(mip_prog.program, "u_src");
            let u_mip_src_level = gl.get_uniform_location(mip_prog.program, "u_src_level");
            let u_mip_src_size = gl.get_uniform_location(mip_prog.program, "u_src_size");
            let u_mip_dst_size = gl.get_uniform_location(mip_prog.program, "u_dst_size");

            let u_yuv_y = gl.get_uniform_location(yuv_prog.program, "u_tex_y");
            let u_yuv_u = gl.get_uniform_location(yuv_prog.program, "u_tex_u");
            let u_yuv_v = gl.get_uniform_location(yuv_prog.program, "u_tex_v");
            let u_yuv_luma_size = gl.get_uniform_location(yuv_prog.program, "u_luma_size");
            let u_yuv_chroma_size = gl.get_uniform_location(yuv_prog.program, "u_chroma_size");
            let u_yuv_is_420 = gl.get_uniform_location(yuv_prog.program, "u_is_420");
            let u_yuv_matrix = gl.get_uniform_location(yuv_prog.program, "u_matrix");
            let u_yuv_full_range = gl.get_uniform_location(yuv_prog.program, "u_full_range");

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
                mip_prog,
                u_mip_src,
                u_mip_src_level,
                u_mip_src_size,
                u_mip_dst_size,
                yuv_prog,
                u_yuv_y,
                u_yuv_u,
                u_yuv_v,
                u_yuv_luma_size,
                u_yuv_chroma_size,
                u_yuv_is_420,
                u_yuv_matrix,
                u_yuv_full_range,
                image_slot: None,
                video_slot: None,
                destroyed: false,
            })
        }
    }

    pub fn max_texture_side(&self) -> u32 {
        self.max_texture_side
    }

    /// Draws an image frame onto the viewport using the custom OpenGL 3.3 pipeline.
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
        img: &RgbaImage,
    ) {
        if self.destroyed {
            return;
        }
        let w = img.width().min(self.max_texture_side);
        let h = img.height().min(self.max_texture_side);
        if w == 0 || h == 0 || img.width() != w || img.height() != h {
            return;
        }

        unsafe {
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.vao));

            let need_upload = self
                .image_slot
                .as_ref()
                .map(|s| s.frame_id != frame_id)
                .unwrap_or(true);

            if need_upload {
                let tex = match self.image_slot.take() {
                    Some(slot) => slot.tex,
                    None => match gl.create_texture() {
                        Ok(t) => t,
                        Err(_) => return,
                    },
                };
                let max_lod = mip_levels_for(w, h);
                upload_rgba_with_levels(gl, tex, w, h, max_lod, img.as_raw());
                if max_lod > 0 {
                    self.build_linear_mips(gl, tex, w, h, max_lod);
                }
                self.image_slot = Some(ImageSlot {
                    tex,
                    frame_id,
                    w,
                    h,
                    max_lod,
                });
            }

            if let Some(slot) = &self.image_slot {
                self.present_texture(
                    gl,
                    info,
                    quad,
                    slot.tex,
                    slot.w,
                    slot.h,
                    slot.max_lod,
                    phys_scale,
                    filter,
                    bg_linear,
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
                let (Ok(tex_rgba), Ok(tex_y), Ok(tex_u), Ok(tex_v)) = (
                    gl.create_texture(),
                    gl.create_texture(),
                    gl.create_texture(),
                    gl.create_texture(),
                ) else {
                    return;
                };
                for t in [tex_rgba, tex_y, tex_u, tex_v] {
                    configure_tex_nearest(gl, t);
                }
                self.video_slot = Some(VideoSlot {
                    tex_rgba,
                    tex_y,
                    tex_u,
                    tex_v,
                    seq: 0,
                    w: 0,
                    h: 0,
                    chroma_w: 0,
                    chroma_h: 0,
                    max_lod: 0,
                    mips_built: false,
                    allocated_rgba: false,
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

            // Only generate linear-light mips for video frames when actually downscaled below 50%.
            if slot.allocated_rgba && !slot.mips_built && slot.max_lod > 0 && phys_scale < 0.5 {
                self.build_linear_mips(gl, slot.tex_rgba, slot.w, slot.h, slot.max_lod);
                slot.mips_built = true;
            }

            if slot.allocated_rgba {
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
                    bg_linear,
                );
            }

            self.video_slot = Some(slot);
        }
    }

    unsafe fn run_yuv_to_rgba(
        &self,
        gl: &glow::Context,
        slot: &VideoSlot,
        is_420: bool,
        matrix: ColorMatrix,
        range: ColorRange,
    ) {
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

        gl.use_program(Some(self.yuv_prog.program));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(slot.tex_y));
        gl.uniform_1_i32(self.u_yuv_y.as_ref(), 0);

        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(slot.tex_u));
        gl.uniform_1_i32(self.u_yuv_u.as_ref(), 1);

        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, Some(slot.tex_v));
        gl.uniform_1_i32(self.u_yuv_v.as_ref(), 2);

        gl.uniform_2_i32(self.u_yuv_luma_size.as_ref(), slot.w as i32, slot.h as i32);
        gl.uniform_2_i32(
            self.u_yuv_chroma_size.as_ref(),
            slot.chroma_w as i32,
            slot.chroma_h as i32,
        );
        gl.uniform_1_i32(self.u_yuv_is_420.as_ref(), is_420 as i32);
        gl.uniform_1_i32(self.u_yuv_matrix.as_ref(), matrix as i32);
        gl.uniform_1_i32(
            self.u_yuv_full_range.as_ref(),
            (range == ColorRange::Full) as i32,
        );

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
        &self,
        gl: &glow::Context,
        tex: glow::Texture,
        w: u32,
        h: u32,
        max_lod: i32,
    ) {
        gl.disable(glow::SCISSOR_TEST);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
        gl.use_program(Some(self.mip_prog.program));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.uniform_1_i32(self.u_mip_src.as_ref(), 0);

        let mut sw = w as i32;
        let mut sh = h as i32;

        for level in 1..=max_lod {
            let dw = (sw / 2).max(1);
            let dh = (sh / 2).max(1);

            // Prevent feedback loop per OpenGL spec when reading level-1 and writing level.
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

            gl.uniform_1_i32(self.u_mip_src_level.as_ref(), level - 1);
            gl.uniform_2_i32(self.u_mip_src_size.as_ref(), sw, sh);
            gl.uniform_2_i32(self.u_mip_dst_size.as_ref(), dw, dh);

            gl.draw_arrays(glow::TRIANGLES, 0, 6);

            sw = dw;
            sh = dh;
        }

        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, 0);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, max_lod);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn present_texture(
        &self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        quad: [Pos2; 4],
        tex: glow::Texture,
        w: u32,
        h: u32,
        max_lod: i32,
        phys_scale: f32,
        filter: FilterMode,
        bg_linear: [f32; 3],
    ) {
        let vp = info.viewport_in_pixels();
        if vp.width_px <= 0 || vp.height_px <= 0 {
            return;
        }
        let clip = info.clip_rect_in_pixels();
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(
            clip.left_px,
            clip.from_bottom_px,
            clip.width_px,
            clip.height_px,
        );

        let mut ndc = [0.0f32; 8];
        for i in 0..4 {
            let qx_px = quad[i].x * info.pixels_per_point;
            let qy_px = quad[i].y * info.pixels_per_point;
            ndc[i * 2] = ((qx_px - vp.left_px as f32) / vp.width_px as f32) * 2.0 - 1.0;
            ndc[i * 2 + 1] = 1.0 - ((qy_px - vp.top_px as f32) / vp.height_px as f32) * 2.0;
        }

        gl.use_program(Some(self.present_prog.program));
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));

        gl.uniform_2_f32_slice(self.u_quad.as_ref(), &ndc);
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
        unsafe {
            if let Some(s) = self.image_slot.take() {
                gl.delete_texture(s.tex);
            }
            if let Some(s) = self.video_slot.take() {
                gl.delete_texture(s.tex_rgba);
                gl.delete_texture(s.tex_y);
                gl.delete_texture(s.tex_u);
                gl.delete_texture(s.tex_v);
            }
            gl.delete_framebuffer(self.fbo);
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.present_prog.program);
            gl.delete_program(self.mip_prog.program);
            gl.delete_program(self.yuv_prog.program);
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
