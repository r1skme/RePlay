//! Games opt in individually. Explain side effects before enabling a game.
use super::*;

pub(super) fn draw(f: &mut Form, s: &mut Shared) {
    f.heading(tr("Автоматические хайлайты", "Automatic highlights"));
    f.remark(tr(
        "Включите только нужные игры. Для CS2 и Dota 2 RePlay добавляет файл GSI в папку игры и слушает события на этом ПК. После отключения собственный файл удаляется.",
        "Choose the games you use. For CS2 and Dota 2, RePlay installs a GSI file and listens on this PC. Disabling the integration removes its generated file."
    ),f.ui.t.muted);
    f.first = true;
    let states = s.status.as_ref().map(|s| s.integrations.clone()).unwrap_or_default();
    let replay = s.status.as_ref().is_some_and(|st| st.replay);
    let i = &mut s.c.integrations;
    if !replay && [&i.cs2, &i.dota2, &i.lol].iter().any(|h| h.on && h.save) {
        f.remark(
            tr(
                "Для автоматических клипов включите повтор на главной. При обычной записи события останутся метками.",
                "Turn on replay on Home for automatic clips. Regular recordings still keep event markers.",
            ),
            f.ui.t.accent_text,
        );
    }
    let list = [("cs2", "Counter-Strike 2", &mut i.cs2), ("dota2", "Dota 2", &mut i.dota2), ("lol", "League of Legends", &mut i.lol)];
    for (n, (key, name, h)) in list.into_iter().enumerate() {
        let state = states.iter().find(|x| x.0 == key).map(|x| x.1.as_str());
        let what = match key {
            "cs2" => tr("Серии за раунд, эйсы и особые убийства.", "Streaks in a round, aces and special kills."),
            "dota2" => tr("Серии от Double Kill до Rampage и победы.", "Double Kill through Rampage and match wins."),
            _ => tr(
                "Серии, первая кровь и цели. В матче RePlay читает локальный API игры.",
                "Streaks, first blood and objectives via the local Live Client API.",
            ),
        };
        let note = if h.on { state.unwrap_or(what) } else { what };
        f.toggle(id("game on", n), name, note, &mut h.on);
        if !h.on {
            continue;
        }
        if n == 1 {
            f.remark(
                tr(
                    "В Steam откройте свойства Dota 2. В «Параметры запуска» добавьте -gamestateintegration и перезапустите игру.",
                    "In Steam, open Dota 2 properties. Add -gamestateintegration to Launch Options and restart the game.",
                ),
                f.ui.t.accent_text,
            );
        }
        f.first = true;
        let options = named(&[(true, tr("Клипы и метки", "Clips and markers")), (false, tr("Только метки", "Markers only"))]);
        f.pick(id("as clips", n), tr("Действие", "Action"), tr("Каждое убийство ставит метку.", "Each kill adds a marker."), &options, &mut h.save);
        if h.save {
            let kills: Vec<_> = (1..=5)
                .map(|k| (k, if k == 1 { tr("Каждое убийство", "Every kill").into() } else { format!("{} {k}", tr("Серия от", "Streaks from")) }))
                .collect();
            f.first = true;
            f.pick(id("kills", n), tr("Когда делать клип", "When to clip"), "", &kills, &mut h.kills);
            f.first = true;
            let seconds = |n| format!("{} {}", n, tr("с", "s"));
            f.slide(id("before", n), tr("До начала серии", "Before the streak"), "", &mut h.before, 2, 60, 1, seconds);
            f.first = true;
            f.slide(id("after", n), tr("После события", "After the event"), "", &mut h.after, 1, 30, 1, seconds);
        }
        f.first = true;
        let special = match key {
            "cs2" => {
                tr("Нож, «Зевс» и убийства вслепую. Оружие определяется по активному слоту.", "Knife, Zeus and blind kills. The active weapon is an estimate.")
            }
            "dota2" => tr("Победа в матче.", "A match win."),
            _ => tr("Первая кровь, эйс, украденный барон или дракон.", "First blood, ace, stolen Baron or dragon."),
        };
        f.toggle(id("special", n), tr("Особые моменты", "Special moments"), special, &mut h.special);
        f.first = true;
        f.toggle(id("deaths", n), tr("Мои смерти", "My deaths"), tr("Для разбора ошибок после игры.", "Review mistakes after the match."), &mut h.deaths);
        f.first = false;
    }
    f.toggle(
        id("reactions", 0),
        tr("Метка при громкой реакции", "Mark loud reactions"),
        tr("Использует уровень сигнала уже включённого микрофона в любой игре.", "Uses the signal level of an enabled microphone in any game."),
        &mut i.reactions,
    );

    f.heading(tr("Другие программы", "Other programs"));
    let h = &mut s.c.share;
    let right = replay_integrations::discord::webhook(&h.discord).is_some();
    let note = if right {
        tr("Вебхук задан. Отправка только по вашей команде.", "Webhook configured. Send clips manually.")
    } else if h.discord.trim().is_empty() {
        tr(
            "Вебхук из раздела «Интеграции» в настройках канала. Отправка вручную.",
            "Find the webhook under Integrations in the channel settings. Send clips manually.",
        )
    } else {
        tr("Это не адрес вебхука Discord.", "This is not the address of a Discord webhook.")
    };
    f.mark(id("webhook", 0));
    let b = f.row(tr("Канал Discord", "Discord channel"), note, 300.0);
    f.ui.secret(id("webhook", 0), b, &mut h.discord, "https://discord.com/api/webhooks/…");
    let i = &mut s.c.integrations;
    let state = states.iter().find(|x| x.0 == "api").map(|x| x.1.as_str());
    f.toggle(
        id("api", 0),
        tr("Управление из других программ", "Control from other programs"),
        state.unwrap_or(tr("Для Stream Deck и скриптов. Доступ по ключу с этого ПК.", "Use Stream Deck or scripts with a key on this PC.")),
        &mut i.api.on,
    );
    if i.api.on && i.api.token.is_empty() {
        i.api.token = replay_integrations::new_token();
    }
    if i.api.on || i.cs2.on || i.dota2.on {
        f.first = true;
        let b = f.row(
            tr("Локальный порт", "Local port"),
            tr("Общий для GSI и управления. После смены порта перезапустите игру.", "Used by GSI and remote controls. Restart the game after changing it."),
            110.,
        );
        let mut port = i.api.port as u32;
        number(f.ui, id("port", 0), b, &mut port);
        i.api.port = port.min(65535) as u16;
    }
    if i.api.on {
        f.first = true;
        let token = i.api.token.clone();
        let w = 230.0;
        let mut b =
            f.row(tr("Ключ управления", "Control key"), tr("Передавайте его в заголовке Authorization: Bearer.", "Use the Authorization: Bearer header."), w);
        let fresh = tr("Новый", "New");
        let renew = f.ui.button(id("token new", 0), b.take_right(100.0), fresh, None, Kind::Ghost);
        b.take_right(8.0);
        if f.ui.button(id("token copy", 0), b, tr("Скопировать", "Copy"), Some('\u{E8C8}'), Kind::Plain) {
            match replay_engine::picture::copy_text(&token) {
                Ok(()) => s.say(tr("Ключ скопирован", "Key copied")),
                Err(e) => s.complain(e.message()),
            }
        }
        if renew {
            s.dialog = Some(Dialog::Ask {
                title: tr("Заменить ключ управления?", "Replace the control key?").into(),
                text: tr(
                    "В скриптах и на Stream Deck понадобится новый ключ. Игровые интеграции продолжат работать.",
                    "Update scripts and Stream Deck with the new key. Game integrations keep working.",
                )
                .into(),
                button: tr("Заменить", "Replace").into(),
                danger: false,
                act: Some(Box::new(|s| s.c.integrations.api.token = replay_integrations::new_token())),
            });
        }
    }
}
