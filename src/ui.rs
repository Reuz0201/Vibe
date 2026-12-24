//! Окно. Главный экран — один цвет во всю ширину: он и есть настроение ассистента.
//! Молчит — тёмный, слушает — томатный, думает — жёлтый, говорит — мятный.
//! Нижний край цвета — волна голоса, под ней история разговора.

use crate::core::{self, Kind, Phase};
use crate::models::{self, Part, State};
use crate::settings::{self, Macro, Settings};
use crate::{audio, commands, dictation, llm, log, macros, music, reminders, telegram, tts, tuya, win};
use eframe::egui::{self, *};
use eframe::epaint::Mesh;
use egui_phosphor::regular as icon;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEEP: Color32 = Color32::from_rgb(0x0C, 0x23, 0x29);
const PETROL: Color32 = Color32::from_rgb(0x14, 0x3D, 0x46);
const LINE: Color32 = Color32::from_rgb(0x24, 0x4A, 0x53);
const LIGHT: Color32 = Color32::from_rgb(0xE9, 0xF4, 0xF1);
const QUIET: Color32 = Color32::from_rgb(0x93, 0xB3, 0xB4);
const INK: Color32 = Color32::from_rgb(0x15, 0x12, 0x0E);
const TOMATO: Color32 = Color32::from_rgb(0xFF, 0x5C, 0x3A);
const YELLOW: Color32 = Color32::from_rgb(0xF6, 0xC9, 0x2F);
const MINT: Color32 = Color32::from_rgb(0x72, 0xE3, 0xB4);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Talk,
    Commands,
    Own,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Voice,
    Hearing,
    Brain,
    Dictation,
    Music,
    Telegram,
    Light,
    System,
}

pub const SECTIONS: [(Section, &str); 8] = [
    (Section::Voice, "Голос"),
    (Section::Hearing, "Слух"),
    (Section::Brain, "Нейронка"),
    (Section::Dictation, "Диктовка"),
    (Section::Music, "Музыка"),
    (Section::Telegram, "Телеграм"),
    (Section::Light, "Умный свет"),
    (Section::System, "Система"),
];

struct Editor {
    /// None — новая команда.
    index: Option<usize>,
    m: Macro,
    message: String,
}

pub struct App {
    pub page: Page,
    pub section: Option<Section>,
    draft: Settings,
    input: String,
    search: String,
    editor: Option<Editor>,
    color: [f32; 3],
    level: f32,
    phase_t: f32,
    spoke: Option<Instant>,
    was: Phase,
    mics: Vec<String>,
    mics_at: Option<Instant>,
    autostart: bool,
    code: String,
    notice: String,
}

fn big(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("big".into()))
}
fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}
fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn setup(ctx: &Context) {
    let mut f = FontDefinitions::default();
    let fallback = f.families[&FontFamily::Proportional].clone();
    for (name, bytes) in [
        ("onest", &include_bytes!("../assets/fonts/Onest-Regular.ttf")[..]),
        ("onest-bold", &include_bytes!("../assets/fonts/Onest-SemiBold.ttf")[..]),
        ("unbounded", &include_bytes!("../assets/fonts/Unbounded-SemiBold.ttf")[..]),
    ] {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    let with = |n: &str| std::iter::once(n.to_string()).chain(fallback.clone()).collect::<Vec<_>>();
    f.families.insert(FontFamily::Proportional, with("onest"));
    f.families.insert(FontFamily::Name("bold".into()), with("onest-bold"));
    f.families.insert(FontFamily::Name("big".into()), with("unbounded"));
    egui_phosphor::add_to_fonts(&mut f, egui_phosphor::Variant::Regular);
    ctx.set_fonts(f);
    ctx.set_theme(Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.interaction.selectable_labels = true;
        s.interaction.tooltip_delay = 0.4;
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.scroll = style::ScrollStyle { bar_width: 5.0, floating: true, ..s.spacing.scroll };
        s.text_styles.insert(TextStyle::Body, body(15.0));
        s.text_styles.insert(TextStyle::Button, body(15.0));
        let v = &mut s.visuals;
        v.override_text_color = Some(LIGHT);
        v.panel_fill = DEEP;
        v.window_fill = PETROL;
        v.extreme_bg_color = PETROL;
        v.selection.bg_fill = Color32::from_rgb(0x2F, 0x7A, 0x74);
        v.selection.stroke = Stroke::new(1.0, LIGHT);
        v.text_cursor.stroke = Stroke::new(2.0, MINT);
        v.popup_shadow = Shadow::NONE;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.menu_corner_radius = 10.into();
        v.weak_text_color = Some(QUIET);
    });
}

impl App {
    pub fn new() -> Self {
        Self {
            page: Page::Talk,
            section: None,
            draft: settings::get(),
            input: String::new(),
            search: String::new(),
            editor: None,
            color: rgb(PETROL),
            level: 0.0,
            phase_t: 0.0,
            spoke: None,
            was: Phase::Idle,
            mics: vec![],
            mics_at: None,
            autostart: win::autostart(),
            code: String::new(),
            notice: String::new(),
        }
    }

    pub fn open_section(&mut self, s: Option<Section>) {
        self.section = s;
        self.draft = settings::get();
        self.notice.clear();
        self.code.clear();
    }

    #[cfg(debug_assertions)]
    pub fn demo_editor(&mut self) {
        let m = Macro { phrase: "Поехали".into(), action: "Scenario".into(), argument: "включи свет; громкость 40; включи музыку".into(), enabled: true };
        self.editor = Some(Editor { index: Some(0), m, message: String::new() });
    }

    #[cfg(debug_assertions)]
    pub fn close_editor(&mut self) {
        self.editor = None;
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let phase = core::phase();
        self.animate(&ctx, phase);
        let full = ui.max_rect();
        let mood = self.mood();
        let talk = self.page == Page::Talk;
        ui.painter().rect_filled(full, 0.0, if talk { mood } else { DEEP });
        let (bar, rest) = full.split_top_bottom_at_y(full.top() + 46.0);
        let ink = if talk { on(mood) } else { LIGHT };
        if talk {
            self.talk(ui, full, rest, phase);
        } else {
            let mut u = ui.new_child(UiBuilder::new().max_rect(rest.shrink2(vec2(26.0, 0.0))).id_salt("page"));
            u.set_clip_rect(rest);
            match self.page {
                Page::Commands => self.commands(&mut u),
                Page::Own => self.own(&mut u),
                _ => self.settings(&mut u),
            }
        }
        self.bar(ui, bar, ink);
        resize_edges(ui, full);
    }

    fn mood(&self) -> Color32 {
        let c = self.color;
        Color32::from_rgb(c[0] as u8, c[1] as u8, c[2] as u8)
    }

