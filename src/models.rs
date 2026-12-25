//! Модели: где лежат и как докачиваются. Сначала ищем папку models рядом с программой,
//! затем в данных пользователя. Недостающее качаем один раз, с докачкой после обрыва.

use crate::{core, log, settings::data_dir};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const SHERPA: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download";
pub const HEAR_DIR: &str = "sherpa-onnx-nemo-transducer-punct-giga-am-v3-russian-2025-12-16";
pub const VOICE_DIR: &str = "sherpa-onnx-supertonic-3-tts-int8-2026-05-11";
const LLAMA_DIR: &str = "llama-b12359";
const LLAMA_URL: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b12359/llama-b12359-bin-win-vulkan-x64.zip";
pub const BRAIN_FILE: &str = "gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf";
const BRAIN_URL: &str = "https://huggingface.co/unsloth/gemma-4-E4B-it-qat-GGUF/resolve/main/gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf";
pub const BRAIN_NAME: &str = "Gemma 4 E4B";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Hear,
    Voice,
    Brain,
}

impl Part {
    pub const ALL: [Part; 3] = [Part::Hear, Part::Voice, Part::Brain];
    pub fn title(self) -> &'static str {
        match self {
            Part::Hear => "Слух",
            Part::Voice => "Голос",
            Part::Brain => "Нейронка",
        }
    }
    /// Сколько качать, МБ.
    pub fn megabytes(self) -> u32 {
        match self {
            Part::Hear => 170,
            Part::Voice => 129,
            Part::Brain => 4240,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    Missing,
    /// Доля 0..1
    Loading(f32),
    Unpacking,
    Ready,
    Failed(String),
}

static STATE: LazyLock<Mutex<[State; 3]>> = LazyLock::new(|| {
    Mutex::new(Part::ALL.map(|p| if locate(p).is_some() { State::Ready } else { State::Missing }))
});

/// Что мешает загрузке прямо сейчас. Пусто, пока данные идут.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);

pub fn trouble() -> Option<String> {
    TROUBLE.lock().unwrap().clone()
}

fn note(s: Option<String>) {
    let mut t = TROUBLE.lock().unwrap();
    if *t != s {
        *t = s;
        drop(t);
        core::repaint();
    }
}

pub fn state(p: Part) -> State {
    STATE.lock().unwrap()[p as usize].clone()
}

fn set(p: Part, s: State) {
    STATE.lock().unwrap()[p as usize] = s;
    core::repaint();
}

fn find(rel: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .skip(1)
        .take(5)
        .map(|d| d.join("models"))
        .chain([data_dir().join("models")])
        .map(|d| d.join(rel))
        .find(|p| p.exists())
}

pub fn locate(p: Part) -> Option<PathBuf> {
    match p {
        Part::Hear => find(HEAR_DIR),
        Part::Voice => find(VOICE_DIR),
        Part::Brain => llama_server().and(find(BRAIN_FILE)),
    }
}

pub fn llama_server() -> Option<PathBuf> {
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    find(&format!("{LLAMA_DIR}/{name}"))
}

/// Детектор речи маленький, поэтому вшит в программу; библиотеке нужен файл на диске.
pub fn vad_model() -> Result<PathBuf> {
    const VAD: &[u8] = include_bytes!("../assets/silero_vad.onnx");
    let p = data_dir().join("silero_vad.onnx");
    if std::fs::metadata(&p).map(|m| m.len()).ok() != Some(VAD.len() as u64) {
        std::fs::write(&p, VAD)?;
    }
    Ok(p)
}

/// Начинает загрузку, если части ещё нет и она не качается.
pub fn fetch(p: Part, done: impl FnOnce(bool) + Send + 'static) {
    {
        let mut s = STATE.lock().unwrap();
        match s[p as usize] {
            State::Missing | State::Failed(_) => s[p as usize] = State::Loading(0.0),
            _ => return,
        }
    }
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(|| run(p)).unwrap_or_else(|_| Err(anyhow::anyhow!("внутренняя ошибка, подробности в crash.log")));
        note(None);
        if let Err(e) = &r {
            log::error(&format!("загрузка «{}»: {e:#}", p.title()));
            set(p, State::Failed(human(e)));
        } else {
            set(p, State::Ready);
        }
        done(r.is_ok());
    });
}

