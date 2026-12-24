//! Музыка. Подключён Spotify — управляем им (хоть на телефоне, хоть на колонке).
//! Нет — системным медиасеансом Windows: Яндекс Музыка, браузер, любой плеер.

use crate::win::{self, vk, Media};
use crate::{core, settings};
use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const REDIRECT: &str = "http://127.0.0.1:5000/callback";
const SCOPES: &str = "user-read-playback-state user-modify-playback-state user-read-currently-playing user-read-recently-played user-library-read user-library-modify";

/// Токен доступа и когда он протухнет.
static TOKEN: Mutex<Option<(String, Instant)>> = Mutex::new(None);

pub fn connected() -> bool {
    settings::with(|s| s.has_spotify_keys() && !s.spotify_refresh_token.is_empty())
}

fn say(t: impl AsRef<str>) -> Result<()> {
    core::say(t.as_ref());
    Ok(())
}

// ---------------------------------------------------------------- вход

fn exchange(form: &[(&str, &str)]) -> Result<()> {
    let (id, secret) = settings::with(|s| (s.spotify_client_id.trim().to_string(), s.spotify_client_secret.trim().to_string()));
    let mut r = crate::net::http()
        .post("https://accounts.spotify.com/api/token")
        .header("Authorization", format!("Basic {}", B64.encode(format!("{id}:{secret}"))))
        .send_form(form.iter().copied())
        .context("нет связи со Spotify")?;
    let status = r.status().as_u16();
    let v: Value = r.body_mut().read_json().context("Spotify ответил странно")?;
    let Some(t) = v["access_token"].as_str() else {
        // Доступ отозвали (сменили пароль, отвязали приложение) — нужен новый вход.
        if status == 400 && v["error"] == "invalid_grant" {
            forget();
            bail!("Spotify просит войти заново: Настройки, раздел «Музыка»");
        }
        bail!("Spotify: {}", v["error_description"].as_str().or(v["error"].as_str()).unwrap_or("не пустил"));
    };
    let life = v["expires_in"].as_u64().unwrap_or(3600).saturating_sub(60);
    *TOKEN.lock().unwrap() = Some((t.to_string(), Instant::now() + Duration::from_secs(life)));
    if let Some(r) = v["refresh_token"].as_str().filter(|r| !r.is_empty()) {
        if settings::with(|s| s.spotify_refresh_token != r) {
            settings::update(|s| s.spotify_refresh_token = r.into());
        }
    }
    Ok(())
}

pub fn restore() {
    if connected() {
        std::thread::spawn(|| {
            if let Err(e) = token() {
                crate::log::error(&format!("Spotify: {e:#}"));
            }
        });
    }
}

pub fn forget() {
    *TOKEN.lock().unwrap() = None;
    settings::update(|s| s.spotify_refresh_token.clear());
}

fn token() -> Result<String> {
    if let Some((t, until)) = &*TOKEN.lock().unwrap() {
        if Instant::now() < *until {
            return Ok(t.clone());
        }
    }
    let r = settings::with(|s| s.spotify_refresh_token.clone());
    exchange(&[("grant_type", "refresh_token"), ("refresh_token", &r)])?;
    TOKEN.lock().unwrap().as_ref().map(|t| t.0.clone()).ok_or_else(|| anyhow!("Spotify не дал доступ"))
}