    fn animate(&mut self, ctx: &Context, phase: Phase) {
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        let target = rgb(match phase {
            Phase::Idle => PETROL,
            Phase::Waking | Phase::Thinking => YELLOW,
            Phase::Listening | Phase::Hearing => TOMATO,
            Phase::Speaking => MINT,
        });
        let k = 1.0 - (-dt * 9.0).exp();
        let mut moving = false;
        for i in 0..3 {
            self.color[i] += (target[i] - self.color[i]) * k;
            if (target[i] - self.color[i]).abs() < 1.0 {
                self.color[i] = target[i];
            } else {
                moving = true;
            }
        }
        let want = match phase {
            Phase::Idle => 0.0,
            Phase::Speaking => (audio::output_level() * 1.3).clamp(0.12, 1.0),
            Phase::Thinking | Phase::Waking => 0.22,
            _ => core::level().max(0.07),
        };
        let up = if want > self.level { 18.0 } else { 6.0 };
        self.level += (want - self.level) * (1.0 - (-dt * up).exp());
        self.phase_t += dt;
        if self.was == Phase::Speaking && phase != Phase::Speaking {
            self.spoke = Some(Instant::now());
        }
        self.was = phase;
        if phase != Phase::Idle || moving || self.level > 0.01 {
            // В тишине хватает 30 кадров, на голосе — плавно.
            let ms = if matches!(phase, Phase::Listening) && self.level < 0.12 && !moving { 33 } else { 16 };
            ctx.request_repaint_after(Duration::from_millis(ms));
        } else if reminders::is_ringing() || models::Part::ALL.iter().any(|p| matches!(models::state(*p), State::Loading(_) | State::Unpacking)) {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    // ------------------------------------------------------------ верхняя строка

    fn bar(&mut self, ui: &mut Ui, r: Rect, ink: Color32) {
        let drag = ui.interact(r, Id::new("bar"), Sense::click_and_drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max));
        }
        let mut x = r.left() + 26.0;
        for (p, t) in [(Page::Talk, "Разговор"), (Page::Commands, "Команды"), (Page::Own, "Свои"), (Page::Settings, "Настройки")] {
            let here = self.page == p;
            let g = ui.painter().layout_no_wrap(t.into(), if here { bold(14.0) } else { body(14.0) }, ink);
            let hit = Rect::from_min_size(pos2(x - 7.0, r.top() + 8.0), vec2(g.size().x + 14.0, 30.0));
            let resp = ui.interact(hit, Id::new(("tab", t)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            resp.widget_info(|| WidgetInfo::selected(WidgetType::Tab, true, here, t));
            let a = if here || resp.hovered() { 1.0 } else { 0.72 };
            let pos = pos2(x, r.center().y - g.size().y / 2.0);
            if here {
                let y = pos.y + g.size().y + 3.0;
                ui.painter().rect_filled(Rect::from_min_max(pos2(x, y), pos2(x + g.size().x, y + 2.5)), 0.0, ink);
            }
            focus_ring(ui, &resp, hit, ink);
            x += g.size().x + 20.0;
            ui.painter().galley_with_override_text_color(pos, g, ink.gamma_multiply(a));
            if resp.clicked() {
                self.page = p;
                self.open_section(None);
                self.editor = None;
            }
        }
        for (i, (ic, tip)) in [(icon::X, "Спрятать к часам"), (icon::MINUS, "Свернуть")].into_iter().enumerate() {
            let hit = Rect::from_center_size(pos2(r.right() - 26.0 - 32.0 * i as f32, r.center().y), vec2(30.0, 30.0));
            let resp = ui.interact(hit, Id::new(("win", i)), Sense::click()).on_hover_text(tip);
            if resp.hovered() {
                ui.painter().rect_filled(hit, 8.0, ink.gamma_multiply(0.14));
            }
            ui.painter().text(hit.center(), Align2::CENTER_CENTER, ic, body(16.0), ink);
            if resp.clicked() {
                ui.ctx().send_viewport_cmd(if i == 0 { ViewportCommand::Close } else { ViewportCommand::Minimized(true) });
            }
        }
    }

    // ------------------------------------------------------------ разговор

    fn talk(&mut self, ui: &mut Ui, full: Rect, rest: Rect, phase: Phase) {
        let mood = self.mood();
        let ink = on(mood);
        let edge = (full.top() + full.height() * 0.6).max(rest.top() + 220.0);
        self.wave(ui, full, edge);

        let pad = 26.0;
        let stage = Rect::from_min_max(pos2(full.left() + pad, rest.top() + 14.0), pos2(full.right() - pad, edge - 88.0));
        let controls = Rect::from_min_max(pos2(stage.left(), edge - 80.0), pos2(stage.right(), edge - 40.0));
        let ready = [Part::Hear, Part::Voice].iter().all(|p| models::state(*p) == State::Ready);
        if !ready {
            self.first_run(ui, stage, controls, ink);
        } else {
            let pending = commands::pending();
            let click = ui.interact(stage.expand2(vec2(pad, 10.0)), Id::new("stage"), Sense::click());
            click.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, if core::is_listening() { "Перестать слушать" } else { "Слушать" }));
            focus_ring(ui, &click, stage.expand(8.0), ink);
            if click.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                if tts::is_speaking() { core::hush() } else { core::toggle_listening() }
            }
            let (text, sub) = self.headline(phase, pending.is_some());
            fit_text(ui, stage, &text, &sub, ink);
            if pending.is_some() {
                let mut u = ui.new_child(UiBuilder::new().max_rect(controls).layout(Layout::left_to_right(Align::Center)));
                if pill(&mut u, "Да", ink, mood, true).clicked() {
                    core::submit("да");
                }
                if pill(&mut u, "Нет", ink, mood, false).clicked() {
                    core::submit("нет");
                }
            } else {
                self.quick(ui, controls, ink);
            }
        }
        self.history(ui, Rect::from_min_max(pos2(full.left(), edge + 26.0), full.max));
    }

    /// Большие слова на экране и подпись под ними.
    fn headline(&self, phase: Phase, pending: bool) -> (String, String) {
        let lines = core::lines();
        let last = |k: Kind| lines.iter().rev().find(|l| l.kind == k);
        let fresh = |l: &core::Line| (reminders::now() - l.at).num_seconds() < 25;
        if pending || phase == Phase::Speaking {
            if let Some(l) = last(Kind::Bot) {
                return (l.text.clone(), if pending { String::new() } else { "Нажми сюда, чтобы я замолчал".into() });
            }
        }
        match phase {
            Phase::Waking => ("Просыпаюсь".into(), String::new()),
            Phase::Hearing => {
                let p = core::partial();
                (if p.is_empty() { "Слышу".into() } else { p }, String::new())
            }
            Phase::Thinking => {
                // Ответ уже пишется — показываем его, а не вопрос.
                match lines.last() {
                    Some(l) if l.kind == Kind::Bot => (l.text.clone(), String::new()),
                    _ => (last(Kind::User).map_or("Думаю".into(), |l| l.text.clone()), "Думаю".into()),
                }
            }
            _ => {
                let sub = match (phase, settings::with(|s| s.wake_word_enabled)) {
                    (Phase::Listening, true) => "Жду, когда позовёшь: «Вайб»",
                    (Phase::Listening, _) => "Говори как обычно. Нажми сюда, чтобы я отключился",
                    _ => "Микрофон выключен",
                };
                match lines.last() {
                    Some(l) if l.kind != Kind::User && fresh(l) => (l.text.clone(), sub.into()),
                    _ if phase == Phase::Listening => ("Слушаю".into(), sub.into()),
                    _ => ("Нажми и говори".into(), sub.into()),
                }
            }
        }
    }

    fn quick(&mut self, ui: &mut Ui, r: Rect, ink: Color32) {
        let mut u = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Center)));
        let (sound, name) = settings::with(|s| (s.tts_enabled, s.wake_word_enabled));
        if chip(&mut u, if sound { icon::SPEAKER_HIGH } else { icon::SPEAKER_SLASH }, if sound { "Отвечаю вслух" } else { "Отвечаю молча" }, ink) {
            settings::update(|s| s.tts_enabled = !sound);
            if sound {
                tts::stop();
            }
        }
        if chip(&mut u, icon::USER_SOUND, if name { "Только на «Вайб»" } else { "Откликаюсь всегда" }, ink) {
            settings::update(|s| s.wake_word_enabled = !name);
        }
    }

    fn first_run(&mut self, ui: &mut Ui, stage: Rect, controls: Rect, ink: Color32) {
        let states = [Part::Hear, Part::Voice].map(|p| (p, models::state(p)));
        let total: u32 = states.iter().map(|s| s.0.megabytes()).sum();
        let done: f32 = states.iter().map(|(p, s)| p.megabytes() as f32 * match s {
            State::Ready | State::Unpacking => 1.0,
            State::Loading(f) => *f,
            _ => 0.0,
        }).sum();
        let failed = states.iter().find_map(|(_, s)| if let State::Failed(e) = s { Some(e.clone()) } else { None });
        let busy = states.iter().any(|(_, s)| matches!(s, State::Loading(_) | State::Unpacking));
        let missing = states.iter().any(|(_, s)| matches!(s, State::Missing | State::Failed(_)));
        let (t, sub) = if let Some(e) = failed.filter(|_| !busy) {
            ("Не скачалось".to_string(), e)
        } else if busy {
            (format!("{:.0}%", (done / total as f32 * 100.0).min(99.0)), match models::trouble() {
                Some(e) => format!("Пробую ещё раз: {e}"),
                None if done < 0.5 => "Соединяюсь".into(),
                None => format!("Качаю слух и голос: {done:.0} из {total} МБ. Дальше интернет для них не нужен"),
            })
        } else {
            ("Дай мне уши и голос".into(), format!("Один раз скачаю {total} МБ, дальше всё работает прямо на твоём компьютере"))
        };
        fit_text(ui, stage, &t, &sub, ink);
        if missing && !busy {
            let mut u = ui.new_child(UiBuilder::new().max_rect(controls).layout(Layout::left_to_right(Align::Center)));
            if pill(&mut u, "Скачать", ink, self.mood(), true).clicked() {
                core::fetch_basics();
            }
        }
    }

    /// Нижняя, тёмная часть окна с волнистым верхом.
    fn wave(&self, ui: &Ui, full: Rect, y: f32) {
        let n = (full.width() / 5.0) as usize;
        let t = self.phase_t;
        let a = self.level * 34.0;
        let mut m = Mesh::default();
        // Шаг за правый край, чтобы там не осталось щели.
        for i in 0..=n + 1 {
            let u = i as f32 / n as f32;
            let x = full.left() + full.width() * u;
            // Три волны с разной скоростью: форма не повторяется на глаз.
            let w = (u * 9.0 + t * 3.1).sin() * 0.55 + (u * 21.0 - t * 5.3).sin() * 0.3 + (u * 41.0 + t * 8.0).sin() * 0.15;
            let env = (u * std::f32::consts::PI).sin().max(0.0).powf(0.6);
            m.colored_vertex(pos2(x, y + w * a * env), DEEP);
            m.colored_vertex(pos2(x, full.bottom()), DEEP);
            if i > 0 {
                let k = i as u32 * 2;
                m.add_triangle(k - 2, k - 1, k);
                m.add_triangle(k - 1, k, k + 1);
            }
        }
        ui.painter().add(Shape::mesh(m));
    }

    fn history(&mut self, ui: &mut Ui, r: Rect) {
        let (list, bottom) = r.split_top_bottom_at_y(r.bottom() - 62.0);
        let mut u = ui.new_child(UiBuilder::new().max_rect(list.shrink2(vec2(26.0, 0.0))).id_salt("history"));
        let lines = core::lines();
        ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(&mut u, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            if lines.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("Попробуй сказать").font(body(13.5)).color(QUIET));
                for s in ["Какая завтра погода", "Таймер на 5 минут", "Почему кошки мурчат"] {
                    let resp = ui.add(Label::new(RichText::new(s).font(bold(16.0))).sense(Sense::click())).on_hover_cursor(CursorIcon::PointingHand);
                    if resp.clicked() {
                        core::submit(s);
                    }
                }
            }
            for l in &lines {
                match l.kind {
                    Kind::User => {
                        ui.add_space(9.0);
                        ui.label(RichText::new(&l.text).font(body(14.0)).color(QUIET));
                    }
                    Kind::Bot => {
                        ui.label(RichText::new(&l.text).font(bold(16.0)));
                    }
                    Kind::Note => {
                        ui.label(RichText::new(&l.text).font(body(14.0)).color(MINT));
                    }
                    Kind::Error => {
                        ui.label(RichText::new(&l.text).font(body(14.0)).color(Color32::from_rgb(0xFF, 0x9B, 0x80)));
                    }
                }
            }
            ui.add_space(8.0);
        });
        let field = Rect::from_min_max(pos2(bottom.left() + 26.0, bottom.top() + 6.0), pos2(bottom.right() - 26.0, bottom.bottom() - 14.0));
        ui.painter().rect_filled(field, 12.0, PETROL);
        let (text, send) = field.split_left_right_at_x(field.right() - 44.0);
        let mut u = ui.new_child(UiBuilder::new().max_rect(text.shrink2(vec2(14.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
        let resp = u.add(TextEdit::singleline(&mut self.input).id(Id::new("ask")).hint_text(RichText::new("Напиши, если говорить неудобно").color(QUIET))
            .frame(Frame::NONE).font(body(15.0)).desired_width(f32::INFINITY));
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let b = ui.interact(send, Id::new("send"), Sense::click()).on_hover_text("Отправить");
        b.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Отправить"));
        let c = if self.input.trim().is_empty() { QUIET } else { MINT };
        ui.painter().text(send.center(), Align2::CENTER_CENTER, icon::ARROW_UP, body(20.0), c);
        if (enter || b.clicked()) && !self.input.trim().is_empty() {
            core::submit(&std::mem::take(&mut self.input));
            resp.request_focus();
        }
    }

    // ------------------------------------------------------------ команды

    fn commands(&mut self, ui: &mut Ui) {
        ui.add_space(14.0);
        title(ui, "Что я умею");
        text_field(ui, &mut self.search, "Найти команду", false);
        ui.add_space(4.0);
        let q = self.search.trim().to_lowercase();
        let own = settings::with(|s| s.macros.clone());
        let mut pick = None;
        scroll(ui, "commands", |ui| {
            let fits = |t: &str| q.is_empty() || t.to_lowercase().contains(&q);
            let mut any = false;
            let own: Vec<_> = own.iter().filter(|m| m.enabled && fits(&m.phrase)).collect();
            if !own.is_empty() {
                any = true;
                heading(ui, "Свои");
                for m in own {
                    if example_row(ui, macros::action_name(&m.action), &[&m.phrase]) {
                        pick = Some(m.phrase.clone());
                    }
                }
            }
            let mut cats: Vec<&str> = vec![];
            for c in commands::ALL.iter().filter(|c| !c.examples.is_empty()) {
                if !cats.contains(&c.category) {
                    cats.push(c.category);
                }
            }
            for cat in cats {
                let list: Vec<_> = commands::ALL.iter().filter(|c| c.category == cat && !c.examples.is_empty())
                    .filter(|c| fits(c.title) || fits(cat) || c.examples.iter().any(|e| fits(e))).collect();
                if list.is_empty() {
                    continue;
                }
                any = true;
                heading(ui, cat);
                for c in list {
                    if example_row(ui, c.title, c.examples) {
                        pick = Some(c.examples[0].to_string());
                    }
                }
            }
            if !any {
                ui.add_space(20.0);
                ui.label(RichText::new("Такой команды нет").font(bold(17.0)));
                hint(ui, "Её можно сделать самому во вкладке «Свои». А на вопросы отвечает нейронка.");
            }
        });
        if let Some(t) = pick {
            // Не выполняем сразу: среди команд есть «выключи компьютер».
            self.input = t;
            self.page = Page::Talk;
            ui.memory_mut(|m| m.request_focus(Id::new("ask")));
        }
    }

    // ------------------------------------------------------------ свои команды

    fn own(&mut self, ui: &mut Ui) {
        ui.add_space(14.0);
        if self.editor.is_some() {
            self.edit(ui);
            return;
        }
        title(ui, "Свои команды");
        hint(ui, "Скажи свою фразу, и я сделаю, что ты настроил.");
        ui.add_space(4.0);
        let all = settings::with(|s| s.macros.clone());
        let mut open = None;
        if button(ui, "Добавить команду", true).clicked() {
            open = Some(Editor { index: None, m: Macro { action: "Launch".into(), enabled: true, ..Default::default() }, message: String::new() });
        }
        ui.add_space(6.0);
        scroll(ui, "own", |ui| {
            for (i, m) in all.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.set_min_height(54.0);
                    let mut on = m.enabled;
                    let w = ui.available_width() - 60.0;
                    let r = ui.scope(|ui| {
                        ui.set_width(w);
                        ui.vertical(|ui| {
                            ui.add_space(6.0);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.add(Label::new(RichText::new(&m.phrase).font(bold(17.0)).color(if on { LIGHT } else { QUIET })).truncate().selectable(false));
                            ui.add(Label::new(RichText::new(format!("{}: {}", macros::action_name(&m.action), m.argument)).font(body(13.5)).color(QUIET)).truncate().selectable(false));
                        });
                    }).response.interact(Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                    if r.clicked() {
                        open = Some(Editor { index: Some(i), m: m.clone(), message: String::new() });
                    }
                    if toggle(ui, &mut on, &m.phrase) {
                        settings::update(|s| if let Some(m) = s.macros.get_mut(i) { m.enabled = on });
                    }
                });
                line(ui);
            }
            if all.is_empty() {
                ui.add_space(10.0);
                hint(ui, "Например, фраза «поехали» и сценарий «включи свет; громкость 40; включи музыку».");
            }
        });
        if open.is_some() {
            self.editor = open;
        }
    }

    fn edit(&mut self, ui: &mut Ui) {
        let Some(e) = &mut self.editor else { return };
        let mut close = back(ui, "Свои команды");
        title(ui, if e.index.is_some() { "Изменить" } else { "Новая команда" });
        scroll(ui, "edit", |ui| {
            label(ui, "Когда я услышу");
            text_field(ui, &mut e.m.phrase, "поехали", false);
            label(ui, "Сделаю вот что");
            ui.horizontal_wrapped(|ui| {
                for (k, name, _) in macros::ACTIONS {
                    if choice(ui, name, e.m.action == k) {
                        e.m.action = k.into();
                    }
                }
            });
            let h = macros::ACTIONS.iter().find(|a| a.0 == e.m.action).map_or("", |a| a.2);
            text_field(ui, &mut e.m.argument, h.rsplit(": ").next().filter(|_| e.m.action != "Scenario").unwrap_or("включи свет; подожди 2; включи музыку"), false);
            hint(ui, h.split(": ").next().unwrap_or(""));
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if button(ui, "Сохранить", true).clicked() {
                    e.m.phrase = e.m.phrase.trim().into();
                    if crate::text::for_commands(&e.m.phrase).is_empty() || e.m.argument.trim().is_empty() {
                        e.message = "Нужны и фраза, и действие".into();
                    } else {
                        settings::update(|s| match e.index {
                            Some(i) if i < s.macros.len() => s.macros[i] = e.m.clone(),
                            _ => s.macros.push(e.m.clone()),
                        });
                        close = true;
                    }
                }
                if button(ui, "Проверить", false).clicked() {
                    e.message.clear();
                    let m = e.m.clone();
                    // Клавиши и текст пойдут в чужое окно: даём время на него переключиться.
                    let wait = matches!(m.action.as_str(), "Keys" | "Type");
                    if wait {
                        e.message = "Переключись в нужное окно, сделаю через 3 секунды".into();
                    }
                    std::thread::spawn(move || {
                        if wait {
                            std::thread::sleep(Duration::from_secs(3));
                        }
                        if let Err(x) = macros::run(&m.action, &m.argument) {
                            core::warn(&x);
                        }
                    });
                }
                if let Some(i) = e.index {
                    if button(ui, "Удалить", false).clicked() {
                        settings::update(|s| if i < s.macros.len() { s.macros.remove(i); });
                        close = true;
                    }
                }
            });
            if !e.message.is_empty() {
                ui.label(RichText::new(&e.message).color(YELLOW));
            }
        });
        if close {
            self.editor = None;
        }
    }

    // ------------------------------------------------------------ настройки

    fn settings(&mut self, ui: &mut Ui) {
        ui.add_space(14.0);
        let Some(s) = self.section else {
            title(ui, "Настройки");
            let mut go = None;
            scroll(ui, "sections", |ui| {
                for (s, name) in SECTIONS {
                    if section_row(ui, name, &summary(s)) {
                        go = Some(s);
                    }
                }
            });
            if go.is_some() {
                self.open_section(go);
            }
            return;
        };
        if back(ui, "Настройки") {
            self.open_section(None);
            return;
        }
        title(ui, SECTIONS.iter().find(|x| x.0 == s).unwrap().1);
        scroll(ui, ("section", s as usize), |ui| match s {
            Section::Voice => self.voice(ui),
            Section::Hearing => self.hearing(ui),
            Section::Brain => self.brain(ui),
            Section::Dictation => self.dictation(ui),
            Section::Music => self.music(ui),
            Section::Telegram => self.telegram(ui),
            Section::Light => self.light(ui),
            Section::System => self.system(ui),
        });
    }

    fn voice(&mut self, ui: &mut Ui) {
        switch(ui, "Отвечать вслух", "", |s| &mut s.tts_enabled);
        let now = settings::with(|s| s.tts_voice) as usize;
        for (name, range) in [("Женские голоса", 0..5usize), ("Мужские голоса", 5..10)] {
            label(ui, name);
            ui.horizontal_wrapped(|ui| {
                for i in range {
                    if choice(ui, tts::VOICES[i], i == now) {
                        settings::update(|s| s.tts_voice = i as i32);
                        tts::stop();
                        tts::say_now(&format!("Привет! Меня зовут {}, и теперь я говорю вот так.", tts::VOICES[i]));
                    }
                }
            });
        }
        hint(ui, "Нажми на имя, чтобы послушать и выбрать.");
        label(ui, "Скорость речи");
        if slider(ui, "Скорость речи", &mut self.draft.tts_rate, -10, 10) {
            let v = self.draft.tts_rate;
            settings::update(|s| s.tts_rate = v);
            tts::stop();
            tts::say_now("Вот с такой скоростью я буду отвечать.");
        }
        ui.horizontal(|ui| {
            hint(ui, "Медленнее");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| hint(ui, "Быстрее"));
        });
    }

    fn hearing(&mut self, ui: &mut Ui) {
        if self.mics_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.mics = if std::env::var_os("VIBE_SHOTS").is_some() { vec!["Микрофон (USB Audio)".into(), "Микрофон гарнитуры".into()] } else { audio::microphones() };
            self.mics_at = Some(Instant::now());
        }
        label(ui, "Микрофон");
        let now = settings::with(|s| s.microphone_name.clone());
        let mut pick = None;
        if radio(ui, "Как в Windows", now.is_empty()) {
            pick = Some(String::new());
        }
        for m in &self.mics {
            if radio(ui, m, *m == now) {
                pick = Some(m.clone());
            }
        }
        if let Some(p) = pick {
            settings::update(|s| s.microphone_name = p);
            core::reopen_mic();
        }
        let err = core::mic_error();
        if !err.is_empty() {
            ui.label(RichText::new(err).color(YELLOW));
        }
        label(ui, "Проверка");
        let on = core::is_listening();
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
        ui.painter().rect_filled(r, 5.0, PETROL);
        let w = r.width() * if on { core::level() } else { 0.0 };
        if w > 1.0 {
            ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(w.max(10.0), r.height())), 5.0, MINT);
        }
        if on {
            let t = core::partial();
            let last = core::lines().into_iter().rev().find(|l| l.kind == Kind::User).map(|l| l.text);
            hint(ui, &if !t.is_empty() { t } else { last.map_or("Скажи что-нибудь, полоска должна двигаться".into(), |l| format!("Услышал: {l}")) });
        } else {
            hint(ui, "Микрофон выключен.");
        }
        if button(ui, if on { "Выключить микрофон" } else { "Включить микрофон" }, false).clicked() {
            core::toggle_listening();
        }
        ui.add_space(6.0);
        line(ui);
        switch(ui, "Откликаться только на «Вайб»", "Удобно, когда в комнате разговаривают", |s| &mut s.wake_word_enabled);
        switch(ui, "Можно перебивать", "Скажи команду, не дожидаясь конца ответа", |s| &mut s.barge_in);
        switch(ui, "Слушать сразу после запуска", "", |s| &mut s.listen_on_start);
    }

    fn brain(&mut self, ui: &mut Ui) {
        hint(ui, "Отвечает на всё, что не похоже на команду.");
        let now = settings::with(|s| s.llm_provider.clone());
        ui.horizontal_wrapped(|ui| {
            for (k, name) in [("builtin", "Встроенная"), ("ollama", "Ollama"), ("claude", "Claude"), ("none", "Выключена")] {
                if choice(ui, name, now == k) {
                    settings::update(|s| {
                        s.llm_provider = k.into();
                        s.llm_model.clear();
                    });
                    self.draft = settings::get();
                    llm::forget();
                    if k != "builtin" {
                        std::thread::spawn(llm::shutdown);
                    }
                }
            }
        });
        ui.add_space(6.0);
        match now.as_str() {
            "builtin" => {
                ui.label(RichText::new(models::BRAIN_NAME).font(bold(17.0)));
                hint(ui, "Бесплатная, без ключей и регистрации. Работает на твоём компьютере и без интернета. Память занимает только пока отвечает и ещё пять минут после.");
                match models::state(Part::Brain) {
                    State::Ready => {
                        if win::has_vc_runtime() {
                            ui.label(RichText::new("Скачана и готова").color(MINT));
                        } else {
                            ui.label(RichText::new("Скачана, но в Windows нет библиотек Visual C++").color(YELLOW));
                            if ui.button("Поставить с сайта Microsoft").clicked() {
                                win::open(win::VC_REDIST);
                            }
                        }
                    }
                    State::Loading(f) if models::trouble().is_some() => progress(ui, f, &format!("Пробую ещё раз: {}", models::trouble().unwrap_or_default())),
                    State::Loading(f) => progress(ui, f, &format!("Качаю: {:.1} из {:.1} ГБ", f * Part::Brain.megabytes() as f32 / 1000.0, Part::Brain.megabytes() as f32 / 1000.0)),
                    State::Unpacking => progress(ui, 1.0, "Распаковываю"),
                    s => {
                        if let State::Failed(e) = &s {
                            ui.label(RichText::new(format!("Не скачалось: {e}")).color(YELLOW));
                        }
                        if button(ui, &format!("Скачать, {:.1} ГБ", Part::Brain.megabytes() as f32 / 1000.0), true).clicked() {
                            models::fetch(Part::Brain, |ok| if ok { core::note("Нейронка готова. Спроси меня о чём угодно") });
                        }
                        hint(ui, "Если связь оборвётся, продолжу с того же места.");
                    }
                }
            }
            "ollama" => {
                let mut c = labeled(ui, "Адрес", &mut self.draft.ollama_url, "http://127.0.0.1:11434", false);
                c |= labeled(ui, "Модель", &mut self.draft.llm_model, llm::OLLAMA_MODEL, false);
                self.commit(c, |s, d| (s.ollama_url, s.llm_model) = (d.ollama_url, d.llm_model));
            }
            "claude" => {
                let mut c = labeled(ui, "Ключ API", &mut self.draft.llm_api_key, "sk-ant-…", true);
                c |= labeled(ui, "Модель", &mut self.draft.llm_model, llm::CLAUDE_MODEL, false);
                self.commit(c, |s, d| (s.llm_api_key, s.llm_model) = (d.llm_api_key, d.llm_model));
                hint(ui, "Платно, по тарифам Anthropic. Вопросы уходят на их сервер.");
            }
            _ => {}
        }
        if now != "none" {
            ui.add_space(4.0);
            line(ui);
            switch(ui, "Отвечать на любую фразу", "Если выключить, нужно начинать с «спроси» или «расскажи»", |s| &mut s.llm_answer_all);
            if button(ui, "Забыть разговор", false).clicked() {
                core::clear();
            }
        }
    }

    fn dictation(&mut self, ui: &mut Ui) {
        let key = settings::with(|s| s.dictation_hold_key);
        hint(ui, &format!("Держи {} и говори. Отпустишь, и текст появится там, где стоит курсор, в любой программе.", dictation::key_name(key).replace("Правый", "правый")));
        switch(ui, "Диктовка включена", "", |s| &mut s.dictation_enabled);
        label(ui, "Какую клавишу держать");
        ui.horizontal_wrapped(|ui| {
            for (k, name) in dictation::KEYS {
                if choice(ui, name, k == key) {
                    settings::update(|s| s.dictation_hold_key = k);
                }
            }
        });
        label(ui, "Что можно говорить внутри");
        for (a, b) in [("«запятая», «точка», «вопросительный знак»", "поставлю знак"), ("«новая строка», «новый абзац»", "перейду дальше"), ("«удали последнее»", "сотру прошлую фразу")] {
            ui.label(RichText::new(a).font(bold(15.0)));
            hint(ui, b);
        }
    }

    fn music(&mut self, ui: &mut Ui) {
        hint(ui, "Пауза и переключение работают с любым плеером без настройки. Spotify нужен, чтобы включать песни по названию.");
        if music::connected() {
            ui.label(RichText::new("Spotify подключён").font(bold(17.0)).color(MINT));
            if button(ui, "Отключить", false).clicked() {
                music::forget();
            }
            return;
        }
        let mut c = labeled(ui, "Client ID", &mut self.draft.spotify_client_id, "", false);
        c |= labeled(ui, "Client Secret", &mut self.draft.spotify_client_secret, "", true);
        self.commit(c, |s, d| (s.spotify_client_id, s.spotify_client_secret) = (d.spotify_client_id.trim().into(), d.spotify_client_secret.trim().into()));
        hint(ui, "Их дают в кабинете разработчика Spotify. Там же впиши адрес возврата:");
        ui.horizontal(|ui| {
            ui.label(RichText::new(music::REDIRECT).font(bold(14.0)));
            if ui.add(Button::new(RichText::new(icon::COPY).size(17.0)).frame(false)).on_hover_text("Скопировать").clicked() {
                ui.copy_text(music::REDIRECT.into());
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if button(ui, "Войти в Spotify", true).clicked() {
                std::thread::spawn(|| match music::login() {
                    Ok(()) => core::note("Spotify подключён"),
                    Err(e) => core::warn(&format!("{e:#}")),
                });
            }
            if button(ui, "Открыть кабинет", false).clicked() {
                win::open("https://developer.spotify.com/dashboard");
            }
        });
        last_error(ui);
    }

    fn telegram(&mut self, ui: &mut Ui) {
        use telegram::Stage;
        let stage = telegram::stage();
        match &stage {
            Stage::In(name) => {
                ui.label(RichText::new(format!("Вошёл как {name}")).font(bold(17.0)).color(MINT));
                hint(ui, "Скажи: «напиши маме скоро буду». Перед отправкой я переспрошу.");
                if button(ui, "Выйти", false).clicked() {
                    telegram::logout();
                }
                return;
            }
            Stage::Working => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Связываюсь с Телеграмом");
                });
            }
            Stage::NeedCode => {
                hint(ui, "Код пришёл в Телеграм на другом устройстве.");
                labeled(ui, "Код", &mut self.code, "12345", false);
                if button(ui, "Войти", true).clicked() {
                    telegram::enter_code(&std::mem::take(&mut self.code));
                }
            }
            Stage::NeedPassword(h) => {
                hint(ui, &if h.is_empty() { "Нужен облачный пароль.".into() } else { format!("Нужен облачный пароль. Подсказка: {h}") });
                labeled(ui, "Пароль", &mut self.code, "", true);
                if button(ui, "Войти", true).clicked() {
                    telegram::enter_password(&std::mem::take(&mut self.code));
                }
            }
            s => {
                hint(ui, "Чтобы отправлять сообщения голосом: «напиши маме скоро буду».");
                if let Stage::Failed(e) = s {
                    ui.label(RichText::new(e).color(YELLOW));
                }
                if !telegram::has_app_key() {
                    let d = &mut self.draft;
                    let mut id = if d.telegram_api_id > 0 { d.telegram_api_id.to_string() } else { String::new() };
                    let mut c = labeled(ui, "api_id", &mut id, "1234567", false);
                    d.telegram_api_id = id.trim().parse().unwrap_or(0);
                    c |= labeled(ui, "api_hash", &mut d.telegram_api_hash, "", true);
                    self.commit(c, |s, d| (s.telegram_api_id, s.telegram_api_hash) = (d.telegram_api_id, d.telegram_api_hash.trim().into()));
                    hint(ui, "Это бесплатный ключ приложения, его выдаёт сам Телеграм.");
                    if button(ui, "Получить ключ", false).clicked() {
                        win::open("https://my.telegram.org/apps");
                    }
                }
                labeled(ui, "Номер телефона", &mut self.draft.telegram_phone, "+79991234567", false);
                if button(ui, "Получить код", true).clicked() && !self.draft.telegram_phone.trim().is_empty() {
                    telegram::request_code(&self.draft.telegram_phone);
                }
            }
        }
        ui.add_space(6.0);
        line(ui);
        switch(ui, "Через прокси SOCKS5", "Если Телеграм не открывается напрямую", |s| &mut s.telegram_proxy_enabled);
        if settings::with(|s| s.telegram_proxy_enabled) {
            let d = &mut self.draft;
            let mut port = d.telegram_proxy_port.to_string();
            let mut c = labeled(ui, "Адрес", &mut d.telegram_proxy_host, "127.0.0.1", false);
            c |= labeled(ui, "Порт", &mut port, "1080", false);
            d.telegram_proxy_port = port.trim().parse().unwrap_or(0);
            c |= labeled(ui, "Логин, если есть", &mut d.telegram_proxy_user, "", false);
            c |= labeled(ui, "Пароль, если есть", &mut d.telegram_proxy_password, "", true);
            self.commit(c, |s, d| {
                s.telegram_proxy_host = d.telegram_proxy_host;
                s.telegram_proxy_port = d.telegram_proxy_port;
                s.telegram_proxy_user = d.telegram_proxy_user;
                s.telegram_proxy_password = d.telegram_proxy_password;
            });
        }
    }

    fn light(&mut self, ui: &mut Ui) {
        hint(ui, "Лампы и розетки с приложением Tuya или Smart Life. Ключи берутся в Tuya IoT Platform.");
        let mut c = labeled(ui, "Client ID", &mut self.draft.tuya_client_id, "", false);
        c |= labeled(ui, "Client Secret", &mut self.draft.tuya_client_secret, "", true);
        label(ui, "Где зарегистрирован аккаунт");
        ui.horizontal_wrapped(|ui| {
            for (k, name) in tuya::REGIONS {
                if choice(ui, name, self.draft.tuya_region == k) {
                    self.draft.tuya_region = k.into();
                    c = true;
                }
            }
        });
        if c {
            tuya::reset();
        }
        self.commit(c, |s, d| (s.tuya_client_id, s.tuya_client_secret, s.tuya_region) = (d.tuya_client_id.trim().into(), d.tuya_client_secret.trim().into(), d.tuya_region));
        ui.add_space(4.0);
        if button(ui, "Проверить лампы", true).clicked() {
            core::submit("мои лампы");
        }
        // Ответ на нажатие кнопки показываем здесь же.
        if let [.., q, a] = &core::lines()[..] {
            if q.text == "мои лампы" {
                hint(ui, &a.text);
            }
        }
    }

    fn system(&mut self, ui: &mut Ui) {
        let c = labeled(ui, "Твой город, для погоды", &mut self.draft.weather_city, "Москва", false);
        self.commit(c, |s, d| s.weather_city = d.weather_city.trim().into());
        ui.add_space(4.0);
        let mut a = self.autostart;
        if switch_row(ui, "Запускаться вместе с Windows", "Тихо, значком у часов", &mut a) {
            match win::set_autostart(a) {
                Ok(()) => self.autostart = a,
                Err(e) => self.notice = format!("Не вышло: {e}"),
            }
        }
        switch(ui, "Мини-окно поверх всех", "Когда большое окно спрятано. Его можно перетащить", |s| &mut s.mini_orb_enabled);
        switch(ui, "Уведомления у часов", "Когда окно спрятано", |s| &mut s.tray_notifications);
        if !self.notice.is_empty() {
            ui.label(RichText::new(&self.notice).color(YELLOW));
        }
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if button(ui, "Журнал команд", false).clicked() {
                win::open(&log::commands_path().to_string_lossy());
            }
            if button(ui, "Журнал сбоев", false).clicked() {
                win::open(&log::crash_path().to_string_lossy());
            }
            if button(ui, "Закрыть Vibe совсем", false).clicked() {
                core::quit();
            }
        });
        hint(ui, &format!("Vibe {}", env!("CARGO_PKG_VERSION")));
    }

    fn commit(&self, changed: bool, f: impl FnOnce(&mut Settings, Settings)) {
        if changed {
            let d = self.draft.clone();
            settings::update(|s| f(s, d));
        }
    }
}

