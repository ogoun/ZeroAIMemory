//! Ответ модели препроцессинга (M8.4 §4 пп. 2, 4): схема JSON для `response_format` и разбор.
//!
//! Один формат на все вызовы (последний шаг совмещён с выбором, модуль [`super`]):
//! `{hypothesis, actions: [{search: {query, kinds?, insight_kinds?}} | {read: {id, focus?,
//! section?}} | {symbol: {name}} | {links: {id}}], keep: ["E3"], drop: ["E7"], done, facts:
//! [{src: "E3", units: [2, 3]}], note}`. Разбор терпим к малым моделям: метка — `"E3"`, `"e3"`,
//! `"3"` или `3`; действие — и `{type: "search", query}`, и `{search: "запрос"}`; единицы — числа,
//! строки цифр и диапазоны `"2-4"`; неизвестное — мимо. Не объект — ошибка (повтор с текстом
//! ошибки делает цикл).

use serde_json::{Value, json};

use super::ACTIONS_MAX;

/// Единиц одной улики в выборе — не больше (страховка от «все единицы»).
pub const FACT_UNITS_MAX: usize = 40;
/// Улик в выборе — не больше.
pub const FACTS_MAX: usize = 12;
/// Символов запроса поиска модели — не больше.
pub const QUERY_MAX_CHARS: usize = 300;

/// Действие шага модели.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Search {
        query: String,
        kinds: Vec<String>,
        insight_kinds: Vec<String>,
    },
    /// `id` — метка `E<n>` или ссылка `n:|i:|…:<id>`.
    Read {
        id: String,
        focus: Option<String>,
        section: Option<String>,
    },
    Symbol {
        name: String,
    },
    Links {
        id: String,
    },
}

/// Выбор модели: улика `src` (метка) и номера её единиц по приоритету.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub src: usize,
    pub units: Vec<usize>,
}

/// Разобранный ответ шага.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub hypothesis: String,
    pub actions: Vec<Action>,
    pub keep: Vec<usize>,
    pub drop: Vec<usize>,
    pub done: bool,
    pub facts: Vec<Fact>,
    pub note: Option<String>,
}

/// Метка улики: `E3`, `e3`, `3`, число.
pub fn label(v: &Value) -> Option<usize> {
    match v {
        Value::Number(n) => n.as_u64().and_then(|n| usize::try_from(n).ok()),
        Value::String(s) => {
            let t = s.trim();
            let t = t
                .strip_prefix('E')
                .or_else(|| t.strip_prefix('e'))
                .unwrap_or(t);
            t.parse().ok()
        }
        _ => None,
    }
    .filter(|n| *n > 0)
}

fn labels(v: &Value) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for l in v.as_array().into_iter().flatten().filter_map(label) {
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

fn str_of(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(str_of)
        .collect()
}

/// Номера единиц: числа, строки цифр, диапазоны `"2-4"`; без повторов, до [`FACT_UNITS_MAX`].
fn unit_numbers(v: &Value) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let mut add = |n: usize| {
        if n > 0 && !out.contains(&n) && out.len() < FACT_UNITS_MAX {
            out.push(n);
        }
    };
    for x in v.as_array().into_iter().flatten() {
        match x {
            Value::Number(n) => {
                if let Some(n) = n.as_u64().and_then(|n| usize::try_from(n).ok()) {
                    add(n);
                }
            }
            Value::String(s) => {
                let s = s.trim().trim_start_matches('[').trim_end_matches(']');
                if let Some((a, b)) = s.split_once('-')
                    && let (Ok(a), Ok(b)) = (a.trim().parse::<usize>(), b.trim().parse::<usize>())
                    && a <= b
                {
                    for n in a..=b.min(a + FACT_UNITS_MAX) {
                        add(n);
                    }
                } else if let Ok(n) = s.parse::<usize>() {
                    add(n);
                }
            }
            _ => {}
        }
    }
    out
}

/// Цель действия `read`/`links`: `{id}` (строка или число-метка), число-метка или строка.
fn id_of(b: &Value) -> Option<String> {
    let as_label = |v: &Value| label(v).map(|n| format!("E{n}"));
    match b {
        Value::Object(m) => m.get("id").and_then(|v| match v {
            Value::Number(_) => as_label(v),
            _ => str_of(v),
        }),
        Value::Number(_) => as_label(b),
        _ => str_of(b),
    }
}

/// Тело действия `name` объекта `o`: `{name: {...}}`, `{name: "…"}` или `{type: name, ...}`.
fn action(o: &serde_json::Map<String, Value>) -> Option<Action> {
    let (name, body) = if let Some(t) = o.get("type").and_then(Value::as_str) {
        (t.to_string(), Value::Object(o.clone()))
    } else {
        let (k, v) = o.iter().next()?;
        (k.clone(), v.clone())
    };
    let field = |b: &Value, k: &str| match b {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Object(m) => m.get(k).and_then(str_of),
        _ => None,
    };
    match name.as_str() {
        "search" => {
            let query: String = field(&body, "query")?
                .chars()
                .take(QUERY_MAX_CHARS)
                .collect();
            Some(Action::Search {
                query,
                kinds: strings(&body["kinds"]),
                insight_kinds: strings(&body["insight_kinds"]),
            })
        }
        "read" => {
            let id = id_of(&body)?;
            Some(Action::Read {
                id,
                focus: body.get("focus").and_then(str_of),
                section: body.get("section").and_then(str_of),
            })
        }
        "symbol" => Some(Action::Symbol {
            name: field(&body, "name")?,
        }),
        "links" => Some(Action::Links { id: id_of(&body)? }),
        _ => None,
    }
}

