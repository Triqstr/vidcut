//! Help ▸ Ask Claude… and Help ▸ Request a feature…: a window to type in, that
//! copies the text from `ask.rs` and opens a page in the web browser.

use gtk::prelude::*;
use gtk::{gio, glib};

use super::VidCutWindow;
use crate::ask;

/// What such a window says and does.
struct Form {
    title: &'static str,
    about: &'static str,
    example: &'static str,
    steps: &'static str,
    button: &'static str,
    /// From what was typed: the text to copy, the page to open, and what to
    /// say once it is open.
    go: fn(&str) -> (String, String, &'static str),
}

impl VidCutWindow {
    /// Copies the question with the how-tos, to paste in a chat with Claude.
    pub(super) fn ask_claude(&self) {
        self.show_form(Form {
            title: "Ask Claude",
            about: "What would you like to know about Ward's Video Editor?",
            example: "For example: How do I make the music fade out at the end?",
            steps: "This is free. The editor copies your text together with its help, and opens the \
                    Claude website in your web browser. There:\n\
                    1. Sign in if it asks. A free Claude account is enough.\n\
                    2. Click in the message box, then press Ctrl+V or middle-click to paste.\n\
                    3. Press Enter to send it.",
            button: "Copy and open Claude",
            go: |typed| {
                (
                    ask::question(typed),
                    ask::CLAUDE_URL.to_string(),
                    "✓ Copied. Now paste it into Claude with Ctrl+V or a middle click. \
                     Keep the editor open until you have pasted it.",
                )
            },
        });
    }

    /// Opens the page for posting an idea to the maker of Ward's Video Editor.
    pub(super) fn request_feature(&self) {
        self.show_form(Form {
            title: "Request a feature",
            about: "What would you like Ward's Video Editor to do?",
            example: "For example: I want to turn a video that was filmed sideways.",
            steps: "Your request is a message to the maker of Ward's Video Editor, who decides what gets \
                    added. It doesn't change the editor.\n\n\
                    The editor opens its requests page on GitHub in your web browser, with your \
                    text filled in. Sign in if it asks (a GitHub account is free), then click \
                    the green button there to post it. Everyone can read what you post.",
            button: "Post a request…",
            go: |typed| {
                let (page, filled) = ask::request_page(typed);
                (
                    ask::request(typed),
                    page,
                    if filled {
                        "✓ Opened in your web browser. Nothing is posted until you click the \
                         green button there. If your text isn't there, paste it with Ctrl+V."
                    } else {
                        "✓ Copied, because it is too long to fill in by itself. Paste it on the \
                         page with Ctrl+V or a middle click, and add a short title."
                    },
                )
            },
        });
    }

    fn show_form(&self, form: Form) {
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
        let example = label(form.example);
        example.add_css_class("dim-label");
        // What happened after clicking the button.
        let result = label("");
        result.set_selectable(true);
        result.set_visible(false);

        let close = gtk::Button::with_label("Close");
        let go = gtk::Button::with_label(form.button);
        go.add_css_class("suggested-action");
        go.set_sensitive(false);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.append(&close);
        buttons.append(&go);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        content.set_margin_top(18);
        content.set_margin_bottom(18);
        content.set_margin_start(18);
        content.set_margin_end(18);
        content.append(&label(form.about));
        content.append(&scroll);
        content.append(&example);
        content.append(&label(form.steps));
        content.append(&result);
        content.append(&buttons);
        // Not modal: it stays open next to the browser, with the steps in it.
        let dialog = gtk::Window::builder()
            .title(form.title)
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
        go.connect_clicked(move |button| {
            let (copy, page, done) = (form.go)(&typed());
            // Ctrl+V pastes the clipboard; a middle click pastes the primary
            // selection, which is separate. Fill both.
            button.clipboard().set_text(&copy);
            button.primary_clipboard().set_text(&copy);
            match open(&page) {
                Ok(()) => result.set_label(done),
                Err(e) => {
                    // The page's plain address: the text is copied already.
                    let address = page.split('?').next().unwrap_or(&page);
                    result.set_label(&format!(
                        "✓ Copied. The editor could not open a web browser ({e}). Open one \
                         yourself, go to {address} and paste it there."
                    ));
                }
            }
            result.set_visible(true);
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
