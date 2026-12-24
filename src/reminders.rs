//! Таймеры, будильники, напоминания. Живут в настройках и переживают перезапуск.

use crate::text::{plural, re};
use crate::{audio, core, log, settings, tts};
use chrono::{Duration, Local, NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
pub struct Reminder {
    #[serde(default)]
    pub id: String,
    pub kind: String,
    #[serde(with = "due")]
    pub due: NaiveDateTime,
    #[serde(default)]
    pub text: String,
}

/// Старая версия писала дату то со смещением, то без — читаем оба вида.
mod due {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &NaiveDateTime, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.format("%Y-%m-%dT%H:%M:%S").to_string())
    }
    pub fn deserialize<'d, D: Deserializer<'d>>(d: D) -> Result<NaiveDateTime, D::Error> {
        let s = String::deserialize(d)?;
        chrono::DateTime::parse_from_rfc3339(&s)
            .map(|t| t.with_timezone(&Local).naive_local())
            .or_else(|_| NaiveDateTime::parse_from_str(&s, "%Y-%m-%dT%H:%M:%S%.f"))
            .map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------- разбор времени

pub fn parse_duration(t: &str) -> Option<Duration> {
    let sum = |r: &regex::Regex| {
        r.captures_iter(t).filter_map(|c| c[1].parse::<i64>().ok()).fold(None, |a: Option<i64>, n| Some(a.unwrap_or(0).saturating_add(n)))
    };
    let h = sum(re!(r"(\d+)\s*(?:часа|часов|час)\b"));
    let m = sum(re!(r"(\d+)\s*(?:минуты|минуту|минут|мин)\b"));
    let s = sum(re!(r"(\d+)\s*(?:секунды|секунду|секунд|сек)\b"));
    let mut total = h.unwrap_or(0).saturating_mul(3600)
        .saturating_add(m.unwrap_or(0).saturating_mul(60))
        .saturating_add(s.unwrap_or(0));
    if h.is_none() && m.is_none() && s.is_none() {
        for (r, sec) in [
            (re!(r"\bполчаса\b"), 1800),
            (re!(r"\bполтора часа\b"), 5400),
            (re!(r"\bполторы минуты\b"), 90),
            (re!(r"\b(на|через) минуту\b"), 60),
            (re!(r"\b(на|через) час\b"), 3600),
        ] {
            if r.is_match(t) {
                total = sec;
                break;
            }
        }
    } else if re!(r"\bс половиной\b").is_match(t) {
        total += if h.is_some() && m.is_none() { 1800 } else if m.is_some() && s.is_none() { 30 } else { 0 };
    }
    (total > 0 && total < 366 * 86400).then(|| Duration::seconds(total))
}

/// «в 7 30», «на 8 утра», «в 21:15» — ближайшее будущее.
pub fn parse_clock(t: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    let c = re!(r"(?:\bв|\bна|\bк)\s+(\d{1,2})(?:\s*[: ]\s*(\d{1,2})\b)?(?:\s*(?:часов|часа|час)\b)?(?:\s*(утра|дня|вечера|ночи))?")
        .captures(t)
        .or_else(|| re!(r"\b(\d{1,2})\s*[: ]\s*(\d{2})\b(?:\s*(?:часов|часа|час)\b)?(?:\s*(утра|дня|вечера|ночи))?").captures(t))?;
    let mut hour: u32 = c[1].parse().ok()?;
    let minute: u32 = c.get(2).map_or(Some(0), |m| m.as_str().parse().ok())?;
    match c.get(3).map_or("", |m| m.as_str()) {
        "вечера" | "дня" if hour < 12 => hour += 12,
        "ночи" if hour == 12 => hour = 0,
        _ => {}
    }
    let mut due = now.date().and_time(NaiveTime::from_hms_opt(hour, minute, 0)?);
    if t.contains("завтра") || due <= now {
        due += Duration::days(1);
    }
    Some(due)
}

/// «напомни через 10 минут позвонить маме» → когда и что.
pub fn parse_reminder(t: &str, now: NaiveDateTime) -> Option<(NaiveDateTime, String)> {
    let body = re!(r"^напомни(\s+мне)?\s*").replace(t, "").into_owned();
    let (due, text) = if let Some((span, rest)) = take_duration(&body) {
        (now + span, rest)
    } else {
        let due = parse_clock(&body, now)?;
        let rest = re!(r"(завтра\s+)?(\bв|\bна|\bк)?\s*\b\d{1,2}(\s*[: ]\s*\d{1,2})?\b(\s*(часов|часа|час)\b)?(\s*(утра|дня|вечера|ночи)\b)?")
            .replace(&body, " ").replace("завтра", " ");
        (due, rest)
    };
    let text = re!(r"^\s*(о том что|о том чтобы|что|чтобы|про|о)\s+").replace(&text, "").into_owned();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some((due, if text.is_empty() { "ты просил напомнить".into() } else { text }))
}

fn take_duration(body: &str) -> Option<(Duration, String)> {
    const W: &[&str] = &[
        "час", "часа", "часов", "минут", "минуты", "минуту", "мин", "секунд", "секунды", "секунду",
        "сек", "и", "с", "половиной", "полчаса", "полтора", "полторы",
    ];
    let words: Vec<&str> = body.split_whitespace().collect();
    let at = words.iter().position(|w| *w == "через")?;
    let mut end = at + 1;
    while end < words.len() && (words[end].starts_with(|c: char| c.is_ascii_digit()) || W.contains(&words[end])) {
        end += 1;
    }
    while end > at + 1 && matches!(words[end - 1], "и" | "с") {
        end -= 1;
    }
    let span = parse_duration(&words[at..end].join(" "))?;
    Some((span, [&words[..at], &words[end..]].concat().join(" ")))
}

/// `acc` — винительный падеж: «на 1 минуту».
pub fn describe(d: Duration, acc: bool) -> String {
    let s = d.num_seconds().max(0);
    let mut parts = vec![];
    if s >= 3600 {
        parts.push(plural(s / 3600, "час", "часа", "часов"));
    }
    if s / 60 % 60 > 0 {
        parts.push(plural(s / 60 % 60, if acc { "минуту" } else { "минута" }, "минуты", "минут"));
    }
    if s % 60 > 0 && s < 600 {
        parts.push(plural(s % 60, if acc { "секунду" } else { "секунда" }, "секунды", "секунд"));
    }
    if parts.is_empty() { "меньше секунды".into() } else { parts.join(" ") }
}

// ---------------------------------------------------------------- хранение и срабатывание

pub fn now() -> NaiveDateTime {
    Local::now().naive_local()
}

pub fn all() -> Vec<Reminder> {
    let mut v = settings::get().reminders;
    v.sort_by_key(|r| r.due);
    v
}

pub fn add(kind: &str, due: NaiveDateTime, text: String) {
    static N: AtomicU64 = AtomicU64::new(0);
    let id = format!("{:x}{:x}", Local::now().timestamp_micros(), N.fetch_add(1, Ordering::Relaxed));
    settings::update(|s| s.reminders.push(Reminder { id, kind: kind.into(), due, text }));
}

pub fn cancel(kind: Option<&str>) -> usize {
    settings::update(|s| {
        let before = s.reminders.len();
        s.reminders.retain(|r| kind.is_some_and(|k| r.kind != k));
        before - s.reminders.len()
    })
}

pub fn start() {
    std::thread::spawn(|| loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let t = now();
        if !settings::with(|s| s.reminders.iter().any(|r| r.due <= t)) {
            continue;
        }
        let due = settings::update(|s| {
            let (due, rest) = s.reminders.drain(..).partition(|r| r.due <= t);
            s.reminders = rest;
            due as Vec<Reminder>
        });
        for r in due {
            fire(&r, t - r.due > Duration::minutes(2));
        }
    });
}

