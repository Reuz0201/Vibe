//! Голос: Supertonic 3 — нейросетевой, офлайн, на процессоре. Ответ режется на
//! предложения, и первое звучит, пока готовятся следующие.

use crate::{audio, core, log, models, settings, speechtext};
use sherpa_onnx::{GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsModelConfig, OfflineTtsSupertonicModelConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Порядок голосов в модели: первые пять женские, остальные мужские. Имена наши.
pub const VOICES: [&str; 10] = ["Ася", "Вера", "Ника", "Лиза", "Рита", "Марк", "Глеб", "Илья", "Артём", "Борис"];

struct Speaker {
    queue: Mutex<VecDeque<(u64, String)>>,
    wake: Condvar,
    /// Растёт на каждом «стоп»: всё, что поставлено раньше, уже не звучит.
    generation: AtomicU64,
    busy: AtomicBool,
    /// Что сказано недавно — чтобы узнать своё эхо в микрофоне.
    recent: Mutex<String>,
    ended: Mutex<Instant>,
}

static S: LazyLock<Speaker> = LazyLock::new(|| {
    std::thread::spawn(worker);
    Speaker {
        queue: Default::default(),
        wake: Condvar::new(),
        generation: AtomicU64::new(0),
        busy: AtomicBool::new(false),
        recent: Default::default(),
        ended: Mutex::new(Instant::now() - Duration::from_secs(60)),
    }
});

pub fn speak(text: &str) {
    if settings::with(|s| s.tts_enabled) {
        say_now(text);
    }
}

/// Озвучить, даже если озвучка выключена (кнопка «Послушать»).
pub fn say_now(text: &str) {
    if models::locate(models::Part::Voice).is_none() {
        return;
    }
    let g = S.generation.load(Ordering::SeqCst);
    let mut q = S.queue.lock().unwrap();
    for s in speechtext::sentences(text) {
        q.push_back((g, s));
    }
    S.busy.store(!q.is_empty() || S.busy.load(Ordering::SeqCst), Ordering::SeqCst);
    S.wake.notify_one();
}

pub fn stop() {
    S.generation.fetch_add(1, Ordering::SeqCst);
    S.queue.lock().unwrap().clear();
    audio::stop_playback();
}

pub fn is_speaking() -> bool {
    S.busy.load(Ordering::SeqCst)
        || audio::is_playing()
        // хвост эха из колонок
        || S.ended.lock().unwrap().elapsed() < Duration::from_millis(350)
}

pub fn generation() -> u64 {
    S.generation.load(Ordering::SeqCst)
}

pub fn recent_text() -> String {
    S.recent.lock().unwrap().clone()
}

pub fn load() -> Option<OfflineTts> {
    let dir = models::locate(models::Part::Voice)?;
    let f = |n: &str| Some(dir.join(n).to_string_lossy().into_owned());
    OfflineTts::create(&OfflineTtsConfig {
        model: OfflineTtsModelConfig {
            supertonic: OfflineTtsSupertonicModelConfig {
                duration_predictor: f("duration_predictor.int8.onnx"),
                text_encoder: f("text_encoder.int8.onnx"),
                vector_estimator: f("vector_estimator.int8.onnx"),
                vocoder: f("vocoder.int8.onnx"),
                tts_json: f("tts.json"),
                unicode_indexer: f("unicode_indexer.bin"),
                voice_style: f("voice.bin"),
            },
            num_threads: crate::speech::threads(),
            ..Default::default()
        },
        ..Default::default()
    })
}

pub fn synth(tts: &OfflineTts, text: &str, voice: i32, rate: i32) -> Option<(Vec<f32>, u32)> {
    let mut text = speechtext::speakable(text);
    if !text.chars().any(char::is_alphanumeric) {
        return None;
    }
    if !text.ends_with(['.', '!', '?', '…']) {
        text.push('.'); // без точки последняя интонация повисает
    }
    let cfg = GenerationConfig {
        sid: voice.clamp(0, VOICES.len() as i32 - 1),
        num_steps: 8,
        speed: 1.05 + rate as f32 * 0.045,
        extra: Some([("lang".to_string(), serde_json::json!("ru"))].into()),
        ..Default::default()
    };
    let a = tts.generate_with_config(&text, &cfg, None::<fn(&[f32], f32) -> bool>)?;
    Some((a.samples().to_vec(), a.sample_rate() as u32))
}

fn worker() {
    let mut tts: Option<OfflineTts> = None;
    loop {
        let (g, text) = {
            let q = S.queue.lock().unwrap();
            let mut q = S.wake.wait_while(q, |q| q.is_empty()).unwrap();
            q.pop_front().unwrap()
        };
        if tts.is_none() {
            tts = load();
            if tts.is_none() {
                log::error("голос не загрузился: файлы модели повреждены?");
            }
        }
        if let (Some(t), true) = (&tts, g == generation()) {
            let (voice, rate) = settings::with(|s| (s.tts_voice, s.tts_rate));
            {
                let mut r = S.recent.lock().unwrap();
                r.push(' ');
                r.push_str(&text);
                let n = r.chars().count();
                if n > 600 {
                    *r = r.chars().skip(n - 600).collect();
                }
            }
            if let Some((pcm, rate)) = synth(t, &text, voice, rate) {
                if g == generation() {
                    audio::play(&pcm, rate);
                    core::repaint();
                }
            }
        }
        if S.queue.lock().unwrap().is_empty() {
            // Ждём, пока доиграет: до этого момента ассистент «говорит».
            while audio::is_playing() && S.queue.lock().unwrap().is_empty() {
                std::thread::sleep(Duration::from_millis(20));
            }
            if S.queue.lock().unwrap().is_empty() {
                *S.ended.lock().unwrap() = Instant::now();
                S.busy.store(false, Ordering::SeqCst);
                core::repaint();
            }
        }
    }
}
