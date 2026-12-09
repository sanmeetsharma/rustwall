use crate::config::FitMode;
use crate::gfx::{
    compile_hlsl, create_blend_state, create_constant_buffer, create_sampler, BlendModeKind,
    GfxDevice,
};
use crate::pkg::SceneVfs;
use crate::power;
use crate::shader_translate::{
    generic_image_hlsl, parse_f32_list, translate_shader_pair, UniformBinding, UniformDefault,
    UniformType,
};
use crate::tex::{create_builtin_texture, load_tex_to_gpu, GpuTexture};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use windows::core::PCSTR;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11InputLayout, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BIND_VERTEX_BUFFER, D3D11_BUFFER_DESC, D3D11_INPUT_ELEMENT_DESC,
    D3D11_INPUT_PER_VERTEX_DATA, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT,
    DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};

#[derive(Debug, Deserialize)]
struct SceneJson {
    general: Option<SceneGeneral>,
    #[serde(default)]
    objects: Vec<SceneObjectJson>,
}

#[derive(Debug, Deserialize, Default)]
struct SceneGeneral {
    clearcolor: Option<String>,
    clearenabled: Option<bool>,
    bloom: Option<bool>,
    bloomstrength: Option<f32>,
    bloomthreshold: Option<f32>,
    orthogonalprojection: Option<OrthoProj>,
}

#[derive(Debug, Deserialize)]
struct OrthoProj {
    width: f32,
    height: f32,
}

#[derive(Debug, Deserialize)]
struct SceneObjectJson {
    visible: Option<bool>,
    image: Option<String>,
    alignment: Option<String>,
    origin: Option<String>,
    size: Option<String>,
    scale: Option<String>,
    color: Option<String>,
    alpha: Option<f32>,
    brightness: Option<f32>,
    #[serde(default)]
    effects: Vec<SceneEffectJson>,
}

#[derive(Debug, Deserialize)]
struct SceneEffectJson {
    file: Option<String>,
    visible: Option<bool>,
    #[serde(default)]
    passes: Vec<SceneEffectPassOverride>,
}