/// Открывает страницу входа и ждёт ответа до двух минут.
pub fn login() -> Result<()> {
    let id = settings::with(|s| if s.has_spotify_keys() { Some(s.spotify_client_id.clone()) } else { None })
        .ok_or_else(|| anyhow!("сначала впиши Client ID и Client Secret"))?;
    let l = std::net::TcpListener::bind("127.0.0.1:5000").context("порт 5000 занят другой программой")?;
    l.set_nonblocking(true)?;
    // Метка защищает от подсунутого чужой страницей ответа.
    let state: String = settings_nonce();
    win::open(&format!(
        "https://accounts.spotify.com/authorize?client_id={id}&response_type=code&redirect_uri={}&scope={}&state={state}",
        urlencoding::encode(REDIRECT), urlencoding::encode(SCOPES)
    ));
    let end = Instant::now() + Duration::from_secs(120);
    let code = loop {
        if Instant::now() > end {
            bail!("не дождался входа, попробуй ещё раз");
        }
        let Ok((mut c, _)) = l.accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        c.set_nonblocking(false)?;
        c.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut line = String::new();
        if BufReader::new(&c).read_line(&mut line).is_err() {
            continue;
        }
        let q = callback(&line);
        let ok = q.as_ref().is_some_and(|q| q.0.is_some() && q.1 == state);
        let msg = if ok { "Готово, Spotify подключён. Вкладку можно закрыть." } else { "Не получилось. Вернись в Vibe и попробуй ещё раз." };
        let html = format!("<!doctype html><meta charset=utf-8><body style='font:600 28px system-ui;background:#12343B;color:#fff;display:grid;place-items:center;height:100vh;margin:0'>{msg}");
        let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len());
        match q {
            Some((Some(code), s)) if s == state => break code,
            Some((None, s)) if s == state => bail!("доступ отклонён в Spotify"),
            _ => {}
        }
    };
    exchange(&[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", REDIRECT)])
}

fn settings_nonce() -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0).to_le_bytes());
    // Случайность берём у стандартной библиотеки: ключи её хэш-таблиц случайны.
    use std::hash::{BuildHasher, Hasher};
    for _ in 0..4 {
        h.update(std::collections::hash_map::RandomState::new().build_hasher().finish().to_le_bytes());
    }
    h.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// «GET /callback?code=…&state=… HTTP/1.1» → (код, метка).
fn callback(line: &str) -> Option<(Option<String>, String)> {
    let q = line.split(' ').nth(1)?.strip_prefix("/callback?")?;
    let get = |k: &str| q.split('&').find_map(|p| p.strip_prefix(k)?.strip_prefix('=')).and_then(|v| urlencoding::decode(v).ok()).map(|v| v.into_owned());
    Some((get("code"), get("state").unwrap_or_default()))
}

// ---------------------------------------------------------------- запросы

fn api(method: &str, path: &str, body: Option<Value>) -> Result<Value> {
    let req = ureq::http::Request::builder()
        .method(method)
        .uri(format!("https://api.spotify.com/v1{path}"))
        .header("Authorization", format!("Bearer {}", token()?))
        .header("Content-Type", "application/json")
        .body(body.map(|b| b.to_string()).unwrap_or_default())?;
    let mut r = crate::net::http().run(req).context("нет связи со Spotify")?;
    let s = r.status().as_u16();
    let v: Value = r.body_mut().read_to_string().ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    match s {
        200..=299 => Ok(v),
        404 if path.starts_with("/me/player") => bail!("Spotify не видит плеера. Открой Spotify и включи любой трек"),
        401 => {
            *TOKEN.lock().unwrap() = None;
            bail!("Spotify: доступ устарел, повтори команду")
        }
        403 if v["error"]["reason"] == "PREMIUM_REQUIRED" => bail!("Spotify разрешает управление только с подпиской Premium"),
        429 => bail!("Spotify просит подождать, слишком много запросов"),
        _ => bail!("Spotify: {}", v["error"]["message"].as_str().unwrap_or("ошибка")),
    }
}

fn find(kind: &str, q: &str) -> Result<Option<Value>> {
    let v = api("GET", &format!("/search?type={kind}&limit=5&q={}", urlencoding::encode(q)), None)?;
    Ok(v[format!("{kind}s")]["items"].as_array().and_then(|a| a.iter().find(|x| !x.is_null()).cloned()))
}

fn name(v: &Value) -> String {
    let n = v["name"].as_str().unwrap_or("");
    let a: Vec<&str> = v["artists"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str()).collect();
    if a.is_empty() { n.into() } else { format!("{n} — {}", a.join(", ")) }
}