/// Загрузка без окна, для проверки: Vibe.exe --download
pub fn fetch_now(p: Part) -> Result<()> {
    if locate(p).is_none() {
        run(p)?;
    }
    set(p, State::Ready);
    Ok(())
}

fn human(e: &anyhow::Error) -> String {
    let s = format!("{e:#}");
    if s.contains("os error 112") || s.contains("No space") {
        "не хватает места на диске".into()
    } else if s.contains("os error 5)") {
        format!("Windows не даёт записать файл в папку {}", data_dir().join("models").display())
    } else if s.contains("io:") || s.contains("timeout") || s.contains("Connection") || s.contains("host") {
        "нет связи с сервером загрузки. Проверь интернет или VPN".into()
    } else {
        s
    }
}

fn run(p: Part) -> Result<()> {
    let root = data_dir().join("models");
    std::fs::create_dir_all(&root)?;
    let prog = move |a: f32, b: f32| move |f: f32| set(p, State::Loading(a + (b - a) * f));
    match p {
        Part::Hear | Part::Voice => {
            let (dir, tag, sha) = if p == Part::Hear {
                (HEAR_DIR, "asr-models", "f9620a0099019c6afcee26525ef9ed3297fa50dd5691c1902af0c948fc1a470b")
            } else {
                (VOICE_DIR, "tts-models", "82fa96f91c4ef8abaae3a14a3f4153facf88bed821d1f7331cec2700f432c427")
            };
            let file = root.join(format!("{dir}.tar.bz2"));
            download(&format!("{SHERPA}/{tag}/{dir}.tar.bz2"), &file, Some(sha), prog(0.0, 1.0))?;
            set(p, State::Unpacking);
            unpack(&file, &root, dir, |f, to| {
                tar::Archive::new(bzip2::read::BzDecoder::new(f)).unpack(to)?;
                Ok(())
            })?;
        }
        Part::Brain => {
            if llama_server().is_none() {
                let file = root.join("llama.zip");
                download(LLAMA_URL, &file, Some("e8d18c6e4210cca87e7307c2ea78363ac8d158e4e1397358ec96ab70b53a0d5e"), prog(0.0, 0.02))?;
                unpack(&file, &root, LLAMA_DIR, |f, to| {
                    zip::ZipArchive::new(f)?.extract(to.join(LLAMA_DIR))?;
                    Ok(())
                })?;
            }
            if find(BRAIN_FILE).is_none() {
                download(BRAIN_URL, &root.join(BRAIN_FILE), Some("df0fd4ee07072c607c29a0a1cb4f98918426cca12f45a2776bdd6ee6d09a4de3"), prog(0.02, 1.0))?;
            }
        }
    }
    Ok(())
}

/// Распаковывает во временную папку и переносит целиком: оборвали на середине —
/// половины модели на диске не останется.
fn unpack(file: &Path, root: &Path, dir: &str, f: impl FnOnce(File, &Path) -> Result<()>) -> Result<()> {
    let tmp = root.join(format!("{dir}.tmp"));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    f(File::open(file)?, &tmp).context("архив повреждён")?;
    rename(&tmp.join(dir), &root.join(dir))?;
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_file(file);
    Ok(())
}

/// Если человек сам скачал архив браузером и положил рядом с программой
/// или оставил в «Загрузках», берём его оттуда.
fn by_hand(name: &str, sha: &str) -> Option<PathBuf> {
    let near = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.to_path_buf()));
    let home = std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads"));
    [near, home].into_iter().flatten().map(|d| d.join(name)).find(|p| p.is_file() && hash(p).is_ok_and(|h| h == sha))
}

