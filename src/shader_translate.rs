use crate::pkg::SceneVfs;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UniformType {
    Float,
    Vec2,
    Vec3,
    Vec4,
    Mat4,
}

#[derive(Debug, Clone)]
pub enum UniformDefault {
    Float(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Mat4([f32; 16]),
}

#[derive(Debug, Clone)]
pub struct UniformBinding {
    pub name: String,
    pub material_key: Option<String>,
    pub ty: UniformType,
    pub byte_offset: usize,
    pub default_val: UniformDefault,
}

#[derive(Debug, Clone)]
pub struct TranslatedProgram {
    pub vs_hlsl: String,
    pub ps_hlsl: String,
    pub vs_cb_size: usize,
    pub ps_cb_size: usize,
    pub vs_uniforms: Vec<UniformBinding>,
    pub ps_uniforms: Vec<UniformBinding>,
    pub texture_slots: Vec<u32>,
}

#[derive(Debug, Deserialize)]
struct ComboMeta {
    combo: Option<String>,
    default: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct UniformMeta {
    material: Option<String>,
    default: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
struct ParsedDecl {
    name: String,
    ty_str: String,
    material_key: Option<String>,
    default_raw: Option<serde_json::Value>,
}

pub fn extract_combo_defaults(src: &str, out: &mut HashMap<String, i32>) {
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(pos) = trimmed.find("[COMBO]") {
            let after = trimmed[pos + 7..].trim();
            if let Ok(meta) = serde_json::from_str::<ComboMeta>(after) {
                if let Some(name) = meta.combo {
                    let val = match meta.default {
                        Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(0) as i32,
                        Some(serde_json::Value::Bool(b)) => {
                            if b {
                                1
                            } else {
                                0
                            }
                        }
                        _ => 0,
                    };
                    out.entry(name).or_insert(val);
                }
            }
        }
    }
}

pub fn translate_shader_pair(
    vert_raw: &str,
    frag_raw: &str,
    combo_overrides: &HashMap<String, i32>,
    vfs: &mut SceneVfs,
) -> Result<TranslatedProgram, String> {
    let mut combos = HashMap::new();
    combos.insert("AUDIOPROCESSING".to_string(), 0);
    combos.insert("MASK".to_string(), 0);
    extract_combo_defaults(vert_raw, &mut combos);
    extract_combo_defaults(frag_raw, &mut combos);
    for (k, v) in combo_overrides {
        combos.insert(k.clone(), *v);
    }

    let vert_pp = preprocess(vert_raw, &combos, vfs, 0);
    let frag_pp = preprocess(frag_raw, &combos, vfs, 0);

    let vert_parsed = parse_stage(&vert_pp);
    let frag_parsed = parse_stage(&frag_pp);

    // Union of varyings across VS & PS so PSInput matches VS output layout
    let mut varyings: Vec<(String, String)> = Vec::new();
    for (ty, name) in vert_parsed
        .varyings
        .iter()
        .chain(frag_parsed.varyings.iter())
    {
        if !varyings.iter().any(|(_, n)| n == name) {
            varyings.push((ty.clone(), name.clone()));
        }
    }

    let mut tex_slots: HashSet<u32> = HashSet::new();
    for &s in vert_parsed
        .samplers
        .iter()
        .chain(frag_parsed.samplers.iter())
    {
        tex_slots.insert(s);
    }
    let mut texture_slots: Vec<u32> = tex_slots.into_iter().collect();
    texture_slots.sort_unstable();

    let (vs_cb_decl, vs_uniforms, vs_cb_size) = build_cbuffer(&vert_parsed.uniforms);
    let (ps_cb_decl, ps_uniforms, ps_cb_size) = build_cbuffer(&frag_parsed.uniforms);

    let vs_hlsl = build_vertex_hlsl(
        &vert_parsed,
        &varyings,
        &vs_cb_decl,
        &texture_slots,
        &combos,
    )?;
    let ps_hlsl = build_pixel_hlsl(
        &frag_parsed,
        &varyings,
        &ps_cb_decl,
        &texture_slots,
        &combos,
    )?;

    Ok(TranslatedProgram {
        vs_hlsl,
        ps_hlsl,
        vs_cb_size,
        ps_cb_size,
        vs_uniforms,
        ps_uniforms,
        texture_slots,
    })
}

pub fn generic_image_hlsl() -> (&'static str, &'static str) {
    let vs = r#"
cbuffer SceneCB : register(b0) {
    float4x4 g_ModelViewProjectionMatrix;
    float4 g_Color;
};
struct VSInput {
    float3 a_Position : POSITION;
    float2 a_TexCoord : TEXCOORD0;
};
struct PSInput {
    float4 sv_position : SV_Position;
    float2 v_TexCoord : TEXCOORD0;
    float4 v_Color : COLOR0;
};
PSInput main(VSInput _in) {
    PSInput _out;
    _out.sv_position = mul(float4(_in.a_Position, 1.0), g_ModelViewProjectionMatrix);
    _out.v_TexCoord = _in.a_TexCoord;
    _out.v_Color = g_Color;
    return _out;
}
"#;
    let ps = r#"
Texture2D g_Texture0 : register(t0);
SamplerState g_Texture0_sampler : register(s0);
struct PSInput {
    float4 sv_position : SV_Position;
    float2 v_TexCoord : TEXCOORD0;
    float4 v_Color : COLOR0;
};
float4 main(PSInput _in) : SV_Target0 {
    float4 tex = g_Texture0.Sample(g_Texture0_sampler, _in.v_TexCoord);
    return tex * _in.v_Color;
}
"#;
    (vs, ps)
}

fn preprocess(
    src: &str,
    defines: &HashMap<String, i32>,
    vfs: &mut SceneVfs,
    depth: u32,
) -> String {
    if depth > 8 {
        return String::new();
    }
    let mut local_defs = defines.clone();
    let mut out = String::with_capacity(src.len());
    // Stack of (parent_active, current_branch_active, any_branch_taken)
    let mut stack: Vec<(bool, bool, bool)> = Vec::new();

    for raw_line in src.lines() {
        let trimmed = raw_line.trim();
        let active = stack.last().map(|s| s.1).unwrap_or(true);

        if trimmed.starts_with("#if ") || trimmed.starts_with("#ifdef ") || trimmed.starts_with("#ifndef ") {
            let cond = if let Some(rest) = trimmed.strip_prefix("#ifdef ") {
                local_defs.contains_key(rest.trim())
            } else if let Some(rest) = trimmed.strip_prefix("#ifndef ") {
                !local_defs.contains_key(rest.trim())
            } else {
                let expr = trimmed.strip_prefix("#if ").unwrap_or("0");
                eval_if_expr(expr, &local_defs) != 0
            };
            let take = active && cond;
            stack.push((active, take, take));
            continue;
        }
        if trimmed.starts_with("#elif ") {
            if let Some((parent_active, cur_active, taken)) = stack.last_mut() {
                let expr = trimmed.strip_prefix("#elif ").unwrap_or("0");
                let cond = eval_if_expr(expr, &local_defs) != 0;
                if *parent_active && !*taken && cond {
                    *cur_active = true;
                    *taken = true;
                } else {
                    *cur_active = false;
                }
            }
            continue;
        }
        if trimmed == "#else" {
            if let Some((parent_active, cur_active, taken)) = stack.last_mut() {
                if *parent_active && !*taken {
                    *cur_active = true;
                    *taken = true;
                } else {
                    *cur_active = false;
                }
            }
            continue;
        }
        if trimmed == "#endif" {
            let _ = stack.pop();
            continue;
        }

        if !active {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("#include") {
            let inc_name = rest.trim().trim_matches('"').trim_matches('<').trim_matches('>');
            if inc_name.eq_ignore_ascii_case("common_blending.h") {
                if let Some(file_src) = vfs.read_text("shaders/common_blending.h") {
                    out.push_str(&preprocess(&file_src, &local_defs, vfs, depth + 1));
                } else {
                    out.push_str(BUILTIN_COMMON_BLENDING_HLSL);
                }
                out.push('\n');
                continue;
            }
            let candidates = [
                inc_name.to_string(),
                format!("shaders/{}", inc_name),
                format!("shaders/effects/{}", inc_name),
            ];
            for c in &candidates {
                if let Some(file_src) = vfs.read_text(c) {
                    out.push_str(&preprocess(&file_src, &local_defs, vfs, depth + 1));
                    out.push('\n');
                    break;
                }
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("#define ") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() == 2 && !parts[0].contains('(') {
                if let Ok(v) = parts[1].parse::<i32>() {
                    local_defs.insert(parts[0].to_string(), v);
                    continue;
                }
            } else if parts.len() == 1 && !parts[0].contains('(') {
                local_defs.insert(parts[0].to_string(), 1);
                continue;
            }
        }

        if trimmed.starts_with("#version") || trimmed.starts_with("precision ") {
            continue;
        }

        out.push_str(raw_line);
        out.push('\n');
    }

    out
}

fn eval_if_expr(expr: &str, defs: &HashMap<String, i32>) -> i32 {
    let expr = expr.split("//").next().unwrap_or("").trim();
    // Tokenize simple C preprocessor expressions: !, ==, !=, <=, >=, <, >, &&, ||, (, ), numbers, identifiers, defined(X)
    let tokens = tokenize_pp(expr);
    let mut idx = 0;
    parse_or(&tokens, &mut idx, defs)
}

#[derive(Debug, Clone)]
enum PpTok {
    Ident(String),
    Num(i32),
    Op(String),
    LParen,
    RParen,
}

fn tokenize_pp(s: &str) -> Vec<PpTok> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'(' {
            out.push(PpTok::LParen);
            i += 1;
        } else if c == b')' {
            out.push(PpTok::RParen);
            i += 1;
        } else if i + 1 < bytes.len()
            && matches!(
                &bytes[i..i + 2],
                b"==" | b"!=" | b"<=" | b">=" | b"&&" | b"||"
            )
        {
            out.push(PpTok::Op(String::from_utf8_lossy(&bytes[i..i + 2]).into_owned()));
            i += 2;
        } else if matches!(c, b'!' | b'<' | b'>' | b'+' | b'-') {
            out.push(PpTok::Op((c as char).to_string()));
            i += 1;
        } else if c.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let num = s[start..i].parse::<i32>().unwrap_or(0);
            out.push(PpTok::Num(num));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(PpTok::Ident(s[start..i].to_string()));
        } else {
            i += 1;
        }
    }
    out
}

fn parse_or(t: &[PpTok], i: &mut usize, d: &HashMap<String, i32>) -> i32 {
    let mut lhs = parse_and(t, i, d);
    while matches!(t.get(*i), Some(PpTok::Op(op)) if op == "||") {
        *i += 1;
        let rhs = parse_and(t, i, d);
        lhs = if lhs != 0 || rhs != 0 { 1 } else { 0 };
    }
    lhs
}

fn parse_and(t: &[PpTok], i: &mut usize, d: &HashMap<String, i32>) -> i32 {
    let mut lhs = parse_eq(t, i, d);
    while matches!(t.get(*i), Some(PpTok::Op(op)) if op == "&&") {
        *i += 1;
        let rhs = parse_eq(t, i, d);
        lhs = if lhs != 0 && rhs != 0 { 1 } else { 0 };
    }
    lhs
}

fn parse_eq(t: &[PpTok], i: &mut usize, d: &HashMap<String, i32>) -> i32 {
    let mut lhs = parse_rel(t, i, d);
    while let Some(PpTok::Op(op)) = t.get(*i) {
        if op == "==" || op == "!=" {
            let is_eq = op == "==";
            *i += 1;
            let rhs = parse_rel(t, i, d);
            lhs = if is_eq {
                (lhs == rhs) as i32
            } else {
                (lhs != rhs) as i32
            };
        } else {
            break;
        }
    }
    lhs
}

fn parse_rel(t: &[PpTok], i: &mut usize, d: &HashMap<String, i32>) -> i32 {
    let mut lhs = parse_unary(t, i, d);
    while let Some(PpTok::Op(op)) = t.get(*i) {
        if matches!(op.as_str(), "<" | "<=" | ">" | ">=") {
            let op_s = op.clone();
            *i += 1;
            let rhs = parse_unary(t, i, d);
            lhs = match op_s.as_str() {
                "<" => (lhs < rhs) as i32,
                "<=" => (lhs <= rhs) as i32,
                ">" => (lhs > rhs) as i32,
                _ => (lhs >= rhs) as i32,
            };
        } else {
            break;
        }
    }
    lhs
}

fn parse_unary(t: &[PpTok], i: &mut usize, d: &HashMap<String, i32>) -> i32 {
    if matches!(t.get(*i), Some(PpTok::Op(op)) if op == "!") {
        *i += 1;
        return if parse_unary(t, i, d) == 0 { 1 } else { 0 };
    }
    if matches!(t.get(*i), Some(PpTok::Op(op)) if op == "-") {
        *i += 1;
        return -parse_unary(t, i, d);
    }
    match t.get(*i) {
        Some(PpTok::LParen) => {
            *i += 1;
            let v = parse_or(t, i, d);
            if matches!(t.get(*i), Some(PpTok::RParen)) {
                *i += 1;
            }
            v
        }
        Some(PpTok::Num(n)) => {
            *i += 1;
            *n
        }
        Some(PpTok::Ident(id)) => {
            *i += 1;
            if id == "defined" {
                let has_p = matches!(t.get(*i), Some(PpTok::LParen));
                if has_p {
                    *i += 1;
                }
                let res = if let Some(PpTok::Ident(target)) = t.get(*i) {
                    *i += 1;
                    d.contains_key(target) as i32
                } else {
                    0
                };
                if has_p && matches!(t.get(*i), Some(PpTok::RParen)) {
                    *i += 1;
                }
                res
            } else {
                *d.get(id).unwrap_or(&0)
            }
        }
        _ => 0,
    }
}

struct ParsedStage {
    uniforms: Vec<ParsedDecl>,
    samplers: Vec<u32>,
    attributes: Vec<(String, String)>,
    varyings: Vec<(String, String)>,
    body: String,
}

fn parse_stage(src: &str) -> ParsedStage {
    let mut uniforms = Vec::new();
    let mut samplers = Vec::new();
    let mut attributes = Vec::new();
    let mut varyings = Vec::new();
    let mut body = String::with_capacity(src.len());

    for line in src.lines() {
        let (code_part, comment_part) = match line.find("//") {
            Some(idx) => (line[..idx].trim(), Some(line[idx + 2..].trim())),
            None => (line.trim(), None),
        };

        if code_part.starts_with("uniform ") && code_part.ends_with(';') {
            let inner = code_part
                .strip_prefix("uniform ")
                .unwrap()
                .strip_suffix(';')
                .unwrap()
                .trim();
            let parts: Vec<&str> = inner.split_whitespace().collect();
            if parts.len() >= 2 {
                let ty = parts[0];
                let name = parts[1].split('[').next().unwrap_or(parts[1]).to_string();
                if ty == "sampler2D" {
                    if let Some(slot_str) = name.strip_prefix("g_Texture") {
                        if let Ok(slot) = slot_str.parse::<u32>() {
                            samplers.push(slot);
                        }
                    }
                    continue;
                }
                let mut material_key = None;
                let mut default_raw = None;
                if let Some(c) = comment_part {
                    if c.starts_with('{') {
                        if let Ok(meta) = serde_json::from_str::<UniformMeta>(c) {
                            material_key = meta.material;
                            default_raw = meta.default;
                        }
                    }
                }
                uniforms.push(ParsedDecl {
                    name,
                    ty_str: ty.to_string(),
                    material_key,
                    default_raw,
                });
                continue;
            }
        } else if code_part.starts_with("attribute ") && code_part.ends_with(';') {
            let inner = code_part
                .strip_prefix("attribute ")
                .unwrap()
                .strip_suffix(';')
                .unwrap()
                .trim();
            let parts: Vec<&str> = inner.split_whitespace().collect();
            if parts.len() >= 2 {
                attributes.push((glsl_type_to_hlsl(parts[0]).to_string(), parts[1].to_string()));
                continue;
            }
        } else if code_part.starts_with("varying ") && code_part.ends_with(';') {
            let inner = code_part
                .strip_prefix("varying ")
                .unwrap()
                .strip_suffix(';')
                .unwrap()
                .trim();
            let parts: Vec<&str> = inner.split_whitespace().collect();
            if parts.len() >= 2 {
                varyings.push((glsl_type_to_hlsl(parts[0]).to_string(), parts[1].to_string()));
                continue;
            }
        }

        body.push_str(line);
        body.push('\n');
    }

    ParsedStage {
        uniforms,
        samplers,
        attributes,
        varyings,
        body,
    }
}

fn glsl_type_to_hlsl(ty: &str) -> &str {
    match ty {
        "vec2" => "float2",
        "vec3" => "float3",
        "vec4" => "float4",
        "ivec2" => "int2",
        "ivec3" => "int3",
        "ivec4" => "int4",
        "mat4" => "float4x4",
        "mat3" => "float3x3",
        "mat2" => "float2x2",
        other => other,
    }
}

fn parse_default_val(ty: UniformType, raw: &Option<serde_json::Value>) -> UniformDefault {
    match ty {
        UniformType::Float => {
            let v = raw
                .as_ref()
                .and_then(|j| j.as_f64().or_else(|| j.as_str().and_then(|s| s.parse().ok())))
                .unwrap_or(0.0) as f32;
            UniformDefault::Float(v)
        }
        UniformType::Vec2 => {
            let v = parse_f32_list(raw).unwrap_or_else(|| vec![0.0, 0.0]);
            UniformDefault::Vec2([
                *v.first().unwrap_or(&0.0),
                *v.get(1).unwrap_or(&0.0),
            ])
        }
        UniformType::Vec3 => {
            let v = parse_f32_list(raw).unwrap_or_else(|| vec![1.0, 1.0, 1.0]);
            UniformDefault::Vec3([
                *v.first().unwrap_or(&1.0),
                *v.get(1).unwrap_or(&1.0),
                *v.get(2).unwrap_or(&1.0),
            ])
        }
        UniformType::Vec4 => {
            let v = parse_f32_list(raw).unwrap_or_else(|| vec![1.0, 1.0, 1.0, 1.0]);
            UniformDefault::Vec4([
                *v.first().unwrap_or(&1.0),
                *v.get(1).unwrap_or(&1.0),
                *v.get(2).unwrap_or(&1.0),
                *v.get(3).unwrap_or(&1.0),
            ])
        }
        UniformType::Mat4 => UniformDefault::Mat4([
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ]),
    }
}

pub fn parse_f32_list(raw: &Option<serde_json::Value>) -> Option<Vec<f32>> {
    match raw.as_ref()? {
        serde_json::Value::String(s) => {
            let vals: Vec<f32> = s
                .split_whitespace()
                .filter_map(|t| t.parse::<f32>().ok())
                .collect();
            if vals.is_empty() { None } else { Some(vals) }
        }
        serde_json::Value::Array(arr) => {
            let vals: Vec<f32> = arr
                .iter()
                .filter_map(|v| v.as_f64().map(|n| n as f32))
                .collect();
            if vals.is_empty() { None } else { Some(vals) }
        }
        serde_json::Value::Number(n) => Some(vec![n.as_f64()? as f32]),
        _ => None,
    }
}

fn build_cbuffer(decls: &[ParsedDecl]) -> (String, Vec<UniformBinding>, usize) {
    if decls.is_empty() {
        return (String::new(), Vec::new(), 0);
    }
    let mut hlsl = String::from("cbuffer SceneCB : register(b0) {\n");
    let mut bindings = Vec::new();
    let mut offset = 0usize;
    let mut pad_idx = 0usize;

    for d in decls {
        let ty = match d.ty_str.as_str() {
            "float" => UniformType::Float,
            "vec2" | "float2" => UniformType::Vec2,
            "vec3" | "float3" => UniformType::Vec3,
            "vec4" | "float4" => UniformType::Vec4,
            "mat4" | "float4x4" => UniformType::Mat4,
            _ => UniformType::Float,
        };
        let default_val = parse_default_val(ty, &d.default_raw);
        let hlsl_ty = glsl_type_to_hlsl(&d.ty_str);

        match ty {
            UniformType::Mat4 => {
                hlsl.push_str(&format!("    {} {};\n", hlsl_ty, d.name));
                bindings.push(UniformBinding {
                    name: d.name.clone(),
                    material_key: d.material_key.clone(),
                    ty,
                    byte_offset: offset,
                    default_val,
                });
                offset += 64;
            }
            UniformType::Vec4 => {
                hlsl.push_str(&format!("    {} {};\n", hlsl_ty, d.name));
                bindings.push(UniformBinding {
                    name: d.name.clone(),
                    material_key: d.material_key.clone(),
                    ty,
                    byte_offset: offset,
                    default_val,
                });
                offset += 16;
            }
            UniformType::Vec3 => {
                hlsl.push_str(&format!("    {} {};\n    float _pad_{};\n", hlsl_ty, d.name, pad_idx));
                pad_idx += 1;
                bindings.push(UniformBinding {
                    name: d.name.clone(),
                    material_key: d.material_key.clone(),
                    ty,
                    byte_offset: offset,
                    default_val,
                });
                offset += 16;
            }
            UniformType::Vec2 => {
                hlsl.push_str(&format!("    {} {};\n    float2 _pad_{};\n", hlsl_ty, d.name, pad_idx));
                pad_idx += 1;
                bindings.push(UniformBinding {
                    name: d.name.clone(),
                    material_key: d.material_key.clone(),
                    ty,
                    byte_offset: offset,
                    default_val,
                });
                offset += 16;
            }
            UniformType::Float => {
                hlsl.push_str(&format!("    {} {};\n    float3 _pad_{};\n", hlsl_ty, d.name, pad_idx));
                pad_idx += 1;
                bindings.push(UniformBinding {
                    name: d.name.clone(),
                    material_key: d.material_key.clone(),
                    ty,
                    byte_offset: offset,
                    default_val,
                });
                offset += 16;
            }
        }
    }
    hlsl.push_str("};\n");
    (hlsl, bindings, offset)
}

fn build_ps_input_struct(varyings: &[(String, String)]) -> String {
    let mut s = String::from("struct PSInput {\n    float4 sv_position : SV_Position;\n");
    for (idx, (ty, name)) in varyings.iter().enumerate() {
        s.push_str(&format!("    {} {} : TEXCOORD{};\n", ty, name, idx));
    }
    s.push_str("};\n");
    s
}

fn build_sampler_decls(slots: &[u32]) -> String {
    let mut s = String::new();
    for &slot in slots {
        s.push_str(&format!(
            "Texture2D g_Texture{0} : register(t{0});\nSamplerState g_Texture{0}_sampler : register(s{0});\n",
            slot
        ));
    }
    s
}

fn format_combo_defines(combos: &HashMap<String, i32>) -> String {
    let mut keys: Vec<&String> = combos.keys().collect();
    keys.sort();
    let mut s = String::new();
    for k in keys {
        // Never redefine HLSL semantic names like POSITION, TEXCOORD, COLOR, SV_Position
        if matches!(
            k.as_str(),
            "POSITION" | "TEXCOORD" | "COLOR" | "NORMAL" | "SV_Position" | "SV_Target"
        ) {
            continue;
        }
        s.push_str(&format!("#define {} {}\n", k, combos[k]));
    }
    s
}

fn build_vertex_hlsl(
    parsed: &ParsedStage,
    varyings: &[(String, String)],
    cb_decl: &str,
    tex_slots: &[u32],
    combos: &HashMap<String, i32>,
) -> Result<String, String> {
    let mut vs_in = String::from("struct VSInput {\n");
    if parsed.attributes.is_empty() {
        vs_in.push_str("    float3 a_Position : POSITION;\n    float2 a_TexCoord : TEXCOORD0;\n");
    } else {
        for (ty, name) in &parsed.attributes {
            let sem = if name.contains("Position") {
                "POSITION"
            } else if name.contains("Color") {
                "COLOR0"
            } else {
                "TEXCOORD0"
            };
            vs_in.push_str(&format!("    {} {} : {};\n", ty, name, sem));
        }
    }
    vs_in.push_str("};\n");

    let ps_in = build_ps_input_struct(varyings);
    let samplers = build_sampler_decls(tex_slots);
    let combo_defs = format_combo_defines(combos);
    let body = rewrite_glsl_body(&parsed.body);

    let (before_main, main_inner, after_main) = split_main(&body)?;
    let mut preamble = String::new();
    for (ty, name) in &parsed.attributes {
        preamble.push_str(&format!("    {} {} = _in.{};\n", ty, name, name));
    }
    for (ty, name) in varyings {
        preamble.push_str(&format!("    {} {} = ({})0;\n", ty, name, ty));
    }
    let mut epilogue = String::new();
    for (_, name) in varyings {
        epilogue.push_str(&format!("    _out.{} = {};\n", name, name));
    }
    epilogue.push_str("    return _out;\n");

    let inner = main_inner.replace("gl_Position", "_out.sv_position");
    Ok(format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\nPSInput main(VSInput _in) {{\n    PSInput _out = (PSInput)0;\n{}\n{}\n{}\n}}\n{}\n",
        HLSL_PREAMBLE,
        combo_defs,
        cb_decl,
        samplers,
        vs_in,
        ps_in,
        before_main,
        preamble,
        inner,
        epilogue,
        after_main
    ))
}

