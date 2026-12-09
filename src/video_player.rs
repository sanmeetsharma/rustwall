use crate::config::FitMode;
use crate::gfx::{compile_hlsl, create_blend_state, create_constant_buffer, create_sampler, BlendModeKind, GfxDevice};
use crate::power;
use std::ffi::c_void;
use std::path::Path;
use std::time::Instant;
use windows::core::{Interface, PCSTR, PCWSTR, PROPVARIANT};
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11Buffer, ID3D11Device, ID3D11InputLayout, ID3D11PixelShader,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VERTEX_BUFFER, D3D11_BOX, D3D11_BUFFER_DESC,
    D3D11_CPU_ACCESS_WRITE, D3D11_INPUT_ELEMENT_DESC, D3D11_INPUT_PER_VERTEX_DATA,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_IMMUTABLE, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_NV12, DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_R32G32_FLOAT,
    DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
    IMFSourceReader, MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_NV12,
    MFSTARTUP_NOSOCKET, MF_LOW_LATENCY, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
};

const GUID_NULL: windows::core::GUID = windows::core::GUID::zeroed();

#[repr(C)]
#[derive(Clone, Copy)]
struct QuadVertex {
    pos: [f32; 3],
    uv: [f32; 2],
}

pub struct VideoPlayer {
    reader: IMFSourceReader,
    _dxgi_manager: IMFDXGIDeviceManager,
    nv12_tex: ID3D11Texture2D,
    staging_nv12_tex: Option<ID3D11Texture2D>,
    y_srv: ID3D11ShaderResourceView,
    uv_srv: ID3D11ShaderResourceView,
    quad_vb: ID3D11Buffer,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend_opaque: ID3D11BlendState,

    video_w: u32,
    video_h: u32,
    has_first_frame: bool,
    hw_decoded: bool,
    paused: bool,
    playback_origin: Instant,
    paused_elapsed_100ns: i64,
    last_pts_100ns: i64,
    mf_started: bool,
}

