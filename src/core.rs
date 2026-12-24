//! Сердце ассистента: что услышали, что решили, что ответили.
//! Интерфейс только показывает это состояние и зовёт функции отсюда.

use crate::speech::{Engine, Event, Heard};
use crate::text::{for_commands, normalize, strip_name, would_trigger};
use crate::{audio, commands, dictation, llm, log, macros, models, reminders, settings, shell, telegram, tts};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    User,
    Bot,
    /// Служебная строка, вслух не читается.
    Note,
    Error,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub id: u64,
    pub kind: Kind,
    pub text: String,
    pub at: chrono::NaiveDateTime,
}

/// Настроение окна: что сейчас происходит.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Idle,
    /// Модель слуха загружается в память.
    Waking,
    Listening,
    Hearing,
    Thinking,
    Speaking,
}

#[derive(Default)]
struct Data {
    feed: Vec<Line>,
    partial: String,
    mic_error: String,
    mic_name: String,
}

static DATA: LazyLock<Mutex<Data>> = LazyLock::new(Default::default);
static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();
static ENGINE: Mutex<Option<Arc<Engine>>> = Mutex::new(None);
static MIC: Mutex<Option<audio::Mic>> = Mutex::new(None);
static LISTENING: AtomicBool = AtomicBool::new(false);
static WAKING: AtomicBool = AtomicBool::new(false);
static HEARING: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicUsize = AtomicUsize::new(0);
static LEVEL: AtomicU32 = AtomicU32::new(0);
static TICKET: AtomicU64 = AtomicU64::new(0);
/// До этого момента с ассистентом можно говорить без имени.
static OPEN_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
/// Сколько не слушаем имя после обращения.
const ATTENTION: Duration = Duration::from_secs(8);

fn data() -> std::sync::MutexGuard<'static, Data> {
    DATA.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn attach(ctx: &eframe::egui::Context) {
    let _ = CTX.set(ctx.clone());
}

pub fn repaint() {
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
    shell::poke();
}

// ---------------------------------------------------------------- лента

pub fn feed(kind: Kind, text: &str) -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    let id = N.fetch_add(1, SeqCst);
    let mut d = data();
    d.feed.push(Line { id, kind, text: text.trim().to_string(), at: reminders::now() });
    let extra = d.feed.len().saturating_sub(200);
    d.feed.drain(..extra);
    drop(d);
    repaint();
    id
}

fn amend(id: u64, text: &str) {
    if let Some(l) = data().feed.iter_mut().find(|l| l.id == id) {
        l.text = text.to_string();
    }
    repaint();
}

pub fn lines() -> Vec<Line> {
    data().feed.clone()
}

pub fn clear() {
    data().feed.clear();
    llm::forget();
    repaint();
}

/// Ответ: в ленту и вслух.
pub fn say(text: &str) {
    log::command(&format!("   → {text}"));
    feed(Kind::Bot, text);
    if !crate::win_visible() {
        notify("Vibe", text, false);
    }
    tts::speak(text);
}

pub fn note(text: &str) {
    log::command(&format!("   · {text}"));
    feed(Kind::Note, text);
}

pub fn warn(text: &str) {
    log::command(&format!("   ⚠ {text}"));
    feed(Kind::Error, text);
}

/// Всплывающее уведомление у часов. `force` — даже если уведомления выключены.
pub fn notify(title: &str, text: &str, force: bool) {
    if force || settings::with(|s| s.tray_notifications) {
        shell::balloon(title, text);
    }
}

// ---------------------------------------------------------------- состояние для экрана

pub fn phase() -> Phase {
    #[cfg(debug_assertions)]
    if let Some(p) = *DEMO.lock().unwrap() {
        return p;
    }
    if tts::is_speaking() && !HEARING.load(SeqCst) {
        Phase::Speaking
    } else if BUSY.load(SeqCst) > 0 {
        Phase::Thinking
    } else if WAKING.load(SeqCst) {
        Phase::Waking
    } else if HEARING.load(SeqCst) {
        Phase::Hearing
    } else if is_listening() {
        Phase::Listening
    } else {
        Phase::Idle
    }
}

