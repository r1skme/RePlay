//! Understands what games tell, and decides what is a moment worth keeping.

use replay_core::config::{Highlights, STREAK_SECONDS};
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
        for _ in 0..count.min(5) {
            self.times.push_back(now);
            if self.times.len() > 64 {
                self.times.pop_front();
            }
        }
        self.times.len() as u32
    }

    /// When the clip should begin, in seconds before now. A kill from the start of a long round is left out.
    fn began(&self, now: f64) -> f64 {
        self.times.front().map_or(0., |t| (now - *t).clamp(0., STREAK_SECONDS as f64))
    }
}

fn moment(h: &Highlights, text: String, began: f64, save: bool) -> Moment {
    Moment { text, began, before: h.before, after: h.after, save: save && h.save }
}

/// Counter-Strike 2, from the JSON of its Game State Integration.
#[derive(Default)]
pub struct Cs2 {
    map: String,
    player: String,
    round: i64,
    kills: Option<i64>,
    in_round: Option<i64>,
    deaths: Option<i64>,
    chain: Chain,
    over: bool,
}

impl Cs2 {
    pub fn read(&mut self, v: &Value, now: f64, h: &Highlights) -> Vec<Moment> {
        let mut out = Vec::new();
        let me = &v["provider"]["steamid"];
        let p = &v["player"];
        // CS2 switches to the watched player's stats when spectating.
        if p["activity"].as_str() == Some("menu") {
            *self = Self::default();
            return out;
        }
        if me.is_null() || p["steamid"] != *me {
            return out;
        }
        let player = me.as_str().unwrap_or("");
        if player.is_empty() {
            return out;
        }
        let Some(map) = v["map"]["name"].as_str() else {
            return out;
        };
        let round = v["map"]["round"].as_i64().unwrap_or(0);
        let mode = v["map"]["mode"].as_str().unwrap_or("");
        let phase = v["map"]["phase"].as_str().unwrap_or("");
        if map != self.map || player != self.player || (self.over && phase != "gameover") {
            *self = Self { map: map.into(), player: player.into(), round, ..Default::default() };
        }
        let stats = &p["match_stats"];
        let endless = matches!(mode, "deathmatch" | "gungameprogressive" | "survival" | "");
        let staging = phase == "warmup" || v["round"]["phase"].as_str() == Some("freezetime");
        if round != self.round || staging {
            self.round = round;
            self.chain.times.clear();
            self.in_round = None;
        }
        let previous = self.kills;
        let total = increment(&mut self.kills, &stats["kills"]);
        let round_count = increment(&mut self.in_round, &p["state"]["round_kills"]);
        let died = increment(&mut self.deaths, &stats["deaths"]) == Some(1);
        if staging {
            return out;
        }
        if total.is_some_and(|n| !(0..=5).contains(&n)) {
            self.chain.times.clear();
        }
        if died {
            if h.deaths {
                out.push(moment(h, tr("Смерть", "Death").into(), 0., true));
            }
            if endless {
                self.chain.times.clear();
            }
        }
        // Only use the round counter on servers which omit the scoreboard.
        let new = if previous.is_none() && self.kills.is_none() { round_count } else { total };
        if let Some(n @ 1..=5) = new {
            let count = self.chain.add(n as u32, now, if endless { 12.0 } else { 300.0 });
            let special = h.special.then(|| special_kill(p)).flatten();
            let text = match count {
                1 => special.unwrap_or(tr("Убийство", "Kill")).to_string(),
                5.. if !endless => tr("Эйс", "Ace").into(),
                n => several(n),
            };
            out.push(moment(h, text, self.chain.began(now), count >= h.kills || special.is_some()));
        }
        if phase == "gameover" && !std::mem::replace(&mut self.over, true) {
            out.push(moment(h, tr("Конец матча", "End of the match").into(), 0.0, false));
        }
        out
    }
}

/// Missing updates do not replace a usable baseline with zero.
fn increment(previous: &mut Option<i64>, field: &Value) -> Option<i64> {
    let value = field.as_i64().filter(|n| *n >= 0)?;
    let old = previous.replace(value)?;
    value.checked_sub(old)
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
    deaths: Option<i64>,
    chain: Chain,
    over: bool,
}

