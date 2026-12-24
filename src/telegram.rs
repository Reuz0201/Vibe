//! Телеграм: вход по коду и отправка сообщений контактам. Сеанс хранится
//! в папке программы зашифрованным ключом пользователя Windows.

use crate::text::levenshtein;
use crate::{core, log, settings, win};
use anyhow::{anyhow, bail, Result};
use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::sender::{ConnectionParams, SenderPoolFatHandle};
use grammers_client::session::types::{DcOption, PeerAuth, PeerId, PeerRef};
use grammers_client::session::{storages::MemorySession, Session, SessionData};
use grammers_client::{tl, Client, SenderPool, SignInError};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

/// Ключ приложения Телеграма «id:hash». Его подставляет build.rs, в исходниках ключа нет.
const APP_KEY: &str = env!("VIBE_TELEGRAM_KEY");

static RT: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("tokio")
});

struct Link {
    client: Client,
    handle: SenderPoolFatHandle,
    session: Arc<MemorySession>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.handle.thin.quit();
    }
}

#[derive(Clone)]
pub struct Contact {
    pub name: String,
    username: String,
    peer: PeerRef,
}

/// Что сейчас показывать в настройках.
#[derive(Clone, PartialEq, Debug)]
pub enum Stage {
    Out,
    Working,
    NeedCode,
    /// Подсказка к облачному паролю.
    NeedPassword(String),
    In(String),
    Failed(String),
}

