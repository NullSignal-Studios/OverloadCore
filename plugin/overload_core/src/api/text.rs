//! Small text helpers shared by modules.

use mod_api::Text;

/// Plain literal text.
pub fn plain(text: impl Into<String>) -> Text {
    Text::literal(text.into())
}

/// Literal text with a named Minecraft color (`yellow`, `red`, `green`, ...).
pub fn colored(text: impl Into<String>, color: &str) -> Text {
    let mut style = mod_api::text::TextStyle::default();
    style.color = Some(color.to_owned());
    Text::literal(text.into()).with_style(style)
}
