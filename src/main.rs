#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod commands;
mod core;
mod dictation;
mod llm;
mod log;
mod macros;
mod models;

mod music;
mod net;
mod overlay;
mod reminders;
mod settings;
mod shell;
mod speech;
mod speechtext;
mod telegram;
mod text;
mod tts;
mod tuya;
mod ui;
mod weather;
mod win;

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

static VISIBLE: AtomicBool = AtomicBool::new(true);

pub fn win_visible() -> bool {
    VISIBLE.load(SeqCst)
}

pub fn set_visible(on: bool) {
    VISIBLE.store(on, SeqCst);
}

struct Window {
    app: ui::App,
    #[cfg(debug_assertions)]
    shots: shots::Shots,
}

impl eframe::App for Window {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && cfg!(windows) {
            // Крестик прячет окно к часам, выход — в меню значка.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            shell::hide_window();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        #[cfg(debug_assertions)]
        self.shots.step(ui.ctx(), &mut self.app);
        self.app.show(ui);
    }
}

fn main() -> eframe::Result {
    log::install_panic_hook();
    if let Some(i) = std::env::args().position(|a| a == "--download") {
        use models::Part::{Brain, Hear, Voice};
        let parts = if std::env::args().nth(i + 1).as_deref() == Some("brain") { vec![Brain] } else { vec![Hear, Voice] };
        for p in parts {
            let r = models::fetch_now(p);
            println!("{}: {}", p.title(), r.as_ref().map_or_else(|e| format!("⚠ {e:#}"), |_| "скачано".into()));
            if r.is_err() {
                std::process::exit(1);
            }
        }
        if !std::env::args().any(|a| a == "--self-test") {
            std::process::exit(0);
        }
    }
    if std::env::args().any(|a| a == "--self-test") {
        std::process::exit(self_test());
    }
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--ask") {
        // Вопросы нейросети из командной строки: проверить модель без микрофона.
        for q in &args[i + 1..] {
            let t = std::time::Instant::now();
            let mut first = None;
            let r = llm::ask(q, |_| {
                first.get_or_insert_with(|| t.elapsed());
                true
            });
            println!("{q}\n  → {} (первое слово {:?}, всего {:?})", r.unwrap_or_else(|e| format!("⚠ {e:#}")), first.unwrap_or_default(), t.elapsed());
        }
        llm::shutdown();
        return Ok(());
    }
    if !win::single_instance() {
        return Ok(());
    }
    let tray = std::env::args().any(|a| a == "--tray") && cfg!(windows);
    set_visible(!tray);
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo-256.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Vibe")
            .with_inner_size([460.0, 760.0])
            .with_min_inner_size([400.0, 600.0])
            .with_decorations(false)
            .with_visible(!tray)
            .with_icon(icon),
        centered: true,
        ..Default::default()
    };
    let r = eframe::run_native("Vibe", options, Box::new(|cc| {
        ui::setup(&cc.egui_ctx);
        core::attach(&cc.egui_ctx);
        shell::start(shell::window_handle(cc));
        #[cfg(debug_assertions)]
        let shots = shots::Shots::from_env();
        #[cfg(debug_assertions)]
        let idle = shots.active();
        #[cfg(not(debug_assertions))]
        let idle = false;
        if !idle {
            core::start();
        }
        Ok(Box::new(Window { app: ui::App::new(), #[cfg(debug_assertions)] shots }))
    }));
    if let Err(e) = &r {
        log::error(&format!("окно не открылось: {e}"));
        win::alert("Окно не открылось. Обычно помогает обновить драйвер видеокарты. Подробности в файле crash.log.");
    }
    llm::shutdown();
    r
}

/// Проверка без окна: синтезирует фразу своим голосом, сам же её слышит
/// и находит команду. Работает там, где нет ни микрофона, ни колонок.
fn self_test() -> i32 {
    let run = || -> anyhow::Result<()> {
        use anyhow::{anyhow, ensure};
        let t = std::time::Instant::now();
        let v = tts::load().ok_or_else(|| anyhow!("нет голоса"))?;
        println!("голос загружен: {:?}", t.elapsed());
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::time::Instant::now();
        let e = speech::Engine::new(move |e| if let speech::Event::Done(h) = e { let _ = tx.send(h); }).map_err(|e| anyhow!(e))?;
        println!("слух загружен: {:?}", t.elapsed());
        for (say, want) in [
            ("Какая завтра погода в Москве?", "weather"), ("Поставь таймер на пять минут", "timer.set"), ("Включи свет", "light.on"),
            ("Громкость сорок процентов", "music.volume.set"), ("Открой ютуб", "open.youtube"), ("Почему небо голубое?", "ask"), ("Следующий трек", "music.next"),
        ] {
            let t = std::time::Instant::now();
            let (pcm, rate) = tts::synth(&v, say, 1, 0).ok_or_else(|| anyhow!("голос промолчал"))?;
            let spoke = t.elapsed();
            let mut s = vec![0.0; 8000];
            audio::Resampler::new(rate, audio::RATE).push(&pcm, &mut s);
            s.extend(vec![0.0; 16000]);
            for c in s.chunks(320) {
                e.feed(c, false);
            }
            let h = rx.recv_timeout(std::time::Duration::from_secs(30))?.ok_or_else(|| anyhow!("не услышал: {say}"))?;
            let id = commands::resolve(&text::for_commands(&h.text), &commands::Env::default()).map_or("-", |c| c.0.id);
            println!("«{say}» → «{}» → {id} (синтез {spoke:?}, распознавание {} мс, уверенность {:.2})", h.text, h.millis, h.confidence);
            ensure!(id == want, "ждал {want}");
        }
        Ok(())
    };
    match run() {
        Ok(()) => {
            println!("ОК");
            0
        }
        Err(e) => {
            println!("СБОЙ: {e:#}");
            1
        }
    }
}

/// Снимки всех экранов для проверки вида: VIBE_SHOTS=папка. Только в отладочной сборке.
#[cfg(debug_assertions)]
mod shots {
    use crate::core::{self, Kind, Phase};
    use crate::ui::{App, Page, SECTIONS};
    use eframe::egui::{self, *};
    use std::sync::{Arc, Mutex};

    pub struct Shots {
        dir: Option<String>,
        i: usize,
        wait: u32,
        got: Arc<Mutex<Option<Arc<ColorImage>>>>,
    }

    fn scenes() -> Vec<(String, Box<dyn Fn(&mut App)>)> {
        fn talk(a: &mut App, p: Phase, part: &str, lines: &[(Kind, &str)]) {
            a.page = Page::Talk;
            core::clear();
            for (k, t) in lines {
                core::feed(*k, t);
            }
            core::demo(p, part);
        }
        const DAY: &[(Kind, &str)] = &[
            (Kind::User, "Таймер на 10 минут"), (Kind::Bot, "Таймер на 10 минут"),
            (Kind::User, "Какая завтра погода"), (Kind::Bot, "Завтра, Москва: небольшой снег, от -6 до -2 градусов"),
        ];
        let mut v: Vec<(String, Box<dyn Fn(&mut App)>)> = vec![
            ("Разговор, микрофон выключен".into(), Box::new(|a| talk(a, Phase::Idle, "", &[]))),
            ("Разговор, слушает".into(), Box::new(|a| talk(a, Phase::Listening, "", &[]))),
            ("Разговор, слышит речь".into(), Box::new(|a| talk(a, Phase::Hearing, "Почему кошки мурчат", DAY))),
            ("Разговор, думает".into(), Box::new(|a| talk(a, Phase::Thinking, "", &[DAY, &[(Kind::User, "Почему кошки мурчат?")]].concat()))),
            ("Разговор, отвечает".into(), Box::new(|a| talk(a, Phase::Speaking, "", &[DAY, &[(Kind::User, "Почему кошки мурчат?"), (Kind::Bot, "Чаще всего от удовольствия: так кошка показывает, что ей спокойно. Но мурчат они и когда болит, это помогает им успокоиться.")]].concat()))),
            ("Разговор, просит подтвердить".into(), Box::new(|a| {
                talk(a, Phase::Listening, "", &[DAY, &[(Kind::User, "Напиши маме скоро буду")]].concat());
                crate::commands::demo_pending("Отправить Мама: «скоро буду»");
            })),
            ("Первый запуск".into(), Box::new(|a| {
                crate::commands::confirm("нет");
                talk(a, Phase::Idle, "", &[]);
                crate::models::demo(crate::models::State::Missing);
            })),
            ("Первый запуск, загрузка".into(), Box::new(|_| crate::models::demo(crate::models::State::Loading(0.42)))),
            ("Команды".into(), Box::new(|a| { crate::models::demo(crate::models::State::Ready); core::demo(Phase::Idle, ""); a.page = Page::Commands })),
            ("Свои команды".into(), Box::new(|a| { a.page = Page::Own })),
            ("Своя команда, редактор".into(), Box::new(|a| { a.page = Page::Own; a.demo_editor() })),
            ("Настройки".into(), Box::new(|a| { a.close_editor(); a.page = Page::Settings; a.open_section(None) })),
        ];
        for (s, name) in SECTIONS {
            v.push((format!("Настройки, {}", name.to_lowercase()), Box::new(move |a| { a.page = Page::Settings; a.open_section(Some(s)) })));
        }
        v
    }

    /// Мини-окно и плашка диктовки — отдельные окошки, снимаем их рисунок напрямую.
    fn overlays(dir: &str) {
        use crate::dictation::Badge;
        use crate::overlay;
        for (n, p) in [("молчит", Phase::Idle), ("слушает", Phase::Hearing), ("думает", Phase::Thinking), ("говорит", Phase::Speaking)] {
            overlay::mini(p, 0.8, 1.35, 3.0).unwrap().save_png(format!("{dir}/mini-{n}.png")).unwrap();
        }
        for (n, b) in [("слушает", Badge::Listening), ("печатает", Badge::Transcribing), ("готово", Badge::Inserted)] {
            overlay::badge(b, 0.8, 1.35, 3.0).unwrap().save_png(format!("{dir}/badge-{n}.png")).unwrap();
        }
    }

    impl Shots {
        pub fn from_env() -> Self {
            Self { dir: std::env::var("VIBE_SHOTS").ok(), i: 0, wait: 0, got: Default::default() }
        }
        pub fn active(&self) -> bool {
            self.dir.is_some()
        }
        pub fn step(&mut self, ctx: &egui::Context, app: &mut App) {
            let Some(dir) = &self.dir else { return };
            ctx.request_repaint();
            let list = scenes();
            let shot = self.got.lock().unwrap().take();
            if let Some(img) = shot {
                let px: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
                let name = format!("{dir}/{:02} {}.png", self.i + 1, list[self.i].0);
                image::save_buffer(name, &px, img.size()[0] as u32, img.size()[1] as u32, image::ColorType::Rgba8).unwrap();
                self.i += 1;
                self.wait = 0;
                if self.i == list.len() {
                    overlays(dir);
                    std::process::exit(0);
                }
                return;
            }
            if self.wait == 0 {
                (list[self.i].1)(app);
            }
            self.wait += 1;
            if self.wait == 45 {
                let got = self.got.clone();
                ctx.request_screenshot(move |img| *got.lock().unwrap() = Some(img));
            }
        }
    }
}
