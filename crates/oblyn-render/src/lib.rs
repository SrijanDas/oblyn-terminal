//! Draws a frame laid out by `oblyn-editor` (rectangles, then text, then cursors) into a wgpu texture. Apps own
//! the texture and show it however their toolkit can: on Linux it's exported as a dma-buf GTK composites without a
//! copy (see `dmabuf`), and anywhere else it can be read back.

#[cfg(target_os = "linux")]
pub mod dmabuf;

use glyphon::{Cache, ColorMode, Resolution, SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport};
use oblyn_frame::cosmic_text::FontSystem;
use oblyn_frame::{Color, Frame, Rect};

/// The format every target is in: plain RGBA bytes, colours stored as given (no sRGB conversion), which is what
/// GTK and the themes' hex colours both assume.
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Whether textures can be exported as dma-bufs (Linux with a Vulkan driver that supports it).
    pub dmabuf: bool,
    pub adapter_name: String,
}

impl Gpu {
    /// The system's GPU, preferring the integrated one (an editor doesn't need the big one, and it saves battery).
    pub fn new() -> Option<Gpu> {
        #[cfg(target_os = "linux")]
        if let Some(gpu) = dmabuf::gpu() {
            return Some(gpu);
        }
        // On Windows, Direct3D 12 first: it's the API every driver there is tested against, where some Vulkan
        // drivers (Intel's, for one) fall over in the first calls. Anything else, or a machine without it, gets
        // whatever wgpu finds.
        let backends = if cfg!(windows) { [wgpu::Backends::DX12, wgpu::Backends::all()] } else { [wgpu::Backends::all(), wgpu::Backends::all()] };
        for backends in backends {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_without_display_handle() });
            let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                ..Default::default()
            })) else {
                continue;
            };
            let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) else { continue };
            let info = adapter.get_info();
            return Some(Gpu { device, queue, dmabuf: false, adapter_name: format!("{}, {:?}", info.name, info.backend) });
        }
        None
    }

    /// A texture to draw into, readable back to the CPU.
    pub fn texture(&self, width: u32, height: u32) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oblyn target"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    /// The top-left `width` x `height` of a texture as RGBA bytes, `stride` bytes per row. Blocks until the GPU is
    /// done: the fallback when a texture can't be shared with the toolkit directly.
    pub fn read(&self, texture: &wgpu::Texture, width: u32, height: u32) -> (Vec<u8>, usize) {
        let stride = (width * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oblyn readback"),
            size: (stride * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: Default::default(), aspect: Default::default() },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: None },
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        let data = buffer.slice(..).get_mapped_range().map(|m| m.to_vec()).unwrap_or_default();
        (data, stride as usize)
    }

    /// Waits for everything submitted so far. Frames handed to another API must be finished first.
    pub fn finish(&self) {
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
    }
}

const QUAD_SHADER: &str = r#"
struct Screen { size: vec2<f32>, _pad: vec2<f32> };
@group(0) @binding(0) var<uniform> screen: Screen;

struct Quad { @location(0) rect: vec4<f32>, @location(1) color: vec4<f32> };
struct Out { @builtin(position) pos: vec4<f32>, @location(0) color: vec4<f32> };

@vertex fn vs(@builtin(vertex_index) i: u32, q: Quad) -> Out {
    let corner = array(vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0))[i];
    let px = q.rect.xy + corner * q.rect.zw;
    var out: Out;
    out.pos = vec4(px.x / screen.size.x * 2.0 - 1.0, 1.0 - px.y / screen.size.y * 2.0, 0.0, 1.0);
    out.color = q.color;
    return out;
}

@fragment fn fs(o: Out) -> @location(0) vec4<f32> {
    return vec4(o.color.rgb * o.color.a, o.color.a);
}
"#;

fn rgba(c: Color) -> [f32; 4] {
    [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, c.a as f32 / 255.0]
}

/// Draws frames. One per GPU device; it keeps the glyph atlas between frames.
pub struct Renderer {
    /// Shared by the atlas and viewport; kept for as long as they are.
    _cache: Cache,
    atlas: TextAtlas,
    text: TextRenderer,
    viewport: Viewport,
    swash: SwashCache,
    quads: wgpu::RenderPipeline,
    screen: wgpu::Buffer,
    screen_bind: wgpu::BindGroup,
    instances: wgpu::Buffer,
}

