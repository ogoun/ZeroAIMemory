//! Порог сжатия контекста агента (`zam init --compact`, M8.5 §3 п. 2, «Чистый контекст»).
//!
//! Расход длинной сессии ≈ шаги × средний контекст; агенты сжимают историю только у края окна
//! (Kimi Code — около 891 тыс. из 1 048 576, средний контекст шага в сессии владельца — 327 тыс.).
//! С памятью ниже порог безопасен: после сжатия память передаёт состояние работы (пакет
//! восстановления и раздел «Прошлая работа»). Без флага `zam init` пороги не трогает.
//!
//! - **Значение** ([`Compact`]): `auto` — [`AUTO_TOKENS`], иначе число токенов (`150000`,
//!   `150k`) в [`TOKENS_RANGE`] (нижняя граница — минимум окна сжатия Claude Code).
//! - **Claude Code** ([`set_claude`]): `autoCompactWindow` верхнего уровня проектного
//!   `.claude/settings.json` (слияние JSON вместе с хуками, прочие ключи на месте).
//! - **Codex** ([`codex_merge`]): проектный `.codex/config.toml` (Codex читает его у доверенного
//!   проекта) — `model_auto_compact_token_limit` (сжатие посреди хода), `model_post_turn_compact_
//!   threshold_percent` (сжатие после ответа, если контекст не меньше этой доли окна; доля — от
//!   окна [`CODEX_WINDOW`] модели gpt-6.2-sol) и `compact_prompt` (инструкция сводки,
//!   [`codex_prompt`]; Codex 0.171 берёт её только при локальном сжатии — у провайдера с
//!   удалённым сжатием, как OpenAI, сводку строит сервер, пороги же действуют всегда:
//!   `session/turn.rs` `run_auto_compact`, сверено 2026-12-03); правка `toml_edit` с сохранением оформления, прочие ключи и таблицы —
//!   байт в байт; BOM и CRLF сохраняются.
//! - **Kimi Code** ([`kimi_merge`]): `max_input_size` в `[models."<alias>".overrides]`
//!   **пользовательского** `config.toml` (общий для всех проектов; `alias` — `default_model`
//!   файла). Модели `alias` в файле нет — отказ без записи: таблица модели без провайдера сломала
//!   бы строгую схему Kimi **[решение исполнителя M8.5]**. Запись — только с явным согласием
//!   (`--yes` или ответ на вопрос) и с копией `config.toml.bak-zam` (её делает запись хуков Kimi).
use toml_edit::{InlineTable, Item, Table, Value};

// разбор и сборка TOML с BOM и CRLF прежнего файла — общие с выключением встроенной памяти
// агентов (M8.7 §7)
use super::merge::{toml_join as join, toml_parse as parse_doc, toml_split as split};
use super::ojson::J;

/// `--compact auto`, токенов **[решение исполнителя M8.5]**: цель — средний контекст в разы
/// меньше 327 тыс. При пороге 150 тыс. контекст между сжатиями растёт от базы (~14 тыс. правил и
/// справки памяти) до 150 тыс., средний — около 80 тыс. (в 4 раза меньше), а одна задача
/// (типичный прирост — десятки тыс.) обычно успевает без сжатия посреди хода. Ниже 100 тыс.
/// Claude Code окно не принимает.
pub const AUTO_TOKENS: u64 = 150_000;
/// Допустимые значения флага, токенов: от минимума окна сжатия Claude Code до 1 млн.
pub const TOKENS_RANGE: std::ops::RangeInclusive<u64> = 100_000..=1_000_000;
/// Окно модели Codex по умолчанию (gpt-6.2-sol), токенов: доля `model_post_turn_compact_
/// threshold_percent` считается от него.
pub const CODEX_WINDOW: u64 = 500_000;
/// Ключ Claude Code.
pub const CLAUDE_KEY: &str = "autoCompactWindow";
/// Ключи Codex.
pub const CODEX_LIMIT_KEY: &str = "model_auto_compact_token_limit";
pub const CODEX_PERCENT_KEY: &str = "model_post_turn_compact_threshold_percent";
pub const CODEX_PROMPT_KEY: &str = "compact_prompt";
/// Ключ Kimi Code в `[models."<alias>".overrides]`.
pub const KIMI_KEY: &str = "max_input_size";

