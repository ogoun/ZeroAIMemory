//! Локальный препроцессинг запроса (M8.4, спецификация
//! `docs/specs/2026-11-30-m8.4-prompt-preprocess.md` §3–§8): перед отправкой запроса модели агента
//! подключённая модель пользователя ищет по памяти, а сервер собирает агенту короткую справку из
//! **дословных** выдержек (`POST /recall {event: "prompt", deep: true}`, MCP `memory_recall deep`).
//!
//! Устройство — детерминированный каркас, модель решает только «что искать дальше» и «что
//! выбрать» (§4):
//! - [`settings`] — настройки пользователя `preprocess.*` и действующий режим;
//! - [`idents`] — точные идентификаторы запроса (id `n:/i:/k:/c:/q:`, пути, `Тип::метод`, коды
//!   ошибок, слова в обратных кавычках) — затравка без модели;
//! - [`units`] — разрезка текста источника на пронумерованные единицы (предложение, пункт
//!   списка, строка таблицы, блок кода целиком; заголовки — путь);
//! - [`plan`] — схема JSON ответа модели и разбор (действия `search | read | symbol | links`,
//!   `keep`/`drop`, `done`, выбор `facts` и связка `note`);
//! - [`prompts`] — тексты для модели (английский, с примером), сборка контекста вызова в
//!   пределах [`CONTEXT_TOKENS`];
//! - [`engine`] — цикл со сроком (anytime): шаги модели, параллельные действия (≤ 4), последний
//!   шаг — выбор единиц;
//! - [`brief`] — справка из дословных единиц, проверка связки `note`, бюджет справки;
//! - [`client`] — обращения к модели клиентом внутренних работ (`works::conn`, `works::exec`:
//!   Vault, закрепление адреса, политика `[works]`, пределы `works.limits`, слот `max_parallel`,
//!   аудит `key_use`) и строка журнала работ `kind = preprocess`;
//! - [`tools`] — действия над памятью от имени запроса (поиск, чтение с фокусом, карта кода,
//!   связи) в области токена запроса (M8.2), с маской секретов.
//!
//! **Последний шаг совмещён с выбором единиц** (данные координатора 2026-11-30 о локальной
//! модели владельца: префиксный кэш между вызовами не переиспользуется, каждый вызов заново
//! читает весь свой контекст): у каждого вызова — один и тот же формат ответа, прочитанные улики
//! видны модели единицами, и `facts` можно вернуть на любом шаге; последний вызов (шаги или срок
//! кончаются) — только выбор, действия не исполняются **[решение исполнителя M8.4]**.

pub mod brief;
pub mod client;
pub mod engine;
pub mod idents;
pub mod plan;
pub mod prompts;
pub mod settings;
pub mod tools;
pub mod units;

use zam_core::TargetRef;

/// Предел контекста одного вызова модели, токенов (счётчик выдачи): таблица улик и единицы
/// урезаются под него. Спецификация (§5) — не больше 24 000; по замеру локальной модели
/// владельца (чтение входа ≈ 700 ток/с без префиксного кэша) цель — 2,5–3 тыс. токенов на шаг
/// **[решение исполнителя M8.4]**.
pub const CONTEXT_TOKENS: usize = 3000;
/// Наибольший контекст вызова (спецификация §5).
pub const CONTEXT_TOKENS_MAX: usize = 24_000;
/// Промпт `deep`, байт (§3: до 16 КиБ; длиннее — начало по границе символа).
pub const PROMPT_MAX_BYTES: usize = 16 * 1024;
/// Действий одного шага модели — не больше (§4 п. 2).
pub const ACTIONS_MAX: usize = 4;
/// Вид строки журнала работ (`work_calls.kind`).
pub const JOURNAL_KIND: &str = "preprocess";
/// Префикс столбца `run` строки журнала: за ним — JSON сводки ([`client::RunSummary`]).
pub const JOURNAL_RUN_PREFIX: &str = "preprocess:";
/// Символов запроса в журнале работ (§2).
pub const JOURNAL_PROMPT_CHARS: usize = 80;