fn need() -> Result<()> {
    if !connected() {
        bail!("для этого нужен Spotify: подключи его в настройках");
    }
    Ok(())
}

// ---------------------------------------------------------------- команды

fn control(m: Media, method: &str, path: &str, key: u16, done: &str) -> Result<()> {
    if connected() {
        api(method, path, None)?;
    } else if !win::media(m) {
        win::press(&[key]);
    }
    // Коротко и без голоса: музыка и так отвечает сама.
    core::note(done);
    Ok(())
}

pub fn play() -> Result<()> {
    control(Media::Play, "PUT", "/me/player/play", vk::MEDIA_PLAY, "Играю")
}
pub fn pause() -> Result<()> {
    control(Media::Pause, "PUT", "/me/player/pause", vk::MEDIA_PLAY, "Пауза")
}
pub fn next() -> Result<()> {
    control(Media::Next, "POST", "/me/player/next", vk::MEDIA_NEXT, "Следующий")
}
pub fn previous() -> Result<()> {
    control(Media::Previous, "POST", "/me/player/previous", vk::MEDIA_PREV, "Предыдущий")
}
pub fn toggle() -> Result<()> {
    let playing = connected() && api("GET", "/me/player", None)?["is_playing"] == true;
    control(Media::Toggle, "PUT", if playing { "/me/player/pause" } else { "/me/player/play" }, vk::MEDIA_PLAY, "Переключил")
}

