use std::ffi::CString;
use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11BlendState, ID3D11Buffer, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11Texture2D,
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_ZERO, D3D11_BUFFER_DESC,
    D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_WRAP,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain2, DXGI_MWA_NO_ALT_ENTER,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::Threading::WaitForSingleObjectEx;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendModeKind {
    Opaque,
    AlphaBlend,
    Additive,
}

pub struct GfxDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub swap_chain: IDXGISwapChain1,
    pub backbuffer: Option<ID3D11Texture2D>,
    pub rtv: Option<ID3D11RenderTargetView>,
    pub adapter_name: String,
    pub width: u32,
    pub height: u32,
    waitable: Option<HANDLE>,
}

impl GfxDevice {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> windows::core::Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        unsafe {
            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;

            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
            if D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                flags,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .is_err()
            {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )?;
            }

            let device = device.unwrap();
            let context = context.unwrap();

            // Required for Media Foundation IMFMediaEngine sharing the D3D11 device
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let dxgi_device: IDXGIDevice = device.cast()?;
            let adapter = dxgi_device.GetAdapter()?;
            let adapter_name = adapter
                .GetDesc()
                .map(|d| {
                    let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
                    String::from_utf16_lossy(&d.Description[..end])
                })
                .unwrap_or_else(|_| "Unknown GPU".to_string());
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };

            let swap_chain = factory.CreateSwapChainForHwnd(&device, hwnd, &sc_desc, None, None)?;
            let waitable = if let Ok(sc2) = swap_chain.cast::<IDXGISwapChain2>() {
                let _ = sc2.SetMaximumFrameLatency(1);
                Some(sc2.GetFrameLatencyWaitableObject())
            } else {
                None
            };

            let mut gfx = Self {
                device,
                context,
                swap_chain,
                backbuffer: None,
                rtv: None,
                adapter_name,
                width,
                height,
                waitable,
            };
            gfx.create_backbuffer_views()?;
            Ok(gfx)
        }
    }

    fn create_backbuffer_views(&mut self) -> windows::core::Result<()> {
        unsafe {
            let bb: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            let mut rtv = None;
            self.device.CreateRenderTargetView(&bb, None, Some(&mut rtv))?;
            self.backbuffer = Some(bb);
            self.rtv = rtv;
            Ok(())
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> windows::core::Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.rtv = None;
            self.backbuffer = None;
            self.context.Flush();

            self.swap_chain.ResizeBuffers(
                2,
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
            )?;
            self.width = width;
            self.height = height;
            self.create_backbuffer_views()
        }
    }

    pub fn wait_frame_latency(&self, timeout_ms: u32) {
        if let Some(h) = self.waitable {
            if !h.is_invalid() {
                unsafe {
                    WaitForSingleObjectEx(h, timeout_ms, false);
                }
            }
        }
    }

    pub fn clear_backbuffer(&self, color: [f32; 4]) {
        if let Some(ref rtv) = self.rtv {
            unsafe {
                self.context.ClearRenderTargetView(rtv, &color);
            }
        }
    }

    pub fn present(&self, vsync: bool) {
        unsafe {
            let sync = if vsync { 1 } else { 0 };
            let _ = self.swap_chain.Present(sync, DXGI_PRESENT(0));
        }
    }

    pub fn save_backbuffer_png(&self, out_path: &std::path::Path) -> Result<(), String> {
        let bb = self
            .backbuffer
            .as_ref()
            .ok_or_else(|| "No backbuffer".to_string())?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: self.width,
            Height: self.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        unsafe {
            let mut staging = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(|e| format!("Staging CreateTexture2D failed: {:?}", e))?;
            let staging = staging.unwrap();
            self.context.CopyResource(&staging, bb);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("Staging Map failed: {:?}", e))?;

            let w = self.width as usize;
            let h = self.height as usize;
            let mut rgba = vec![0u8; w * h * 4];
            let src = mapped.pData as *const u8;
            let pitch = mapped.RowPitch as usize;
            for y in 0..h {
                let row_src = std::slice::from_raw_parts(src.add(y * pitch), w * 4);
                let row_dst = &mut rgba[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    row_dst[x * 4] = row_src[x * 4 + 2];
                    row_dst[x * 4 + 1] = row_src[x * 4 + 1];
                    row_dst[x * 4 + 2] = row_src[x * 4];
                    row_dst[x * 4 + 3] = 255;
                }
            }
            self.context.Unmap(&staging, 0);
            image::save_buffer(
                out_path,
                &rgba,
                self.width,
                self.height,
                image::ColorType::Rgba8,
            )
            .map_err(|e| format!("PNG save failed: {}", e))
        }
    }

    pub fn viewport(&self) -> windows::Win32::Graphics::Direct3D11::D3D11_VIEWPORT {
        windows::Win32::Graphics::Direct3D11::D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: self.width as f32,
            Height: self.height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }
    }
}