/// Значение `--compact`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compact {
    /// [`AUTO_TOKENS`].
    Auto,
    Tokens(u64),
}

impl Compact {
    /// Порог, токенов.
    pub fn tokens(self) -> u64 {
        match self {
            Compact::Auto => AUTO_TOKENS,
            Compact::Tokens(n) => n,
        }
    }
}

/// Разбор значения флага: `auto`, число токенов или число с `k` (тысячи).
pub fn parse(s: &str) -> Result<Compact, String> {
    let t = s.trim().to_ascii_lowercase();
    if t == "auto" {
        return Ok(Compact::Auto);
    }
    let (digits, mul) = match t.strip_suffix('k') {
        Some(d) => (d, 1000),
        None => (t.as_str(), 1),
    };
    let n = digits
        .replace('_', "")
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mul))
        .ok_or_else(|| format!("«{s}»: auto или число токенов (150000, 150k)"))?;
    if !TOKENS_RANGE.contains(&n) {
        return Err(format!(
            "«{s}»: порог сжатия — от {} до {} токенов",
            TOKENS_RANGE.start(),
            TOKENS_RANGE.end()
        ));
    }
    Ok(Compact::Tokens(n))
}

/// Доля окна Codex для порога `tokens`, % (с округлением, 1..=95).
pub fn codex_percent(tokens: u64) -> u64 {
    ((tokens * 100 + CODEX_WINDOW / 2) / CODEX_WINDOW).clamp(1, 95)
}

/// `autoCompactWindow` верхнего уровня `.claude/settings.json`.
pub fn set_claude(j: &mut J, tokens: u64) -> Result<(), String> {
    if !matches!(j, J::Obj(_)) {
        return Err("верхний уровень — не объект JSON".into());
    }
    j.set(CLAUDE_KEY, J::Num(tokens.into()));
    Ok(())
}

const CODEX_PROMPT_RU_V1: &str = "Ты сжимаешь разговор агента в сводку для модели, которая продолжит работу. Сводка короткая: цель пользователя, принятые решения и ограничения, что сделано и что осталось, открытые вопросы, следующий шаг. Ход работы подробно не пересказывай: состояние работы (задачи с next_step, решения, ловушки, итог прошлой работы) хранит память ZeroAIMemory и после сжатия передаст его сама. Ссылки на записи памяти (k:…, i:…, c:…, n:…), пути файлов и точные команды сохрани дословно.";
const CODEX_PROMPT_EN_V1: &str = "You are compacting an agent conversation into a handoff summary for the model that continues the work. Keep it short: the user's goal, decisions and constraints, what is done and what remains, open questions, the next step. Do not retell the work in detail: the ZeroAIMemory memory keeps the work state (tasks with next_step, decisions, gotchas, recent work) and hands it over after compaction by itself. Keep memory references (k:…, i:…, c:…, n:…), file paths and exact commands verbatim.";
const CODEX_PROMPT_RU: &str = "Ты сжимаешь разговор агента в сводку для модели, которая продолжит работу. Сводка для продолжения работы — короткая (до 2500 знаков), по убыванию важности: 1) цель пользователя и ограничения; 2) «Задача на момент ЧЧ:ММ UTC»: что сделано, что идёт, следующий шаг — это состояние на момент сжатия, а не новое поручение; 3) решения — каждое с причиной («потому что …»); 4) дословно: пути файлов со строкой, команды, точный текст ошибок, числа вместе с тем, что они значат; 5) открытые вопросы человеку. Слова человека в кавычках — только дословно и с указанием сообщения, иначе пометь «(пересказ)». Ход рассуждений, вывод инструментов и отвергнутые гипотезы отбрось, но одной строкой «Отброшено: …» назови, что именно. Ссылки на записи памяти (k:…, i:…, c:…, n:…) сохрани дословно: подробности работы память ZeroAIMemory передаст после сжатия сама. Не подражай стилю прежних сводок.";
const CODEX_PROMPT_EN: &str = "You are compacting an agent conversation into a handoff summary for the model that continues the work. Keep the summary short (up to 2500 characters), in decreasing order of importance: 1) the user's goal and constraints; 2) \"Task as of HH:MM UTC\": what is done, what is in progress, the next step — this is the state at compaction time, not a new instruction; 3) decisions — each with its reason (\"because …\"); 4) verbatim: file paths with line numbers, commands, exact error text, numbers together with what they mean; 5) open questions for the user. Quoted user words must be verbatim and attributed to their message; otherwise mark them \"(paraphrase)\". Drop reasoning, tool output and rejected hypotheses, but name what was dropped in one line \"Dropped: …\". Keep memory references (k:…, i:…, c:…, n:…) verbatim: ZeroAIMemory will provide the work details after compaction itself. Do not imitate the style of previous summaries.";

