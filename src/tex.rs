use crate::gfx::create_sampler;
use image::imageops::FilterType;
use std::io::{Cursor, Read};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_IMMUTABLE,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_BC1_UNORM, DXGI_FORMAT_BC2_UNORM, DXGI_FORMAT_BC3_UNORM,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};

#[derive(Clone)]
pub struct GpuTexture {
    pub _texture: ID3D11Texture2D,
    pub srv: ID3D11ShaderResourceView,
    pub sampler: ID3D11SamplerState,
    pub tex_width: u32,
    pub tex_height: u32,
    pub img_width: u32,
    pub img_height: u32,
}

impl GpuTexture {
    pub fn resolution_vec4(&self) -> [f32; 4] {
        [
            self.tex_width as f32,
            self.tex_height as f32,
            self.img_width as f32,
            self.img_height as f32,
        ]
    }
}

fn read_null_tag<R: Read>(r: &mut R) -> Result<String, String> {
    let mut buf = [0u8; 9];
    r.read_exact(&mut buf)
        .map_err(|e| format!("TEX tag read error: {}", e))?;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Ok(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn read_i32<R: Read>(r: &mut R) -> Result<i32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("TEX i32 read error: {}", e))?;
    Ok(i32::from_le_bytes(b))
}

fn read_u32<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("TEX u32 read error: {}", e))?;
    Ok(u32::from_le_bytes(b))
}