fn summary(s: Section) -> String {
    let c = settings::get();
    match s {
        Section::Voice => if c.tts_enabled { tts::VOICES[(c.tts_voice.clamp(0, 9)) as usize].into() } else { "молчу".into() },
        Section::Hearing => if c.wake_word_enabled { "по имени".into() } else { "всегда".into() },
        Section::Brain => match c.llm_provider.as_str() {
            "builtin" if models::state(Part::Brain) == State::Ready => "встроенная",
            "builtin" => "не скачана",
            "ollama" => "Ollama",
            "claude" => "Claude",
            _ => "выключена",
        }.into(),
        Section::Dictation => if c.dictation_enabled { dictation::key_name(c.dictation_hold_key).into() } else { "выключена".into() },
        Section::Music => if music::connected() { "Spotify".into() } else { "любой плеер".into() },
        Section::Telegram => match telegram::stage() { telegram::Stage::In(n) => n, _ => "не подключён".into() },
        Section::Light => if c.tuya_client_id.is_empty() { "не подключён".into() } else { "Tuya".into() },
        Section::System => c.weather_city,
    }
}

// ---------------------------------------------------------------- детали

fn rgb(c: Color32) -> [f32; 3] {
    [c.r() as f32, c.g() as f32, c.b() as f32]
}

