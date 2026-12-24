//! Погода через Open-Meteo: бесплатно и без ключа.

use crate::{settings, text::plural};
use anyhow::{Context, Result};
use serde_json::Value;

fn get(url: &str) -> Result<Value> {
    crate::net::http().get(url).call().context("нет связи с сервисом погоды")?.body_mut().read_json().context("сервис погоды ответил странно")
}

pub fn answer(text: &str) -> Result<String> {
    let mut city = extract_city(text);
    if city.is_empty() {
        city = settings::with(|s| s.weather_city.trim().to_lowercase());
    }
    if city.is_empty() {
        return Ok("Скажи город, например: погода в Москве. Или укажи свой город в настройках".into());
    }
    let Some((lat, lon, name)) = geocode(&city)? else {
        return Ok(format!("Не нашёл город «{city}»"));
    };
    let j = get(&format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}\
         &current=temperature_2m,apparent_temperature,weather_code,wind_speed_10m\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max\
         &timezone=auto&forecast_days=3&wind_speed_unit=ms"
    ))?;
    report(text, &name, &j).context("сервис погоды прислал неполный ответ")
}

fn report(text: &str, name: &str, j: &Value) -> Option<String> {
    let day = if text.contains("послезавтра") { 2 } else if text.contains("завтра") { 1 } else { 0 };
    let d = |k: &str| j["daily"][k][day].as_f64().map(|v| v.round() as i64);
    let (max, min) = (d("temperature_2m_max")?, d("temperature_2m_min")?);
    let rain = d("precipitation_probability_max").unwrap_or(0);
    let when = ["Сегодня", "Завтра", "Послезавтра"][day];
    if text.contains("зонт") || text.contains("дожд") {
        let v = if rain >= 50 { "Зонт лучше взять" } else if rain >= 25 { "Зонт на всякий случай не помешает" } else { "Зонт не понадобится" };
        return Some(format!("{v}: {} вероятность осадков {rain}%, {name}", when.to_lowercase()));
    }
    if day == 0 {
        let c = |k: &str| j["current"][k].as_f64().map(|v| v.round() as i64);
        let (t, feels, wind) = (c("temperature_2m")?, c("apparent_temperature")?, c("wind_speed_10m")?);
        let feels = if (feels - t).abs() >= 3 { format!(", ощущается как {}", signed(feels)) } else { String::new() };
        let tail = if rain >= 30 { format!(", осадки {rain}%") } else { String::new() };
        return Some(format!(
            "{name}: сейчас {}, {}{feels}, ветер {wind} м/с. Днём до {}, ночью {}{tail}",
            degrees(t), sky(c("weather_code")?), signed(max), signed(min)
        ));
    }
    let tail = if rain >= 20 { format!(", вероятность осадков {rain}%") } else { String::new() };
    Some(format!("{when}, {name}: {}, от {} до {}{tail}", sky(d("weather_code")?), signed(min), degrees(max)))
}

fn signed(t: i64) -> String {
    if t > 0 { format!("+{t}") } else { t.to_string() }
}

fn degrees(t: i64) -> String {
    format!("{}{}", if t > 0 { "+" } else { "" }, plural(t, "градус", "градуса", "градусов"))
}

pub fn extract_city(text: &str) -> String {
    for p in ["погода в ", "погоду в ", "погоде в ", "градусов в ", "погода во ", "погода на ", "дождь в "] {
        if let Some(i) = text.find(p) {
            return text[i + p.len()..]
                .split(' ')
                .filter(|w| !matches!(*w, "завтра" | "послезавтра" | "сегодня" | "сейчас" | "улице"))
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    String::new()
}

/// Город звучит в предложном падеже («в Казани»), геокодер ждёт именительный.
fn candidates(city: &str) -> Vec<String> {
    let cut = |n: usize| city.chars().take(city.chars().count().saturating_sub(n)).collect::<String>();
    let mut v = vec![];
    if city.ends_with('е') {
        v.extend([cut(1) + "а", cut(1), cut(1) + "ь"]);
    } else if city.ends_with("ом") {
        v.push(cut(2));
    } else if city.ends_with('и') {
        v.extend([cut(1) + "ь", cut(1) + "а"]);
    } else if city.ends_with('у') {
        v.push(cut(1) + "а");
    }
    v.push(city.to_string());
    v
}

fn geocode(city: &str) -> Result<Option<(f64, f64, String)>> {
    let list = candidates(city);
    for (i, c) in list.iter().enumerate() {
        let j = get(&format!(
            "https://geocoding-api.open-meteo.com/v1/search?name={}&count=5&language=ru&format=json",
            urlencoding::encode(c)
        ))?;
        let Some(r) = j["results"].as_array().filter(|r| !r.is_empty()) else { continue };
        let same = |x: &&Value| x["name"].as_str().is_some_and(|n| n.to_lowercase().replace('ё', "е") == *c);
        let hit = match r.iter().find(same) {
            Some(x) => x,
            None if i + 1 < list.len() => continue,
            None => r.iter().max_by_key(|x| x["population"].as_i64().unwrap_or(0)).unwrap(),
        };
        if let (Some(a), Some(b), Some(n)) = (hit["latitude"].as_f64(), hit["longitude"].as_f64(), hit["name"].as_str()) {
            return Ok(Some((a, b, n.to_string())));
        }
    }
    Ok(None)
}

fn sky(code: i64) -> &'static str {
    match code {
        0 => "ясно",
        1 => "в основном ясно",
        2 => "переменная облачность",
        3 => "пасмурно",
        45 | 48 => "туман",
        51 | 53 | 55 => "морось",
        56 | 57 => "ледяная морось",
        61 => "небольшой дождь",
        63 => "дождь",
        65 => "сильный дождь",
        66 | 67 => "ледяной дождь",
        71 => "небольшой снег",
        73 => "снег",
        75 => "сильный снег",
        77 => "снежная крупа",
        80 | 81 => "ливень",
        82 => "сильный ливень",
        85 | 86 => "снегопад",
        95 => "гроза",
        96 | 99 => "гроза с градом",
        _ => "без осадков",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn city() {
        assert_eq!(extract_city("погода в казани завтра"), "казани");
        assert_eq!(extract_city("погода на завтра"), "");
        assert_eq!(extract_city("какая погода"), "");
        assert!(candidates("москве").contains(&"москва".into()));
        assert!(candidates("казани").contains(&"казань".into()));
    }
    #[test]
    fn words() {
        let j = serde_json::json!({"current":{"temperature_2m":-4.2,"apparent_temperature":-9.0,"weather_code":71,"wind_speed_10m":4.6},
            "daily":{"weather_code":[71,3,0],"temperature_2m_max":[-2.0,1.4,2.0],"temperature_2m_min":[-8.0,-3.0,-1.0],"precipitation_probability_max":[60,10,null]}});
        assert_eq!(report("погода", "Москва", &j).unwrap(), "Москва: сейчас -4 градуса, небольшой снег, ощущается как -9, ветер 5 м/с. Днём до -2, ночью -8, осадки 60%");
        assert_eq!(report("погода завтра", "Москва", &j).unwrap(), "Завтра, Москва: пасмурно, от -3 до +1 градус");
        assert!(report("нужен ли зонт", "Москва", &j).unwrap().starts_with("Зонт лучше взять"));
    }
}
