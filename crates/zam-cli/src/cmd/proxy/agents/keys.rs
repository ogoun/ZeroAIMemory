//! Ключи файлов настроек агентов (M9.1 §4.1, §4.2): прежние значения и возврат по ключам.
//!
//! - [`Keys`] — текущее значение ключа и возврат прежнего; [`revert_keys`] — возврат наших ключей
//!   `ours` (текущее = наше — прежнее из `saved`, иначе «изменён после включения — не трогаю»).
//! - [`TomlKeys`] — ключи документа TOML (Codex, Kimi Code) по пути ключа в синтаксисе TOML;
//!   JSON Claude Code — `super::claude::JsonKeys`.
//! - Таблица — не значение, а отпечаток [`table_sha`] канонического JSON: в `agents.json` не
//!   попадает содержимое таблиц, а правка пользователя видна.
//!
//! Отдельный модуль — рецензия задачи 9, M9 **[решение контроллера M9.1]**.
use std::collections::BTreeMap;
use std::path::Path;

use sha2::{Digest, Sha256};
use toml_edit::{DocumentMut, Item, TableLike, Value};

use super::{WARN, title};
use crate::client::CliError;
use crate::cmd::hook::Agent;

/// Ключи файла настроек для возврата прежних значений.
pub trait Keys {
    /// Текущее значение ключа `key`: строка или отпечаток таблицы ([`table_sha`]); нет — `None`.
    fn get(&self, key: &str) -> Option<String>;
    /// Вернуть ключу прежнее значение `saved` (`None` — убрать ключ); `false` — вернуть нельзя
    /// (таблица была в файле до включения, её содержимое не хранится).
    fn restore(&mut self, key: &str, saved: Option<&str>) -> bool;
}

/// Вернуть ключи `ours` агента `agent`: текущее = наше — прежнее из `saved`; иначе строка в
/// `notes` «ключ … изменён после включения — не трогаю». `true` — что-то изменено.
pub fn revert_keys(
    agent: Agent,
    k: &mut dyn Keys,
    ours: &BTreeMap<String, String>,
    saved: &BTreeMap<String, Option<String>>,
    notes: &mut Vec<String>,
) -> bool {
    let mut changed = false;
    for (key, our) in ours {
        let was = saved.get(key).cloned().flatten();
        match k.get(key) {
            Some(cur) if cur == *our => {
                if k.restore(key, was.as_deref()) {
                    changed = true;
                } else {
                    notes.push(format!(
                        "{WARN}{}: ключ {key} был в файле до включения, его прежнее значение не \
                         сохранялось — не трогаю",
                        title(agent)
                    ));
                }
            }
            None if was.is_none() => {}
            _ => notes.push(format!(
                "{WARN}{}: ключ {key} изменён после включения — не трогаю",
                title(agent)
            )),
        }
    }
    changed
}

/// Ключи документа TOML (Codex, Kimi Code): путь ключа в синтаксисе TOML (`openai_base_url`,
/// `providers."zam-kimi"`); строка — значение, таблица — отпечаток [`table_sha`].
pub struct TomlKeys<'a>(pub &'a mut DocumentMut);

/// Части пути ключа TOML `key`.
fn key_path(key: &str) -> Option<Vec<String>> {
    let parts = toml_edit::Key::parse(key).ok()?;
    Some(parts.iter().map(|k| k.get().to_string()).collect())
}

