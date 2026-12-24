//! Настройки. Файл тот же, что у прежней версии на C#
//! (%LocalAppData%\VoiceAssistant\settings.json), секреты под DPAPI с тем же ключом —
//! поэтому Spotify, Tuya, прокси, свои команды и напоминания подхватываются сами.

use crate::{log, reminders::Reminder, win};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct Macro {
    pub phrase: String,
    /// Launch · OpenUrl · Keys · Type · Scenario
    pub action: String,
    pub argument: String,
    pub enabled: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    pub spotify_client_id: String,
    #[serde(rename = "SpotifyClientSecretProtected", with = "protected")]
    pub spotify_client_secret: String,
    #[serde(rename = "SpotifyRefreshTokenProtected", with = "protected")]
    pub spotify_refresh_token: String,
    pub telegram_phone: String,
    pub telegram_api_id: i32,
    #[serde(rename = "TelegramApiHashProtected", with = "protected")]
    pub telegram_api_hash: String,
    pub telegram_proxy_enabled: bool,
    pub telegram_proxy_host: String,
    pub telegram_proxy_port: u16,
    pub telegram_proxy_user: String,
    #[serde(rename = "TelegramProxyPasswordProtected", with = "protected")]
    pub telegram_proxy_password: String,
    pub tuya_client_id: String,
    #[serde(rename = "TuyaClientSecretProtected", with = "protected")]
    pub tuya_client_secret: String,
    pub tuya_region: String,
    /// Имя микрофона; пусто — системный по умолчанию.
    pub microphone_name: String,
    pub tts_enabled: bool,
    /// −10 … 10
    pub tts_rate: i32,
    pub tts_voice: i32,
    pub dictation_enabled: bool,
    pub dictation_hold_key: i32,
    pub wake_word_enabled: bool,
    pub macros: Vec<Macro>,
    pub listen_on_start: bool,
    pub barge_in: bool,
    pub mini_orb_enabled: bool,
    pub mini_orb_x: Option<f64>,
    pub mini_orb_y: Option<f64>,
    pub tray_notifications: bool,
    pub weather_city: String,
    /// builtin · ollama · claude · none
    pub llm_provider: String,
    #[serde(rename = "LlmApiKeyProtected", with = "protected")]
    pub llm_api_key: String,
    pub llm_model: String,
    pub ollama_url: String,
    pub llm_answer_all: bool,
    pub reminders: Vec<Reminder>,
    /// Версия настроек: 0 — файл от C#-версии.
    pub rust_version: u32,
    /// Поля, которых мы не знаем, возвращаем в файл нетронутыми.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            spotify_client_id: String::new(),
            spotify_client_secret: String::new(),
            spotify_refresh_token: String::new(),
            telegram_phone: String::new(),
            telegram_api_id: 0,
            telegram_api_hash: String::new(),
            telegram_proxy_enabled: false,
            telegram_proxy_host: "127.0.0.1".into(),
            telegram_proxy_port: 1080,
            telegram_proxy_user: String::new(),
            telegram_proxy_password: String::new(),
            tuya_client_id: String::new(),
            tuya_client_secret: String::new(),
            tuya_region: "eu".into(),
            microphone_name: String::new(),
            tts_enabled: true,
            tts_rate: 0,
            tts_voice: 1,
            dictation_enabled: true,
            dictation_hold_key: 0xA3,
            wake_word_enabled: false,
            macros: vec![],
            listen_on_start: false,
            barge_in: true,
            mini_orb_enabled: true,
            mini_orb_x: None,
            mini_orb_y: None,
            tray_notifications: true,
            weather_city: String::new(),
            llm_provider: "none".into(),
            llm_api_key: String::new(),
            llm_model: String::new(),
            ollama_url: "http://127.0.0.1:11434".into(),
            llm_answer_all: true,
            reminders: vec![],
            rust_version: 0,
            extra: Default::default(),
        }
    }
}

impl Settings {
    pub fn has_spotify_keys(&self) -> bool {
        !self.spotify_client_id.is_empty() && !self.spotify_client_secret.is_empty()
    }
    pub fn has_llm(&self) -> bool {
        match self.llm_provider.as_str() {
            "claude" => !self.llm_api_key.is_empty(),
            "none" | "" => false,
            _ => true,
        }
    }
}

