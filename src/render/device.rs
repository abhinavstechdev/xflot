use windows::core::{Interface, Result};
use windows::Win32::Foundation::{E_FAIL, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_MAP_OPTIONS_READ,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIFactory2, IDXGIOutput,
    IDXGISurface, IDXGISwapChain1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE,
    DXGI_OUTPUT_DESC, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;

pub struct RenderDevice {
    pub d3d_device: ID3D11Device,
    pub d2d_factory: ID2D1Factory1,
    pub d2d_device: ID2D1Device,
    pub d2d_context: ID2D1DeviceContext,
    pub dwrite_factory: IDWriteFactory,
    pub wic_factory: Option<IWICImagingFactory>,
    pub dcomp_device: Option<IDCompositionDevice>,
    pub dcomp_target: Option<IDCompositionTarget>,
    pub dcomp_visual: Option<IDCompositionVisual>,
    pub swap_chain: IDXGISwapChain1,
    pub target_bitmap: Option<ID2D1Bitmap1>,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: f32,
    pub is_warp: bool,
    pub adapter_name: String,
    pub alpha_premul: bool,
    pub has_presented: std::sync::atomic::AtomicBool,
}

fn wide_buf_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Enumerate DXGI hardware adapters and pick the one actually driving `origin_hint`
/// (usually the iGPU on hybrid laptops), avoiding unnecessary discrete GPU wakeups and
/// ensuring zero-copy `IDXGIOutputDuplication` matches the monitor's display adapter.
unsafe fn pick_adapter_for_origin(origin_hint: Option<(i32, i32)>) -> Option<(IDXGIAdapter1, String)> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
    let mut best_match_dgpu: Option<(IDXGIAdapter1, String)> = None;
    let mut best_with_output: Option<(IDXGIAdapter1, String, bool)> = None;
    let mut best_any_igpu: Option<(IDXGIAdapter1, String)> = None;
    let mut i = 0u32;
    while let Ok(adapter) = factory.EnumAdapters1(i) {
        i += 1;
        let desc: DXGI_ADAPTER_DESC1 = match adapter.GetDesc1() {
            Ok(d) => d,
            Err(_) => continue,
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let name = wide_buf_to_string(&desc.Description);
        let lname = name.to_ascii_lowercase();
        let is_igpu = desc.VendorId == 0x8086
            || (desc.VendorId == 0x1002 && desc.DedicatedVideoMemory <= (4 * 1024 * 1024 * 1024usize))
            || lname.contains("radeon(tm) graphics")
            || lname.contains("740m")
            || lname.contains("780m")
            || lname.contains("iris")
            || lname.contains("uhd");

        if is_igpu && best_any_igpu.is_none() {
            best_any_igpu = Some((adapter.clone(), name.clone()));
        }

        let mut j = 0u32;
        while let Ok(output) = adapter.EnumOutputs(j) {
            j += 1;
            let odesc: DXGI_OUTPUT_DESC = match output.GetDesc() {
                Ok(d) => d,
                Err(_) => continue,
            };
            if let Some((px, py)) = origin_hint {
                let r = odesc.DesktopCoordinates;
                if px >= r.left && px < r.right && py >= r.top && py < r.bottom {
                    if is_igpu {
                        return Some((adapter, name));
                    } else if best_match_dgpu.is_none() {
                        best_match_dgpu = Some((adapter.clone(), name.clone()));
                    }
                }
            }
            if best_with_output.is_none() || (!best_with_output.as_ref().unwrap().2 && is_igpu) {
                best_with_output = Some((adapter.clone(), name.clone(), is_igpu));
            }
            let _: IDXGIOutput = output;
        }
    }
    best_match_dgpu
        .or_else(|| best_any_igpu)
        .or_else(|| best_with_output.map(|(a, n, _)| (a, n)))
}

unsafe fn create_d3d11_device_for_origin(
    origin_hint: Option<(i32, i32)>,
) -> Result<(ID3D11Device, bool, String)> {
    let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let mut d3d_device: Option<ID3D11Device> = None;

    if let Some((adapter, name)) = pick_adapter_for_origin(origin_hint) {
        let adapter_base: windows::Win32::Graphics::Dxgi::IDXGIAdapter = adapter.cast()?;
        if D3D11CreateDevice(
            &adapter_base,
            D3D_DRIVER_TYPE_UNKNOWN,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut d3d_device),
            None,
            None,
        )
        .is_ok()
        {
            if let Some(dev) = d3d_device.take() {
                return Ok((dev, false, name));
            }
        }
    }

    let hr = D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        None,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        Some(&feature_levels),
        D3D11_SDK_VERSION,
        Some(&mut d3d_device),
        None,
        None,
    );
    let mut is_warp = false;
    if hr.is_err() {
        is_warp = true;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut d3d_device),
            None,
            None,
        )?;
    }
    let dev = d3d_device.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    let name = if is_warp {
        "Microsoft Basic Render Driver (WARP)".to_string()
    } else if let Ok(dxgi_dev) = dev.cast::<IDXGIDevice>() {
        dxgi_dev
            .GetAdapter()
            .and_then(|a| a.GetDesc())
            .map(|d| wide_buf_to_string(&d.Description))
            .unwrap_or_else(|_| "Hardware GPU".to_string())
    } else {
        "Hardware GPU".to_string()
    };
    Ok((dev, is_warp, name))
}

