//! Приведение услышанного к виду, который понимают команды: регистр, числа,
//! опечатки распознавания, обращение по имени, голосовые правки диктовки.

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

const CONFIRM: &[&str] = &[
    "да", "нет", "ага", "угу", "ок", "окей", "подтверждаю", "отправляй", "конечно", "не надо",
    "отмена", "отменить", "стоп", "не отправляй",
];
const MUSIC: &[&str] = &[
    "играй музыку", "включи музыку", "продолжи музыку", "запусти музыку", "воспроизведи", "врубай",
    "пауза", "останови музыку", "стоп музыку", "выключи музыку", "притормози", "переключи",
    "переключи трек", "следующий трек", "следующая песня", "следующую песню", "дальше трек",
    "дальше песню", "скип", "предыдущий трек", "предыдущую песню", "верни трек", "назад трек",
    "что играет", "что сейчас играет", "какая песня", "какой трек", "текущий трек", "что за песня",
    "что за трек", "какая музыка", "какой исполнитель", "сколько играет", "сколько осталось",
    "прогресс трека", "до конца", "громкость", "прибавь громкость", "убавь громкость",
    "сделай громче музыку", "сделай тише музыку", "включи шаффл", "выключи шаффл", "перемешай",
    "перемешать", "случайный порядок", "по порядку", "повтори трек", "повтор трека",
    "повтори песню", "зацикль трек", "повтори плейлист", "повтор плейлиста", "повтори все",
    "выключи повтор", "убери повтор", "без повтора", "поставь лайк", "лайкни", "сохрани трек",
    "добавь в избранное", "убери лайк", "удали из избранного", "какие устройства",
    "список устройств", "что я слушал", "история прослушивания", "недавние треки",
    "последние треки",
];
const SYSTEM: &[&str] = &[
    "время", "сколько времени", "который час", "дата", "какое число", "какой день", "громче",
    "прибавь звук", "увеличь громкость", "тише", "убавь звук", "уменьши громкость", "без звука",
    "выключи звук", "заглуши", "скриншот", "снимок экрана", "сверни окна", "свернуть все",
    "покажи рабочий стол", "заблокируй", "блокировка", "спать", "спящий режим", "ребут",
    "перезагрузи", "перезагрузить", "перезагрузка", "выключи компьютер", "выключить компьютер",
    "отмена выключения", "стоп выключение", "громкость компьютера", "системная громкость",
    "громкость системы", "выключи озвучку", "без озвучки", "замолчи", "включи озвучку",
];
const OPEN: &[&str] = &[
    "открой", "запусти", "включи", "поставь", "ютуб", "вконтакте", "телеграм",
    "телеграм приложение", "приложение телеграм", "гитхаб", "почта", "гугл", "погугли",
    "яндекс музыка", "кинопоиск", "озон", "вайлдберриз", "авито", "тикток", "инстаграм", "твиттер",
    "браузер", "блокнот", "калькулятор", "проводник", "диспетчер задач", "командную строку",
    "терминал", "спотифай", "дискорд", "стим", "дота", "доту", "контр страйк", "загрузки",
    "документы", "рабочий стол", "картинки", "изображения", "видео", "музыкальная папка", "папку", "компьютер", "комп",
];
const LIGHT: &[&str] = &[
    "включи свет", "выключи свет", "погаси свет", "потуши свет", "зажги свет", "включи лампу",
    "выключи лампу", "погаси лампу", "яркость", "яркость максимум", "яркость минимум",
    "яркость средняя", "свет красный", "свет зеленый", "свет синий", "свет белый", "свет голубой",
    "цвет", "мои лампы", "список ламп", "умные устройства", "статус",
];
const ASSISTANT: &[&str] = &[
    "таймер", "поставь таймер", "засеки", "будильник", "разбуди", "напомни", "отмени таймер",
    "отмени будильник", "отмени напоминания", "какие таймеры", "на таймере", "мои напоминания",
    "погода", "какая погода", "погода завтра", "нужен ли зонт", "спроси", "расскажи", "объясни",
    "хватит", "помолчи", "минут", "минуту", "минуты", "секунд", "секунду", "часов", "часа",
    "через", "утра", "вечера", "завтра", "громче музыку", "тише музыку", "яндекс музыку",
];
const NUMBERS: &[&str] = &[
    "ноль", "один", "два", "три", "четыре", "пять", "шесть", "семь", "восемь", "девять", "десять",
    "одиннадцать", "двенадцать", "тринадцать", "четырнадцать", "пятнадцать", "шестнадцать",
    "семнадцать", "восемнадцать", "девятнадцать", "двадцать", "тридцать", "сорок", "пятьдесят",
    "шестьдесят", "семьдесят", "восемьдесят", "девяносто", "сто", "процентов", "процента",
    "процент", "максимум", "минимум", "средняя",
];
const FREE_FORM: &[&str] = &[
    "отправь сообщение", "напиши сообщение", "отправь", "напиши", "скажи", "передай",
    "включи исполнителя", "включи альбом", "включи плейлист", "включи фильм", "поставь исполнителя",
    "поставь альбом", "поставь плейлист", "поставь фильм", "запусти исполнителя", "запусти альбом",
    "запусти плейлист", "найди трек", "найди песню", "найди исполнителя", "найди группу",
    "найди фильм", "поищи трек", "поищи песню", "поищи исполнителя", "добавь в очередь",
    "закинь в очередь", "поставь следующим", "переключи на устройство", "смени устройство",
    "переведи на", "хочу послушать", "открой фильм", "фильм", "статус",
];
/// После этих слов идёт вопрос, город или текст напоминания: опечатки там не правим.
const NO_TYPO_FIX: &[&str] = &[
    "напомни", "спроси", "вопрос", "расскажи", "объясни", "что такое", "кто такой", "кто такая",
    "почему", "зачем", "придумай", "погода в", "погоду в",
];

