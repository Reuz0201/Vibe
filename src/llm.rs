//! Ответы не по шаблону. По умолчанию — бесплатная нейросеть прямо на компьютере:
//! llama.cpp с моделью Gemma, без ключей и регистрации. По желанию — Ollama или Claude.

use crate::{log, models, settings};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const CLAUDE_MODEL: &str = "claude-haiku-5-5";
pub const OLLAMA_MODEL: &str = "gemma4:e4b";
const MAX_TURNS: usize = 6;
/// Без вопросов столько времени — выгружаемся и возвращаем видеопамять играм.
const UNLOAD_AFTER: Duration = Duration::from_secs(300);

fn system_prompt() -> String {
    let now = chrono::Local::now();
    let city = settings::with(|s| s.weather_city.clone());
    let city = if city.is_empty() { String::new() } else { format!(" Город пользователя: {city}.") };
    format!(
        "Ты — Вайб, голосовой помощник на компьютере с Windows. Говори по-русски, просто и живо, как умный друг. \
         Отвечай одним-тремя короткими предложениями: ответ прочитают вслух. Без списков, разметки, эмодзи и ссылок. \
         Не знаешь точно — так и скажи, не выдумывай. Интернета у тебя нет. Выполнять действия на компьютере ты сам не можешь: \
         если просят что-то включить или открыть, скажи, что такой команды нет, и посоветуй раздел «Команды». \
         Вопрос распознан с голоса, в нём бывают ошибки: догадайся по смыслу, а если непонятно — коротко переспроси. \
         Сегодня {}.{city}",
        crate::commands::date_text(now.date_naive())
    )
}

/// Время добавляем к вопросу, а не к общим указаниям: иначе раз в минуту
/// модель перечитывала бы весь разговор заново и отвечала на секунды дольше.
fn with_clock(q: &str) -> String {
    let l = q.to_lowercase();
    if ["врем", "час", "сейчас", "минут", "утро", "вечер", "ноч"].iter().any(|w| l.contains(w)) {
        format!("{q} (сейчас {})", chrono::Local::now().format("%H:%M"))
    } else {
        q.to_string()
    }
}

static HISTORY: Mutex<Vec<(bool, String)>> = Mutex::new(vec![]);

pub fn forget() {
    HISTORY.lock().unwrap().clear();
}

/// Спрашивает нейросеть. `on` получает готовые куски текста по мере ответа
/// и возвращает false, если пора остановиться.
pub fn ask(question: &str, mut on: impl FnMut(&str) -> bool) -> Result<String> {
    // Один вопрос за раз: иначе ответы и история перемешаются.
    static ONE: Mutex<()> = Mutex::new(());
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let s = settings::get();
    let question = with_clock(question);
    let mut turns = HISTORY.lock().unwrap().clone();
    turns.push((true, question.clone()));
    let mut filter = Filter::default();
    let mut full = String::new();
    let mut sink = |t: &str| {
        let t = filter.push(t);
        full.push_str(&t);
        t.is_empty() || on(&t)
    };
    match s.llm_provider.as_str() {
        "claude" => claude(&s, &turns, &mut sink)?,
        "ollama" => {
            let model = if s.llm_model.trim().is_empty() { OLLAMA_MODEL } else { s.llm_model.trim() };
            let body = json!({"model": model, "messages": openai_messages(&turns), "stream": true, "reasoning_effort": "none"});
            openai(s.ollama_url.trim_end_matches('/'), body, &mut sink).context("Ollama")?
        }
        "builtin" => {
            let url = SERVER.ensure()?;
            let body = json!({"messages": openai_messages(&turns), "stream": true, "max_tokens": 400,
                "temperature": 0.7, "top_p": 0.95, "top_k": 64, "cache_prompt": true});
            let r = openai(&url, body, &mut sink);
            SERVER.touch();
            r?
        }
        _ => bail!("нейронка выключена: Настройки, раздел «Нейронка»"),
    }
    let answer = clean(&full);
    if answer.is_empty() {
        bail!("пустой ответ, спроси ещё раз");
    }
    let mut h = HISTORY.lock().unwrap();
    h.push((true, question));
    h.push((false, answer.clone()));
    let extra = h.len().saturating_sub(MAX_TURNS * 2);
    h.drain(..extra);
    Ok(answer)
}

