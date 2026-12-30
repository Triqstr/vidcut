//! Menu ▸ Lower music under speech: its window, and keeping the preview in
//! step with where the talking is. Finding the talking is in `speech.rs`.

use gtk::prelude::*;

use super::VidCutWindow;
use crate::speech;
use crate::volume::{Waveform, db_label, from_db, to_db};

impl VidCutWindow {
    /// A file's sound has been read: finds the talking in it. The preview is
    /// only touched when some music plays differently because of it.
    pub(super) fn heard(&self, index: usize, wave: &Waveform) {
        let changed = self
            .inner
            .model
            .borrow_mut()
            .set_speech(index, speech::find(wave));
        if changed {
            self.refresh();
        }
    }

    /// Asks how much quieter the music gets, or turns it off.
    pub(super) fn choose_under_speech(&self) {
        let (ids, now) = {
            let model = self.inner.model.borrow();
            let ids = model.music(&self.inner.view.borrow().selection);
            let now = ids
                .iter()
                .find_map(|&id| model.clip(id).and_then(|c| c.under_speech));
            (ids, now)
        };
        if ids.is_empty() {
            self.set_status("Import some music (MP3) first.");
            return;
        }
        let label = |text: &str| {
            gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .wrap(true)
                .max_width_chars(56)
                .build()
        };
        let about = label(
            "The music gets quieter while someone talks on the Audio track, then comes \
             back up. \
             It keeps following when you cut or move clips.",
        );
        let db = now.map_or(speech::DEFAULT_DB, |low| -to_db(low));
        let scale = gtk::Scale::with_range(
            gtk::Orientation::Horizontal,
            speech::MIN_DB,
            speech::MAX_DB,
            1.0,
        );
        scale.set_width_request(360);
        scale.set_value(db);
        scale.add_mark(speech::MIN_DB, gtk::PositionType::Bottom, Some("a little"));
        scale.add_mark(
            speech::DEFAULT_DB,
            gtk::PositionType::Bottom,
            Some("normal"),
        );
        scale.add_mark(speech::MAX_DB, gtk::PositionType::Bottom, Some("a lot"));
        let amount = gtk::Label::new(Some(&db_label(from_db(-scale.value()))));
        amount.set_width_chars(9);
        let a = amount.clone();
        scale.connect_value_changed(move |s| a.set_text(&db_label(from_db(-s.value()))));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&scale);
        row.append(&amount);

        let off = gtk::Button::with_label("Turn off");
        off.set_sensitive(now.is_some());
        let cancel = gtk::Button::with_label("Cancel");
        let apply = gtk::Button::with_label("Apply");
        apply.add_css_class("suggested-action");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&off);
        buttons.append(&cancel);
        buttons.append(&apply);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&about);
        content.append(&label("How much quieter:"));
        content.append(&row);
        content.append(&buttons);
        let dialog = gtk::Window::builder()
            .title("Lower music under speech")
            .transient_for(&self.inner.window)
            .modal(true)
            .resizable(false)
            .child(&content)
            .default_widget(&apply)
            .focus_widget(&apply)
            .build();
        let d = dialog.clone();
        cancel.connect_clicked(move |_| d.close());
        let set = |low: Box<dyn Fn() -> Option<f64>>| {
            let (w, d, ids) = (self.weak(), dialog.clone(), ids.clone());
            move |_: &gtk::Button| {
                let low = low();
                d.close();
                if let Some(this) = Self::from_weak(&w) {
                    this.set_under_speech(&ids, low);
                }
            }
        };
        off.connect_clicked(set(Box::new(|| None)));
        apply.connect_clicked(set(Box::new(move || Some(from_db(-scale.value())))));
        dialog.present();
    }

    fn set_under_speech(&self, ids: &[u64], low: Option<f64>) {
        if !self.run_edit("", |m, _| m.set_under_speech(ids, low)) {
            return;
        }
        let text = {
            let model = self.inner.model.borrow();
            let dips = ids.iter().any(|&id| {
                model
                    .clip(id)
                    .is_some_and(|c| model.music_gains(c).is_some())
            });
            match low {
                None => "The music no longer gets quieter under speech.",
                Some(_) if !model.speech_ready() => {
                    "The music will get quieter under speech as soon as the editor has read the \
                     sound (it does that while playback is paused)."
                }
                Some(_) if dips => {
                    "The music now gets quieter where someone talks: see its waveform shrink. \
                     Choose the menu item again to change how much, or to turn it off."
                }
                Some(_) => {
                    "The editor hears no talking on the Audio track next to this music yet. If your \
                     speech is an MP3, drag it up to the Audio track."
                }
            }
        };
        self.set_status(text);
    }
}
