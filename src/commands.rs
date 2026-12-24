//! Встроенные команды: как узнать фразу и что сделать. Порядок важен — побеждает
//! первая подошедшая, поэтому узкие команды стоят раньше широких. Экран «Команды»
//! строится из этой же таблицы.

use crate::reminders::{describe, parse_clock, parse_duration, parse_reminder};
use crate::text::{plural, re, words};
use crate::{core, music, reminders, settings, telegram, tts, tuya, weather, win};
use anyhow::{anyhow, bail, Result};
use chrono::{Datelike, Duration, Timelike};
use std::sync::{LazyLock, Mutex};

/// Что таблица знает о внешнем мире. В тестах подменяется.
#[derive(Default)]
pub struct Env {
    pub telegram: bool,
    pub contacts: Vec<String>,
    /// Нейросеть отвечает на всё, что не подошло командам.
    pub answer_all: bool,
}

impl Env {
    pub fn live() -> Self {
        let ready = settings::with(|s| s.has_llm() && s.llm_answer_all && s.llm_provider != "builtin")
            || (settings::with(|s| s.llm_provider == "builtin" && s.llm_answer_all) && crate::models::locate(crate::models::Part::Brain).is_some());
        Env { telegram: telegram::is_logged_in(), contacts: telegram::contacts(), answer_all: ready }
    }
}

#[derive(Default, Debug, Clone)]
pub struct Hit {
    pub text: String,
    /// Свободный хвост: название трека, город, текст.
    pub query: String,
    pub number: Option<i64>,
    pub to: Option<(String, String)>,
    /// Разобрать другую фразу: «скажи который час» → «который час».
    redirect: bool,
}

type Find = Box<dyn Fn(&str, &Env) -> Option<Hit> + Send + Sync>;
type Run = Box<dyn Fn(&Hit, &str) -> Result<()> + Send + Sync>;

pub struct Command {
    pub id: &'static str,
    pub category: &'static str,
    pub title: &'static str,
    pub examples: &'static [&'static str],
    find: Find,
    pub run: Run,
}

pub static ALL: LazyLock<Vec<Command>> = LazyLock::new(table);

pub fn resolve(text: &str, env: &Env) -> Option<(&'static Command, Hit)> {
    let mut t = text.trim().to_string();
    for _ in 0..3 {
        let (c, hit) = ALL.iter().find_map(|c| (c.find)(&t, env).map(|h| (c, h)))?;
        if !hit.redirect {
            return Some((c, hit));
        }
        t = hit.query;
    }
    None
}

// ---------------------------------------------------------------- помощники

fn has(t: &str, keys: &[&str]) -> bool {
    keys.iter().any(|k| t.contains(k))
}

fn word(t: &str, list: &[&str]) -> bool {
    t.split(' ').any(|w| list.contains(&w))
}

fn starts(t: &str, list: &[&str]) -> bool {
    list.iter().any(|p| t.strip_prefix(p).is_some_and(|r| r.is_empty() || r.starts_with(' ')))
}

fn number(t: &str) -> Option<i64> {
    re!(r"\d+").find(t).and_then(|m| m.as_str().parse().ok())
}

fn hit(t: &str) -> Hit {
    Hit { text: t.into(), number: number(t), ..Default::default() }
}

fn phrases(keys: &'static [&'static str]) -> Find {
    Box::new(move |t, _| has(t, keys).then(|| hit(t)))
}

fn when(f: impl Fn(&str) -> bool + Send + Sync + 'static) -> Find {
    Box::new(move |t, _| f(t).then(|| hit(t)))
}

/// Всё после первого найденного начала — запрос.
fn after(keys: &'static [&'static str]) -> Find {
    Box::new(move |t, _| {
        let (i, k) = keys.iter().find_map(|k| t.find(k).map(|i| (i, k)))?;
        Some(Hit { query: t[i + k.len()..].trim_matches([' ', ':']).into(), ..hit(t) })
    })
}

/// Вопрос, а не просьба: «что такое ютуб» не должно открывать Ютуб.
fn is_question(t: &str) -> bool {
    starts(t, &[
        "кто", "что", "как", "какой", "какая", "какое", "какие", "каких", "почему", "зачем", "сколько", "где", "куда",
        "откуда", "когда", "чем", "чей", "можно ли", "нужно ли", "правда ли", "есть ли", "стоит ли",
    ])
}

/// Просьба что-то открыть: начинается с глагола либо это голое название.
fn wants_open(t: &str) -> bool {
    !is_question(t)
        && (words(t) <= 2 && !starts(t, ASK) || starts(t, &[
            "открой", "открыть", "открывай", "запусти", "запустить", "включи", "зайди", "перейди", "покажи", "врубай", "вруби", "давай",
        ]))
}

fn light_word(t: &str) -> bool {
    re!(r"(^| )(свет( |$)|света( |$)|ламп|подсвет|освещен|люстр|торшер)").is_match(t)
}

const COLORS: [(&str, u32, u32, &str); 8] = [
    ("красн", 0, 100, "красный"), ("оранж", 28, 100, "оранжевый"), ("желт", 50, 100, "жёлтый"), ("зелен", 120, 100, "зелёный"),
    ("голуб", 200, 100, "голубой"), ("син", 240, 100, "синий"), ("фиолет", 273, 100, "фиолетовый"), ("розов", 329, 77, "розовый"),
];

