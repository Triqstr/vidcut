//! Menu ▸ Freeze frame: the video stands still at the red line for a while,
//! then goes on.

use gtk::prelude::*;
use gtk::{gio, glib};

use super::VidCutWindow;
use crate::engine;
use crate::model::{FREEZE_DEFAULT, format_time};

impl VidCutWindow {
    pub(super) fn freeze_frame(&self) {
        if self.inner.freezing.get() {
            return; // pressed twice
        }
        // Stop at the picture that will be held.
        if self.inner.playing.get() {
            self.toggle_play();
        }
        let t = self.inner.view.borrow().playhead;
        let (id, place, uri) = {
            let model = self.inner.model.borrow();
            let (id, place) = match model.freeze_at(t) {
                Ok(found) => found,
                Err(e) => {
                    drop(model);
                    self.set_status(&e);
                    return;
                }
            };
            let Some(clip) = model.clip(id) else {
                return;
            };
            (id, place, model.sources[clip.source].uri.clone())
        };
        self.set_status("Reading the picture…");
        self.inner.freezing.set(true);
        let w = self.weak();
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(move || engine::moment_of_picture(&uri, place)).await;
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            this.inner.freezing.set(false);
            let picture = match read {
                Ok(Ok(picture)) => picture,
                Ok(Err(e)) => return this.set_status(&e),
                Err(_) => return this.set_status("The editor could not read this picture."),
            };
            // Something was edited in the meantime.
            if this.inner.model.borrow().freeze_at(t) != Ok((id, place)) {
                this.set_status("The video changed meanwhile. Choose Freeze frame again.");
                return;
            }
            // Past the end of the video: go to where the picture will hold.
            // (Before the edit, which then shows that place right away.)
            let end = this.inner.model.borrow().clip(id).map_or(t, |c| c.end());
            if end < t {
                this.inner.view.borrow_mut().playhead = end;
            }
            let mut new = None;
            let done = format!(
                "The picture holds for {}. Drag its right edge to change that.",
                format_time(FREEZE_DEFAULT)
            );
            this.run_edit(&done, |m, _| {
                new = Some(m.freeze_frame(id, t, picture, FREEZE_DEFAULT)?);
                Ok(())
            });
            if let Some(new) = new {
                {
                    let mut view = this.inner.view.borrow_mut();
                    view.selection = vec![new];
                    view.title_sel = None;
                    view.box_sel = None;
                }
                this.update_actions();
                this.inner.area.queue_draw();
                this.inner.box_area.queue_draw();
            }
        });
    }
}
