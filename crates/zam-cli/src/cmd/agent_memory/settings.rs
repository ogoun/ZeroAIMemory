//! Выключение встроенной памяти агента по проекту и его состояние (M8.7 §7.1): ключи `false` в
//! файле настроек проекта ([`super::Setting`]) — слиянием с сохранением прочего содержимого:
//! JSON — порядок ключей, BOM и CRLF (общее с хуками `zam init`, [`merge::json_text`]); TOML —
//! `toml_edit`, комментарии и оформление на месте ([`merge::toml_parse`]). Файл не разбирается
//! (JSONC с комментариями, битый TOML) — не трогается: ошибка с ключом, который человек впишет
//! сам. Пишется только файл в корне проекта (символическая ссылка за его пределы — отказ, как у
//! прочих файлов `zam init`); глобальные файлы пользователя — никогда.
use toml_edit::{DocumentMut, Item, Table};

use super::super::init::{merge, ojson::J, read_opt, resolve_in_root, write_project_file};
use super::{Disable, Env, Format, Setting, State};

/// Выключены ли ключи в тексте файла: `Some(true)` — все `false`; `Some(false)` — хоть один не
/// `false` (или задан не у всех); `None` — ни одного нет.
pub fn is_off(s: &Setting, text: &str) -> Result<Option<bool>, String> {
    let vals: Vec<Option<bool>> = match s.format {
        Format::Json => {
            let body = text.strip_prefix(merge::BOM).unwrap_or(text);
            if body.trim().is_empty() {
                return Ok(None);
            }
            let j = J::parse(body).map_err(|e| format!("некорректный JSON ({e})"))?;
            s.keys
                .iter()
                .map(|k| match k.iter().try_fold(&j, |v, part| v.get(part)) {
                    Some(J::Bool(b)) => Some(*b),
                    Some(_) => Some(true),
                    None => None,
                })
                .collect()
        }
        Format::Toml => {
            let doc = merge::toml_parse(merge::toml_split(text).1)?;
            s.keys
                .iter()
                .map(|k| {
                    let (last, parents) = k.split_last()?;
                    let mut t: &dyn toml_edit::TableLike = doc.as_table();
                    for p in parents {
                        t = t.get(p)?.as_table_like()?;
                    }
                    Some(t.get(last)?.as_bool().unwrap_or(true))
                })
                .collect()
        }
    };
    if vals.iter().all(Option::is_none) {
        return Ok(None);
    }
    Ok(Some(vals.iter().all(|v| *v == Some(false))))
}

/// Ключи пути `k` — `false` в объекте JSON (промежуточные объекты создаются).
fn json_set(j: &mut J, k: &[&str]) -> Result<(), String> {
    let (last, parents) = k.split_last().ok_or("пустой ключ")?;
    let mut cur = j;
    for (n, p) in parents.iter().enumerate() {
        if !matches!(cur, J::Obj(_)) {
            return Err(format!("{} — не объект JSON", path_text(&k[..n])));
        }
        cur = cur.entry_obj(p).ok_or("не объект JSON")?;
    }
    if !matches!(cur, J::Obj(_)) {
        return Err(format!("{} — не объект JSON", path_text(parents)));
    }
    cur.set(last, J::Bool(false));
    Ok(())
}

/// Ключ пути `k` — `false` в документе TOML (таблицы создаются).
fn toml_set(doc: &mut DocumentMut, k: &[&str]) -> Result<(), String> {
    let (last, parents) = k.split_last().ok_or("пустой ключ")?;
    let mut t: &mut dyn toml_edit::TableLike = doc.as_table_mut();
    for (n, p) in parents.iter().enumerate() {
        if t.get(p).is_none() {
            t.insert(p, Item::Table(Table::new()));
        }
        t = t
            .get_mut(p)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| format!("{} — не таблица TOML", k[..=n].join(".")))?;
    }
    if t.get(last).is_some_and(|i| !i.is_value()) {
        return Err(format!("{} — таблица, а не значение", k.join(".")));
    }
    t.insert(last, toml_edit::value(false));
    Ok(())
}

fn path_text(k: &[&str]) -> String {
    if k.is_empty() {
        "верхний уровень".into()
    } else {
        k.join(".")
    }
}

