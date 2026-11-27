//! Zoom (Ctrl+= / Ctrl+- / Ctrl+0, starting from `window.zoom` in settings.json) for the whole window, the way a browser zooms a page: `ZoomBin` lays its child
//! out smaller by the zoom level and draws it scaled back up, so text, icons, padding and the GPU-drawn editor and
//! terminal all grow together, and clicks land where they should.

use gtk::subclass::prelude::*;
use gtk::{gdk, glib, gsk, prelude::*};
use std::cell::{Cell, RefCell};

/// Ctrl+= and Ctrl+- move by this many percent.
const STEP: f64 = 10.0;

thread_local! {
    /// The zoom in percent, as shown in the header.
    static PERCENT: Cell<f64> = const { Cell::new(100.0) };
    /// `window.zoom` from settings.json: where the window starts and what Ctrl+0 returns to.
    static DEFAULT: Cell<Option<f64>> = const { Cell::new(None) };
    /// Every ZoomBin, to lay out again when the level changes.
    static BINS: RefCell<Vec<glib::WeakRef<ZoomBin>>> = const { RefCell::new(Vec::new()) };
    /// `base()`, once the display it's read from is open.
    #[cfg(windows)]
    static BASE: Cell<Option<f32>> = const { Cell::new(None) };
}

/// The scale everything is drawn at: 1.0 is GTK's own size.
pub fn level() -> f32 {
    PERCENT.with(Cell::get) as f32 / 100.0 * base()
}

/// How much bigger than GTK's own pixels Oblyn draws at 100%. On Linux, none: 100% is VS Code's 100% (GTK's pixels
/// and VS Code's are the same), the editor and terminal included, and GTK follows the desktop's scale itself. On
/// Windows GTK only scales by whole numbers, so a display set to 125% or 150% would draw at 100%: the part it leaves
/// out is made up here, so 100% is the size Windows' display scale asks for, as it is in VS Code.
fn base() -> f32 {
    #[cfg(windows)]
    {
        if let Some(base) = BASE.with(Cell::get) {
            return base;
        }
        // GTK's whole-number scale, from the display once it's open; until then nothing is drawn to read it for.
        let Some(display) = gdk::Display::default() else { return 1.0 };
        let gtk_scale = display.monitors().item(0).and_downcast::<gdk::Monitor>().map_or(1, |m| m.scale_factor()).max(1);
        // SAFETY: a plain Win32 query with no arguments (Windows 10 1607 and later, which GTK 4 needs anyway).
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() };
        let base = (dpi as f32 / 96.0 / gtk_scale as f32).max(1.0);
        BASE.with(|b| b.set(Some(base)));
        base
    }
    #[cfg(not(windows))]
    1.0
}

/// The zoom in percent.
pub fn percent() -> f64 {
    PERCENT.with(Cell::get)
}

/// Zooms in (> 0), out (< 0) or back to the default from settings.json (0). A zoom from the keyboard isn't written
/// to settings.json.
pub fn step(direction: i32) {
    let (min, max) = crate::settings::ZOOM_RANGE;
    let next = match direction.signum() {
        0 => DEFAULT.with(Cell::get).unwrap_or(100.0),
        d => ((percent() + d as f64 * STEP) / STEP).round() * STEP,
    };
    set(next.clamp(min, max));
}

/// Takes `window.zoom` from the settings. The window follows it when it changes, and not when some other setting
/// does, so a zoom from the keyboard survives changing the theme.
pub fn set_default(percent: f64) {
    if DEFAULT.with(|d| d.replace(Some(percent))) != Some(percent) {
        set(percent);
    }
}

fn set(percent: f64) {
    if PERCENT.with(|p| p.replace(percent)) == percent {
        return;
    }
    BINS.with(|bins| {
        bins.borrow_mut().retain(|weak| match weak.upgrade() {
            Some(bin) => {
                bin.queue_resize();
                true
            }
            None => false,
        })
    });
}

/// Ctrl+scroll over the editor or the terminal: grows or shrinks that font, not the window, in whole points. Like the
/// window zoom from the keyboard it lasts until Oblyn quits; the size in settings.json stays where it is.
pub struct FontZoom {
    /// Points added to the font size from settings.json.
    delta: Cell<f32>,
    /// Scrolling not yet worth a whole point.
    carry: Cell<f64>,
}

impl FontZoom {
    pub const fn new() -> Self {
        FontZoom { delta: Cell::new(0.0), carry: Cell::new(0.0) }
    }

    /// `font` from the settings, with the zoom applied; the line height grows with it.
    pub fn apply(&self, font: oblyn_frame::Font) -> oblyn_frame::Font {
        let delta = self.delta.get();
        if delta == 0.0 {
            return font;
        }
        let (min, max) = crate::settings::FONT_SIZE_RANGE;
        let size = (font.size + delta).clamp(min as f32, max as f32);
        let line_height = (font.line_height * size / font.size).round().max(size);
        oblyn_frame::Font { size, line_height, ..font }
    }

    /// Takes a Ctrl+scroll of `dy` (up is negative, so it zooms in) over a font that is `base` points in settings.json.
    /// Returns whether the size changed.
    pub fn scroll(&self, base: f32, unit: gdk::ScrollUnit, dy: f64) -> bool {
        // A wheel notch is a point; a touchpad moves a point every 20 pixels.
        let points = if unit == gdk::ScrollUnit::Wheel { -dy } else { -dy / 20.0 };
        self.carry.set(self.carry.get() + points);
        let whole = self.carry.get().trunc();
        self.carry.set(self.carry.get() - whole);
        if whole == 0.0 {
            return false;
        }
        let (min, max) = crate::settings::FONT_SIZE_RANGE;
        let next = (self.delta.get() + whole as f32).clamp(min as f32 - base, max as f32 - base);
        self.delta.replace(next) != next
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ZoomBin {
        pub child: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ZoomBin {
        const NAME: &'static str = "OblynZoomBin";
        type Type = super::ZoomBin;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ZoomBin {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for ZoomBin {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            self.child.borrow().as_ref().map_or(gtk::SizeRequestMode::ConstantSize, |c| c.request_mode())
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.child.borrow().clone() else { return (0, 0, -1, -1) };
            let z = level();
            let for_size = if for_size < 0 { -1 } else { (for_size as f32 / z).floor() as i32 };
            let (min, nat, _, _) = child.measure(orientation, for_size);
            ((min as f32 * z).ceil() as i32, (nat as f32 * z).ceil() as i32, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(child) = self.child.borrow().clone() else { return };
            let z = level();
            let (w, h) = ((width as f32 / z).floor() as i32, (height as f32 / z).floor() as i32);
            child.allocate(w, h, -1, Some(gsk::Transform::new().scale(z, z)));
        }
    }
}

glib::wrapper! {
    pub struct ZoomBin(ObjectSubclass<imp::ZoomBin>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ZoomBin {
    /// Wraps `child` so it zooms with the rest of the window.
    pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let bin: ZoomBin = glib::Object::builder().build();
        child.set_parent(&bin);
        *bin.imp().child.borrow_mut() = Some(child.clone().upcast());
        bin.set_hexpand(child.hexpands());
        bin.set_vexpand(child.vexpands());
        BINS.with(|bins| bins.borrow_mut().push(bin.downgrade()));
        bin
    }
}
