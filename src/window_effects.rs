//! Fades, transitions and looks: their menu, and applying them to the
//! selected clips. What they are and how they are drawn is in `effects.rs`.

use gtk::prelude::*;
use gtk::{gio, glib};

use super::{VidCutWindow, menu_item};
use crate::effects::{DEFAULT_LEN, FADE, LOOKS, MAX_LEN, MIN_LEN, TRANSITIONS};
use crate::model::{Clip, Lane, Ns, SECOND, Side};

/// The menu actions that pick one of a list: (name, what it changes). The
/// chosen key ("" for none) is the action's state, shown as a dot.
const PICKS: [(&str, Pick); 3] = [
    ("start-transition", Pick::Transition(Side::Start)),
    ("end-transition", Pick::Transition(Side::End)),
    ("look", Pick::Look),
];

/// The menu actions that are on or off, shown as a tick.
pub(super) const TICKS: [(&str, Side); 2] = [("fade-in", Side::Start), ("fade-out", Side::End)];

#[derive(Clone, Copy)]
enum Pick {
    Transition(Side),
    Look,
}

impl Pick {
    fn current(self, c: &Clip) -> &str {
        match self {
            Pick::Transition(side) => c.transition(side).map_or("", |t| t.about().key),
            Pick::Look => c.look.as_deref().unwrap_or(""),
        }
    }

    /// Only what has a picture. Sound can't wipe: it has Fade in / Fade out.
    fn applies_to(c: &Clip) -> bool {
        c.lane == Lane::Video
    }
}

/// The "Fades and effects" part of the menu. The lists come from the tables
/// in `effects.rs`, so new effects appear here by themselves.
pub(super) fn menu_section() -> gio::Menu {
    let list = |action: &str, none: &str, entries: Vec<(&str, &str)>| {
        let menu = gio::Menu::new();
        let add = |key: &str, name: &str| {
            let item = gio::MenuItem::new(Some(name), None);
            item.set_action_and_target_value(Some(action), Some(&key.to_variant()));
            menu.append_item(&item);
        };
        add("", none);
        for (key, name) in entries {
            add(key, name);
        }
        menu
    };
    let transitions = || TRANSITIONS.iter().map(|t| (t.key, t.name)).collect();
    let looks = LOOKS.iter().map(|l| (l.key, l.name)).collect();
    let section = gio::Menu::new();
    section.append_item(&menu_item("Fade in", "vc.fade-in", "f"));
    section.append_item(&menu_item("Fade out", "vc.fade-out", "<Shift>f"));
    section.append_submenu(
        Some("Start transition"),
        &list("vc.start-transition", "None", transitions()),
    );
    section.append_submenu(
        Some("End transition"),
        &list("vc.end-transition", "None", transitions()),
    );
    section.append_submenu(Some("Picture look"), &list("vc.look", "Normal", looks));
    section.append(
        Some("Fade / transition length…"),
        Some("vc.transition-length"),
    );
    section
}

impl VidCutWindow {
    pub(super) fn connect_effects(&self) {
        for (name, pick) in PICKS {
            let action = gio::SimpleAction::new_stateful(
                name,
                Some(glib::VariantTy::STRING),
                &"".to_variant(),
            );
            let w = self.weak();
            action.connect_activate(move |_, key| {
                if let (Some(this), Some(key)) =
                    (Self::from_weak(&w), key.and_then(|k| k.get::<String>()))
                {
                    this.pick_effect(pick, &key);
                }
            });
            self.inner.actions.add_action(&action);
        }
    }

    fn pick_effect(&self, pick: Pick, key: &str) {
        let ids: Vec<u64> = {
            let model = self.inner.model.borrow();
            self.selection()
                .into_iter()
                .filter(|&id| model.clip(id).is_some_and(|c| Pick::applies_to(c)))
                .collect()
        };
        let kind = (!key.is_empty()).then_some(key);
        match pick {
            Pick::Transition(side) => self.set_transition(&ids, side, kind),
            Pick::Look => {
                let done = match LOOKS.iter().find(|l| l.key == key) {
                    Some(l) => format!("Picture look: {}.", l.name),
                    None => "The picture looks normal again.".into(),
                };
                self.run_edit(&done, |m, _| m.set_look(&ids, kind));
            }
        }
    }

    fn set_transition(&self, ids: &[u64], side: Side, kind: Option<&str>) {
        let (does, end) = match side {
            Side::Start => ("begins", "start"),
            Side::End => ("ends", "end"),
        };
        if !self.run_edit("", |m, _| m.set_transition(ids, side, kind)) {
            return;
        }
        let made = {
            let model = self.inner.model.borrow();
            ids.iter()
                .filter_map(|&id| model.clip(id)?.transition(side).cloned())
                .next()
        };
        self.set_status(&match made {
            Some(t) => format!(
                "The clip now {does} with: {}, {} s. Drag the yellow handle on the clip to make it \
                 longer or shorter, or double-click it to type a number.",
                t.about().name,
                t.len as f64 / SECOND as f64
            ),
            None => format!("Transition at the {end} removed."),
        });
    }

    /// Fade in / Fade out: puts a plain fade on the selected clips, or takes
    /// it away when they all have one.
    pub(super) fn toggle_fade(&self, side: Side) {
        let ids = self.selection();
        let all = self
            .selected_clips(|clips| !clips.is_empty() && clips.iter().all(|c| has_fade(c, side)));
        self.set_transition(&ids, side, (!all).then_some(FADE));
    }

    fn selected_clips<T>(&self, f: impl FnOnce(&[&Clip]) -> T) -> T {
        let model = self.inner.model.borrow();
        let view = self.inner.view.borrow();
        let clips: Vec<&Clip> = view
            .selection
            .iter()
            .filter_map(|&id| model.clip(id))
            .collect();
        f(&clips)
    }

