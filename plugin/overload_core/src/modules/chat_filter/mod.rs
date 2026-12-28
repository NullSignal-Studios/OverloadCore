//! Configurable chat word filter: normalization (lowercase, repeated-character collapse,
//! common leet/symbol substitutions), `mask` / `block` / `log_only` modes, bypass permission and
//! audit/log records. Runs before the chat broadcast and before optional translation.

use std::sync::{LazyLock, Mutex, MutexGuard};

use mod_api::{ServerHost, Text};

use crate::{
    api::{OverloadAPI, text::colored},
    core::{
        config::{ChatFilterConfig, OverloadConfig},
        module::OverloadModule,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterMode {
    Mask,
    Block,
    LogOnly,
}

impl FilterMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Mask => "mask",
            Self::Block => "block",
            Self::LogOnly => "log_only",
        }
    }
}

struct FilterState {
    config: ChatFilterConfig,
    mode: FilterMode,
    normalized_words: Vec<String>,
    mask_char: char,
}

impl Default for FilterState {
    fn default() -> Self {
        Self {
            config: ChatFilterConfig::default(),
            mode: FilterMode::Mask,
            normalized_words: Vec::new(),
            mask_char: '*',
        }
    }
}

static STATE: LazyLock<Mutex<FilterState>> = LazyLock::new(|| Mutex::new(FilterState::default()));

fn state() -> MutexGuard<'static, FilterState> {
    STATE.lock().unwrap_or_else(|error| error.into_inner())
}

pub fn is_enabled() -> bool {
    state().config.enabled
}

/// Normalizes text for matching: lowercase, `ё` -> `е`, common leet/symbol substitutions,
/// removal of non-alphanumeric symbols and collapsing of repeated characters
/// (`прииивет` -> `привет`, `f.u.c.k` -> `fuck`, `sh1t` -> `shit`).
pub(crate) fn normalize_text(input: &str) -> String {
    let lowered: Vec<char> = input.to_lowercase().chars().collect();
    let mut out = String::new();
    for (index, ch) in lowered.iter().copied().enumerate() {
        let mapped = match ch {
            'ё' => 'е',
            '0' => 'o',
            '1' => 'i',
            '3' => 'e',
            '4' => 'a',
            '5' => 's',
            '7' => 't',
            '@' => 'a',
            '$' => 's',
            // `!` is a leet `i` only inside a word (`sh!t`), not as trailing punctuation.
            '!' => {
                if lowered
                    .get(index + 1)
                    .is_some_and(|next| next.is_alphanumeric())
                {
                    'i'
                } else {
                    continue;
                }
            }
            other => other,
        };
        if !mapped.is_alphanumeric() {
            continue;
        }
        if out.chars().last() == Some(mapped) {
            continue;
        }
        out.push(mapped);
    }
    out
}

/// Result of filtering one chat message.
pub(crate) struct FilterOutcome {
    /// Message to continue with (masked text in `mask` mode, otherwise the original).
    pub text: String,
    /// True in `block` mode when the message must not be delivered.
    pub blocked: bool,
    /// Normalized blocked words that matched.
    pub matched: Vec<String>,
}

pub(crate) fn blocked_message() -> Text {
    colored("Сообщение заблокировано фильтром чата.", "red")
}

fn snippet(text: &str) -> String {
    let clean: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(160)
        .collect();
    clean
}