/// Все выпущенные инструкции Codex, старые первыми: список только пополняется. Последняя пара —
/// текущие RU/EN; прежние нужны, чтобы отличить обновляемый текст zam от пользовательского.
pub const CODEX_PROMPTS_PREV: &[(&str, &str)] = &[
    (CODEX_PROMPT_RU_V1, CODEX_PROMPT_EN_V1),
    (CODEX_PROMPT_RU, CODEX_PROMPT_EN),
];

/// Инструкция сводки Codex (`compact_prompt` заменяет его собственную): `lang` — язык блока.
pub fn codex_prompt(lang: &str) -> &'static str {
    let (ru, en) = CODEX_PROMPTS_PREV[CODEX_PROMPTS_PREV.len() - 1];
    if lang == "en" { en } else { ru }
}

fn prompt_norm(s: &str) -> String {
    s.replace("\r\n", "\n").trim().to_string()
}

/// Выпущенный текст и его язык; сравнение — после нормализации CRLF и trim самим TOML-парсером.
fn released_prompt(s: &str) -> Option<(usize, bool)> {
    let s = prompt_norm(s);
    CODEX_PROMPTS_PREV
        .iter()
        .enumerate()
        .find_map(|(i, (ru, en))| {
            if s == prompt_norm(ru) {
                Some((i, true))
            } else if s == prompt_norm(en) {
                Some((i, false))
            } else {
                None
            }
        })
}

/// У `compact_prompt` свой текст, который `zam init --compact` не должен заменять.
pub fn codex_prompt_custom(existing: Option<&str>) -> bool {
    let Some(old) = existing else { return false };
    let (_, body, _) = split(old);
    let Ok(doc) = parse_doc(body) else {
        return false;
    };
    doc.get(CODEX_PROMPT_KEY)
        .and_then(Item::as_str)
        .is_some_and(|s| released_prompt(s).is_none())
}

/// Автообновление только ранее выпущенного текста, на текущий того же языка. Текущий,
/// пользовательский и отсутствующий `compact_prompt` не дают записи; прочий файл не меняется.
pub fn codex_prompt_migrate(existing: &str) -> Result<Option<String>, String> {
    let (bom, body, crlf) = split(existing);
    let mut doc = parse_doc(body)?;
    let Some(old) = doc.get(CODEX_PROMPT_KEY).and_then(Item::as_str) else {
        return Ok(None);
    };
    let Some((version, russian)) = released_prompt(old) else {
        return Ok(None);
    };
    if version + 1 == CODEX_PROMPTS_PREV.len() {
        return Ok(None);
    }
    let (ru, en) = CODEX_PROMPTS_PREV[CODEX_PROMPTS_PREV.len() - 1];
    let key = doc
        .as_table()
        .get_key_value(CODEX_PROMPT_KEY)
        .map(|(key, _)| key.clone());
    let decor = doc
        .get(CODEX_PROMPT_KEY)
        .and_then(Item::as_value)
        .map(|v| v.decor().clone());
    let mut value = Value::from(if russian { ru } else { en });
    if let Some(decor) = decor {
        *value.decor_mut() = decor;
    }
    if let Some(key) = key {
        doc.as_table_mut()
            .insert_formatted(&key, Item::Value(value));
    } else {
        doc.insert(CODEX_PROMPT_KEY, Item::Value(value));
    }
    Ok(Some(join(bom, &doc, crlf)))
}

