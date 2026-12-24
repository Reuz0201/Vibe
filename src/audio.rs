//! Микрофон и динамики. Микрофон открываем в его родном формате и сами приводим
//! к 16 кГц моно — поэтому подходит любое устройство, а не только умеющее 16 кГц.

use crate::settings;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const RATE: u32 = 16_000;

fn name_of(d: &cpal::Device) -> String {
    d.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "Микрофон".into())
}

pub fn microphones() -> Vec<String> {
    let mut v: Vec<String> = cpal::default_host()
        .input_devices()
        .map(|it| it.map(|d| name_of(&d)).collect())
        .unwrap_or_default();
    v.dedup();
    v
}

/// Открытый микрофон. Пока жив — звук идёт в `sink`.
pub struct Mic {
    stop: Arc<AtomicBool>,
    pub name: String,
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Открывает выбранный микрофон, а если не вышло — системный и все остальные.
pub fn open_mic(sink: impl FnMut(&[f32]) + Send + 'static) -> Result<Mic, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let flag = stop.clone();
    let sink = Arc::new(Mutex::new(sink));
    // Поток аудио нельзя свободно передавать между потоками — держим его в своём.
    std::thread::spawn(move || {
        let host = cpal::default_host();
        let want = settings::with(|s| s.microphone_name.clone());
        let mut list: Vec<cpal::Device> = vec![];
        if !want.is_empty() {
            list.extend(host.input_devices().into_iter().flatten().filter(|d| name_of(d) == want));
        }
        list.extend(host.default_input_device());
        list.extend(host.input_devices().into_iter().flatten());
        if list.is_empty() {
            let _ = tx.send(Err("Микрофон не найден. Подключи его и попробуй снова.".to_string()));
            return;
        }
        let mut problems = vec![];
        for d in list {
            let name = name_of(&d);
            match input_stream(&d, sink.clone(), flag.clone()) {
                Ok(stream) => {
                    let _ = tx.send(Ok(name));
                    while !flag.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    drop(stream);
                    return;
                }
                Err(e) => problems.push(format!("{name}: {e}")),
            }
        }
        problems.dedup();
        let _ = tx.send(Err(format!("Микрофон не открылся. {}", problems.join("; "))));
    });
    let name = rx.recv_timeout(Duration::from_secs(8)).map_err(|_| {
        stop.store(true, Ordering::SeqCst);
        "Микрофон не ответил".to_string()
    })??;
    Ok(Mic { stop, name })
}

type Sink<F> = Arc<Mutex<F>>;

fn input_stream<F: FnMut(&[f32]) + Send + 'static>(d: &cpal::Device, sink: Sink<F>, stop: Arc<AtomicBool>) -> Result<cpal::Stream, String> {
    let cfg = d.default_input_config().map_err(|e| e.to_string())?;
    let sc: StreamConfig = cfg.clone().into();
    let s = match cfg.sample_format() {
        SampleFormat::F32 => build_in::<f32, F>(d, sc, sink, stop),
        SampleFormat::I16 => build_in::<i16, F>(d, sc, sink, stop),
        SampleFormat::I32 => build_in::<i32, F>(d, sc, sink, stop),
        SampleFormat::U8 => build_in::<u8, F>(d, sc, sink, stop),
        f => return Err(format!("формат {f} не поддерживается")),
    }?;
    s.play().map_err(|e| e.to_string())?;
    Ok(s)
}

fn build_in<T, F>(d: &cpal::Device, cfg: StreamConfig, sink: Sink<F>, stop: Arc<AtomicBool>) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
    F: FnMut(&[f32]) + Send + 'static,
{
    let ch = cfg.channels.max(1) as usize;
    let mut rs = Resampler::new(cfg.sample_rate, RATE);
    let (mut mono, mut out) = (vec![], vec![]);
    d.build_input_stream(
        cfg,
        move |data: &[T], _: &_| {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            mono.clear();
            mono.extend(data.chunks(ch).map(|f| f.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / ch as f32));
            out.clear();
            rs.push(&mono, &mut out);
            if !out.is_empty() {
                if let Ok(mut s) = sink.lock() {
                    s(&out);
                }
            }
        },
        |e| crate::log::error(&format!("микрофон: {e}")),
        None,
    )
    .map_err(|e| e.to_string())
}