impl RenderDevice {
    pub fn new(hwnd: HWND, width_px: u32, height_px: u32, dpi: f32) -> Result<Self> {
        Self::new_for_origin(hwnd, width_px, height_px, dpi, None)
    }

    pub fn new_for_origin(
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
        dpi: f32,
        origin_hint: Option<(i32, i32)>,
    ) -> Result<Self> {
        unsafe {
            let (d3d_device, is_warp, adapter_name) = create_d3d11_device_for_origin(origin_hint)?;
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi_device)?;
            let d2d_context = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let adapter = dxgi_device.GetAdapter()?;
            let dxgi_factory: IDXGIFactory2 = adapter.GetParent()?;

            let w = width_px.max(1);
            let h = height_px.max(1);
            let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            let swap_chain =
                dxgi_factory.CreateSwapChainForComposition(&dxgi_device, &swap_desc, None)?;

            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let dcomp_target = dcomp_device.CreateTargetForHwnd(hwnd, true)?;
            let dcomp_visual = dcomp_device.CreateVisual()?;
            dcomp_visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&dcomp_visual)?;
            dcomp_device.Commit()?;

            let mut dev = Self {
                d3d_device,
                d2d_factory,
                d2d_device,
                d2d_context,
                dwrite_factory,
                wic_factory: None,
                dcomp_device: Some(dcomp_device),
                dcomp_target: Some(dcomp_target),
                dcomp_visual: Some(dcomp_visual),
                swap_chain,
                target_bitmap: None,
                width_px: w,
                height_px: h,
                dpi,
                is_warp,
                adapter_name,
                alpha_premul: true,
                has_presented: std::sync::atomic::AtomicBool::new(false),
            };
            dev.bind_target_bitmap()?;
            Ok(dev)
        }
    }

    /// Creates an opaque hardware-accelerated HWND swap chain for standard captioned windows (Settings).
    pub fn new_for_hwnd(hwnd: HWND, width_px: u32, height_px: u32, dpi: f32) -> Result<Self> {
        unsafe {
            let (d3d_device, is_warp, adapter_name) = create_d3d11_device_for_origin(None)?;
            let dxgi_device: IDXGIDevice = d3d_device.cast()?;
            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = d2d_factory.CreateDevice(&dxgi_device)?;
            let d2d_context = d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let adapter = dxgi_device.GetAdapter()?;
            let dxgi_factory: IDXGIFactory2 = adapter.GetParent()?;

            let w = width_px.max(1);
            let h = height_px.max(1);
            let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };

            let swap_chain =
                dxgi_factory.CreateSwapChainForHwnd(&d3d_device, hwnd, &swap_desc, None, None)?;

            let mut dev = Self {
                d3d_device,
                d2d_factory,
                d2d_device,
                d2d_context,
                dwrite_factory,
                wic_factory: None,
                dcomp_device: None,
                dcomp_target: None,
                dcomp_visual: None,
                swap_chain,
                target_bitmap: None,
                width_px: w,
                height_px: h,
                dpi,
                is_warp,
                adapter_name,
                alpha_premul: false,
                has_presented: std::sync::atomic::AtomicBool::new(false),
            };
            dev.bind_target_bitmap()?;
            Ok(dev)
        }
    }

    pub fn ensure_wic(&mut self) -> Result<&IWICImagingFactory> {
        if self.wic_factory.is_none() {
            unsafe {
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                self.wic_factory = Some(wic);
            }
        }
        self.wic_factory
            .as_ref()
            .ok_or_else(|| windows::core::Error::from(E_FAIL))
    }

    pub fn bind_target_bitmap(&mut self) -> Result<()> {
        unsafe {
            self.d2d_context.SetTarget(None);
            self.target_bitmap = None;
            let surface: IDXGISurface = self.swap_chain.GetBuffer(0)?;
            let alpha_mode = if self.alpha_premul {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            } else {
                windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_IGNORE
            };
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: alpha_mode,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bitmap = self
                .d2d_context
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            self.d2d_context.SetTarget(&bitmap);
            self.d2d_context.SetDpi(self.dpi, self.dpi);
            self.target_bitmap = Some(bitmap);
            Ok(())
        }
    }

    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi: f32) -> Result<()> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        if w == self.width_px && h == self.height_px && (dpi - self.dpi).abs() < 0.01 {
            return Ok(());
        }
        unsafe {
            self.d2d_context.SetTarget(None);
            self.target_bitmap = None;
            self.swap_chain.ResizeBuffers(
                2,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            self.width_px = w;
            self.height_px = h;
            self.dpi = dpi;
            self.bind_target_bitmap()?;
            Ok(())
        }
    }

    pub fn present(&self, vsync: bool) -> Result<()> {
        unsafe {
            let interval = if vsync { 1 } else { 0 };
            self.swap_chain.Present(interval, DXGI_PRESENT(0)).ok()?;
            if let Some(ref dc) = self.dcomp_device {
                dc.Commit()?;
            }
            self.has_presented.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }
    }

    pub fn export_png(&mut self, path: &str) -> Result<()> {
        let Some(target_bmp) = self.target_bitmap.clone() else {
            return Ok(());
        };
        let w = self.width_px;
        let h = self.height_px;
        let dpi = self.dpi;
        let ctx = self.d2d_context.clone();
        unsafe {
            let alpha_mode = if self.alpha_premul {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            } else {
                windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_IGNORE
            };
            // After Present() on a FLIP_SEQUENTIAL swap chain (BufferCount=2), the just-rendered
            // frame resides in buffer index 1 while buffer 0 has rotated to the next backbuffer.
            let front_bmp = if self.has_presented.load(std::sync::atomic::Ordering::Relaxed) {
                self.swap_chain.GetBuffer::<IDXGISurface>(1).ok().and_then(|surf| {
                    let bprops = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: alpha_mode,
                        },
                        dpiX: dpi,
                        dpiY: dpi,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        ..Default::default()
                    };
                    ctx.CreateBitmapFromDxgiSurface(&surf, Some(&bprops)).ok()
                })
            } else {
                None
            };
            let src = front_bmp.unwrap_or(target_bmp);
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: alpha_mode,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let staging = ctx.CreateBitmap(
                windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width: w, height: h },
                None,
                0,
                &props,
            )?;
            staging.CopyFromBitmap(None, &src, None)?;
            let mapped = staging.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut pixels = vec![0u8; (w * h * 4) as usize];
            for row in 0..h {
                let src_row = std::slice::from_raw_parts(
                    mapped.bits.add((row * mapped.pitch) as usize),
                    (w * 4) as usize,
                );
                let dst_off = (row * w * 4) as usize;
                pixels[dst_off..dst_off + (w * 4) as usize].copy_from_slice(src_row);
            }
            staging.Unmap()?;

            let wic = self.ensure_wic()?;
            let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let stream = SHCreateStreamOnFileEx(
                windows::core::PCWSTR(wide.as_ptr()),
                0x1002, // STGM_CREATE | STGM_WRITE
                0x80,   // FILE_ATTRIBUTE_NORMAL
                true,
                None,
            )?;
            let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            frame.Initialize(None)?;
            frame.SetSize(w, h)?;
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            frame.SetPixelFormat(&mut fmt)?;
            frame.WritePixels(h, w * 4, &pixels)?;
            frame.Commit()?;
            encoder.Commit()?;
            Ok(())
        }
    }
}
