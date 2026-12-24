//! Умный свет: облако Tuya (OpenAPI, подпись HMAC-SHA256). Ключи — из настроек.

use crate::settings;
use anyhow::{anyhow, bail, Result};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const REGIONS: [(&str, &str); 4] = [("eu", "Европа"), ("us", "Америка"), ("cn", "Китай"), ("in", "Индия")];

#[derive(Clone, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub category: String,
    pub online: bool,
    pub status: Vec<(String, Value)>,
}

impl Device {
    /// Лампы, ленты и розетки.
    pub fn is_light(&self) -> bool {
        matches!(self.category.as_str(), "dj" | "dd" | "xdd" | "fwd" | "cz")
    }
    fn has(&self, code: &str) -> bool {
        self.status.iter().any(|(k, _)| k == code)
    }
}

#[derive(Default)]
struct Cache {
    token: Option<(String, Instant)>,
    devices: Option<(Vec<Device>, Instant)>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache { token: None, devices: None });

/// После смены ключей в настройках.
pub fn reset() {
    *CACHE.lock().unwrap() = Cache::default();
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn sign(id: &str, secret: &str, token: &str, t: &str, nonce: &str, method: &str, path: &str, body: &str) -> String {
    let hash = hex(&Sha256::digest(body.as_bytes()));
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{id}{token}{t}{nonce}{method}\n{hash}\n\n{path}").as_bytes());
    hex(&mac.finalize().into_bytes()).to_uppercase()
}

fn request(method: &str, path: &str, body: Option<Value>, with_token: bool) -> Result<Value> {
    let (id, secret, region) = settings::with(|s| {
        (s.tuya_client_id.trim().to_string(), s.tuya_client_secret.trim().to_string(), s.tuya_region.to_lowercase())
    });
    if id.is_empty() || secret.is_empty() {
        bail!("умный свет не настроен: добавь ключи Tuya в настройках");
    }
    let host = match region.as_str() {
        "us" => "https://openapi.tuyaus.com",
        "cn" => "https://openapi.tuyacn.com",
        "in" => "https://openapi.tuyain.com",
        _ => "https://openapi.tuyaeu.com",
    };
    let token = if with_token { token()? } else { String::new() };
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let now = chrono::Utc::now();
    let t = now.timestamp_millis().to_string();
    let nonce = hex(&Sha256::digest(now.timestamp_nanos_opt().unwrap_or(0).to_le_bytes()))[..32].to_string();
    let sig = sign(&id, &secret, &token, &t, &nonce, method, path, &body);
    let mut req = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{host}{path}"))
        .header("client_id", &id)
        .header("sign", sig)
        .header("t", &t)
        .header("sign_method", "HMAC-SHA256")
        .header("nonce", &nonce);
    if with_token {
        req = req.header("access_token", &token);
    }
    if !body.is_empty() {
        req = req.header("Content-Type", "application/json");
    }
    let mut resp = crate::net::http().run(req.body(body)?).map_err(|e| anyhow!("нет связи с Tuya ({e})"))?;
    let v: Value = resp.body_mut().read_json()?;
    if v["success"] != true {
        bail!("Tuya: {} (код {})", v["msg"].as_str().unwrap_or("ошибка"), v["code"]);
    }
    Ok(v["result"].clone())
}

fn token() -> Result<String> {
    if let Some((t, until)) = &CACHE.lock().unwrap().token {
        if Instant::now() < *until {
            return Ok(t.clone());
        }
    }
    let r = request("GET", "/v1.0/token?grant_type=1", None, false)?;
    let t = r["access_token"].as_str().ok_or_else(|| anyhow!("Tuya не дала токен"))?.to_string();
    let life = r["expire_time"].as_u64().unwrap_or(3600).saturating_sub(60).max(60);
    CACHE.lock().unwrap().token = Some((t.clone(), Instant::now() + Duration::from_secs(life)));
    Ok(t)
}

pub fn devices(force: bool) -> Result<Vec<Device>> {
    if let (false, Some((d, at))) = (force, &CACHE.lock().unwrap().devices) {
        if at.elapsed() < Duration::from_secs(30) {
            return Ok(d.clone());
        }
    }
    let r = request("GET", "/v1.0/iot-01/associated-users/devices?size=100", None, true)?;
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let list: Vec<Device> = r["devices"].as_array().into_iter().flatten().map(|d| Device {
        id: s(&d["id"]),
        name: s(&d["name"]),
        category: s(&d["category"]),
        online: d["online"].as_bool().unwrap_or(false),
        status: d["status"].as_array().into_iter().flatten().map(|x| (s(&x["code"]), x["value"].clone())).collect(),
    }).collect();
    CACHE.lock().unwrap().devices = Some((list.clone(), Instant::now()));
    Ok(list)
}

fn send(d: &Device, cmds: &[(&str, Value)]) -> Result<bool> {
    let list: Vec<Value> = cmds.iter().map(|(c, v)| json!({"code": c, "value": v})).collect();
    let r = request("POST", &format!("/v1.0/devices/{}/commands", d.id), Some(json!({"commands": list})), true)?;
    Ok(r.as_bool().unwrap_or(!r.is_null()))
}

pub fn power(d: &Device, on: bool) -> Result<bool> {
    let code = ["switch_led", "switch_1", "switch"].into_iter().find(|c| d.has(c)).unwrap_or("switch_led");
    send(d, &[(code, on.into())])
}

pub fn brightness(d: &Device, pct: i64) -> Result<bool> {
    // У Tuya яркость не бывает нулевой, поэтому ноль — это «выключи».
    if pct <= 0 {
        return power(d, false);
    }
    if d.has("bright_value") && !d.has("bright_value_v2") {
        send(d, &[("bright_value", (pct * 255 / 100).clamp(25, 255).into())])
    } else {
        send(d, &[("bright_value_v2", (pct * 10).clamp(10, 1000).into())])
    }
}

pub fn color(d: &Device, hue: u32, sat: u32) -> Result<bool> {
    let old = d.has("colour_data") && !d.has("colour_data_v2");
    let (code, k) = if old { ("colour_data", 255) } else { ("colour_data_v2", 1000) };
    send(d, &[("work_mode", "colour".into()), (code, json!({"h": hue, "s": sat * k / 100, "v": k}))])
}

pub fn white(d: &Device) -> Result<bool> {
    let a = send(d, &[("work_mode", "white".into())])?;
    Ok(brightness(d, 100)? && a)
}

#[cfg(test)]
mod tests {
    /// Контрольная подпись, посчитанная отдельно на Python.
    #[test]
    fn signature() {
        let s = super::sign("id", "secret", "tok", "1700000000000", "n", "GET", "/v1.0/x?a=1", "");
        assert_eq!(s, "BE3D6C0C317041A02C81F931B474CC9824D320FDD0C7FA69D2ECD7AAF2B4A6F5");
    }
}
