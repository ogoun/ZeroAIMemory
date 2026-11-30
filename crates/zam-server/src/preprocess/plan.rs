//! Ответ модели препроцессинга — вердикт: схема JSON для `response_format` и разбор.
//!
//! `{relevant: [номера выдержек, важнейшие первыми]}` (≈10 токенов ответа). Разбор терпим к малым
//! моделям: номер — `3`, `"3"`, `"[3]"`, `"#3"`; вместо `relevant` — `selected`; неизвестное —
//! мимо. Не объект — ошибка (повтор с текстом ошибки делает [`super::engine`]).

use serde_json::{Value, json};

/// Номеров в ответе — не больше.
pub const RELEVANT_MAX: usize = 10;

/// Разобранный ответ: номера выбранных выдержек по важности (без повторов).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub relevant: Vec<usize>,
}

/// Номер выдержки: число, `"3"`, `"[3]"`, `"#3"`.
pub fn number(v: &Value) -> Option<usize> {
    match v {
        Value::Number(n) => n.as_u64().and_then(|n| usize::try_from(n).ok()),
        Value::String(s) => s
            .trim()
            .trim_start_matches(['[', '#'])
            .trim_end_matches(']')
            .trim()
            .parse()
            .ok(),
        _ => None,
    }
    .filter(|n| *n > 0)
}

/// Разбор JSON-объекта ответа (см. модуль); не объект — ошибка.
pub fn parse(v: &Value) -> Result<Reply, String> {
    let Some(o) = v.as_object() else {
        return Err("the reply must be one JSON object".into());
    };
    let list = o
        .get("relevant")
        .or_else(|| o.get("selected"))
        .and_then(Value::as_array);
    let mut relevant: Vec<usize> = Vec::new();
    for n in list.into_iter().flatten().filter_map(number) {
        if !relevant.contains(&n) && relevant.len() < RELEVANT_MAX {
            relevant.push(n);
        }
    }
    Ok(Reply { relevant })
}

/// JSON-схема ответа (для `response_format: {type: "json_schema", …}`): простая — её понимают
/// грамматики llama.cpp, LM Studio, Ollama и vLLM.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "relevant": {"type": "array", "items": {"type": "integer"}, "maxItems": RELEVANT_MAX},
        },
        "required": ["relevant"],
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

    /// Разбор терпим к формам малых моделей; повторы и лишнее — мимо.
    #[test]
    fn parse_forms() {
        let r = parse(&json!({"relevant": [3, "1", "[4]", "#2", 3, 0, "x"]})).unwrap();
        assert_eq!(r.relevant, vec![3, 1, 4, 2]);
        assert_eq!(parse(&json!({"selected": [2]})).unwrap().relevant, vec![2]);
        assert!(parse(&json!([1])).is_err());
        assert_eq!(parse(&json!({})).unwrap(), Reply::default());
    }

    #[test]
    fn schema_shape() {
        let rf = response_format();
        assert_eq!(rf["type"], "json_schema");
        assert_eq!(rf["json_schema"]["schema"]["required"], json!(["relevant"]));
    }
}