/// Разбор JSON-объекта ответа (см. модуль); не объект — ошибка.
pub fn parse(v: &Value) -> Result<Reply, String> {
    let Some(o) = v.as_object() else {
        return Err("the reply must be one JSON object".into());
    };
    let mut actions = Vec::new();
    for a in o
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(x) = a.as_object().and_then(action)
            && !actions.contains(&x)
        {
            actions.push(x);
        }
        if actions.len() >= ACTIONS_MAX {
            break;
        }
    }
    let mut facts: Vec<Fact> = Vec::new();
    for f in o
        .get("facts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(src) = label(&f["src"]) else {
            continue;
        };
        let units = unit_numbers(&f["units"]);
        if units.is_empty() || facts.iter().any(|x| x.src == src) {
            continue;
        }
        facts.push(Fact { src, units });
        if facts.len() >= FACTS_MAX {
            break;
        }
    }
    Ok(Reply {
        hypothesis: o.get("hypothesis").and_then(str_of).unwrap_or_default(),
        actions,
        keep: o.get("keep").map(labels).unwrap_or_default(),
        drop: o.get("drop").map(labels).unwrap_or_default(),
        done: o.get("done").and_then(Value::as_bool).unwrap_or(false),
        facts,
        note: o.get("note").and_then(str_of),
    })
}

/// JSON-схема ответа (для `response_format: {type: "json_schema", …}`): простая, без `oneOf` —
/// её понимают грамматики llama.cpp, LM Studio, Ollama и vLLM.
pub fn schema() -> Value {
    let obj = |props: Value, required: &[&str]| json!({"type": "object", "properties": props, "required": required});
    let strs = json!({"type": "array", "items": {"type": "string"}});
    json!({
        "type": "object",
        "properties": {
            "hypothesis": {"type": "string"},
            "actions": {
                "type": "array",
                "maxItems": ACTIONS_MAX,
                "items": {
                    "type": "object",
                    "properties": {
                        "search": obj(json!({
                            "query": {"type": "string"},
                            "kinds": strs,
                            "insight_kinds": strs,
                        }), &["query"]),
                        "read": obj(json!({
                            "id": {"type": "string"},
                            "focus": {"type": "string"},
                            "section": {"type": "string"},
                        }), &["id"]),
                        "symbol": obj(json!({"name": {"type": "string"}}), &["name"]),
                        "links": obj(json!({"id": {"type": "string"}}), &["id"]),
                    },
                },
            },
            "keep": strs,
            "drop": strs,
            "done": {"type": "boolean"},
            "facts": {
                "type": "array",
                "items": obj(json!({
                    "src": {"type": "string"},
                    "units": {"type": "array", "items": {"type": "integer"}},
                }), &["src", "units"]),
            },
            "note": {"type": "string"},
        },
        "required": ["hypothesis", "actions", "keep", "drop", "done", "facts", "note"],
    })
}

/// `response_format` OpenAI-совместимого вызова.
pub fn response_format() -> Value {
    json!({
        "type": "json_schema",
        "json_schema": {"name": "zam_preprocess", "strict": false, "schema": schema()},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Разбор терпим к формам малых моделей; лишние действия — до 4; повторы — мимо.
    #[test]
    fn parse_forms() {
        let v = json!({
            "hypothesis": " в ловушках сборки ",
            "actions": [
                {"search": {"query": "cargo target", "kinds": ["insight"]}},
                {"type": "read", "id": "E3", "focus": "диск"},
                {"read": 5},
                {"symbol": "Foo::bar"},
                {"links": {"id": "n:01ABC"}},
                {"search": {"query": "cargo target", "kinds": ["insight"]}},
                {"bogus": {}}
            ],
            "keep": ["E3", "e4", 4, "x"],
            "drop": ["E7"],
            "done": true,
            "facts": [{"src": "E3", "units": [2, "3", "5-7", 2]}, {"src": "E3", "units": [1]},
                      {"src": "E9", "units": []}],
            "note": "Найдено в правилах."
        });
        let r = parse(&v).unwrap();
        assert_eq!(r.hypothesis, "в ловушках сборки");
        assert_eq!(r.actions.len(), 4);
        assert_eq!(
            r.actions[1],
            Action::Read {
                id: "E3".into(),
                focus: Some("диск".into()),
                section: None
            }
        );
        assert_eq!(
            r.actions[2],
            Action::Read {
                id: "E5".into(),
                focus: None,
                section: None
            }
        );
        assert_eq!(
            r.actions[3],
            Action::Symbol {
                name: "Foo::bar".into()
            }
        );
        assert_eq!(r.keep, vec![3, 4]);
        assert_eq!(r.drop, vec![7]);
        assert!(r.done);
        assert_eq!(
            r.facts,
            vec![Fact {
                src: 3,
                units: vec![2, 3, 5, 6, 7]
            }]
        );
        assert_eq!(r.note.as_deref(), Some("Найдено в правилах."));
        assert!(parse(&json!([1])).is_err());
        let empty = parse(&json!({})).unwrap();
        assert!(!empty.done && empty.actions.is_empty() && empty.facts.is_empty());
    }

    #[test]
    fn schema_shape() {
        let rf = response_format();
        assert_eq!(rf["type"], "json_schema");
        assert_eq!(
            rf["json_schema"]["schema"]["properties"]["actions"]["maxItems"],
            4
        );
    }
}
