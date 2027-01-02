//! Общие типы посредника памяти `zam proxy` (M9.1 §6.1, §7.4, §8.1): режимы проекта, класс
//! запроса, единый расход [`Usage`], квота, шаг сессии [`Step`] и пачки записи на сервер. Одни
//! типы у посредника (`zam-cli`), сервера (`zam-server`) и хранилища (`zam-store`): проводные имена
//! полей и значений — часть API (`POST /sessions/{id}/steps`, `POST /usage/models`,
//! `GET /proxy/settings`), их только добавляют, не переименовывают.
//!
//! **Прямая совместимость** (спул `spool/<hex16>.jsonl` прежней версии `zam`, старый клиент с
//! новым сервером): новые поля [`Step`], [`Call`], [`Usage`], [`StepsBatch`], [`UsageRow`] и
//! [`UsageBatch`] добавляются только как `Option` или с `#[serde(default)]`; незнакомые поля при
//! разборе пропускаются, `deny_unknown_fields` не ставить. У проводных перечислений без
//! запасного варианта, таких как [`ProxyMode`], новое значение ломает разбор старым клиентом:
//! его добавляют только вместе с новой версией протокола и согласованным обновлением клиентов.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Режим проекта (§6.1): `normal` — «Обычный», `limit` — «Сжатие по лимиту токенов», `memory` —
/// «Чистая память». Нет настройки — «Обычный».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    #[default]
    Normal,
    Limit,
    Memory,
}

impl ProxyMode {
    /// Проводное имя: `normal` | `limit` | `memory`.
    pub fn as_str(self) -> &'static str {
        match self {
            ProxyMode::Normal => "normal",
            ProxyMode::Limit => "limit",
            ProxyMode::Memory => "memory",
        }
    }

    /// Режим по проводному имени; незнакомое имя — `None`.
    pub fn parse(s: &str) -> Option<ProxyMode> {
        match s {
            "normal" => Some(ProxyMode::Normal),
            "limit" => Some(ProxyMode::Limit),
            "memory" => Some(ProxyMode::Memory),
            _ => None,
        }
    }
}

/// Режимы, которые принимает эта версия (§6.1).
pub const AVAILABLE: &[ProxyMode] = &[ProxyMode::Normal, ProxyMode::Limit, ProxyMode::Memory];

/// Агенты посредника — имена как у хуков (`zam-cli`, `cmd::hook::Agent::name`).
pub const AGENTS: [&str; 3] = ["claude-code", "codex", "kimi-code"];

/// Префикс ключа `user_settings` с режимами проекта: `proxy.project.<guid решения>` (§6.1).
pub const PROJECT_KEY_PREFIX: &str = "proxy.project.";

/// Ключ `settings` умолчания администратора «включать посредник при подключении проекта» (§6.1):
/// bool, нет ключа — `false`.
pub const DEFAULT_ENABLED_KEY: &str = "proxy.default_enabled";

/// Признак сервера в `/health.features` (§8.3): шаги, расход, квота, режимы проекта и
/// `proxy.default_enabled`.
pub const FEATURE: &str = "memory_proxy";

/// Режимы проекта у пользователя (§6.1) — значение ключа `proxy.project.<guid>`, например
/// `{"default": "normal", "agents": {"codex": "memory"}, "limit_tokens": {"claude-code": 120000}}`.
/// Все поля необязательны; незнакомые поля (например, `rev` сервера) при разборе пропускаются.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProjectModes {
    /// Режим для всех агентов проекта.
    #[serde(default)]
    pub default: ProxyMode,
    /// Замены для отдельных агентов: имя агента → режим.
    #[serde(default)]
    pub agents: BTreeMap<String, ProxyMode>,
    /// Лимит токенов режима `limit` по агентам.
    #[serde(default)]
    pub limit_tokens: BTreeMap<String, u64>,
}

impl ProjectModes {
    /// Действующий режим агента: замена из `agents`, иначе `default`.
    pub fn effective(&self, agent: &str) -> ProxyMode {
        self.agents.get(agent).copied().unwrap_or(self.default)
    }

