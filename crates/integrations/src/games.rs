//! Understands what games tell, and decides what is a moment worth keeping.

use replay_core::config::Highlights;
use replay_core::moment::Moment;
use replay_core::tr;
use serde_json::Value;
use std::collections::VecDeque;

/// Kills that belong together.
#[derive(Default)]
struct Chain {
    times: VecDeque<f64>,
}

impl Chain {
    /// Adds kills at `now`, and returns how many there are in a row. `gap` is the longest pause in seconds.
    fn add(&mut self, count: u32, now: f64, gap: f64) -> u32 {
        if self.times.back().is_some_and(|t| now - t > gap) {
            self.times.clear();
        }
        for _ in 0..count {
            self.times.push_back(now);
        }
        self.times.len() as u32
    }

    /// When the clip should begin, in seconds before now. A kill from the start of a long round is left out.
    fn began(&self, now: f64) -> f64 {
        self.times.iter().map(|t| now - t).filter(|a| *a <= 75.0).fold(0.0, f64::max)
    }
}

fn moment(h: &Highlights, text: String, began: f64, save: bool) -> Moment {
    Moment { text, began, before: h.before, after: h.after, save: save && h.save }
}

/// Counter-Strike 2, from the JSON of its Game State Integration.
#[derive(Default)]
pub struct Cs2 {
    map: String,
    round: i64,
    kills: Option<i64>,
    chain: Chain,
    over: bool,
}

impl Cs2 {
    pub fn read(&mut self, v: &Value, now: f64, h: &Highlights) -> Vec<Moment> {
        let mut out = Vec::new();
        let me = &v["provider"]["steamid"];
        let p = &v["player"];
        let map = v["map"]["name"].as_str().unwrap_or("").to_string();
        let round = v["map"]["round"].as_i64().unwrap_or(0);
        let mode = v["map"]["mode"].as_str().unwrap_or("");
        if map != self.map {
            *self = Cs2 { map, round, ..Default::default() };
        }
        // After death the game reports somebody else's numbers.
        if me.is_null() || p["steamid"] != *me || p["activity"].as_str() == Some("menu") {
            return out;
        }
        // Without rounds only quick kills belong together.
        let endless = matches!(mode, "deathmatch" | "gungameprogressive" | "survival" | "");
        if round != self.round || v["round"]["phase"].as_str() == Some("freezetime") {
            self.round = round;
            self.chain.times.clear();
        }
        let phase = v["map"]["phase"].as_str().unwrap_or("");
        if phase == "warmup" {
            self.kills = p["match_stats"]["kills"].as_i64();
            return out;
        }
        if let Some(kills) = p["match_stats"]["kills"].as_i64() {
            let new = kills - self.kills.unwrap_or(kills);
            self.kills = Some(kills);
            if (1..=5).contains(&new) {
                let count = self.chain.add(new as u32, now, if endless { 12.0 } else { 300.0 });
                let special = h.special.then(|| special_kill(p)).flatten();
                let text = match count {
                    1 => special.unwrap_or(tr("Убийство", "Kill")).to_string(),
                    5.. if !endless => tr("Эйс", "Ace").into(),
                    n => several(n),
                };
                out.push(moment(h, text, self.chain.began(now), count >= h.kills || special.is_some()));
            }
        }
        if phase == "gameover" && !std::mem::replace(&mut self.over, true) {
            out.push(moment(h, tr("Конец матча", "End of the match").into(), 0.0, false));
        }
        out
    }
}

fn several(n: u32) -> String {
    replay_core::i18n::count(n as u64, ["убийство", "убийства", "убийств"], ["kill", "kills"])
}

fn special_kill(p: &Value) -> Option<&'static str> {
    let active = p["weapons"].as_object()?.values().find(|w| w["state"].as_str() == Some("active"))?;
    if active["type"].as_str() == Some("Knife") {
        return Some(tr("Убийство ножом", "Knife kill"));
    }
    if active["name"].as_str() == Some("weapon_taser") {
        return Some(tr("Убийство «Зевсом»", "Zeus kill"));
    }
    if p["state"]["flashed"].as_i64().unwrap_or(0) > 120 {
        return Some(tr("Убийство вслепую", "Blind kill"));
    }
    None
}

/// Dota 2.
#[derive(Default)]
pub struct Dota2 {
    game: String,
    kills: Option<i64>,
    chain: Chain,
    over: bool,
}

