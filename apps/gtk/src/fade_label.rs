//! A one-line label for tab titles: a title too long to fit keeps its end and fades out at the start, instead of
//! being cut with "…".

use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk, prelude::*};
use std::cell::OnceCell;

/// A long title gets this many characters before it fades (the tab row lays tabs out at their minimum width).
const MIN_CHARS: i32 = 24;
/// Even a short title ("~", "tmp") gets at least this many characters of width.
const SHORTEST_CHARS: i32 = 12;
const MAX_CHARS: i32 = 32;
/// How wide the fade at the start is, in pixels.
const FADE: f32 = 24.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FadeLabel {
        pub label: OnceCell<gtk::Label>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FadeLabel {
        const NAME: &'static str = "OblynFadeLabel";
        type Type = super::FadeLabel;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for FadeLabel {
        fn dispose(&self) {
            if let Some(label) = self.label.get() {
                label.unparent();
            }
        }
    }

    impl WidgetImpl for FadeLabel {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let label = self.label.get().unwrap();
            let (min, nat, base_min, base_nat) = label.measure(orientation, for_size);
            if orientation == gtk::Orientation::Vertical {
                return (min, nat, base_min, base_nat);
            }
            let char_width = label.pango_context().metrics(None, None).approximate_char_width() / gtk::pango::SCALE;
            let floor = SHORTEST_CHARS * char_width;
            (nat.min(MIN_CHARS * char_width).max(floor), nat.min(MAX_CHARS * char_width).max(floor), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let label = self.label.get().unwrap();
            let (_, nat, _, _) = label.measure(gtk::Orientation::Horizontal, -1);
            // Laid out at its full width with its end at our end, so the part that doesn't fit is the start.
            let x = (width - nat).min(0);
            label.allocate(nat.max(width), height, baseline, Some(gsk::Transform::new().translate(&graphene::Point::new(x as f32, 0.0))));
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let label = self.label.get().unwrap();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            snapshot.push_clip(&bounds);
            if label.width() > obj.width() {
                snapshot.push_mask(gsk::MaskMode::Alpha);
                let stops = [gsk::ColorStop::new(0.0, gtk::gdk::RGBA::new(0.0, 0.0, 0.0, 0.0)), gsk::ColorStop::new(1.0, gtk::gdk::RGBA::BLACK)];
                snapshot.append_linear_gradient(&graphene::Rect::new(0.0, 0.0, FADE, h), &graphene::Point::new(0.0, 0.0), &graphene::Point::new(FADE, 0.0), &stops);
                snapshot.append_color(&gtk::gdk::RGBA::BLACK, &graphene::Rect::new(FADE, 0.0, (w - FADE).max(0.0), h));
                snapshot.pop();
                obj.snapshot_child(label, snapshot);
                snapshot.pop();
            } else {
                obj.snapshot_child(label, snapshot);
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct FadeLabel(ObjectSubclass<imp::FadeLabel>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl FadeLabel {
    pub fn new(text: &str) -> Self {
        let this: FadeLabel = glib::Object::builder().build();
        let label = gtk::Label::new(Some(text));
        label.set_xalign(0.0);
        // Hovering a title shows all of it.
        label.bind_property("label", &label, "tooltip-text").sync_create().build();
        label.set_parent(&this);
        this.imp().label.set(label).unwrap();
        this
    }

    pub fn label(&self) -> &gtk::Label {
        self.imp().label.get().unwrap()
    }
}