impl VideoPlayer {
    pub fn open(
        gfx: &GfxDevice,
        video_path: &Path,
        _muted: bool,
        _volume: f32,
    ) -> Result<Self, String> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| format!("MFStartup failed: {:?}", e))?;

            let mut reset_token: u32 = 0;
            let mut dxgi_manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_manager)
                .map_err(|e| format!("MFCreateDXGIDeviceManager failed: {:?}", e))?;
            let dxgi_manager = dxgi_manager.unwrap();

            let dev_unk: windows::core::IUnknown = gfx
                .device
                .cast()
                .map_err(|e| format!("Cast device failed: {:?}", e))?;
            dxgi_manager
                .ResetDevice(&dev_unk, reset_token)
                .map_err(|e| format!("ResetDevice failed: {:?}", e))?;

            let attrs = {
                let mut a = None;
                MFCreateAttributes(&mut a, 4)
                    .map_err(|e| format!("MFCreateAttributes failed: {:?}", e))?;
                a.unwrap()
            };
            let mgr_unk: windows::core::IUnknown = dxgi_manager
                .cast()
                .map_err(|e| format!("Cast dxgi manager failed: {:?}", e))?;
            attrs
                .SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &mgr_unk)
                .map_err(|e| format!("SetUnknown D3D manager failed: {:?}", e))?;
            attrs
                .SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)
                .map_err(|e| format!("SetUINT32 HW transforms failed: {:?}", e))?;
            attrs
                .SetUINT32(&MF_LOW_LATENCY, 1)
                .map_err(|e| format!("SetUINT32 low latency failed: {:?}", e))?;

            let wide_path: Vec<u16> = video_path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let reader = MFCreateSourceReaderFromURL(PCWSTR(wide_path.as_ptr()), &attrs)
                .map_err(|e| format!("MFCreateSourceReaderFromURL failed: {:?}", e))?;

            // Decode ONLY the video stream to avoid unnecessary audio buffering/decoding
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader
                .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
                .map_err(|e| format!("SetStreamSelection video failed: {:?}", e))?;

            let req_mt: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType failed: {:?}", e))?;
            req_mt
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("SetGUID major failed: {:?}", e))?;
            req_mt
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| format!("SetGUID NV12 failed: {:?}", e))?;
            reader
                .SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    None,
                    &req_mt,
                )
                .map_err(|e| format!("SetCurrentMediaType NV12 failed: {:?}", e))?;

            let actual_mt = reader
                .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                .map_err(|e| format!("GetCurrentMediaType failed: {:?}", e))?;
            let frame_size = actual_mt
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|e| format!("GetUINT64 frame size failed: {:?}", e))?;
            let video_w = ((frame_size >> 32) as u32).max(1);
            let video_h = ((frame_size & 0xFFFF_FFFF) as u32).max(1);

            let (nv12_tex, y_srv, uv_srv) = create_nv12_resources(&gfx.device, video_w, video_h)?;
            let quad_vb = create_quad_vb(&gfx.device)?;
            let vs_bc = compile_hlsl(VIDEO_VS_HLSL, "main", "vs_5_0")?;
            let ps_bc = compile_hlsl(VIDEO_PS_HLSL, "main", "ps_5_0")?;
            let vs = create_vs(&gfx.device, &vs_bc)?;
            let ps = create_ps(&gfx.device, &ps_bc)?;
            let layout = create_input_layout(&gfx.device, &vs_bc)?;
            let cb = create_constant_buffer(&gfx.device, 32)
                .map_err(|e| format!("Video CB failed: {:?}", e))?;
            let sampler = create_sampler(&gfx.device, true, false)
                .map_err(|e| format!("Video sampler failed: {:?}", e))?;
            let blend_opaque = create_blend_state(&gfx.device, BlendModeKind::Opaque)
                .map_err(|e| format!("Video blend failed: {:?}", e))?;

            power::trim_working_set();

            Ok(Self {
                reader,
                _dxgi_manager: dxgi_manager,
                nv12_tex,
                staging_nv12_tex: None,
                y_srv,
                uv_srv,
                quad_vb,
                vs,
                ps,
                layout,
                cb,
                sampler,
                blend_opaque,
                video_w,
                video_h,
                has_first_frame: false,
                hw_decoded: false,
                paused: false,
                playback_origin: Instant::now(),
                paused_elapsed_100ns: 0,
                last_pts_100ns: -1,
                mf_started: true,
            })
        }
    }

    pub fn set_muted(&self, _muted: bool) {
        // Video stream only for ultra-low memory & CPU usage
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if paused {
            self.paused_elapsed_100ns =
                (self.playback_origin.elapsed().as_secs_f64() * 10_000_000.0) as i64;
        } else {
            let secs = (self.paused_elapsed_100ns.max(0) as f64) / 10_000_000.0;
            self.playback_origin =
                Instant::now() - std::time::Duration::from_secs_f64(secs);
        }
    }

    pub fn force_redraw(&mut self) {
        self.has_first_frame = false;
    }

    pub fn native_size(&self) -> (u32, u32) {
        (self.video_w, self.video_h)
    }

    pub fn is_hw_decoded(&self) -> bool {
        self.hw_decoded
    }

    pub fn has_error(&self) -> bool {
        false
    }

    /// Reads the next needed frame based on wall-clock PTS and renders NV12 -> RGB directly on GPU.
    pub fn tick_and_render(&mut self, gfx: &GfxDevice, fit_mode: FitMode) -> bool {
        let now_100ns = (self.playback_origin.elapsed().as_secs_f64() * 10_000_000.0) as i64;

        // If we already displayed a frame past or equal to current wall clock, wait for next frame time
        if self.has_first_frame && self.last_pts_100ns > now_100ns {
            return false;
        }

        let mut updated = false;
        let mut decoded_sample: Option<IMFSample> = None;

        unsafe {
            // Pull up to 4 samples if behind schedule to maintain 1.0x real-time speed
            for _ in 0..4 {
                let mut stream_idx = 0u32;
                let mut flags = 0u32;
                let mut pts = 0i64;
                let mut sample: Option<IMFSample> = None;

                let hr = self.reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    Some(&mut stream_idx),
                    Some(&mut flags),
                    Some(&mut pts),
                    Some(&mut sample),
                );
                if hr.is_err() {
                    break;
                }

                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    let zero = PROPVARIANT::from(0i64);
                    let _ = self.reader.SetCurrentPosition(&GUID_NULL, &zero);
                    self.playback_origin = Instant::now();
                    self.last_pts_100ns = -1;
                    // Read frame 0 immediately for seamless loop
                    let mut s2: Option<IMFSample> = None;
                    let mut f2 = 0u32;
                    let mut p2 = 0i64;
                    if self
                        .reader
                        .ReadSample(
                            MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                            0,
                            Some(&mut stream_idx),
                            Some(&mut f2),
                            Some(&mut p2),
                            Some(&mut s2),
                        )
                        .is_ok()
                    {
                        if let Some(smp) = s2 {
                            self.last_pts_100ns = p2;
                            decoded_sample = Some(smp);
                            updated = true;
                        }
                    }
                    break;
                }

                if let Some(smp) = sample {
                    self.last_pts_100ns = pts;
                    decoded_sample = Some(smp);
                    updated = true;
                    if pts >= now_100ns || !self.has_first_frame {
                        break;
                    }
                } else {
                    break;
                }
            }

            if let Some(smp) = decoded_sample {
                if self.upload_sample_to_nv12(gfx, &smp) {
                    self.has_first_frame = true;
                }
                // Drop IMFSample immediately so DXVA decoder surface returns to pool
                drop(smp);
            } else if !self.has_first_frame {
                return false;
            } else if !updated {
                return false;
            }

            self.draw_nv12_quad(gfx, fit_mode);
            true
        }
    }

    unsafe fn upload_sample_to_nv12(&mut self, gfx: &GfxDevice, sample: &IMFSample) -> bool {
        let Ok(buffer) = sample.GetBufferByIndex(0) else {
            return false;
        };

        // Fast GPU zero-copy path: IMFDXGIBuffer -> ID3D11Texture2D -> CopySubresourceRegion
        if let Ok(dxgi_buf) = buffer.cast::<IMFDXGIBuffer>() {
            let mut raw_ptr: *mut c_void = std::ptr::null_mut();
            if dxgi_buf
                .GetResource(&ID3D11Texture2D::IID, &mut raw_ptr)
                .is_ok()
                && !raw_ptr.is_null()
            {
                let dec_tex = ID3D11Texture2D::from_raw(raw_ptr);
                let sub_idx = dxgi_buf.GetSubresourceIndex().unwrap_or(0);
                let src_box = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: self.video_w,
                    bottom: self.video_h,
                    back: 1,
                };
                gfx.context.CopySubresourceRegion(
                    &self.nv12_tex,
                    0,
                    0,
                    0,
                    0,
                    &dec_tex,
                    sub_idx,
                    Some(&src_box),
                );
                self.hw_decoded = true;
                return true;
            }
        }

        // Fallback CPU path if a software decoder was selected
        self.hw_decoded = false;
        self.upload_cpu_nv12(gfx, &buffer)
    }

    unsafe fn upload_cpu_nv12(&mut self, gfx: &GfxDevice, buffer: &IMFMediaBuffer) -> bool {
        if self.staging_nv12_tex.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.video_w,
                Height: self.video_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
            };
            let mut stg = None;
            if gfx.device.CreateTexture2D(&desc, None, Some(&mut stg)).is_err() {
                return false;
            }
            self.staging_nv12_tex = stg;
        }
        let Some(ref staging) = self.staging_nv12_tex else {
            return false;
        };

        let mut data_ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len = 0u32;
        if buffer.Lock(&mut data_ptr, None, Some(&mut cur_len)).is_err() || data_ptr.is_null() {
            return false;
        }

        let needed = (self.video_w * self.video_h * 3 / 2) as usize;
        if (cur_len as usize) >= needed {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if gfx
                .context
                .Map(staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                .is_ok()
            {
                let dst = mapped.pData as *mut u8;
                let dst_pitch = mapped.RowPitch as usize;
                let w = self.video_w as usize;
                let h = self.video_h as usize;
                // Y plane
                for row in 0..h {
                    std::ptr::copy_nonoverlapping(
                        data_ptr.add(row * w),
                        dst.add(row * dst_pitch),
                        w,
                    );
                }
                // UV plane
                let uv_src = data_ptr.add(w * h);
                let uv_dst = dst.add(h * dst_pitch);
                for row in 0..(h / 2) {
                    std::ptr::copy_nonoverlapping(
                        uv_src.add(row * w),
                        uv_dst.add(row * dst_pitch),
                        w,
                    );
                }
                gfx.context.Unmap(staging, 0);
                gfx.context.CopyResource(&self.nv12_tex, staging);
            }
        }
        let _ = buffer.Unlock();
        true
    }

    unsafe fn draw_nv12_quad(&self, gfx: &GfxDevice, fit_mode: FitMode) {
        let Some(ref rtv) = gfx.rtv else {
            return;
        };
        let ctx = &gfx.context;
        let vp = gfx.viewport();
        ctx.RSSetViewports(Some(&[vp]));
        ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
        let bf = [1.0f32; 4];
        ctx.OMSetBlendState(&self.blend_opaque, Some(&bf), 0xFFFF_FFFF);

        let (uv_scale, uv_offset) =
            compute_uv_transform(self.video_w, self.video_h, gfx.width, gfx.height, fit_mode);
        let is_bt709 = if self.video_h >= 720 { 1.0f32 } else { 0.0f32 };
        let cb_vals: [f32; 8] = [
            uv_scale[0],
            uv_scale[1],
            uv_offset[0],
            uv_offset[1],
            is_bt709,
            0.0,
            0.0,
            0.0,
        ];
        ctx.UpdateSubresource(&self.cb, 0, None, cb_vals.as_ptr() as *const _, 0, 0);

        let stride = std::mem::size_of::<QuadVertex>() as u32;
        let offset = 0u32;
        ctx.IASetVertexBuffers(0, 1, Some(&Some(self.quad_vb.clone())), Some(&stride), Some(&offset));
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        ctx.IASetInputLayout(&self.layout);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        let srvs = [Some(self.y_srv.clone()), Some(self.uv_srv.clone())];
        ctx.PSSetShaderResources(0, Some(&srvs));
        ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        ctx.Draw(4, 0);
        let empty = [None, None];
        ctx.PSSetShaderResources(0, Some(&empty));
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        if self.mf_started {
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
}

fn create_nv12_resources(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView, ID3D11ShaderResourceView), String> {
    let w = (width + 1) & !1;
    let h = (height + 1) & !1;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };

    unsafe {
        let mut tex = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| format!("NV12 CreateTexture2D failed: {:?}", e))?;
        let tex = tex.unwrap();

        let y_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8_UNORM,
            ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut y_srv = None;
        device
            .CreateShaderResourceView(&tex, Some(&y_desc), Some(&mut y_srv))
            .map_err(|e| format!("Y SRV failed: {:?}", e))?;

        let uv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8G8_UNORM,
            ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut uv_srv = None;
        device
            .CreateShaderResourceView(&tex, Some(&uv_desc), Some(&mut uv_srv))
            .map_err(|e| format!("UV SRV failed: {:?}", e))?;

        Ok((tex, y_srv.unwrap(), uv_srv.unwrap()))
    }
}

