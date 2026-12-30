//! The texts behind Help ▸ Ask Claude… and Help ▸ Request a feature…. The editor
//! itself sends nothing: the user pastes or posts them in the web browser, so
//! no key or paid plan is needed.

use gtk::glib;

use crate::help::TOPICS;

/// A new chat on the Claude website.
pub const CLAUDE_URL: &str = "https://claude.ai/new";
/// Where a feature request is posted (needs a free GitHub account).
const REQUESTS_URL: &str = "https://github.com/Triqstr/vidcut/issues/new";
/// The longest link used to fill in GitHub's page; longer ones are refused.
const MAX_LINK: usize = 6000;

/// The question for Claude, with the editor's how-tos in it. The question is also
/// at the end, because it is easy to lose after so much text.
pub fn question(typed: &str) -> String {
    let typed = typed.trim();
    format!(
        "I use Ward's Video Editor {version}, a simple video editor for Linux.

My question:
{typed}

Please answer my question about Ward's Video Editor, using its help text below.
- Give short numbered steps in plain words, with the exact names of the buttons, menus and keys. I may be new to video editing.
- Only use what is in the help text. Don't make up buttons or menus, or take them from other video editors.
- If the help text shows no way to do it, say so. Suggest a way around it if there is one, and tell me I can choose Help ▸ Request a feature… in the editor.

===== Help text of Ward's Video Editor =====

{help}
===== End of the help text =====

My question again:
{typed}
",
        version = env!("CARGO_PKG_VERSION"),
        help = help_text()
    )
}

/// A feature request as it is posted.
pub fn request(typed: &str) -> String {
    format!(
        "{}\n\n(Feature request from Ward's Video Editor {})\n",
        typed.trim(),
        env!("CARGO_PKG_VERSION")
    )
}

/// The page for posting a request, and whether the request is filled in there
/// already. A very long one has to be pasted.
pub fn request_page(typed: &str) -> (String, bool) {
    let escape = |text: &str| glib::Uri::escape_string(text, None::<&str>, false);
    let link = format!(
        "{REQUESTS_URL}?title={}&body={}",
        escape(&request_title(typed)),
        escape(&request(typed))
    );
    if link.len() <= MAX_LINK {
        (link, true)
    } else {
        (REQUESTS_URL.to_string(), false)
    }
}

/// The first line, cut at a word if it is long.
fn request_title(typed: &str) -> String {
    const LONGEST: usize = 70;
    let line = typed.trim().lines().next().unwrap_or_default().trim();
    if line.chars().count() <= LONGEST {
        return line.to_string();
    }
    let start: String = line.chars().take(LONGEST).collect();
    let cut = start.rfind(' ').unwrap_or(start.len());
    format!("{}…", start[..cut].trim_end())
}

/// Every how-to as plain text.
fn help_text() -> String {
    TOPICS
        .iter()
        .map(|t| format!("## {}\n{}\n\n", t.title, plain(t.body)))
        .collect()
}

/// Pango markup without the markup.
fn plain(markup: &str) -> String {
    match gtk::pango::parse_markup(markup, '\0') {
        Ok((_, text, _)) => text.to_string(),
        Err(_) => markup.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_comes_with_every_how_to() {
        let text = question("  How do I <fade> & cut?\n");
        assert_eq!(text.matches(":\nHow do I <fade> & cut?\n").count(), 2);
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
        for t in TOPICS {
            assert!(text.contains(&format!("## {}\n", t.title)), "{}", t.title);
        }
        // The how-tos come through as plain text.
        assert!(!text.contains("<b>") && !text.contains("&amp;"));
    }

    #[test]
    fn a_request_is_filled_in_on_the_page() {
        let (link, filled) = request_page(" Turn a video & more?\nIt's sideways #1 é ");
        assert!(filled);
        assert!(
            link.starts_with(&format!(
                "{REQUESTS_URL}?title=Turn%20a%20video%20%26%20more%3F&body=Turn%20a%20video"
            )),
            "{link}"
        );
        assert!(link.contains("sideways%20%231%20%C3%A9%0A%0A"), "{link}");
        // Nothing but the request and the version is in it.
        assert!(!request("x").contains("Claude"));
    }

    #[test]
    fn a_very_long_request_has_to_be_pasted() {
        let (link, filled) = request_page(&"é ".repeat(3000));
        assert_eq!((link.as_str(), filled), (REQUESTS_URL, false));
    }

    #[test]
    fn a_long_first_line_is_cut_at_a_word() {
        let title = request_title(&"música ".repeat(30));
        assert!(title.ends_with("música…"), "{title}");
        assert!(title.chars().count() <= 71);
    }
}