/// Проектный `.codex/config.toml` с порогом `tokens` и инструкцией сводки `prompt` (см. модуль).
/// Отсутствующая инструкция добавляется, выпущенная zam обновляется на том же языке,
/// пользовательская сохраняется; пороги обновляются независимо от неё.
pub fn codex_merge(existing: Option<&str>, tokens: u64, prompt: &str) -> Result<String, String> {
    let old = existing.unwrap_or("");
    let (bom, body, crlf) = split(old);
    let mut doc = parse_doc(body)?;
    let mut want: Vec<(&str, Value)> = vec![
        (CODEX_LIMIT_KEY, Value::from(tokens as i64)),
        (CODEX_PERCENT_KEY, Value::from(codex_percent(tokens) as i64)),
    ];
    match doc.get(CODEX_PROMPT_KEY) {
        None => want.push((CODEX_PROMPT_KEY, Value::from(prompt))),
        Some(item) => {
            let value = item
                .as_value()
                .ok_or_else(|| format!("{CODEX_PROMPT_KEY} — таблица, а не значение"))?;
            if let Some(s) = value.as_str()
                && let Some((_, russian)) = released_prompt(s)
            {
                want.push((
                    CODEX_PROMPT_KEY,
                    Value::from(codex_prompt(if russian { "ru" } else { "en" })),
                ));
            }
        }
    }
    let same = want.iter().all(|(k, v)| {
        doc.get(k)
            .and_then(Item::as_value)
            .is_some_and(|x| match (x, v) {
                (Value::Integer(a), Value::Integer(b)) => a.value() == b.value(),
                (Value::String(a), Value::String(b)) => a.value() == b.value(),
                _ => false,
            })
    });
    if same {
        return Ok(old.to_string());
    }
    for (k, v) in want {
        if doc.get(k).is_some_and(|i| !i.is_value()) {
            return Err(format!("{k} — таблица, а не значение"));
        }
        doc.insert(k, Item::Value(v));
    }
    Ok(join(bom, &doc, crlf))
}