    /// Проверка перед записью (`PUT /solutions/{guid}/proxy`, §6.1); ошибка — текст для человека
    /// (ответ 400):
    /// - агент в `agents` или `limit_tokens` не из [`AGENTS`] — `незнакомый агент «<имя>»: …`
    ///   со списком известных;
    /// - режим `default` или замены вне `available` — `режим «<имя>» не поддерживается`.
    ///
    /// Текст об агенте и проверка ключей `limit_tokens` — **[решение исполнителя M9.1]**.
    pub fn validate(&self, available: &[ProxyMode]) -> Result<(), String> {
        let mut agents = self.agents.keys().chain(self.limit_tokens.keys());
        if let Some(a) = agents.find(|a| !AGENTS.contains(&a.as_str())) {
            return Err(format!(
                "незнакомый агент «{a}»: известны {}",
                AGENTS.join(", ")
            ));
        }
        let mut modes = std::iter::once(&self.default).chain(self.agents.values());
        match modes.find(|m| !available.contains(m)) {
            Some(m) => Err(format!("режим «{}» не поддерживается", m.as_str())),
            None => Ok(()),
        }
    }
}

/// Класс запроса к модели (§7.3): `main` — основной агент, `subagent` — субагент, `auxiliary` —
/// служебный запрос агента, `compaction` — сжатие истории. На проводе — строка; незнакомый класс
/// хранится исходной строкой ([`RequestClass::Other`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RequestClass {
    Main,
    Subagent,
    Auxiliary,
    Compaction,
    /// Класс, которого эта версия не знает, — исходное значение как есть. Создаётся только через
    /// [`RequestClass::from_wire`]; ручная сборка может нарушить инвариант незнакомого класса.
    Other(String),
}

impl RequestClass {
    /// Класс по проводному имени; незнакомое — [`RequestClass::Other`] с исходной строкой.
    pub fn from_wire(s: &str) -> RequestClass {
        match s {
            "main" => RequestClass::Main,
            "subagent" => RequestClass::Subagent,
            "auxiliary" => RequestClass::Auxiliary,
            "compaction" => RequestClass::Compaction,
            other => RequestClass::Other(other.to_string()),
        }
    }

    /// Проводное имя: `main` | `subagent` | `auxiliary` | `compaction` | исходная строка.
    pub fn as_str(&self) -> &str {
        match self {
            RequestClass::Main => "main",
            RequestClass::Subagent => "subagent",
            RequestClass::Auxiliary => "auxiliary",
            RequestClass::Compaction => "compaction",
            RequestClass::Other(s) => s,
        }
    }
}

impl Serialize for RequestClass {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RequestClass {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<RequestClass, D::Error> {
        let s = <Cow<'de, str>>::deserialize(d)?;
        Ok(RequestClass::from_wire(&s))
    }
}

/// Единый расход токенов одного запроса или суммы запросов (§7.4). Поля, которых нет у
/// провайдера, равны 0; при разборе отсутствующее поле — тоже 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Свежий вход; у OpenAI Responses и Chat Completions — `input` минус `cached`.
    pub input_fresh: u64,
    /// Вход, прочитанный из кэша.
    pub cache_read: u64,
    /// Запись в кэш на короткий срок: 5 минут у Anthropic, 30 минут у OpenAI Responses.
    pub cache_write_5m: u64,
    /// Запись в кэш на долгий срок: 1 час у Anthropic, 12 часов у OpenAI Responses.
    pub cache_write_1h: u64,
    /// Выход модели.
    pub output: u64,
    /// Токены рассуждений.
    pub reasoning: u64,
}

impl Usage {
    /// Прибавляет расход `o` поле к полю; переполнение упирается в `u64::MAX`
    /// **[решение исполнителя M9.1]**.
    pub fn add(&mut self, o: &Usage) {
        self.input_fresh = self.input_fresh.saturating_add(o.input_fresh);
        self.cache_read = self.cache_read.saturating_add(o.cache_read);
        self.cache_write_5m = self.cache_write_5m.saturating_add(o.cache_write_5m);
        self.cache_write_1h = self.cache_write_1h.saturating_add(o.cache_write_1h);
        self.output = self.output.saturating_add(o.output);
        self.reasoning = self.reasoning.saturating_add(o.reasoning);
    }
}

/// Квота агента (§7.4): пары «имя заголовка — значение», без значений секретов.
pub type Quota = BTreeMap<String, String>;

/// Вызов инструмента в шаге (§8.1). Пределы — [`limits`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    /// Имя инструмента.
    pub name: String,
    /// Аргументы, до [`limits::ARGS_MAX`] байт.
    pub args: String,
    /// Начало результата, до [`limits::RESULT_EDGE`] байт.
    pub result_head: String,
    /// Конец результата, до [`limits::RESULT_EDGE`] байт.
    pub result_tail: String,
    /// Полная длина результата, байт.
    pub result_len: u64,
    /// Первые 16 hex-символов sha256 результата.
    pub result_sha16: String,
    /// Инструмент вернул ошибку.
    pub is_error: bool,
}

