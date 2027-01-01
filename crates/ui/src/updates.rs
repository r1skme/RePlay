//! Asks once a day whether there is a newer version. Only the window does this, never the recorder while somebody plays,
//! and nothing about the user or the PC is sent.
//!
//! The address is set when the program is built: `REPLAY_UPDATES=example.com/replay.json`. Without one there is no check.
//! The file there says `{"version": "1.2.0", "page": "https://example.com/replay"}`.

use replay_core::{files, paths};
use replay_integrations::http::{Request, ask};
use serde_json::{Value, json};

#[derive(Clone, PartialEq, Debug)]
pub struct News {
    pub version: String,
    pub page: String,
}

const ADDRESS: Option<&str> = option_env!("REPLAY_UPDATES");
const DAY: i64 = 24 * 3600 * 1000;

pub fn is_possible() -> bool {
    ADDRESS.is_some()
}

/// A newer version, if there is one.
pub fn check() -> Option<News> {
    let (host, path) = ADDRESS?.split_once('/')?;
    let file = paths::cache().join("updates.json");
    let now = files::unix_ms() as i64;
    let old: Value = std::fs::read(&file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let fresh = (0..DAY).contains(&(now - old["checked"].as_i64().unwrap_or(0)));
    let answer = if fresh {
        old["answer"].clone()
    } else {
        let path = format!("/{path}");
        let r = Request { method: "GET", host, port: 443, path: &path, headers: "", own_certificate: false, seconds: 10 };
        let (200, body) = ask(&r, &mut std::io::empty(), 0, |_| true).ok()? else { return None };
        let answer: Value = serde_json::from_slice(&body).ok()?;
        let _ = std::fs::write(&file, json!({ "checked": now, "answer": answer }).to_string());
        answer
    };
    read(&answer, env!("CARGO_PKG_VERSION"))
}

fn read(v: &Value, mine: &str) -> Option<News> {
    let (version, page) = (v["version"].as_str()?, v["page"].as_str()?);
    // Whatever the file says, it can only ever open a web page.
    (page.starts_with("https://") && numbers(version)? > numbers(mine)?).then(|| News { version: version.into(), page: page.into() })
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    let mut numbers: Vec<u32> = version.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    while numbers.len() > 1 && numbers.last() == Some(&0) {
        numbers.pop();
    }
    Some(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_versions_are_news() {
        let news = |version: &str, page: &str| read(&json!({ "version": version, "page": page }), "1.9.0");
        assert_eq!(news("1.10.0", "https://a.b/c").unwrap().version, "1.10.0");
        assert_eq!(news("1.9.0", "https://a.b/c"), None);
        assert_eq!(numbers("1.0"), numbers("1.0.0"));
        assert!(numbers("1.0.1") > numbers("1.0"));
        assert_eq!(news("2.0.0", "file:///C:/bad.exe"), None);
        assert_eq!(news("two", "https://a.b/c"), None);
    }
}