impl Drop for GfxDevice {
    fn drop(&mut self) {
        if let Some(h) = self.waitable.take() {
            if !h.is_invalid() {
                unsafe {
                    let _ = windows::Win32::Foundation::CloseHandle(h);
                }
            }
        }
    }
}

pub fn compile_hlsl(source: &str, entry: &str, target: &str) -> Result<Vec<u8>, String> {
    unsafe {
        let entry_c = CString::new(entry).map_err(|e| e.to_string())?;
        let target_c = CString::new(target).map_err(|e| e.to_string())?;
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;

        let hr = D3DCompile(
            source.as_ptr() as *const _,
            source.len(),
            None,
            None,
            None,
            windows::core::PCSTR(entry_c.as_ptr() as *const u8),
            windows::core::PCSTR(target_c.as_ptr() as *const u8),
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &mut code,
            Some(&mut errors),
        );

        if hr.is_err() {
            let err_msg = if let Some(err) = errors {
                let ptr = err.GetBufferPointer() as *const u8;
                let len = err.GetBufferSize();
                String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).to_string()
            } else {
                format!("D3DCompile failed: {:?}", hr)
            };
            return Err(err_msg);
        }

        let blob = code.ok_or_else(|| "D3DCompile returned empty blob".to_string())?;
        let ptr = blob.GetBufferPointer() as *const u8;
        let len = blob.GetBufferSize();
        Ok(std::slice::from_raw_parts(ptr, len).to_vec())
    }
}

pub fn create_constant_buffer(device: &ID3D11Device, byte_width: u32) -> windows::core::Result<ID3D11Buffer> {
    let aligned = ((byte_width + 15) / 16) * 16;
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: aligned.max(16),
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    unsafe {
        let mut buf = None;
        device.CreateBuffer(&desc, None, Some(&mut buf))?;
        Ok(buf.unwrap())
    }
}

pub fn create_sampler(device: &ID3D11Device, clamp: bool, point: bool) -> windows::core::Result<ID3D11SamplerState> {
    let addr = if clamp {
        D3D11_TEXTURE_ADDRESS_CLAMP
    } else {
        D3D11_TEXTURE_ADDRESS_WRAP
    };
    let filter = if point {
        D3D11_FILTER_MIN_MAG_MIP_POINT
    } else {
        D3D11_FILTER_MIN_MAG_MIP_LINEAR
    };
    let desc = D3D11_SAMPLER_DESC {
        Filter: filter,
        AddressU: addr,
        AddressV: addr,
        AddressW: addr,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D11_COMPARISON_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
    };
    unsafe {
        let mut smp = None;
        device.CreateSamplerState(&desc, Some(&mut smp))?;
        Ok(smp.unwrap())
    }
}

pub fn create_blend_state(device: &ID3D11Device, kind: BlendModeKind) -> windows::core::Result<ID3D11BlendState> {
    let rt = match kind {
        BlendModeKind::Opaque => D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: false.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_ZERO,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_ZERO,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        },
        BlendModeKind::AlphaBlend => D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_SRC_ALPHA,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        },
        BlendModeKind::Additive => D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_SRC_ALPHA,
            DestBlend: D3D11_BLEND_ONE,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_ONE,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        },
    };
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0] = rt;
    unsafe {
        let mut bs = None;
        device.CreateBlendState(&desc, Some(&mut bs))?;
        Ok(bs.unwrap())
    }
}