/// Итог препроцессинга (поле `preprocess.outcome` ответа `/recall`, итог строки журнала).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Справка собрана.
    Ok,
    /// Срок вышел раньше выбора выдержек — обычные подсказки.
    Timeout,
    /// Модель или подключение не ответили (класс — в журнале) — обычные подсказки.
    ModelError,
    /// Модель ничего не выбрала — тишина, как у обычного `prompt`.
    Empty,
    /// Настройка выключена или подключения нет — обычный `prompt` (предупреждение).
    Off,
    /// Короткий запрос, пересланное сообщение, выключенный тип подсказок `prompt` — без цикла.
    Skipped,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Timeout => "timeout",
            Outcome::ModelError => "model_error",
            Outcome::Empty => "empty",
            Outcome::Off => "off",
            Outcome::Skipped => "skipped",
        }
    }
}

/// Где лежит улика — для учёта показа (`session_seen`, `usage`): индекс цели области запроса,
/// ссылка и ревизия.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    pub target: usize,
    pub tref: TargetRef,
    pub rev: i64,
}

/// Откуда улика.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Seed,
    Search,
    Read,
    Symbol,
    Links,
}

/// Улика: запись или заметка памяти (или символ карты кода), найденная затравкой или действием
/// модели. Модели — строка таблицы `E<label>`; прочитанный текст (`text`, с маской секретов) —
/// единицами.
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    /// Метка `E<label>` (ставит цикл, с 1).
    pub label: usize,
    /// Ссылка агенту: `i:|n:|c:|k:|q:|t:<id>`, у символа карты — `<путь>#<qual>`.
    pub id: String,
    /// Вид для таблицы: `insight/gotcha`, `note`, `changelog`, `code`, …
    pub kind: String,
    /// Заголовок записи или `путь › секция` заметки.
    pub title: String,
    /// `ax | th | hyp`.
    pub cert: Option<String>,
    /// 1–2 строки фрагмента (без маркеров подсветки).
    pub snippet: String,
    /// Размер полного текста, токенов (0 — неизвестен).
    pub tokens: usize,
    /// Прочитанный текст (маска секретов; у символа — строка карты).
    pub text: Option<String>,
    /// Уже выдано этой сессии (подсказкой или чтением целиком).
    pub seen: bool,
    pub origin: Origin,
    pub loc: Option<Loc>,
}

impl Evidence {
    /// Улика без метки и текста.
    pub fn new(id: impl Into<String>, kind: impl Into<String>, title: impl Into<String>) -> Self {
        Evidence {
            label: 0,
            id: id.into(),
            kind: kind.into(),
            title: title.into(),
            cert: None,
            snippet: String::new(),
            tokens: 0,
            text: None,
            seen: false,
            origin: Origin::Search,
            loc: None,
        }
    }

    /// Символ карты кода (не запись памяти).
    pub fn is_code(&self) -> bool {
        self.kind == "code"
    }

    /// Запись или заметка памяти (не символ карты): её можно прочитать `memory_read`.
    pub fn is_memory(&self) -> bool {
        !self.is_code()
    }
}

/// Начало промпта `deep` — до [`PROMPT_MAX_BYTES`] по границе символа.
pub fn prompt_head(prompt: &str) -> &str {
    if prompt.len() <= PROMPT_MAX_BYTES {
        return prompt;
    }
    let mut end = PROMPT_MAX_BYTES;
    while !prompt.is_char_boundary(end) {
        end -= 1;
    }
    &prompt[..end]
}

/// Сокращение достоверности: `axiom → ax`, `theorem → th`, `hypothesis → hyp`.
pub fn cert_short(c: &str) -> Option<String> {
    match c {
        "axiom" => Some("ax".into()),
        "theorem" => Some("th".into()),
        "hypothesis" => Some("hyp".into()),
        "" => None,
        other => Some(other.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_head_char_boundary() {
        let s = "я".repeat(PROMPT_MAX_BYTES); // 2 байта на символ
        let h = prompt_head(&s);
        assert!(h.len() <= PROMPT_MAX_BYTES && h.chars().all(|c| c == 'я'));
        assert_eq!(prompt_head("коротко"), "коротко");
    }
}
