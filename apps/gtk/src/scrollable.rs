//! What the GPU-drawn editor and terminal need to be `gtk::Scrollable`: they sit in a `gtk::ScrolledWindow` and so
//! get GTK's own overlay scrollbars, the same as every list in the app. Each widget keeps its own scroll position
//! and wheel handling; the adjustment only mirrors that position for the scrollbar, and moves the widget when the
//! scrollbar is dragged.

use gtk::{glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
pub struct Scroll {
    hadjustment: RefCell<Option<gtk::Adjustment>>,
    vadjustment: RefCell<Option<(gtk::Adjustment, glib::SignalHandlerId)>>,
    hpolicy: Cell<Policy>,
    vpolicy: Cell<Policy>,
    /// Set while the widget writes its position into the adjustment, so that isn't taken for a drag.
    syncing: Rc<Cell<bool>>,
    /// A sync waiting for idle: adjustments aren't changed while a frame is being drawn.
    pending: Cell<bool>,
}

#[derive(Clone, Copy)]
struct Policy(gtk::ScrollablePolicy);

impl Default for Policy {
    fn default() -> Self {
        Policy(gtk::ScrollablePolicy::Minimum)
    }
}

/// The `gtk::Scrollable` properties, for `ObjectImpl::properties`.
pub fn properties() -> Vec<glib::ParamSpec> {
    ["hadjustment", "vadjustment", "hscroll-policy", "vscroll-policy"]
        .into_iter()
        .map(glib::ParamSpecOverride::for_interface::<gtk::Scrollable>)
        .collect()
}

impl Scroll {
    /// `ObjectImpl::set_property` for the Scrollable properties; `moved` runs with the vertical adjustment's new
    /// value when something other than the widget moves it (the scrollbar).
    pub fn set_property(&self, value: &glib::Value, pspec: &glib::ParamSpec, moved: impl Fn(f64) + 'static) {
        match pspec.name() {
            "hadjustment" => *self.hadjustment.borrow_mut() = value.get().ok().flatten(),
            "vadjustment" => {
                if let Some((old, id)) = self.vadjustment.take() {
                    old.disconnect(id);
                }
                let Some(adj) = value.get::<Option<gtk::Adjustment>>().ok().flatten() else { return };
                let syncing = self.syncing.clone();
                let id = adj.connect_value_changed(move |adj| {
                    if !syncing.get() {
                        moved(adj.value());
                    }
                });
                *self.vadjustment.borrow_mut() = Some((adj, id));
            }
            "hscroll-policy" => self.hpolicy.set(Policy(value.get().unwrap_or(gtk::ScrollablePolicy::Minimum))),
            "vscroll-policy" => self.vpolicy.set(Policy(value.get().unwrap_or(gtk::ScrollablePolicy::Minimum))),
            _ => unimplemented!("{}", pspec.name()),
        }
    }

    /// `ObjectImpl::property` for the Scrollable properties.
    pub fn property(&self, pspec: &glib::ParamSpec) -> glib::Value {
        match pspec.name() {
            "hadjustment" => self.hadjustment.borrow().to_value(),
            "vadjustment" => self.vadjustment.borrow().as_ref().map(|(a, _)| a.clone()).to_value(),
            "hscroll-policy" => self.hpolicy.get().0.to_value(),
            "vscroll-policy" => self.vpolicy.get().0.to_value(),
            _ => unimplemented!("{}", pspec.name()),
        }
    }

    /// Mirrors the widget's position into the vertical adjustment at the next idle: `range` gives (value, upper,
    /// page size, step), read then.
    pub fn sync_later<W: IsA<gtk::Widget>>(&self, widget: &W, scroll: impl Fn(&W) -> Option<&Scroll> + 'static, range: impl Fn(&W) -> Option<(f64, f64, f64, f64)> + 'static) {
        if self.vadjustment.borrow().is_none() || self.pending.replace(true) {
            return;
        }
        let weak = widget.downgrade();
        glib::idle_add_local_once(move || {
            let Some(widget) = weak.upgrade() else { return };
            let Some(me) = scroll(&widget) else { return };
            me.pending.set(false);
            let (Some(adj), Some((value, upper, page, step))) = (me.vadjustment.borrow().as_ref().map(|(a, _)| a.clone()), range(&widget)) else { return };
            if (adj.value(), adj.upper(), adj.page_size(), adj.step_increment()) == (value, upper, page, step) {
                return;
            }
            me.syncing.set(true);
            adj.configure(value, 0.0, upper.max(page), step, (page * 0.9).max(step), page);
            me.syncing.set(false);
        });
    }
}

/// `child` in a ScrolledWindow with a vertical overlay scrollbar only, as the editor and terminal are placed.
pub fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(child)
        .build()
}
