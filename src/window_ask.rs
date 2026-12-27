//! Help ▸ Ask Claude… and Help ▸ Request a feature…: a window to type in. It
//! copies the text from `ask.rs` and opens the Claude website to paste it in.

use gtk::prelude::*;
use gtk::{gio, glib};

use super::VidCutWindow;
use crate::ask::{self, Kind};

impl VidCutWindow {
    pub(super) fn ask_claude(&self, kind: Kind) {
        let (title, about, hint) = match kind {
            Kind::Help => (
                "Ask Claude",
                "What would you like to know about VidCut?",
                "For example: How do I make the music fade out at the end?",
            ),
            Kind::Feature => (
                "Request a feature",
                "What should VidCut be able to do? Claude helps you write it down clearly.",
                "For example: I want to turn a video that was filmed sideways.",
            ),
        };
        let label = |text: &str| {
            gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .wrap(true)
                .max_width_chars(60)
                .build()
        };
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(8)
            .right_margin(8)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(110)
            .has_frame(true)
            .vexpand(true)
            .child(&text)
            .build();
        let example = label(hint);
        example.add_css_class("dim-label");
        let steps = label(
            "This is free. VidCut copies your text together with its help, and opens the \
             Claude website in your web browser. There:\n\
             1. Sign in if it asks. A free Claude account is enough.\n\
             2. Click in the message box and press Ctrl+V to paste.\n\
             3. Press Enter to send it.",
        );
        // What happened after clicking the button.
        let result = label("");
        result.set_selectable(true);
        result.set_visible(false);

        let close = gtk::Button::with_label("Close");
        let go = gtk::Button::with_label("Copy and open Claude");
        go.add_css_class("suggested-action");
        go.set_sensitive(false);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        if kind == Kind::Feature {
            let post = gtk::Button::with_label("Post a request…");
            post.set_tooltip_text(Some(
                "Opens VidCut's requests page on GitHub, to paste what Claude wrote \
                 (needs a free GitHub account)",
            ));
            let r = result.clone();
            post.connect_clicked(move |_| {
                if let Err(e) = open(ask::REQUESTS_URL) {
                    say(&r, &no_browser(&e, ask::REQUESTS_URL));
                }
            });
            buttons.append(&post);
        }
        buttons.append(&close);
        buttons.append(&go);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&label(about));
        content.append(&scroll);
        content.append(&example);
        content.append(&steps);
        content.append(&result);
        content.append(&buttons);
        // Not modal: it stays open next to the browser, with the steps in it.
        let dialog = gtk::Window::builder()
            .title(title)
            .transient_for(&self.inner.window)
            .default_width(520)
            .child(&content)
            .focus_widget(&text)
            .build();

        let typed = {
            let buffer = text.buffer();
            move || {
                let (start, end) = buffer.bounds();
                buffer.text(&start, &end, false).trim().to_string()
            }
        };
        let (g, t) = (go.clone(), typed.clone());
        text.buffer()
            .connect_changed(move |_| g.set_sensitive(!t().is_empty()));
        let r = result.clone();
        go.connect_clicked(move |button| {
            button.clipboard().set_text(&ask::message(kind, &typed()));
            say(
                &r,
                &match open(ask::CLAUDE_URL) {
                    Ok(()) => "✓ Copied. Now paste it into Claude with Ctrl+V. Keep VidCut open \
                               until you have pasted it."
                        .to_string(),
                    Err(e) => format!("✓ Copied. {}", no_browser(&e, ask::CLAUDE_URL)),
                },
            );
        });
        let d = dialog.clone();
        close.connect_clicked(move |_| d.close());
        // Esc closes, Ctrl+Enter does the same as the button.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let d = dialog.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| {
            use gtk::gdk::{Key, ModifierType};
            match key {
                Key::Escape => {
                    if let Some(d) = d.upgrade() {
                        d.close();
                    }
                }
                Key::Return | Key::KP_Enter if state.contains(ModifierType::CONTROL_MASK) => {
                    if go.is_sensitive() {
                        go.emit_clicked();
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        dialog.add_controller(keys);
        dialog.present();
    }
}

fn open(url: &str) -> Result<(), glib::Error> {
    gio::AppInfo::launch_default_for_uri(url, None::<&gio::AppLaunchContext>)
}

fn no_browser(error: &glib::Error, url: &str) -> String {
    format!("VidCut could not open a web browser ({error}). Open one yourself and go to {url}")
}

fn say(label: &gtk::Label, text: &str) {
    label.set_label(text);
    label.set_visible(true);
}