/// Путь ключа TOML из частей: каждая — строкой в кавычках, кроме простых имён.
pub fn toml_key(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| {
            let bare = !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if bare {
                (*p).to_string()
            } else {
                format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Текущее значение ключа TOML без изменения документа.
pub fn toml_get(doc: &DocumentMut, key: &str) -> Option<String> {
    let path = key_path(key)?;
    let (last, parents) = path.split_last()?;
    let mut t: &dyn TableLike = doc.as_table();
    for p in parents {
        t = t.get(p)?.as_table_like()?;
    }
    let item = t.get(last)?;
    match item.as_str() {
        Some(s) => Some(s.to_string()),
        None => Some(table_sha(item)),
    }
}

impl Keys for TomlKeys<'_> {
    fn get(&self, key: &str) -> Option<String> {
        toml_get(self.0, key)
    }

    fn restore(&mut self, key: &str, saved: Option<&str>) -> bool {
        let Some(path) = key_path(key) else {
            return false;
        };
        let Some((last, parents)) = path.split_last() else {
            return false;
        };
        let mut t: &mut dyn TableLike = self.0.as_table_mut();
        for p in parents {
            t = match t.get_mut(p).and_then(Item::as_table_like_mut) {
                Some(n) => n,
                None => return false,
            };
        }
        match (saved, t.get_mut(last)) {
            (None, _) => {
                t.remove(last);
                true
            }
            (Some(v), Some(item)) if item.is_str() => {
                set_str(item, v);
                true
            }
            (Some(_), Some(_)) => false,
            (Some(v), None) => {
                t.insert(last, toml_edit::value(v));
                true
            }
        }
    }
}

/// Строковое значение `item` = `v`; оформление прежнего значения (пробелы, комментарий в конце
/// строки) сохраняется.
pub fn set_str(item: &mut Item, v: &str) {
    match item.as_value_mut() {
        Some(old) => {
            let decor = old.decor().clone();
            *old = Value::from(v);
            *old.decor_mut() = decor;
        }
        None => *item = toml_edit::value(v),
    }
}

/// Отпечаток значения TOML: `sha256:<hex>` канонического JSON (ключи таблиц по порядку, без
/// оформления) — в `agents.json` не попадает содержимое таблиц (в копии провайдера Kimi бывает
/// `api_key`), а правка пользователя видна.
pub fn table_sha(item: &Item) -> String {
    let mut s = String::new();
    canon_item(item, &mut s);
    format!("sha256:{}", sha256_hex(s.as_bytes()))
}

/// Канонический JSON элемента TOML в `out`.
fn canon_item(item: &Item, out: &mut String) {
    match item {
        Item::None => out.push_str("null"),
        Item::Value(v) => canon_value(v, out),
        Item::Table(t) => canon_table(t, out),
        Item::ArrayOfTables(a) => {
            out.push('[');
            for (i, t) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canon_table(t, out);
            }
            out.push(']');
        }
    }
}

/// Канонический JSON значения TOML в `out`.
fn canon_value(v: &Value, out: &mut String) {
    let json = |s: &str| serde_json::to_string(s).unwrap_or_default();
    match v {
        Value::String(s) => out.push_str(&json(s.value())),
        Value::Integer(i) => out.push_str(&i.value().to_string()),
        Value::Float(f) => out.push_str(&format!("{:?}", f.value())),
        Value::Boolean(b) => out.push_str(if *b.value() { "true" } else { "false" }),
        Value::Datetime(d) => out.push_str(&json(&d.value().to_string())),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canon_value(x, out);
            }
            out.push(']');
        }
        Value::InlineTable(t) => canon_table(t, out),
    }
}

/// Канонический JSON таблицы TOML в `out`: ключи по порядку.
fn canon_table(t: &dyn TableLike, out: &mut String) {
    let sorted: BTreeMap<&str, &Item> = t.iter().collect();
    out.push('{');
    for (i, (k, v)) in sorted.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(k).unwrap_or_default());
        out.push(':');
        canon_item(v, out);
    }
    out.push('}');
}

/// sha256 байтов `b`, hex.
pub fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Разбор TOML файла настроек `path` (тело без BOM): ошибка — с путём, без записи.
pub fn toml_doc(path: &Path, body: &str) -> Result<DocumentMut, CliError> {
    body.parse().map_err(|e| {
        CliError::config(format!(
            "{}: некорректный TOML ({e}) — исправьте файл, zam его не перезаписывает",
            path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Отпечаток таблицы не зависит от порядка ключей и оформления, а от значений — зависит.
    #[test]
    fn table_sha_canonical() {
        let a: DocumentMut = "[t]\nb = 1\na = \"x\" # c\n[t.o]\nk = [1, 2]\n"
            .parse()
            .unwrap();
        let b: DocumentMut = "[t]\na   = \"x\"\nb = 1\no = { k = [1,2] }\n"
            .parse()
            .unwrap();
        let c: DocumentMut = "[t]\na = \"y\"\nb = 1\no = { k = [1,2] }\n"
            .parse()
            .unwrap();
        assert_eq!(table_sha(&a["t"]), table_sha(&b["t"]));
        assert_ne!(table_sha(&b["t"]), table_sha(&c["t"]));
        assert!(table_sha(&a["t"]).starts_with("sha256:"));
    }

    /// Ключи TOML: строка — значение, таблица — отпечаток; возврат строки сохраняет комментарий,
    /// `None` убирает ключ, прежнюю таблицу вернуть нельзя.
    #[test]
    fn toml_keys_get_restore() {
        let mut doc: DocumentMut = "a = \"1\" # мой\n[p.\"z-k\"]\nx = 1\n".parse().unwrap();
        let mut k = TomlKeys(&mut doc);
        let tk = toml_key(&["p", "z-k"]);
        assert_eq!(tk, "p.z-k");
        assert_eq!(toml_key(&["models", "zam/x"]), "models.\"zam/x\"");
        assert_eq!(k.get("a").as_deref(), Some("1"));
        assert!(k.get(&tk).unwrap().starts_with("sha256:"));
        assert!(k.restore("a", Some("2")));
        assert!(!k.restore(&tk, Some("sha256:00")));
        assert!(k.restore(&tk, None));
        assert!(k.restore("b", Some("3")));
        assert_eq!(k.get(&tk), None);
        let text = doc.to_string();
        assert!(text.starts_with("a = \"2\" # мой\nb = \"3\"\n"), "{text}");
        assert!(!text.contains("z-k") && !text.contains("x = 1"), "{text}");
    }
}
