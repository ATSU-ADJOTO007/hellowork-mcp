//! Exports CSV (Excel, séparateur ;) et Markdown horodatés (port de exports.py).

use std::path::{Path, PathBuf};

use serde_json::Value;

pub const OFFER_COLUMNS: &[&str] = &["offer_id", "title", "company", "status_label", "score", "first_seen", "updated", "url"];
pub const EVENT_COLUMNS: &[&str] = &["date", "label", "offer_id", "title", "company", "score", "details", "url"];
pub const REDIRECT_COLUMNS: &[&str] = &["date", "title", "company", "category_label", "opened_in_browser", "check_status", "hellowork_url", "external_url", "final_url"];
pub const APPLICATION_COLUMNS: &[&str] = &["created", "updated", "offer_id", "title", "company", "state", "details"];

/// Valeur de cellule. Les valeurs commençant par = + - @ tab ou retour chariot sont préfixées
/// d'une apostrophe pour qu'Excel ne les interprète pas comme des formules.
fn cell(v: Option<&Value>) -> String {
    let text = match v {
        None | Some(Value::Null) => return String::new(),
        Some(Value::Bool(b)) => (if *b { "oui" } else { "non" }).to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join(", "),
        Some(other) => other.to_string(),
    };
    let text = text.replace("\r\n", " ").replace('\n', " ");
    if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{text}") } else { text }
}

fn csv_field(text: &str) -> String {
    if text.contains([';', '"', '\n', '\r']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.to_string() }
}

pub fn to_csv(rows: &[Value], columns: &[&str]) -> String {
    let mut out = String::from("\u{feff}");
    out.push_str(&columns.iter().map(|c| csv_field(c)).collect::<Vec<_>>().join(";"));
    out.push_str("\r\n");
    for row in rows {
        out.push_str(&columns.iter().map(|c| csv_field(&cell(row.get(*c)))).collect::<Vec<_>>().join(";"));
        out.push_str("\r\n");
    }
    out
}

pub fn to_markdown(rows: &[Value], columns: &[&str], title: &str) -> String {
    let md = |v: Option<&Value>| {
        let mut t = cell(v);
        if t.len() > 1 && t.starts_with('\'') && t[1..].starts_with(['=', '+', '-', '@']) {
            t.remove(0);
        }
        t.replace('|', "\\|")
    };
    let mut lines = vec![
        format!("# {title}"),
        String::new(),
        format!("Export généré le {} ({} ligne(s)).", chrono::Local::now().format("%d/%m/%Y à %H:%M"), rows.len()),
        String::new(),
        format!("| {} |", columns.join(" | ")),
        format!("| {} |", columns.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")),
    ];
    for row in rows {
        lines.push(format!("| {} |", columns.iter().map(|c| md(row.get(*c))).collect::<Vec<_>>().join(" | ")));
    }
    lines.join("\n") + "\n"
}

/// Écrit le contenu dans un fichier horodaté qui n'écrase jamais un export existant.
pub fn write_export(dir: &Path, name: &str, ext: &str, content: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let safe = safe.trim_matches('-');
    let safe = if safe.is_empty() { "export" } else { safe };
    let mut path = dir.join(format!("{safe}-{stamp}.{ext}"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{safe}-{stamp}-{n}.{ext}"));
        n += 1;
    }
    std::fs::write(&path, content)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn csv_and_md() {
        let rows = vec![json!({"title": "=HYPERLINK(1)", "company": "A;B", "opened_in_browser": true, "details": "l1\nl2", "score": 80})];
        let csv = to_csv(&rows, &["title", "company", "opened_in_browser", "details", "score", "absent"]);
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("'=HYPERLINK(1);\"A;B\";oui;l1 l2;80;\r\n"));
        let md = to_markdown(&rows, &["title", "company"], "Titre");
        assert!(md.contains("| =HYPERLINK(1) | A;B |"));
        let dir = std::env::temp_dir().join(format!("hw-exp-{}", crate::db::random_token()));
        let a = write_export(&dir, "hellowork offers", "csv", &csv).unwrap();
        let b = write_export(&dir, "hellowork offers", "csv", &csv).unwrap();
        assert_ne!(a, b);
        assert!(a.file_name().unwrap().to_string_lossy().starts_with("hellowork-offers-"));
        std::fs::remove_dir_all(dir).ok();
    }
}