pub fn is_listening() -> bool {
    LISTENING.load(SeqCst)
}

pub fn partial() -> String {
    data().partial.clone()
}

pub fn mic_error() -> String {
    data().mic_error.clone()
}

pub fn mic_name() -> String {
    data().mic_name.clone()
}

/// Громкость микрофона, 0..1 в логарифмической шкале.
pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(SeqCst))
}

pub fn loudness(chunk: &[f32]) -> f32 {
    let rms = (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
    ((1.0 + rms * 400.0).log10() / 1.9).clamp(0.0, 1.0)
}

// ---------------------------------------------------------------- микрофон

/// Загружает модель слуха один раз; второй вызов вернёт готовую.
pub fn engine() -> Result<Arc<Engine>, String> {
    let mut e = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = &*e {
        return Ok(e.clone());
    }
    let at = Instant::now();
    let new = Engine::new(on_event)?;
    log::command(&format!("· слух загружен за {:.1} с", at.elapsed().as_secs_f32()));
    *e = Some(new.clone());
    Ok(new)
}

/// Заранее греем слух, чтобы первая фраза не ждала.
pub fn warm_up() {
    if models::locate(models::Part::Hear).is_some() {
        std::thread::spawn(|| {
            if let Err(e) = engine() {
                warn(&e);
            }
        });
    }
}

/// Открывает микрофон, если он кому-то нужен, и закрывает, если никому.
pub fn sync_mic() {
    let mut mic = MIC.lock().unwrap_or_else(|e| e.into_inner());
    let need = is_listening() || dictation::is_capturing();
    if !need {
        *mic = None;
        LEVEL.store(0, SeqCst);
        return;
    }
    if mic.is_some() {
        return;
    }
    let r = audio::open_mic(|chunk| {
        LEVEL.store(loudness(chunk).to_bits(), SeqCst);
        if dictation::is_capturing() {
            dictation::feed(chunk);
        } else if is_listening() {
            // try_lock: пока модель грузится, звук просто пропускаем.
            let e = ENGINE.try_lock().ok().and_then(|e| e.clone());
            if let Some(e) = e {
                e.feed(chunk, tts::is_speaking());
            }
        }
    });
    let mut d = data();
    match r {
        Ok(m) => {
            d.mic_name = m.name.clone();
            d.mic_error.clear();
            *mic = Some(m);
        }
        Err(e) => {
            d.mic_error = e;
            LISTENING.store(false, SeqCst);
        }
    }
}

/// После смены микрофона в настройках.
pub fn reopen_mic() {
    std::thread::spawn(|| {
        *MIC.lock().unwrap_or_else(|e| e.into_inner()) = None;
        sync_mic();
        repaint();
    });
}

pub fn set_listening(on: bool) {
    if on == is_listening() {
        return;
    }
    if on && models::locate(models::Part::Hear).is_none() {
        fetch_basics();
        return;
    }
    LISTENING.store(on, SeqCst);
    if !on {
        HEARING.store(false, SeqCst);
        data().partial.clear();
    }
    std::thread::spawn(move || {
        if on {
            WAKING.store(true, SeqCst);
            repaint();
            let r = engine();
            WAKING.store(false, SeqCst);
            match r {
                Ok(e) => e.reset(),
                Err(e) => {
                    LISTENING.store(false, SeqCst);
                    warn(&e);
                }
            }
        }
        sync_mic();
        let e = mic_error();
        if on && !e.is_empty() {
            warn(&e);
        }
        repaint();
    });
    repaint();
}

pub fn toggle_listening() {
    set_listening(!is_listening());
}

/// Качает слух и голос. Без них ассистент глух и нем.
pub fn fetch_basics() {
    models::fetch(models::Part::Hear, |ok| {
        if ok {
            warm_up();
        }
    });
    models::fetch(models::Part::Voice, |_| {});
}

// ---------------------------------------------------------------- услышали

fn on_event(e: Event) {
    match e {
        Event::Hearing => HEARING.store(true, SeqCst),
        Event::Partial(t) => {
            if HEARING.load(SeqCst) && !tts::is_speaking() {
                data().partial = t;
            }
        }
        Event::Transcribing => {}
        Event::Done(h) => {
            HEARING.store(false, SeqCst);
            data().partial.clear();
            if let Some(h) = h.filter(|_| is_listening()) {
                on_heard(h);
            }
        }
    }
    repaint();
}

fn is_stop(t: &str) -> bool {
    matches!(t, "стоп" | "хватит" | "тихо" | "стоп стоп" | "тихо тихо" | "молчи" | "все хватит")
        || ["замолчи", "помолчи", "хватит говорить", "перестань говорить", "заткнись"].iter().any(|p| t.contains(p))
}

/// Похоже на собственный голос из колонок: почти все слова только что прозвучали.
fn is_echo(t: &str, recent: &str) -> bool {
    let recent = normalize(&crate::speechtext::speakable(recent));
    let recent: Vec<&str> = recent.split(' ').collect();
    let t = normalize(&crate::speechtext::speakable(t));
    let w: Vec<&str> = t.split(' ').filter(|w| w.chars().count() > 1).collect();
    if w.is_empty() {
        return true;
    }
    let close = |a: &str| recent.iter().any(|b| *b == a || (a.chars().count() > 3 && crate::text::levenshtein(a, b) <= 1));
    let hits = w.iter().filter(|w| close(w)).count();
    hits * 10 >= w.len() * 6
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Ignore(&'static str),
    Stop,
    /// Назвали имя и замолчали: ждём продолжения.
    Attend,
    Run(String),
}

struct Now {
    recent: String,
    barge_in: bool,
    wake_word: bool,
    attentive: bool,
}

fn decide(h: &Heard, now: &Now) -> Verdict {
    let named = strip_name(&h.text);
    let body = named.clone().unwrap_or_else(|| h.text.clone());
    let norm = for_commands(&body);
    if h.during_tts {
        // «Стоп» слышим всегда, даже поверх собственного голоса.
        if is_stop(&norm) {
            return Verdict::Stop;
        }
        if is_echo(&h.text, &now.recent) {
            return Verdict::Ignore("эхо");
        }
        if !now.barge_in {
            return Verdict::Ignore("говорю сам");
        }
        if named.is_none() && !would_trigger(&norm) {
            return Verdict::Ignore("не ко мне");
        }
    }
    if h.rejected {
        return Verdict::Ignore("неразборчиво");
    }
    if is_stop(&norm) {
        return Verdict::Stop;
    }
    if named.is_some() && norm.is_empty() {
        return Verdict::Attend;
    }
    if now.wake_word && named.is_none() && !now.attentive {
        return Verdict::Ignore("без имени");
    }
    Verdict::Run(body)
}

fn on_heard(h: Heard) {
    let now = Now {
        recent: tts::recent_text(),
        barge_in: settings::with(|s| s.barge_in),
        wake_word: settings::with(|s| s.wake_word_enabled),
        attentive: commands::pending().is_some() || reminders::is_ringing() || is_attentive(),
    };
    let v = decide(&h, &now);
    log::command(&format!("🎤 {} ({:.0}%, {} мс) {}", h.text, h.confidence * 100.0, h.millis, match &v {
        Verdict::Ignore(why) => format!("— пропустил: {why}"),
        _ => String::new(),
    }));
    match v {
        Verdict::Ignore("неразборчиво") if !now.wake_word => {
            feed(Kind::Note, &format!("Не разобрал: «{}»", h.text));
        }
        Verdict::Ignore(_) => {}
        Verdict::Stop => {
            feed(Kind::User, &h.text);
            hush();
        }
        Verdict::Attend => {
            cancel();
            attend();
            feed(Kind::User, &h.text);
            say("Да?");
        }
        Verdict::Run(t) => submit(&t),
    }
}

fn attend() {
    *OPEN_UNTIL.lock().unwrap() = Some(Instant::now() + ATTENTION);
}

fn is_attentive() -> bool {
    OPEN_UNTIL.lock().unwrap().is_some_and(|t| Instant::now() < t)
}

// ---------------------------------------------------------------- выполнение

pub fn ticket() -> u64 {
    TICKET.load(SeqCst)
}

pub fn cancelled(t: u64) -> bool {
    ticket() != t
}

/// Прерывает всё, что ассистент говорит и придумывает прямо сейчас.
pub fn cancel() {
    TICKET.fetch_add(1, SeqCst);
    tts::stop();
}

/// «Стоп»: замолчать и выключить звонок.
pub fn hush() {
    let ringing = reminders::is_ringing();
    reminders::stop_ringing();
    cancel();
    feed(Kind::Note, if ringing { "Звонок выключен" } else { "Молчу" });
}

/// Фраза человека, сказанная или напечатанная.
pub fn submit(text: &str) {
    let text = text.trim().to_string();
    if text.is_empty() {
        return;
    }
    feed(Kind::User, &text);
    cancel();
    let body = strip_name(&text).filter(|b| !b.is_empty()).unwrap_or(text);
    BUSY.fetch_add(1, SeqCst);
    repaint();
    std::thread::spawn(move || {
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                BUSY.fetch_sub(1, SeqCst);
                repaint();
            }
        }
        let _done = Done;
        if commands::confirm(&body) {
            return;
        }
        if let Some(m) = settings::with(|s| macros::find(&body, &s.macros)) {
            log::command(&format!("   · своя команда: {}", m.phrase));
            match macros::run(&m.action, &m.argument) {
                Ok(()) if m.action != "Scenario" => note(&format!("{}: {}", macros::action_name(&m.action), m.argument)),
                Ok(()) => {}
                Err(e) => warn(&e),
            }
        } else if !execute(&body) {
            if models::locate(models::Part::Brain).is_none() && settings::with(|s| s.llm_provider == "builtin") {
                note("Такой команды нет. Чтобы я отвечал на любые вопросы, скачай нейронку в настройках");
            } else {
                note("Не понял. Что я умею — во вкладке «Команды»");
            }
        }
        attend();
    });
}