fn build_pixel_hlsl(
    parsed: &ParsedStage,
    varyings: &[(String, String)],
    cb_decl: &str,
    tex_slots: &[u32],
    combos: &HashMap<String, i32>,
) -> Result<String, String> {
    let ps_in = build_ps_input_struct(varyings);
    let samplers = build_sampler_decls(tex_slots);
    let combo_defs = format_combo_defines(combos);
    let body = rewrite_glsl_body(&parsed.body);

    let (before_main, main_inner, after_main) = split_main(&body)?;
    let mut preamble = String::from("    float4 gl_FragColor = float4(0.0, 0.0, 0.0, 1.0);\n");
    for (ty, name) in varyings {
        preamble.push_str(&format!("    {} {} = _in.{};\n", ty, name, name));
    }

    Ok(format!(
        "{}\n{}\n{}\n{}\n{}\n{}\nfloat4 main(PSInput _in) : SV_Target0 {{\n{}\n{}\n    return gl_FragColor;\n}}\n{}\n",
        HLSL_PREAMBLE,
        combo_defs,
        cb_decl,
        samplers,
        ps_in,
        before_main,
        preamble,
        main_inner,
        after_main
    ))
}

fn split_main(src: &str) -> Result<(String, String, String), String> {
    let idx = src
        .find("void main")
        .ok_or_else(|| "Shader has no void main()".to_string())?;
    let brace_open = src[idx..]
        .find('{')
        .map(|o| idx + o)
        .ok_or_else(|| "void main() missing '{'".to_string())?;
    let bytes = src.as_bytes();
    let mut depth = 0i32;
    let mut brace_close = None;
    for i in brace_open..bytes.len() {
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                brace_close = Some(i);
                break;
            }
        }
    }
    let close = brace_close.ok_or_else(|| "Unmatched brace in void main()".to_string())?;
    Ok((
        src[..idx].to_string(),
        src[brace_open + 1..close].to_string(),
        src[close + 1..].to_string(),
    ))
}