/// Шаг сессии (§8.1): один запрос к модели в сессии проекта zam. Содержимое (`prompt`, `calls`,
/// `answer`) — только у классов `main` и `subagent`; у остальных — метаданные и `usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Номер шага в сессии; строго растёт, его ведёт посредник.
    pub seq: u64,
    /// Необязательный ключ шага для точного устранения повторов доставки.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    /// Имя агента, как у хуков ([`AGENTS`]).
    pub agent: String,
    /// Класс запроса (§7.3).
    pub class: RequestClass,
    /// Id субагента, если есть.
    pub sub_id: Option<String>,
    /// Ключ хода агента.
    pub turn_key: Option<String>,
    /// Действующий режим проекта.
    pub mode: ProxyMode,
    /// Модель из тела запроса.
    pub model: Option<String>,
    /// Время начала, RFC 3339 UTC.
    pub started_at: String,
    /// Длительность, мс.
    pub ms: u64,
    /// Код ответа.
    pub status: u16,
    /// Разбор не завершён (ошибка разбора, обрыв).
    pub partial: bool,
    /// Новый запрос пользователя, до [`limits::PROMPT_MAX`] байт.
    pub prompt: Option<String>,
    /// Вызовы инструментов.
    pub calls: Vec<Call>,
    /// Итоговый текст модели, до [`limits::ANSWER_MAX`] байт.
    pub answer: Option<String>,
    /// Клиент сбросил историю (сжатие, `/rewind`, `/resume` на другой машине; §7.5).
    pub history_reset: bool,
    /// Расход запроса.
    pub usage: Usage,
    /// Квота из заголовков ответа.
    pub quota: Quota,
}

impl Step {
    /// Только полностью разобранный успешный ответ может закрыть ход.
    pub fn completed_answer(&self) -> Option<&str> {
        self.answer
            .as_deref()
            .filter(|_| !self.partial && (200..300).contains(&self.status))
    }
}

/// Детерминированный пакет памяти сессии (`GET /api/v1/sessions/{id}/context`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionContext {
    /// Версия формата пакета.
    pub version: u16,
    /// Текст, который посредник вставляет в контекст модели.
    pub pack: String,
    /// Последний шаг сессии, включённый в выборку сервера.
    pub through_seq: u64,
    /// SHA-256 `pack`, hex в нижнем регистре.
    pub sha256: String,
    /// Оценка размера `pack` общим счётчиком токенов проекта.
    pub tokens: usize,
    /// Пакет сокращён до серверного предела токенов.
    pub truncated: bool,
}

/// Пачка шагов `POST /api/v1/sessions/{id}/steps` (§8.3): до [`limits::BATCH_MAX`] шагов.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepsBatch {
    /// Имя агента.
    pub agent: String,
    /// Guid решения сессии, если известно.
    pub solution: Option<String>,
    /// Id сессии родителя (§5.2): у субагента Codex со своим id сессии, чья регистрация взята у
    /// родителя (`parent_thread_id`). Сервер создаёт сессию дочерней (`parent_id`); у
    /// существующей сессии родитель не меняется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Шаги.
    pub steps: Vec<Step>,
}

/// Строка расхода за день — для сессий «вне проекта» (§8.3, `POST /api/v1/usage/models`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRow {
    /// День UTC, `yyyy-MM-dd`.
    pub day: String,
    /// Имя агента.
    pub agent: String,
    /// Модель.
    pub model: String,
    /// Класс запроса.
    pub class: RequestClass,
    /// Число запросов.
    pub requests: u64,
    /// Число ответов с кодом от 400.
    pub errors: u64,
    /// Суммарный расход.
    pub usage: Usage,
}

/// Пачка строк расхода `POST /api/v1/usage/models` (§8.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageBatch {
    /// Строки расхода.
    pub rows: Vec<UsageRow>,
    /// Ключ пачки: повтор пачки с тем же ключом (ответ сервера не дошёл, досылка спула) сервер
    /// не прибавляет второй раз; ключ помнится 7 дней. Нет ключа — каждая пачка прибавляется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
}