#[derive(Debug, Deserialize, Default)]
struct SceneEffectPassOverride {
    #[serde(default)]
    constantshadervalues: HashMap<String, serde_json::Value>,
    #[serde(default)]
    textures: Vec<Option<String>>,
    #[serde(default)]
    combos: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ModelJson {
    material: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EffectJson {
    #[serde(default)]
    passes: Vec<EffectPassRef>,
}

#[derive(Debug, Deserialize)]
struct EffectPassRef {
    material: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MaterialJson {
    #[serde(default)]
    passes: Vec<MaterialPassJson>,
}

#[derive(Debug, Deserialize)]
struct MaterialPassJson {
    shader: Option<String>,
    blending: Option<String>,
    #[serde(default)]
    textures: Vec<Option<String>>,
    #[serde(default)]
    combos: HashMap<String, serde_json::Value>,
    #[serde(default)]
    constantshadervalues: HashMap<String, serde_json::Value>,
}

struct RenderTarget {
    _tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

impl RenderTarget {
    fn new(device: &ID3D11Device, width: u32, height: u32, format: DXGI_FORMAT) -> Result<Self, String> {
        let width = width.max(1);
        let height = height.max(1);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        unsafe {
            let mut tex = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .map_err(|e| format!("RT CreateTexture2D failed: {:?}", e))?;
            let tex = tex.unwrap();
            let mut rtv = None;
            device
                .CreateRenderTargetView(&tex, None, Some(&mut rtv))
                .map_err(|e| format!("RT CreateRenderTargetView failed: {:?}", e))?;
            let mut srv = None;
            device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))
                .map_err(|e| format!("RT CreateShaderResourceView failed: {:?}", e))?;
            Ok(Self {
                _tex: tex,
                rtv: rtv.unwrap(),
                srv: srv.unwrap(),
                width,
                height,
            })
        }
    }
}

struct CompiledPipeline {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    vs_cb: Option<ID3D11Buffer>,
    ps_cb: Option<ID3D11Buffer>,
    vs_cb_buf: Vec<u8>,
    ps_cb_buf: Vec<u8>,
    vs_uniforms: Vec<UniformBinding>,
    ps_uniforms: Vec<UniformBinding>,
    texture_slots: Vec<u32>,
}

struct EffectPassRuntime {
    pipeline: CompiledPipeline,
    textures: HashMap<u32, GpuTexture>,
    constants: HashMap<String, serde_json::Value>,
}

struct SceneObjectRuntime {
    mvp: [f32; 16],
    color: [f32; 4],
    base_tex: Option<GpuTexture>,
    base_pipeline: Option<CompiledPipeline>,
    base_blend: BlendModeKind,
    effects: Vec<EffectPassRuntime>,
}

pub struct ScenePlayer {
    quad_vb: ID3D11Buffer,
    generic_vs: ID3D11VertexShader,
    generic_ps: ID3D11PixelShader,
    generic_layout: ID3D11InputLayout,
    generic_cb: ID3D11Buffer,
    bloom_vs: ID3D11VertexShader,
    bloom_extract_ps: ID3D11PixelShader,
    bloom_blur_ps: ID3D11PixelShader,
    present_ps: ID3D11PixelShader,
    post_cb: ID3D11Buffer,
    linear_clamp_sampler: ID3D11SamplerState,
    blend_opaque: ID3D11BlendState,
    blend_alpha: ID3D11BlendState,

    rt_a: RenderTarget,
    rt_b: RenderTarget,
    composite_rt: Option<RenderTarget>,
    bloom_a: Option<RenderTarget>,
    bloom_b: Option<RenderTarget>,

    scene_w: u32,
    scene_h: u32,
    clear_color: [f32; 4],
    clear_enabled: bool,
    bloom_enabled: bool,
    bloom_strength: f32,
    bloom_threshold: f32,

    objects: Vec<SceneObjectRuntime>,
    elapsed_time: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct QuadVertex {
    pos: [f32; 3],
    uv: [f32; 2],
}

impl ScenePlayer {
    pub fn open(
        gfx: &GfxDevice,
        root_dir: &Path,
        low_memory_mode: bool,
    ) -> Result<Self, String> {
        let mut vfs = SceneVfs::open(root_dir)?;
        let scene_text = vfs
            .read_text("scene.json")
            .ok_or_else(|| "scene.json not found in scene directory or scene.pkg".to_string())?;
        let scene: SceneJson = serde_json::from_str(&scene_text)
            .map_err(|e| format!("Failed to parse scene.json: {}", e))?;

        let general = scene.general.unwrap_or_default();
        let ortho_w = general
            .orthogonalprojection
            .as_ref()
            .map(|o| o.width)
            .unwrap_or(1920.0)
            .max(1.0);
        let ortho_h = general
            .orthogonalprojection
            .as_ref()
            .map(|o| o.height)
            .unwrap_or(1080.0)
            .max(1.0);

        // Cap scene offscreen resolution & large textures to monitor size in low-memory mode
        let (scene_w, scene_h, tex_cap) = if low_memory_mode {
            let mw = gfx.width.max(1) as f32;
            let mh = gfx.height.max(1) as f32;
            let scale = (mw / ortho_w).min(mh / ortho_h).min(1.0);
            let rw = ((ortho_w * scale).round() as u32).max(1);
            let rh = ((ortho_h * scale).round() as u32).max(1);
            (rw, rh, Some((gfx.width.max(1), gfx.height.max(1))))
        } else {
            (ortho_w.round() as u32, ortho_h.round() as u32, None)
        };

        let clear_rgb = parse_vec3_str(general.clearcolor.as_deref()).unwrap_or([0.0, 0.0, 0.0]);
        let clear_color = [clear_rgb[0], clear_rgb[1], clear_rgb[2], 1.0];
        let clear_enabled = general.clearenabled.unwrap_or(true);
        let bloom_enabled = general.bloom.unwrap_or(false) && general.bloomstrength.unwrap_or(0.0) > 0.001;
        let bloom_strength = general.bloomstrength.unwrap_or(0.14);
        let bloom_threshold = general.bloomthreshold.unwrap_or(0.5);

        let rt_format = if bloom_enabled {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_R8G8B8A8_UNORM
        };

        let rt_a = RenderTarget::new(&gfx.device, scene_w, scene_h, rt_format)?;
        let rt_b = RenderTarget::new(&gfx.device, scene_w, scene_h, rt_format)?;
        let visible_objs: Vec<&SceneObjectJson> = scene
            .objects
            .iter()
            .filter(|o| o.visible.unwrap_or(true))
            .collect();
        let composite_rt = if visible_objs.len() > 1 {
            Some(RenderTarget::new(&gfx.device, scene_w, scene_h, rt_format)?)
        } else {
            None
        };
        let (bloom_a, bloom_b) = if bloom_enabled {
            let bw = (scene_w / 4).max(64);
            let bh = (scene_h / 4).max(64);
            (
                Some(RenderTarget::new(&gfx.device, bw, bh, DXGI_FORMAT_R16G16B16A16_FLOAT)?),
                Some(RenderTarget::new(&gfx.device, bw, bh, DXGI_FORMAT_R16G16B16A16_FLOAT)?),
            )
        } else {
            (None, None)
        };

        let quad_vb = create_quad_vb(&gfx.device)?;
        let (gen_vs_src, gen_ps_src) = generic_image_hlsl();
        let gen_vs_bc = compile_hlsl(gen_vs_src, "main", "vs_5_0")?;
        let gen_ps_bc = compile_hlsl(gen_ps_src, "main", "ps_5_0")?;
        let generic_vs = create_vs(&gfx.device, &gen_vs_bc)?;
        let generic_ps = create_ps(&gfx.device, &gen_ps_bc)?;
        let generic_layout = create_input_layout(&gfx.device, &gen_vs_bc)?;
        let generic_cb = create_constant_buffer(&gfx.device, 80)
            .map_err(|e| format!("generic CB failed: {:?}", e))?;

        let bloom_vs_bc = compile_hlsl(POST_VS_HLSL, "main", "vs_5_0")?;
        let bloom_extract_bc = compile_hlsl(BLOOM_EXTRACT_PS_HLSL, "main", "ps_5_0")?;
        let bloom_blur_bc = compile_hlsl(BLOOM_BLUR_PS_HLSL, "main", "ps_5_0")?;
        let present_bc = compile_hlsl(PRESENT_PS_HLSL, "main", "ps_5_0")?;

        let bloom_vs = create_vs(&gfx.device, &bloom_vs_bc)?;
        let bloom_extract_ps = create_ps(&gfx.device, &bloom_extract_bc)?;
        let bloom_blur_ps = create_ps(&gfx.device, &bloom_blur_bc)?;
        let present_ps = create_ps(&gfx.device, &present_bc)?;
        let post_cb = create_constant_buffer(&gfx.device, 32)
            .map_err(|e| format!("post CB failed: {:?}", e))?;

        let linear_clamp_sampler = create_sampler(&gfx.device, true, false)
            .map_err(|e| format!("sampler failed: {:?}", e))?;
        let blend_opaque = create_blend_state(&gfx.device, BlendModeKind::Opaque)
            .map_err(|e| format!("blend opaque failed: {:?}", e))?;
        let blend_alpha = create_blend_state(&gfx.device, BlendModeKind::AlphaBlend)
            .map_err(|e| format!("blend alpha failed: {:?}", e))?;

        let mut tex_cache: HashMap<String, GpuTexture> = HashMap::new();
        let mut objects = Vec::new();

        for obj in visible_objs {
            let Some(ref model_rel) = obj.image else {
                continue;
            };
            let Some(model_txt) = vfs.read_text(model_rel) else {
                continue;
            };
            let model: ModelJson = serde_json::from_str(&model_txt)
                .map_err(|e| format!("Model JSON {} parse failed: {}", model_rel, e))?;
            let Some(mat_rel) = model.material else {
                continue;
            };
            let Some(mat_txt) = vfs.read_text(&mat_rel) else {
                continue;
            };
            let mat: MaterialJson = serde_json::from_str(&mat_txt)
                .map_err(|e| format!("Material JSON {} parse failed: {}", mat_rel, e))?;
            let Some(base_pass) = mat.passes.first() else {
                continue;
            };

            let base_tex = if let Some(Some(tex_name)) = base_pass.textures.first() {
                Some(load_cached_texture(
                    &gfx.device,
                    &mut vfs,
                    &mut tex_cache,
                    tex_name,
                    tex_cap,
                )?)
            } else {
                None
            };

            let shader_name = base_pass.shader.as_deref().unwrap_or("genericimage2");
            let base_pipeline = if !shader_name.eq_ignore_ascii_case("genericimage2")
                && !shader_name.eq_ignore_ascii_case("genericimage")
            {
                let v_path = format!("shaders/{}.vert", shader_name);
                let f_path = format!("shaders/{}.frag", shader_name);
                if let (Some(vs_src), Some(ps_src)) = (vfs.read_text(&v_path), vfs.read_text(&f_path)) {
                    let combos = parse_combo_map(&base_pass.combos);
                    let prog = translate_shader_pair(&vs_src, &ps_src, &combos, &mut vfs)?;
                    Some(compile_pipeline(&gfx.device, prog)?)
                } else {
                    None
                }
            } else {
                None
            };

            let blend_kind = match base_pass.blending.as_deref() {
                Some("normal") | Some("opaque") => BlendModeKind::Opaque,
                Some("additive") => BlendModeKind::Additive,
                _ => BlendModeKind::AlphaBlend,
            };

            let mvp = compute_object_mvp(obj, ortho_w, ortho_h);
            let rgb = parse_vec3_str(obj.color.as_deref()).unwrap_or([1.0, 1.0, 1.0]);
            let brightness = obj.brightness.unwrap_or(1.0);
            let alpha = obj.alpha.unwrap_or(1.0);
            let color = [
                rgb[0] * brightness,
                rgb[1] * brightness,
                rgb[2] * brightness,
                alpha,
            ];

            let mut effect_passes = Vec::new();
            for eff in &obj.effects {
                if !eff.visible.unwrap_or(true) {
                    continue;
                }
                let Some(ref eff_file) = eff.file else {
                    continue;
                };
                let Some(eff_txt) = vfs.read_text(eff_file) else {
                    continue;
                };
                let eff_json: EffectJson = serde_json::from_str(&eff_txt)
                    .map_err(|e| format!("Effect {} parse failed: {}", eff_file, e))?;

                for (p_idx, p_ref) in eff_json.passes.iter().enumerate() {
                    let Some(ref p_mat_path) = p_ref.material else {
                        continue;
                    };
                    let Some(p_mat_txt) = vfs.read_text(p_mat_path) else {
                        continue;
                    };
                    let p_mat: MaterialJson = serde_json::from_str(&p_mat_txt)
                        .map_err(|e| format!("Effect material {} parse failed: {}", p_mat_path, e))?;

                    for (mp_idx, mp) in p_mat.passes.iter().enumerate() {
                        let shader_id = mp
                            .shader
                            .as_deref()
                            .ok_or_else(|| format!("Effect material {} missing shader", p_mat_path))?;
                        let v_path = format!("shaders/{}.vert", shader_id);
                        let f_path = format!("shaders/{}.frag", shader_id);
                        let vs_src = vfs
                            .read_text(&v_path)
                            .ok_or_else(|| format!("Missing vertex shader: {}", v_path))?;
                        let ps_src = vfs
                            .read_text(&f_path)
                            .ok_or_else(|| format!("Missing fragment shader: {}", f_path))?;

                        let pass_override = eff.passes.get(p_idx + mp_idx);
                        let mut combos = parse_combo_map(&mp.combos);
                        if let Some(ov) = pass_override {
                            for (k, v) in parse_combo_map(&ov.combos) {
                                combos.insert(k, v);
                            }
                        }

                        // Merge texture list: pass_override overrides material defaults where Some
                        let max_slots = mp
                            .textures
                            .len()
                            .max(pass_override.map(|o| o.textures.len()).unwrap_or(0));
                        let mut resolved_tex_names: Vec<Option<String>> = vec![None; max_slots];
                        for i in 0..max_slots {
                            if let Some(Some(t)) = mp.textures.get(i) {
                                resolved_tex_names[i] = Some(t.clone());
                            }
                            if let Some(ov) = pass_override {
                                if let Some(Some(t)) = ov.textures.get(i) {
                                    resolved_tex_names[i] = Some(t.clone());
                                }
                            }
                        }
                        if resolved_tex_names.get(2).and_then(|o| o.as_ref()).is_some() {
                            combos.entry("MASK".to_string()).or_insert(1);
                        }

                        let prog = translate_shader_pair(&vs_src, &ps_src, &combos, &mut vfs)?;
                        let pipeline = compile_pipeline(&gfx.device, prog)?;

                        let mut textures = HashMap::new();
                        for (slot, maybe_name) in resolved_tex_names.iter().enumerate() {
                            if slot == 0 {
                                // Slot 0 is framebuffer from previous pass
                                continue;
                            }
                            if let Some(name) = maybe_name {
                                let gpu_tex = load_cached_texture(
                                    &gfx.device,
                                    &mut vfs,
                                    &mut tex_cache,
                                    name,
                                    tex_cap,
                                )?;
                                textures.insert(slot as u32, gpu_tex);
                            }
                        }

                        // Ensure every texture slot referenced by the shader (except slot 0) has a valid fallback
                        for &slot in &pipeline.texture_slots {
                            if slot > 0 && !textures.contains_key(&slot) {
                                let fallback = create_builtin_texture(&gfx.device, "util/white")?;
                                textures.insert(slot, fallback);
                            }
                        }

                        let mut constants = mp.constantshadervalues.clone();
                        if let Some(ov) = pass_override {
                            for (k, v) in &ov.constantshadervalues {
                                constants.insert(k.clone(), v.clone());
                            }
                        }

                        effect_passes.push(EffectPassRuntime {
                            pipeline,
                            textures,
                            constants,
                        });
                    }
                }
            }

            objects.push(SceneObjectRuntime {
                mvp,
                color,
                base_tex,
                base_pipeline,
                base_blend: blend_kind,
                effects: effect_passes,
            });
        }

        // Drop texture cache & VFS handles before returning, then trim working set
        drop(tex_cache);
        drop(vfs);
        power::trim_working_set();

        Ok(Self {
            quad_vb,
            generic_vs,
            generic_ps,
            generic_layout,
            generic_cb,
            bloom_vs,
            bloom_extract_ps,
            bloom_blur_ps,
            present_ps,
            post_cb,
            linear_clamp_sampler,
            blend_opaque,
            blend_alpha,
            rt_a,
            rt_b,
            composite_rt,
            bloom_a,
            bloom_b,
            scene_w,
            scene_h,
            clear_color,
            clear_enabled,
            bloom_enabled,
            bloom_strength,
            bloom_threshold,
            objects,
            elapsed_time: 0.0,
        })
    }

    pub fn scene_size(&self) -> (u32, u32) {
        (self.scene_w, self.scene_h)
    }

    pub fn render(&mut self, gfx: &GfxDevice, dt: f32, fit_mode: FitMode) {
        self.elapsed_time += dt;
        let ctx = &gfx.context;
        let identity = IDENTITY_MAT4;

        unsafe {
            let stride = std::mem::size_of::<QuadVertex>() as u32;
            let offset = 0u32;
            ctx.IASetVertexBuffers(0, 1, Some(&Some(self.quad_vb.clone())), Some(&stride), Some(&offset));
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            let blend_factor = [1.0f32; 4];

            if let Some(ref comp) = self.composite_rt {
                ctx.ClearRenderTargetView(&comp.rtv, &self.clear_color);
            }

            let multi_obj = self.composite_rt.is_some();

            for obj in &self.objects {
                let clear = if multi_obj {
                    [0.0, 0.0, 0.0, 0.0]
                } else if self.clear_enabled {
                    self.clear_color
                } else {
                    [0.0, 0.0, 0.0, 1.0]
                };

                // 1. Render base image into rt_a
                ctx.ClearRenderTargetView(&self.rt_a.rtv, &clear);
                let vp = make_viewport(self.rt_a.width, self.rt_a.height);
                ctx.RSSetViewports(Some(&[vp]));
                ctx.OMSetRenderTargets(Some(&[Some(self.rt_a.rtv.clone())]), None);
                ctx.OMSetBlendState(
                    if multi_obj || obj.base_blend != BlendModeKind::Opaque {
                        &self.blend_alpha
                    } else {
                        &self.blend_opaque
                    },
                    Some(&blend_factor),
                    0xFFFF_FFFF,
                );

                if let Some(ref base_tex) = obj.base_tex {
                    if let Some(ref custom_pipe) = obj.base_pipeline {
                        let mut extra = HashMap::new();
                        extra.insert(0, base_tex);
                        draw_compiled_pipeline(
                            ctx,
                            custom_pipe,
                            &obj.mvp,
                            self.elapsed_time,
                            dt,
                            &extra,
                            &HashMap::new(),
                        );
                    } else {
                        let mut cb_data = [0u8; 80];
                        write_mat4(&mut cb_data, 0, &obj.mvp);
                        write_f32x4(&mut cb_data, 64, &obj.color);
                        ctx.UpdateSubresource(&self.generic_cb, 0, None, cb_data.as_ptr() as *const _, 0, 0);
                        ctx.IASetInputLayout(&self.generic_layout);
                        ctx.VSSetShader(&self.generic_vs, None);
                        ctx.PSSetShader(&self.generic_ps, None);
                        ctx.VSSetConstantBuffers(0, Some(&[Some(self.generic_cb.clone())]));
                        ctx.PSSetShaderResources(0, Some(&[Some(base_tex.srv.clone())]));
                        ctx.PSSetSamplers(0, Some(&[Some(base_tex.sampler.clone())]));
                        ctx.Draw(4, 0);
                    }
                }

                // Unbind SRVs before ping-pong passes
                unbind_srvs(ctx, 8);

                // 2. Run effect passes: read from rt_a -> write to rt_b -> swap
                let mut src_is_a = true;
                for pass in &obj.effects {
                    let (src_rt, dst_rt) = if src_is_a {
                        (&self.rt_a, &self.rt_b)
                    } else {
                        (&self.rt_b, &self.rt_a)
                    };

                    let vp = make_viewport(dst_rt.width, dst_rt.height);
                    ctx.RSSetViewports(Some(&[vp]));
                    ctx.OMSetRenderTargets(Some(&[Some(dst_rt.rtv.clone())]), None);
                    ctx.OMSetBlendState(&self.blend_opaque, Some(&blend_factor), 0xFFFF_FFFF);

                    let fb_tex = GpuTexture {
                        _texture: src_rt._tex.clone(),
                        srv: src_rt.srv.clone(),
                        sampler: self.linear_clamp_sampler.clone(),
                        tex_width: src_rt.width,
                        tex_height: src_rt.height,
                        img_width: src_rt.width,
                        img_height: src_rt.height,
                    };
                    let mut bound: HashMap<u32, &GpuTexture> = HashMap::new();
                    bound.insert(0, &fb_tex);
                    for (slot, t) in &pass.textures {
                        bound.insert(*slot, t);
                    }

                    draw_compiled_pipeline(
                        ctx,
                        &pass.pipeline,
                        &identity,
                        self.elapsed_time,
                        dt,
                        &bound,
                        &pass.constants,
                    );
                    unbind_srvs(ctx, 8);
                    src_is_a = !src_is_a;
                }

                let final_obj_rt = if src_is_a { &self.rt_a } else { &self.rt_b };
                if let Some(ref comp) = self.composite_rt {
                    let vp = make_viewport(comp.width, comp.height);
                    ctx.RSSetViewports(Some(&[vp]));
                    ctx.OMSetRenderTargets(Some(&[Some(comp.rtv.clone())]), None);
                    ctx.OMSetBlendState(&self.blend_alpha, Some(&blend_factor), 0xFFFF_FFFF);

                    let mut cb_data = [0u8; 80];
                    write_mat4(&mut cb_data, 0, &identity);
                    write_f32x4(&mut cb_data, 64, &[1.0, 1.0, 1.0, 1.0]);
                    ctx.UpdateSubresource(&self.generic_cb, 0, None, cb_data.as_ptr() as *const _, 0, 0);
                    ctx.IASetInputLayout(&self.generic_layout);
                    ctx.VSSetShader(&self.generic_vs, None);
                    ctx.PSSetShader(&self.generic_ps, None);
                    ctx.VSSetConstantBuffers(0, Some(&[Some(self.generic_cb.clone())]));
                    ctx.PSSetShaderResources(0, Some(&[Some(final_obj_rt.srv.clone())]));
                    ctx.PSSetSamplers(0, Some(&[Some(self.linear_clamp_sampler.clone())]));
                    ctx.Draw(4, 0);
                    unbind_srvs(ctx, 2);
                }
            }

            // Determine final scene SRV
            let scene_srv = if let Some(ref comp) = self.composite_rt {
                &comp.srv
            } else {
                let total_passes: usize = self.objects.first().map(|o| o.effects.len()).unwrap_or(0);
                if total_passes % 2 == 0 {
                    &self.rt_a.srv
                } else {
                    &self.rt_b.srv
                }
            };

            // 3. Optional Bloom pass
            let mut bloom_srv: Option<&ID3D11ShaderResourceView> = None;
            if self.bloom_enabled {
                if let (Some(ref ba), Some(ref bb)) = (&self.bloom_a, &self.bloom_b) {
                    ctx.OMSetBlendState(&self.blend_opaque, Some(&blend_factor), 0xFFFF_FFFF);
                    ctx.IASetInputLayout(&self.generic_layout);
                    ctx.VSSetShader(&self.bloom_vs, None);

                    // Extract + downsample to bloom_a
                    let vp = make_viewport(ba.width, ba.height);
                    ctx.RSSetViewports(Some(&[vp]));
                    ctx.OMSetRenderTargets(Some(&[Some(ba.rtv.clone())]), None);
                    let mut post_data = [0u8; 32];
                    write_f32x4(
                        &mut post_data,
                        0,
                        &[self.bloom_threshold, self.bloom_strength, 1.0 / ba.width as f32, 1.0 / ba.height as f32],
                    );
                    write_f32x4(&mut post_data, 16, &[1.0, 0.0, 1.0, 1.0]);
                    ctx.UpdateSubresource(&self.post_cb, 0, None, post_data.as_ptr() as *const _, 0, 0);
                    ctx.PSSetConstantBuffers(0, Some(&[Some(self.post_cb.clone())]));
                    ctx.PSSetShader(&self.bloom_extract_ps, None);
                    ctx.PSSetShaderResources(0, Some(&[Some(scene_srv.clone())]));
                    ctx.PSSetSamplers(0, Some(&[Some(self.linear_clamp_sampler.clone())]));
                    ctx.Draw(4, 0);
                    unbind_srvs(ctx, 2);

                    // Horizontal blur: bloom_a -> bloom_b
                    ctx.OMSetRenderTargets(Some(&[Some(bb.rtv.clone())]), None);
                    write_f32x4(&mut post_data, 16, &[1.0 / ba.width as f32, 0.0, 0.0, 0.0]);
                    ctx.UpdateSubresource(&self.post_cb, 0, None, post_data.as_ptr() as *const _, 0, 0);
                    ctx.PSSetShader(&self.bloom_blur_ps, None);
                    ctx.PSSetShaderResources(0, Some(&[Some(ba.srv.clone())]));
                    ctx.Draw(4, 0);
                    unbind_srvs(ctx, 2);

                    // Vertical blur: bloom_b -> bloom_a
                    ctx.OMSetRenderTargets(Some(&[Some(ba.rtv.clone())]), None);
                    write_f32x4(&mut post_data, 16, &[0.0, 1.0 / ba.height as f32, 0.0, 0.0]);
                    ctx.UpdateSubresource(&self.post_cb, 0, None, post_data.as_ptr() as *const _, 0, 0);
                    ctx.PSSetShaderResources(0, Some(&[Some(bb.srv.clone())]));
                    ctx.Draw(4, 0);
                    unbind_srvs(ctx, 2);

                    bloom_srv = Some(&ba.srv);
                }
            }

            // 4. Present onto swapchain backbuffer with FitMode
            if let Some(ref back_rtv) = gfx.rtv {
                let vp = gfx.viewport();
                ctx.RSSetViewports(Some(&[vp]));
                ctx.OMSetRenderTargets(Some(&[Some(back_rtv.clone())]), None);
                ctx.OMSetBlendState(&self.blend_opaque, Some(&blend_factor), 0xFFFF_FFFF);

                let (uv_scale, uv_offset) =
                    compute_present_uv_transform(self.scene_w, self.scene_h, gfx.width, gfx.height, fit_mode);

                let mut post_data = [0u8; 32];
                write_f32x4(
                    &mut post_data,
                    0,
                    &[
                        self.bloom_threshold,
                        if bloom_srv.is_some() { self.bloom_strength } else { 0.0 },
                        uv_scale[0],
                        uv_scale[1],
                    ],
                );
                write_f32x4(&mut post_data, 16, &[uv_offset[0], uv_offset[1], 0.0, 0.0]);
                ctx.UpdateSubresource(&self.post_cb, 0, None, post_data.as_ptr() as *const _, 0, 0);

                ctx.IASetInputLayout(&self.generic_layout);
                ctx.VSSetShader(&self.bloom_vs, None);
                ctx.PSSetShader(&self.present_ps, None);
                ctx.PSSetConstantBuffers(0, Some(&[Some(self.post_cb.clone())]));
                let srvs = [
                    Some(scene_srv.clone()),
                    bloom_srv.cloned(),
                ];
                ctx.PSSetShaderResources(0, Some(&srvs));
                let smps = [
                    Some(self.linear_clamp_sampler.clone()),
                    Some(self.linear_clamp_sampler.clone()),
                ];
                ctx.PSSetSamplers(0, Some(&smps));
                ctx.Draw(4, 0);
                unbind_srvs(ctx, 2);
            }
        }
    }
}

unsafe fn draw_compiled_pipeline(
    ctx: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    pipe: &CompiledPipeline,
    mvp: &[f32; 16],
    time: f32,
    dt: f32,
    textures: &HashMap<u32, &GpuTexture>,
    constants: &HashMap<String, serde_json::Value>,
) {
    ctx.IASetInputLayout(&pipe.layout);
    ctx.VSSetShader(&pipe.vs, None);
    ctx.PSSetShader(&pipe.ps, None);

    if let Some(ref cb) = pipe.vs_cb {
        let mut buf = pipe.vs_cb_buf.clone();
        fill_cbuffer(&pipe.vs_uniforms, &mut buf, mvp, time, dt, textures, constants);
        ctx.UpdateSubresource(cb, 0, None, buf.as_ptr() as *const _, 0, 0);
        ctx.VSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
    }
    if let Some(ref cb) = pipe.ps_cb {
        let mut buf = pipe.ps_cb_buf.clone();
        fill_cbuffer(&pipe.ps_uniforms, &mut buf, mvp, time, dt, textures, constants);
        ctx.UpdateSubresource(cb, 0, None, buf.as_ptr() as *const _, 0, 0);
        ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
    }

    for &slot in &pipe.texture_slots {
        if let Some(tex) = textures.get(&slot) {
            ctx.VSSetShaderResources(slot, Some(&[Some(tex.srv.clone())]));
            ctx.VSSetSamplers(slot, Some(&[Some(tex.sampler.clone())]));
            ctx.PSSetShaderResources(slot, Some(&[Some(tex.srv.clone())]));
            ctx.PSSetSamplers(slot, Some(&[Some(tex.sampler.clone())]));
        }
    }

    ctx.Draw(4, 0);
}

fn fill_cbuffer(
    bindings: &[UniformBinding],
    buf: &mut [u8],
    mvp: &[f32; 16],
    time: f32,
    dt: f32,
    textures: &HashMap<u32, &GpuTexture>,
    constants: &HashMap<String, serde_json::Value>,
) {
    for u in bindings {
        if u.name == "g_ModelViewProjectionMatrix" {
            write_mat4(buf, u.byte_offset, mvp);
            continue;
        }
        if u.name == "g_Time" {
            write_f32(buf, u.byte_offset, time);
            continue;
        }
        if u.name == "g_Frametime" {
            write_f32(buf, u.byte_offset, dt);
            continue;
        }
        if let Some(slot_str) = u
            .name
            .strip_prefix("g_Texture")
            .and_then(|s| s.strip_suffix("Resolution"))
        {
            if let Ok(slot) = slot_str.parse::<u32>() {
                if let Some(tex) = textures.get(&slot) {
                    write_f32x4(buf, u.byte_offset, &tex.resolution_vec4());
                } else {
                    write_f32x4(buf, u.byte_offset, &[1.0, 1.0, 1.0, 1.0]);
                }
                continue;
            }
        }

        // Check material constantshadervalues override
        let override_val = u.material_key.as_ref().and_then(|k| constants.get(k));
        if let Some(ov) = override_val {
            if let Some(nums) = parse_f32_list(&Some(ov.clone())) {
                match u.ty {
                    UniformType::Float => write_f32(buf, u.byte_offset, *nums.first().unwrap_or(&0.0)),
                    UniformType::Vec2 => write_f32x2(
                        buf,
                        u.byte_offset,
                        [*nums.first().unwrap_or(&0.0), *nums.get(1).unwrap_or(&0.0)],
                    ),
                    UniformType::Vec3 => write_f32x3(
                        buf,
                        u.byte_offset,
                        [
                            *nums.first().unwrap_or(&1.0),
                            *nums.get(1).unwrap_or(&1.0),
                            *nums.get(2).unwrap_or(&1.0),
                        ],
                    ),
                    UniformType::Vec4 => write_f32x4(
                        buf,
                        u.byte_offset,
                        &[
                            *nums.first().unwrap_or(&1.0),
                            *nums.get(1).unwrap_or(&1.0),
                            *nums.get(2).unwrap_or(&1.0),
                            *nums.get(3).unwrap_or(&1.0),
                        ],
                    ),
                    UniformType::Mat4 => {}
                }
                continue;
            }
        }

        // Default from shader annotation
        match &u.default_val {
            UniformDefault::Float(v) => write_f32(buf, u.byte_offset, *v),
            UniformDefault::Vec2(v) => write_f32x2(buf, u.byte_offset, *v),
            UniformDefault::Vec3(v) => write_f32x3(buf, u.byte_offset, *v),
            UniformDefault::Vec4(v) => write_f32x4(buf, u.byte_offset, v),
            UniformDefault::Mat4(m) => write_mat4(buf, u.byte_offset, m),
        }
    }
}

fn compile_pipeline(
    device: &ID3D11Device,
    prog: crate::shader_translate::TranslatedProgram,
) -> Result<CompiledPipeline, String> {
    let vs_bc = compile_hlsl(&prog.vs_hlsl, "main", "vs_5_0")?;
    let ps_bc = compile_hlsl(&prog.ps_hlsl, "main", "ps_5_0")?;
    let vs = create_vs(device, &vs_bc)?;
    let ps = create_ps(device, &ps_bc)?;
    let layout = create_input_layout(device, &vs_bc)?;
    let vs_cb = if prog.vs_cb_size > 0 {
        Some(
            create_constant_buffer(device, prog.vs_cb_size as u32)
                .map_err(|e| format!("VS CB failed: {:?}", e))?,
        )
    } else {
        None
    };
    let ps_cb = if prog.ps_cb_size > 0 {
        Some(
            create_constant_buffer(device, prog.ps_cb_size as u32)
                .map_err(|e| format!("PS CB failed: {:?}", e))?,
        )
    } else {
        None
    };
    Ok(CompiledPipeline {
        vs,
        ps,
        layout,
        vs_cb,
        ps_cb,
        vs_cb_buf: vec![0u8; prog.vs_cb_size],
        ps_cb_buf: vec![0u8; prog.ps_cb_size],
        vs_uniforms: prog.vs_uniforms,
        ps_uniforms: prog.ps_uniforms,
        texture_slots: prog.texture_slots,
    })
}

fn load_cached_texture(
    device: &ID3D11Device,
    vfs: &mut SceneVfs,
    cache: &mut HashMap<String, GpuTexture>,
    name: &str,
    max_dim: Option<(u32, u32)>,
) -> Result<GpuTexture, String> {
    if let Some(existing) = cache.get(name) {
        return Ok(existing.clone());
    }
    if name.starts_with("util/") {
        let tex = create_builtin_texture(device, name)?;
        cache.insert(name.to_string(), tex.clone());
        return Ok(tex);
    }

    let candidates = [
        format!("materials/{}.tex", name),
        format!("{}.tex", name),
        format!("materials/{}", name),
        name.to_string(),
    ];
    for c in &candidates {
        if let Some(bytes) = vfs.read_bytes(c) {
            let tex = load_tex_to_gpu(device, &bytes, max_dim)?;
            drop(bytes);
            cache.insert(name.to_string(), tex.clone());
            return Ok(tex);
        }
    }

    // Non-fatal fallback for optional utility textures
    let tex = create_builtin_texture(device, "util/white")?;
    cache.insert(name.to_string(), tex.clone());
    Ok(tex)
}

fn parse_combo_map(raw: &HashMap<String, serde_json::Value>) -> HashMap<String, i32> {
    let mut out = HashMap::new();
    for (k, v) in raw {
        if k.eq_ignore_ascii_case("version") {
            continue;
        }
        let iv = if let Some(n) = v.as_i64() {
            n as i32
        } else if let Some(b) = v.as_bool() {
            if b { 1 } else { 0 }
        } else {
            continue;
        };
        out.insert(k.clone(), iv);
    }
    out
}

fn parse_vec3_str(s: Option<&str>) -> Option<[f32; 3]> {
    let s = s?;
    let mut it = s.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
    Some([it.next()?, it.next()?, it.next()?])
}

fn compute_object_mvp(obj: &SceneObjectJson, ortho_w: f32, ortho_h: f32) -> [f32; 16] {
    let origin = parse_vec3_str(obj.origin.as_deref()).unwrap_or([ortho_w * 0.5, ortho_h * 0.5, 0.0]);
    let scale = parse_vec3_str(obj.scale.as_deref()).unwrap_or([1.0, 1.0, 1.0]);
    let size = {
        let mut it = obj
            .size
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .filter_map(|t| t.parse::<f32>().ok());
        [
            it.next().unwrap_or(ortho_w),
            it.next().unwrap_or(ortho_h),
        ]
    };

    let half_w = size[0] * scale[0] * 0.5;
    let half_h = size[1] * scale[1] * 0.5;
    let align = obj.alignment.as_deref().unwrap_or("center").to_ascii_lowercase();
    let cx = if align.contains("left") {
        origin[0] + half_w
    } else if align.contains("right") {
        origin[0] - half_w
    } else {
        origin[0]
    };
    let cy = if align.contains("bottom") {
        origin[1] + half_h
    } else if align.contains("top") {
        origin[1] - half_h
    } else {
        origin[1]
    };

    // Map unit quad [-1..1, -1..1] to ortho bounds then clip [-1..1, -1..1]
    let sx = (half_w * 2.0) / ortho_w;
    let sy = (half_h * 2.0) / ortho_h;
    let tx = (cx / ortho_w) * 2.0 - 1.0;
    let ty = (cy / ortho_h) * 2.0 - 1.0;

    // Row-vector matrix (mul(vec4(pos, 1), M))
    [
        sx, 0.0, 0.0, 0.0,
        0.0, sy, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        tx, ty, 0.0, 1.0,
    ]
}

fn compute_present_uv_transform(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fit: FitMode,
) -> ([f32; 2], [f32; 2]) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || fit == FitMode::Stretch {
        return ([1.0, 1.0], [0.0, 0.0]);
    }
    let src_ar = src_w as f32 / src_h as f32;
    let dst_ar = dst_w as f32 / dst_h as f32;
    if (src_ar - dst_ar).abs() < 0.001 {
        return ([1.0, 1.0], [0.0, 0.0]);
    }

    match fit {
        FitMode::Stretch => ([1.0, 1.0], [0.0, 0.0]),
        FitMode::Cover => {
            if src_ar > dst_ar {
                let s = dst_ar / src_ar;
                ([s, 1.0], [(1.0 - s) * 0.5, 0.0])
            } else {
                let s = src_ar / dst_ar;
                ([1.0, s], [0.0, (1.0 - s) * 0.5])
            }
        }
        FitMode::Contain => {
            if src_ar > dst_ar {
                let s = src_ar / dst_ar;
                ([1.0, s], [0.0, (1.0 - s) * 0.5])
            } else {
                let s = dst_ar / src_ar;
                ([s, 1.0], [(1.0 - s) * 0.5, 0.0])
            }
        }
    }
}

fn make_viewport(w: u32, h: u32) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: w as f32,
        Height: h as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }
}

