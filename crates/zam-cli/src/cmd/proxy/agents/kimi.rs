//! Kimi Code (M9.1 §4.1): провайдер `zam-kimi` и алиасы `zam/<модель>` в
//! `<KIMI_CODE_HOME | ~/.kimi-code>/config.toml` (`toml_edit`: оформление, BOM, CRLF и таблицы
//! `[[hooks]]` файла остаются на месте).
//!
//! - `[providers."zam-kimi"]` — копия управляемого провайдера подписки
//!   `[providers."managed:kimi-code"]` со всеми ключами и подтаблицами (`oauth` — ссылка на
//!   хранилище входа, не секрет) и `base_url` посредника:
//!   `http://127.0.0.1:<порт>/k/<ключ>/kimi/<хост><путь прежнего base_url>`. Хост и схема прежнего
//!   адреса — в `kimi_hosts` `agents.json` (посредник шлёт только на эти хосты).
//! - `[models."zam/<имя>"]` — копии алиасов этого провайдера (`kimi-code/<имя>` → `zam/<имя>`) с
//!   `provider = "zam-kimi"` и « (zam)» в `display_name` (нет — имя алиаса).
//! - `default_model` — алиас подписки → его копия `zam/…`; иная модель не переключается
//!   (предупреждение) **[решение исполнителя M9.1]**.
//! - Новые таблицы — свежие (без позиций файла: встают за исходными) с пустой строкой перед
//!   заголовком. В `ours` у таблиц — отпечаток (`super::table_sha`), не содержимое; в `saved` —
//!   `None` (таблицы не было) или её отпечаток (была — вернуть нельзя, `disable` её не трогает).
//! - Повтор строит таблицы заново (смена порта или ключа); алиасы, которых больше нет у
//!   провайдера подписки, убираются, если их не меняли.
use std::collections::BTreeMap;
use std::path::Path;

use toml_edit::{Item, Table};

use super::super::agents_file::AgentEntry;
use super::{
    Change, Ctx, Keys, TomlKeys, WARN, is_loop_url, prior, revert_keys, set_str, toml_doc, toml_key,
};
use crate::client::CliError;
use crate::cmd::hook::Agent;
use crate::cmd::init::merge::{toml_join, toml_split};

/// Управляемый провайдер подписки Kimi Code.
const MANAGED: &str = "managed:kimi-code";
/// Провайдер посредника.
const ZAM_PROVIDER: &str = "zam-kimi";
/// Префикс алиасов подписки.
const SOURCE_PREFIX: &str = "kimi-code/";
/// Префикс алиасов посредника.
const ZAM_PREFIX: &str = "zam/";
/// Ключ модели по умолчанию.
const DEFAULT_MODEL: &str = "default_model";

/// Схема, хост (с портом, без userinfo) и остаток адреса `u` (путь с `/` в начале или пусто);
/// не `http(s)://хост` — `None`.
fn split_url(u: &str) -> Option<(String, &str, &str)> {
    let (scheme, rest) = u.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (auth, tail) = rest.split_at(end);
    let host = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
    (!host.is_empty()).then_some((scheme, host, tail.trim_end_matches('/')))
}

/// Свежая копия таблицы `t` (без позиций файла и оформления: встаёт за исходной).
fn fresh_copy(t: &Table) -> Table {
    let mut n = Table::new();
    n.set_implicit(t.is_implicit());
    n.set_dotted(t.is_dotted());
    for (k, item) in t.iter() {
        let copy = match item {
            Item::Value(v) => {
                let mut v = v.clone();
                v.decor_mut().clear();
                Item::Value(v)
            }
            Item::Table(sub) => {
                let mut s = fresh_copy(sub);
                if !s.is_dotted() && !s.is_implicit() {
                    s.decor_mut().set_prefix("\n");
                }
                Item::Table(s)
            }
            other => other.clone(),
        };
        n.insert(k, copy);
    }
    n
}

/// Строковое значение `key` таблицы `t` = `v` (оформление прежнего — на месте).
fn put_str(t: &mut Table, key: &str, v: &str) {
    match t.get_mut(key) {
        Some(item) => set_str(item, v),
        None => {
            t.insert(key, toml_edit::value(v));
        }
    }
}

/// Отказ: файл `path` без провайдера подписки.
fn no_managed(path: &Path, what: &str) -> CliError {
    CliError::config(format!(
        "Kimi Code: в {} {what} — посредник работает со входом по подписке Kimi (провайдер \
         {MANAGED})",
        path.display()
    ))
}