    /// Greys out what doesn't fit the selection, and shows what it has.
    pub(super) fn update_effect_actions(&self) {
        let action = |name: &str| {
            self.inner
                .actions
                .lookup_action(name)
                .and_then(|a| a.downcast::<gio::SimpleAction>().ok())
        };
        self.selected_clips(|clips| {
            for (name, side) in TICKS {
                if let Some(a) = action(name) {
                    let on = !clips.is_empty() && clips.iter().all(|c| has_fade(c, side));
                    a.set_enabled(!clips.is_empty());
                    a.set_state(&on.to_variant());
                }
            }
            for (name, pick) in PICKS {
                if let Some(a) = action(name) {
                    let first = clips.iter().find(|c| Pick::applies_to(c));
                    a.set_enabled(first.is_some());
                    a.set_state(&first.map_or("", |c| pick.current(c)).to_variant());
                }
            }
            if let Some(a) = action("transition-length") {
                a.set_enabled(clips.iter().any(|c| c.enter.is_some() || c.leave.is_some()));
            }
        });
    }

    /// Drags a fade's handle; false when none is being dragged.
    pub(super) fn drag_fade(&self, dx: f64) -> bool {
        const STEP: i64 = SECOND as i64 / 10;
        let mut view = self.inner.view.borrow_mut();
        // On a long video a pixel can be half a second. That is too coarse
        // for a fade: a pixel is never more than a tenth.
        let pps = view.pps.max(10.0);
        let Some(d) = view.fade_drag.as_mut() else {
            return false;
        };
        let max = self
            .inner
            .model
            .borrow()
            .clip(d.clip)
            .map_or(d.from, |c| c.max_transition_len(d.side));
        // Dragging into the clip makes it longer.
        let dir = if d.side == Side::Start { 1.0 } else { -1.0 };
        d.now = if dx.abs() < 3.0 {
            d.from // a plain click
        } else {
            let len = d.from as i64 + (dx * dir / pps * SECOND as f64) as i64;
            // Whole tenths of a second.
            (((len + STEP / 2).max(0) / STEP * STEP) as Ns).clamp(MIN_LEN, max)
        };
        let say = length_label(d.side, d.now);
        drop(view);
        self.set_status(&say);
        self.inner.area.queue_draw();
        true
    }

    pub(super) fn drop_fade(&self) {
        let dragged = self.inner.view.borrow_mut().fade_drag.take();
        if let Some(d) = dragged.filter(|d| d.now != d.from) {
            self.run_edit(&length_label(d.side, d.now), |m, _| {
                m.set_transition_len(d.clip, d.side, d.now)
            });
        }
    }

    /// Asks how long the selected clips' transitions take.
    pub(super) fn choose_transition_length(&self) {
        let ids = self.selection();
        let (enter, leave) = self.selected_clips(|clips| {
            let len = |side| clips.iter().find_map(|c| c.transition(side)).map(|t| t.len);
            (len(Side::Start), len(Side::End))
        });
        if enter.is_none() && leave.is_none() {
            self.set_status("Give the clip a fade or transition first.");
            return;
        }
        let secs = |t: Ns| t as f64 / SECOND as f64;
        let grid = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(8)
            .build();
        let spin = |row: i32, label: &str, len: Option<Ns>| {
            let spin = gtk::SpinButton::with_range(secs(MIN_LEN), secs(MAX_LEN), 0.1);
            spin.set_digits(1);
            spin.set_value(secs(len.unwrap_or(DEFAULT_LEN)));
            let label = gtk::Label::builder().label(label).xalign(0.0).build();
            let unit = gtk::Label::new(Some("seconds"));
            grid.attach(&label, 0, row, 1, 1);
            grid.attach(&spin, 1, row, 1, 1);
            grid.attach(&unit, 2, row, 1, 1);
            for w in [
                label.upcast_ref::<gtk::Widget>(),
                spin.upcast_ref(),
                unit.upcast_ref(),
            ] {
                w.set_sensitive(len.is_some());
            }
            spin
        };
        let start = spin(0, "At the start:", enter);
        let end = spin(1, "At the end:", leave);
        let cancel = gtk::Button::with_label("Cancel");
        let apply = gtk::Button::with_label("Apply");
        apply.add_css_class("suggested-action");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&cancel);
        buttons.append(&apply);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&grid);
        content.append(&buttons);
        let dialog = gtk::Window::builder()
            .title("Fade / transition length")
            .transient_for(&self.inner.window)
            .modal(true)
            .resizable(false)
            .child(&content)
            .default_widget(&apply)
            .build();
        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let w = self.weak();
        let d = dialog.clone();
        apply.connect_clicked(move |_| {
            // Also takes a number that was typed but not entered yet.
            start.update();
            end.update();
            let ns = |s: &gtk::SpinButton| (s.value() * 10.0).round() as Ns * (SECOND / 10);
            let (enter, leave) = (ns(&start), ns(&end));
            d.close();
            if let Some(this) = Self::from_weak(&w) {
                this.run_edit("Length changed.", |m, _| {
                    m.set_transition_lens(&ids, enter, leave)
                });
            }
        });
        dialog.present();
    }
}

fn length_label(side: Side, len: Ns) -> String {
    let end = match side {
        Side::Start => "start",
        Side::End => "end",
    };
    format!(
        "The fade or transition at the {end} takes {:.1} seconds.",
        len as f64 / SECOND as f64
    )
}

fn has_fade(c: &Clip, side: Side) -> bool {
    c.transition(side).is_some_and(|t| t.about().key == FADE)
}
