//! Showing GPU-drawn frames in GTK, for the terminal, drawn with oblyn-render. Frames
//! go to GTK as dma-bufs without a copy where the driver allows (see oblyn_render::dmabuf), and are read back
//! through the CPU where it doesn't.

use gtk::{gdk, glib, graphene, prelude::*};
use oblyn_frame::cosmic_text::FontSystem;
use oblyn_frame::{Frame, Theme};
use oblyn_render::{Gpu, Renderer};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What every GPU-drawn widget shares: the GPU, the renderer and its glyph atlas, the fonts and the theme.
pub struct Shared {
    pub gpu: Gpu,
    pub renderer: RefCell<Renderer>,
    pub fonts: RefCell<FontSystem>,
    /// The colour theme Settings picks, with its name; swapped whole when it changes.
    theme: RefCell<(String, Rc<Theme>)>,
}

impl Shared {
    pub fn theme(&self) -> Rc<Theme> {
        self.theme.borrow().1.clone()
    }

    pub fn set_theme(&self, name: &str, theme: Theme) {
        *self.theme.borrow_mut() = (name.to_string(), Rc::new(theme));
    }
}

/// The GPU and its renderer, and the system's fonts, being made on their own threads (see [`prewarm`]).
struct Prewarm {
    gpu: std::thread::JoinHandle<Option<(Gpu, Renderer)>>,
    fonts: std::thread::JoinHandle<FontSystem>,
}

static PREWARM: std::sync::Mutex<Option<Prewarm>> = std::sync::Mutex::new(None);

/// Starts making the GPU device, the renderer (its shaders) and the font system, off the main thread, so they're
/// ready, or nearly, by the time the window first needs them: together they're over a second on Windows (DX12
/// device creation alone is ~700 ms, and a cold start parses every installed font), which used to run one after
/// the other on the main thread before the window could be built. Called first thing at launch; [`shared`] waits
/// for what's still running.
pub fn prewarm() {
    let gpu = std::thread::Builder::new().name("gpu-init".into()).spawn(|| {
        let gpu = Gpu::new()?;
        crate::trace::mark("GPU: device made");
        let renderer = Renderer::new(&gpu);
        crate::trace::mark("GPU: renderer made");
        Some((gpu, renderer))
    });
    let fonts = std::thread::Builder::new().name("font-init".into()).spawn(|| {
        let fonts = fonts_with_bundled();
        crate::trace::mark("GPU: system fonts loaded");
        fonts
    });
    if let (Ok(gpu), Ok(fonts)) = (gpu, fonts) {
        *PREWARM.lock().unwrap_or_else(|e| e.into_inner()) = Some(Prewarm { gpu, fonts });
    }
}

/// The GPU, renderer and fonts: from [`prewarm`] when it ran, otherwise made here.
fn gpu_and_fonts() -> Option<(Gpu, Renderer, FontSystem)> {
    let started = PREWARM.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(Prewarm { gpu, fonts }) = started {
        // A thread that panicked (a driver crash in device creation, say) counts as no GPU, as it would inline.
        let gpu = gpu.join().ok().flatten();
        let fonts = fonts.join().unwrap_or_else(|_| fonts_with_bundled());
        return gpu.map(|(gpu, renderer)| (gpu, renderer, fonts));
    }
    let gpu = Gpu::new()?;
    let renderer = Renderer::new(&gpu);
    Some((gpu, renderer, fonts_with_bundled()))
}

/// The system's fonts plus the one Oblyn Terminal ships, so the default font is there on a bare machine.
fn fonts_with_bundled() -> FontSystem {
    let mut fonts = FontSystem::new();
    let db = fonts.db_mut();
    db.load_font_data(include_bytes!("../../../fonts/JetBrainsMono-Regular.ttf").to_vec());
    db.load_font_data(include_bytes!("../../../fonts/JetBrainsMono-Bold.ttf").to_vec());
    fonts
}

thread_local! {
    static SHARED: Option<Rc<Shared>> = {
        crate::trace::mark("GPU: waiting for it");
        let made = gpu_and_fonts();
        crate::trace::mark("GPU: ready");
        match &made {
            Some((g, _, _)) => eprintln!("oblyn-terminal: drawing on {} ({})", g.adapter_name, if g.dmabuf { "dma-buf" } else { "read back" }),
            None => eprintln!("oblyn-terminal: no GPU to draw on"),
        }
        made.map(|(gpu, renderer, fonts)| {
            let shared = Rc::new(Shared {
                renderer: RefCell::new(renderer),
                gpu,
                fonts: RefCell::new(fonts),
                theme: RefCell::new({
                    let name = crate::settings::current().string(crate::settings::COLOR_THEME);
                    let theme = Rc::new(crate::themes::load(&name).theme);
                    (name, theme)
                }),
            });
            crate::trace::mark("GPU: theme loaded");
            // Never dropped: it lives for the whole run, and wgpu panics if dropped while Rust tears thread-locals
            // down at exit (its own are gone by then). The OS frees it.
            std::mem::forget(shared.clone());
            shared
        })
    };
}