/// Filters a public chat message. The result either continues down the pipeline (original or
/// masked) or must be blocked (`block` mode).
pub(crate) fn process(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    player_uuid: u128,
    player_name: &str,
    raw: &str,
) -> FilterOutcome {
    let pass = || FilterOutcome {
        text: raw.to_owned(),
        blocked: false,
        matched: Vec::new(),
    };
    let (enabled, mode, bypass, words, mask_char) = {
        let state = state();
        (
            state.config.enabled,
            state.mode,
            state.config.bypass_permission.trim().to_owned(),
            state.normalized_words.clone(),
            state.mask_char,
        )
    };
    if !enabled || words.is_empty() {
        return pass();
    }
    if !bypass.is_empty() && api.has_permission(player_uuid, &bypass) {
        return pass();
    }
    let (masked, matched) = {
        let _guard = state();
        let chars: Vec<char> = raw.chars().collect();
        let mut masked: Option<Vec<char>> = None;
        let mut matched: Vec<String> = Vec::new();
        let mut index = 0;
        while index < chars.len() {
            if chars[index].is_whitespace() {
                index += 1;
                continue;
            }
            let start = index;
            while index < chars.len() && !chars[index].is_whitespace() {
                index += 1;
            }
            let chunk: String = chars[start..index].iter().collect();
            let normalized = normalize_text(&chunk);
            if normalized.is_empty() {
                continue;
            }
            let mut hit = false;
            for word in &words {
                // Prefix match catches inflections/endings (`хуйня`, `fucking`) without
                // flagging unrelated words that merely contain a short root (`дебаты`).
                if normalized.starts_with(word.as_str()) {
                    hit = true;
                    if !matched.iter().any(|existing| existing == word) {
                        matched.push(word.clone());
                    }
                }
            }
            if hit {
                let buffer = masked.get_or_insert_with(|| chars.clone());
                for slot in buffer.iter_mut().skip(start).take(index - start) {
                    *slot = mask_char;
                }
            }
        }
        (masked.map(|chars| chars.into_iter().collect::<String>()), matched)
    };
    if matched.is_empty() {
        return pass();
    }
    let matched_list = matched.join(", ");
    api.audit(
        "chat_filter",
        Some(player_name),
        &format!(
            "mode={} matched=[{}] message=\"{}\"",
            mode.as_str(),
            matched_list,
            snippet(raw)
        ),
    );
    let log_line = format!(
        "chat_filter: {} ({}): режим={}, совпадения=[{}], сообщение=\"{}\"",
        mode.as_str(),
        player_name,
        mode.as_str(),
        matched_list,
        snippet(raw)
    );
    match mode {
        FilterMode::Mask => {
            api.logger().warn(host, log_line);
            FilterOutcome {
                text: masked.unwrap_or_else(|| raw.to_owned()),
                blocked: false,
                matched,
            }
        }
        FilterMode::Block => {
            api.logger().warn(host, log_line);
            FilterOutcome {
                text: raw.to_owned(),
                blocked: true,
                matched,
            }
        }
        FilterMode::LogOnly => {
            api.logger().info(host, log_line);
            FilterOutcome {
                text: raw.to_owned(),
                blocked: false,
                matched,
            }
        }
    }
}

pub struct ChatFilterModule;

pub static CHAT_FILTER: ChatFilterModule = ChatFilterModule;

impl OverloadModule for ChatFilterModule {
    fn name(&self) -> &'static str {
        "chat_filter"
    }

    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let cfg = &config.chat_filter;
        let mode = match cfg.mode.trim().to_ascii_lowercase().as_str() {
            "mask" => FilterMode::Mask,
            "block" => FilterMode::Block,
            "log_only" => FilterMode::LogOnly,
            other => {
                let mut state = state();
                state.config.enabled = false;
                state.normalized_words.clear();
                return Err(format!(
                    "chat_filter.mode: неизвестный режим `{other}` (нужен mask, block или log_only)"
                ));
            }
        };
        let mask_char = cfg
            .mask_char
            .chars()
            .next()
            .filter(|ch| !ch.is_whitespace() && !ch.is_control())
            .unwrap_or('*');
        let mut words: Vec<String> = cfg
            .blocked_words
            .iter()
            .map(|word| normalize_text(word))
            .filter(|word| !word.is_empty())
            .collect();
        words.sort();
        words.dedup();
        let mut state = state();
        state.mode = mode;
        state.mask_char = mask_char;
        state.normalized_words = words;
        state.config = cfg.clone();
        state.config.mode = mode.as_str().to_owned();
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.config.enabled = false;
        state.normalized_words.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_collapses_repeats_and_symbols() {
        assert_eq!(normalize_text("Прииивет"), "привет");
        assert_eq!(normalize_text("F.U.C.K"), "fuck");
        assert_eq!(normalize_text("sh1t"), "shit");
        assert_eq!(normalize_text("ХУУУЙ!"), "хуй");
        assert_eq!(normalize_text("ёжик"), "ежик");
    }

    #[test]
    fn mask_spans_matching_tokens() {
        // Local copy of the masking rule through normalize_text.
        let raw = "привет хуууй мир";
        let words = vec![normalize_text("хуй")];
        assert!(normalize_text("хуууй").starts_with(words[0].as_str()));
        assert!(!normalize_text("привет").starts_with(words[0].as_str()));
        assert!(!normalize_text("мир").starts_with(words[0].as_str()));
        assert!(!normalize_text("дебаты").starts_with("ебат"));
        assert_eq!(raw.split_whitespace().count(), 3);
    }
}