unsafe fn unbind_srvs(ctx: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext, count: usize) {
    let empty: Vec<Option<ID3D11ShaderResourceView>> = vec![None; count];
    ctx.PSSetShaderResources(0, Some(&empty));
    ctx.VSSetShaderResources(0, Some(&empty));
}

fn create_quad_vb(device: &ID3D11Device) -> Result<ID3D11Buffer, String> {
    let verts = [
        QuadVertex { pos: [-1.0, 1.0, 0.0], uv: [0.0, 0.0] },
        QuadVertex { pos: [1.0, 1.0, 0.0], uv: [1.0, 0.0] },
        QuadVertex { pos: [-1.0, -1.0, 0.0], uv: [0.0, 1.0] },
        QuadVertex { pos: [1.0, -1.0, 0.0], uv: [1.0, 1.0] },
    ];
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: std::mem::size_of_val(&verts) as u32,
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: verts.as_ptr() as *const _,
        SysMemPitch: 0,
        SysMemSlicePitch: 0,
    };
    unsafe {
        let mut vb = None;
        device
            .CreateBuffer(&desc, Some(&init), Some(&mut vb))
            .map_err(|e| format!("Quad VB failed: {:?}", e))?;
        Ok(vb.unwrap())
    }
}

fn create_vs(device: &ID3D11Device, bc: &[u8]) -> Result<ID3D11VertexShader, String> {
    unsafe {
        let mut vs = None;
        device
            .CreateVertexShader(bc, None, Some(&mut vs))
            .map_err(|e| format!("CreateVertexShader failed: {:?}", e))?;
        Ok(vs.unwrap())
    }
}