/// Цвет текста, который читается на таком фоне.
fn on(bg: Color32) -> Color32 {
    let l = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
    if l > 118.0 { INK } else { LIGHT }
}

fn focus_ring(ui: &Ui, r: &Response, rect: Rect, c: Color32) {
    if r.has_focus() {
        ui.painter().rect_stroke(rect, 8.0, Stroke::new(2.0, c), StrokeKind::Inside);
    }
}

/// Подбирает самый крупный кегль, при котором фраза помещается целиком.
fn fit_text(ui: &Ui, r: Rect, text: &str, sub: &str, ink: Color32) {
    let p = ui.painter().with_clip_rect(r.expand(6.0));
    let sub = (!sub.is_empty()).then(|| ui.painter().layout(sub.into(), body(15.0), ink.gamma_multiply(0.86), r.width()));
    let room = r.height() - sub.as_ref().map_or(0.0, |g| g.size().y + 14.0);
    let long = text.chars().count() > 70;
    let mut size = (r.width() * 0.155).clamp(40.0, 92.0);
    let g = loop {
        let mut job = text::LayoutJob::single_section(text.into(), text::TextFormat {
            font_id: if long { bold(size) } else { big(size) },
            line_height: Some(size * if long { 1.2 } else { 1.12 }),
            color: ink,
            ..Default::default()
        });
        job.wrap.max_width = r.width();
        // Слово не рвём: лучше мельче, но целиком.
        job.wrap.break_anywhere = false;
        let widest = text.split_whitespace().map(|w| w.chars().count()).max().unwrap_or(1) as f32 * size * if long { 0.58 } else { 0.76 };
        let small = size <= 17.0;
        if small {
            job.wrap.max_rows = (room / (size * 1.2)).max(1.0) as usize;
        }
        let g = ui.painter().layout_job(job);
        if small || (g.size().y <= room && widest <= r.width()) {
            break g;
        }
        size *= 0.93;
    };
    let y = r.top() + g.size().y;
    p.galley(r.min, g, ink);
    if let Some(s) = sub {
        p.galley(pos2(r.left(), y + 14.0), s, ink);
    }
}