/// Выполняет встроенную команду. false — ничего не подошло.
pub fn execute(text: &str) -> bool {
    let t = for_commands(text);
    let env = commands::Env::live();
    match commands::resolve(&t, &env) {
        Some((c, hit)) => {
            log::command(&format!("   · команда {}", c.id));
            if let Err(e) = (c.run)(&hit, text) {
                warn(&format!("{e:#}"));
            }
            true
        }
        None => false,
    }
}

/// Спрашивает нейросеть и читает ответ вслух по мере того, как он пишется.
pub fn ask(question: &str) -> anyhow::Result<()> {
    let mine = ticket();
    let mut shown = String::new();
    let mut tail = String::new();
    let mut id = None;
    let answer = llm::ask(question, |piece| {
        if cancelled(mine) {
            return false;
        }
        shown.push_str(piece);
        tail.push_str(piece);
        let view = llm::clean(&shown);
        if !view.is_empty() {
            match id {
                Some(id) => amend(id, &view),
                None => id = Some(feed(Kind::Bot, &view)),
            }
        }
        // Законченные предложения сразу уходят в озвучку.
        if let Some(i) = sentence_end(&tail) {
            let ready: String = tail.drain(..i).collect();
            tts::speak(&llm::clean(&ready));
        }
        true
    });
    if cancelled(mine) {
        return Ok(());
    }
    let answer = answer?;
    tts::speak(&llm::clean(&tail));
    log::command(&format!("   → {answer}"));
    if !crate::win_visible() {
        notify("Vibe", &answer, false);
    }
    Ok(())
}