fn light_color(t: &str) -> bool {
    let adj = re!(r"(^| )(красн|оранжев|желт|зелен|голуб|син|фиолетов|розов|бел|тепл)(ый|ий|ой|ая|яя|ое|ее|ую|юю|ым|им)( |$)").is_match(t);
    adj && !is_question(t) && (light_word(t) || words(t) == 1 || has(t, &["цвет"]))
}

/// С этих слов начинаются вопросы и просьбы к нейросети.
const ASK: &[&str] = &[
    "спроси", "вопрос", "расскажи", "объясни", "что такое", "кто такой", "кто такая", "кто такие", "почему", "зачем", "как сделать",
    "придумай", "посоветуй", "подскажи", "посчитай", "переведи слово", "переведи фразу", "сочини", "ответь", "поясни", "опиши", "сравни", "порекомендуй",
];

fn ask_request(t: &str) -> bool {
    starts(t, ASK)
        || (starts(t, &["напиши", "скажи", "переведи"])
            && has(t, &["стих", "сказк", "рассказ", "сочинен", "поздравлен", "анекдот", "шутк", "тост", " код", "на английск", "на русск", "на немецк", "по английски", "тост "]))
}

fn find_telegram(t: &str, env: &Env) -> Option<Hit> {
    let split = |s: &str| if env.telegram { telegram::split_recipient(s, &env.contacts) } else { None };
    if let Some(rest) = t.strip_prefix("скажи ") {
        // «скажи Пете…» — сообщение, а «скажи который час» — вопрос ассистенту.
        let to = split(rest).filter(|(_, m)| !m.is_empty());
        return Some(Hit { query: rest.trim().into(), redirect: to.is_none(), to, ..hit(t) });
    }
    let rest = ["отправь сообщение ", "напиши сообщение ", "отправь ", "напиши ", "передай "].iter().find_map(|p| t.strip_prefix(p))?;
    Some(Hit { query: rest.trim().into(), to: split(rest), ..hit(t) })
}

fn say(t: impl AsRef<str>) -> Result<()> {
    core::say(t.as_ref());
    Ok(())
}

// ---------------------------------------------------------------- подтверждения

type Action = Box<dyn FnOnce() -> Result<()> + Send>;
static PENDING: Mutex<Option<(String, Action)>> = Mutex::new(None);

pub fn pending() -> Option<String> {
    PENDING.lock().unwrap().as_ref().map(|p| p.0.clone())
}

fn request(prompt: String, f: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    *PENDING.lock().unwrap() = Some((prompt.clone(), Box::new(f)));
    say(format!("{prompt}? Скажи да или нет"))
}

#[cfg(debug_assertions)]
pub fn demo_pending(prompt: &str) {
    let _ = request(prompt.into(), || Ok(()));
}

/// Ответ на «да или нет?». false — фраза не про это, её надо выполнять дальше.
pub fn confirm(text: &str) -> bool {
    if pending().is_none() {
        return false;
    }
    let t = crate::text::for_commands(text);
    // Отказ проверяем первым: «конечно нет» не должно сойти за «да».
    let no = matches!(t.as_str(), "нет" | "не" | "не надо" | "стоп" | "отбой") || starts(&t, &["нет", "не надо"]) || has(&t, &["конечно нет", "не отправляй", "отмен"]);
    let yes = matches!(t.as_str(), "да" | "ага" | "угу" | "ок" | "окей" | "подтверждаю" | "отправляй" | "отправь" | "конечно" | "давай" | "да давай" | "да конечно" | "конечно да" | "да да")
        || has(&t, &["да отправ"]);
    let p = PENDING.lock().unwrap().take();
    if no {
        core::say("Отменил");
        return true;
    }
    if yes {
        if let Some((_, f)) = p {
            if let Err(e) = f() {
                core::warn(&format!("{e:#}"));
            }
        }
        return true;
    }
    core::note("Прошлый вопрос снят");
    false
}

// ---------------------------------------------------------------- действия

fn set_timer(t: &str) -> Result<()> {
    let Some(d) = parse_duration(t) else { return say("На сколько поставить таймер?") };
    let d2 = describe(d, true);
    reminders::add("timer", reminders::now() + d, format!("таймер на {d2}"));
    say(format!("Таймер на {d2}"))
}

fn set_alarm(t: &str) -> Result<()> {
    let now = reminders::now();
    let Some(due) = parse_clock(t, now) else { return say("На какое время поставить будильник?") };
    reminders::add("alarm", due, "будильник".into());
    say(format!("Будильник на {}, {}", due.format("%H:%M"), if due.date() == now.date() { "сегодня" } else { "завтра" }))
}

fn set_reminder(t: &str) -> Result<()> {
    let now = reminders::now();
    let Some((due, what)) = parse_reminder(t, now) else {
        return say("Когда напомнить? Например: напомни через 10 минут позвонить маме");
    };
    reminders::add("reminder", due, what.clone());
    let left = due - now;
    let when = if left < Duration::hours(3) {
        format!("через {}", describe(left, true))
    } else {
        format!("{} в {}", if due.date() == now.date() { "сегодня" } else { "завтра" }, due.format("%H:%M"))
    };
    say(format!("Напомню {when}: {what}"))
}