/// Потоковая смена частоты. При понижении сначала срезаем верх (окно-синк),
/// иначе шипящие заворачиваются в слышимый диапазон и мешают распознаванию.
pub struct Resampler {
    step: f64,
    pos: f64,
    buf: Vec<f32>,
    fir: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let fir = if from > to {
            let n = 48i32;
            let fc = 0.46 * to as f64 / from as f64;
            let mut h: Vec<f64> = (-n..=n)
                .map(|i| {
                    let x = i as f64;
                    let sinc = if i == 0 { 2.0 * fc } else { (std::f64::consts::TAU * fc * x).sin() / (std::f64::consts::PI * x) };
                    sinc * (0.5 + 0.5 * (std::f64::consts::PI * x / (n as f64 + 1.0)).cos())
                })
                .collect();
            let sum: f64 = h.iter().sum();
            h.iter_mut().for_each(|v| *v /= sum);
            h.into_iter().map(|v| v as f32).collect()
        } else {
            vec![1.0]
        };
        Self { step: from as f64 / to as f64, pos: 0.0, buf: vec![0.0; fir.len() - 1], fir }
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buf.extend_from_slice(input);
        let taps = self.fir.len();
        let at = |i: usize| -> f32 { self.buf[i..i + taps].iter().zip(&self.fir).map(|(a, b)| a * b).sum() };
        while (self.pos as usize) + 1 + taps <= self.buf.len() {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            let a = at(i);
            out.push(if f == 0.0 { a } else { a + (at(i + 1) - a) * f });
            self.pos += self.step;
        }
        let used = (self.pos as usize).min(self.buf.len());
        self.buf.drain(..used);
        self.pos -= used as f64;
    }
}

// ---------------------------------------------------------------- воспроизведение

struct Out {
    /// Готовый звук и его частота.
    queue: Mutex<(VecDeque<f32>, u32)>,
    wake: Condvar,
    level: AtomicU32,
    playing: AtomicBool,
}

static OUT: LazyLock<Arc<Out>> = LazyLock::new(|| {
    let o = Arc::new(Out {
        queue: Mutex::new((VecDeque::new(), 44_100)),
        wake: Condvar::new(),
        level: AtomicU32::new(0),
        playing: AtomicBool::new(false),
    });
    let me = o.clone();
    std::thread::spawn(move || playback(me));
    o
});

pub fn play(samples: &[f32], rate: u32) {
    let mut q = OUT.queue.lock().unwrap();
    if q.1 != rate && q.0.is_empty() {
        q.1 = rate;
    }
    if q.1 == rate {
        q.0.extend(samples);
    } else {
        let mut v = vec![];
        Resampler::new(rate, q.1).push(samples, &mut v);
        q.0.extend(v);
    }
    OUT.playing.store(true, Ordering::SeqCst);
    OUT.wake.notify_one();
}

pub fn stop_playback() {
    OUT.queue.lock().unwrap().0.clear();
}

pub fn is_playing() -> bool {
    OUT.playing.load(Ordering::SeqCst)
}

/// Громкость того, что сейчас звучит, 0..1 — для волны на экране.
pub fn output_level() -> f32 {
    f32::from_bits(OUT.level.load(Ordering::Relaxed))
}

fn playback(o: Arc<Out>) {
    loop {
        {
            let q = o.queue.lock().unwrap();
            let _g = o.wake.wait_while(q, |q| q.0.is_empty()).unwrap();
        }
        // Устройство открываем только на время речи: так звук всегда идёт
        // в текущий динамик по умолчанию, даже если его переключили.
        if let Err(e) = play_queue(&o) {
            crate::log::error(&format!("звук: {e}"));
            o.queue.lock().unwrap().0.clear();
        }
        o.level.store(0, Ordering::Relaxed);
        if o.queue.lock().unwrap().0.is_empty() {
            o.playing.store(false, Ordering::SeqCst);
        }
    }
}