fn chip(ui: &mut Ui, ic: &str, text: &str, ink: Color32) -> bool {
    let g = ui.painter().layout_no_wrap(format!("{ic}  {text}"), body(14.0), ink);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 24.0, 34.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, text));
    ui.painter().rect_filled(r, 17.0, ink.gamma_multiply(if resp.hovered() { 0.2 } else { 0.11 }));
    focus_ring(ui, &resp, r, ink);
    ui.painter().galley(r.center() - g.size() / 2.0, g, ink);
    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// Крупная кнопка на цветном поле.
fn pill(ui: &mut Ui, text: &str, ink: Color32, bg: Color32, main: bool) -> Response {
    let c = if main { bg } else { ink };
    let g = ui.painter().layout_no_wrap(text.into(), bold(17.0), c);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 44.0, 44.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, text));
    if main {
        ui.painter().rect_filled(r, 22.0, if resp.hovered() { ink.gamma_multiply(0.85) } else { ink });
    } else {
        ui.painter().rect_filled(r, 22.0, ink.gamma_multiply(if resp.hovered() { 0.24 } else { 0.13 }));
    }
    focus_ring(ui, &resp, r.expand(3.0), ink);
    ui.painter().galley(r.center() - g.size() / 2.0, g, c);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn button(ui: &mut Ui, text: &str, main: bool) -> Response {
    let (bg, fg) = if main { (MINT, INK) } else { (PETROL, LIGHT) };
    let g = ui.painter().layout_no_wrap(text.into(), bold(15.0), fg);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 32.0, 40.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, text));
    let bg = if resp.hovered() { if main { bg.gamma_multiply(0.88) } else { LINE } } else { bg };
    ui.painter().rect_filled(r, 10.0, bg);
    focus_ring(ui, &resp, r.expand(3.0), LIGHT);
    ui.painter().galley(r.center() - g.size() / 2.0, g, fg);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