fn list_reminders() -> Result<()> {
    let all = reminders::all();
    if all.is_empty() {
        return say("Ничего не запланировано");
    }
    let parts: Vec<String> = all.iter().take(5).map(|r| match r.kind.as_str() {
        "timer" => format!("таймер, осталось {}", describe(r.due - reminders::now(), false)),
        "alarm" => format!("будильник на {}", r.due.format("%H:%M")),
        _ => format!("в {}: {}", r.due.format("%H:%M"), r.text),
    }).collect();
    say(parts.join("; "))
}

fn cancel_reminders(t: &str) -> Result<()> {
    let kind = [("таймер", "timer"), ("будильник", "alarm"), ("напоминан", "reminder")].iter().find(|(k, _)| t.contains(k)).map(|x| x.1);
    let ringing = reminders::is_ringing();
    reminders::stop_ringing();
    match reminders::cancel(kind) {
        0 if ringing => say("Выключил"),
        0 => say("Отменять нечего"),
        1 => say("Отменил"),
        n => say(format!("Отменил {n}")),
    }
}

fn send_telegram(h: &Hit) -> Result<()> {
    if !telegram::is_logged_in() {
        return say("Сначала войди в Телеграм в настройках");
    }
    let (to, text) = match &h.to {
        Some(x) => x.clone(),
        None => match h.query.split_once(" : ").or_else(|| h.query.split_once(':')).or_else(|| h.query.split_once(' ')) {
            Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
            None => (h.query.clone(), String::new()),
        },
    };
    if to.is_empty() {
        return say("Кому отправить? Скажи: отправь Васе привет");
    }
    if text.is_empty() {
        return say(format!("Что отправить? Скажи вместе с именем: напиши {to} привет"));
    }
    // Кому именно уйдёт, решаем до вопроса: человек подтверждает настоящий контакт.
    let Some((name, peer)) = telegram::find_contact(&to)? else {
        return say(format!("Не нашёл «{to}» в контактах"));
    };
    request(format!("Отправить {name}: «{text}»"), move || {
        telegram::send(peer, &text)?;
        say("Отправил")
    })
}

fn movie(q: &str) -> Result<()> {
    if q.is_empty() {
        return say("Скажи название, например: фильм Матрица");
    }
    let e = urlencoding::encode(q);
    let found = crate::net::http().get(format!("https://rutube.ru/api/search/video/?query={e}&format=json")).call().ok()
        .and_then(|mut r| r.body_mut().read_json::<serde_json::Value>().ok())
        .and_then(|v| pick_movie(&v));
    match found {
        Some((url, title)) => {
            win::open(&url);
            say(format!("Открываю: {title}"))
        }
        None => {
            win::open(&format!("https://rutube.ru/search/?query={e}"));
            say(format!("Открыл поиск: {q}"))
        }
    }
}

/// Берём первое длинное видео: трейлеры и обзоры короче сорока минут.
fn pick_movie(v: &serde_json::Value) -> Option<(String, String)> {
    let list = v["results"].as_array()?;
    let long = |x: &&serde_json::Value| x["duration"].as_i64().unwrap_or(0) >= 2400;
    let x = list.iter().find(long)?;
    let url = x["video_url"].as_str().filter(|u| u.starts_with("https://rutube.ru/"))?;
    Some((url.into(), x["title"].as_str().unwrap_or("фильм").into()))
}

fn lights(act: impl Fn(&tuya::Device) -> Result<bool>, done: impl Fn(usize) -> String) -> Result<()> {
    let list: Vec<_> = tuya::devices(false)?.into_iter().filter(|d| d.is_light()).collect();
    if list.is_empty() {
        return say("Лампы не найдены");
    }
    let (mut ok, mut error) = (0, None);
    for d in &list {
        match act(d) {
            Ok(true) => ok += 1,
            Ok(false) => {}
            Err(e) => error = Some(e),
        }
    }
    if ok == 0 {
        return Err(error.unwrap_or_else(|| anyhow!("лампы не ответили")));
    }
    let tail = if ok < list.len() { format!(". Ответили {ok} из {}", list.len()) } else { String::new() };
    say(format!("{}{tail}", done(ok)))
}

fn brightness(t: &str) -> Result<()> {
    let pct = number(t).unwrap_or(if has(t, &["макс", "полн"]) { 100 } else if has(t, &["мин", "слаб"]) { 10 } else { 50 }).clamp(0, 100);
    lights(|d| tuya::brightness(d, pct), |_| format!("Яркость {pct}%"))
}

fn color(t: &str) -> Result<()> {
    match COLORS.iter().find(|c| t.contains(c.0)) {
        Some((_, h, s, name)) => lights(|d| Ok(tuya::power(d, true)? && tuya::color(d, *h, *s)?), |_| format!("Свет {name}")),
        None => lights(|d| Ok(tuya::power(d, true)? && tuya::white(d)?), |_| "Свет белый".into()),
    }
}

fn device_status(q: &str) -> Result<()> {
    let list = tuya::devices(true)?;
    match list.iter().find(|d| d.name.to_lowercase().contains(q)) {
        None => say(format!("Устройство «{q}» не найдено")),
        Some(d) => {
            let on = d.status.iter().find(|(k, _)| k.starts_with("switch")).and_then(|x| x.1.as_bool());
            say(format!("{}: {}", d.name, match (d.online, on) {
                (false, _) => "не в сети",
                (_, Some(true)) => "включено",
                (_, Some(false)) => "выключено",
                _ => "в сети",
            }))
        }
    }
}

