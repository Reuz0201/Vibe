//! Диктовка: держишь клавишу и говоришь, отпустил — текст напечатался там, где курсор.
//!
//! Короткое нажатие пропускаем насквозь: правый Ctrl нужен и для обычных сочетаний.
//! Когда запись началась, приложение уже считает Ctrl нажатым, поэтому сразу
//! отправляем отпускание, иначе напечатанные буквы станут горячими клавишами.

use crate::text::{apply_dictation, Dictated};
use crate::{core, log, models, settings, shell, win};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::Duration;

const RATE: usize = 16_000;
const HOLD: Duration = Duration::from_millis(220);
const MAX: usize = RATE * 120;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Badge {
    Hidden,
    Listening,
    Transcribing,
    Inserted,
    Nothing,
}

/// Клавиши, которые можно выбрать в настройках.
pub const KEYS: [(i32, &str); 6] = [
    (0xA3, "Правый Ctrl"), (0xA5, "Правый Alt"), (0xA1, "Правый Shift"), (0x14, "Caps Lock"), (0x91, "Scroll Lock"), (0x77, "F8"),
];

pub fn key_name(k: i32) -> &'static str {
    KEYS.iter().find(|x| x.0 == k).map_or("клавиша", |x| x.1)
}

static DOWN: AtomicBool = AtomicBool::new(false);
static CAPTURING: AtomicBool = AtomicBool::new(false);
static PRESS: AtomicU64 = AtomicU64::new(0);
static BADGE: Mutex<Badge> = Mutex::new(Badge::Hidden);
static BADGE_GEN: AtomicU64 = AtomicU64::new(0);
static LEVEL: AtomicU32 = AtomicU32::new(0);
static AUDIO: Mutex<Vec<f32>> = Mutex::new(vec![]);
static LAST: AtomicUsize = AtomicUsize::new(0);

pub fn is_capturing() -> bool {
    CAPTURING.load(SeqCst)
}

pub fn badge() -> Badge {
    *BADGE.lock().unwrap()
}

pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(SeqCst))
}

fn show(b: Badge) {
    let g = BADGE_GEN.fetch_add(1, SeqCst) + 1;
    *BADGE.lock().unwrap() = b;
    shell::poke();
    if matches!(b, Badge::Inserted | Badge::Nothing) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(900));
            if BADGE_GEN.load(SeqCst) == g {
                *BADGE.lock().unwrap() = Badge::Hidden;
                shell::poke();
            }
        });
    }
}

/// Живое нажатие с клавиатуры. true — до приложений его не пускать.
/// Зовётся из системного перехвата, поэтому ничего долгого здесь быть не должно.
pub fn on_key(key: i32, down: bool) -> bool {
    if is_capturing() && down && key == win::vk::ESCAPE as i32 {
        std::thread::spawn(|| {
            CAPTURING.store(false, SeqCst);
            AUDIO.lock().unwrap().clear();
            core::sync_mic();
            show(Badge::Hidden);
        });
        return true;
    }
    let (on, want) = settings::with(|s| (s.dictation_enabled, s.dictation_hold_key));
    if key != want {
        // Клавишу держат ради сочетания (Ctrl+C) — диктовку не начинаем.
        if down && !is_capturing() {
            PRESS.fetch_add(1, SeqCst);
        }
        return false;
    }
    if down {
        if !on || DOWN.swap(true, SeqCst) {
            return is_capturing(); // автоповтор
        }
        let me = PRESS.fetch_add(1, SeqCst) + 1;
        std::thread::spawn(move || {
            std::thread::sleep(HOLD);
            if DOWN.load(SeqCst) && PRESS.load(SeqCst) == me {
                begin();
            }
        });
        return false;
    }
    DOWN.store(false, SeqCst);
    PRESS.fetch_add(1, SeqCst);
    if is_capturing() {
        std::thread::spawn(finish);
        return true;
    }
    false
}

fn begin() {
    if models::locate(models::Part::Hear).is_none() {
        core::note("Для диктовки нужно скачать слух: открой окно Vibe");
        show(Badge::Nothing);
        return;
    }
    win::release(settings::with(|s| s.dictation_hold_key) as u16);
    AUDIO.lock().unwrap().clear();
    CAPTURING.store(true, SeqCst);
    show(Badge::Listening);
    core::sync_mic();
    if let e @ 1.. = core::mic_error().len() {
        let _ = e;
        CAPTURING.store(false, SeqCst);
        core::warn(&core::mic_error());
        show(Badge::Nothing);
    }
}

/// Звук с микрофона, 16 кГц моно.
pub fn feed(chunk: &[f32]) {
    LEVEL.store(core::loudness(chunk).to_bits(), SeqCst);
    let mut a = AUDIO.lock().unwrap();
    a.extend_from_slice(chunk);
    if a.len() > MAX {
        drop(a);
        std::thread::spawn(finish); // клавишу явно забыли
    }
}

fn finish() {
    if !CAPTURING.swap(false, SeqCst) {
        return;
    }
    core::sync_mic();
    let audio = std::mem::take(&mut *AUDIO.lock().unwrap());
    if audio.len() < RATE / 3 {
        show(Badge::Nothing);
        return;
    }
    show(Badge::Transcribing);
    let text = match core::engine() {
        Ok(e) => e.recognizer.run(&audio).0,
        Err(e) => {
            core::warn(&e);
            String::new()
        }
    };
    if text.trim().is_empty() {
        show(Badge::Nothing);
        return;
    }
    let ok = match apply_dictation(&text) {
        Dictated::UndoLast => {
            let n = LAST.swap(0, SeqCst);
            n > 0 && win::backspace(n)
        }
        Dictated::Text(t) => {
            // Пробел в конце, чтобы следующая фраза не слиплась с этой.
            let t = if t.ends_with('\n') { t } else { format!("{} ", t.trim_end()) };
            LAST.store(t.chars().count(), SeqCst);
            win::type_text(&t)
        }
    };
    // Сам текст в журнал не пишем: надиктовать могут и личное.
    log::command(&format!("⌨ диктовка {:.1} с", audio.len() as f32 / RATE as f32));
    show(if ok { Badge::Inserted } else { Badge::Nothing });
}