fn create_ps(device: &ID3D11Device, bc: &[u8]) -> Result<ID3D11PixelShader, String> {
    unsafe {
        let mut ps = None;
        device
            .CreatePixelShader(bc, None, Some(&mut ps))
            .map_err(|e| format!("CreatePixelShader failed: {:?}", e))?;
        Ok(ps.unwrap())
    }
}

fn create_input_layout(device: &ID3D11Device, vs_bc: &[u8]) -> Result<ID3D11InputLayout, String> {
    let elements = [
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(b"POSITION\0".as_ptr()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(b"TEXCOORD\0".as_ptr()),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 12,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
    ];
    unsafe {
        let mut layout = None;
        device
            .CreateInputLayout(&elements, vs_bc, Some(&mut layout))
            .map_err(|e| format!("CreateInputLayout failed: {:?}", e))?;
        Ok(layout.unwrap())
    }
}

fn write_f32(buf: &mut [u8], off: usize, v: f32) {
    if off + 4 <= buf.len() {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
}
fn write_f32x2(buf: &mut [u8], off: usize, v: [f32; 2]) {
    write_f32(buf, off, v[0]);
    write_f32(buf, off + 4, v[1]);
}
fn write_f32x3(buf: &mut [u8], off: usize, v: [f32; 3]) {
    write_f32(buf, off, v[0]);
    write_f32(buf, off + 4, v[1]);
    write_f32(buf, off + 8, v[2]);
}
fn write_f32x4(buf: &mut [u8], off: usize, v: &[f32; 4]) {
    for i in 0..4 {
        write_f32(buf, off + i * 4, v[i]);
    }
}
fn write_mat4(buf: &mut [u8], off: usize, m: &[f32; 16]) {
    for i in 0..16 {
        write_f32(buf, off + i * 4, m[i]);
    }
}

const IDENTITY_MAT4: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
];

const POST_VS_HLSL: &str = r#"
struct VSInput {
    float3 a_Position : POSITION;
    float2 a_TexCoord : TEXCOORD0;
};
struct PSInput {
    float4 sv_position : SV_Position;
    float2 v_TexCoord : TEXCOORD0;
};
PSInput main(VSInput _in) {
    PSInput _out;
    _out.sv_position = float4(_in.a_Position, 1.0);
    _out.v_TexCoord = _in.a_TexCoord;
    return _out;
}
"#;

const BLOOM_EXTRACT_PS_HLSL: &str = r#"
cbuffer PostCB : register(b0) {
    float4 g_Params0; // x = threshold, y = strength, zw = texel
    float4 g_Params1;
};
Texture2D g_Scene : register(t0);
SamplerState g_Sampler : register(s0);
struct PSInput {
    float4 sv_position : SV_Position;
    float2 v_TexCoord : TEXCOORD0;
};
float4 main(PSInput _in) : SV_Target0 {
    float3 col = g_Scene.Sample(g_Sampler, _in.v_TexCoord).rgb;
    float lum = dot(col, float3(0.2126, 0.7152, 0.0722));
    float soft = max(0.0, lum - g_Params0.x);
    float factor = (lum > 0.0001) ? (soft / lum) : 0.0;
    return float4(col * factor, 1.0);
}
"#;

const BLOOM_BLUR_PS_HLSL: &str = r#"
cbuffer PostCB : register(b0) {
    float4 g_Params0;
    float4 g_Params1; // xy = blur direction step
};
Texture2D g_Tex : register(t0);
SamplerState g_Sampler : register(s0);
struct PSInput {
    float4 sv_position : SV_Position;
    float2 v_TexCoord : TEXCOORD0;
};
float4 main(PSInput _in) : SV_Target0 {
    static const float weights[5] = { 0.227027, 0.1945946, 0.1216216, 0.054054, 0.016216 };
    float2 step_uv = g_Params1.xy;
    float3 res = g_Tex.Sample(g_Sampler, _in.v_TexCoord).rgb * weights[0];
    [unroll]
    for (int i = 1; i < 5; ++i) {
        float2 off = step_uv * (float)i;
        res += g_Tex.Sample(g_Sampler, _in.v_TexCoord + off).rgb * weights[i];
        res += g_Tex.Sample(g_Sampler, _in.v_TexCoord - off).rgb * weights[i];
    }
    return float4(res, 1.0);
}
"#;

const PRESENT_PS_HLSL: &str = r#"
cbuffer PostCB : register(b0) {
    float4 g_Params0; // x = threshold, y = bloom_strength, zw = uv_scale
    float4 g_Params1; // xy = uv_offset
};
Texture2D g_Scene : register(t0);
Texture2D g_Bloom : register(t1);
SamplerState g_Sampler0 : register(s0);
SamplerState g_Sampler1 : register(s1);
struct PSInput {
    float4 sv_position : SV_Position;
    float2 v_TexCoord : TEXCOORD0;
};
float4 main(PSInput _in) : SV_Target0 {
    float2 uv = _in.v_TexCoord * g_Params0.zw + g_Params1.xy;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float3 col = g_Scene.Sample(g_Sampler0, uv).rgb;
    if (g_Params0.y > 0.0001) {
        col += g_Bloom.Sample(g_Sampler1, uv).rgb * g_Params0.y;
    }
    return float4(saturate(col), 1.0);
}
"#;
