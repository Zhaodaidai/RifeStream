//! Cached vector text commands rasterized at final physical-pixel coordinates.
use super::{
    Entry, Scene,
    geometry::{ScreenLayout, Viewport},
};
use anyhow::{Result, ensure};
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
const MAX_LAYOUTS: usize = 1024;
struct TextLayout {
    commands: ID2D1CommandList,
    width: f32,
    bounds: D2D_RECT_F,
    touched: u64,
}
// Only source time changes between display ticks. Geometry and COM references
// are prepared when membership, viewport, font or settings actually change.
#[derive(Clone, Copy, Debug)]
struct Motion {
    origin: f32,
    start: f64,
    velocity: f64,
    y: f32,
}
impl Motion {
    fn new(e: &Entry, width: f32, viewport: Viewport, y: f32) -> Self {
        Self {
            origin: viewport.x
                + if e.mode == 1 {
                    viewport.width
                } else {
                    (viewport.width - width) / 2.
                },
            start: e.time,
            velocity: if e.mode == 1 {
                f64::from(viewport.width + width) / (e.end - e.time)
            } else {
                0.
            },
            y,
        }
    }
    fn x(self, source_time: f64) -> f32 {
        self.origin - ((source_time - self.start) * self.velocity) as f32
    }
}
struct PreparedLabel {
    commands: ID2D1CommandList,
    motion: Motion,
}
pub struct Renderer {
    device: ID3D11Device,
    immediate: ID3D11DeviceContext,
    context: ID2D1DeviceContext,
    write: IDWriteFactory,
    swap: IDXGISwapChain1,
    target: Option<ID2D1Bitmap1>,
    _root: IDCompositionVisual,
    _target: IDCompositionTarget,
    layouts: HashMap<usize, TextLayout>,
    visible: HashSet<usize>,
    format: Option<IDWriteTextFormat>,
    prepared: Vec<PreparedLabel>,
    geometry: Option<ScreenLayout>,
    frame_ready: HANDLE,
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
                    Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
                    ..Default::default()
                },
                None,
            )?;
            let swap2: IDXGISwapChain2 = swap.cast()?;
            swap2.SetMaximumFrameLatency(1)?;
            let frame_ready = swap2.GetFrameLatencyWaitableObject();
            ensure!(
                !frame_ready.is_invalid(),
                "DXGI frame latency handle unavailable"
            );
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = factory.CreateDevice(&dxgi)?;
            let context = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            context.SetUnitMode(D2D1_UNIT_MODE_PIXELS);
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            // Transparent video overlays cannot use RGB ClearType safely.
            // Natural symmetric grayscale is rasterized once at the final position.
            let params = write.CreateCustomRenderingParams(
                1.8,
                1.0,
                0.0,
                DWRITE_PIXEL_GEOMETRY_FLAT,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
            )?;
            context.SetTextRenderingParams(&params);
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
                _root: visual,
                _target: target,
                layouts: HashMap::new(),
                visible: HashSet::new(),
                format: None,
                prepared: Vec::new(),
                geometry: None,
                frame_ready,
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
    pub fn frame_ready(&self) -> HANDLE {
        self.frame_ready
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
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
            )?;
            self.bind_target()?;
        }
        self.size = (width, height);
        // Vector commands survive swap-chain resizing; prepare_frame checks font pixels.
        Ok(())
    }
    pub fn invalidate_cache(&mut self) {
        self.prepared.clear();
        self.layouts.clear();
        self.format = None;
        self.geometry = None;
    }
    fn ensure_text_layout(&mut self, index: usize, entry: &Entry, font: f32) -> Result<()> {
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
                anyhow::bail!("Visible danmaku exceeds text layout budget");
            }
        }
        unsafe {
            let format = match &self.format {
                Some(format) => format,
                None => {
                    let format = self.write.CreateTextFormat(
                        w!("Microsoft YaHei"),
                        None,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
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
            let commands = self.text_commands(&layout, entry.color)?;
            let bounds = self.context.GetImageLocalBounds(&commands)?;
            self.layouts.insert(
                index,
                TextLayout {
                    commands,
                    bounds,
                    width: (metrics.widthIncludingTrailingWhitespace.ceil() + 6.).clamp(1., 16384.),
                    touched: self.tick,
                },
            );
        }
        Ok(())
    }
    // Cache shaped vector glyph commands, never a pre-antialiased text bitmap.
    // Immutable brushes are retained by the command list, not changed per frame.
    fn text_commands(&self, layout: &IDWriteTextLayout, color: u32) -> Result<ID2D1CommandList> {
        unsafe {
            let commands = self.context.CreateCommandList()?;
            let outline = self.context.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.,
                    g: 0.,
                    b: 0.,
                    a: 1.,
                },
                None,
            )?;
            let fill = self.context.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: ((color >> 16) & 255) as f32 / 255.,
                    g: ((color >> 8) & 255) as f32 / 255.,
                    b: (color & 255) as f32 / 255.,
                    a: 1.,
                },
                None,
            )?;
            self.context.SetTarget(&commands);
            self.context.BeginDraw();
            for (x, y) in [(2., 3.), (4., 3.), (3., 2.), (3., 4.)] {
                self.context.DrawTextLayout(
                    Vector2 { X: x, Y: y },
                    layout,
                    &outline,
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                );
            }
            self.context.DrawTextLayout(
                Vector2 { X: 3., Y: 3. },
                layout,
                &fill,
                D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
            );
            let result = self.context.EndDraw(None, None);
            self.context.SetTarget(self.target.as_ref().unwrap());
            result?;
            commands.Close()?;
            Ok(commands)
        }
    }
    // No hash lookup, text shaping, layout division or COM cloning in
    // the steady display loop; all of these belong to working-set changes.
    fn prepare_labels(
        &mut self,
        scene: &Scene,
        indices: &[usize],
        geometry: ScreenLayout,
    ) -> Result<()> {
        self.prepared.clear();
        self.visible.clear();
        self.visible.extend(indices.iter().copied());
        for &i in indices {
            let entry = &scene.entries[i];
            self.ensure_text_layout(i, entry, geometry.font)?;
            if let Some(label) = self.layouts.get(&i) {
                let Some(y) = geometry.row_origin(entry.y, label.bounds.top, label.bounds.bottom)
                else {
                    continue;
                };
                let motion = Motion::new(entry, label.width, geometry.video, y);
                self.prepared.push(PreparedLabel {
                    commands: label.commands.clone(),
                    motion,
                });
            }
        }
        Ok(())
    }

    fn prepare_frame(
        &mut self,
        scene: &Scene,
        indices: &[usize],
        viewport: Viewport,
        refresh_layouts: bool,
    ) -> Result<ScreenLayout> {
        let geometry_changed = self
            .geometry
            .is_none_or(|g| !g.matches(viewport, scene.settings.font_size, scene.settings.area));
        if geometry_changed {
            let geometry =
                ScreenLayout::new(viewport, scene.settings.font_size, scene.settings.area);
            if self
                .geometry
                .is_none_or(|g| g.font.to_bits() != geometry.font.to_bits())
            {
                self.invalidate_cache();
            }
            self.geometry = Some(geometry);
        }
        let geometry = self.geometry.expect("screen layout prepared");
        self.tick += 1;
        if refresh_layouts || geometry_changed {
            self.prepare_labels(scene, indices, geometry)?;
        }
        Ok(geometry)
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
        let geometry = self.prepare_frame(scene, indices, viewport, refresh_layouts)?;
        unsafe {
            self.context.BeginDraw();
            self.context.Clear(Some(&D2D1_COLOR_F::default()));
            let clip = geometry.clip;
            self.context.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: clip.x,
                    top: clip.y,
                    right: clip.x + clip.width,
                    bottom: clip.y + clip.height,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            for label in &self.prepared {
                let x = label.motion.x(time);
                let y = label.motion.y;
                self.context.DrawImage(
                    &label.commands,
                    Some(&Vector2 { X: x, Y: y }),
                    None,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
            }
            self.context.PopAxisAlignedClip();
            self.context.EndDraw(None, None)?;
            if let Some(path) = capture {
                self.capture(path)?;
            }
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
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

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.frame_ready);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prepared_motion_matches_reference_with_letterbox_and_fixed_modes() {
        for mode in [1, 4, 5] {
            let entry = Entry {
                time: 3600.,
                end: 3608.,
                text: String::new(),
                mode,
                color: 0,
                width: 213.25,
                y: 611.5,
            };
            let viewport = Viewport {
                x: 37.5,
                y: 131.25,
                width: 2731.5,
                height: 1535.25,
            };
            let motion = Motion::new(
                &entry,
                entry.width,
                viewport,
                viewport.y + entry.y * viewport.height / 720.,
            );
            for i in 0..2400 {
                let time = 3600. + i as f64 / 300.;
                let x = if mode == 1 {
                    viewport.width
                        - ((time - entry.time) / (entry.end - entry.time)) as f32
                            * (viewport.width + entry.width)
                } else {
                    (viewport.width - entry.width) / 2.
                } + viewport.x;
                assert!((motion.x(time) - x).abs() < 0.001);
                assert!((motion.y - (viewport.y + entry.y * viewport.height / 720.)).abs() < 0.001);
            }
        }
    }
    #[test]
    fn continuous_positions_have_uniform_velocity_at_all_refresh_rates() {
        let e = Entry {
            time: 1.,
            end: 9.,
            text: String::new(),
            mode: 1,
            color: 0xffffff,
            width: 72.,
            y: 0.,
        };
        let viewport = Viewport {
            x: 0.,
            y: 0.,
            width: 1920.,
            height: 1080.,
        };
        for hz in [60, 120, 144, 165, 240, 360] {
            let step = (viewport.width + 72.) / 8. / hz as f32;
            let motion = Motion::new(&e, 72., viewport, 0.);
            let mut last = motion.x(1.);
            for i in 1..hz * 8 {
                let x = motion.x(1. + i as f64 / hz as f64);
                assert!((last - x - step).abs() < 0.0005, "{hz} Hz: {}", last - x);
                last = x;
            }
        }
    }
}
