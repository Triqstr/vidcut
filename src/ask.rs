//! The text that Help ▸ Ask Claude… and Help ▸ Request a feature… put on the
//! clipboard, for pasting into a chat on the Claude website. VidCut itself
//! sends nothing, so no key or paid plan is needed.

use crate::help::TOPICS;

/// A new chat on the Claude website.
pub const CLAUDE_URL: &str = "https://claude.ai/new";
/// Where a feature request can be posted (needs a free GitHub account).
pub const REQUESTS_URL: &str = "https://github.com/Triqstr/vidcut/issues/new";

/// What the user wants from Claude.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// How do I do this?
    Help,
    /// VidCut should be able to do this.
    Feature,
}

/// The message to paste, with VidCut's how-tos in it. What the user typed is
/// also at the end, because it is easy to lose after so much text.
pub fn message(kind: Kind, typed: &str) -> String {
    let typed = typed.trim();
    let version = env!("CARGO_PKG_VERSION");
    let (what, rules) = match kind {
        Kind::Help => (
            "My question",
            "Please answer my question about VidCut, using its help text below.
- Give short numbered steps in plain words, with the exact names of the buttons, menus and keys. I may be new to video editing.
- Only use what is in the help text. Don't make up buttons or menus, or take them from other video editors.
- If the help text shows no way to do it, say so. Suggest a way around it if there is one, and tell me I can choose Help ▸ Request a feature… in VidCut."
                .to_string(),
        ),
        Kind::Feature => (
            "My idea",
            format!(
                "Please help me turn my idea for VidCut into a clear feature request.
1. Check the help text below first. If VidCut can already do this, tell me how and stop there.
2. If something important is unclear, ask me about it, at most three short questions in plain words. I may not be a programmer.
3. Then write the request in one block that I can copy, with: a short title, what I want to do and why, how it should work step by step, how it fits with what VidCut already has, and how to tell that it works. Don't write any program code.
4. Tell me I can post it at {REQUESTS_URL} (that needs a free GitHub account)."
            ),
        ),
    };
    format!(
        "I use VidCut {version}, a simple video editor for Linux.

{what}:
{typed}

{rules}

===== VidCut's help text =====

{}
===== End of the help text =====

{what} again:
{typed}
",
        help_text()
    )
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
    fn the_message_has_the_question_and_every_how_to() {
        for kind in [Kind::Help, Kind::Feature] {
            let text = message(kind, "  How do I <fade> & cut?\n");
            assert_eq!(text.matches(":\nHow do I <fade> & cut?\n").count(), 2);
            assert!(text.contains(env!("CARGO_PKG_VERSION")));
            for t in TOPICS {
                assert!(text.contains(&format!("## {}\n", t.title)), "{}", t.title);
            }
            // The how-tos come through as plain text.
            assert!(!text.contains("<b>") && !text.contains("&amp;"));
        }
    }

    #[test]
    fn a_feature_request_says_where_to_post_it() {
        assert!(message(Kind::Feature, "x").contains(REQUESTS_URL));
        assert!(!message(Kind::Help, "x").contains(REQUESTS_URL));
    }
}
