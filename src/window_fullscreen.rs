//! Full screen preview: only the picture, for checking the edit before
//! exporting. It is the same window with the editing tools hidden, so
//! playback, the red line and the selection carry on as they were.

use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

use super::VidCutWindow;

/// The actions whose keys work in full screen. Editing keys are ignored
/// there: you couldn't see what they changed.
const MOVES: &[&str] = &[
    "home",
    "end",
    "back",
    "forward",
    "back-small",
    "forward-small",
];
const OTHERS: &[&str] = &["play", "full-screen"];

/// How long the line with the time and the keys stays on the picture.
const NOTE_TIME: Duration = Duration::from_secs(3);

/// The line at the bottom of the full screen picture.
pub(super) fn note_label() -> gtk::Label {
    gtk::Label::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .margin_bottom(24)
        .can_target(false)
        .visible(false)
        .css_classes(["full-note", "numeric"])
        .build()
}

impl VidCutWindow {
    pub(super) fn connect_full_screen(&self) {
        // The desktop decides when the window is really full screen (it can
        // also switch it by itself), so the layout follows the window.
        let w = self.weak();
        self.inner.window.connect_fullscreened_notify(move |_| {
            if let Some(this) = Self::from_weak(&w) {
                this.full_screen_changed();
            }
        });
        // Moving the mouse shows the time and the keys.
        let motion = gtk::EventControllerMotion::new();
        let w = self.weak();
        motion.connect_motion(move |_, x, y| {
            let Some(this) = Self::from_weak(&w) else {
                return;
            };
            // GTK also reports a "motion" when only the layout changed.
            let moved = this.inner.pointer.replace((x, y)) != (x, y);
            if moved && this.inner.window.is_fullscreen() {
                this.show_note();
            }
        });
        self.inner.preview.add_controller(motion);
    }

    pub(super) fn toggle_full_screen(&self) {
        let window = &self.inner.window;
        if window.is_fullscreen() {
            window.unfullscreen();
        } else {
            window.fullscreen();
        }
    }

    /// A key was pressed in full screen: true if its action must not run.
    pub(super) fn full_screen_blocks(&self, action: &str) -> bool {
        if !self.inner.window.is_fullscreen() {
            return false;
        }
        if action == "clear" {
            // Esc goes back to editing and leaves the selection alone.
            self.inner.window.unfullscreen();
            return true;
        }
        if MOVES.contains(&action) {
            self.show_note();
            return false;
        }
        !OTHERS.contains(&action)
    }

    fn full_screen_changed(&self) {
        let inner = &self.inner;
        let full = inner.window.is_fullscreen();
        for tool in &inner.editing_tools {
            tool.set_visible(!full);
        }
        // Box and title outlines are for editing; the picture itself
        // already has the boxes and titles in it.
        inner.box_area.set_visible(!full);
        if let Some(content) = inner.window.child() {
            content.set_margin_bottom(if full { 0 } else { super::BOTTOM_MARGIN });
        }
        if full {
            self.show_note();
        } else {
            self.hide_note();
            inner.preview.set_cursor(None);
            inner.area.grab_focus();
            inner.area.queue_draw();
            // The timeline went back to its start while it was hidden. Once
            // it has its size again, go to the red line.
            let w = self.weak();
            glib::timeout_add_local_once(Duration::from_millis(100), move || {
                if let Some(this) = Self::from_weak(&w) {
                    this.center_on_playhead();
                }
            });
        }
    }

    /// Playback reached the end: the screen is black, so say how to go on.
    pub(super) fn full_screen_ended(&self) {
        if self.inner.window.is_fullscreen() {
            self.show_note();
        }
    }

    /// Shows the time, the keys and the mouse pointer for a moment.
    fn show_note(&self) {
        let inner = &self.inner;
        self.update_note();
        inner.note.set_visible(true);
        inner.preview.set_cursor(None);
        let n = inner.note_count.get() + 1;
        inner.note_count.set(n);
        let w = self.weak();
        glib::timeout_add_local_once(NOTE_TIME, move || {
            if let Some(this) = Self::from_weak(&w)
                && this.inner.note_count.get() == n
                && this.inner.window.is_fullscreen()
            {
                this.hide_note();
                this.inner.preview.set_cursor_from_name(Some("none"));
            }
        });
    }

    fn hide_note(&self) {
        self.inner.note.set_visible(false);
    }

    /// Keeps the time on the note right.
    pub(super) fn update_note(&self) {
        let inner = &self.inner;
        if inner.window.is_fullscreen() {
            inner.note.set_label(&format!(
                "{}    Space: play or pause    ← →: 1 second    Esc: back to editing",
                inner.time_label.label()
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_screen_keys_are_real_actions() {
        for name in MOVES.iter().chain(OTHERS).chain(&["clear"]) {
            assert!(
                super::super::ACTIONS.iter().any(|a| a.0 == *name),
                "no action called \"{name}\""
            );
        }
    }
}