pub static TRIGGERS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    [CONFIRM, MUSIC, SYSTEM, ASSISTANT, OPEN, LIGHT, FREE_FORM].concat()
});
static LEXICON: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    TRIGGERS.iter().chain(NUMBERS).flat_map(|p| p.split(' ')).collect()
});
static FREE_PREFIXES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut v = FREE_FORM.to_vec();
    v.sort_by_key(|p| std::cmp::Reverse(p.len()));
    v
});

fn number_word(w: &str) -> Option<u32> {
    Some(match w {
        "ноль" => 0, "один" | "одна" | "одну" => 1, "два" | "две" | "пару" => 2, "три" => 3,
        "четыре" => 4, "пять" => 5, "шесть" => 6, "семь" => 7, "восемь" => 8, "девять" => 9,
        "десять" => 10, "одиннадцать" => 11, "двенадцать" => 12, "тринадцать" => 13,
        "четырнадцать" => 14, "пятнадцать" => 15, "шестнадцать" => 16, "семнадцать" => 17,
        "восемнадцать" => 18, "девятнадцать" => 19, "двадцать" => 20, "тридцать" => 30,
        "сорок" => 40, "пятьдесят" => 50, "шестьдесят" => 60, "семьдесят" => 70,
        "восемьдесят" => 80, "девяносто" => 90, "сто" => 100,
        _ => return None,
    })
}

pub fn words(s: &str) -> usize {
    s.split_whitespace().count()
}