/// Пользовательский `config.toml` Kimi Code с `max_input_size = tokens` модели `default_model`
/// (см. модуль): новый текст и имя модели; уже такой — прежний текст.
pub fn kimi_merge(existing: Option<&str>, tokens: u64) -> Result<(String, String), String> {
    let old = existing.unwrap_or("");
    let (bom, body, crlf) = split(old);
    let mut doc = parse_doc(body)?;
    let alias = doc
        .get("default_model")
        .and_then(Item::as_str)
        .map(str::to_string)
        .filter(|a| !a.trim().is_empty())
        .ok_or("нет default_model — модель, которой задать порог, неизвестна")?;
    let missing = || format!("нет [models.\"{alias}\"] (default_model) — задайте порог вручную");
    let model = doc
        .get_mut("models")
        .and_then(|m| m.as_table_like_mut())
        .and_then(|m| m.get_mut(&alias))
        .ok_or_else(missing)?;
    let inline = model.is_inline_table();
    let model = model.as_table_like_mut().ok_or_else(missing)?;
    if model
        .get("overrides")
        .and_then(Item::as_table_like)
        .and_then(|o| o.get(KIMI_KEY))
        .and_then(Item::as_integer)
        == Some(tokens as i64)
    {
        return Ok((old.to_string(), alias));
    }
    if model.get("overrides").is_none() {
        let fresh = if inline {
            Item::Value(Value::InlineTable(InlineTable::new()))
        } else {
            Item::Table(Table::new())
        };
        model.insert("overrides", fresh);
    }
    let ov = model
        .get_mut("overrides")
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| format!("models.\"{alias}\".overrides — не таблица"))?;
    ov.insert(KIMI_KEY, toml_edit::value(tokens as i64));
    Ok((join(bom, &doc, crlf), alias))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_values() {
        assert_eq!(parse("auto").unwrap(), Compact::Auto);
        assert_eq!(parse("AUTO").unwrap().tokens(), AUTO_TOKENS);
        assert_eq!(parse("150000").unwrap(), Compact::Tokens(150_000));
        assert_eq!(parse("120k").unwrap(), Compact::Tokens(120_000));
        assert_eq!(parse("200_000").unwrap(), Compact::Tokens(200_000));
        for bad in ["", "99999", "1000001", "x", "-5", "1.5k"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(codex_percent(150_000), 30);
        assert_eq!(codex_percent(100_000), 20);
        assert_eq!(codex_percent(1_000_000), 95);
    }

    #[test]
    fn claude_key_set_in_place() {
        let mut j =
            J::parse("{\"model\": \"opus\", \"autoCompactWindow\": 900000, \"x\": 1}").unwrap();
        set_claude(&mut j, 150_000).unwrap();
        assert_eq!(
            j.pretty(),
            "{\n  \"model\": \"opus\",\n  \"autoCompactWindow\": 150000,\n  \"x\": 1\n}\n"
        );
        assert!(set_claude(&mut J::parse("[]").unwrap(), 1).is_err());
    }

    /// Codex: ключи верхнего уровня — до таблиц, прочее байт в байт; повтор — без изменений; BOM
    /// и CRLF сохраняются; битый TOML — ошибка.
    #[test]
    fn codex_keys_merged() {
        let old =
            "# мой конфиг\nmodel = \"gpt-6.2-sol\"  # модель\n\n[mcp_servers.x]\ncommand = \"y\"\n";
        let new = codex_merge(Some(old), 150_000, "сводка").unwrap();
        assert!(
            new.starts_with("# мой конфиг\nmodel = \"gpt-6.2-sol\"  # модель\n"),
            "{new}"
        );
        assert!(new.contains("[mcp_servers.x]\ncommand = \"y\"\n"), "{new}");
        let doc: toml::Table = toml::from_str(&new).unwrap();
        assert_eq!(doc[CODEX_LIMIT_KEY].as_integer(), Some(150_000));
        assert_eq!(doc[CODEX_PERCENT_KEY].as_integer(), Some(30));
        assert_eq!(doc[CODEX_PROMPT_KEY].as_str(), Some("сводка"));
        assert_eq!(doc["mcp_servers"]["x"]["command"].as_str(), Some("y"));
        assert_eq!(codex_merge(Some(&new), 150_000, "сводка").unwrap(), new);
        let other = codex_merge(Some(&new), 200_000, "сводка").unwrap();
        let doc: toml::Table = toml::from_str(&other).unwrap();
        assert_eq!(doc[CODEX_PERCENT_KEY].as_integer(), Some(40));
        let fresh = codex_merge(None, 150_000, "сводка").unwrap();
        assert!(toml::from_str::<toml::Table>(&fresh).is_ok(), "{fresh}");
        let crlf = codex_merge(Some("\u{feff}a = 1\r\n"), 150_000, "s").unwrap();
        assert!(
            crlf.starts_with('\u{feff}') && !crlf.replace("\r\n", "").contains('\n'),
            "{crlf:?}"
        );
        assert!(codex_merge(Some("x = ["), 150_000, "s").is_err());
    }

    #[test]
    fn codex_released_prompts_migrate_but_custom_stays() {
        use sha2::{Digest, Sha256};

        assert_eq!(
            CODEX_PROMPTS_PREV.last(),
            Some(&(CODEX_PROMPT_RU, CODEX_PROMPT_EN))
        );
        assert_eq!(codex_prompt("ru"), CODEX_PROMPT_RU);
        assert_eq!(codex_prompt("en"), CODEX_PROMPT_EN);
        for (ru, en) in CODEX_PROMPTS_PREV {
            assert!(ru.chars().count() <= 2500 && en.chars().count() <= 2500);
        }
        assert_eq!(
            format!("{:x}", Sha256::digest(CODEX_PROMPT_RU_V1)),
            "e4aac86169d27ab1910b0a45a3305b650c4f813b9a07f4d155952c8d86c1c379"
        );
        assert_eq!(
            format!("{:x}", Sha256::digest(CODEX_PROMPT_EN_V1)),
            "803e1abedbc61fda5ce146aea61f6d31b19e823fbc53d7057b3ddc727bf72235"
        );

        for (old, current) in [
            (CODEX_PROMPT_RU_V1, CODEX_PROMPT_RU),
            (CODEX_PROMPT_EN_V1, CODEX_PROMPT_EN),
        ] {
            let old = format!(
                "# оставить\ncompact_prompt = {} # тоже оставить\nmodel = \"gpt\"\n",
                Value::from(old)
            );
            let new = codex_prompt_migrate(&old).unwrap().unwrap();
            let doc: toml::Table = toml::from_str(&new).unwrap();
            assert_eq!(doc[CODEX_PROMPT_KEY].as_str(), Some(current));
            assert_eq!(doc["model"].as_str(), Some("gpt"));
            assert!(new.starts_with("# оставить\n"), "{new:?}");
            assert!(new.contains("# тоже оставить\n"), "{new:?}");
            assert_eq!(codex_prompt_migrate(&new).unwrap(), None);
            assert!(!codex_prompt_custom(Some(&old)));
        }
        let custom = format!(
            "compact_prompt = \"{}\"\nmodel = \"gpt\"\n",
            CODEX_PROMPT_RU_V1.replace("Сводка короткая", "Сводка особая")
        );
        assert!(codex_prompt_custom(Some(&custom)));
        assert_eq!(codex_prompt_migrate(&custom).unwrap(), None);
        let merged = codex_merge(Some(&custom), 150_000, CODEX_PROMPT_RU).unwrap();
        let doc: toml::Table = toml::from_str(&merged).unwrap();
        assert_eq!(
            doc[CODEX_PROMPT_KEY].as_str().unwrap(),
            CODEX_PROMPT_RU_V1.replace("Сводка короткая", "Сводка особая")
        );
        assert_eq!(doc[CODEX_LIMIT_KEY].as_integer(), Some(150_000));
        assert_eq!(codex_prompt_migrate("model = \"gpt\"\n").unwrap(), None);
        assert!(!codex_prompt_custom(Some("model = \"gpt\"\n")));
    }

    /// Kimi: порог — в `overrides` модели `default_model` (таблица создаётся), прочее на месте;
    /// повтор — без изменений; нет `default_model` или модели — ошибка без записи.
    #[test]
    fn kimi_override_merged() {
        let old = "default_model = \"k3\"\n\n[models.\"k3\"]\nprovider = \"moonshot\"\nmodel = \"kimi-k3\"\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"my\"\n";
        let (new, alias) = kimi_merge(Some(old), 150_000).unwrap();
        assert_eq!(alias, "k3");
        let doc: toml::Table = toml::from_str(&new).unwrap();
        assert_eq!(
            doc["models"]["k3"]["overrides"][KIMI_KEY].as_integer(),
            Some(150_000),
            "{new}"
        );
        assert_eq!(doc["models"]["k3"]["provider"].as_str(), Some("moonshot"));
        assert_eq!(doc["hooks"].as_array().unwrap().len(), 1);
        assert!(new.starts_with("default_model = \"k3\"\n"), "{new}");
        assert_eq!(kimi_merge(Some(&new), 150_000).unwrap().0, new);
        // встроенная таблица модели и прежние overrides
        let inline = "default_model = \"m\"\nmodels = { m = { provider = \"p\", overrides = { temperature = 0.2 } } }\n";
        let (t, _) = kimi_merge(Some(inline), 120_000).unwrap();
        let doc: toml::Table = toml::from_str(&t).unwrap();
        assert_eq!(
            doc["models"]["m"]["overrides"][KIMI_KEY].as_integer(),
            Some(120_000)
        );
        assert_eq!(
            doc["models"]["m"]["overrides"]["temperature"].as_float(),
            Some(0.2)
        );
        assert!(
            kimi_merge(Some("x = 1\n"), 150_000)
                .unwrap_err()
                .contains("default_model")
        );
        assert!(
            kimi_merge(Some("default_model = \"z\"\n"), 150_000)
                .unwrap_err()
                .contains("models.\"z\"")
        );
        assert!(kimi_merge(Some("x = ["), 150_000).is_err());
    }
}