/// Пределы размера шага и пачки (§8.1, §8.2). Строки режутся по границе символа UTF-8.
pub mod limits {
    /// `prompt` шага, байт.
    pub const PROMPT_MAX: usize = 32 * 1024;
    /// `answer` шага, байт.
    pub const ANSWER_MAX: usize = 32 * 1024;
    /// Аргументы вызова, байт.
    pub const ARGS_MAX: usize = 2048;
    /// Начало и конец результата вызова, байт каждое.
    pub const RESULT_EDGE: usize = 2048;
    /// Шагов в пачке `POST /api/v1/sessions/{id}/steps`.
    pub const BATCH_MAX: usize = 64;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_mode_wire_names() {
        assert_eq!(
            serde_json::to_string(&ProxyMode::Memory).unwrap(),
            "\"memory\""
        );
        assert_eq!(ProxyMode::parse("limit"), Some(ProxyMode::Limit));
        assert_eq!(ProxyMode::parse("x"), None);
        assert_eq!(ProxyMode::default(), ProxyMode::Normal);
        for m in [ProxyMode::Normal, ProxyMode::Limit, ProxyMode::Memory] {
            assert_eq!(ProxyMode::parse(m.as_str()), Some(m));
            assert_eq!(
                serde_json::to_string(&m).unwrap(),
                format!("\"{}\"", m.as_str())
            );
        }
    }

    #[test]
    fn project_modes_effective_override() {
        let pm = ProjectModes {
            default: ProxyMode::Normal,
            agents: BTreeMap::from([("codex".to_string(), ProxyMode::Memory)]),
            limit_tokens: BTreeMap::new(),
        };
        assert_eq!(pm.effective("codex"), ProxyMode::Memory);
        assert_eq!(pm.effective("claude-code"), ProxyMode::Normal);
        // все поля необязательны, незнакомое поле `rev` пропускается
        let parsed: ProjectModes =
            serde_json::from_str(r#"{"agents": {"codex": "memory"}, "rev": 3}"#).unwrap();
        assert_eq!(parsed, pm);
        assert_eq!(
            serde_json::from_str::<ProjectModes>("{}").unwrap(),
            ProjectModes::default()
        );
    }

    #[test]
    fn project_modes_validate_available() {
        assert_eq!(ProjectModes::default().validate(AVAILABLE), Ok(()));
        for mode in [ProxyMode::Normal, ProxyMode::Limit, ProxyMode::Memory] {
            let modes = ProjectModes {
                default: mode,
                ..ProjectModes::default()
            };
            assert_eq!(modes.validate(AVAILABLE), Ok(()));
        }
        let memory_for_codex = ProjectModes {
            agents: BTreeMap::from([("codex".to_string(), ProxyMode::Memory)]),
            ..ProjectModes::default()
        };
        assert_eq!(memory_for_codex.validate(AVAILABLE), Ok(()));
        let err = memory_for_codex.validate(&[ProxyMode::Normal]).unwrap_err();
        assert!(err.contains("не поддерживается"), "{err}");
        let gemini = ProjectModes {
            agents: BTreeMap::from([("gemini".to_string(), ProxyMode::Normal)]),
            ..ProjectModes::default()
        };
        let err = gemini.validate(AVAILABLE).unwrap_err();
        assert!(err.contains("gemini"), "{err}");
        let gemini_limit = ProjectModes {
            limit_tokens: BTreeMap::from([("gemini".to_string(), 1000)]),
            ..ProjectModes::default()
        };
        assert!(gemini_limit.validate(AVAILABLE).is_err());
    }

    #[test]
    fn request_class_other_roundtrip() {
        let c = RequestClass::from_wire("session_title");
        assert_eq!(c, RequestClass::Other("session_title".to_string()));
        assert_eq!(c.as_str(), "session_title");
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(json, "\"session_title\"");
        assert_eq!(serde_json::from_str::<RequestClass>(&json).unwrap(), c);
        for (wire, known) in [
            ("main", RequestClass::Main),
            ("subagent", RequestClass::Subagent),
            ("auxiliary", RequestClass::Auxiliary),
            ("compaction", RequestClass::Compaction),
        ] {
            assert_eq!(RequestClass::from_wire(wire), known);
            assert_eq!(known.as_str(), wire);
        }
    }

    #[test]
    fn step_json_field_names() {
        let step = Step {
            seq: 1,
            step_id: None,
            agent: "codex".to_string(),
            class: RequestClass::Main,
            sub_id: None,
            turn_key: Some("t1".to_string()),
            mode: ProxyMode::Normal,
            model: Some("gpt-5".to_string()),
            started_at: "2026-12-07T10:00:00Z".to_string(),
            ms: 1200,
            status: 200,
            partial: false,
            prompt: Some("вопрос".to_string()),
            calls: vec![Call {
                name: "shell".to_string(),
                args: "{}".to_string(),
                result_head: "ok".to_string(),
                result_tail: String::new(),
                result_len: 2,
                result_sha16: "0123456789abcdef".to_string(),
                is_error: false,
            }],
            answer: None,
            history_reset: false,
            usage: Usage {
                cache_write_1h: 7,
                ..Usage::default()
            },
            quota: Quota::from([("x-codex-plan-type".to_string(), "plus".to_string())]),
        };
        let v = serde_json::to_value(&step).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut want = [
            "seq",
            "agent",
            "class",
            "sub_id",
            "turn_key",
            "mode",
            "model",
            "started_at",
            "ms",
            "status",
            "partial",
            "prompt",
            "calls",
            "answer",
            "history_reset",
            "usage",
            "quota",
        ];
        want.sort_unstable();
        assert_eq!(keys, want);
        assert_eq!(v["usage"]["cache_write_1h"], 7);
        assert_eq!(v["class"], "main");
        assert_eq!(v["mode"], "normal");
        assert_eq!(serde_json::from_value::<Step>(v).unwrap(), step);
    }

    #[test]
    fn step_unknown_fields_ignored() {
        // шаг будущей версии: лишние поля у шага, вызова и расхода, в `usage` — не все поля
        let json = r#"{"seq": 1, "agent": "codex", "class": "main", "sub_id": null,
            "turn_key": null, "mode": "normal", "model": null,
            "started_at": "2026-12-07T10:00:00Z", "ms": 5, "status": 200, "partial": false,
            "prompt": null, "answer": null, "history_reset": false, "quota": {},
            "calls": [{"name": "shell", "args": "{}", "result_head": "", "result_tail": "",
                "result_len": 0, "result_sha16": "", "is_error": false, "future_call": 1}],
            "usage": {"output": 3, "future_usage": 9}, "future_field": [1, 2]}"#;
        let step: Step = serde_json::from_str(json).unwrap();
        assert_eq!(step.seq, 1);
        assert_eq!(step.calls.len(), 1);
        assert_eq!(
            step.usage,
            Usage {
                output: 3,
                ..Usage::default()
            }
        );
    }