/// План включения Kimi Code (см. модуль): файл `path` с текстом `old` (нет файла — ошибка),
/// запись агента `prev`.
pub fn plan(
    ctx: &Ctx,
    prev: Option<&AgentEntry>,
    path: &Path,
    old: Option<&str>,
) -> Result<Change, CliError> {
    let old = old.ok_or_else(|| {
        CliError::config(format!(
            "Kimi Code: нет {} — Kimi Code не настроен",
            path.display()
        ))
    })?;
    let (bom, body, crlf) = toml_split(old);
    let mut doc = toml_doc(path, body)?;
    // провайдер подписки и его адрес
    let managed = doc
        .get("providers")
        .and_then(|p| p.get(MANAGED))
        .and_then(Item::as_table)
        .ok_or_else(|| no_managed(path, &format!("нет таблицы [providers.\"{MANAGED}\"]")))?
        .clone();
    let base_url = managed
        .get("base_url")
        .and_then(Item::as_str)
        .ok_or_else(|| no_managed(path, &format!("у [providers.\"{MANAGED}\"] нет base_url")))?
        .to_string();
    let (scheme, host, tail) = split_url(&base_url)
        .filter(|_| !is_loop_url(&base_url))
        .ok_or_else(|| {
            no_managed(
                path,
                &format!("base_url провайдера {MANAGED} — не адрес https://хост"),
            )
        })?;
    let host = host.to_string();
    let new_base = format!("{}/kimi/{host}{tail}", ctx.base());
    // алиасы подписки: имя → копия
    let aliases: Vec<(String, String)> = doc
        .get("models")
        .and_then(Item::as_table)
        .map(|m| {
            m.iter()
                .filter(|(name, item)| {
                    !name.starts_with(ZAM_PREFIX)
                        && item.as_table().and_then(|t| t.get("provider")?.as_str())
                            == Some(MANAGED)
                })
                .map(|(name, _)| {
                    let short = name.strip_prefix(SOURCE_PREFIX).unwrap_or(name);
                    (name.to_string(), format!("{ZAM_PREFIX}{short}"))
                })
                .collect()
        })
        .unwrap_or_default();
    let provider_key = toml_key(&["providers", ZAM_PROVIDER]);
    let alias_key = |z: &str| toml_key(&["models", z]);
    // прежние значения — до правки
    let mut saved = BTreeMap::new();
    let mut before = BTreeMap::new();
    let table_prior = |k: &TomlKeys, key: &str| match prev.filter(|e| e.enabled) {
        Some(e) if e.ours.contains_key(key) => e.saved.get(key).cloned().flatten(),
        _ => k.get(key),
    };
    {
        let k = TomlKeys(&mut doc);
        for key in
            std::iter::once(provider_key.clone()).chain(aliases.iter().map(|(_, z)| alias_key(z)))
        {
            saved.insert(key.clone(), table_prior(&k, &key));
            before.insert(key.clone(), k.get(&key));
        }
    }
    let to_source = |v: &str| -> Option<String> {
        aliases
            .iter()
            .find(|(_, z)| z == v)
            .map(|(src, _)| src.clone())
            .or_else(|| Some(v.to_string()))
    };
    let cur_model = doc
        .get(DEFAULT_MODEL)
        .and_then(Item::as_str)
        .map(str::to_string);
    let model_was = prior(prev, DEFAULT_MODEL, cur_model.as_deref(), to_source);
    // провайдер посредника
    let mut provider = fresh_copy(&managed);
    provider.set_implicit(false);
    provider.set_dotted(false);
    put_str(&mut provider, "base_url", &new_base);
    provider.decor_mut().set_prefix("\n");
    let providers = doc
        .get_mut("providers")
        .and_then(Item::as_table_mut)
        .ok_or_else(|| no_managed(path, "providers — не таблица"))?;
    providers.insert(ZAM_PROVIDER, Item::Table(provider));
    // алиасы посредника
    if let Some(models) = doc.get_mut("models").and_then(Item::as_table_mut) {
        for (src, z) in &aliases {
            let Some(orig) = models.get(src).and_then(Item::as_table) else {
                continue;
            };
            let mut copy = fresh_copy(orig);
            copy.set_implicit(false);
            copy.set_dotted(false);
            let shown = orig
                .get("display_name")
                .and_then(Item::as_str)
                .unwrap_or(src)
                .to_string();
            put_str(&mut copy, "provider", ZAM_PROVIDER);
            put_str(&mut copy, "display_name", &format!("{shown} (zam)"));
            copy.decor_mut().set_prefix("\n");
            models.insert(z, Item::Table(copy));
        }
    }
    let mut notes = Vec::new();
    // наши ключи прошлого включения, которых больше нет (алиас пропал у подписки)
    if let Some(e) = prev.filter(|e| e.enabled) {
        let gone: BTreeMap<String, String> = e
            .ours
            .iter()
            .filter(|(k, _)| {
                k.as_str() != DEFAULT_MODEL && k.as_str() != provider_key && !saved.contains_key(*k)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        revert_keys(
            Agent::Kimi,
            &mut TomlKeys(&mut doc),
            &gone,
            &e.saved,
            &mut notes,
        );
    }
    // модель по умолчанию
    let target = model_was
        .as_deref()
        .and_then(|m| aliases.iter().find(|(src, _)| src == m))
        .map(|(_, z)| z.clone());
    match (&target, &model_was) {
        (Some(z), _) => {
            match doc.get_mut(DEFAULT_MODEL) {
                Some(item) => set_str(item, z),
                None => {
                    doc.insert(DEFAULT_MODEL, toml_edit::value(z.as_str()));
                }
            }
            saved.insert(DEFAULT_MODEL.to_string(), model_was.clone());
            before.insert(DEFAULT_MODEL.to_string(), cur_model.clone());
        }
        (None, Some(m)) => {
            // прежнее включение переключило модель, а теперь её алиаса нет — вернуть прежнюю
            if let Some(e) = prev.filter(|e| e.enabled)
                && let Some(our) = e.ours.get(DEFAULT_MODEL)
                && cur_model.as_deref() == Some(our.as_str())
            {
                let was = e.saved.get(DEFAULT_MODEL).cloned().flatten();
                TomlKeys(&mut doc).restore(DEFAULT_MODEL, was.as_deref());
            }
            notes.push(format!(
                "{WARN}Kimi Code: default_model ({m}) — не модель подписки {MANAGED}, не \
                 переключена; модели посредника — zam/…"
            ));
        }
        (None, None) => notes.push(format!(
            "{WARN}Kimi Code: default_model не задан — выберите модель посредника zam/… в Kimi Code"
        )),
    }
    if aliases.is_empty() {
        notes.push(format!(
            "{WARN}Kimi Code: нет алиасов моделей провайдера {MANAGED} — моделей zam/… нет"
        ));
    }
    // наши значения — по готовому документу
    let mut ours = BTreeMap::new();
    {
        let k = TomlKeys(&mut doc);
        for key in saved.keys() {
            if let Some(v) = k.get(key) {
                ours.insert(key.clone(), v);
            }
        }
    }
    Ok(Change {
        text: toml_join(bom, &doc, crlf),
        saved,
        before,
        ours,
        upstream: None,
        kimi_hosts: BTreeMap::from([(host.clone(), format!("{scheme}://{host}"))]),
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use toml_edit::Value;

    /// Значение без оформления.
    fn plain(v: &Value) -> String {
        let mut v = v.clone();
        v.decor_mut().clear();
        v.to_string()
    }

    /// Адрес провайдера: схема, хост с портом без userinfo, путь без `/` в конце.
    #[test]
    fn split_url_parts() {
        assert_eq!(
            split_url("https://api.kimi.example/coding/v1/"),
            Some(("https".into(), "api.kimi.example", "/coding/v1"))
        );
        assert_eq!(
            split_url("HTTP://u:p@h.example:8443"),
            Some(("http".into(), "h.example:8443", ""))
        );
        assert_eq!(split_url("ftp://h/x"), None);
        assert_eq!(split_url("https:///x"), None);
    }

    /// Копия таблицы — без позиций файла: встаёт за исходной, значения те же.
    #[test]
    fn fresh_copy_follows_source() {
        let mut doc: toml_edit::DocumentMut =
            "[p.a]\nx = 1 # c\n[p.a.o]\nk = \"v\"\n\n[q]\ny = 2\n"
                .parse()
                .unwrap();
        let a = doc["p"]["a"].as_table().unwrap().clone();
        let mut b = fresh_copy(&a);
        b.decor_mut().set_prefix("\n");
        doc["p"].as_table_mut().unwrap().insert("b", Item::Table(b));
        let text = doc.to_string();
        let (pb, q) = (text.find("[p.b]").unwrap(), text.find("[q]").unwrap());
        assert!(pb < q, "{text}");
        assert!(text.contains("[p.b.o]"), "{text}");
        assert_eq!(plain(doc["p"]["b"]["x"].as_value().unwrap()), "1");
    }
}
