//! Small text helpers shared by modules.

use mod_api::{
    Text,
    text::{TextContent, TextStyle},
};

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

fn legacy_color_name(code: char) -> &'static str {
    match code.to_ascii_lowercase() {
        '0' => "black",
        '1' => "dark_blue",
        '2' => "dark_green",
        '3' => "dark_aqua",
        '4' => "dark_red",
        '5' => "dark_purple",
        '6' => "gold",
        '7' => "gray",
        '8' => "dark_gray",
        '9' => "blue",
        'a' => "green",
        'b' => "aqua",
        'c' => "red",
        'd' => "light_purple",
        'e' => "yellow",
        _ => "white",
    }
}

fn is_legacy_code(code: char) -> bool {
    matches!(
        code.to_ascii_lowercase(),
        '0'..='9' | 'a'..='f' | 'k' | 'l' | 'm' | 'n' | 'o' | 'r'
    )
}

fn reset_decorations(style: &mut TextStyle) {
    style.bold = None;
    style.italic = None;
    style.underlined = None;
    style.strikethrough = None;
    style.obfuscated = None;
}

fn apply_legacy_code(code: char, style: &mut TextStyle) {
    match code.to_ascii_lowercase() {
        '0'..='9' | 'a'..='f' => {
            style.color = Some(legacy_color_name(code).to_owned());
            reset_decorations(style);
        }
        'l' => style.bold = Some(true),
        'o' => style.italic = Some(true),
        'n' => style.underlined = Some(true),
        'm' => style.strikethrough = Some(true),
        'k' => style.obfuscated = Some(true),
        'r' => *style = TextStyle::default(),
        _ => {}
    }
}

fn push_styled(out: &mut Text, text: &str, style: &TextStyle) {
    if text.is_empty() {
        return;
    }
    out.children
        .push(Text::literal(text).with_style(style.clone()));
}

fn append_legacy(input: &str, style: &mut TextStyle, out: &mut Text) {
    let mut buf = String::new();
    for ch in input.chars() {
        buf.push(ch);
    }
    push_styled(out, &buf, style);
}

fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let raw = raw.strip_prefix('#')?;
    if raw.len() != 6 || !raw.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    Some((
        u8::from_str_radix(&raw[0..2], 16).ok()?,
        u8::from_str_radix(&raw[2..4], 16).ok()?,
        u8::from_str_radix(&raw[4..6], 16).ok()?,
    ))
}

fn parse_gradient_open(chars: &[char], start: usize) -> Option<((u8, u8, u8), (u8, u8, u8), usize)> {
    if start + 4 > chars.len() {
        return None;
    }
    let prefix: String = chars[start..start + 4].iter().collect();
    if !prefix.eq_ignore_ascii_case("<g:#") {
        return None;
    }
    let mut index = start + 4;
    let mut first = String::from("#");
    for _ in 0..6 {
        let ch = *chars.get(index)?;
        if !ch.is_ascii_hexdigit() {
            return None;
        }
        first.push(ch);
        index += 1;
    }
    if *chars.get(index)? != ':' {
        return None;
    }
    index += 1;
    if *chars.get(index)? != '#' {
        return None;
    }
    index += 1;
    let mut second = String::from("#");
    for _ in 0..6 {
        let ch = *chars.get(index)?;
        if !ch.is_ascii_hexdigit() {
            return None;
        }
        second.push(ch);
        index += 1;
    }
    if *chars.get(index)? != '>' {
        return None;
    }
    index += 1;
    Some((
        parse_hex_rgb(&first)?,
        parse_hex_rgb(&second)?,
        index - start,
    ))
}

fn find_gradient_close(chars: &[char], from: usize) -> Option<usize> {
    let mut index = from;
    while index + 4 <= chars.len() {
        if chars[index] == '<'
            && chars[index + 1] == '/'
            && chars[index + 2].eq_ignore_ascii_case(&'g')
            && chars[index + 3] == '>'
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn gradient_color(start: (u8, u8, u8), end: (u8, u8, u8), index: usize, total: usize) -> String {
    let factor = if total <= 1 {
        0.0
    } else {
        index as f64 / (total - 1) as f64
    };
    let mix = |a: u8, b: u8| -> u8 {
        (f64::from(a) + (f64::from(b) - f64::from(a)) * factor).round() as u8
    };
    format!(
        "#{:02X}{:02X}{:02X}",
        mix(start.0, end.0),
        mix(start.1, end.1),
        mix(start.2, end.2)
    )
}

fn count_gradient_chars(text: &Text) -> usize {
    let own = match &text.content {
        TextContent::Literal(value) => value.chars().filter(|ch| *ch != '\n').count(),
        _ => 0,
    };
    own + text
        .children
        .iter()
        .map(count_gradient_chars)
        .sum::<usize>()
}

fn recolor_gradient(
    mut node: Text,
    start: (u8, u8, u8),
    end: (u8, u8, u8),
    cursor: &mut usize,
    total: usize,
) -> Text {
    let own_literal = match &node.content {
        TextContent::Literal(value) => Some(value.clone()),
        _ => None,
    };
    let mut children = Vec::new();
    if let Some(literal) = own_literal {
        node.content = TextContent::Literal(String::new());
        let base_style = node.style.clone();
        for ch in literal.chars() {
            if ch == '\n' {
                children.push(Text::literal("\n"));
                continue;
            }
            let mut style = base_style.clone();
            style.color = Some(gradient_color(start, end, *cursor, total));
            *cursor += 1;
            children.push(Text::literal(ch.to_string()).with_style(style));
        }
    }
    for child in node.children {
        children.push(recolor_gradient(child, start, end, cursor, total));
    }
    node.children = children;
    node
}

fn gradientize(text: Text, start: (u8, u8, u8), end: (u8, u8, u8)) -> Text {
    let total = count_gradient_chars(&text);
    let mut cursor = 0usize;
    recolor_gradient(text, start, end, &mut cursor, total)
}

/// Parses legacy `&` formatting (`&0`..`&f`, `&k`..`&o`, `&r`), hex `&#RRGGBB` and
/// `<g:#RRGGBB:#RRGGBB>…</g>` gradients into a rich component tree (used by GUI titles,
/// item names and lore).
pub fn rich(input: &str) -> Text {
    let mut out = Text::literal("");
    let mut style = TextStyle::default();
    let chars: Vec<char> = input.chars().collect();
    let mut buf = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some((gradient_start, gradient_end, tag_len)) = parse_gradient_open(&chars, i) {
                let inner_start = i + tag_len;
                if let Some(close) = find_gradient_close(&chars, inner_start) {
                    append_legacy(&buf, &mut style, &mut out);
                    buf.clear();
                    let inner: String = chars[inner_start..close].iter().collect();
                    let rendered = rich(&inner);
                    out.children
                        .push(gradientize(rendered, gradient_start, gradient_end));
                    i = close + 4;
                    continue;
                }
            }
        }
        if chars[i] == '&' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '#' && i + 8 <= chars.len() {
                let hex: String = chars[i + 2..i + 8].iter().collect();
                if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    append_legacy(&buf, &mut style, &mut out);
                    buf.clear();
                    style.color = Some(format!("#{}", hex.to_ascii_lowercase()));
                    reset_decorations(&mut style);
                    i += 8;
                    continue;
                }
            }
            if is_legacy_code(next) {
                append_legacy(&buf, &mut style, &mut out);
                buf.clear();
                apply_legacy_code(next, &mut style);
                i += 2;
                continue;
            }
        }
        buf.push(chars[i]);
        i += 1;
    }
    append_legacy(&buf, &mut style, &mut out);
    out
}
