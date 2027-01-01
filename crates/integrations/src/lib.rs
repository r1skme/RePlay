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
    game_keys: Mutex<[String; 2]>,
    recorder: Box<dyn Recorder>,
    games: Mutex<Games>,
    begin: Instant,
    /// Notes about the files in the games, and when the games wrote last.
    notes: Mutex<[String; 4]>,
    heard: Mutex<[Option<Instant>; 3]>,
    last_event: Mutex<[String; 3]>,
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
    port: u16,
    language: Option<replay_core::config::Lang>,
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
            game_keys: Default::default(),
            recorder,
            games: Default::default(),
            begin: Instant::now(),
            notes: Default::default(),
            heard: Default::default(),
            last_event: Default::default(),
        };
        Hub { shared: Arc::new(shared), server: None, league: None, was_on: [false; 2], port: 0, language: None }
    }

    /// Starts what is on and ends what is off.
    pub fn apply(&mut self, c: &Config) {
        let i = c.integrations.clone();
        let previous = std::mem::replace(&mut *self.shared.settings.lock().unwrap(), i.clone());
        let wants_server = i.cs2.on || i.dota2.on || (i.api.on && !i.api.token.is_empty());
        let refresh = self.port != i.api.port || previous.api.token != i.api.token || self.language != Some(c.lang) || self.server.is_none();
        self.port = i.api.port;
        self.language = Some(c.lang);
        if self.was_on[0] != i.cs2.on || self.was_on[1] != i.dota2.on || previous.lol.on != i.lol.on {
            let mut games = self.shared.games.lock().unwrap();
            let mut heard = self.shared.heard.lock().unwrap();
            if self.was_on[0] != i.cs2.on {
                games.cs2 = Default::default();
                heard[0] = None;
            }
            if self.was_on[1] != i.dota2.on {
                games.dota2 = Default::default();
                heard[1] = None;
            }
            if previous.lol.on != i.lol.on {
                games.league = Default::default();
                heard[2] = None;
            }
        }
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
        self.shared.notes.lock().unwrap()[3] = if !i.api.on {
            String::new()
        } else if i.api.token.is_empty() {
            tr("Задайте ключ управления", "Set a control key").into()
        } else {
            trouble.clone().unwrap_or_else(|| format!("{} · 127.0.0.1:{}", tr("Доступно", "Listening"), i.api.port))
        };
        for (n, (title, on)) in [(Title::Cs2, i.cs2.on), (Title::Dota2, i.dota2.on)].into_iter().enumerate() {
            if on == self.was_on[n] && (!on || !refresh) {
                continue;
            }
            let mut key = String::new();
            let note = if !on {
                if self.was_on[n] {
                    steam::remove(title);
                }
                String::new()
            } else if let Some(why) = &trouble {
                // Do not point a game at a port owned by another application.
                why.clone()
            } else {
                match steam::install(title, i.api.port, &i.api.token) {
                    Ok((state, token)) => {
                        key = token;
                        match state {
                            Put::NotFound => tr("Игра не найдена в Steam", "The game was not found in Steam").into(),
                            Put::Written => tr("Файл GSI готов. Перезапустите игру.", "GSI file ready. Restart the game.").into(),
                            Put::Already => tr("Файл GSI готов. Ждём игру.", "GSI file ready. Waiting for the game.").into(),
                        }
                    }
                    Err(e) => e.to_string(),
                }
            };
            let changed = std::mem::replace(&mut self.shared.game_keys.lock().unwrap()[n], key.clone()) != key;
            if changed || previous.api.port != i.api.port {
                self.shared.heard.lock().unwrap()[n] = None;
            }
            self.was_on[n] = on;
            self.shared.notes.lock().unwrap()[n] = note;
        }
        match (i.lol.on, &self.league) {
            (true, None) => {
                let stop = Arc::new(AtomicBool::new(false));
                let (shared, s) = (self.shared.clone(), stop.clone());
                match std::thread::Builder::new().name("league".into()).stack_size(1 << 18).spawn(move || shared.watch_league(&s)) {
                    Ok(_) => {
                        self.league = Some(stop);
                        self.shared.notes.lock().unwrap()[2] = tr("Ждём начало матча", "Waiting for a match").into();
                    }
                    Err(e) => self.shared.notes.lock().unwrap()[2] = e.to_string(),
                }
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
    pub fn watching(&self) -> bool {
        self.was_on.iter().any(|&on| on) || self.league.is_some()
    }
    /// The existing integration worker does this only while a game is enabled.
    pub fn expire(&self) {
        let mut changed = false;
        {
            let mut heard = self.shared.heard.lock().unwrap();
            for t in heard.iter_mut() {
                if t.is_some_and(|t| t.elapsed() >= Duration::from_secs(70)) {
                    *t = None;
                    changed = true;
                }
            }
        }
        if changed {
            self.shared.report();
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        if let Some(stop) = &self.league {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

const KEYS: [&str; 4] = ["cs2", "dota2", "lol", "api"];

impl Shared {
    fn report(&self) {
        let (notes, heard) = (self.notes.lock().unwrap(), self.heard.lock().unwrap());
        let list = (0..KEYS.len())
            .filter(|n| !notes[*n].is_empty())
            .map(|n| {
                let fresh = heard.get(n).is_some_and(|v| v.is_some_and(|t| t.elapsed() < Duration::from_secs(70)));
                let label = if fresh {
                    let last = &self.last_event.lock().unwrap()[n];
                    let state = tr("Игра на связи", "Connected");
                    if last.is_empty() { state.to_owned() } else { format!("{state} · {} · {last}", tr("Последнее событие", "Last event")) }
                } else {
                    notes[n].clone()
                };
                (KEYS[n].to_string(), label)
            })
            .collect();
        self.recorder.states(list);
    }

    fn hear(&self, n: usize, last: Option<&Moment>) {
        let old = self.heard.lock().unwrap()[n].replace(Instant::now());
        let connected = old.is_none_or(|t| t.elapsed() > Duration::from_secs(60));
        if connected {
            log!("{} is connected.", KEYS[n]);
        }
        if connected || last.is_some() {
            self.last_event.lock().unwrap()[n] = last.map(|m| m.text.clone()).unwrap_or_default();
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
            let n = match game {
                "cs2" if i.cs2.on => 0,
                "dota2" if i.dota2.on => 1,
                _ => return (404, "{}".into()),
            };
            if c.method != "POST" || !c.origin.is_empty() {
                return (403, "{}".into());
            }
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&c.body) else { return (400, "{}".into()) };
            {
                let keys = self.game_keys.lock().unwrap();
                if keys[n].is_empty() || v["auth"]["token"].as_str() != Some(&keys[n]) {
                    return (401, "{}".into());
                }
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
            self.hear(n, moments.last());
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
        let mut answer = self.recorder.ask(command);
        if let Answer::Status(status) = &mut answer {
            // Device paths are for the local UI. Connected apps only
            // need the number that appears in the recording filenames.
            for (n, display) in status.displays.iter_mut().enumerate() {
                display.id = (n + 1).to_string();
            }
        }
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
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let h = self.settings.lock().unwrap().lol.clone();
                if !h.on {
                    return;
                }
                let moments = self.games.lock().unwrap().league.read(events, &name, self.now(), &h);
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                self.hear(2, moments.last());
                for m in moments {
                    self.recorder.moment(m);
                }
            } else if !name.is_empty() && !stop.load(Ordering::Relaxed) {
                self.heard.lock().unwrap()[2] = None;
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
        let news = |kills: i32, token: &str| {
            format!(
                r#"{{"provider":{{"steamid":"1"}},"auth":{{"token":"{token}"}},"map":{{"name":"de_nuke","mode":"competitive","phase":"live","round":1}},"player":{{"steamid":"1","match_stats":{{"kills":{kills}}}}}}}"#
            )
        };
        assert!(send(port, "POST /gsi/cs2 HTTP/1.1", &news(0, &token)).starts_with("HTTP/1.1 404"));
        hub.shared.settings.lock().unwrap().cs2.on = true;
        let game_key = new_token();
        hub.shared.game_keys.lock().unwrap()[0] = game_key.clone();
        assert!(send(port, "POST /gsi/cs2 HTTP/1.1", &news(0, &token)).starts_with("HTTP/1.1 401"));
        assert!(send(port, &format!("POST /v1/record HTTP/1.1\r\nAuthorization: Bearer {game_key}"), "").starts_with("HTTP/1.1 401"));
        assert!(send(port, "POST /gsi/cs2 HTTP/1.1", &news(0, "wrong")).starts_with("HTTP/1.1 401"));
        for kills in 0..=3 {
            assert!(send(port, "POST /gsi/cs2 HTTP/1.1", &news(kills, &game_key)).starts_with("HTTP/1.1 200"));
        }
        let all: Vec<Moment> = moments.try_iter().collect();
        assert_eq!(all.iter().map(|m| m.save).collect::<Vec<_>>(), [false, false, true]);

        c.integrations.api.on = false;
        hub.apply(&c);
        std::thread::sleep(Duration::from_millis(100));
        assert!(TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_err(), "the port is closed");
    }

    #[test]
    fn occupied_port_has_no_game_key_and_stale_connections_expire() {
        let (tell, _) = channel();
        let mut hub = Hub::new(Box::new(Fake(tell)));
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut config = Config::default();
        config.integrations.api.port = taken.local_addr().unwrap().port();
        config.integrations.cs2.on = true;
        hub.apply(&config);
        assert!(hub.watching());
        assert!(hub.server.is_none());
        assert!(hub.shared.game_keys.lock().unwrap()[0].is_empty());
        assert!(hub.shared.notes.lock().unwrap()[0].contains(&config.integrations.api.port.to_string()));
        drop(taken);
        hub.apply(&config);
        assert!(hub.server.is_some());
        hub.shared.heard.lock().unwrap()[0] = Some(Instant::now() - Duration::from_secs(71));
        hub.expire();
        assert!(hub.shared.heard.lock().unwrap()[0].is_none());
        config.integrations.cs2.on = false;
        hub.apply(&config);
        assert!(!hub.watching() && hub.server.is_none());
    }
}
