//! Connections to games and other programs. All of them are off until the user turns them on, and what is off does not
//! run: no thread, no open port, no file in a game.

pub mod discord;
mod games;
pub mod http;
mod steam;

use http::{Call, Request, Server};
use replay_core::config::{Config, Integrations};
use replay_core::ipc::{Answer, Command};
use replay_core::moment::Moment;
use replay_core::{log, tr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use steam::{Put, Title};

/// What an integration can ask the recorder for.
pub trait Recorder: Send + Sync {
    fn moment(&self, m: Moment);
    fn ask(&self, c: Command) -> Answer;
    /// Shown in the window next to the switches: what it is, and how it is doing.
    fn states(&self, s: Vec<(String, String)>);
}

struct Shared {
    settings: Mutex<Integrations>,
    recorder: Box<dyn Recorder>,
    games: Mutex<Games>,
    begin: Instant,
    /// Notes about the files in the games, and when the games wrote last.
    notes: Mutex<[String; 3]>,
    heard: Mutex<[Option<Instant>; 3]>,
}

#[derive(Default)]
struct Games {
    cs2: games::Cs2,
    dota2: games::Dota2,
    league: games::League,
}

pub struct Hub {
    shared: Arc<Shared>,
    server: Option<Server>,
    league: Option<Arc<AtomicBool>>,
    was_on: [bool; 2],
}

/// 32 letters that nobody can guess.
pub fn new_token() -> String {
    use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
    let mut raw = [0u8; 16];
    let done = unsafe { BCryptGenRandom(None, &mut raw, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    assert!(done.is_ok(), "Windows gave no random numbers");
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

/// Takes our files out of the games, when RePlay is removed.
pub fn leave_games() {
    steam::remove(Title::Cs2);
    steam::remove(Title::Dota2);
}

impl Hub {
    pub fn new(recorder: Box<dyn Recorder>) -> Self {
        let shared = Shared {
            settings: Default::default(),
            recorder,
            games: Default::default(),
            begin: Instant::now(),
            notes: Default::default(),
            heard: Default::default(),
        };
        Hub { shared: Arc::new(shared), server: None, league: None, was_on: [false; 2] }
    }

    /// Starts what is on and ends what is off.
    pub fn apply(&mut self, c: &Config) {
        let i = c.integrations.clone();
        *self.shared.settings.lock().unwrap() = i.clone();
        let wants_server = (i.cs2.on || i.dota2.on || i.api.on) && !i.api.token.is_empty();
        if !wants_server || self.server.as_ref().is_some_and(|s| s.port != i.api.port) {
            self.server = None;
        }
        let mut trouble = None;
        if wants_server && self.server.is_none() {
            let shared = self.shared.clone();
            match Server::start(i.api.port, Arc::new(move |c| shared.answer(c))) {
                Ok(s) => self.server = Some(s),
                Err(e) => {
                    log!("Port {}: {e}", i.api.port);
                    trouble = Some(format!("{} {}", tr("Порт занят другой программой:", "Another program uses the port"), i.api.port));
                }
            }
        }
        for (n, (title, on)) in [(Title::Cs2, i.cs2.on), (Title::Dota2, i.dota2.on)].into_iter().enumerate() {
            let note = match on {
                true => match steam::install(title, i.api.port, &i.api.token) {
                    _ if trouble.is_some() => trouble.clone().unwrap(),
                    Ok(Put::NotFound) => tr("Игра не найдена в Steam", "The game was not found in Steam").into(),
                    Ok(Put::Written) => tr("Готово. Если игра открыта, перезапустите её", "Ready. Restart the game if it is running").into(),
                    Ok(Put::Already) => tr("Готово, жду игру", "Ready, waiting for the game").into(),
                    Err(e) => e.to_string(),
                },
                false => {
                    if self.was_on[n] {
                        steam::remove(title);
                    }
                    String::new()
                }
            };
            self.was_on[n] = on;
            self.shared.notes.lock().unwrap()[n] = note;
        }
        match (i.lol.on, &self.league) {
            (true, None) => {
                let stop = Arc::new(AtomicBool::new(false));
                let (shared, s) = (self.shared.clone(), stop.clone());
                let _ = std::thread::Builder::new().name("league".into()).stack_size(1 << 18).spawn(move || shared.watch_league(&s));
                self.league = Some(stop);
                self.shared.notes.lock().unwrap()[2] = tr("Готово, жду игру", "Ready, waiting for the game").into();
            }
            (false, Some(stop)) => {
                stop.store(true, Ordering::Relaxed);
                self.league = None;
                self.shared.notes.lock().unwrap()[2].clear();
            }
            _ => {}
        }
        self.shared.report();
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        if let Some(stop) = &self.league {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

const KEYS: [&str; 3] = ["cs2", "dota2", "lol"];

impl Shared {
    fn report(&self) {
        let (notes, heard) = (self.notes.lock().unwrap(), self.heard.lock().unwrap());
        let list = (0..3)
            .filter(|n| !notes[*n].is_empty())
            .map(|n| {
                let fresh = heard[n].is_some_and(|t| t.elapsed() < Duration::from_secs(70));
                (KEYS[n].to_string(), if fresh { tr("Игра на связи", "The game is connected").to_string() } else { notes[n].clone() })
            })
            .collect();
        self.recorder.states(list);
    }

    fn hear(&self, n: usize) {
        let old = self.heard.lock().unwrap()[n].replace(Instant::now());
        if old.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            log!("{} is connected.", KEYS[n]);
            self.report();
        }
    }

    fn now(&self) -> f64 {
        self.begin.elapsed().as_secs_f64()
    }

    fn answer(&self, c: Call) -> (u16, String) {
        let i = self.settings.lock().unwrap().clone();
        let token = &i.api.token;
        if let Some(game) = c.path.strip_prefix("/gsi/") {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&c.body) else { return (400, "{}".into()) };
            if token.is_empty() || v["auth"]["token"].as_str() != Some(token) {
                return (401, "{}".into());
            }
            let t = self.now();
            let moments = {
                let mut g = self.games.lock().unwrap();
                match game {
                    "cs2" if i.cs2.on => g.cs2.read(&v, t, &i.cs2),
                    "dota2" if i.dota2.on => g.dota2.read(&v, t, &i.dota2),
                    _ => return (404, "{}".into()),
                }
            };
            self.hear(if game == "cs2" { 0 } else { 1 });
            for m in moments {
                self.recorder.moment(m);
            }
            return (200, "{}".into());
        }
        if !i.api.on {
            return (404, "{}".into());
        }
        // A web page may not press our buttons, whatever address it pretends to have.
        let host = c.host.rsplit_once(':').map_or(c.host.as_str(), |h| h.0);
        if !c.origin.is_empty() || !matches!(host, "127.0.0.1" | "localhost" | "") {
            return (403, r#"{"error":"only programs on this PC"}"#.into());
        }
        let given = if c.token.is_empty() { c.get("token").unwrap_or("") } else { &c.token };
        if token.is_empty() || given != token {
            return (401, r#"{"error":"wrong token"}"#.into());
        }
        let text = |k: &str| c.get(k).map(String::from).filter(|t| !t.is_empty());
        let command = match c.path.trim_end_matches('/') {
            "/v1/status" => Command::Status,
            "/v1/save" => Command::Save { seconds: c.get("seconds").and_then(|s| s.parse().ok()), title: text("title") },
            "/v1/record" => Command::Record,
            "/v1/pause" => Command::Pause,
            "/v1/replay" => Command::Replay,
            "/v1/marker" => Command::Marker { text: text("text") },
            "/v1/shot" => Command::Shot { region: false },
            "/v1/mic" => Command::Mic,
            _ => return (404, r#"{"error":"unknown command"}"#.into()),
        };
        let answer = self.recorder.ask(command);
        let status = if matches!(answer, Answer::Failed { .. }) { 409 } else { 200 };
        (status, serde_json::to_string(&answer).unwrap_or_default())
    }

    /// League answers questions instead of telling. Asked rarely while it is not running.
    fn watch_league(&self, stop: &AtomicBool) {
        let mut name = String::new();
        while !stop.load(Ordering::Relaxed) {
            let found = league("/liveclientdata/eventdata");
            if let Some(events) = &found {
                if name.is_empty() {
                    name = league("/liveclientdata/activeplayername").and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                }
                self.hear(2);
                let h = self.settings.lock().unwrap().lol.clone();
                let moments = self.games.lock().unwrap().league.read(events, &name, self.now(), &h);
                for m in moments {
                    self.recorder.moment(m);
                }
            } else if !name.is_empty() {
                name.clear();
                self.games.lock().unwrap().league = Default::default();
                self.report();
            }
            for _ in 0..if found.is_some() { 3 } else { 20 } {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

fn league(path: &str) -> Option<serde_json::Value> {
    // A closed port answers at once. Only then the heavier client is worth loading.
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], 2999).into(), Duration::from_millis(300)).ok()?;
    let r = Request { method: "GET", host: "127.0.0.1", port: 2999, path, headers: "", own_certificate: true, seconds: 3 };
    let (status, body) = http::ask(&r, &mut std::io::empty(), 0, |_| true).ok()?;
    if status != 200 { None } else { serde_json::from_slice(&body).ok() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::mpsc::{Sender, channel};

    struct Fake(Sender<Moment>);

    impl Recorder for Fake {
        fn moment(&self, m: Moment) {
            let _ = self.0.send(m);
        }
        fn ask(&self, c: Command) -> Answer {
            if c == Command::Record { Answer::Failed { why: format!("{c:?}") } } else { Answer::Done }
        }
        fn states(&self, _: Vec<(String, String)>) {}
    }

    fn send(port: u16, head: &str, body: &str) -> String {
        let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        c.write_all(format!("{head}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
        let mut text = String::new();
        c.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn a_game_and_a_program_talk_to_the_recorder() {
        let (tell, moments) = channel();
        let mut hub = Hub::new(Box::new(Fake(tell)));
        let mut c = Config::default();
        hub.apply(&c);
        assert!(hub.server.is_none(), "nothing runs by itself");
        c.integrations.api.token = new_token();
        // Any free port.
        c.integrations.api.port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        c.integrations.api.on = true;
        hub.apply(&c);
        let (port, token) = (c.integrations.api.port, c.integrations.api.token.clone());

        assert!(send(port, "POST /v1/save?seconds=30 HTTP/1.1\r\nHost: 127.0.0.1", "").starts_with("HTTP/1.1 401"));
        let good = format!("POST /v1/save?seconds=30&token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}");
        assert!(send(port, &good, "").contains(r#"{"is":"done"}"#));
        assert!(send(port, &format!("{good}\r\nOrigin: https://evil.example"), "").starts_with("HTTP/1.1 403"));
        assert!(send(port, &format!("GET /v1/status HTTP/1.1\r\nHost: evil.example\r\nAuthorization: Bearer {token}"), "").starts_with("HTTP/1.1 403"));
        assert!(send(port, &format!("POST /v1/record HTTP/1.1\r\nAuthorization: Bearer {token}"), "").starts_with("HTTP/1.1 409"));

        // The game is off: its news are refused. Turned on without Steam, they are taken.
        let news = |kills: i32, token: &str| format!(r#"{{"provider":{{"steamid":"1"}},"auth":{{"token":"{token}"}},"map":{{"name":"de_nuke","mode":"competitive","phase":"live","round":1}},"player":{{"steamid":"1","match_stats":{{"kills":{kills}}}}}}}"#);
        assert!(send(port, "POST /gsi/cs2 HTTP/1.1", &news(0, &token)).starts_with("HTTP/1.1 404"));
        hub.shared.settings.lock().unwrap().cs2.on = true;
        assert!(send(port, "POST /gsi/cs2 HTTP/1.1", &news(0, "wrong")).starts_with("HTTP/1.1 401"));
        for kills in 0..=3 {
            assert!(send(port, "POST /gsi/cs2 HTTP/1.1", &news(kills, &token)).starts_with("HTTP/1.1 200"));
        }
        let all: Vec<Moment> = moments.try_iter().collect();
        assert_eq!(all.iter().map(|m| m.save).collect::<Vec<_>>(), [false, false, true]);

        c.integrations.api.on = false;
        hub.apply(&c);
        std::thread::sleep(Duration::from_millis(100));
        assert!(TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_err(), "the port is closed");
    }
}
