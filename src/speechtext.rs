//! Подготовка текста к озвучке. Синтезатор читает слова, а не цифры и значки:
//! «12:40, +2°, ветер 5 м/с» он проглатывает, поэтому всё раскрываем заранее.

use crate::text::{plural_word, re};
use regex::Captures;

const UNITS_M: [&str; 20] = [
    "ноль", "один", "два", "три", "четыре", "пять", "шесть", "семь", "восемь", "девять", "десять",
    "одиннадцать", "двенадцать", "тринадцать", "четырнадцать", "пятнадцать", "шестнадцать",
    "семнадцать", "восемнадцать", "девятнадцать",
];
const TENS: [&str; 10] = [
    "", "", "двадцать", "тридцать", "сорок", "пятьдесят", "шестьдесят", "семьдесят", "восемьдесят",
    "девяносто",
];
const HUNDREDS: [&str; 10] = [
    "", "сто", "двести", "триста", "четыреста", "пятьсот", "шестьсот", "семьсот", "восемьсот",
    "девятьсот",
];

#[derive(Clone, Copy, PartialEq)]
enum G {
    M,
    F,
    /// Винительный женский: «через одну минуту».
    Fa,
    N,
}

fn triple(n: u64, g: G, out: &mut Vec<&'static str>) {
    if n >= 100 {
        out.push(HUNDREDS[(n / 100) as usize]);
    }
    let mut r = n % 100;
    if r >= 20 {
        out.push(TENS[(r / 10) as usize]);
        r %= 10;
    }
    match (r, g) {
        (0, _) => {}
        (1, G::F) => out.push("одна"),
        (1, G::Fa) => out.push("одну"),
        (1, G::N) => out.push("одно"),
        (2, G::F | G::Fa) => out.push("две"),
        _ => out.push(UNITS_M[r as usize]),
    }
}

fn cardinal(n: u64, g: G) -> String {
    if n == 0 {
        return "ноль".into();
    }
    if n >= 1_000_000_000_000 {
        // Длиннее триллиона по-человечески не читают — диктуем цифрами.
        return n.to_string().chars().map(|c| UNITS_M[c as usize - 48]).collect::<Vec<_>>().join(" ");
    }
    let mut v = vec![];
    for (div, g1, one, few, many) in [
        (1_000_000_000, G::M, "миллиард", "миллиарда", "миллиардов"),
        (1_000_000, G::M, "миллион", "миллиона", "миллионов"),
        (1_000, G::F, "тысяча", "тысячи", "тысяч"),
    ] {
        let k = n / div % 1000;
        if k > 0 {
            if !(k == 1 && div == 1000 && n < 2000) {
                triple(k, g1, &mut v);
            }
            v.push(plural_word(k as i64, one, few, many));
        }
    }
    triple(n % 1000, g, &mut v);
    v.join(" ")
}

/// Порядковое число: основа последнего слова + окончание (ый/ого/ом/ое).
fn ordinal(n: u64, end: &str) -> String {
    const U: [&str; 20] = [
        "нулев", "перв", "втор", "трет", "четверт", "пят", "шест", "седьм", "восьм", "девят",
        "десят", "одиннадцат", "двенадцат", "тринадцат", "четырнадцат", "пятнадцат", "шестнадцат",
        "семнадцат", "восемнадцат", "девятнадцат",
    ];
    const T: [&str; 10] = [
        "", "", "двадцат", "тридцат", "сороков", "пятидесят", "шестидесят", "семидесят",
        "восьмидесят", "девяност",
    ];
    let r = n % 100;
    let (head, last) = if r == 0 {
        match n {
            2000 => (0, "двухтысячн".to_string()),
            1000 => (0, "тысячн".into()),
            _ => return cardinal(n, G::M),
        }
    } else if r < 20 {
        (n - r, U[r as usize].into())
    } else if r % 10 == 0 {
        (n - r, T[(r / 10) as usize].into())
    } else {
        (n - r % 10, U[(r % 10) as usize].into())
    };
    let end = match (last.as_str(), end) {
        ("трет", "ый") => "ий",
        ("трет", "ого") => "ьего",
        ("трет", "ом") => "ьем",
        ("трет", "ое") => "ье",
        ("втор" | "шест" | "седьм" | "восьм" | "сороков" | "нулев", "ый") => "ой",
        (_, e) => e,
    };
    if head > 0 { format!("{} {last}{end}", cardinal(head, G::M)) } else { format!("{last}{end}") }
}