fn play_queue(o: &Arc<Out>) -> Result<(), String> {
    let d = cpal::default_host().default_output_device().ok_or("нет устройства вывода")?;
    let cfg = d.default_output_config().map_err(|e| e.to_string())?;
    let failed = Arc::new(AtomicBool::new(false));
    let sc: StreamConfig = cfg.clone().into();
    let s = match cfg.sample_format() {
        SampleFormat::F32 => build_out::<f32>(&d, sc, o.clone(), failed.clone()),
        SampleFormat::I16 => build_out::<i16>(&d, sc, o.clone(), failed.clone()),
        SampleFormat::I32 => build_out::<i32>(&d, sc, o.clone(), failed.clone()),
        SampleFormat::U8 => build_out::<u8>(&d, sc, o.clone(), failed.clone()),
        f => Err(format!("формат {f}")),
    }?;
    s.play().map_err(|e| e.to_string())?;
    let mut idle: Option<Instant> = None;
    loop {
        std::thread::sleep(Duration::from_millis(15));
        if failed.load(Ordering::SeqCst) {
            return Err("устройство вывода отключилось".into());
        }
        if !o.queue.lock().unwrap().0.is_empty() {
            idle = None;
            o.playing.store(true, Ordering::SeqCst);
            continue;
        }
        let t = *idle.get_or_insert_with(Instant::now);
        // Последний буфер ещё доигрывает в карте.
        if t.elapsed() > Duration::from_millis(180) {
            o.playing.store(false, Ordering::SeqCst);
        }
        if t.elapsed() > Duration::from_millis(1500) {
            return Ok(());
        }
    }
}

fn build_out<T: SizedSample + FromSample<f32>>(d: &cpal::Device, cfg: StreamConfig, o: Arc<Out>, failed: Arc<AtomicBool>) -> Result<cpal::Stream, String> {
    let ch = cfg.channels.max(1) as usize;
    let rate = cfg.sample_rate as f64;
    let (mut a, mut b, mut frac) = (0f32, 0f32, 1f64);
    d.build_output_stream(
        cfg,
        move |data: &mut [T], _: &_| {
            let mut q = o.queue.lock().unwrap();
            let step = q.1 as f64 / rate;
            let (mut sum, frames) = (0f32, data.len() / ch);
            for frame in data.chunks_mut(ch) {
                while frac >= 1.0 {
                    a = b;
                    b = q.0.pop_front().unwrap_or(0.0);
                    frac -= 1.0;
                }
                let v = a + (b - a) * frac as f32;
                frac += step;
                sum += v * v;
                frame.fill(T::from_sample(v.clamp(-1.0, 1.0)));
            }
            let level = ((sum / frames.max(1) as f32).sqrt() * 5.0).min(1.0);
            o.level.store(level.to_bits(), Ordering::Relaxed);
        },
        move |e| {
            if !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied) {
                failed.store(true, Ordering::SeqCst);
            }
        },
        None,
    )
    .map_err(|e| e.to_string())
}

/// Двойной сигнал таймера.
pub fn beep() {
    let r = 44_100f32;
    let mut v = vec![];
    for (f, ms) in [(880.0f32, 160.0f32), (0.0, 90.0), (1175.0, 220.0)] {
        let n = (r * ms / 1000.0) as usize;
        v.extend((0..n).map(|i| {
            let env = (i.min(n - i) as f32 / 400.0).min(1.0);
            (i as f32 / r * f * std::f32::consts::TAU).sin() * 0.18 * env
        }));
    }
    play(&v, 44_100);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_length_and_tone() {
        let src: Vec<f32> = (0..48_000).map(|i| (i as f32 / 48_000.0 * 440.0 * std::f32::consts::TAU).sin()).collect();
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = vec![];
        src.chunks(480).for_each(|c| r.push(c, &mut out));
        assert!((out.len() as i32 - 16_000).abs() < 60, "{}", out.len());
        let rms = (out[1000..15_000].iter().map(|v| v * v).sum::<f32>() / 14_000.0).sqrt();
        assert!((rms - 0.707).abs() < 0.02, "{rms}");
    }
}
