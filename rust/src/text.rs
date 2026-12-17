//! Correspondance de mots-clés insensible à la casse et aux accents (port de filters.py).

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub fn normalize(text: &str) -> String {
    let stripped: String = text.nfkd().filter(|c| !is_combining_mark(*c)).collect();
    stripped.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Mot ou expression entière : « java » ne trouve pas « javascript ».
pub fn contains_keyword(text: &str, keyword: &str) -> bool {
    let kw = normalize(keyword);
    if kw.is_empty() {
        return false;
    }
    let hay = normalize(text);
    hay.match_indices(&kw).any(|(i, m)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + m.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

/// Retourne (trouvés, absents).
pub fn match_keywords(text: &str, keywords: &[String]) -> (Vec<String>, Vec<String>) {
    keywords.iter().cloned().partition(|k| contains_keyword(text, k))
}

static BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<(br|/p|/li|/h\d)\s*/?>").unwrap());
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());

pub fn strip_html(html: &str) -> String {
    let text = BREAKS.replace_all(html, "\n");
    let text = TAGS.replace_all(&text, " ");
    let text = text
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&quot;", "\"");
    text.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords() {
        assert_eq!(normalize("  Développeur   ÉLECTRONIQUE "), "developpeur electronique");
        assert!(contains_keyword("Expert Java confirmé", "java"));
        assert!(!contains_keyword("Expert JavaScript", "java"));
        assert!(contains_keyword("Poste en télétravail", "teletravail"));
        assert!(contains_keyword("C++ / Rust", "rust"));
        assert!(!contains_keyword("abc", ""));
        let (f, m) = match_keywords("python et sql", &["Python".into(), "Docker".into()]);
        assert_eq!((f, m), (vec!["Python".to_string()], vec!["Docker".to_string()]));
    }

    #[test]
    fn html() {
        assert_eq!(strip_html("<p>Bonjour&nbsp;<b>toi</b></p><ul><li>A</li><li>B &amp; C</li></ul>"), "Bonjour toi\nA\nB & C");
    }
}