#[derive(Default)]
struct State {
    link: Option<Arc<Link>>,
    login: Option<LoginToken>,
    password: Option<PasswordToken>,
    contacts: Vec<Contact>,
    fetched: Option<Instant>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
static STAGE: Mutex<Stage> = Mutex::new(Stage::Out);

pub fn stage() -> Stage {
    STAGE.lock().unwrap().clone()
}

fn set(s: Stage) {
    *STAGE.lock().unwrap() = s;
    core::repaint();
}

pub fn is_logged_in() -> bool {
    matches!(stage(), Stage::In(_))
}

fn path() -> PathBuf {
    settings::data_dir().join("telegram.dat")
}

/// Вшит ли ключ в эту сборку. В публичной его нет, и каждый вписывает свой.
pub fn has_app_key() -> bool {
    !APP_KEY.is_empty()
}

fn api() -> (i32, String) {
    settings::with(|s| {
        if s.telegram_api_id > 0 && !s.telegram_api_hash.is_empty() {
            (s.telegram_api_id, s.telegram_api_hash.clone())
        } else {
            let (id, hash) = APP_KEY.split_once(':').unwrap_or_default();
            (id.parse().unwrap_or(0), hash.into())
        }
    })
}

fn proxy() -> Option<String> {
    settings::with(|s| {
        let host = s.telegram_proxy_host.trim();
        if !s.telegram_proxy_enabled || host.is_empty() || s.telegram_proxy_port == 0 {
            return None;
        }
        let user = s.telegram_proxy_user.trim();
        let auth = if user.is_empty() { String::new() } else {
            format!("{}:{}@", urlencoding::encode(user), urlencoding::encode(&s.telegram_proxy_password))
        };
        Some(format!("socks5://{auth}{host}:{}", s.telegram_proxy_port))
    })
}

fn connect(data: SessionData) -> Arc<Link> {
    let session = Arc::new(MemorySession::from(data));
    let params = ConnectionParams { device_model: "Vibe".into(), proxy_url: proxy(), ..Default::default() };
    let _g = RT.enter();
    let SenderPool { runner, handle, updates } = SenderPool::with_configuration(session.clone(), api().0, params);
    drop(updates); // входящие нам не нужны
    RT.spawn(runner.run());
    Arc::new(Link { client: Client::new(handle.clone()), handle, session })
}

fn save(l: &Link) -> Result<()> {
    let home = l.session.home_dc_id()?;
    let mut dcs: Vec<DcOption> = vec![];
    for id in 1..=5 {
        dcs.extend(l.session.dc_option(id)?);
    }
    let raw = serde_json::to_vec(&(home, dcs))?;
    std::fs::write(path(), win::protect(&raw).ok_or_else(|| anyhow!("Windows не зашифровала сеанс"))?)?;
    Ok(())
}

fn load() -> Option<SessionData> {
    let raw = win::unprotect(&std::fs::read(path()).ok()?)?;
    let (home, dcs): (i32, Vec<DcOption>) = serde_json::from_slice(&raw).ok()?;
    let mut d = SessionData { home_dc: home, ..Default::default() };
    d.dc_options.extend(dcs.into_iter().map(|o| (o.id, o)));
    Some(d)
}

fn timed<T, E: std::fmt::Display>(f: impl std::future::Future<Output = Result<T, E>>) -> Result<T> {
    RT.block_on(async { tokio::time::timeout(Duration::from_secs(40), f).await })
        .map_err(|_| anyhow!("Телеграм не отвечает. Проверь интернет или прокси в настройках"))?
        .map_err(|e| anyhow!(human(&e.to_string())))
}

fn human(e: &str) -> String {
    for (k, v) in [
        ("PHONE_NUMBER_INVALID", "номер неверный, нужен вид +79991234567"),
        ("PHONE_NUMBER_BANNED", "этот номер заблокирован в Телеграме"),
        ("PHONE_CODE_EXPIRED", "код устарел, запроси новый"),
        ("FLOOD", "слишком много попыток, подожди и попробуй позже"),
        ("API_ID_INVALID", "неверные api_id и api_hash"),
    ] {
        if e.contains(k) {
            return v.into();
        }
    }
    e.into()
}

/// Вход по сохранённому сеансу.
pub fn restore() {
    let Some(d) = load() else { return };
    set(Stage::Working);
    std::thread::spawn(move || {
        let l = connect(d);
        match timed(l.client.is_authorized()) {
            Ok(true) => finish(l),
            Ok(false) => set(Stage::Out),
            Err(e) => set(Stage::Failed(format!("{e}"))),
        }
    });
}

fn finish(l: Arc<Link>) {
    let me = timed(l.client.get_me()).map(|u| u.username().map(|n| format!("@{n}")).or(u.first_name().map(String::from)).unwrap_or_default()).unwrap_or_default();
    if let Err(e) = save(&l) {
        log::error(&format!("сеанс Телеграма не сохранён: {e}"));
    }
    {
        let mut s = STATE.lock().unwrap();
        s.link = Some(l);
        s.login = None;
        s.password = None;
        s.fetched = None;
    }
    set(Stage::In(me));
    let _ = refresh(true);
}

fn background(f: impl FnOnce() -> Result<()> + Send + 'static) {
    set(Stage::Working);
    std::thread::spawn(move || {
        if let Err(e) = f() {
            log::error(&format!("Телеграм: {e}"));
            set(Stage::Failed(e.to_string()));
        }
    });
}

pub fn request_code(phone: &str) {
    let phone: String = phone.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
    // Ключ запоминаем вместе с входом: сеанс должен пережить сборку без ключа.
    let (id, hash) = api();
    if id <= 0 || hash.is_empty() {
        return set(Stage::Failed("Сначала впиши api_id и api_hash".into()));
    }
    settings::update(|s| {
        s.telegram_phone = phone.clone();
        s.telegram_api_id = id;
        s.telegram_api_hash = hash;
    });
    background(move || {
        let l = connect(SessionData::default());
        let t = timed(l.client.request_login_code(&phone, &api().1))?;
        let mut s = STATE.lock().unwrap();
        s.link = Some(l);
        s.login = Some(t);
        drop(s);
        set(Stage::NeedCode);
        Ok(())
    });
}

fn after_sign_in(l: Arc<Link>, r: std::result::Result<(), SignInError>) -> Result<()> {
    match r {
        Ok(()) => finish(l),
        Err(SignInError::PasswordRequired(t)) => {
            let hint = t.hint().unwrap_or("").to_string();
            STATE.lock().unwrap().password = Some(t);
            set(Stage::NeedPassword(hint));
        }
        Err(SignInError::InvalidCode) => bail!("неверный код, запроси новый"),
        Err(SignInError::InvalidPassword(_)) => bail!("неверный пароль"),
        Err(SignInError::SignUpRequired) => bail!("на этот номер нет аккаунта"),
        Err(e) => bail!(human(&e.to_string())),
    }
    Ok(())
}

pub fn enter_code(code: &str) {
    let code = code.trim().to_string();
    background(move || {
        let (l, t) = {
            let mut s = STATE.lock().unwrap();
            (s.link.clone(), s.login.take())
        };
        let (Some(l), Some(t)) = (l, t) else { bail!("запроси код ещё раз") };
        let r = RT.block_on(l.client.sign_in(&t, &code)).map(|_| ());
        after_sign_in(l, r)
    });
}

pub fn enter_password(p: &str) {
    let p = p.to_string();
    background(move || {
        let (l, t) = {
            let mut s = STATE.lock().unwrap();
            (s.link.clone(), s.password.take())
        };
        let (Some(l), Some(t)) = (l, t) else { bail!("запроси код ещё раз") };
        let r = RT.block_on(l.client.check_password(t, p)).map(|_| ());
        after_sign_in(l, r)
    });
}

pub fn logout() {
    let l = std::mem::take(&mut *STATE.lock().unwrap()).link;
    let _ = std::fs::remove_file(path());
    set(Stage::Out);
    std::thread::spawn(move || {
        if let Some(l) = l {
            let _ = timed(l.client.sign_out());
        }
    });
}

fn link() -> Result<Arc<Link>> {
    STATE.lock().unwrap().link.clone().filter(|_| is_logged_in()).ok_or_else(|| anyhow!("сначала войди в Телеграм в настройках"))
}

fn refresh(force: bool) -> Result<()> {
    if !force && STATE.lock().unwrap().fetched.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
        return Ok(());
    }
    let l = link()?;
    let r = timed(l.client.invoke(&tl::functions::contacts::GetContacts { hash: 0 }))?;
    let tl::enums::contacts::Contacts::Contacts(c) = r else { return Ok(()) };
    let list = c.users.into_iter().filter_map(|u| {
        let tl::enums::User::User(u) = u else { return None };
        if u.bot || u.deleted {
            return None;
        }
        let name = format!("{} {}", u.first_name.unwrap_or_default(), u.last_name.unwrap_or_default()).trim().to_string();
        let username = u.username.unwrap_or_default();
        Some(Contact {
            name: if name.is_empty() { username.clone() } else { name },
            username,
            peer: PeerRef { id: PeerId::user(u.id)?, auth: PeerAuth::from_hash(u.access_hash.unwrap_or(0)) },
        })
    }).collect();
    let mut s = STATE.lock().unwrap();
    s.contacts = list;
    s.fetched = Some(Instant::now());
    Ok(())
}