fn openai_messages(turns: &[(bool, String)]) -> Value {
    let mut v = vec![json!({"role": "system", "content": system_prompt()})];
    v.extend(turns.iter().map(|(user, t)| json!({"role": if *user { "user" } else { "assistant" }, "content": t})));
    v.into()
}

fn agent() -> ureq::Agent {
    crate::net::builder()
        .timeout_recv_response(Some(Duration::from_secs(90)))
        .timeout_global(Some(Duration::from_secs(180)))
        .build()
        .into()
}

fn events(req: ureq::RequestBuilder<ureq::typestate::WithBody>, body: Value, mut each: impl FnMut(Value) -> Result<bool>) -> Result<()> {
    let mut resp = req.send_json(body).map_err(|e| anyhow!("нет связи ({e})"))?;
    if !resp.status().is_success() {
        let t = resp.body_mut().read_to_string().unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&t).ok()
            .and_then(|v| v["error"]["message"].as_str().or(v["error"].as_str()).map(String::from));
        bail!("{}", msg.unwrap_or_else(|| format!("ошибка {}", resp.status())));
    }
    for line in BufReader::new(resp.into_body().into_reader()).lines() {
        let line = line?;
        let Some(d) = line.strip_prefix("data:").map(str::trim) else { continue };
        if d == "[DONE]" {
            break;
        }
        if !each(serde_json::from_str(d)?)? {
            break;
        }
    }
    Ok(())
}

fn openai(base: &str, body: Value, on: &mut dyn FnMut(&str) -> bool) -> Result<()> {
    events(agent().post(format!("{base}/v1/chat/completions")), body, |v| {
        if let Some(e) = v["error"]["message"].as_str() {
            bail!("{e}");
        }
        Ok(v["choices"][0]["delta"]["content"].as_str().is_none_or(&mut *on))
    })
}

fn claude(s: &settings::Settings, turns: &[(bool, String)], on: &mut dyn FnMut(&str) -> bool) -> Result<()> {
    if s.llm_api_key.is_empty() {
        bail!("не задан ключ Claude");
    }
    let model = if s.llm_model.trim().is_empty() { CLAUDE_MODEL } else { s.llm_model.trim() };
    let messages: Vec<Value> = turns.iter()
        .map(|(u, t)| json!({"role": if *u { "user" } else { "assistant" }, "content": t})).collect();
    let req = agent().post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", &s.llm_api_key)
        .header("anthropic-version", "2023-06-01");
    let body = json!({"model": model, "max_tokens": 1024, "system": system_prompt(), "messages": messages, "stream": true});
    events(req, body, |v| {
        if v["type"] == "error" {
            bail!("{}", v["error"]["message"].as_str().unwrap_or("ошибка"));
        }
        if v["delta"]["stop_reason"] == "refusal" {
            on("На это я ответить не могу.");
        }
        Ok(v["delta"]["text"].as_str().is_none_or(&mut *on))
    })
}

/// Прячет размышления <think>…</think>, даже если тег пришёл по частям.
#[derive(Default)]
struct Filter {
    hold: String,
    thinking: bool,
}

impl Filter {
    fn push(&mut self, t: &str) -> String {
        self.hold.push_str(t);
        let mut out = String::new();
        loop {
            let tag = if self.thinking { "</think>" } else { "<think>" };
            if let Some(i) = self.hold.find(tag) {
                if !self.thinking {
                    out.push_str(&self.hold[..i]);
                }
                self.hold.drain(..i + tag.len());
                self.thinking = !self.thinking;
                continue;
            }
            // Хвост, похожий на начало тега, придерживаем до следующего куска.
            let keep = (1..tag.len()).rev().find(|n| self.hold.ends_with(&tag[..*n])).unwrap_or(0);
            let rest: String = self.hold.drain(..self.hold.len() - keep).collect();
            if !self.thinking {
                out.push_str(&rest);
            }
            return out;
        }
    }
}

