//! Graphics devices: D3D11 on the low-power (integrated) GPU, Direct2D,
//! DirectWrite, and the Windows compositor with its D2D interop device.

use std::cell::RefCell;
use std::rc::Rc;

use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::UI::Composition::{CompositionDrawingSurface, CompositionGraphicsDevice, Compositor};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device};
use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter1, IDXGIDevice, IDXGIDevice3, IDXGIFactory6,
};
use windows::Win32::System::Memory::{GetProcessHeap, HeapCompact};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::System::WinRT::Composition::ICompositorInterop;
use windows::core::{Interface, Result};

/// Cap Direct2D's internal texture/glyph cache (default is hundreds of MB).
const MAX_D2D_TEXTURE_MEMORY: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct RenderDevice {
    pub d3d: ID3D11Device,
    pub d2d_factory: ID2D1Factory1,
    pub d2d: ID2D1Device,
    pub dwrite: IDWriteFactory,
    pub compositor: Compositor,
    pub graphics: CompositionGraphicsDevice,
    /// Shared upload context for D2D bitmaps (dropped on idle trim).
    upload_ctx: Rc<RefCell<Option<ID2D1DeviceContext>>>,
}

impl RenderDevice {
    /// Needs a DispatcherQueue on the current thread (created in `main`).
    pub fn new() -> Result<Self> {
        unsafe {
            // Integrated GPU first, so the NVIDIA GPU can stay asleep.
            let factory: IDXGIFactory6 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let adapter: IDXGIAdapter1 = factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_MINIMUM_POWER)?;

            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0];
            let mut d3d = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let d3d: ID3D11Device = d3d.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?;

            let d2d_factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dxgi_device: IDXGIDevice = d3d.cast()?;
            let d2d = d2d_factory.CreateDevice(&dxgi_device)?;
            d2d.SetMaximumTextureMemory(MAX_D2D_TEXTURE_MEMORY);
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let compositor = Compositor::new()?;
            let interop: ICompositorInterop = compositor.cast()?;
            let graphics = interop.CreateGraphicsDevice(&d2d)?;

            Ok(Self { d3d, d2d_factory, d2d, dwrite, compositor, graphics, upload_ctx: Rc::new(RefCell::new(None)) })
        }
    }

    /// Reuses a single D2D device context for bitmap uploads instead of creating one per icon.
    pub fn upload_context(&self) -> Result<ID2D1DeviceContext> {
        let mut slot = self.upload_ctx.borrow_mut();
        if let Some(ctx) = slot.as_ref() {
            return Ok(ctx.clone());
        }
        let ctx = unsafe { self.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        *slot = Some(ctx.clone());
        Ok(ctx)
    }

    /// Releases transient D2D caches and asks DXGI/D3D11 drivers to discard scratch pools.
    pub fn trim(&self) {
        *self.upload_ctx.borrow_mut() = None;
        unsafe {
            self.d2d.ClearResources(0);
            if let Ok(dxgi3) = self.d3d.cast::<IDXGIDevice3>() {
                dxgi3.Trim();
            }
        }
    }

    /// Full idle trim: releases GPU caches, compacts the process heap, and moves
    /// cold one-time init/driver pages out of the active working set into Windows'
    /// standby list (instant soft-fault when needed again).
    pub fn trim_idle(&self) {
        self.trim();
        unsafe {
            if let Ok(heap) = GetProcessHeap() {
                let _ = HeapCompact(heap, Default::default());
            }
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    /// A premultiplied BGRA surface for D2D drawing, in physical pixels.
    pub fn create_surface(&self, w: f32, h: f32) -> Result<CompositionDrawingSurface> {
        self.graphics.CreateDrawingSurface(
            windows::Foundation::Size { Width: w.max(1.0), Height: h.max(1.0) },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )
    }
}