fn rewrite_glsl_body(src: &str) -> String {
    // 1. Rename HLSL reserved words used as variable names (e.g. `sample` in pulse.frag)
    let mut out = rename_reserved_idents(src);
    // 2. Convert single-arg vec2(x)/vec3(x)/vec4(x) scalar splats to ((floatN)(x))
    out = fix_single_arg_vec_splats(&out);
    out
}

fn rename_reserved_idents(src: &str) -> String {
    let reserved = ["sample", "linear", "point", "register", "sampler", "input", "output"];
    let mut result = String::with_capacity(src.len());
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let prev_is_dot = i > 0 && chars[i - 1] == '.';
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if !prev_is_dot && reserved.contains(&word.as_str()) {
                result.push_str("_we_");
            }
            result.push_str(&word);
        } else {
            result.push(chars[i]);
            i += 1;
        }
    }
    result
}

fn fix_single_arg_vec_splats(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let mut matched = None;
        for (pat, hlsl) in [
            ("vec2(", "float2"),
            ("vec3(", "float3"),
            ("vec4(", "float4"),
        ] {
            if src[i..].starts_with(pat)
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                matched = Some((pat.len(), hlsl));
                break;
            }
        }
        if let Some((plen, hlsl)) = matched {
            let arg_start = i + plen;
            let mut depth = 1i32;
            let mut has_comma = false;
            let mut j = arg_start;
            while j < bytes.len() && depth > 0 {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    b',' if depth == 1 => has_comma = true,
                    _ => {}
                }
                if depth > 0 {
                    j += 1;
                }
            }
            if depth == 0 && !has_comma {
                let inner = &src[arg_start..j];
                out.push_str(&format!("(({})({}))", hlsl, fix_single_arg_vec_splats(inner)));
                i = j + 1;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

const HLSL_PREAMBLE: &str = r#"
#define vec2 float2
#define vec3 float3
#define vec4 float4
#define ivec2 int2
#define ivec3 int3
#define ivec4 int4
#define mat4 float4x4
#define mat3 float3x3
#define mat2 float2x2
#define mix lerp
#define fract frac
#define mod(x, y) ((x) - (y) * floor((x) / (y)))
#define atan(y, x) atan2((y), (x))
#define dFdx ddx
#define dFdy ddy
#define CAST2(x) ((float2)(x))
#define CAST3(x) ((float3)(x))
#define CAST4(x) ((float4)(x))
#define CAST2X2(x) ((float2x2)(x))
#define CAST3X3(x) ((float3x3)(x))
#define CAST4X4(x) ((float4x4)(x))
#define texSample2D(tex, uv) tex.Sample(tex##_sampler, (uv))
#define texSample2DLod(tex, uv, lod) tex.SampleLevel(tex##_sampler, (uv), (lod))
#define texSample2DBias(tex, uv, bias) tex.SampleBias(tex##_sampler, (uv), (bias))
float _we_pow(float x, float y) { return (x <= 0.0) ? 0.0 : pow(x, y); }
float2 _we_pow(float2 x, float2 y) { return float2(_we_pow(x.x, y.x), _we_pow(x.y, y.y)); }
float3 _we_pow(float3 x, float3 y) { return float3(_we_pow(x.x, y.x), _we_pow(x.y, y.y), _we_pow(x.z, y.z)); }
float4 _we_pow(float4 x, float4 y) { return float4(_we_pow(x.x, y.x), _we_pow(x.y, y.y), _we_pow(x.z, y.z), _we_pow(x.w, y.w)); }
float2 _we_pow(float2 x, float y) { return _we_pow(x, (float2)y); }
float3 _we_pow(float3 x, float y) { return _we_pow(x, (float3)y); }
float4 _we_pow(float4 x, float y) { return _we_pow(x, (float4)y); }
#define pow _we_pow
"#;

const BUILTIN_COMMON_BLENDING_HLSL: &str = r#"
float _we_lum(float3 c) { return dot(c, float3(0.299, 0.587, 0.114)); }

float3 _we_overlay(float3 a, float3 b) {
    return float3(
        a.r < 0.5 ? (2.0 * a.r * b.r) : (1.0 - 2.0 * (1.0 - a.r) * (1.0 - b.r)),
        a.g < 0.5 ? (2.0 * a.g * b.g) : (1.0 - 2.0 * (1.0 - a.g) * (1.0 - b.g)),
        a.b < 0.5 ? (2.0 * a.b * b.b) : (1.0 - 2.0 * (1.0 - a.b) * (1.0 - b.b))
    );
}

float3 _we_softlight(float3 a, float3 b) {
    return (1.0 - 2.0 * b) * a * a + 2.0 * b * a;
}

float3 ApplyBlending(int mode, float3 a, float3 b, float opacity) {
    float3 blended = b;
    if (mode == 0) { blended = b; }
    else if (mode == 1) { blended = min(a, b); }
    else if (mode == 2) { blended = a * b; }
    else if (mode == 3) { blended = 1.0 - (1.0 - a) / max(b, 0.0001); }
    else if (mode == 4) { blended = max(0.0, a + b - 1.0); }
    else if (mode == 5) { blended = (_we_lum(a) < _we_lum(b)) ? a : b; }
    else if (mode == 6) { blended = max(a, b); }
    else if (mode == 7) { blended = 1.0 - (1.0 - a) * (1.0 - b); }
    else if (mode == 8) { blended = a / max(1.0 - b, 0.0001); }
    else if (mode == 9) { blended = a + b; }
    else if (mode == 10) { blended = (_we_lum(a) > _we_lum(b)) ? a : b; }
    else if (mode == 11) { blended = _we_overlay(a, b); }
    else if (mode == 12) { blended = _we_softlight(a, b); }
    else if (mode == 13) { blended = _we_overlay(b, a); }
    else if (mode == 14) { blended = (b < 0.5) ? (1.0 - (1.0 - a) / max(2.0 * b, 0.0001)) : (a / max(2.0 * (1.0 - b), 0.0001)); }
    else if (mode == 15) { blended = a + 2.0 * b - 1.0; }
    else if (mode == 16) { blended = (b < 0.5) ? min(a, 2.0 * b) : max(a, 2.0 * (b - 0.5)); }
    else if (mode == 17) { blended = step(1.0, a + b); }
    else if (mode == 18) { blended = abs(a - b); }
    else if (mode == 19) { blended = a + b - 2.0 * a * b; }
    else if (mode == 20) { blended = max(0.0, a - b); }
    else if (mode == 21) { blended = a / max(b, 0.0001); }
    else { blended = a + b; }
    return lerp(a, blended, opacity);
}
"#;