fn choice(ui: &mut Ui, text: &str, on: bool) -> bool {
    let (bg, fg) = if on { (LIGHT, DEEP) } else { (PETROL, LIGHT) };
    let g = ui.painter().layout_no_wrap(text.into(), if on { bold(15.0) } else { body(15.0) }, fg);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 26.0, 36.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, text));
    ui.painter().rect_filled(r, 10.0, if !on && resp.hovered() { LINE } else { bg });
    focus_ring(ui, &resp, r.expand(3.0), MINT);
    ui.painter().galley(r.center() - g.size() / 2.0, g, fg);
    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn radio(ui: &mut Ui, text: &str, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, text));
    let c = pos2(r.left() + 10.0, r.center().y);
    ui.painter().circle_stroke(c, 8.0, Stroke::new(2.0, if on { MINT } else { QUIET }));
    if on {
        ui.painter().circle_filled(c, 4.5, MINT);
    }
    focus_ring(ui, &resp, r, MINT);
    let mut job = text::LayoutJob::simple_singleline(text.into(), if on { bold(15.0) } else { body(15.0) }, LIGHT);
    job.wrap = text::TextWrapping::truncate_at_width(r.width() - 32.0);
    let g = ui.painter().layout_job(job);
    ui.painter().galley(pos2(r.left() + 30.0, r.center().y - g.size().y / 2.0), g, LIGHT);
    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn toggle(ui: &mut Ui, on: &mut bool, name: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(46.0, 26.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Switch, true, *on, name));
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    ui.painter().rect_filled(r, 13.0, LINE.lerp_to_gamma(MINT, t));
    let x = lerp(r.left() + 13.0..=r.right() - 13.0, t);
    ui.painter().circle_filled(pos2(x, r.center().y), 9.5, LIGHT.lerp_to_gamma(DEEP, t));
    focus_ring(ui, &resp, r.expand(3.0), LIGHT);
    let c = resp.clicked();
    resp.on_hover_cursor(CursorIcon::PointingHand);
    c
}