    /// Итоговая рецензия M9.1 (I1): `parent` пачки — необязательный; без него поля в JSON нет, и
    /// пачка без поля (посредник прежней версии) читается с `None`.
    #[test]
    fn steps_batch_parent_optional() {
        let b: StepsBatch =
            serde_json::from_str(r#"{"agent": "codex", "solution": null, "steps": []}"#).unwrap();
        assert_eq!(b.parent, None);
        let v = serde_json::to_value(&b).unwrap();
        assert!(v.get("parent").is_none(), "{v}");
        let with = StepsBatch {
            parent: Some("p1".to_string()),
            ..b
        };
        let v = serde_json::to_value(&with).unwrap();
        assert_eq!(v["parent"], "p1");
        assert_eq!(serde_json::from_value::<StepsBatch>(v).unwrap(), with);
    }

    #[test]
    fn usage_missing_fields_are_zero() {
        let u: Usage = serde_json::from_str(r#"{"input_fresh": 10, "output": 2}"#).unwrap();
        assert_eq!(
            u,
            Usage {
                input_fresh: 10,
                output: 2,
                ..Usage::default()
            }
        );
        assert_eq!(
            serde_json::from_str::<Usage>("{}").unwrap(),
            Usage::default()
        );
    }

    #[test]
    fn usage_add_sums_all_fields() {
        let one = Usage {
            input_fresh: 1,
            cache_read: 2,
            cache_write_5m: 3,
            cache_write_1h: 4,
            output: 5,
            reasoning: 6,
        };
        let mut sum = one;
        sum.add(&one);
        assert_eq!(
            sum,
            Usage {
                input_fresh: 2,
                cache_read: 4,
                cache_write_5m: 6,
                cache_write_1h: 8,
                output: 10,
                reasoning: 12,
            }
        );
        let mut max = Usage {
            output: u64::MAX,
            ..Usage::default()
        };
        max.add(&one);
        assert_eq!(max.output, u64::MAX);
    }
}
