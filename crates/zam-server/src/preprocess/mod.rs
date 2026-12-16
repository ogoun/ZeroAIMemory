//! Локальный препроцессинг запроса (M8.4, спецификация
//! `docs/specs/2026-11-30-m8.4-prompt-preprocess.md` §3–§8): перед отправкой запроса модели агента
//! подключённая модель пользователя отбирает найденное в памяти, а сервер собирает агенту короткую
//! справку из **дословных** фрагментов (`POST /recall {event: "prompt", deep: true}`, MCP
//! `memory_recall deep`).
//!
//! **Сначала полнота, потом точность; модель — вердикт, а не поиск** (переделка по живой
//! проверке 2026-11-30: многошаговый цикл на медленной локальной модели терял ключевой факт урока,
//! а обычный гибридный поиск находил его в первой шестёрке фрагментов в 6 задачах из 8; приёмы —
//! из карты поискового движка владельца) **[решение исполнителя M8.4, по заданию координатора]**:
//! 1. **Ключи запроса без модели** ([`keys`]): униграммы и биграммы промпта, вес — IDF по словарю
//!    FTS5 памяти с коэффициентами вида; MUST — идентификаторы, пути, коды ошибок из индекса.
//! 2. **Подзапросы и взвешенный RRF** ([`tools`], [`rank`]): промпт целиком (гибрид; с реранком —
//!    если успевает), первые ключи текстом, каждый MUST отдельно, чтение по id из запроса.
//! 3. **Экстрактивные выдержки** ([`rank`]): первые фрагменты режутся на предложения и строки,
//!    счёт — уникальные ключи, MUST, близость; выдержка — 1–3 лучших предложения дословно; квота
//!    листов на заметку, дедуп; порог выдачи и «уверенный первый».
//! 4. **Вердикт модели** ([`engine`], [`prompts`], [`plan`]): до 4 выдержек профиля v2 с
//!    реранкером и до 18 без него (до 5 у профиля M8.4) с подсвеченными ключами → номера нужных
//!    (≈10 токенов ответа); уверенного
//!    первого модель не снимает; не
//!    ответила или не уложилась — детерминированный выбор, итог [`Outcome::Fallback`].
//!
//! - [`settings`] — настройки пользователя `preprocess.*` и действующий режим;
//! - [`idents`] — точные идентификаторы запроса (id `n:/i:/k:/c:/q:`, пути, `Тип::метод`, коды
//!   ошибок, слова в обратных кавычках);
//! - [`units`] — единицы текста (предложение, пункт, строка таблицы, блок кода): выдержки и
//!   обрезка длинного фрагмента справки по их границе;
//! - [`brief`] — справка из дословных выдержек, бюджет и место канала агента;
//! - [`client`] — обращения к модели клиентом внутренних работ (`works::conn`, `works::exec`:
//!   Vault, закрепление адреса, политика `[works]`, пределы `works.limits`, слот интерактивной
//!   полосы `preprocess_parallel` и ёмкость сервера модели — M8.10 §3, аудит `key_use`) и строка
//!   журнала работ `kind = preprocess`;
//! - [`tools`] — поиск и чтение от имени запроса в области токена (M8.2), маска секретов.

pub mod brief;
pub mod client;
pub mod engine;
pub mod idents;
pub mod keys;
pub mod plan;
pub mod prompts;
pub mod rank;
pub mod settings;
pub mod tools;
pub mod units;

use zam_core::TargetRef;

/// Промпт `deep`, байт (§3: до 16 КиБ; длиннее — начало по границе символа).
pub const PROMPT_MAX_BYTES: usize = 16 * 1024;
/// Обращений к модели за запрос — не больше с учётом одного разрешённого повтора после 502/503/504.
pub const CALLS_MAX: usize = 2;

/// Профиль справки локальной модели. `M84` нужен для сопоставимых замеров, `V2` — действующий.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Profile {
    M84,
    #[default]
    V2,
}

impl Profile {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "m8.4" => Some(Self::M84),
            "v2" => Some(Self::V2),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::M84 => "m8.4",
            Self::V2 => "v2",
        }
    }

    pub fn params(self) -> ProfileParams {
        match self {
            Self::M84 => ProfileParams {
                seed_top_k: 20,
                search_budget: 16_000,
                w_prompt: 1.0,
                extract_top: 10,
                shown_max: 5,
                shown_no_rerank_max: 5,
                strong_max: rank::STRONG_MAX,
                attn_max: 0,
                more_max: 0,
                whole_max: 0,
                score_weights: (0.4, 0.4, 0.2, 0.0),
                structural: false,
                correction_round: false,
            },
            Self::V2 => ProfileParams {
                seed_top_k: 40,
                search_budget: 32_000,
                w_prompt: 2.0,
                extract_top: 40,
                shown_max: 4,
                shown_no_rerank_max: 18,
                strong_max: 1,
                attn_max: 1,
                more_max: 2,
                whole_max: 0,
                score_weights: (0.35, 0.35, 0.15, 0.15),
                structural: true,
                correction_round: true,
            },
        }
    }
}