pub fn shared() -> Option<Rc<Shared>> {
    MADE.with(|m| m.set(true));
    SHARED.with(Clone::clone)
}

/// [`shared`] if something has already asked for it, without waiting for the GPU otherwise.
pub fn shared_if_made() -> Option<Rc<Shared>> {
    if MADE.with(Cell::get) {
        shared()
    } else {
        None
    }
}

thread_local! {
    /// Whether [`shared`] has been asked for (and so made, or found missing).
    static MADE: Cell<bool> = const { Cell::new(false) };
}

/// The scale a widget really draws at: fractional scaling (125%, 150%) and the app's zoom included, so text stays
/// sharp.
pub fn scale_of(widget: &impl IsA<gtk::Widget>) -> f32 {
    let surface = widget.native().and_then(|n| n.surface()).map(|s| s.scale()).unwrap_or(widget.scale_factor() as f64) as f32;
    surface * crate::zoom::level()
}

/// One of the textures frames rotate through, so GTK can still be showing the last one while the next is drawn.
#[derive(Default)]
struct Slot {
    #[cfg(target_os = "linux")]
    shared: Option<oblyn_render::dmabuf::SharedTexture>,
    /// For the read-back path: a plain texture.
    plain: Option<wgpu::Texture>,
    /// The GdkTexture made for this slot at a frame size, reused while the size holds.
    #[cfg(target_os = "linux")]
    gdk: Option<(u32, u32, gdk::Texture)>,
}

const SLOTS: usize = 3;

/// A widget's frames on their way to GTK.
pub struct Surface {
    slots: Vec<Slot>,
    next: usize,
}

impl Default for Surface {
    fn default() -> Self {
        Surface { slots: (0..SLOTS).map(|_| Slot::default()).collect(), next: 0 }
    }
}

impl Surface {
    /// Draws `frame` on the GPU and adds it to `snapshot`, covering the widget.
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables, unused_labels))]
    pub fn present(&mut self, widget: &impl IsA<gtk::Widget>, shared: &Shared, fonts: &mut FontSystem, frame: &Frame, scale: f32, snapshot: &gtk::Snapshot) {
        let (fw, fh) = (frame.width.max(1), frame.height.max(1));
        let index = self.next;
        self.next = (self.next + 1) % SLOTS;
        let slot = &mut self.slots[index];

        let texture: Option<gdk::Texture> = 'tex: {
            #[cfg(target_os = "linux")]
            if shared.gpu.dmabuf {
                use oblyn_render::dmabuf::{padded, SharedTexture, FOURCC, MODIFIER_LINEAR};
                if slot.shared.as_ref().is_none_or(|t| t.width < fw || t.height < fh) {
                    slot.shared = SharedTexture::new(&shared.gpu, padded(fw), padded(fh));
                    slot.gdk = None;
                }
                if let Some(target) = &slot.shared {
                    shared.renderer.borrow_mut().draw(&shared.gpu, fonts, frame, &target.texture.create_view(&Default::default()));
                    // GTK reads the buffer as soon as it composites; the GPU has to be done with it by then.
                    shared.gpu.finish();
                    if let Some((gw, gh, tex)) = &slot.gdk {
                        if (*gw, *gh) == (fw, fh) {
                            break 'tex Some(tex.clone());
                        }
                    }
                    let export = target.export.clone();
                    use std::os::fd::AsRawFd;
                    let built = unsafe {
                        gdk::DmabufTextureBuilder::new()
                            .set_display(&widget.display())
                            .set_width(fw)
                            .set_height(fh)
                            .set_fourcc(FOURCC)
                            .set_modifier(MODIFIER_LINEAR)
                            .set_n_planes(1)
                            .set_fd(0, export.fd.as_raw_fd())
                            .set_stride(0, export.stride)
                            .set_offset(0, export.offset)
                            .set_premultiplied(true)
                            .build_with_release_func(move || drop(export))
                    };
                    match built {
                        Ok(tex) => {
                            slot.gdk = Some((fw, fh, tex.clone()));
                            break 'tex Some(tex);
                        }
                        Err(e) => eprintln!("oblyn-terminal: GTK wouldn't take the frame as a dma-buf: {e}"),
                    }
                }
            }
            // Read back: draw into a plain texture and copy the pixels through the CPU.
            if slot.plain.as_ref().is_none_or(|t| t.width() < fw || t.height() < fh) {
                slot.plain = Some(shared.gpu.texture(fw.div_ceil(256) * 256, fh.div_ceil(256) * 256));
            }
            let target = slot.plain.as_ref().unwrap();
            shared.renderer.borrow_mut().draw(&shared.gpu, fonts, frame, &target.create_view(&Default::default()));
            let (pixels, stride) = shared.gpu.read(target, fw, fh);
            let bytes = glib::Bytes::from_owned(pixels);
            Some(gdk::MemoryTexture::new(fw as i32, fh as i32, gdk::MemoryFormat::R8g8b8a8Premultiplied, &bytes, stride).upcast())
        };
        if let Some(texture) = texture {
            snapshot.append_texture(&texture, &graphene::Rect::new(0.0, 0.0, fw as f32 / scale, fh as f32 / scale));
        }
    }
}