fn volume(f: impl FnOnce(i32) -> i32) -> Result<()> {
    let v = win::volume(f)?;
    say(format!("Громкость {v}%"))
}

fn open(target: &str, title: &str) -> Result<()> {
    if !win::open(target) {
        bail!("не открылось: {title}");
    }
    say(format!("Открываю {title}"))
}

/// «четверг, 24 декабря 2026 года»
pub fn date_text(d: chrono::NaiveDate) -> String {
    const M: [&str; 12] = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
    const W: [&str; 7] = ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье"];
    format!("{}, {} {} {} года", W[d.weekday().num_days_from_monday() as usize], d.day(), M[d.month0() as usize], d.year())
}

// ---------------------------------------------------------------- таблица

fn table() -> Vec<Command> {
    let mut v: Vec<Command> = vec![];
    macro_rules! add {
        ($id:expr, $cat:expr, $title:expr, [$($ex:expr),*], $find:expr, $run:expr) => {
            v.push(Command { id: $id, category: $cat, title: $title, examples: &[$($ex),*], find: $find, run: Box::new($run) })
        };
    }
    const VOICE: &str = "Голос";
    const TIME: &str = "Таймеры и напоминания";
    const TG: &str = "Телеграм";
    const LIGHT: &str = "Умный свет";
    const MUSIC: &str = "Музыка";
    const SPOTIFY: &str = "Spotify";
    const SYS: &str = "Компьютер";
    const OPEN: &str = "Открыть";
    const ASKING: &str = "Вопросы";

    add!("tts.off", VOICE, "Отвечать молча", ["выключи озвучку", "без озвучки"], phrases(&["выключи озвучку", "без озвучки", "отключи озвучку"]), |_, _| {
        settings::update(|s| s.tts_enabled = false);
        core::note("Озвучка выключена");
        Ok(())
    });
    add!("tts.on", VOICE, "Отвечать вслух", ["включи озвучку"], phrases(&["включи озвучку", "озвучка вкл"]), |_, _| {
        settings::update(|s| s.tts_enabled = true);
        say("Озвучка включена")
    });
    add!("tts.stop", VOICE, "Замолчать, выключить звонок", ["стоп", "хватит", "замолчи"],
        when(|t| has(t, &["замолчи", "помолчи", "хватит говорить", "перестань говорить"]) || matches!(t, "стоп" | "хватит" | "тихо" | "тихо тихо" | "стоп стоп")
            || (t.contains("выключи будильник") && reminders::is_ringing())),
        |_, _| { core::hush(); Ok(()) });

    add!("timer.list", TIME, "Что запланировано", ["какие таймеры", "мои напоминания"],
        phrases(&["какие таймеры", "на таймере", "мои напоминания", "мои таймеры", "какие напоминания", "какие будильники", "мои будильники", "что запланировано"]),
        |_, _| list_reminders());
    add!("timer.cancel", TIME, "Отменить", ["отмени таймер", "отмени будильник", "отмени все напоминания"],
        when(|t| has(t, &["отмени", "удали", "сбрось", "убери", "выключи"]) && has(t, &["таймер", "будильник", "напоминан"]) && !t.starts_with("напомни")),
        |h, _| cancel_reminders(&h.text));
    add!("timer.set", TIME, "Таймер", ["таймер на 5 минут", "засеки 30 секунд"],
        when(|t| t.starts_with("засеки") || t.contains("таймер")), |h, _| set_timer(&h.text));
    add!("reminder.set", TIME, "Напоминание", ["напомни через 10 минут позвонить маме", "напомни в 18:30 купить хлеб"],
        when(|t| t.starts_with("напомни")), |h, _| set_reminder(&h.text));
    add!("alarm.set", TIME, "Будильник", ["будильник на 7:30", "разбуди меня в 8"],
        when(|t| has(t, &["будильник", "разбуди"]) && !is_question(t)), |h, _| set_alarm(&h.text));

    add!("ask", ASKING, "Спросить нейросеть", ["почему небо голубое", "расскажи анекдот", "посоветуй фильм на вечер"], when(ask_request), |_, raw| {
        let q = raw.trim();
        let q = re!(r"(?i)^(спроси|вопрос)[\s,:.]+").replace(q, "");
        core::ask(&q)
    });

    add!("weather", "Погода", "Погода", ["какая погода", "погода завтра", "погода в Казани", "нужен ли зонт"],
        phrases(&["погода", "погоду", "погоде", "температура на улице", "сколько градусов на", "сколько градусов в", "нужен ли зонт", "будет ли дождь", "будет дождь"]),
        |h, _| say(weather::answer(&h.text)?));

    add!("telegram.send", TG, "Отправить сообщение", ["напиши маме скоро буду", "отправь Васе привет"], Box::new(find_telegram), |h, _| send_telegram(h));

    add!("movie", "Кино", "Найти фильм на Rutube", ["фильм матрица", "включи фильм интерстеллар"],
        Box::new(|t, _| {
            let ok = t.starts_with("фильм ") || has(t, &["включи фильм", "найди фильм", "открой фильм", "поставь фильм"]);
            ok.then(|| Hit { query: t.split_once("фильм").map_or("", |x| x.1).trim().into(), ..hit(t) })
        }), |h, _| movie(&h.query));

    add!("volume.system.set", SYS, "Громкость компьютера", ["громкость компьютера 40"], phrases(&["громкость компьютера", "системная громкость", "громкость системы"]),
        |h, _| match h.number {
            Some(n) => volume(|_| n.clamp(0, 100) as i32),
            None => say("Скажи число, например: громкость компьютера 40"),
        });

    add!("light.list", LIGHT, "Мои лампы", ["мои лампы"], phrases(&["умные устройства", "список ламп", "мои лампы"]), |_, _| {
        let d = tuya::devices(true)?;
        if d.is_empty() {
            return say("Устройств нет. Проверь, привязан ли аккаунт в Tuya IoT Platform");
        }
        say(format!("Устройства: {}", d.iter().map(|d| if d.online { d.name.clone() } else { format!("{} (не в сети)", d.name) }).collect::<Vec<_>>().join(", ")))
    });
    add!("light.status", LIGHT, "Состояние", ["статус лампа в спальне"],
        Box::new(|t, _| t.strip_prefix("статус ").map(|q| Hit { query: q.into(), ..hit(t) })), |h, _| device_status(&h.query));
    add!("light.brightness", LIGHT, "Яркость", ["яркость 50", "яркость максимум"], when(|t| t.contains("яркост") && !is_question(t)), |h, _| brightness(&h.text));
    add!("light.color", LIGHT, "Цвет", ["свет красный", "свет белый"], when(light_color), |h, _| color(&h.text));
    add!("light.off", LIGHT, "Выключить свет", ["выключи свет"],
        when(|t| light_word(t) && has(t, &["выключи", "выключить", "погаси", "потуши", "выкл"])), |_, _| lights(|d| tuya::power(d, false), |_| "Свет выключен".into()));
    add!("light.on", LIGHT, "Включить свет", ["включи свет"],
        when(|t| light_word(t) && has(t, &["включи", "включить", "зажги", "вкл"])), |_, _| lights(|d| tuya::power(d, true), |_| "Свет включён".into()));

    add!("music.play", MUSIC, "Играть", ["включи музыку", "продолжи музыку"],
        phrases(&["играй музыку", "включи музыку", "продолжи музыку", "запусти музыку", "воспроизведи", "плей музыку", "продолжи воспроизведение", "врубай музыку"]), |_, _| music::play());
    add!("music.pause", MUSIC, "Пауза", ["пауза", "останови музыку"],
        phrases(&["пауза", "останови музыку", "стоп музыку", "выключи музыку", "притормози", "на паузу"]), |_, _| music::pause());
    add!("music.toggle", MUSIC, "Пауза или играть", ["переключи"], when(|t| has(t, &["пауза играй", "плей пауза"]) || t == "переключи"), |_, _| music::toggle());
    add!("music.next", MUSIC, "Следующий трек", ["следующий трек", "скип"],
        phrases(&["следующий трек", "следующая песня", "дальше трек", "переключи трек", "переключи песню", "следующую песню", "следующий трэк", "дальше песню", "скип", "следующая композиция"]), |_, _| music::next());
    add!("music.prev", MUSIC, "Предыдущий трек", ["предыдущий трек"],
        phrases(&["предыдущий трек", "верни трек", "назад трек", "предыдущую песню", "назад песню", "предыдущая песня"]), |_, _| music::previous());
    add!("music.now", MUSIC, "Что играет", ["что играет", "что за песня"],
        when(|t| words(t) <= 5 && has(t, &["что играет", "что сейчас играет", "какая песня", "какой трек", "текущий трек", "что за песня", "что за трек", "какая музыка", "что за музыка", "какой исполнитель", "что играют"])
            || matches!(t, "играет" | "играют")), |_, _| music::now());
    add!("music.progress", MUSIC, "Сколько осталось", ["сколько осталось"],
        when(|t| t == "сколько осталось" || has(t, &["сколько играет", "прогресс трека", "до конца трека", "до конца песни"])), |_, _| music::progress());
    add!("music.volume.set", MUSIC, "Громкость", ["громкость 40"],
        when(|t| has(t, &["громкост", "звук на"]) && number(t).is_some() && !has(t, &["увеличь", "уменьши", "прибавь", "убавь"])), |h, _| {
            let n = h.number.unwrap_or(50).clamp(0, 100);
            if music::connected() { music::volume(move |_| n) } else { volume(|_| n as i32) }
        });
    add!("music.volume.up", MUSIC, "Музыку громче", ["сделай музыку громче"],
        when(|t| has(t, &["громче", "прибавь", "увеличь"]) && has(t, &["музык"])), |_, _| if music::connected() { music::volume(|v| v + 10) } else { volume(|v| v + 10) });
    add!("music.volume.down", MUSIC, "Музыку тише", ["сделай музыку тише"],
        when(|t| has(t, &["тише", "убавь", "уменьши"]) && has(t, &["музык"])), |_, _| if music::connected() { music::volume(|v| v - 10) } else { volume(|v| v - 10) });

    // Выключение раньше включения: «выключи шаффл» содержит «включи шаффл» не всегда, но рисковать незачем.
    add!("spotify.shuffle.off", SPOTIFY, "По порядку", ["по порядку"], when(|t| has(t, &["выключи шаффл", "перестань перемешивать", "шаффл выкл", "играй по порядку"]) || t == "по порядку"), |_, _| music::shuffle(false));
    add!("spotify.shuffle.on", SPOTIFY, "Перемешать", ["перемешай"], phrases(&["включи шаффл", "перемешай", "перемешать", "шаффл вкл", "случайный порядок"]), |_, _| music::shuffle(true));
    add!("spotify.repeat.off", SPOTIFY, "Без повтора", ["без повтора"], phrases(&["выключи повтор", "убери повтор", "без повтора"]), |_, _| music::repeat("off"));
    add!("spotify.repeat.track", SPOTIFY, "Повтор трека", ["повтори трек"], phrases(&["повтори трек", "повтор трека", "зацикли трек", "зацикль трек", "повтори песню"]), |_, _| music::repeat("track"));
    add!("spotify.repeat.context", SPOTIFY, "Повтор плейлиста", ["повтори плейлист"], phrases(&["повтори плейлист", "повтор плейлиста", "повтори все"]), |_, _| music::repeat("context"));
    add!("spotify.unlike", SPOTIFY, "Убрать лайк", ["убери лайк"], phrases(&["убери лайк", "анлайк", "удали из избранного"]), |_, _| music::like(false));
    add!("spotify.like", SPOTIFY, "Лайк", ["поставь лайк"], phrases(&["поставь лайк", "лайкни", "сохрани трек", "добавь в избранное"]), |_, _| music::like(true));
    add!("spotify.artist", SPOTIFY, "Исполнитель", ["включи исполнителя Queen"], after(&["включи исполнителя", "поставь исполнителя", "запусти исполнителя", "включи группу"]), |h, _| music::context("artist", &h.query));
    add!("spotify.album", SPOTIFY, "Альбом", ["включи альбом The Wall"], after(&["включи альбом", "поставь альбом", "запусти альбом"]), |h, _| music::context("album", &h.query));
    add!("spotify.playlist", SPOTIFY, "Плейлист", ["включи плейлист для бега"], after(&["включи плейлист", "поставь плейлист", "запусти плейлист"]), |h, _| music::context("playlist", &h.query));
    add!("spotify.queue", SPOTIFY, "В очередь", ["добавь в очередь Believer"], after(&["добавь в очередь", "закинь в очередь", "поставь следующим"]), |h, _| music::queue(&h.query));
    add!("spotify.device.switch", SPOTIFY, "Играть на другом устройстве", ["переключи на устройство телефон"], after(&["переключи на устройство", "смени устройство", "переключи музыку на"]), |h, _| music::switch_device(&h.query));
    add!("spotify.devices", SPOTIFY, "Список устройств", ["какие устройства"], phrases(&["какие устройства", "список устройств", "где можно играть"]), |_, _| music::devices());
    add!("spotify.history", SPOTIFY, "Что я слушал", ["что я слушал"], phrases(&["что я слушал", "история прослушивания", "недавние треки", "последние треки"]), |_, _| music::history());
    add!("spotify.search.track", SPOTIFY, "Найти трек", ["найди трек Believer"], after(&["найди трек", "поищи трек", "найди песню", "поищи песню"]), |h, _| music::search("track", &h.query));
    add!("spotify.search.artist", SPOTIFY, "Найти исполнителя", ["найди исполнителя Imagine Dragons"], after(&["найди исполнителя", "поищи исполнителя", "найди группу"]), |h, _| music::search("artist", &h.query));

    add!("time", SYS, "Который час", ["который час", "сколько времени"],
        when(|t| words(t) <= 3 && has(t, &["сколько времени", "который час", "сколько время"]) || matches!(t, "время" | "точное время")), |_, _| {
            let n = reminders::now();
            say(format!("Сейчас {:02}:{:02}", n.hour(), n.minute()))
        });
    add!("date", SYS, "Какое число", ["какое сегодня число", "какой день"],
        when(|t| words(t) <= 4 && has(t, &["какое число", "какое сегодня число", "какой день", "какой сегодня день", "какая дата", "какая сегодня дата", "сегодня число"]) || t == "дата"), |_, _| say(format!("Сегодня {}", date_text(reminders::now().date()))));

    add!("volume.up", SYS, "Громче", ["громче"], when(|t| !is_question(t) && has(t, &["громче", "прибавь звук", "увеличь громкость", "прибавь громкость", "увеличь звук"])), |_, _| volume(|v| v + 10));
    add!("volume.down", SYS, "Тише", ["тише"], when(|t| !is_question(t) && has(t, &["тише", "убавь звук", "уменьши громкость", "убавь громкость", "уменьши звук"])), |_, _| volume(|v| v - 10));
    add!("volume.mute", SYS, "Без звука", ["без звука"], when(|t| !is_question(t) && (has(t, &["без звука", "выключи звук", "включи звук", "заглуши"]) || word(t, &["мут"]))), |_, _| {
        win::press(&[win::vk::MUTE]);
        core::note("Переключил звук");
        Ok(())
    });

    add!("screenshot", SYS, "Скриншот", ["скриншот"], when(|t| !is_question(t) && has(t, &["скриншот", "снимок экрана"])), |_, _| {
        let p = win::screenshot()?;
        core::note(&format!("Сохранил на рабочий стол: {}", p.file_name().unwrap_or_default().to_string_lossy()));
        tts::speak("Скриншот на рабочем столе");
        Ok(())
    });
    add!("desktop.show", SYS, "Свернуть все окна", ["сверни окна"], phrases(&["свернуть все", "покажи рабочий стол", "сверни окна", "сверни все"]), |_, _| {
        win::press(&[win::vk::LWIN, win::vk::D]);
        core::note("Свернул окна");
        Ok(())
    });

    macro_rules! target {
        ($id:expr, $title:expr, $target:expr, $ex:expr, $keys:expr, $words:expr) => {
            add!($id, OPEN, $title, [$ex], when(|t| wants_open(t) && (has(t, $keys) || word(t, $words))), |_, _| open($target, $title))
        };
    }
    target!("open.youtube", "YouTube", "https://youtube.com", "открой ютуб", &["ютуб", "ютюб", "youtube"], &[]);
    target!("open.vk", "ВКонтакте", "https://vk.com", "открой вк", &["вконтакте"], &["вк"]);
    add!("open.telegram", OPEN, "Телеграм", ["открой телеграм"], when(|t| wants_open(t) && has(t, &["телеграм", "telegram"])), |_, _| {
        // Нет программы — открываем сайт.
        open(if win::open("tg://") { return say("Открываю Телеграм") } else { "https://web.telegram.org" }, "Телеграм")
    });
    target!("open.github", "GitHub", "https://github.com", "открой гитхаб", &["гитхаб", "github"], &[]);
    target!("open.mail", "Почта", "https://mail.google.com", "открой почту", &["почта", "почту", "gmail", "джимейл"], &[]);
    target!("open.google", "Google", "https://google.com", "открой гугл", &["гугл", "google"], &[]);
    add!("open.yandexmusic", OPEN, "Яндекс Музыка", ["открой яндекс музыку"], when(|t| wants_open(t) && has(t, &["яндекс музык"])), |_, _| {
        if !win::open("yandexmusic://") {
            win::open("https://music.yandex.ru");
        }
        say("Открываю Яндекс Музыку")
    });
    target!("open.yandex", "Яндекс", "https://ya.ru", "открой яндекс", &["яндекс"], &[]);
    target!("open.kinopoisk", "Кинопоиск", "https://kinopoisk.ru", "открой кинопоиск", &["кинопоиск"], &[]);
    target!("open.ozon", "Ozon", "https://ozon.ru", "открой озон", &["озон", "ozon"], &[]);
    target!("open.wb", "Wildberries", "https://wildberries.ru", "открой вайлдберриз", &["wildberries", "вайлдберриз", "вайлдберис", "валдберис"], &["вб"]);
    target!("open.avito", "Авито", "https://avito.ru", "открой авито", &["авито"], &[]);
    target!("open.tiktok", "TikTok", "https://tiktok.com", "открой тикток", &["тикток", "tiktok"], &[]);
    target!("open.instagram", "Instagram", "https://instagram.com", "открой инстаграм", &["инстаграм", "instagram"], &[]);
    target!("open.twitter", "Twitter", "https://twitter.com", "открой твиттер", &["твиттер", "twitter"], &["икс"]);
    target!("app.notepad", "Блокнот", "notepad.exe", "открой блокнот", &["блокнот", "notepad"], &[]);
    target!("app.calc", "Калькулятор", "calc.exe", "калькулятор", &["калькулят"], &[]);
    target!("app.explorer", "Проводник", "explorer.exe", "проводник", &["проводник"], &[]);
    target!("app.taskmgr", "Диспетчер задач", "taskmgr.exe", "диспетчер задач", &["диспетчер задач"], &[]);
    target!("app.cmd", "Терминал", "cmd.exe", "терминал", &["командную строку", "командная строка", "терминал"], &["cmd"]);
    target!("app.spotify", "Spotify", "spotify:", "открой спотифай", &["спотифай", "spotify"], &[]);
    target!("app.discord", "Discord", "discord:", "открой дискорд", &["дискорд", "discord"], &[]);
    target!("app.dota", "Dota 2", "steam://rungameid/570", "запусти доту", &["dota"], &["доту", "дота"]);
    target!("app.cs2", "Counter-Strike 2", "steam://rungameid/730", "запусти кс", &["контр страйк", "контр-страйк", "counter strike"], &["кс", "cs"]);
    target!("app.steam", "Steam", "steam://open/main", "открой стим", &["steam"], &["стим"]);
    target!("open.browser", "Браузер", "https://www.google.com", "открой браузер", &["браузер"], &[]);

    macro_rules! folder {
        ($id:expr, $title:expr, $f:expr, $ex:expr, $keys:expr) => {
            add!($id, OPEN, $title, [$ex], when(|t| wants_open(t) && has(t, $keys)), |_, _| {
                let p = win::folder($f).ok_or_else(|| anyhow!("папка не найдена"))?;
                open(&p.to_string_lossy(), $title)
            })
        };
    }
    folder!("folder.downloads", "Загрузки", win::Folder::Downloads, "открой загрузки", &["загрузки"]);
    folder!("folder.docs", "Документы", win::Folder::Documents, "открой документы", &["документы"]);
    folder!("folder.desktop", "Рабочий стол", win::Folder::Desktop, "открой папку рабочий стол", &["рабочий стол"]);
    folder!("folder.pictures", "Картинки", win::Folder::Pictures, "открой картинки", &["картинки", "изображения"]);
    folder!("folder.video", "Видео", win::Folder::Videos, "открой папку видео", &["папку видео", "видеозаписи"]);
    folder!("folder.music", "Музыка", win::Folder::Music, "открой папку музыка", &["папку музык", "музыкальную папку", "папку с музыкой"]);

    add!("lock", SYS, "Заблокировать", ["заблокируй компьютер"], when(|t| starts(t, &["заблокируй", "блокировка"])), |_, _| {
        win::lock();
        core::note("Заблокировал");
        Ok(())
    });
    add!("power.cancel", SYS, "Отменить выключение", ["отмени выключение"], phrases(&["отмена выключения", "стоп выключение", "отмени выключение", "отмени перезагрузку"]), |_, _| {
        win::shutdown(&["/a"]);
        say("Отменил")
    });
    add!("power.sleep", SYS, "Сон, с подтверждением", ["спящий режим"],
        when(|t| !is_question(t) && (has(t, &["спящий режим", "усыпи компьютер", "компьютер в сон"]) || matches!(t, "спать" | "сон" | "иди спать" | "усни"))),
        |_, _| request("Перевести компьютер в сон".into(), || { core::note("Ухожу в сон"); win::sleep(); Ok(()) }));
    add!("power.reboot", SYS, "Перезагрузка, с подтверждением", ["перезагрузи компьютер"], when(|t| !is_question(t) && (has(t, &["перезагрузи", "перезагрузк"]) || word(t, &["ребут"]))),
        |_, _| request("Перезагрузить компьютер".into(), || { win::shutdown(&["/r", "/t", "5"]); say("Перезагружаю через 5 секунд") }));
    add!("power.off", SYS, "Выключение, с подтверждением", ["выключи компьютер"], when(|t| !is_question(t) && has(t, &["выключи компьютер", "выключить компьютер", "выключи комп", "шатдаун", "выключи пк"])),
        |_, _| request("Выключить компьютер".into(), || { win::shutdown(&["/s", "/t", "5"]); say("Выключаю через 5 секунд") }));

    add!("track", MUSIC, "Включить песню", ["включи Believer", "хочу послушать Queen"],
        Box::new(|t, _| {
            let q = ["хочу послушать ", "включи песню ", "включи трек ", "поставь песню ", "включи ", "поставь ", "запусти ", "вруби ", "врубай "].iter().find_map(|p| t.strip_prefix(p))?;
            Some(Hit { query: q.trim().into(), ..hit(t) })
        }), |h, _| music::track(&h.query));

    v.push(Command {
        id: "llm.fallback", category: ASKING, title: "", examples: &[],
        find: Box::new(|t, env| (env.answer_all && words(t) >= 2).then(|| hit(t))),
        run: Box::new(|_, raw| core::ask(raw)),
    });
    v
}