impl Dota2 {
    pub fn read(&mut self, v: &Value, now: f64, h: &Highlights) -> Vec<Moment> {
        let mut out = Vec::new();
        let game = v["map"]["matchid"].as_str().map(String::from).unwrap_or_else(|| v["map"]["matchid"].to_string());
        if game != self.game {
            *self = Dota2 { game, ..Default::default() };
        }
        if let Some(kills) = v["player"]["kills"].as_i64() {
            let new = kills - self.kills.unwrap_or(kills);
            self.kills = Some(kills);
            if (1..=5).contains(&new) {
                // The game itself counts a series like this.
                let count = self.chain.add(new as u32, now, 18.0);
                let text = match count {
                    1 => tr("Убийство", "Kill").to_string(),
                    5.. => "Rampage".into(),
                    4 => "Ultra Kill".into(),
                    3 => "Triple Kill".into(),
                    _ => "Double Kill".into(),
                };
                out.push(moment(h, text, self.chain.began(now), count >= h.kills));
            }
        }
        if v["map"]["game_state"].as_str() == Some("DOTA_GAMERULES_STATE_POST_GAME") && !std::mem::replace(&mut self.over, true) {
            out.push(moment(h, tr("Конец матча", "End of the match").into(), 0.0, h.special && self.won(v)));
        }
        out
    }

    fn won(&self, v: &Value) -> bool {
        let team = v["player"]["team_name"].as_str().unwrap_or("-");
        v["map"]["win_team"].as_str() == Some(team)
    }
}

/// League of Legends, from the list of events of its Live Client Data.
#[derive(Default)]
pub struct League {
    seen: i64,
    chain: Chain,
    begun: bool,
}