fn compute_uv_transform(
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
            .map_err(|e| format!("Video quad VB failed: {:?}", e))?;
        Ok(vb.unwrap())
    }
}

fn create_vs(device: &ID3D11Device, bc: &[u8]) -> Result<ID3D11VertexShader, String> {
    unsafe {
        let mut vs = None;
        device
            .CreateVertexShader(bc, None, Some(&mut vs))
            .map_err(|e| format!("Video CreateVS failed: {:?}", e))?;
        Ok(vs.unwrap())
    }
}

fn create_ps(device: &ID3D11Device, bc: &[u8]) -> Result<ID3D11PixelShader, String> {
    unsafe {
        let mut ps = None;
        device
            .CreatePixelShader(bc, None, Some(&mut ps))
            .map_err(|e| format!("Video CreatePS failed: {:?}", e))?;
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
            .map_err(|e| format!("Video CreateInputLayout failed: {:?}", e))?;
        Ok(layout.unwrap())
    }
}

const VIDEO_VS_HLSL: &str = r#"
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

const VIDEO_PS_HLSL: &str = r#"
cbuffer VideoCB : register(b0) {
    float4 g_UvRect;   // xy = scale, zw = offset
    float4 g_ColorCfg; // x = is_bt709
};
Texture2D<float> g_TexY : register(t0);
Texture2D<float2> g_TexUV : register(t1);
SamplerState g_Sampler : register(s0);
struct PSInput {
    float4 sv_position : SV_Position;
    float2 v_TexCoord : TEXCOORD0;
};
float4 main(PSInput _in) : SV_Target0 {
    float2 uv = _in.v_TexCoord * g_UvRect.xy + g_UvRect.zw;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float y = (g_TexY.Sample(g_Sampler, uv) - 0.0627451) * 1.16438356;
    float2 c = g_TexUV.Sample(g_Sampler, uv) - float2(0.5, 0.5);
    float3 rgb;
    if (g_ColorCfg.x > 0.5) {
        // BT.709 limited range
        rgb.r = y + 1.792741 * c.y;
        rgb.g = y - 0.213249 * c.x - 0.532909 * c.y;
        rgb.b = y + 2.112402 * c.x;
    } else {
        // BT.601 limited range
        rgb.r = y + 1.596027 * c.y;
        rgb.g = y - 0.391762 * c.x - 0.812968 * c.y;
        rgb.b = y + 2.017232 * c.x;
    }
    return float4(saturate(rgb), 1.0);
}
"#;