impl Dota2 {
    pub fn read(&mut self, v: &Value, now: f64, h: &Highlights) -> Vec<Moment> {
        let mut out = Vec::new();
        if v["map"]["matchid"].is_null() {
            return out;
        }
        let game = v["map"]["matchid"].as_str().map(String::from).unwrap_or_else(|| v["map"]["matchid"].to_string());
        if game != self.game {
            *self = Dota2 { game, ..Default::default() };
        }
        let had_match = self.kills.is_some();
        if increment(&mut self.deaths, &v["player"]["deaths"]) == Some(1) {
            self.chain.times.clear();
            if h.deaths {
                out.push(moment(h, tr("Смерть", "Death").into(), 0., true));
            }
        }
        if let Some(new) = increment(&mut self.kills, &v["player"]["kills"]) {
            if !(0..=5).contains(&new) {
                self.chain.times.clear();
            }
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
        if v["map"]["game_state"].as_str() == Some("DOTA_GAMERULES_STATE_POST_GAME") && !std::mem::replace(&mut self.over, true) && had_match {
            out.push(moment(h, tr("Конец матча", "End of the match").into(), 0.0, h.special && self.won(v)));
        }
        out
    }

    fn won(&self, v: &Value) -> bool {
        let team = v["player"]["team_name"].as_str().unwrap_or("");
        !team.is_empty() && v["map"]["win_team"].as_str().is_some_and(|w| w.eq_ignore_ascii_case(team))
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
        let me = name.trim().to_lowercase();
        if me.is_empty() {
            return out;
        }
        let Some(list) = events["Events"].as_array() else { return out };
        let newest = list.iter().filter_map(|e| e["EventID"].as_i64()).max().unwrap_or(-1);
        if newest.saturating_add(1) < self.seen {
            *self = League { begun: true, ..Default::default() };
        }
        // What happened before RePlay looked for the first time is over.
        let first = !std::mem::replace(&mut self.begun, true);
        if first {
            self.seen = newest.saturating_add(1);
            return out;
        }
        for e in list {
            let Some(id) = e["EventID"].as_i64().filter(|n| *n >= 0 && *n != i64::MAX) else {
                continue;
            };
            if id < self.seen {
                continue;
            }
            self.seen = id + 1;
            let mine = |key: &str| {
                e[key].as_str().is_some_and(|n| {
                    let n = n.trim().to_lowercase();
                    if n.is_empty() {
                        return false;
                    }
                    if n.contains('#') && me.contains('#') { n == me } else { n.split('#').next() == me.split('#').next() }
                })
            };
            match e["EventName"].as_str().unwrap_or("") {
                "ChampionKill" if mine("VictimName") => {
                    self.chain.times.clear();
                    if h.deaths {
                        out.push(moment(h, tr("Смерть", "Death").into(), 0., true));
                    }
                }
                "ChampionKill" if mine("KillerName") => {
                    let count = self.chain.add(1, now, 12.0);
                    if count == 1 {
                        out.push(moment(h, tr("Убийство", "Kill").into(), 0.0, h.kills == 1));
                    }
                }
                "Multikill" if mine("KillerName") => {
                    let Some(n) = e["KillStreak"].as_u64().filter(|n| (2..=100).contains(n)) else {
                        continue;
                    };
                    let n = n as u32;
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
        let mut list = vec![
            json!({"EventID": 0, "EventName": "GameStart", "EventTime": 0.0}),
            json!({"EventID": 1, "EventName": "ChampionKill", "KillerName": "Me", "EventTime": 50.0}),
        ];
        assert!(g.read(&json!({"Events": list}), "Me#EUW", 60.0, &h).is_empty(), "old news");
        list.push(json!({"EventID": 2, "EventName": "ChampionKill", "KillerName": "Me"}));
        list.push(json!({"EventID": 3, "EventName": "Multikill", "KillerName": "Me", "KillStreak": 4}));
        list.push(json!({"EventID": 4, "EventName": "BaronKill", "KillerName": "Other", "Stolen": "True"}));
        list.push(json!({"EventID": 5, "EventName": "DragonKill", "KillerName": "me", "Stolen": "True"}));
        let m = g.read(&json!({"Events": list}), "Me#EUW", 70.0, &h);
        assert_eq!(m.iter().map(|m| (m.text.as_str(), m.save)).collect::<Vec<_>>(), [("Kill", false), ("Quadra Kill", true), ("Stolen dragon", true)]);
        assert!(g.read(&json!({"Events": list}), "Me#EUW", 72.0, &h).is_empty());
    }

    #[test]
    fn long_round_freeze_watch_and_scoreboard_resets() {
        let (mut g, mut h) = (Cs2::default(), on());
        let payload = |k, d, phase, player| {
            let mut value = cs(k, 4, phase, player, "ak", "competitive");
            value["player"]["match_stats"]["deaths"] = json!(d);
            value
        };
        assert!(g.read(&payload(4, 2, "freezetime", "1"), 1., &h).is_empty());
        assert!(g.read(&payload(5, 2, "freezetime", "1"), 2., &h).is_empty());
        assert!(!g.read(&payload(6, 2, "live", "1"), 3., &h)[0].save);
        assert!(g.read(&payload(22, 8, "live", "2"), 5., &h).is_empty());
        let end = g.read(&payload(8, 2, "live", "1"), 119., &h);
        assert!(end[0].save);
        assert_eq!(end[0].began, 116.);
        assert!(g.read(&payload(8, 3, "live", "1"), 120., &h).is_empty());
        h.deaths = true;
        assert_eq!(g.read(&payload(8, 4, "live", "1"), 121., &h)[0].text, "Death");
        assert!(g.read(&payload(8, 4, "live", "1"), 122., &h).is_empty());
        assert!(g.read(&payload(0, 0, "live", "1"), 123., &h).is_empty());
        assert!(!g.read(&payload(1, 0, "live", "1"), 124., &h)[0].save);
    }

    #[test]
    fn scoreboardless_and_partial_payloads_do_not_count_twice() {
        let (mut g, h) = (Cs2::default(), on());
        let mut packet = cs(0, 1, "live", "1", "ak", "competitive");
        packet["player"]["match_stats"] = Value::Null;
        packet["player"]["state"]["round_kills"] = json!(0);
        assert!(g.read(&packet, 0., &h).is_empty());
        packet["player"]["state"]["round_kills"] = json!(3);
        assert!(g.read(&packet, 2., &h)[0].save);
        packet["player"]["match_stats"] = json!({"kills":3});
        assert!(g.read(&packet, 2.1, &h).is_empty());
        packet["player"]["match_stats"] = Value::Null;
        packet["player"]["state"]["round_kills"] = json!(4);
        assert!(g.read(&packet, 2.2, &h).is_empty());
        packet["player"]["match_stats"] = json!({"kills":4});
        assert_eq!(g.read(&packet, 2.3, &h).len(), 1);
    }
    #[test]
    fn deaths_are_opt_in_and_matching_riot_tag_is_required_when_supplied() {
        let (mut g, mut h) = (League::default(), on());
        let mut data = json!({"Events":[{"EventID":0,"EventName":"GameStart"}]});
        g.read(&data, "Me#one", 0., &h);
        data["Events"].as_array_mut().unwrap().push(json!({"EventID":1,"EventName":"ChampionKill","KillerName":"Me#two","VictimName":"me#ONE"}));
        assert!(g.read(&data, "Me#one", 1., &h).is_empty());
        h.deaths = true;
        data["Events"].as_array_mut().unwrap().push(json!({"EventID":2,"EventName":"ChampionKill","KillerName":"Me#two","VictimName":"Me#three"}));
        assert!(g.read(&data, "Me#one", 3., &h).is_empty());
        data["Events"].as_array_mut().unwrap().push(json!({"EventID":3,"EventName":"ChampionKill","KillerName":"Me#two","VictimName":"me#ONE"}));
        let moment = g.read(&data, "Me#one", 4., &h);
        assert_eq!(moment.len(), 1);
        assert!(moment[0].save);
        assert_eq!(moment[0].text, "Death");
        h.save = false;
        let mut d = Dota2::default();
        let state = |n| json!({"map":{"matchid":"7"},"player":{"kills":0,"deaths":n}});
        d.read(&state(8), 0., &h);
        let m = d.read(&state(9), 1., &h);
        assert!(!m[0].save);
        assert!(d.read(&state(9), 2., &h).is_empty());
        let end =
            json!({"map":{"matchid":"42","game_state":"DOTA_GAMERULES_STATE_POST_GAME","win_team":"radiant"},"player":{"kills":12,"team_name":"radiant"}});
        assert!(d.read(&end, 3., &h).is_empty());
    }
}