mod protected {
    use super::*;
    pub fn serialize<S: Serializer>(v: &str, s: S) -> Result<S::Ok, S::Error> {
        let v = v.trim();
        s.serialize_str(&if v.is_empty() {
            String::new()
        } else {
            let enc = win::protect(v.as_bytes()).ok_or_else(|| serde::ser::Error::custom("DPAPI"))?;
            B64.encode(enc)
        })
    }
    pub fn deserialize<'d, D: Deserializer<'d>>(d: D) -> Result<String, D::Error> {
        let s = Option::<String>::deserialize(d)?.unwrap_or_default();
        Ok(B64.decode(s).ok().filter(|b| !b.is_empty()).and_then(|b| win::unprotect(&b))
            .and_then(|b| String::from_utf8(b).ok()).unwrap_or_default())
    }
}

pub fn data_dir() -> PathBuf {
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
        let base = std::env::var_os("VIBE_DATA").map(PathBuf::from).unwrap_or_else(|| {
            let root = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME")).unwrap_or_default();
            PathBuf::from(root).join("VoiceAssistant")
        });
        let _ = std::fs::create_dir_all(&base);
        base
    });
    DIR.clone()
}

fn parse(text: &str) -> Result<Settings, serde_json::Error> {
    // Старая версия местами писала null — для нас это «значение по умолчанию».
    let mut v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    if let Some(o) = v.as_object_mut() {
        o.retain(|_, v| !v.is_null());
        if let Some(m) = o.get_mut("Macros").and_then(|m| m.as_array_mut()) {
            for m in m.iter_mut().filter_map(|m| m.as_object_mut()) {
                m.retain(|_, v| !v.is_null());
                m.entry("Enabled").or_insert(true.into());
            }
        }
    }
    let mut s: Settings = serde_json::from_value(v)?;
    if s.rust_version == 0 {
        // Раньше нейросеть по умолчанию была выключена; теперь есть встроенная бесплатная.
        if matches!(s.llm_provider.as_str(), "none" | "") {
            s.llm_provider = "builtin".into();
            s.llm_model.clear();
        }
        s.rust_version = 1;
    }
    s.tts_rate = s.tts_rate.clamp(-10, 10);
    Ok(s)
}

static CURRENT: LazyLock<Mutex<Settings>> = LazyLock::new(|| {
    let path = data_dir().join("settings.json");
    let s = match std::fs::read_to_string(&path) {
        Ok(t) => parse(&t).unwrap_or_else(|e| {
            // Не разобрали — не затираем: откладываем копию, чтобы ничего не потерять.
            let _ = std::fs::copy(&path, path.with_extension("json.bad"));
            log::error(&format!("settings.json не разобран: {e}"));
            parse("{}").unwrap()
        }),
        Err(_) => parse("{}").unwrap(),
    };
    Mutex::new(s)
});

fn lock() -> std::sync::MutexGuard<'static, Settings> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn get() -> Settings {
    lock().clone()
}

pub fn with<R>(f: impl FnOnce(&Settings) -> R) -> R {
    f(&lock())
}

/// Меняет настройки и сразу сохраняет их на диск.
pub fn update<R>(f: impl FnOnce(&mut Settings) -> R) -> R {
    let mut s = lock();
    let r = f(&mut s);
    if let Err(e) = save(&s) {
        log::error(&format!("настройки не сохранены: {e}"));
    }
    r
}

fn save(s: &Settings) -> anyhow::Result<()> {
    let path = data_dir().join("settings.json");
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(s)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_csharp_file() {
        let s = parse(r#"{"Theme":"vibe","SpotifyClientId":"abc","SpotifyClientSecretProtected":null,
            "MicrophoneDeviceNumber":2,"TtsRate":4,"MiniOrbX":null,"LlmProvider":"none",
            "Macros":[{"Phrase":"работа","Action":"Scenario","Argument":"включи свет; пауза","Enabled":null}],
            "Reminders":[{"Id":"1","Kind":"alarm","Due":"2026-12-25T07:30:00","Text":"будильник"}]}"#).unwrap();
        assert_eq!(s.spotify_client_id, "abc");
        assert_eq!(s.llm_provider, "builtin");
        assert!(s.macros[0].enabled);
        assert_eq!(s.reminders.len(), 1);
        let out = serde_json::to_value(&s).unwrap();
        assert_eq!(out["Theme"], "vibe");
        assert_eq!(out["MicrophoneDeviceNumber"], 2);
        assert!(parse(&out.to_string()).is_ok());
    }
}
