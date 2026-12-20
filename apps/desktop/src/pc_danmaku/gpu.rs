//! Physical-pixel glyph phase cache; DWM composition is independent of video inference.
use super::{Entry, Scene, Viewport};
use anyhow::Result;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
    },
    core::{Interface, w},
};
use windows_numerics::Vector2;
const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 1024;
const MAX_LAYOUTS: usize = 2048;
struct TextLayout {
    layout: IDWriteTextLayout,
    commands: Option<ID2D1CommandList>,
    width: f32,
    height: f32,
    touched: u64,
}
// Rasterize the fractional horizontal phase into the glyph itself, then copy at whole pixels.
// This avoids filtering an already antialiased texture while keeping quarter-pixel motion.
fn pixel_phase(x: f32, y: f32, phases: u8) -> (f32, f32, u8) {
    let n = i64::from(phases);
    let q = (x * f32::from(phases)).round() as i64;
    (q.div_euclid(n) as f32, y.round(), q.rem_euclid(n) as u8)
}
struct Label {
    bitmap: ID2D1Bitmap1,
    width: f32,
    height: f32,
    bytes: usize,
    touched: u64,
}
pub struct Renderer {
    device: ID3D11Device,
    immediate: ID3D11DeviceContext,
    context: ID2D1DeviceContext,
    write: IDWriteFactory,
    swap: IDXGISwapChain1,
    target: Option<ID2D1Bitmap1>,
    _composition: IDCompositionDevice,
    _root: IDCompositionVisual,
    _target: IDCompositionTarget,
    cache: HashMap<(usize, u8), Label>,
    layouts: HashMap<usize, TextLayout>,
    visible: HashSet<usize>,
    outline: ID2D1SolidColorBrush,
    fill: ID2D1SolidColorBrush,
    format: Option<IDWriteTextFormat>,
    placements: Vec<(usize, f32, f32, u8)>,
    font_key: u32,
    phases: u8,
    cache_bytes: usize,
    tick: u64,
    size: (u32, u32),
}
impl Renderer {
    pub fn new(hwnd: HWND) -> Result<Self> {
        unsafe {
            let mut device = None;
            let mut immediate = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut immediate),
            )?;
            let device = device.unwrap();
            let immediate = immediate.unwrap();
            let dxgi: IDXGIDevice = device.cast()?;
            let adapter = dxgi.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let swap = factory.CreateSwapChainForComposition(
                &device,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: 1,
                    Height: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                },
                None,
            )?;
            let dxgi2: IDXGIDevice1 = dxgi.cast()?;
            dxgi2.SetMaximumFrameLatency(1)?;
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = factory.CreateDevice(&dxgi)?;
            let context = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let outline = context.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.,
                    g: 0.,
                    b: 0.,
                    a: 1.,
                },
                None,
            )?;
            let fill = context.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 1.,
                    g: 1.,
                    b: 1.,
                    a: 1.,
                },
                None,
            )?;
            let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = composition.CreateTargetForHwnd(hwnd, true)?;
            let visual = composition.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            composition.Commit()?;
            let mut renderer = Self {
                device,
                immediate,
                context,
                write,
                swap,
                target: None,
                _composition: composition,
                _root: visual,
                _target: target,
                cache: HashMap::new(),
                layouts: HashMap::new(),
                visible: HashSet::new(),
                outline,
                fill,
                format: None,
                placements: Vec::new(),
                font_key: 0,
                phases: 4,
                cache_bytes: 0,
                tick: 0,
                size: (1, 1),
            };
            renderer.bind_target()?;
            Ok(renderer)
        }
    }
    unsafe fn bind_target(&mut self) -> Result<()> {
        unsafe {
            let surface: IDXGISurface = self.swap.GetBuffer(0)?;
            let bitmap = self.context.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.,
                    dpiY: 96.,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            self.context.SetTarget(&bitmap);
            self.target = Some(bitmap);
            Ok(())
        }
    }
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if self.size == (width, height) {
            return Ok(());
        }
        unsafe {
            self.context.SetTarget(None);
            self.target = None;
            self.swap.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            self.bind_target()?;
        }
        self.size = (width, height);
        // Text textures belong to the device, not the swap-chain size. draw() checks actual font pixels.
        Ok(())
    }
    pub fn invalidate_cache(&mut self) {
        self.cache.clear();
        self.layouts.clear();
        self.cache_bytes = 0;
        self.format = None;
        self.font_key = 0;
        self.phases = 4;
    }
    fn layout(&mut self, index: usize, entry: &Entry, font: f32) -> Result<()> {
        if let Some(layout) = self.layouts.get_mut(&index) {
            layout.touched = self.tick;
            return Ok(());
        }
        if self.layouts.len() >= MAX_LAYOUTS {
            if let Some(key) = self
                .layouts
                .iter()
                .filter(|(k, _)| !self.visible.contains(k))
                .min_by_key(|(_, v)| v.touched)
                .map(|(k, _)| *k)
            {
                self.layouts.remove(&key);
            } else {
                return Ok(());
            }
        }
        unsafe {
            let format = match &self.format {
                Some(format) => format,
                None => {
                    let format = self.write.CreateTextFormat(
                        w!("Microsoft YaHei"),
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        font,
                        w!("zh-cn"),
                    )?;
                    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    self.format.insert(format)
                }
            };
            let text: Vec<u16> = entry.text.encode_utf16().collect();
            let layout = self
                .write
                .CreateTextLayout(&text, format, 16384., font * 3.)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            self.layouts.insert(
                index,
                TextLayout {
                    layout,
                    commands: None,
                    width: (metrics.widthIncludingTrailingWhitespace.ceil() + 6.).clamp(1., 16384.),
                    height: (metrics.height.ceil() + 6.).max(1.),
                    touched: self.tick,
                },
            );
        }
        Ok(())
    }
    unsafe fn paint_text(
        &self,
        layout: &IDWriteTextLayout,
        color: u32,
        x: f32,
        y: f32,
        opacity: f32,
    ) {
        unsafe {
            self.outline.SetOpacity(opacity);
            self.fill.SetOpacity(opacity);
            self.fill.SetColor(&D2D1_COLOR_F {
                r: ((color >> 16) & 255) as f32 / 255.,
                g: ((color >> 8) & 255) as f32 / 255.,
                b: (color & 255) as f32 / 255.,
                a: 1.,
            });
            for (dx, dy) in [(2., 3.), (4., 3.), (3., 2.), (3., 4.)] {
                self.context.DrawTextLayout(
                    Vector2 {
                        X: x + dx,
                        Y: y + dy,
                    },
                    layout,
                    &self.outline,
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                );
            }
            self.context.DrawTextLayout(
                Vector2 {
                    X: x + 3.,
                    Y: y + 3.,
                },
                layout,
                &self.fill,
                D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
            );
        }
    }
    fn bitmap(&mut self, index: usize, phase: u8, color: u32) -> Result<()> {
        let key = (index, phase);
        if let Some(label) = self.cache.get_mut(&key) {
            label.touched = self.tick;
            return Ok(());
        }
        let Some(text) = self.layouts.get(&index) else {
            return Ok(());
        };
        let (layout, width, height) = (text.layout.clone(), text.width, text.height);
        let bytes = width as usize * height as usize * 4;
        if bytes > MAX_CACHE_BYTES {
            return Ok(());
        }
        while self.cache.len() >= MAX_CACHE_ENTRIES || self.cache_bytes + bytes > MAX_CACHE_BYTES {
            // Never evict a visible comment just to rebuild it on the following display tick.
            let victim = self
                .cache
                .iter()
                .filter(|((i, _), _)| !self.visible.contains(i))
                .min_by_key(|(_, v)| v.touched)
                .map(|(k, _)| *k);
            let Some(victim) = victim else {
                return Ok(());
            };
            self.cache_bytes -= self.cache.remove(&victim).unwrap().bytes;
        }
        unsafe {
            let bitmap = self.context.CreateBitmap(
                D2D_SIZE_U {
                    width: width as u32,
                    height: height as u32,
                },
                None,
                0,
                &D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.,
                    dpiY: 96.,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    ..Default::default()
                },
            )?;
            self.context.SetTarget(&bitmap);
            self.context.BeginDraw();
            self.context.Clear(Some(&D2D1_COLOR_F::default()));
            self.paint_text(
                &layout,
                color,
                f32::from(phase) / f32::from(self.phases),
                0.,
                1.,
            );
            self.context.EndDraw(None, None)?;
            self.context.SetTarget(self.target.as_ref().unwrap());
            self.cache_bytes += bytes;
            self.cache.insert(
                key,
                Label {
                    bitmap,
                    width,
                    height,
                    bytes,
                    touched: self.tick,
                },
            );
        }
        Ok(())
    }
    fn vector_commands(&mut self, index: usize, color: u32) -> Result<()> {
        let Some(text) = self.layouts.get(&index) else {
            return Ok(());
        };
        if text.commands.is_some() {
            return Ok(());
        }
        let layout = text.layout.clone();
        unsafe {
            let commands = self.context.CreateCommandList()?;
            self.context.SetTarget(&commands);
            self.context.BeginDraw();
            // Command lists retain their resources: use immutable brushes rather than the mutable bitmap-raster brushes.
            let black = self.context.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.,
                    g: 0.,
                    b: 0.,
                    a: 1.,
                },
                None,
            )?;
            let brush = self.context.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: ((color >> 16) & 255) as f32 / 255.,
                    g: ((color >> 8) & 255) as f32 / 255.,
                    b: (color & 255) as f32 / 255.,
                    a: 1.,
                },
                None,
            )?;
            for (x, y) in [(2., 3.), (4., 3.), (3., 2.), (3., 4.)] {
                self.context.DrawTextLayout(
                    Vector2 { X: x, Y: y },
                    &layout,
                    &black,
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                );
            }
            self.context.DrawTextLayout(
                Vector2 { X: 3., Y: 3. },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
            );
            self.context.EndDraw(None, None)?;
            commands.Close()?;
            self.context.SetTarget(self.target.as_ref().unwrap());
            self.layouts.get_mut(&index).unwrap().commands = Some(commands);
        }
        Ok(())
    }
    fn position(
        e: &Entry,
        width: f32,
        scene: &Scene,
        time: f64,
        viewport: Viewport,
        phases: u8,
    ) -> (f32, f32, u8) {
        let scale = viewport.height / 720.;
        let x = if e.mode == 1 {
            let fraction = ((time - scene.settings.delay - e.time) / (e.end - e.time)) as f32;
            viewport.width - fraction * (viewport.width + width)
        } else {
            (viewport.width - width) / 2.
        };
        let y = if e.mode == 4 {
            viewport.height - (720. - e.y) * scale
        } else {
            e.y * scale
        };
        pixel_phase(viewport.x + x, viewport.y + y, phases)
    }
    // Rebuild the working set at membership/size changes, not at display rate.
    fn prepare_layouts(&mut self, scene: &Scene, indices: &[usize], font: f32) -> Result<()> {
        self.visible.clear();
        self.visible.extend(indices.iter().copied());
        for &i in indices {
            self.layout(i, &scene.entries[i], font)?;
        }
        let working_bytes: usize = indices
            .iter()
            .filter_map(|i| self.layouts.get(i))
            .map(|l| l.width as usize * l.height as usize * 4)
            .sum();
        // Adapt phase count under density/4K load, with headroom before upgrading to prevent cache churn.
        let desired = [4u8, 2]
            .into_iter()
            .find(|&n| {
                working_bytes.saturating_mul(n as usize) <= MAX_CACHE_BYTES
                    && indices.len().saturating_mul(n as usize) <= MAX_CACHE_ENTRIES
            })
            .unwrap_or(2);
        if desired < self.phases
            || desired > self.phases
                && working_bytes.saturating_mul(desired as usize) <= MAX_CACHE_BYTES * 3 / 4
        {
            self.cache.clear();
            self.cache_bytes = 0;
            self.phases = desired;
        }
        Ok(())
    }

    pub fn draw(
        &mut self,
        scene: &Scene,
        indices: &[usize],
        time: f64,
        viewport: Viewport,
        refresh_layouts: bool,
        capture: Option<&Path>,
    ) -> Result<()> {
        let font = (scene.settings.font_size * viewport.height / 720.).max(1.);
        let font_changed = self.font_key != font.to_bits();
        if font_changed {
            self.invalidate_cache();
            self.font_key = font.to_bits();
        }
        self.tick += 1;
        if refresh_layouts || font_changed {
            self.prepare_layouts(scene, indices, font)?;
        }
        self.placements.clear();
        for &i in indices {
            if let Some(layout) = self.layouts.get(&i) {
                let (x, y, phase) = Self::position(
                    &scene.entries[i],
                    layout.width,
                    scene,
                    time,
                    viewport,
                    self.phases,
                );
                self.placements.push((i, x, y, phase));
                self.bitmap(i, phase, scene.entries[i].color)?;
                if !self.cache.contains_key(&(i, phase)) {
                    self.vector_commands(i, scene.entries[i].color)?;
                }
            }
        }
        let opacity = (scene.settings.opacity / 100.).clamp(0., 1.);
        unsafe {
            self.context.BeginDraw();
            self.context.Clear(Some(&D2D1_COLOR_F::default()));
            self.context.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: viewport.x,
                    top: viewport.y,
                    right: viewport.x + viewport.width,
                    bottom: viewport.y + viewport.height,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            for &(i, x, y, phase) in &self.placements {
                if let Some(label) = self.cache.get(&(i, phase)) {
                    self.context.DrawBitmap(
                        &label.bitmap,
                        Some(&D2D_RECT_F {
                            left: x,
                            top: y,
                            right: x + label.width,
                            bottom: y + label.height,
                        }),
                        opacity,
                        D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                        None,
                        None,
                    );
                } else {
                    let layout = &self.layouts[&i];
                    // Under extreme load, reuse the shaped layout directly instead of cycling GPU allocations.
                    // Keep global opacity identical to the cached texture path, including overlapping outline passes.
                    if opacity < 1. {
                        self.context.PushLayer(
                            &D2D1_LAYER_PARAMETERS1 {
                                contentBounds: D2D_RECT_F {
                                    left: x,
                                    top: y,
                                    right: x + layout.width,
                                    bottom: y + layout.height,
                                },
                                maskTransform: windows_numerics::Matrix3x2::identity(),
                                opacity,
                                ..Default::default()
                            },
                            None,
                        );
                    }
                    if let Some(commands) = &layout.commands {
                        self.context.DrawImage(
                            commands,
                            Some(&Vector2 {
                                X: x + f32::from(phase) / f32::from(self.phases),
                                Y: y,
                            }),
                            None,
                            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                            D2D1_COMPOSITE_MODE_SOURCE_OVER,
                        );
                    }
                    if opacity < 1. {
                        self.context.PopLayer();
                    }
                }
            }
            self.context.PopAxisAlignedClip();
            self.context.EndDraw(None, None)?;
            if let Some(path) = capture {
                self.capture(path)?;
            }
            self.swap.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
    pub fn capture(&self, path: &Path) -> Result<()> {
        unsafe {
            // Readback is diagnostic-only, never in the normal render path.
            let source: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.unwrap();
            self.immediate.CopyResource(&staging, &source);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.immediate
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let mut rgba = Vec::with_capacity((desc.Width * desc.Height * 4) as usize);
            for y in 0..desc.Height as usize {
                let row = std::slice::from_raw_parts(
                    (mapped.pData as *const u8).add(y * mapped.RowPitch as usize),
                    desc.Width as usize * 4,
                );
                for p in row.as_chunks::<4>().0 {
                    rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
                }
            }
            self.immediate.Unmap(&staging, 0);
            let mut encoder = png::Encoder::new(File::create(path)?, desc.Width, desc.Height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&rgba)?;
        }
        Ok(())
    }
}
use std::fs::File;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subpixel_positions_are_monotonic_and_bounded_across_zero() {
        for phases in [1u8, 2, 4] {
            let mut previous = f32::NEG_INFINITY;
            for i in -10000..10000 {
                let x = i as f32 / 37.;
                let (pixel, y, phase) = pixel_phase(x, 12.4, phases);
                let actual = pixel + f32::from(phase) / f32::from(phases);
                assert!(actual >= previous);
                assert!((actual - x).abs() <= 0.5 / f32::from(phases) + 0.0001);
                assert_eq!(y, 12.);
                assert!(phase < phases);
                previous = actual;
            }
        }
    }
}