/// Конец последнего законченного предложения. Точка внутри числа или
/// в самом хвосте не считается: дальше ещё может быть продолжение.
fn sentence_end(t: &str) -> Option<usize> {
    let mut end = None;
    let mut prev = ' ';
    for (i, c) in t.char_indices() {
        if c.is_whitespace() && matches!(prev, '.' | '!' | '?' | '…' | '\n') {
            let before = t[..i].trim_end_matches(['.', '!', '?', '…']);
            let last = before.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
            // «г. Москва», «и т. д.» — не конец предложения
            if last.chars().count() > 1 || !prev.eq(&'.') {
                end = Some(i);
            }
        }
        prev = c;
    }
    end.filter(|i| t[..*i].chars().count() > 12)
}

// ---------------------------------------------------------------- запуск и выход

pub fn start() {
    reminders::start();
    telegram::restore();
    crate::music::restore();
    if models::locate(models::Part::Hear).is_some() {
        warm_up();
        if settings::with(|s| s.listen_on_start) {
            set_listening(true);
        }
    }
}

pub fn quit() -> ! {
    llm::shutdown();
    shell::close();
    std::process::exit(0)
}

#[cfg(debug_assertions)]
static DEMO: Mutex<Option<Phase>> = Mutex::new(None);

/// Для снимков экрана и проверок: заполнить ленту и состояние вручную.
#[cfg(debug_assertions)]
pub fn demo(phase: Phase, partial: &str) {
    *DEMO.lock().unwrap() = Some(phase);
    LISTENING.store(phase != Phase::Idle, SeqCst);
    LEVEL.store(0.55f32.to_bits(), SeqCst);
    data().partial = partial.into();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(text: &str, tts: bool) -> Heard {
        Heard { text: text.into(), confidence: 0.9, rejected: false, during_tts: tts, millis: 0 }
    }
    fn now(recent: &str, wake: bool, attentive: bool) -> Now {
        Now { recent: recent.into(), barge_in: true, wake_word: wake, attentive }
    }

    #[test]
    fn verdicts() {
        let r = |s: &str| Verdict::Run(s.into());
        assert_eq!(decide(&heard("Включи свет", false), &now("", false, false)), r("Включи свет"));
        assert_eq!(decide(&heard("Вайб, включи свет", false), &now("", true, false)), r("включи свет"));
        assert_eq!(decide(&heard("Включи свет", false), &now("", true, false)), Verdict::Ignore("без имени"));
        assert_eq!(decide(&heard("Включи свет", false), &now("", true, true)), r("Включи свет"));
        assert_eq!(decide(&heard("Вайб", false), &now("", true, false)), Verdict::Attend);
        assert_eq!(decide(&heard("Стоп!", true), &now("скажи стоп когда хватит", false, false)), Verdict::Stop);
        // своё эхо, даже если в нём есть слова команд
        assert_eq!(decide(&heard("Сейчас +2 градуса, пасмурно", true), &now("Москва: сейчас +2 градуса, пасмурно.", false, false)), Verdict::Ignore("эхо"));
        assert_eq!(decide(&heard("Громкость двадцать", true), &now("Москва: сейчас +2 градуса.", false, false)), r("Громкость двадцать"));
        assert_eq!(decide(&heard("Ну и что ты думаешь", true), &now("Кошки живут долго.", false, false)), Verdict::Ignore("не ко мне"));
    }

    #[test]
    fn sentences_stream() {
        assert_eq!(sentence_end("Кошки живут около 15"), None);
        let t = "Кошки живут около 15.5 лет. Но бывает";
        assert_eq!(&t[..sentence_end(t).unwrap()], "Кошки живут около 15.5 лет.");
        assert_eq!(sentence_end("Это случилось в 1961 г. в космосе"), None);
        assert_eq!(sentence_end("Привет. Как"), None); // слишком коротко, ждём ещё
    }
}