/// true — ползунок отпустили, значение выбрано.
fn slider(ui: &mut Ui, name: &str, v: &mut i32, lo: i32, hi: i32) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click_and_drag());
    let rail = r.shrink2(vec2(11.0, 0.0));
    let before = *v;
    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
        *v = (lo as f32 + (p.x - rail.left()) / rail.width() * (hi - lo) as f32).round().clamp(lo as f32, hi as f32) as i32;
    }
    let mut done = resp.drag_stopped() || resp.clicked();
    if resp.has_focus() {
        let step = ui.input(|i| i.num_presses(Key::ArrowRight) as i32 - i.num_presses(Key::ArrowLeft) as i32);
        *v = (*v + step).clamp(lo, hi);
        done |= *v != before;
    }
    resp.widget_info(|| WidgetInfo::slider(true, *v as f64, name));
    let x = rail.left() + rail.width() * (*v - lo) as f32 / (hi - lo) as f32;
    let y = r.center().y;
    ui.painter().rect_filled(Rect::from_min_max(pos2(r.left(), y - 3.0), pos2(r.right(), y + 3.0)), 3.0, LINE);
    ui.painter().rect_filled(Rect::from_min_max(pos2(r.left(), y - 3.0), pos2(x, y + 3.0)), 3.0, MINT);
    ui.painter().circle_filled(pos2(x, y), 11.0, LIGHT);
    focus_ring(ui, &resp, r, MINT);
    resp.on_hover_cursor(CursorIcon::PointingHand);
    done
}