/// Числа профиля собраны в одном месте, чтобы реплей менял их без правки алгоритма.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileParams {
    pub seed_top_k: usize,
    pub search_budget: usize,
    pub w_prompt: f64,
    pub extract_top: usize,
    pub shown_max: usize,
    pub shown_no_rerank_max: usize,
    pub strong_max: usize,
    pub attn_max: usize,
    pub more_max: usize,
    pub whole_max: usize,
    pub score_weights: (f64, f64, f64, f64),
    pub structural: bool,
    pub correction_round: bool,
}
/// Вид строки журнала работ (`work_calls.kind`).
pub const JOURNAL_KIND: &str = "preprocess";
/// Префикс столбца `run` строки журнала: за ним — JSON сводки ([`client::RunSummary`]).
pub const JOURNAL_RUN_PREFIX: &str = "preprocess:";
/// Символов запроса в журнале работ (§2).
pub const JOURNAL_PROMPT_CHARS: usize = 80;

/// Итог препроцессинга (поле `preprocess.outcome` ответа `/recall`, итог строки журнала).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Справка из выбранных моделью фрагментов.
    Ok,
    /// Модель ничего не выбрала, упала или не уложилась — справка из первых фрагментов поиска
    /// (причина — в журнале работ).
    Fallback,
    /// Поиск пуст, модель не уложилась в срок — обычные подсказки.
    Timeout,
    /// Поиск пуст, модель или подключение не ответили (класс — в журнале) — обычные подсказки.
    ModelError,
    /// Поиск пуст (и модель ничего не добавила) — тишина, как у обычного `prompt`.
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
            Outcome::Fallback => "fallback",
            Outcome::Timeout => "timeout",
            Outcome::ModelError => "model_error",
            Outcome::Empty => "empty",
            Outcome::Off => "off",
            Outcome::Skipped => "skipped",
        }
    }
}

/// Где лежит фрагмент — для учёта показа (`session_seen`, `usage`): индекс цели области запроса,
/// ссылка и ревизия.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    pub target: usize,
    pub tref: TargetRef,
    pub rev: i64,
}

/// Откуда фрагмент.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Гибридный поиск (промпт целиком, первые ключи).
    Search,
    /// Точное совпадение: чтение по id из запроса, подзапрос MUST.
    Exact,
    /// Символ карты кода.
    Symbol,
}

/// Фрагмент-кандидат: лист заметки или запись памяти (или символ карты кода) с дословным текстом
/// (маска секретов). Модели — превью под номером `[label]`; агенту — текст целиком.
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    /// Dependencies changed since the observation. Empty is not a freshness proof.
    pub stale_refs: Vec<String>,
    pub status: Option<String>,
    /// Номер фрагмента (ставит цикл, с 1).
    pub label: usize,
    /// Ссылка агенту: `i:|n:|c:|k:|q:|t:<id>`, у символа карты — `<путь>#<qual>`.
    pub id: String,
    /// Вид: `insight/gotcha`, `note`, `changelog`, `code`, …
    pub kind: String,
    /// Заголовок записи или `путь › секция` заметки.
    pub title: String,
    /// `ax | th | hyp`.
    pub cert: Option<String>,
    /// Фрагмент поиска (без маркеров подсветки).
    pub snippet: String,
    /// Размер текста фрагмента, токенов (0 — неизвестен).
    pub tokens: usize,
    /// Размер полной записи или текущей ревизии заметки, токенов (0 — неизвестен).
    pub full_tokens: usize,
    /// Поисковые каналы, которые вернули фрагмент: `fts`, `vector`, `trigram`.
    pub sources: Vec<String>,
    /// Дата обновления источника в формате поискового API.
    pub updated_at: Option<String>,
    /// Заметка из пространства Rules.
    pub is_rules: bool,
    /// Текст фрагмента (маска секретов; у символа — строка карты).
    pub text: Option<String>,
    /// Листы фрагмента (`chunk_id`); у прочитанного целиком — пусто.
    pub chunk_ids: Vec<String>,
    /// Уже выдано этой сессии (лист фрагмента или цель целиком).
    pub seen: bool,
    pub origin: Origin,
    pub loc: Option<Loc>,
}

impl Evidence {
    /// Фрагмент без номера и текста.
    pub fn new(id: impl Into<String>, kind: impl Into<String>, title: impl Into<String>) -> Self {
        Evidence {
            stale_refs: Vec::new(),
            status: None,
            label: 0,
            id: id.into(),
            kind: kind.into(),
            title: title.into(),
            cert: None,
            snippet: String::new(),
            tokens: 0,
            full_tokens: 0,
            sources: Vec::new(),
            updated_at: None,
            is_rules: false,
            text: None,
            chunk_ids: Vec::new(),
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

    /// Ключ повтора: id и листы (у прочитанного целиком — один id).
    pub fn key(&self) -> String {
        if self.chunk_ids.is_empty() {
            self.id.clone()
        } else {
            format!("{}#{}", self.id, self.chunk_ids.join(","))
        }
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

    #[test]
    fn evidence_key() {
        let mut e = Evidence::new("n:A", "note", "a.md");
        assert_eq!(e.key(), "n:A");
        e.chunk_ids = vec!["c1".into(), "c2".into()];
        assert_eq!(e.key(), "n:A#c1,c2");
    }
}