pub fn load_tex_to_gpu(
    device: &ID3D11Device,
    bytes: &[u8],
    max_dim: Option<(u32, u32)>,
) -> Result<GpuTexture, String> {
    let mut cur = Cursor::new(bytes);
    let texv = read_null_tag(&mut cur)?;
    if !texv.starts_with("TEXV") {
        return Err(format!("Invalid TEXV magic: {}", texv));
    }
    let texi = read_null_tag(&mut cur)?;
    if !texi.starts_with("TEXI") {
        return Err(format!("Invalid TEXI magic: {}", texi));
    }

    let format = read_i32(&mut cur)?;
    let flags = read_u32(&mut cur)?;
    let _hdr_tex_w = read_u32(&mut cur)?;
    let _hdr_tex_h = read_u32(&mut cur)?;
    let img_w = read_u32(&mut cur)?.max(1);
    let img_h = read_u32(&mut cur)?.max(1);
    let _unk = read_u32(&mut cur)?;

    let texb = read_null_tag(&mut cur)?;
    if !texb.starts_with("TEXB") {
        return Err(format!("Invalid TEXB magic: {}", texb));
    }
    let texb_ver: u32 = texb[4..].parse().unwrap_or(3);

    let _image_count = read_u32(&mut cur)?;
    let free_image_fmt = if texb_ver >= 3 {
        read_i32(&mut cur)?
    } else {
        -1
    };
    if texb_ver >= 4 {
        let _is_video_mp4 = read_u32(&mut cur)?;
    }

    let mip_count = read_u32(&mut cur)?;
    if mip_count == 0 {
        return Err("TEX has 0 mipmaps".into());
    }

    // Read only mipmap level 0 for fast loading and low VRAM/RAM
    let mip_w = read_u32(&mut cur)?.max(1);
    let mip_h = read_u32(&mut cur)?.max(1);
    let (is_lz4, decomp_len) = if texb_ver >= 2 {
        (read_u32(&mut cur)?, read_u32(&mut cur)? as usize)
    } else {
        (0, 0)
    };
    let data_len = read_u32(&mut cur)? as usize;

    let mut raw_payload = vec![0u8; data_len];
    cur.read_exact(&mut raw_payload)
        .map_err(|e| format!("TEX mipmap payload EOF: {}", e))?;

    let payload = if is_lz4 != 0 {
        let out = lz4_flex::block::decompress(&raw_payload, decomp_len)
            .map_err(|e| format!("TEX LZ4 decompress failed: {}", e))?;
        drop(raw_payload);
        out
    } else {
        raw_payload
    };

    let point_filter = (flags & 1) != 0;
    let clamp_uv = (flags & 2) != 0;
    let sampler = create_sampler(device, clamp_uv, point_filter)
        .map_err(|e| format!("CreateSamplerState failed: {:?}", e))?;

    if free_image_fmt >= 0 {
        // Container format (PNG, JPEG, BMP, TGA, GIF, WEBP, etc.)
        let decoded = image::load_from_memory(&payload)
            .map_err(|e| format!("Image decode (fmt={}) failed: {}", free_image_fmt, e))?;
        drop(payload);
        let mut rgba = decoded.to_rgba8();
        let (mut actual_w, mut actual_h) = rgba.dimensions();
        let mut scaled_img_w = img_w.min(actual_w);
        let mut scaled_img_h = img_h.min(actual_h);

        if let Some((cap_w, cap_h)) = max_dim {
            if actual_w > cap_w || actual_h > cap_h {
                let scale = (cap_w as f32 / actual_w as f32)
                    .min(cap_h as f32 / actual_h as f32)
                    .min(1.0);
                let new_w = ((actual_w as f32 * scale).round() as u32).max(1);
                let new_h = ((actual_h as f32 * scale).round() as u32).max(1);
                rgba = image::imageops::resize(&rgba, new_w, new_h, FilterType::Triangle);
                scaled_img_w = ((scaled_img_w as f32 * scale).round() as u32).max(1);
                scaled_img_h = ((scaled_img_h as f32 * scale).round() as u32).max(1);
                actual_w = new_w;
                actual_h = new_h;
            }
        }

        let raw_bytes = rgba.into_raw();
        let tex = upload_raw_texture(
            device,
            actual_w,
            actual_h,
            actual_w * 4,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            &raw_bytes,
            sampler,
            scaled_img_w,
            scaled_img_h,
        )?;
        return Ok(tex);
    }

    // Raw or block-compressed GPU format
    match format {
        0 => {
            // RGBA8888
            let expected = (mip_w as usize) * (mip_h as usize) * 4;
            if payload.len() < expected {
                return Err(format!("RGBA8 TEX payload too short: {} < {}", payload.len(), expected));
            }
            if let Some((cap_w, cap_h)) = max_dim {
                if mip_w > cap_w || mip_h > cap_h {
                    if let Some(img_buf) =
                        image::RgbaImage::from_raw(mip_w, mip_h, payload[..expected].to_vec())
                    {
                        drop(payload);
                        let scale = (cap_w as f32 / mip_w as f32)
                            .min(cap_h as f32 / mip_h as f32)
                            .min(1.0);
                        let new_w = ((mip_w as f32 * scale).round() as u32).max(1);
                        let new_h = ((mip_h as f32 * scale).round() as u32).max(1);
                        let resized =
                            image::imageops::resize(&img_buf, new_w, new_h, FilterType::Triangle);
                        let sw = ((img_w.min(mip_w) as f32 * scale).round() as u32).max(1);
                        let sh = ((img_h.min(mip_h) as f32 * scale).round() as u32).max(1);
                        return upload_raw_texture(
                            device,
                            new_w,
                            new_h,
                            new_w * 4,
                            DXGI_FORMAT_R8G8B8A8_UNORM,
                            &resized.into_raw(),
                            sampler,
                            sw,
                            sh,
                        );
                    }
                }
            }
            upload_raw_texture(
                device,
                mip_w,
                mip_h,
                mip_w * 4,
                DXGI_FORMAT_R8G8B8A8_UNORM,
                &payload[..expected],
                sampler,
                img_w.min(mip_w),
                img_h.min(mip_h),
            )
        }
        4 | 6 | 7 => {
            // DXT5 (BC3), DXT3 (BC2), DXT1 (BC1) — zero CPU decompression!
            let (dxgi_fmt, block_bytes) = match format {
                7 => (DXGI_FORMAT_BC1_UNORM, 8u32),
                6 => (DXGI_FORMAT_BC2_UNORM, 16u32),
                _ => (DXGI_FORMAT_BC3_UNORM, 16u32),
            };
            let blocks_w = ((mip_w + 3) / 4).max(1);
            let blocks_h = ((mip_h + 3) / 4).max(1);
            let row_pitch = blocks_w * block_bytes;
            let expected = (row_pitch as usize) * (blocks_h as usize);
            if payload.len() < expected {
                return Err(format!("DXT TEX payload too short: {} < {}", payload.len(), expected));
            }
            upload_raw_texture(
                device,
                mip_w.max(4),
                mip_h.max(4),
                row_pitch,
                dxgi_fmt,
                &payload[..expected],
                sampler,
                img_w,
                img_h,
            )
        }
        8 => {
            // RG88
            let expected = (mip_w as usize) * (mip_h as usize) * 2;
            upload_raw_texture(
                device,
                mip_w,
                mip_h,
                mip_w * 2,
                DXGI_FORMAT_R8G8_UNORM,
                &payload[..expected.min(payload.len())],
                sampler,
                img_w.min(mip_w),
                img_h.min(mip_h),
            )
        }
        9 => {
            // R8
            let expected = (mip_w as usize) * (mip_h as usize);
            upload_raw_texture(
                device,
                mip_w,
                mip_h,
                mip_w,
                DXGI_FORMAT_R8_UNORM,
                &payload[..expected.min(payload.len())],
                sampler,
                img_w.min(mip_w),
                img_h.min(mip_h),
            )
        }
        other => Err(format!("Unsupported raw TEX format code: {}", other)),
    }
}