impl Renderer {
    pub fn new(gpu: &Gpu) -> Self {
        let device = &gpu.device;
        let cache = Cache::new(device);
        let mut atlas = TextAtlas::with_color_mode(device, &gpu.queue, &cache, FORMAT, ColorMode::Web);
        let text = TextRenderer::new(&mut atlas, device, wgpu::MultisampleState::default(), None);
        let viewport = Viewport::new(device, &cache);

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oblyn quads"),
            source: wgpu::ShaderSource::Wgsl(QUAD_SHADER.into()),
        });
        let screen = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oblyn screen"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let screen_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: screen.as_entire_binding() }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let quads = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("oblyn quads"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 32,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let instances = Self::instance_buffer(device, 256);
        Renderer { _cache: cache, atlas, text, viewport, swash: SwashCache::new(), quads, screen, screen_bind, instances }
    }

    fn instance_buffer(device: &wgpu::Device, count: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("oblyn quad instances"),
            size: count * 32,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Draws `frame` into the top-left of `target`, which must be at least the frame's size.
    pub fn draw(&mut self, gpu: &Gpu, fonts: &mut FontSystem, frame: &Frame, target: &wgpu::TextureView) {
        let (device, queue) = (&gpu.device, &gpu.queue);
        let (w, h) = (frame.width.max(1), frame.height.max(1));
        self.viewport.update(queue, Resolution { width: w, height: h });

        let quads: Vec<&Rect> = frame.rects.iter().chain(&frame.overlay).collect();
        let needed = quads.len() as u64;
        if needed * 32 > self.instances.size() {
            self.instances = Self::instance_buffer(device, needed.next_power_of_two());
        }
        let data: Vec<u8> = quads
            .iter()
            .flat_map(|r| {
                let c = rgba(r.color);
                [r.x, r.y, r.w, r.h, c[0], c[1], c[2], c[3]]
            })
            .flat_map(f32::to_le_bytes)
            .collect();
        queue.write_buffer(&self.instances, 0, &data);
        let mut screen = [0u8; 16];
        screen[0..4].copy_from_slice(&(w as f32).to_le_bytes());
        screen[4..8].copy_from_slice(&(h as f32).to_le_bytes());
        queue.write_buffer(&self.screen, 0, &screen);

        let areas = frame.texts.iter().map(|t| TextArea {
            buffer: t.buffer,
            left: t.x,
            top: t.y,
            scale: 1.0,
            bounds: TextBounds { left: t.clip.0 as i32, top: t.clip.1 as i32, right: t.clip.2 as i32, bottom: t.clip.3 as i32 },
            default_color: glyphon::Color::rgba(t.color.r, t.color.g, t.color.b, t.color.a),
            custom_glyphs: &[],
        });
        if let Err(e) = self.text.prepare(device, queue, fonts, &mut self.atlas, &self.viewport, areas, &mut self.swash) {
            eprintln!("oblyn-render: couldn't prepare text: {e}");
        }

        let mut enc = device.create_command_encoder(&Default::default());
        {
            let bg = rgba(frame.background);
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oblyn frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: bg[0] as f64, g: bg[1] as f64, b: bg[2] as f64, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, w, h);
            let under = frame.rects.len() as u32;
            pass.set_pipeline(&self.quads);
            pass.set_bind_group(0, &self.screen_bind, &[]);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            if under > 0 {
                pass.draw(0..6, 0..under);
            }
            if let Err(e) = self.text.render(&self.atlas, &self.viewport, &mut pass) {
                eprintln!("oblyn-render: couldn't draw text: {e}");
            }
            if needed as u32 > under {
                pass.set_pipeline(&self.quads);
                pass.set_bind_group(0, &self.screen_bind, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                pass.draw(0..6, under..needed as u32);
            }
        }
        queue.submit([enc.finish()]);
        self.atlas.trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblyn_frame::cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping};
    use oblyn_frame::{Frame, TextItem, Theme};

    const THEME: &str = include_str!("../../../themes/solarized-osaka.jsonc");
    const DEFAULTS: &str = include_str!("../../../themes/defaults.json");

    /// Renders a line of terminal text and a cursor and reads the pixels back: the background is the theme's, and
    /// the text and the cursor put other colours on it.
    #[test]
    fn draws_a_terminal_frame() {
        let Some(gpu) = Gpu::new() else {
            eprintln!("no GPU here; skipping");
            return;
        };
        let theme = Theme::from_json(THEME, DEFAULTS).unwrap();
        let mut fonts = FontSystem::new();
        let mut buffer = Buffer::new(&mut fonts, Metrics::new(14.0, 20.0));
        buffer.set_size(Some(320.0), Some(20.0));
        buffer.set_text("~/code $ cargo build", &Attrs::new().family(Family::Monospace), Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut fonts, false);
        let fg = theme.terminal.foreground;
        let frame = Frame {
            width: 320,
            height: 120,
            background: theme.terminal.background,
            rects: vec![],
            texts: vec![TextItem { buffer: &buffer, x: 4.0, y: 4.0, clip: (0.0, 0.0, 320.0, 120.0), color: fg }],
            overlay: vec![Rect { x: 200.0, y: 4.0, w: 8.0, h: 20.0, color: theme.terminal.cursor }],
        };
        let mut renderer = Renderer::new(&gpu);
        let texture = gpu.texture(320, 120);
        renderer.draw(&gpu, &mut fonts, &frame, &texture.create_view(&Default::default()));
        let (pixels, stride) = gpu.read(&texture, 320, 120);
        let px = |x: usize, y: usize| &pixels[y * stride + x * 4..y * stride + x * 4 + 3];
        let bg = theme.terminal.background;
        assert_eq!(px(319, 119), [bg.r, bg.g, bg.b]);
        let distinct: std::collections::HashSet<&[u8]> = (0..120).flat_map(|y| (0..320).map(move |x| (x, y))).map(|(x, y)| px(x, y)).collect();
        assert!(distinct.len() > 5, "text should draw several shades, got {}", distinct.len());
    }
}