/// Текст файла с ключами выключения; уже выключено — `None`.
pub fn merged(s: &Setting, old: Option<&str>) -> Result<Option<String>, String> {
    if let Some(t) = old
        && is_off(s, t)? == Some(true)
    {
        return Ok(None);
    }
    let text = match s.format {
        Format::Json => merge::json_text(old, true, |j| {
            if !matches!(j, J::Obj(_)) {
                return Err("верхний уровень — не объект JSON".into());
            }
            s.keys.iter().try_for_each(|k| json_set(j, k))
        })
        .map_err(|e| match e {
            merge::MergeError::Parse(e) => format!("некорректный JSON ({e})"),
            merge::MergeError::Apply(e) => e,
        })?,
        Format::Toml => {
            let (bom, body, crlf) = merge::toml_split(old.unwrap_or(""));
            let mut doc = merge::toml_parse(body)?;
            s.keys.iter().try_for_each(|k| toml_set(&mut doc, k))?;
            merge::toml_join(bom, &doc, crlf)
        }
    };
    Ok(Some(text))
}

/// Состояние по настройке `d`: файлы `file` и `also` по приоритету — первый, где ключи заданы,
/// решает; нигде — включена.
pub fn state(env: &Env, d: &Disable) -> State {
    let s = match d {
        Disable::Nothing(why) => return State::Absent(why),
        Disable::Advice(a) => return State::Advice(a),
        Disable::Set(s) => s,
    };
    for f in std::iter::once(s.file).chain(s.also.iter().copied()) {
        let text = match read_opt(&env.root.join(f)) {
            Ok(Some(t)) => t,
            Ok(None) => continue,
            Err(e) if f == s.file => return State::Broken(s.clone(), e.msg),
            Err(_) => continue,
        };
        match is_off(s, &text) {
            Ok(Some(true)) => return State::Off(s.clone(), f.to_string()),
            Ok(Some(false)) => return State::On(s.clone()),
            Ok(None) => {}
            Err(e) if f == s.file => return State::Broken(s.clone(), e),
            Err(_) => {}
        }
    }
    State::On(s.clone())
}

/// Итог выключения.
#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    /// Уже выключено (в файле `file` или ниже по приоритету).
    Already(String),
    /// Записан файл (`created` — новый).
    Written { created: bool },
}

/// План выключения без записи: что изменится (`Ok(Some(создан ли файл))`), уже выключено
/// (`Ok(None)`) или почему нельзя.
pub fn plan(env: &Env, s: &Setting) -> Result<Option<bool>, String> {
    if let State::Off(..) = state(env, &Disable::Set(s.clone())) {
        return Ok(None);
    }
    let path = env.root.join(s.file);
    resolve_in_root(&env.root, &path).map_err(|e| e.msg)?;
    let old = read_opt(&path).map_err(|e| e.msg)?;
    Ok(merged(s, old.as_deref())
        .map_err(|e| format!("{}: {e}", s.file))?
        .map(|_| old.is_none()))
}