/// Регистр, «ё» → «е», пунктуация → пробел. Двоеточие сохраняем: оно отделяет
/// адресата («маме: скоро буду») и часы от минут («7:30»).
pub fn normalize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().to_lowercase().chars() {
        let c = if ch == 'ё' { 'е' } else { ch };
        if c.is_alphanumeric() {
            out.push(c);
        } else if c == ':' {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(": ");
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim_end().to_string()
}

/// Полный разбор: нормализация, числа цифрами, исправление опечаток головы фразы.
pub fn for_commands(raw: &str) -> String {
    let text = normalize(raw);
    if text.is_empty() {
        return text;
    }
    let mut tokens: Vec<String> = text.split_whitespace().map(String::from).collect();
    let head = head_length(&text, tokens.len());
    let fix = NO_TYPO_FIX
        .iter()
        .find(|p| text.starts_with(**p))
        .map_or(head, |p| head.min(words(p)));
    let fix = fix.min(tokens.len());
    fix_typos(&mut tokens[..fix]);
    // Числа после опечаток: иначе в «грамкость пятьдесят» не узнать громкость.
    let text = tokens.join(" ");
    if wants_number(&text) {
        let limit = if text.starts_with("напомни") { tokens.len() } else { head };
        fold_numbers(&mut tokens, limit);
    }
    tokens.join(" ")
}

fn head_length(text: &str, count: usize) -> usize {
    FREE_PREFIXES
        .iter()
        .find(|p| text.starts_with(**p) && text.len() > p.len() + 1)
        .map_or(count, |p| words(p))
}

fn wants_number(t: &str) -> bool {
    ["громкост", "яркост", "процент", "таймер", "засеки", "минут", "секунд", "будильник", "разбуди", "напомни"]
        .iter()
        .any(|k| t.contains(k))
}

/// «сорок пять» → «45», но «семь тридцать» остаётся двумя числами — это время.
fn fold_numbers(tokens: &mut Vec<String>, limit: usize) {
    let mut limit = limit.min(tokens.len());
    let mut i = 0;
    while i < limit {
        if let Some(mut sum) = number_word(&tokens[i]) {
            let mut end = i + 1;
            while end < limit {
                match number_word(&tokens[end]) {
                    Some(next) if composes(sum, next) => {
                        sum += next;
                        end += 1;
                    }
                    _ => break,
                }
            }
            tokens[i] = sum.to_string();
            tokens.drain(i + 1..end);
            limit -= end - i - 1;
        }
        i += 1;
    }
}

fn composes(sum: u32, next: u32) -> bool {
    (sum == 100 && next > 0 && next < 100)
        || (sum > 100 && sum % 10 == 0 && sum % 100 >= 20 && next < 10)
        || (sum < 100 && sum >= 20 && sum % 10 == 0 && (1..10).contains(&next))
}

/// Притягивает незнакомые слова к словарю команд: «грамкость» → «громкость».
/// Только если замена единственная, иначе легко испортить нормальное слово.
fn fix_typos(tokens: &mut [String]) {
    for token in tokens {
        let len = token.chars().count();
        if len < 4 || token.starts_with(|c: char| c.is_ascii_digit()) || LEXICON.contains(token.as_str()) {
            continue;
        }
        let allowed = if len <= 5 { 1 } else { 2 };
        let (mut best, mut hit, mut ambiguous) = (usize::MAX, None, false);
        for w in LEXICON.iter() {
            if w.chars().count().abs_diff(len) > allowed {
                continue;
            }
            let d = levenshtein(token, w);
            if d > allowed {
                continue;
            }
            if d < best {
                (best, hit, ambiguous) = (d, Some(*w), false);
            } else if d == best {
                ambiguous = true;
            }
        }
        if let (Some(w), false) = (hit, ambiguous) {
            *token = w.to_string();
        }
    }
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((cur[j] + 1).min(prev[j + 1] + 1).min(prev[j] + usize::from(ca != *cb)));
        }
        prev = cur;
    }
    prev[b.len()]
}

pub fn would_trigger(t: &str) -> bool {
    !t.is_empty() && TRIGGERS.iter().any(|p| t.contains(p))
}

// ---------------------------------------------------------------- имя

/// Похоже ли слово на имя ассистента. Распознаватель слышит короткое имя
/// как придётся («вайбы», «вайп», «хайп»), поэтому сравниваем по форме.
pub fn is_name(word: &str) -> bool {
    let w: String = word.to_lowercase().replace('ё', "е");
    let n = w.chars().count();
    if !(3..=9).contains(&n) {
        return false;
    }
    if w.starts_with("вай") || w.starts_with("ваи") {
        if let Some(c) = w.chars().nth(3) {
            if "бпфв".contains(c) {
                return true;
            }
        }
    }
    const CORE: &[&str] = &["вайб", "вайп", "вибе", "vibe", "вайбс", "хайп", "хайб"];
    CORE.iter().any(|c| w.starts_with(c) || (n > 3 && levenshtein(&w, c) <= 1))
}