fn switch_row(ui: &mut Ui, name: &str, sub: &str, on: &mut bool) -> bool {
    ui.horizontal(|ui| {
        let w = ui.available_width() - 60.0;
        ui.scope(|ui| {
            ui.set_width(w);
            ui.vertical(|ui| {
                ui.add_space(6.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(name).font(bold(15.5)));
                if !sub.is_empty() {
                    hint(ui, sub);
                }
                ui.add_space(5.0);
            });
        });
        toggle(ui, on, name)
    }).inner
}

fn switch(ui: &mut Ui, name: &str, sub: &str, f: fn(&mut Settings) -> &mut bool) {
    let mut v = *f(&mut settings::get());
    if switch_row(ui, name, sub, &mut v) {
        settings::update(|s| *f(s) = v);
        crate::shell::poke();
    }
}

fn progress(ui: &mut Ui, f: f32, text: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    ui.painter().rect_filled(r, 5.0, PETROL);
    ui.painter().rect_filled(Rect::from_min_size(r.min, vec2((r.width() * f).max(10.0), r.height())), 5.0, MINT);
    hint(ui, text);
}

fn title(ui: &mut Ui, t: &str) {
    ui.add(Label::new(RichText::new(t).font(big(27.0))).selectable(false));
    ui.add_space(6.0);
}

fn heading(ui: &mut Ui, t: &str) {
    ui.add_space(16.0);
    ui.add(Label::new(RichText::new(t).font(big(16.0)).color(MINT)).selectable(false));
}

fn label(ui: &mut Ui, t: &str) {
    ui.add_space(8.0);
    ui.add(Label::new(RichText::new(t).font(bold(15.0))).selectable(false));
}

fn hint(ui: &mut Ui, t: &str) {
    if !t.is_empty() {
        ui.label(RichText::new(t).font(body(14.0)).color(QUIET));
    }
}

fn line(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, LINE);
}

/// true — поле изменили и вышли из него, пора сохранять.
fn text_field(ui: &mut Ui, v: &mut String, placeholder: &str, secret: bool) -> bool {
    let r = ui.add(TextEdit::singleline(v).hint_text(RichText::new(placeholder).color(QUIET)).password(secret).font(body(15.0))
        .frame(Frame::new().fill(PETROL).corner_radius(10).inner_margin(Margin::symmetric(13, 11))).desired_width(f32::INFINITY));
    focus_ring(ui, &r, r.rect, MINT);
    let id = r.id.with("dirty");
    if r.changed() {
        ui.data_mut(|d| d.insert_temp(id, true));
    }
    r.lost_focus() && ui.data_mut(|d| d.remove_temp::<bool>(id)).unwrap_or(false)
}

fn labeled(ui: &mut Ui, name: &str, v: &mut String, placeholder: &str, secret: bool) -> bool {
    label(ui, name);
    ui.push_id(name, |ui| text_field(ui, v, placeholder, secret)).inner
}

fn scroll<R>(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, f: impl FnOnce(&mut Ui) -> R) {
    ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
        // Справа место под полосу прокрутки.
        ui.set_width(ui.available_width() - 4.0);
        f(ui);
        ui.add_space(24.0);
    });
}

fn back(ui: &mut Ui, to: &str) -> bool {
    ui.add(Button::new(RichText::new(format!("{}  {to}", icon::ARROW_LEFT)).font(body(14.5)).color(QUIET)).frame(false))
        .on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn section_row(ui: &mut Ui, name: &str, state: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
    let c = if resp.hovered() { MINT } else { LIGHT };
    let g = ui.painter().layout_no_wrap(name.into(), bold(20.0), c);
    let w = g.size().x;
    ui.painter().galley(pos2(r.left(), r.center().y - g.size().y / 2.0), g, c);
    let mut job = text::LayoutJob::simple_singleline(state.into(), body(14.5), QUIET);
    job.wrap = text::TextWrapping::truncate_at_width((r.width() - w - 20.0).max(20.0));
    let g = ui.painter().layout_job(job);
    ui.painter().galley(pos2(r.right() - g.size().x, r.center().y - g.size().y / 2.0), g, QUIET);
    ui.painter().rect_filled(Rect::from_min_max(pos2(r.left(), r.bottom() - 1.0), r.max), 0.0, LINE);
    focus_ring(ui, &resp, r, MINT);
    resp.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn example_row(ui: &mut Ui, name: &str, ex: &[&str]) -> bool {
    let r = ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.set_width(ui.available_width());
        ui.add_space(3.0);
        ui.add(Label::new(RichText::new(ex.iter().map(|e| cap(e)).collect::<Vec<_>>().join("  ·  ")).font(bold(15.5))).selectable(false));
        ui.add(Label::new(RichText::new(name).font(body(13.5)).color(QUIET)).selectable(false));
        ui.add_space(3.0);
    }).response.interact(Sense::click());
    r.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// Ошибка, случившаяся только что, — рядом с кнопкой, а не только в разговоре.
fn last_error(ui: &mut Ui) {
    if let Some(l) = core::lines().last().filter(|l| l.kind == Kind::Error && (reminders::now() - l.at).num_seconds() < 60) {
        ui.label(RichText::new(&l.text).color(YELLOW));
    }
}

/// Рамки у окна нет, поэтому за края тянем сами.
fn resize_edges(ui: &mut Ui, r: Rect) {
    use viewport::ResizeDirection as D;
    let Some(p) = ui.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos())) else { return };
    if ui.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let e = 5.0;
    let (l, rt, t, b) = (p.x < r.left() + e, p.x > r.right() - e, p.y < r.top() + e, p.y > r.bottom() - e);
    let d = match (l, rt, t, b) {
        (true, _, true, _) => (D::NorthWest, CursorIcon::ResizeNwSe),
        (_, true, _, true) => (D::SouthEast, CursorIcon::ResizeNwSe),
        (_, true, true, _) => (D::NorthEast, CursorIcon::ResizeNeSw),
        (true, _, _, true) => (D::SouthWest, CursorIcon::ResizeNeSw),
        (true, ..) => (D::West, CursorIcon::ResizeHorizontal),
        (_, true, ..) => (D::East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (D::North, CursorIcon::ResizeVertical),
        (_, _, _, true) => (D::South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ui.ctx().set_cursor_icon(d.1);
    if ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(d.0));
    }
}