fn hash(p: &Path) -> Result<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut File::open(p)?, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn download(url: &str, to: &Path, sha: Option<&str>, progress: impl Fn(f32)) -> Result<()> {
    let part = PathBuf::from(format!("{}.part", to.display()));
    if let Some(found) = sha.and_then(|sha| by_hand(url.rsplit('/').next()?, sha)) {
        std::fs::copy(found, to)?;
        return Ok(());
    }
    let mut tries = 0;
    let size = || std::fs::metadata(&part).map_or(0, |m| m.len());
    // На Windows сначала пробуем её собственную сеть, потом свою, и так по очереди.
    let mut native = true;
    loop {
        let before = size();
        let r = attempt(url, &part, native, &progress);
        if let Err(e) = &r {
            note(Some(human(e)));
            native = !native;
        }
        match r {
            Ok(()) => break,
            // Скачали хоть что-то — значит, связь живая, попытки не тратим.
            Err(e) if size() > before => {
                tries = 0;
                log::error(&format!("загрузка прервалась ({e:#}), продолжаю"));
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(e) if tries < 5 => {
                tries += 1;
                log::error(&format!("загрузка прервалась ({e:#}), продолжаю с того же места"));
                std::thread::sleep(Duration::from_secs(tries * 2));
            }
            Err(e) => return Err(e),
        }
    }
    if let Some(want) = sha {
        if hash(&part)? != want {
            let _ = std::fs::remove_file(&part);
            bail!("файл скачался с ошибкой, попробуй ещё раз");
        }
    }
    rename(&part, to)?;
    Ok(())
}

fn restart(f: &mut File) -> std::io::Result<()> {
    f.set_len(0)?;
    f.rewind()
}

/// Свежие файлы пару секунд может держать антивирус, и Windows отказывает в доступе.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..20 {
        match std::fs::rename(from, to) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => std::thread::sleep(Duration::from_millis(500)),
            r => return r,
        }
    }
    std::fs::rename(from, to)
}

fn attempt(url: &str, part: &Path, native: bool, progress: &impl Fn(f32)) -> Result<()> {
    // Не append: файл, открытый на дозапись, Windows не даёт обрезать («Отказано в доступе»).
    let mut f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).read(true).open(part)?;
    let mut have = f.seek(SeekFrom::End(0))?;
    let resp = crate::net::download(url, have, native)?;
    let total = match resp.status {
        206 => resp.total.unwrap_or(0),
        200 => {
            restart(&mut f)?;
            have = 0;
            resp.length.unwrap_or(0)
        }
        416 => {
            // Файл уже скачан целиком — или остаток не от него. Размер подтвердит хэш.
            if resp.total == Some(have) {
                return Ok(());
            }
            restart(&mut f)?;
            bail!("начинаю файл заново");
        }
        s => bail!("сервер ответил {s}"),
    };
    let mut body = resp.body;
    let mut buf = vec![0u8; 1 << 17];
    let mut shown = Instant::now() - Duration::from_secs(1);
    loop {
        let n = body.read(&mut buf)?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])?;
        have += n as u64;
        note(None);
        if total > 0 && shown.elapsed() > Duration::from_millis(120) {
            shown = Instant::now();
            progress((have as f64 / total as f64) as f32);
        }
    }
    if total > 0 && have != total {
        bail!("соединение оборвалось");
    }
    Ok(())
}

#[cfg(debug_assertions)]
pub fn demo(s: State) {
    let mut a = STATE.lock().unwrap();
    a[0] = s.clone();
    a[1] = s;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Остаток прошлой загрузки обрезается, и запись идёт с начала файла.
    #[test]
    fn restarts_file() {
        let p = std::env::temp_dir().join(format!("vibe-restart-{}", std::process::id()));
        std::fs::write(&p, b"old").unwrap();
        let mut f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).read(true).open(&p).unwrap();
        assert_eq!(f.seek(SeekFrom::End(0)).unwrap(), 3);
        restart(&mut f).unwrap();
        f.write_all(b"new!").unwrap();
        drop(f);
        assert_eq!(std::fs::read(&p).unwrap(), b"new!");
        let _ = std::fs::remove_file(p);
    }

    /// Настоящая загрузка, 129 МБ: cargo test -- --ignored downloads
    #[test]
    #[ignore]
    fn downloads() {
        run(Part::Voice).unwrap();
        assert!(locate(Part::Voice).unwrap().join("vocoder.int8.onnx").exists());
    }
}
