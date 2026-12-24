//! Слух. Детектор речи Silero режет звук на фразы, GigaAM v3 переводит их в текст.
//! Всё на процессоре и офлайн; видеопамять остаётся нейросети и играм.

use crate::{models, text};
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig, SileroVadModelConfig,
    VadModelConfig, VoiceActivityDetector,
};
use std::sync::{mpsc, Arc, Mutex};

const RATE: usize = 16_000;
const WINDOW: usize = 512;
const PRE_ROLL: usize = RATE * 5 / 10;
/// Пауза, после которой фраза закончилась.
const END_SILENCE: usize = RATE * 60 / 100;
const KEEP_TAIL: usize = RATE * 3 / 10;
const MIN_VOICED: usize = RATE * 22 / 100;
const MAX_PHRASE: usize = RATE * 25;
const REJECT_BELOW: f32 = 0.35;

#[derive(Clone, Debug)]
pub struct Heard {
    /// Как услышано: с заглавными буквами и знаками.
    pub text: String,
    pub confidence: f32,
    pub rejected: bool,
    /// Записано, пока ассистент говорил сам: может быть его эхом.
    pub during_tts: bool,
    pub millis: u32,
}

pub enum Event {
    /// Фраза началась.
    Hearing,
    /// Черновик текста, пока человек ещё говорит.
    Partial(String),
    /// Фраза закончилась, распознаём.
    Transcribing,
    Done(Option<Heard>),
}

enum Job {
    Partial(Vec<f32>),
    Phrase(Vec<f32>, bool),
}

pub struct Recognizer(OfflineRecognizer);

impl Recognizer {
    pub fn load() -> Result<Self, String> {
        let dir = models::locate(models::Part::Hear).ok_or("модель слуха ещё не скачана")?;
        let f = |n: &str| Some(dir.join(n).to_string_lossy().into_owned());
        let mut c = OfflineRecognizerConfig::default();
        c.model_config.transducer = OfflineTransducerModelConfig {
            encoder: f("encoder.int8.onnx"),
            decoder: f("decoder.onnx"),
            joiner: f("joiner.onnx"),
        };
        c.model_config.tokens = f("tokens.txt");
        c.model_config.model_type = Some("nemo_transducer".into());
        c.model_config.num_threads = threads();
        let r = OfflineRecognizer::create(&c).ok_or("модель слуха не загрузилась (файлы повреждены?)")?;
        let me = Self(r);
        me.run(&vec![0.0; RATE]); // прогрев: первый проход всегда медленнее
        Ok(me)
    }

    /// Текст и средняя уверенность.
    pub fn run(&self, samples: &[f32]) -> (String, f32) {
        // Тишина по краям: без неё модель теряет первый и последний звук.
        let mut buf = vec![0.0f32; RATE / 4];
        buf.extend_from_slice(samples);
        buf.resize(buf.len() + RATE * 4 / 10, 0.0);
        level(&mut buf);
        let s = self.0.create_stream();
        s.accept_waveform(RATE as i32, &buf);
        self.0.decode(&s);
        let Some(r) = s.get_result() else { return (String::new(), 0.0) };
        let p = &r.ys_log_probs;
        let conf = if p.is_empty() { 1.0 } else { (p.iter().sum::<f32>() / p.len() as f32).exp() };
        (r.text.trim().to_string(), conf)
    }
}

pub fn threads() -> i32 {
    // Половина ядер, но не больше четырёх: дальше скорость почти не растёт.
    std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4) as i32)
}

/// Убирает постоянную составляющую и подтягивает громкость тихого микрофона.
fn level(s: &mut [f32]) {
    let mean = s.iter().sum::<f32>() / s.len().max(1) as f32;
    s.iter_mut().for_each(|v| *v -= mean);
    let peak = s.iter().fold(0f32, |m, v| m.max(v.abs()));
    if peak > 0.005 && peak < 0.5 {
        let g = (0.5 / peak).min(8.0);
        s.iter_mut().for_each(|v| *v *= g);
    }
}

/// Нарезка потока на фразы. Отдельно от распознавания, чтобы проверять без микрофона.
struct Cutter {
    vad: VoiceActivityDetector,
    window: Vec<f32>,
    pre: Vec<f32>,
    phrase: Vec<f32>,
    in_speech: bool,
    voiced: usize,
    silence: usize,
    since_partial: usize,
    during_tts: bool,
}

enum Cut {
    Start,
    Partial(Vec<f32>),
    End(Option<(Vec<f32>, bool)>),
}