pub fn create_builtin_texture(device: &ID3D11Device, name: &str) -> Result<GpuTexture, String> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("noise") {
        let size = 128u32;
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        // Smooth tileable value noise
        let grid = 16u32;
        let mut lattice = vec![0.0f32; (grid * grid) as usize];
        let mut seed: u32 = 0x9E37_79B9;
        for v in &mut lattice {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = ((seed >> 16) & 0xFFFF) as f32 / 65535.0;
        }
        for y in 0..size {
            for x in 0..size {
                let gx = (x as f32 / size as f32) * grid as f32;
                let gy = (y as f32 / size as f32) * grid as f32;
                let x0 = (gx.floor() as u32) % grid;
                let y0 = (gy.floor() as u32) % grid;
                let x1 = (x0 + 1) % grid;
                let y1 = (y0 + 1) % grid;
                let tx = gx - gx.floor();
                let ty = gy - gy.floor();
                let sx = tx * tx * (3.0 - 2.0 * tx);
                let sy = ty * ty * (3.0 - 2.0 * ty);

                let c00 = lattice[(y0 * grid + x0) as usize];
                let c10 = lattice[(y0 * grid + x1) as usize];
                let c01 = lattice[(y1 * grid + x0) as usize];
                let c11 = lattice[(y1 * grid + x1) as usize];
                let nx0 = c00 + (c10 - c00) * sx;
                let nx1 = c01 + (c11 - c01) * sx;
                let n = nx0 + (nx1 - nx0) * sy;
                let byte = (n * 255.0).round().clamp(0.0, 255.0) as u8;
                let idx = ((y * size + x) * 4) as usize;
                pixels[idx] = byte;
                pixels[idx + 1] = byte;
                pixels[idx + 2] = byte;
                pixels[idx + 3] = 255;
            }
        }
        let sampler = create_sampler(device, false, false)
            .map_err(|e| format!("Noise sampler failed: {:?}", e))?;
        return upload_raw_texture(
            device,
            size,
            size,
            size * 4,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            &pixels,
            sampler,
            size,
            size,
        );
    }

    let pixel = if lower.contains("noflow") {
        [127u8, 127, 0, 255]
    } else if lower.contains("black") {
        [0u8, 0, 0, 255]
    } else {
        // util/white or fallback
        [255u8, 255, 255, 255]
    };
    let sampler = create_sampler(device, true, false)
        .map_err(|e| format!("Fallback sampler failed: {:?}", e))?;
    upload_raw_texture(
        device,
        1,
        1,
        4,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        &pixel,
        sampler,
        1,
        1,
    )
}

fn upload_raw_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    row_pitch: u32,
    format: DXGI_FORMAT,
    data: &[u8],
    sampler: ID3D11SamplerState,
    img_width: u32,
    img_height: u32,
) -> Result<GpuTexture, String> {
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
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: data.as_ptr() as *const _,
        SysMemPitch: row_pitch,
        SysMemSlicePitch: 0,
    };
    unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
            .map_err(|e| format!("CreateTexture2D ({}x{}) failed: {:?}", width, height, e))?;
        let tex = tex.unwrap();
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        device
            .CreateShaderResourceView(&tex, None, Some(&mut srv))
            .map_err(|e| format!("CreateShaderResourceView failed: {:?}", e))?;
        Ok(GpuTexture {
            _texture: tex,
            srv: srv.unwrap(),
            sampler,
            tex_width: width,
            tex_height: height,
            img_width,
            img_height,
        })
    }
}