/// Убирает разметку, если модель всё-таки её добавила.
pub fn clean(t: &str) -> String {
    let t = t.replace("**", "").replace("__", "").replace(['`', '#'], "");
    let t = crate::text::re!(r"(?m)^\s*[-*•]\s+").replace_all(&t, "");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------- встроенный сервер

struct Server {
    child: Mutex<Option<(Child, u16)>>,
    used: Mutex<Instant>,
    ready: AtomicBool,
}

static SERVER: LazyLock<Server> = LazyLock::new(|| {
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(15));
        if SERVER.ready.load(Ordering::SeqCst) && SERVER.used.lock().unwrap().elapsed() > UNLOAD_AFTER {
            shutdown();
        }
    });
    Server { child: Mutex::new(None), used: Mutex::new(Instant::now()), ready: AtomicBool::new(false) }
});

pub fn shutdown() {
    if let Some((mut c, _)) = SERVER.child.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    SERVER.ready.store(false, Ordering::SeqCst);
}

impl Server {
    fn touch(&self) {
        *self.used.lock().unwrap() = Instant::now();
    }

    fn ensure(&self) -> Result<String> {
        self.touch();
        let mut slot = self.child.lock().unwrap();
        if let Some((c, port)) = slot.as_mut() {
            if c.try_wait()?.is_none() {
                return Ok(format!("http://127.0.0.1:{port}"));
            }
            *slot = None;
        }
        self.ready.store(false, Ordering::SeqCst);
        let model = models::locate(models::Part::Brain).ok_or_else(|| anyhow!("нейронка ещё не скачана: Настройки, раздел «Нейронка»"))?;
        let exe = models::llama_server().ok_or_else(|| anyhow!("нет llama-server"))?;
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let out = std::fs::File::create(settings::data_dir().join("llm.log"))?;
        let mut cmd = Command::new(&exe);
        cmd.arg("-m").arg(&model)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            // Раскладку по видеопамяти llama.cpp подбирает сама; не влезло — досчитает процессор.
            .args(["-c", "4096", "--parallel", "1", "--no-webui", "--reasoning", "off"])
            .current_dir(exe.parent().unwrap())
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out);
        crate::win::quiet(&mut cmd);
        if !crate::win::has_vc_runtime() {
            bail!("нейронке не хватает библиотек Visual C++, поставь их кнопкой в настройках нейронки");
        }
        let mut child = cmd.spawn().context("не запустился llama-server")?;
        crate::win::die_with_us(&child);
        let url = format!("http://127.0.0.1:{port}");
        let start = Instant::now();
        let ping: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2))).build().into();
        loop {
            if let Some(st) = child.try_wait()? {
                log::error(&format!("llama-server завершился: {st}, подробности в llm.log"));
                bail!("нейронка не запустилась, подробности в llm.log");
            }
            if ping.get(format!("{url}/health")).call().is_ok() {
                break;
            }
            if start.elapsed() > Duration::from_secs(120) {
                let _ = child.kill();
                bail!("нейронка грузится слишком долго");
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        log::command(&format!("· нейронка загружена за {:.1} с", start.elapsed().as_secs_f32()));
        *slot = Some((child, port));
        self.ready.store(true, Ordering::SeqCst);
        Ok(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hides_thoughts() {
        let mut f = Filter::default();
        let s: String = ["<th", "ink>план", "</thi", "nk>При", "вет <3", " мир"].iter().map(|t| f.push(t)).collect();
        assert_eq!(s, "Привет <3 мир");
        assert_eq!(clean("**Да**\n- раз\n- два"), "Да раз два");
    }
}