fn fire(r: &Reminder, missed: bool) {
    let hm = r.due.format("%H:%M");
    let (title, text) = match (r.kind.as_str(), missed) {
        ("timer", true) => ("Таймер", format!("Пока Vibe был выключен, сработал таймер: {}", r.text)),
        ("timer", false) => ("Таймер", format!("Время вышло: {}", r.text)),
        ("alarm", true) => ("Будильник", format!("Пропущен будильник на {hm}")),
        ("alarm", false) => {
            let n = now();
            ("Будильник", format!("Подъём! Сейчас {:02}:{:02}", n.hour(), n.minute()))
        }
        (_, true) => ("Напоминание", format!("Пропущенное напоминание ({hm}): {}", r.text)),
        (_, false) => ("Напоминание", format!("Напоминаю: {}", r.text)),
    };
    log::command(&format!("⏰ {text}"));
    core::feed(core::Kind::Bot, &format!("⏰ {text}"));
    core::notify(&format!("⏰ {title}"), &text, true);
    if !missed {
        ring(if r.kind == "alarm" { 60 } else { 4 });
    }
    tts::speak(&text);
}

static RING: AtomicU64 = AtomicU64::new(0);
static RINGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn ring(seconds: u64) {
    let me = RING.fetch_add(1, Ordering::SeqCst) + 1;
    RINGING.store(true, Ordering::SeqCst);
    std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        while std::time::Instant::now() < end && RING.load(Ordering::SeqCst) == me {
            // Пока ассистент говорит, не пищим поверх него.
            if !tts::is_speaking() {
                audio::beep();
            }
            std::thread::sleep(std::time::Duration::from_millis(2200));
        }
        if RING.load(Ordering::SeqCst) == me {
            RINGING.store(false, Ordering::SeqCst);
        }
    });
}