/// «3 команды» — для подписи на экране.
pub fn count_text(n: usize) -> String {
    plural(n as i64, "команда", "команды", "команд")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::for_commands;

    fn id(s: &str) -> &'static str {
        let env = Env { telegram: true, contacts: vec!["Мама".into(), "Петя Иванов".into(), "Петя".into()], answer_all: true };
        resolve(&for_commands(s), &env).map_or("-", |x| x.0.id)
    }

    /// Каждый пример на экране «Команды» обязан попадать в свою команду.
    #[test]
    fn examples_work() {
        for c in ALL.iter() {
            for e in c.examples {
                assert_eq!(id(e), c.id, "«{e}»");
            }
        }
    }

    #[test]
    fn questions_go_to_the_brain() {
        for q in [
            "Кто придумал ютуб?", "Сколько времени варить яйца?", "Посоветуй кино на вечер", "Что такое Яндекс?", "Сколько осталось до Нового года?",
            "Какой цвет получится, если смешать синий и жёлтый?", "Как открыть документы на телефоне?", "Сколько живут кошки?", "Напиши стих про кота",
            "Переведи на английский слово дом", "Почему выключили компьютер Сталина", "Я сегодня видел смешное видео про котов", "Мне нужны документы для визы какие взять",
        ] {
            assert!(matches!(id(q), "ask" | "llm.fallback"), "«{q}» → {}", id(q));
        }
    }

    #[test]
    fn tricky() {
        for (s, want) in [
            ("Скажи, который час", "time"), ("Скажи Пете, что я опоздаю", "telegram.send"), ("Напиши маме: скоро буду", "telegram.send"),
            ("Включи YouTube.", "open.youtube"), ("Выключи музыку", "music.pause"), ("Выключи свет, пожалуйста", "light.off"),
            ("Разбуди меня в семь тридцать", "alarm.set"), ("Напомни через полчаса выключить духовку", "reminder.set"), ("Синий", "light.color"),
            ("Красноярск", "-"), ("Громкость сорок", "music.volume.set"), ("Погода в Москве завтра", "weather"), ("Включи Imagine Dragons", "track"),
            ("Замолчи", "tts.stop"), ("Включи видео про котов", "track"), ("Поставь таймер на пять минут", "timer.set"), ("Напомни в 9 отменить будильник", "reminder.set"),
        ] {
            assert_eq!(id(s), want, "«{s}»");
        }
    }

    #[test]
    fn movie_pick() {
        let v = serde_json::json!({"results":[{"duration":120,"video_url":"https://rutube.ru/video/a/","title":"Трейлер"},{"duration":7200,"video_url":"https://rutube.ru/video/b/","title":"Матрица"}]});
        assert_eq!(pick_movie(&v).unwrap().1, "Матрица");
    }
}