fn num(s: &str) -> u64 {
    s.parse().unwrap_or(0)
}

fn clock(h: u64, m: u64) -> String {
    let mm = match m {
        0 => "ноль ноль".to_string(),
        1..=9 => format!("ноль {}", cardinal(m, G::M)),
        _ => cardinal(m, G::M),
    };
    format!("{} {mm}", cardinal(h, G::M))
}

pub fn speakable(text: &str) -> String {
    let mut t = text.replace(['\n', '\r', '\t', '•'], " ").replace(['−', '–'], "-");
    // Позиция трека «[01:20/03:40]» и скобки с именем плеера вслух не нужны.
    t = re!(r"\[[^\]]*\]").replace_all(&t, " ").into_owned();
    t = re!(r"https?://\S+").replace_all(&t, " ссылка ").into_owned();
    t = re!(r"\b\d{1,3}(?:[\u{a0}\u{202f} ]\d{3})+\b")
        .replace_all(&t, |c: &Captures| c[0].chars().filter(char::is_ascii_digit).collect::<String>())
        .into_owned();
    t = t.replace("м/с", " метров в секунду").replace("км/ч", " километров в час").replace("°C", "°");
    t = re!(r"\bт\.\s?е\.").replace_all(&t, "то есть").into_owned();
    t = re!(r"\bи т\.\s?д\.").replace_all(&t, "и так далее").into_owned();

    // «24 декабря» → «двадцать четвёртое декабря»; «в 1961 году» → «… первом году».
    t = re!(r"\b(\d{1,2}) (января|февраля|марта|апреля|мая|июня|июля|августа|сентября|октября|ноября|декабря)\b")
        .replace_all(&t, |c: &Captures| {
            // «сегодня четверг, двадцать четвёртое», но «приехал двадцать четвёртого».
            let before = t[..c.get(0).unwrap().start()].trim_end().to_lowercase();
            let nominative = before.is_empty() || [",", "—", "сегодня", "завтра", "вчера", "это"].iter().any(|w| before.ends_with(w));
            format!("{} {}", ordinal(num(&c[1]), if nominative { "ое" } else { "ого" }), &c[2])
        })
        .into_owned();
    t = re!(r"\b([12]\d{3}) (годом|году|года|год)\b")
        .replace_all(&t, |c: &Captures| {
            let end = match &c[2] { "году" => "ом", "года" => "ого", "годом" => "ым", _ => "ый" };
            format!("{} {}", ordinal(num(&c[1]), end), &c[2])
        })
        .into_owned();
    t = re!(r"\b(\d{1,2}):(\d{2})(?::\d{2})?\b")
        .replace_all(&t, |c: &Captures| clock(num(&c[1]), num(&c[2])))
        .into_owned();
    t = re!(r"(^|[\s(])\+(\d)").replace_all(&t, "${1}плюс $2").into_owned();
    t = re!(r"(^|[\s(])-(\d)").replace_all(&t, "${1}минус $2").into_owned();
    t = re!(r"(\d)\s?-\s?(\d)").replace_all(&t, "$1 - $2").into_owned();
    t = re!(r"\b(\d+)[.,](\d{1,2})\b")
        .replace_all(&t, |c: &Captures| {
            let (a, b) = (num(&c[1]), num(&c[2]));
            let whole = plural_word(a as i64, "целая", "целых", "целых");
            let part = if c[2].len() == 1 { ["десятая", "десятых"] } else { ["сотая", "сотых"] };
            let part = if b % 10 == 1 && b % 100 != 11 { part[0] } else { part[1] };
            format!("{} {whole} {} {part}", cardinal(a, G::F), cardinal(b, G::F))
        })
        .into_owned();
    // Число со знаком единицы: проценты и градусы.
    for (sign, one, few, many) in [("%", "процент", "процента", "процентов"), ("°", "градус", "градуса", "градусов")] {
        while let Some(at) = t.find(sign) {
            let head = t[..at].trim_end();
            let digits = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            let n = num(&head[head.len() - digits..]) as i64;
            let word = if digits == 0 { many } else { plural_word(n, one, few, many) };
            t = format!("{head} {word}{}", &t[at + sign.len()..]);
        }
    }
    t = re!(r"\b(\d+)(\s+([а-яё]+))?")
        .replace_all(&t, |c: &Captures| {
            let next = c.get(3).map_or("", |m| m.as_str());
            let fem = ["минут", "секунд", "тысяч", "ламп", "недел", "песн", "копе", "книг", "штук", "страниц", "звезд", "звёзд", "планет", "стран"];
            let g = if fem.iter().any(|f| next.starts_with(f)) {
                if next.ends_with('у') || next.ends_with('ю') { G::Fa } else { G::F }
            } else if next.starts_with("окн") || next.starts_with("дел") || next.starts_with("сообщени") || next.starts_with("устройств") {
                G::N
            } else {
                G::M
            };
            format!("{}{}", cardinal(num(&c[1]), g), c.get(2).map_or("", |m| m.as_str()))
        })
        .into_owned();
    t = t.replace('№', "номер ").replace('&', " и ").replace('@', " ").replace('/', " ");
    // Эмодзи и служебные значки не озвучиваем.
    t = re!(r#"[^\p{L}\p{N}\p{M}\s.,!?:;()\-—«»"'…]"#).replace_all(&t, " ").into_owned();
    t = re!(r"\s+([.,!?:;])").replace_all(&t, "$1").into_owned();
    re!(r"\s+").replace_all(&t, " ").trim().to_string()
}

/// Делит ответ на предложения: первое начинает звучать, пока готовятся остальные.
/// Совсем короткие куски приклеиваем к соседям, иначе речь рубится.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        cur.push(c);
        let end = matches!(c, '.' | '!' | '?' | '…' | '\n')
            && chars.get(i + 1).is_none_or(|n| n.is_whitespace())
            && !(c == '.' && i > 0 && chars[i - 1].is_ascii_digit() && chars.get(i + 2).is_some_and(|n| n.is_ascii_digit()));
        if (end && cur.chars().count() >= 18) || (c == ',' && cur.chars().count() > 180) {
            out.push(std::mem::take(&mut cur).trim().to_string());
        }
    }
    let tail = cur.trim();
    if !tail.is_empty() {
        match out.last_mut() {
            Some(l) if tail.chars().count() < 18 && l.chars().count() < 160 => {
                l.push(' ');
                l.push_str(tail);
            }
            _ => out.push(tail.to_string()),
        }
    }
    out.retain(|s| s.chars().any(char::is_alphanumeric));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers() {
        for (a, b) in [
            ("Сейчас 12:40", "Сейчас двенадцать сорок"),
            ("Будильник на 07:05, завтра", "Будильник на семь ноль пять, завтра"),
            ("Громкость: 45%", "Громкость: сорок пять процентов"),
            ("Таймер на 2 минуты", "Таймер на две минуты"),
            ("через 1 минуту", "через одну минуту"),
            ("+2 градуса, ветер 5 м/с", "плюс два градуса, ветер пять метров в секунду"),
            ("от -3 до +1", "от минус три до плюс один"),
            ("Гагарин полетел в 1961 году", "Гагарин полетел в тысяча девятьсот шестьдесят первом году"),
            ("в 2026 году", "в две тысячи двадцать шестом году"),
            ("Включено 3 из 4", "Включено три из четыре"),
            ("1 234 567 жителей", "один миллион двести тридцать четыре тысячи пятьсот шестьдесят семь жителей"),
            ("3,5 литра", "три целых пять десятых литра"),
            ("Играет: Believer — Imagine Dragons [01:20/03:24] (Spotify)", "Играет: Believer — Imagine Dragons (Spotify)"),
        ] {
            assert_eq!(speakable(a), b);
        }
        assert_eq!(speakable("Сегодня четверг, 24 декабря"), "Сегодня четверг, двадцать четвертое декабря");
    }

    #[test]
    fn splits() {
        assert_eq!(sentences("Кошки живут около пятнадцати лет. Домашние дольше. Да."), vec!["Кошки живут около пятнадцати лет.", "Домашние дольше. Да."]);
    }
}