pub fn is_ringing() -> bool {
    RINGING.load(Ordering::SeqCst)
}

pub fn stop_ringing() {
    RING.fetch_add(1, Ordering::SeqCst);
    RINGING.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::for_commands as f;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn durations() {
        let d = |s: &str| parse_duration(&f(s)).map(|d| d.num_seconds());
        assert_eq!(d("таймер на пять минут"), Some(300));
        assert_eq!(d("засеки полчаса"), Some(1800));
        assert_eq!(d("таймер на 1 час 20 минут"), Some(4800));
        assert_eq!(d("таймер на 2 минуты с половиной"), Some(150));
        assert_eq!(d("таймер на минуту"), Some(60));
        assert_eq!(d("таймер"), None);
    }

    #[test]
    fn clocks() {
        let n = at("2026-12-24 12:00");
        let c = |s: &str| parse_clock(&f(s), n).map(|d| d.format("%d %H:%M").to_string());
        assert_eq!(c("будильник на 7 30").as_deref(), Some("25 07:30"));
        assert_eq!(c("Разбуди меня в 7:30").as_deref(), Some("25 07:30"));
        assert_eq!(c("разбуди меня в восемь вечера").as_deref(), Some("24 20:00"));
        assert_eq!(c("разбуди завтра в 21:15").as_deref(), Some("25 21:15"));
        assert_eq!(c("будильник на 99"), None);
    }

    #[test]
    fn reminders() {
        let n = at("2026-12-24 12:00");
        let r = |s: &str| parse_reminder(&f(s), n).map(|(d, t)| (d.format("%d %H:%M").to_string(), t)).unwrap();
        assert_eq!(r("Напомни через десять минут позвонить маме."), ("24 12:10".into(), "позвонить маме".into()));
        assert_eq!(r("напомни мне в 18:30 купить хлеб"), ("24 18:30".into(), "купить хлеб".into()));
        assert_eq!(r("напомни завтра в 9 утра что надо выйти"), ("25 09:00".into(), "надо выйти".into()));
        assert_eq!(r("напомни через полчаса выключить духовку"), ("24 12:30".into(), "выключить духовку".into()));
    }

    #[test]
    fn reads_old_dates() {
        let r: Reminder = serde_json::from_str(r#"{"Id":"a","Kind":"timer","Due":"2026-12-24T12:00:00.1234567","Text":"x"}"#).unwrap();
        assert_eq!(r.due.hour(), 12);
        assert!(serde_json::from_str::<Reminder>(r#"{"Id":"a","Kind":"timer","Due":"2026-12-24T12:00:00.1234567+03:00","Text":"x"}"#).is_ok());
    }
}
