//! Sends a clip into a Discord channel through a webhook that the user made there. Only when the user says so.

use crate::http::{Request, ask};
use replay_core::tr;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// The host and the path of a webhook, or None when the address leads somewhere else.
pub fn webhook(url: &str) -> Option<(&str, &str)> {
    let rest = url.trim().strip_prefix("https://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    let known = ["discord.com", "discordapp.com", "ptb.discord.com", "canary.discord.com"].contains(&host);
    let whole = path.strip_prefix("/api/webhooks/")?;
    let (id, token) = whole.split_once('/')?;
    let safe = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    (known && safe(id) && safe(token)).then_some((host, path))
}

/// `progress` gets the part that is sent, and stops the upload with false.
pub fn send(url: &str, file: &Path, text: &str, mut progress: impl FnMut(f64) -> bool) -> io::Result<()> {
    let (host, path) = webhook(url).ok_or_else(|| io::Error::other(tr("Это не адрес вебхука Discord", "This is not the address of a Discord webhook")))?;
    let video = File::open(file)?;
    let size = video.metadata()?.len();
    let name: String = file.file_name().unwrap_or_default().to_string_lossy().replace(['"', '\r', '\n'], "");
    let kind = match file.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        _ => "video/mp4",
    };
    let edge = format!("----RePlay{}", crate::new_token());
    let about = serde_json::json!({ "content": text, "allowed_mentions": { "parse": [] } });
    let head = format!(
        "--{edge}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n{about}\r\n--{edge}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\nContent-Type: {kind}\r\n\r\n"
    );
    let tail = format!("\r\n--{edge}--\r\n");
    let total = head.len() as u64 + size + tail.len() as u64;
    let mut body = head.as_bytes().chain(video.take(size)).chain(tail.as_bytes());
    let headers = format!("Content-Type: multipart/form-data; boundary={edge}\r\n");
    let r = Request { method: "POST", host, port: 443, path, headers: &headers, own_certificate: false, seconds: 60 };
    let (status, answer) = ask(&r, &mut body, total, |sent| progress(sent as f64 / total as f64))?;
    match status {
        200..=299 => Ok(()),
        413 => Err(io::Error::other(tr("Файл слишком большой для этого сервера", "The file is too large for this server"))),
        401 | 403 | 404 => Err(io::Error::other(tr("Вебхук удалён или адрес неверный", "The webhook was deleted, or the address is wrong"))),
        429 => Err(io::Error::other(tr("Discord просит подождать", "Discord asks to wait a moment"))),
        s => {
            let why = serde_json::from_slice::<serde_json::Value>(&answer).ok().and_then(|v| v["message"].as_str().map(String::from)).unwrap_or_default();
            Err(io::Error::other(format!("Discord: {s} {why}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_discord_gets_clips() {
        assert_eq!(webhook("https://discord.com/api/webhooks/123/aB-c_9"), Some(("discord.com", "/api/webhooks/123/aB-c_9")));
        for bad in [
            "http://discord.com/api/webhooks/1/a",
            "https://discord.com.evil.example/api/webhooks/1/a",
            "https://evil.example/api/webhooks/1/a",
            "https://discord.com/api/webhooks/1",
            "https://discord.com/api/webhooks/1/a?x=1",
            "",
        ] {
            assert_eq!(webhook(bad), None, "{bad}");
        }
    }
}