fn clock(s: i64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

fn current() -> Result<Option<win::Playing>> {
    if let Some(p) = win::now_playing() {
        return Ok(Some(p));
    }
    if !connected() {
        return Ok(None);
    }
    let v = api("GET", "/me/player", None)?;
    let t = &v["item"];
    Ok(t["name"].as_str().map(|n| win::Playing {
        title: n.into(),
        artist: name(t).split_once(" — ").map_or(String::new(), |x| x.1.into()),
        app: "Spotify".into(),
        position: v["progress_ms"].as_i64().unwrap_or(0) / 1000,
        duration: t["duration_ms"].as_i64().unwrap_or(0) / 1000,
    }))
}

pub fn now() -> Result<()> {
    match current()? {
        Some(p) if p.artist.is_empty() => say(format!("Играет {}", p.title)),
        Some(p) => say(format!("Играет {}, {}", p.artist, p.title)),
        None => say("Сейчас ничего не играет"),
    }
}

pub fn progress() -> Result<()> {
    match current()? {
        Some(p) if p.duration > 0 => say(format!("Осталось {} из {}", clock((p.duration - p.position).max(0)), clock(p.duration))),
        Some(_) => say("Плеер не говорит, сколько осталось"),
        None => say("Ничего не играет"),
    }
}

pub fn volume(f: impl FnOnce(i64) -> i64) -> Result<()> {
    need()?;
    let now = api("GET", "/me/player", None)?["device"]["volume_percent"].as_i64().unwrap_or(50);
    let v = f(now).clamp(0, 100);
    api("PUT", &format!("/me/player/volume?volume_percent={v}"), None)?;
    say(format!("Громкость музыки {v}%"))
}

pub fn shuffle(on: bool) -> Result<()> {
    need()?;
    api("PUT", &format!("/me/player/shuffle?state={on}"), None)?;
    say(if on { "Перемешал" } else { "Играю по порядку" })
}

pub fn repeat(mode: &str) -> Result<()> {
    need()?;
    api("PUT", &format!("/me/player/repeat?state={mode}"), None)?;
    say(match mode { "track" => "Повторяю трек", "context" => "Повторяю плейлист", _ => "Повтор выключен" })
}

pub fn like(on: bool) -> Result<()> {
    need()?;
    let v = api("GET", "/me/player", None)?;
    let t = &v["item"];
    let Some(id) = t["id"].as_str() else { return say("Ничего не играет") };
    let m = if on { "PUT" } else { "DELETE" };
    // Новый общий адрес библиотеки; у старых приложений Spotify ещё живёт прежний.
    let uri = format!("/me/library?uris={}", urlencoding::encode(&format!("spotify:track:{id}")));
    api(m, &uri, None).or_else(|_| api(m, &format!("/me/tracks?ids={id}"), None))?;
    say(if on { format!("Лайк: {}", name(t)) } else { "Лайк убрал".into() })
}

pub fn context(kind: &str, q: &str) -> Result<()> {
    need()?;
    if q.is_empty() {
        return say("Скажи название");
    }
    let Some(x) = find(kind, q)? else { return say(format!("Не нашёл «{q}»")) };
    api("PUT", "/me/player/play", Some(json!({"context_uri": x["uri"]})))?;
    say(format!("Включаю: {}", name(&x)))
}

pub fn track(q: &str) -> Result<()> {
    if !connected() {
        win::open(&format!("https://music.yandex.ru/search?text={}", urlencoding::encode(q)));
        return say(format!("Ищу «{q}» в Яндекс Музыке"));
    }
    let Some(x) = find("track", q)? else { return say(format!("Не нашёл «{q}»")) };
    api("PUT", "/me/player/play", Some(json!({"uris": [x["uri"]]})))?;
    core::note(&format!("Включаю: {}", name(&x)));
    Ok(())
}

pub fn queue(q: &str) -> Result<()> {
    need()?;
    if q.is_empty() {
        return say("Что добавить в очередь?");
    }
    let Some(x) = find("track", q)? else { return say(format!("Не нашёл «{q}»")) };
    api("POST", &format!("/me/player/queue?uri={}", urlencoding::encode(x["uri"].as_str().unwrap_or(""))), None)?;
    say(format!("В очереди: {}", name(&x)))
}

fn device_list() -> Result<Vec<Value>> {
    need()?;
    Ok(api("GET", "/me/player/devices", None)?["devices"].as_array().cloned().unwrap_or_default())
}

pub fn switch_device(q: &str) -> Result<()> {
    let kind = [("телефон", "smartphone"), ("колонк", "speaker"), ("компьютер", "computer"), ("телевизор", "tv")]
        .iter().find(|(k, _)| q.contains(k)).map(|x| x.1);
    let list = device_list()?;
    let low = |v: &Value| v.as_str().unwrap_or("").to_lowercase();
    let Some(d) = list.iter().find(|d| (!q.is_empty() && low(&d["name"]).contains(q)) || Some(low(&d["type"]).as_str()) == kind) else {
        return say("Такого устройства не вижу");
    };
    api("PUT", "/me/player", Some(json!({"device_ids": [d["id"]]})))?;
    say(format!("Переключил на {}", d["name"].as_str().unwrap_or("устройство")))
}

pub fn devices() -> Result<()> {
    let v: Vec<String> = device_list()?.iter().filter_map(|d| d["name"].as_str().map(String::from)).collect();
    if v.is_empty() { say("Устройств не вижу") } else { say(format!("Устройства: {}", v.join(", "))) }
}

pub fn history() -> Result<()> {
    need()?;
    let v = api("GET", "/me/player/recently-played?limit=5", None)?;
    let n: Vec<String> = v["items"].as_array().into_iter().flatten().map(|i| name(&i["track"])).collect();
    if n.is_empty() { say("История пуста") } else { say(format!("Последние: {}", n.join("; "))) }
}

pub fn search(kind: &str, q: &str) -> Result<()> {
    need()?;
    if q.is_empty() {
        return say("Что найти?");
    }
    match find(kind, q)? {
        Some(x) => say(format!("Нашёл: {}", name(&x))),
        None => say("Ничего не нашёл"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_line() {
        assert_eq!(callback("GET /callback?code=a%2Fb&state=x HTTP/1.1"), Some((Some("a/b".into()), "x".into())));
        assert_eq!(callback("GET /callback?error=access_denied&state=x HTTP/1.1"), Some((None, "x".into())));
        assert_eq!(callback("GET /favicon.ico HTTP/1.1"), None);
        assert_ne!(settings_nonce(), settings_nonce());
    }
}