/// Выключение: запись файла настроек проекта (перечитывается — после записи хуков в тот же
/// файл ничего не теряется).
pub fn apply(env: &Env, s: &Setting) -> Result<Applied, String> {
    if let State::Off(_, f) = state(env, &Disable::Set(s.clone())) {
        return Ok(Applied::Already(f));
    }
    let path = env.root.join(s.file);
    let target = resolve_in_root(&env.root, &path).map_err(|e| e.msg)?;
    let old = read_opt(&path).map_err(|e| e.msg)?;
    match merged(s, old.as_deref()).map_err(|e| format!("{}: {e}", s.file))? {
        None => Ok(Applied::Already(s.file.to_string())),
        Some(text) => {
            write_project_file(&target, text.as_bytes()).map_err(|e| e.msg)?;
            Ok(Applied::Written {
                created: old.is_none(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{env, tmp};
    use super::*;

    const JSON: Setting = Setting {
        file: ".qwen/settings.json",
        format: Format::Json,
        keys: &[
            &["memory", "enableManagedAutoMemory"],
            &["memory", "enableManagedAutoDream"],
        ],
        personal: false,
        also: &[],
        note: None,
    };
    const TOML: Setting = Setting {
        file: ".codex/config.toml",
        format: Format::Toml,
        keys: &[
            &["features", "memories"],
            &["memories", "generate_memories"],
            &["memories", "use_memories"],
        ],
        personal: false,
        also: &[],
        note: None,
    };

    /// JSON: прочие ключи и порядок на месте, BOM и CRLF сохраняются; повтор — без изменений.
    #[test]
    fn json_merge_keeps_keys() {
        let old = "\u{feff}{\r\n  \"theme\": \"dark\",\r\n  \"memory\": {\r\n    \"x\": 1,\r\n    \"enableManagedAutoMemory\": true\r\n  },\r\n  \"z\": [1]\r\n}\r\n";
        let new = merged(&JSON, Some(old)).unwrap().unwrap();
        assert_eq!(
            new,
            "\u{feff}{\r\n  \"theme\": \"dark\",\r\n  \"memory\": {\r\n    \"x\": 1,\r\n    \"enableManagedAutoMemory\": false,\r\n    \"enableManagedAutoDream\": false\r\n  },\r\n  \"z\": [\r\n    1\r\n  ]\r\n}\r\n"
        );
        assert_eq!(merged(&JSON, Some(&new)).unwrap(), None);
        assert_eq!(is_off(&JSON, &new).unwrap(), Some(true));
        assert_eq!(is_off(&JSON, old).unwrap(), Some(false));
        assert_eq!(is_off(&JSON, "{}").unwrap(), None);
        // нет файла — новый с ключами
        assert_eq!(
            merged(&JSON, None).unwrap().unwrap(),
            "{\n  \"memory\": {\n    \"enableManagedAutoMemory\": false,\n    \"enableManagedAutoDream\": false\n  }\n}\n"
        );
        // JSONC с комментарием и не-объект — отказ
        assert!(
            merged(&JSON, Some("{ // c\n}"))
                .unwrap_err()
                .contains("некорректный JSON")
        );
        assert!(
            merged(&JSON, Some("{\"memory\": 1}"))
                .unwrap_err()
                .contains("не объект")
        );
    }

    /// TOML: комментарии, чужие ключи и таблицы на месте; таблицы создаются; повтор — без
    /// изменений; битый файл — отказ.
    #[test]
    fn toml_merge_keeps_comments() {
        let old = "# мой конфиг\nmodel = \"gpt\" # модель\n\n[features]\n# флаги\nother = true\nmemories = true\n";
        let new = merged(&TOML, Some(old)).unwrap().unwrap();
        assert!(
            new.starts_with("# мой конфиг\nmodel = \"gpt\" # модель\n"),
            "{new}"
        );
        assert!(
            new.contains("# флаги\nother = true\nmemories = false\n"),
            "{new}"
        );
        assert!(
            new.contains("[memories]\ngenerate_memories = false\nuse_memories = false\n"),
            "{new}"
        );
        assert_eq!(merged(&TOML, Some(&new)).unwrap(), None);
        assert_eq!(is_off(&TOML, &new).unwrap(), Some(true));
        assert!(merged(&TOML, Some("[features\n")).is_err());
        assert!(
            merged(&TOML, Some("features = 1\n"))
                .unwrap_err()
                .contains("не таблица")
        );
        let crlf = merged(&TOML, Some("a = 1\r\n")).unwrap().unwrap();
        assert!(
            crlf.contains("\r\n[features]\r\n") && !crlf.contains("\n\n["),
            "{crlf:?}"
        );
    }

    /// Запись в проект: создаётся файл, повтор — «уже выключено»; состояние — `Off`; битый файл
    /// — `Broken` и отказ без записи.
    #[test]
    fn apply_and_state() {
        let d = tmp("settings-apply");
        let e = env(&d, &[]);
        let s = Disable::Set(JSON);
        assert!(matches!(state(&e, &s), State::On(_)));
        assert_eq!(plan(&e, &JSON).unwrap(), Some(true));
        assert_eq!(
            apply(&e, &JSON).unwrap(),
            Applied::Written { created: true }
        );
        assert!(matches!(state(&e, &s), State::Off(_, ref f) if f == ".qwen/settings.json"));
        assert_eq!(plan(&e, &JSON).unwrap(), None);
        assert_eq!(
            apply(&e, &JSON).unwrap(),
            Applied::Already(".qwen/settings.json".into())
        );
        std::fs::write(e.root.join(".qwen/settings.json"), "{ /* c */ }").unwrap();
        assert!(matches!(state(&e, &s), State::Broken(..)));
        assert!(apply(&e, &JSON).is_err());
        assert_eq!(
            std::fs::read_to_string(e.root.join(".qwen/settings.json")).unwrap(),
            "{ /* c */ }"
        );
    }
}
