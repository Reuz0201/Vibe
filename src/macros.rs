//! Свои команды: фраза и то, что по ней делать. Проверяются раньше встроенных.

use crate::settings::{self, Macro};
use crate::text::{for_commands, re};
use crate::{core, win};
use std::time::Duration;

pub const ACTIONS: [(&str, &str, &str); 5] = [
    ("Launch", "Запустить", "Программа, файл или папка: C:\\Games\\game.exe"),
    ("OpenUrl", "Открыть ссылку", "Адрес сайта: example.com"),
    ("Keys", "Нажать клавиши", "Сочетание: ctrl+shift+s"),
    ("Type", "Напечатать", "Текст, который появится там, где курсор"),
    ("Scenario", "Сценарий", "Команды через точку с запятой: включи свет; подожди 2; включи музыку"),
];

pub fn action_name(a: &str) -> &'static str {
    ACTIONS.iter().find(|x| x.0 == a).map_or("Запустить", |x| x.1)
}

/// Самая длинная подходящая фраза: «открой почту рабочую» важнее «открой почту».
pub fn find(text: &str, all: &[Macro]) -> Option<Macro> {
    let t = format!(" {} ", for_commands(text));
    all.iter()
        .filter(|m| m.enabled)
        .filter(|m| {
            let p = for_commands(&m.phrase);
            !p.is_empty() && t.contains(&format!(" {p} "))
        })
        .max_by_key(|m| m.phrase.chars().count())
        .cloned()
}

pub fn run(action: &str, arg: &str) -> Result<(), String> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Err("не указано, что делать".into());
    }
    let ok = match action {
        "OpenUrl" => win::open(&if arg.contains("://") { arg.to_string() } else { format!("https://{arg}") }),
        "Keys" => {
            let k = parse_keys(arg).ok_or("не понял сочетание клавиш")?;
            win::press(&k)
        }
        "Type" => win::type_text(arg),
        "Scenario" => {
            scenario(arg);
            true
        }
        _ => win::open(arg.trim_matches('"')),
    };
    ok.then_some(()).ok_or_else(|| format!("не получилось: {arg}"))
}

fn scenario(script: &str) {
    let stop = core::ticket();
    for step in script.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if core::cancelled(stop) {
            return;
        }
        if let Some(c) = re!(r"^(?:подожди|пауза|жди)\s+(\d+)").captures(&step.to_lowercase()) {
            std::thread::sleep(Duration::from_secs(c[1].parse::<u64>().unwrap_or(0).min(600)));
            continue;
        }
        // Шаг не может запустить другой сценарий: иначе два сценария зовут друг друга вечно.
        let own = settings::with(|s| find(step, &s.macros)).filter(|m| m.action != "Scenario");
        match own {
            Some(m) => {
                if let Err(e) = run(&m.action, &m.argument) {
                    core::warn(&e);
                }
            }
            None => {
                core::execute(step);
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

pub fn parse_keys(s: &str) -> Option<Vec<u16>> {
    let v: Option<Vec<u16>> = s.split('+').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).map(|p| {
        Some(match p.as_str() {
            "ctrl" | "control" | "контрол" => 0x11,
            "shift" | "шифт" => 0x10,
            "alt" | "альт" => 0x12,
            "win" | "windows" | "вин" => 0x5B,
            "enter" | "ввод" => 0x0D,
            "tab" => 0x09,
            "esc" | "escape" => 0x1B,
            "space" | "пробел" => 0x20,
            "backspace" => 0x08,
            "delete" | "del" => 0x2E,
            "home" => 0x24,
            "end" => 0x23,
            "pageup" => 0x21,
            "pagedown" => 0x22,
            "left" => 0x25,
            "up" => 0x26,
            "right" => 0x27,
            "down" => 0x28,
            "printscreen" | "prtsc" => 0x2C,
            _ => {
                if let Some(n) = p.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=24).contains(n)) {
                    return Some(0x6F + n);
                }
                let c = p.chars().next().filter(|c| c.is_ascii_alphanumeric() && p.len() == 1)?;
                c.to_ascii_uppercase() as u16
            }
        })
    }).collect();
    v.filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys() {
        assert_eq!(parse_keys("Ctrl+Shift+S"), Some(vec![0x11, 0x10, 0x53]));
        assert_eq!(parse_keys("win+f5"), Some(vec![0x5B, 0x74]));
        assert_eq!(parse_keys("ctrl+ы"), None);
        assert_eq!(parse_keys(""), None);
    }
    #[test]
    fn longest_wins() {
        let m = |p: &str| Macro { phrase: p.into(), action: "Type".into(), argument: "x".into(), enabled: true };
        let all = [m("открой почту"), m("открой почту рабочую"), m("дом")];
        assert_eq!(find("Открой почту рабочую, пожалуйста", &all).unwrap().phrase, "открой почту рабочую");
        assert!(find("домашнее задание", &all).is_none());
    }
}