/// Если фраза начинается с имени — возвращает остаток (может быть пустым).
pub fn strip_name(text: &str) -> Option<String> {
    let sep: &[char] = &[',', '.', '!', '?', ':', ';', '—', '-', ' '];
    let t = text.trim_start_matches(sep);
    let (first, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
    // «Вайб,включи» без пробела
    let first = first.trim_matches(sep);
    is_name(first).then(|| rest.trim_start_matches(sep).to_string())
}

// ---------------------------------------------------------------- диктовка

pub enum Dictated {
    Text(String),
    UndoLast,
}

macro_rules! re {
    ($s:expr) => {{
        static R: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new($s).unwrap());
        &*R
    }};
}
pub(crate) use re;

/// «новая строка», «запятая», «удали последнее» внутри надиктованного текста.
pub fn apply_dictation(text: &str) -> Dictated {
    if re!(r"(?i)^\W*(удали|сотри|стереть|убери|отмени)(\s+(это|последнее|последнюю фразу|предыдущее))?\W*$").is_match(text) {
        return Dictated::UndoLast;
    }
    static INLINE: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        const S: &str = r"[\s,.;:!?—-]*";
        let mk = |body: &str, to| (Regex::new(&format!(r"(?i){S}\b({body})\b{S}")).unwrap(), to);
        vec![
            mk("новый абзац|с нового абзаца", "\n\n"),
            mk("новая строка|новую строку|с новой строки|перенос строки", "\n"),
            mk("вопросительный знак", "? "),
            mk("восклицательный знак", "! "),
            mk("запятая", ", "),
            mk("двоеточие", ": "),
            (Regex::new(&format!(r"(?i)\s*\bоткрыть кавычки\b{S}")).unwrap(), " «"),
            mk("закрыть кавычки", "» "),
            (Regex::new(&format!(r"(?i){S}\bточка\b[ \t.,]*(\n|$)")).unwrap(), ". $1"),
        ]
    });
    let mut t = text.to_string();
    for (r, to) in INLINE.iter() {
        t = r.replace_all(&t, *to).into_owned();
    }
    t = re!(r"(^|[\n.!?]\s*)([a-zа-яё])")
        .replace_all(&t, |c: &regex::Captures| format!("{}{}", &c[1], c[2].to_uppercase()))
        .into_owned();
    t = re!(r"[ \t]+\n").replace_all(&t, "\n").into_owned();
    t = re!(r"\n[ \t]+").replace_all(&t, "\n").into_owned();
    t = re!(r" {2,}").replace_all(&t, " ").into_owned();
    Dictated::Text(t.trim_start_matches(' ').to_string())
}

pub fn plural(n: i64, one: &str, few: &str, many: &str) -> String {
    format!("{n} {}", plural_word(n, one, few, many))
}

pub fn plural_word<'a>(n: i64, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let a = n.abs() % 100;
    match (a, a % 10) {
        (11..=19, _) => many,
        (_, 1) => one,
        (_, 2..=4) => few,
        _ => many,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typos_and_numbers() {
        assert_eq!(for_commands("Грамкость пятьдесят."), "громкость 50");
        assert_eq!(for_commands("Громкость сорок пять процентов"), "громкость 45 процентов");
        assert_eq!(for_commands("Разбуди меня в семь тридцать"), "разбуди меня в 7 30");
        assert_eq!(for_commands("Напиши Васе сорок пять"), "напиши васе сорок пять");
        assert_eq!(for_commands("Напомни через пять минут купить хлеб"), "напомни через 5 минут купить хлеб");
        assert_eq!(for_commands("Громкость 45%."), "громкость 45");
    }

    #[test]
    fn name() {
        assert_eq!(strip_name("Вайб, включи музыку").as_deref(), Some("включи музыку"));
        assert_eq!(strip_name("Хайп. Какая погода?").as_deref(), Some("Какая погода?"));
        assert_eq!(strip_name("Вайб!").as_deref(), Some(""));
        assert_eq!(strip_name("включи музыку"), None);
        assert_eq!(strip_name("вай как жаль"), None);
    }

    #[test]
    fn dictation() {
        let t = |s: &str| match apply_dictation(s) { Dictated::Text(t) => t, _ => "UNDO".into() };
        assert_eq!(t("привет запятая как дела вопросительный знак"), "Привет, как дела? ");
        assert_eq!(t("первая. Новая строка. вторая"), "Первая\nВторая");
        assert_eq!(t("моя точка зрения точка"), "Моя точка зрения. ");
        assert_eq!(t("Удали последнее."), "UNDO");
    }
}