/// Имена для разбора фраз: полное имя, имя отдельно и ник.
pub fn contacts() -> Vec<String> {
    let s = STATE.lock().unwrap();
    s.contacts.iter().flat_map(|c| {
        let first = c.name.split(' ').next().unwrap_or("").to_string();
        [c.name.clone(), first, c.username.clone()]
    }).filter(|n| n.chars().count() > 1).collect()
}

pub fn send(peer: PeerRef, text: &str) -> Result<()> {
    let l = link()?;
    timed(l.client.send_message(peer, text)).map(|_| ())
}

/// Контакт по имени, как его сказали («маме», «Пете»).
pub fn find_contact(name: &str) -> Result<Option<(String, PeerRef)>> {
    refresh(STATE.lock().unwrap().contacts.is_empty())?;
    let s = STATE.lock().unwrap();
    let best = s.contacts.iter().map(|c| {
        let first = c.name.split(' ').next().unwrap_or("");
        let last = c.name.rsplit(' ').next().unwrap_or("");
        let k = [c.name.as_str(), first, last, &c.username].iter().map(|n| likeness(name, n)).fold(0.0, f32::max);
        (k, c)
    }).max_by(|a, b| a.0.total_cmp(&b.0));
    Ok(best.filter(|b| b.0 >= 0.72).map(|(_, c)| (c.name.clone(), c.peer)))
}

/// Имя без падежного окончания и с одной азбукой: «маме» и «Мама», «Пете» и «Петя».
fn stem(s: &str) -> String {
    let t: String = s.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').map(|c| match c {
        'ё' | 'e' => 'е', 'й' => 'и', 'a' => 'а', 'o' => 'о', 'c' => 'с', 'p' => 'р', 'x' => 'х', 'y' => 'у', 'k' => 'к', c => c,
    }).collect();
    t.split_whitespace().map(|w| {
        let n = w.chars().count();
        let cut = if n >= 5 && ["ему", "ому", "ою", "ею"].iter().any(|e| w.ends_with(e)) { 2 } else if n >= 3 && w.ends_with(['а', 'я', 'е', 'у', 'ю', 'и', 'ы', 'о', 'ь']) { 1 } else { 0 };
        w.chars().take(n - cut).collect::<String>()
    }).collect::<Vec<_>>().join(" ")
}

fn likeness(a: &str, b: &str) -> f32 {
    let (a, b) = (stem(a), stem(b));
    let n = a.chars().count().max(b.chars().count());
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    1.0 - levenshtein(&a, &b) as f32 / n as f32
}

/// «пете что я опоздаю» → («Петя», «что я опоздаю»). Имя — одно-два первых слова.
pub fn split_recipient(s: &str, contacts: &[String]) -> Option<(String, String)> {
    let (head, colon) = s.split_once(':').map_or((s, None), |(a, b)| (a, Some(b.trim())));
    let w: Vec<&str> = head.split_whitespace().collect();
    let mut best: Option<(f32, usize, &String)> = None;
    for n in (1..=w.len().min(3)).rev() {
        let who = w[..n].join(" ");
        for c in contacts {
            let k = likeness(&who, c);
            // При равном сходстве берём имя подлиннее: «Петя Иванов», а не «Петя».
            if k >= 0.75 && best.is_none_or(|b| k > b.0 + 0.01) {
                best = Some((k, n, c));
            }
        }
    }
    let (_, n, name) = best?;
    let mut msg = w[n..].join(" ");
    if let Some(t) = colon {
        msg = if msg.is_empty() { t.into() } else { format!("{msg}: {t}") };
    }
    Some((name.clone(), msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recipients() {
        let c: Vec<String> = ["Мама", "Петя Иванов", "Петя", "Алексей", "Olya"].map(String::from).to_vec();
        let f = |s: &str| split_recipient(s, &c).map(|(a, b)| format!("{a}|{b}"));
        assert_eq!(f("маме скоро буду").as_deref(), Some("Мама|скоро буду"));
        assert_eq!(f("маме : скоро буду").as_deref(), Some("Мама|скоро буду"));
        assert_eq!(f("пете иванову привет").as_deref(), Some("Петя Иванов|привет"));
        assert_eq!(f("пете что я опоздаю").as_deref(), Some("Петя|что я опоздаю"));
        assert_eq!(f("алексею как дела").as_deref(), Some("Алексей|как дела"));
        assert_eq!(f("который час"), None);
        assert_eq!(f("начальнику привет"), None);
    }
}
