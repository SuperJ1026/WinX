//! 音乐曲目标题/歌手文本归一化与匹配共享工具。
//!
//! QQ 音乐、网易云音乐与酷狗封面适配都要做「归一化文本 → 标题精确/包含匹配 → 歌手匹配」
//! 以及去除括号限定词；统一放在这里，避免各适配器各自维护略有差异的副本。

/// 归一化文本：仅保留字母数字与 CJK 字符并转小写（过滤空格、标点、书名号等）。
pub(crate) fn normalize_text(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(ch))
        .flat_map(char::to_lowercase)
        .collect()
}

/// 判断 SMTC 歌手与候选曲目歌手是否匹配（任一方为空时按约定处理）。
pub(crate) fn artist_matches(smtc_artist: &str, track_artist: &str) -> bool {
    let smtc = normalize_text(smtc_artist);
    if smtc.is_empty() {
        return true;
    }
    let list = normalize_text(track_artist);
    if list.is_empty() {
        return false;
    }
    list.contains(&smtc) || smtc.contains(&list)
}

/// 去掉标题中的括号限定词（如「(Live)」「（Remix）」「[DJ版]」），用于搜索兜底。
pub(crate) fn strip_title_qualifiers(title: &str) -> String {
    let mut output = String::with_capacity(title.len());
    let mut depth = 0i32;
    for ch in title.chars() {
        match ch {
            '(' | '（' | '[' | '【' | '{' | '｛' => depth += 1,
            ')' | '）' | ']' | '】' | '}' | '｝' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ if depth == 0 => output.push(ch),
            _ => {}
        }
    }
    let trimmed = output.trim();
    if trimmed.is_empty() {
        title.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_compares_artist_text() {
        assert_eq!(normalize_text("《Ready For Love》"), "readyforlove");
        assert_eq!(normalize_text("Tata Young"), "tatayoung");
        assert!(artist_matches("", "Anyone"));
        assert!(!artist_matches("Tata Young", ""));
        assert!(artist_matches("Tata Young", "Tata Young / Other"));
        assert!(artist_matches("Tata", "Tata Young"));
        assert!(!artist_matches("Tata Young", "Other Singer"));
    }

    #[test]
    fn strips_parenthetical_title_qualifiers() {
        assert_eq!(
            strip_title_qualifiers("Lucky + Go Girl (氛围节奏版)"),
            "Lucky + Go Girl"
        );
        assert_eq!(strip_title_qualifiers("Song（Live）[DJ版]"), "Song");
        assert_eq!(strip_title_qualifiers("（只有限定词）"), "（只有限定词）");
    }
}