impl Cutter {
    fn new() -> Result<Self, String> {
        let cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(models::vad_model().map_err(|e| e.to_string())?.to_string_lossy().into_owned()),
                threshold: 0.5,
                min_silence_duration: 0.1,
                min_speech_duration: 0.1,
                window_size: WINDOW as i32,
                max_speech_duration: 30.0,
            },
            sample_rate: RATE as i32,
            num_threads: 1,
            ..Default::default()
        };
        Ok(Self {
            vad: VoiceActivityDetector::create(&cfg, 60.0).ok_or("детектор речи не загрузился")?,
            window: vec![],
            pre: vec![],
            phrase: vec![],
            in_speech: false,
            voiced: 0,
            silence: 0,
            since_partial: 0,
            during_tts: false,
        })
    }

    fn reset(&mut self) {
        self.vad.reset();
        self.vad.clear();
        self.window.clear();
        self.pre.clear();
        self.finish();
    }

    fn finish(&mut self) -> Vec<f32> {
        self.in_speech = false;
        self.voiced = 0;
        self.silence = 0;
        self.since_partial = 0;
        std::mem::take(&mut self.phrase)
    }

    fn feed(&mut self, chunk: &[f32], tts: bool, out: &mut Vec<Cut>) {
        self.window.extend_from_slice(chunk);
        while self.window.len() >= WINDOW {
            let w: Vec<f32> = self.window.drain(..WINDOW).collect();
            self.vad.accept_waveform(&w);
            while !self.vad.is_empty() {
                self.vad.pop(); // куски библиотеки не нужны — режем сами
            }
            let speech = self.vad.detected();
            if !self.in_speech {
                self.pre.extend_from_slice(&w);
                let extra = self.pre.len().saturating_sub(PRE_ROLL);
                self.pre.drain(..extra);
                if speech {
                    self.in_speech = true;
                    self.during_tts = tts;
                    self.phrase = std::mem::take(&mut self.pre);
                    self.voiced = RATE / 10;
                    out.push(Cut::Start);
                }
                continue;
            }
            self.phrase.extend_from_slice(&w);
            self.during_tts |= tts;
            self.since_partial += WINDOW;
            if speech {
                self.voiced += WINDOW;
                self.silence = 0;
            } else {
                self.silence += WINDOW;
            }
            if self.silence >= END_SILENCE || self.phrase.len() >= MAX_PHRASE {
                let ok = self.voiced >= MIN_VOICED;
                let cut = self.silence.saturating_sub(KEEP_TAIL);
                let tts = self.during_tts;
                let mut p = self.finish();
                p.truncate(p.len() - cut);
                out.push(Cut::End(ok.then_some((p, tts))));
            } else if self.since_partial >= RATE * 6 / 10 && self.phrase.len() < RATE * 12 {
                self.since_partial = 0;
                out.push(Cut::Partial(self.phrase.clone()));
            }
        }
    }
}

pub struct Engine {
    pub recognizer: Arc<Recognizer>,
    cutter: Mutex<Cutter>,
    jobs: mpsc::SyncSender<Job>,
    on: Arc<dyn Fn(Event) + Send + Sync>,
}

impl Engine {
    pub fn new(on: impl Fn(Event) + Send + Sync + 'static) -> Result<Arc<Self>, String> {
        let recognizer = Arc::new(Recognizer::load()?);
        let on: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(on);
        let (jobs, rx) = mpsc::sync_channel::<Job>(4);
        let (r, cb) = (recognizer.clone(), on.clone());
        std::thread::spawn(move || {
            while let Ok(job) = rx.recv() {
                match job {
                    Job::Partial(s) => {
                        let (t, _) = r.run(&s);
                        if !t.is_empty() {
                            cb(Event::Partial(t));
                        }
                    }
                    Job::Phrase(s, tts) => {
                        let at = std::time::Instant::now();
                        let (t, conf) = r.run(&s);
                        cb(Event::Done(judge(t, conf, tts, at.elapsed().as_millis() as u32)));
                    }
                }
            }
        });
        Ok(Arc::new(Self { recognizer, cutter: Mutex::new(Cutter::new()?), jobs, on }))
    }

    pub fn feed(&self, chunk: &[f32], tts: bool) {
        let mut cuts = vec![];
        self.cutter.lock().unwrap().feed(chunk, tts, &mut cuts);
        for c in cuts {
            match c {
                Cut::Start => (self.on)(Event::Hearing),
                // Черновик — по возможности: занят распознаватель, значит пропускаем.
                Cut::Partial(p) => drop(self.jobs.try_send(Job::Partial(p))),
                Cut::End(None) => (self.on)(Event::Done(None)),
                Cut::End(Some((p, tts))) => {
                    (self.on)(Event::Transcribing);
                    if self.jobs.try_send(Job::Phrase(p, tts)).is_err() {
                        (self.on)(Event::Done(None));
                    }
                }
            }
        }
    }

    pub fn reset(&self) {
        self.cutter.lock().unwrap().reset();
    }
}

fn judge(t: String, confidence: f32, during_tts: bool, millis: u32) -> Option<Heard> {
    let norm = text::for_commands(&t);
    if norm.chars().count() < 2 {
        return None;
    }
    let rejected = confidence < REJECT_BELOW && !text::would_trigger(&norm);
    Some(Heard { text: t, confidence, rejected, during_tts, millis })
}