impl League {
    /// `name` is the player at this PC.
    pub fn read(&mut self, events: &Value, name: &str, now: f64, h: &Highlights) -> Vec<Moment> {
        let mut out = Vec::new();
        let short = |n: &str| n.split('#').next().unwrap_or("").trim().to_lowercase();
        let me = short(name);
        let Some(list) = events["Events"].as_array() else { return out };
        let newest = list.iter().filter_map(|e| e["EventID"].as_i64()).max().unwrap_or(-1);
        if newest + 1 < self.seen {
            *self = League { begun: true, ..Default::default() };
        }
        // What happened before RePlay looked for the first time is over.
        let first = !std::mem::replace(&mut self.begun, true);
        if first {
            self.seen = newest + 1;
            return out;
        }
        for e in list {
            let id = e["EventID"].as_i64().unwrap_or(0);
            if id < self.seen {
                continue;
            }
            self.seen = id + 1;
            let mine = |key: &str| e[key].as_str().is_some_and(|n| short(n) == me);
            match e["EventName"].as_str().unwrap_or("") {
                "ChampionKill" if mine("KillerName") => {
                    let count = self.chain.add(1, now, 12.0);
                    if count == 1 {
                        out.push(moment(h, tr("Убийство", "Kill").into(), 0.0, h.kills == 1));
                    }
                }
                "Multikill" if mine("KillerName") => {
                    let n = e["KillStreak"].as_i64().unwrap_or(2) as u32;
                    let text = match n {
                        2 => "Double Kill",
                        3 => "Triple Kill",
                        4 => "Quadra Kill",
                        _ => "Penta Kill",
                    };
                    out.push(moment(h, text.into(), self.chain.began(now), n >= h.kills));
                }
                "FirstBlood" if mine("Recipient") => out.push(moment(h, tr("Первая кровь", "First blood").into(), 0.0, h.special)),
                "Ace" if mine("Acer") => out.push(moment(h, tr("Эйс", "Ace").into(), self.chain.began(now), h.special)),
                kind @ ("BaronKill" | "DragonKill") if mine("KillerName") => {
                    let stolen = e["Stolen"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("true")) || e["Stolen"].as_bool() == Some(true);
                    let text = match (kind, stolen) {
                        ("BaronKill", true) => tr("Украденный барон", "Stolen Baron"),
                        ("BaronKill", false) => tr("Барон", "Baron"),
                        (_, true) => tr("Украденный дракон", "Stolen dragon"),
                        _ => tr("Дракон", "Dragon"),
                    };
                    out.push(moment(h, text.into(), 0.0, stolen && h.special));
                }
                "GameEnd" => out.push(moment(h, tr("Конец матча", "End of the match").into(), 0.0, false)),
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn on() -> Highlights {
        Highlights { on: true, ..Default::default() }
    }

    fn cs(kills: i64, round: i64, phase: &str, player: &str, weapon: &str, mode: &str) -> Value {
        json!({
            "provider": {"steamid": "1"},
            "map": {"name": "de_dust2", "mode": mode, "phase": "live", "round": round},
            "round": {"phase": phase},
            "player": {"steamid": player, "activity": "playing", "match_stats": {"kills": kills}, "state": {"flashed": 0},
                "weapons": {"weapon_0": {"name": "weapon_knife", "type": "Knife", "state": if weapon == "knife" {"active"} else {"holstered"}},
                            "weapon_1": {"name": "weapon_ak47", "type": "Rifle", "state": if weapon == "ak" {"active"} else {"holstered"}}}}
        })
    }

    #[test]
    fn an_ace_in_counter_strike() {
        let (mut g, h) = (Cs2::default(), on());
        // RePlay starts in the middle of a match with 12 kills: those are old.
        assert!(g.read(&cs(12, 3, "live", "1", "ak", "competitive"), 0.0, &h).is_empty());
        let mut saved = Vec::new();
        for (n, t) in [5.0, 9.0, 14.0, 30.0, 33.0].iter().enumerate() {
            let m = g.read(&cs(13 + n as i64, 3, "live", "1", "ak", "competitive"), *t, &h);
            assert_eq!(m.len(), 1);
            if m[0].save {
                saved.push((m[0].text.clone(), m[0].began));
            }
        }
        assert_eq!(saved.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["3 kills", "4 kills", "Ace"]);
        assert_eq!(saved[2].1, 28.0);
        // Dead: numbers of a team mate. Then a new round begins at zero.
        assert!(g.read(&cs(40, 3, "live", "2", "ak", "competitive"), 40.0, &h).is_empty());
        assert!(g.read(&cs(17, 4, "freezetime", "1", "ak", "competitive"), 60.0, &h).is_empty());
        let m = g.read(&cs(18, 4, "live", "1", "knife", "competitive"), 70.0, &h);
        assert_eq!((m[0].text.as_str(), m[0].save), ("Knife kill", true));
    }

    #[test]
    fn deathmatch_only_counts_quick_kills() {
        let (mut g, h) = (Cs2::default(), on());
        let mut saves = 0;
        for n in 0..10 {
            saves += g.read(&cs(n, 0, "live", "1", "ak", "deathmatch"), n as f64 * 20.0, &h).iter().filter(|m| m.save).count();
        }
        assert_eq!(saves, 0);
        for n in 10..13 {
            saves += g.read(&cs(n, 0, "live", "1", "ak", "deathmatch"), 300.0 + n as f64 * 2.0, &h).iter().filter(|m| m.save).count();
        }
        assert_eq!(saves, 1);
    }

    #[test]
    fn a_rampage_in_dota() {
        let (mut g, h) = (Dota2::default(), on());
        let state = |kills: i64| json!({"map": {"matchid": "7", "game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"}, "player": {"kills": kills, "team_name": "radiant"}});
        g.read(&state(0), 0.0, &h);
        let texts: Vec<_> = (1..=5).flat_map(|n| g.read(&state(n), n as f64 * 10.0, &h)).map(|m| (m.text, m.save)).collect();
        assert_eq!(texts.last().unwrap(), &("Rampage".to_string(), true));
        assert_eq!(texts.iter().filter(|t| t.1).count(), 3);
        let end = json!({"map": {"matchid": "7", "game_state": "DOTA_GAMERULES_STATE_POST_GAME", "win_team": "radiant"}, "player": {"kills": 5, "team_name": "radiant"}});
        assert!(g.read(&end, 90.0, &h)[0].save);
        assert!(g.read(&end, 91.0, &h).is_empty());
    }

    #[test]
    fn events_of_league_are_taken_once() {
        let (mut g, h) = (League::default(), on());
        let mut list = vec![json!({"EventID": 0, "EventName": "GameStart", "EventTime": 0.0}), json!({"EventID": 1, "EventName": "ChampionKill", "KillerName": "Me", "EventTime": 50.0})];
        assert!(g.read(&json!({"Events": list}), "Me#EUW", 60.0, &h).is_empty(), "old news");
        list.push(json!({"EventID": 2, "EventName": "ChampionKill", "KillerName": "Me"}));
        list.push(json!({"EventID": 3, "EventName": "Multikill", "KillerName": "Me", "KillStreak": 4}));
        list.push(json!({"EventID": 4, "EventName": "BaronKill", "KillerName": "Other", "Stolen": "True"}));
        list.push(json!({"EventID": 5, "EventName": "DragonKill", "KillerName": "me", "Stolen": "True"}));
        let m = g.read(&json!({"Events": list}), "Me#EUW", 70.0, &h);
        assert_eq!(m.iter().map(|m| (m.text.as_str(), m.save)).collect::<Vec<_>>(), [("Kill", false), ("Quadra Kill", true), ("Stolen dragon", true)]);
        assert!(g.read(&json!({"Events": list}), "Me#EUW", 72.0, &h).is_empty());
    }
}
