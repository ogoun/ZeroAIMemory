//! Kimi Code (M9.1 §4.1): провайдер `zam-kimi` и алиасы `zam/<модель>` в
//! `<KIMI_CODE_HOME | ~/.kimi-code>/config.toml` (`toml_edit`: оформление, BOM, CRLF и таблицы
//! `[[hooks]]` файла остаются на месте).
//!
//! - `[providers."zam-kimi"]` — копия управляемого провайдера подписки
//!   `[providers."managed:kimi-code"]` со всеми ключами и подтаблицами (`oauth` — ссылка на
//!   хранилище входа, не секрет) и `base_url` посредника:
//!   `http://127.0.0.1:<порт>/k/<ключ>/kimi/<хост><путь прежнего base_url>`. Хост и схема прежнего
//!   адреса — в `kimi_hosts` `agents.json` (посредник шлёт только на эти хосты). Провайдер
//!   строится заново при каждом включении: в нём порт и ключ. Если пользователь изменил провайдер
//!   после прошлого включения, его таблица остаётся с предупреждением, а не перезаписывается.
//!   Удалённый пользователем алиас `zam/…` повторное включение не восстанавливает.
//! - `[models."zam/<имя>"]` — копии алиасов этого провайдера (`kimi-code/<имя>` → `zam/<имя>`) с
//!   `provider = "zam-kimi"` и « (zam)» в `display_name` (нет — имя алиаса) ([`alias_table`]).
//! - Новые таблицы — свежие (без позиций файла: встают за исходными) с пустой строкой перед
//!   заголовком. В `ours` у таблиц — отпечаток (`keys::table_sha`), не содержимое: у алиаса —
//!   отпечаток копии, которую строит включение из алиаса подписки, а не таблицы в файле. В `saved`
//!   — `None` (таблицы не было; провайдер `zam-kimi` с адресом посредника — тоже, как сбой между
//!   записью файла и `agents.json`) или её отпечаток (была — вернуть нельзя, `disable` её не
//!   трогает).
//! - Унаследованный `overrides.max_input_size` в копию не переносится: порог прямого алиаса не
//!   должен вызывать сжатие управляемого контекста раньше окна модели. Прочие `overrides`
//!   сохраняются; порог, заданный у `zam/…` после включения (`zam init --compact`), не затирается.
//! - **Правки алиаса [решение контроллера M9.1]** (рецензия задачи 9, I2): порог `zam init
//!   --compact` (`[models."zam/<имя>".overrides]`) и прочие правки пользователя после включения
//!   переживают повтор `enable`. Сверка трёх отпечатков: таблица в файле = новой копии — не
//!   трогается; = `ours` (правок нет) — новая копия; иначе алиас подписки тот же (копия = `ours`)
//!   — таблица остаётся как есть; изменились оба — остаётся таблица пользователя, недостающие
//!   ключи копии добавляются (предупреждение). Провайдер посредника тот же — тоже не трогается.
//! - **`default_model` [решение контроллера M9.1]**: алиас подписки → его копия `zam/…`; уже
//!   алиас посредника (в том числе другой, чем при прошлом включении, — выбор пользователя) —
//!   остаётся, прежнее значение — его алиас подписки; иная модель не переключается
//!   (предупреждение).
//! - Алиасы, которых больше нет у провайдера подписки, убираются, если их не меняли и на них не
//!   указывает `default_model` ([`drop_alias`]).
//! - **Возврат по ключам [решение контроллера M9.1]** ([`revert`]): ссылок на убранные таблицы
//!   не остаётся.
//!   - `default_model` = наш — прежнее значение; указывает на убранный алиас `zam/X` — его алиас
//!     подписки (отдельная строка отчёта).
//!   - Алиас без правок убирается. Изменённый — `overrides` переходят в
//!     `[models."kimi-code/X".overrides]`, если прочие ключи не правили, а алиас подписки не
//!     менялся после включения (его копия = `ours`: прежние `overrides`, кроме унаследованного
//!     `max_input_size`, уже были в копии)
//!     **[решение контроллера M9.1]**; иначе алиас остаётся (предупреждение).
//!   - Оставленный алиас (`provider = "zam-kimi"`) следующее включение не затирает: правки на
//!     месте, недостающие ключи копии добавляются, прежнее значение — `None` (предупреждение)
//!     **[решение контроллера M9.1]**.
//!   - `[providers."zam-kimi"]` не убирается, пока на него ссылается оставшийся алиас
//!     (предупреждение).
//! - `zam proxy enable` без агента пропускает Kimi Code без провайдера подписки ([`unfit`]) с
//!   предупреждением; с `kimi` — отказ (рецензия задачи 9, M3).
use std::collections::BTreeMap;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table};

use super::super::agents_file::AgentEntry;
use super::keys::{Keys, TomlKeys, revert_keys, set_str, table_sha, toml_doc, toml_get, toml_key};
use super::{Change, Ctx, WARN, is_loop_url, prior};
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
/// Подтаблица порогов модели (`zam init --compact`).
const OVERRIDES: &str = "overrides";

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

/// Отпечаток таблицы `t` (`keys::table_sha`).
fn sha_of(t: &Table) -> String {
    table_sha(&Item::Table(t.clone()))
}

/// Провайдер подписки: таблица, схема, хост и путь его `base_url`.
struct Sub {
    table: Table,
    scheme: String,
    host: String,
    tail: String,
}

/// Провайдер подписки документа `doc`; нет его, его `base_url` или адрес не `http(s)://хост` —
/// что не так.
fn subscription(doc: &DocumentMut) -> Result<Sub, String> {
    let table = doc
        .get("providers")
        .and_then(|p| p.get(MANAGED))
        .and_then(Item::as_table)
        .ok_or_else(|| format!("нет таблицы [providers.\"{MANAGED}\"]"))?;
    let base_url = table
        .get("base_url")
        .and_then(Item::as_str)
        .ok_or_else(|| format!("у [providers.\"{MANAGED}\"] нет base_url"))?;
    let (scheme, host, tail) = split_url(base_url)
        .filter(|_| !is_loop_url(base_url))
        .ok_or_else(|| format!("base_url провайдера {MANAGED} — не адрес https://хост"))?;
    Ok(Sub {
        scheme,
        host: host.to_string(),
        tail: tail.to_string(),
        table: table.clone(),
    })
}

/// Отказ: файл `path` без провайдера подписки (`what` — что не так).
fn no_managed(path: &Path, what: &str) -> CliError {
    CliError::config(format!(
        "Kimi Code: в {} {what} — посредник работает со входом по подписке Kimi (провайдер \
         {MANAGED})",
        path.display()
    ))
}

/// Почему `zam proxy enable` без агента пропускает Kimi Code с файлом `path` (текст `old`): нет
/// файла или провайдера подписки (см. модуль); `None` — годится или TOML не разбирается (ошибку
/// покажет план включения).
pub fn unfit(path: &Path, old: Option<&str>) -> Option<String> {
    let Some(old) = old else {
        return Some(format!(
            "Kimi Code: нет {} — пропущен (Kimi Code не настроен)",
            path.display()
        ));
    };
    let doc: DocumentMut = toml_split(old).1.parse().ok()?;
    subscription(&doc).err().map(|what| {
        format!(
            "Kimi Code: в {} {what} — пропущен: посредник работает со входом по подписке Kimi \
             (провайдер {MANAGED})",
            path.display()
        )
    })
}

/// Алиасы подписки документа `doc`: имя алиаса подписки → имя его копии `zam/…`.
fn sources(doc: &DocumentMut) -> Vec<(String, String)> {
    doc.get("models")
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
        .unwrap_or_default()
}

/// Копия `zam/…` алиаса подписки `src` (таблица `orig`, см. модуль).
fn alias_table(orig: &Table, src: &str) -> Table {
    let mut copy = fresh_copy(orig);
    if let Some(overrides) = copy.get_mut(OVERRIDES).and_then(Item::as_table_mut) {
        overrides.remove("max_input_size");
        if overrides.is_empty() {
            copy.remove(OVERRIDES);
        }
    }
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
    copy
}

/// Таблица `cur` с ключами `add`, которых в ней нет (подтаблицы — так же вглубь).
fn add_missing(cur: &Table, add: &Table) -> Table {
    let mut out = cur.clone();
    for (k, v) in add.iter() {
        match (out.get_mut(k), v) {
            (None, _) => {
                out.insert(k, v.clone());
            }
            (Some(Item::Table(o)), Item::Table(a)) => *o = add_missing(o, a),
            _ => {}
        }
    }
    out
}

/// Таблица алиаса `item` ссылается на провайдер посредника (`provider = "zam-kimi"`).
fn alias_provider(item: Option<&Item>) -> bool {
    item.and_then(|t| t.get("provider")).and_then(Item::as_str) == Some(ZAM_PROVIDER)
}

/// Путь ключа алиаса `z` в `saved`/`ours`.
fn alias_key(z: &str) -> String {
    toml_key(&["models", z])
}

/// Имя алиаса из ключа `saved`/`ours` (`models."zam/…"`); не алиас — `None`.
fn alias_of(key: &str) -> Option<String> {
    let parts = toml_edit::Key::parse(key).ok()?;
    match parts.as_slice() {
        [m, z] if m.get() == "models" => Some(z.get().to_string()),
        _ => None,
    }
}

/// Строковое значение `default_model`.
fn default_model(doc: &DocumentMut) -> Option<String> {
    doc.get(DEFAULT_MODEL)
        .and_then(Item::as_str)
        .map(str::to_string)
}

/// `default_model` = `v` (оформление прежнего — на месте).
fn set_default_model(doc: &mut DocumentMut, v: &str) {
    match doc.get_mut(DEFAULT_MODEL) {
        Some(item) => set_str(item, v),
        None => {
            doc.insert(DEFAULT_MODEL, toml_edit::value(v));
        }
    }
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
    let sub = subscription(&doc).map_err(|what| no_managed(path, &what))?;
    let new_base = format!("{}/kimi/{}{}", ctx.base(), sub.host, sub.tail);
    let aliases = sources(&doc);
    let on = prev.filter(|e| e.enabled);
    let provider_key = toml_key(&["providers", ZAM_PROVIDER]);
    // провайдер посредника с адресом посредника в файле — наш (сбой между записью файла и
    // agents.json), не прежнее значение
    let looped = doc
        .get("providers")
        .and_then(|p| p.get(ZAM_PROVIDER))
        .and_then(|p| p.get("base_url"))
        .and_then(Item::as_str)
        .is_some_and(is_loop_url);
    // прежние значения — до правки
    let mut saved = BTreeMap::new();
    let mut before = BTreeMap::new();
    for key in
        std::iter::once(provider_key.clone()).chain(aliases.iter().map(|(_, z)| alias_key(z)))
    {
        let cur = toml_get(&doc, &key);
        // алиас с provider = zam-kimi — тоже наш: оставлен прошлым выключением с правками
        // **[решение контроллера M9.1]**
        let ours_like = if key == provider_key {
            looped
        } else {
            alias_of(&key)
                .is_some_and(|z| alias_provider(doc.get("models").and_then(|m| m.get(&z))))
        };
        let was = match on {
            Some(e) if e.ours.contains_key(&key) => e.saved.get(&key).cloned().flatten(),
            _ if ours_like => None,
            _ => cur.clone(),
        };
        saved.insert(key.clone(), was);
        before.insert(key, cur);
    }
    let cur_model = default_model(&doc);
    // алиас посредника в default_model — выбор пользователя: прежнее значение — его алиас
    // подписки **[решение контроллера M9.1]**
    let model_was = match cur_model
        .as_deref()
        .and_then(|c| aliases.iter().find(|(_, z)| z == c))
    {
        Some((src, _)) => Some(src.clone()),
        None => prior(prev, DEFAULT_MODEL, cur_model.as_deref(), |v| {
            Some(v.to_string())
        }),
    };
    let mut notes = Vec::new();
    let mut ours = BTreeMap::new();
    // провайдер посредника — заново (в нём порт и ключ); тот же — таблица в файле не трогается
    let mut provider = fresh_copy(&sub.table);
    provider.set_implicit(false);
    provider.set_dotted(false);
    put_str(&mut provider, "base_url", &new_base);
    provider.decor_mut().set_prefix("\n");
    let provider_sha = sha_of(&provider);
    let providers = doc
        .get_mut("providers")
        .and_then(Item::as_table_mut)
        .ok_or_else(|| no_managed(path, "providers — не таблица"))?;
    let current_provider = providers.get(ZAM_PROVIDER).map(table_sha);
    let provider_last = on.and_then(|e| e.ours.get(&provider_key));
    let replace_provider = match (&current_provider, provider_last) {
        (Some(cur), _) if *cur == provider_sha => false,
        (Some(cur), Some(last)) if cur != last => {
            notes.push(format!(
                "{WARN}Kimi Code: провайдер {ZAM_PROVIDER} изменён после включения — правки \
                 оставлены; проверьте его base_url, запросы могут идти мимо посредника"
            ));
            false
        }
        _ => true,
    };
    if replace_provider {
        providers.insert(ZAM_PROVIDER, Item::Table(provider));
    }
    ours.insert(provider_key.clone(), provider_sha);
    // алиасы посредника: правки пользователя после включения остаются (см. модуль)
    if let Some(models) = doc.get_mut("models").and_then(Item::as_table_mut) {
        for (src, z) in &aliases {
            let key = alias_key(z);
            let Some(orig) = models.get(src).and_then(Item::as_table) else {
                continue;
            };
            let fresh = alias_table(orig, src);
            let fresh_sha = sha_of(&fresh);
            let last = on.and_then(|e| e.ours.get(&key));
            let table = match models.get(z) {
                // уже такая — таблица в файле не трогается
                Some(cur) if table_sha(cur) == fresh_sha => None,
                // правка пользователя после включения
                Some(cur) if last.is_some_and(|l| table_sha(cur) != *l) => match cur.as_table() {
                    // алиас подписки тот же — таблица как есть
                    _ if last.is_some_and(|l| fresh_sha == *l) => None,
                    Some(cur) => {
                        notes.push(format!(
                            "{WARN}Kimi Code: алиас {z} изменён после включения, а у {src} \
                             новые значения — правки оставлены, недостающие ключи добавлены"
                        ));
                        Some(add_missing(cur, &fresh))
                    }
                    None => None,
                },
                // оставлен выключением с правками (записи в ours нет) — правки на месте
                // **[решение контроллера M9.1]**
                Some(cur) if last.is_none() && alias_provider(Some(cur)) => match cur.as_table() {
                    Some(cur) => {
                        notes.push(format!(
                            "{WARN}Kimi Code: алиас {z} остался с правками от прошлого включения \
                             — правки оставлены, недостающие ключи добавлены"
                        ));
                        Some(add_missing(cur, &fresh))
                    }
                    None => None,
                },
                // пользователь удалил наш алиас после включения — не создавать его снова
                None if last.is_some() => {
                    notes.push(format!(
                        "{WARN}Kimi Code: алиас {z} удалён после включения — не восстанавливаю"
                    ));
                    None
                }
                _ => Some(fresh),
            };
            if let Some(t) = table {
                models.insert(z, Item::Table(t));
            }
            ours.insert(key, fresh_sha);
        }
    }
    // модель по умолчанию
    let target = model_was
        .as_deref()
        .and_then(|m| aliases.iter().find(|(src, _)| src == m))
        .map(|(_, z)| z.clone());
    match (&target, &model_was) {
        (Some(z), _) => {
            set_default_model(&mut doc, z);
            saved.insert(DEFAULT_MODEL.to_string(), model_was.clone());
            before.insert(DEFAULT_MODEL.to_string(), cur_model.clone());
            ours.insert(DEFAULT_MODEL.to_string(), z.clone());
        }
        (None, Some(m)) => {
            // прежнее включение переключило модель, а теперь её алиаса нет — вернуть прежнюю
            if let Some(e) = on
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
    // алиасы прошлого включения, которых больше нет у подписки
    if let Some(e) = on {
        let pinned = default_model(&doc);
        for (key, our) in &e.ours {
            let Some(z) = alias_of(key).filter(|_| !ours.contains_key(key)) else {
                continue;
            };
            let was = e.saved.get(key).cloned().flatten();
            let d = AliasUndo {
                our,
                was: was.as_deref(),
                src: None,
                pinned: pinned.as_deref() == Some(z.as_str()),
            };
            if !drop_alias(&mut doc, &z, &d, &mut notes) && doc_has_alias(&doc, &z) {
                // остался — `disable` попробует снова
                ours.insert(key.clone(), our.clone());
                saved.insert(key.clone(), was);
            }
        }
    }
    if aliases.is_empty() {
        notes.push(format!(
            "{WARN}Kimi Code: нет алиасов моделей провайдера {MANAGED} — моделей zam/… нет"
        ));
    }
    Ok(Change {
        text: toml_join(bom, &doc, crlf),
        saved,
        before,
        ours,
        upstream: None,
        kimi_hosts: BTreeMap::from([(sub.host.clone(), format!("{}://{}", sub.scheme, sub.host))]),
        notes,
    })
}

/// В документе есть таблица `models."<z>"`.
fn doc_has_alias(doc: &DocumentMut, z: &str) -> bool {
    doc.get("models").and_then(|m| m.get(z)).is_some()
}

/// Данные возврата алиаса посредника.
struct AliasUndo<'a> {
    /// Наш отпечаток (`ours`).
    our: &'a str,
    /// Прежнее значение (`saved`): `Some` — таблица была до включения.
    was: Option<&'a str>,
    /// Алиас подписки, из которого сделана копия (нет у подписки — `None`).
    src: Option<&'a str>,
    /// На алиас указывает `default_model`.
    pinned: bool,
}

/// Убрать алиас посредника `z` (см. модуль; `d` — данные возврата): `true` — убран. Не убран —
/// строка-предупреждение в `notes`; перенос `overrides` в алиас подписки — строка отчёта.
fn drop_alias(doc: &mut DocumentMut, z: &str, d: &AliasUndo, notes: &mut Vec<String>) -> bool {
    let Some(models) = doc.get_mut("models").and_then(Item::as_table_like_mut) else {
        return false;
    };
    let Some(cur) = models.get(z) else {
        if d.was.is_some() {
            notes.push(format!(
                "{WARN}Kimi Code: ключ {} изменён после включения — не трогаю",
                alias_key(z)
            ));
        }
        return false;
    };
    let same = table_sha(cur) == d.our;
    if d.was.is_some() {
        notes.push(if same {
            format!(
                "{WARN}Kimi Code: ключ {} был в файле до включения, его прежнее значение не \
                 сохранялось — не трогаю",
                alias_key(z)
            )
        } else {
            format!(
                "{WARN}Kimi Code: ключ {} изменён после включения — не трогаю",
                alias_key(z)
            )
        });
        return false;
    }
    if same {
        if d.pinned && d.src.is_none() {
            notes.push(format!(
                "{WARN}Kimi Code: алиас {z} оставлен — на него указывает default_model, а его \
                 алиаса подписки нет"
            ));
            return false;
        }
        models.remove(z);
        return true;
    }
    let Some(src) = d.src else {
        notes.push(format!(
            "{WARN}Kimi Code: алиас {z} изменён после включения, а его алиаса подписки нет — \
             оставлен"
        ));
        return false;
    };
    match move_overrides(models, z, src, d.our) {
        Ok(moved) => {
            models.remove(z);
            if moved {
                notes.push(format!(
                    "Kimi Code: overrides алиаса {z} перенесены в [models.\"{src}\".overrides]"
                ));
            }
            true
        }
        Err(why) => {
            notes.push(format!(
                "{WARN}Kimi Code: алиас {z} изменён после включения ({why}) — оставлен"
            ));
            false
        }
    }
}

/// Перенос `overrides` изменённого алиаса посредника `z` в алиас подписки `src` (см. модуль;
/// `our` — отпечаток копии при включении): `true` — `overrides` алиаса подписки изменены; нельзя —
/// почему.
fn move_overrides(
    models: &mut dyn toml_edit::TableLike,
    z: &str,
    src: &str,
    our: &str,
) -> Result<bool, String> {
    let alias = models
        .get(z)
        .and_then(Item::as_table)
        .ok_or("алиас — не таблица")?;
    let source = models
        .get(src)
        .and_then(Item::as_table)
        .ok_or_else(|| format!("{src} — не таблица"))?;
    let fresh = alias_table(source, src);
    let without = |t: &Table| {
        let mut c = t.clone();
        c.remove(OVERRIDES);
        sha_of(&c)
    };
    if without(alias) != without(&fresh) {
        return Err("изменены не только overrides".into());
    }
    let Some(ov) = alias.get(OVERRIDES).cloned() else {
        // порог убран у алиаса — алиас подписки не трогаем
        return Ok(false);
    };
    let own = source.get(OVERRIDES);
    if own.map(table_sha) == Some(table_sha(&ov)) {
        return Ok(false);
    }
    // алиас подписки менялся после включения (копия ≠ ours): его overrides — уже не те, что в
    // копии, — в том числе убранные пользователем не возвращаются **[решение контроллера M9.1]**
    if sha_of(&fresh) != our {
        return Err(format!("алиас подписки {src} тоже менялся после включения"));
    }
    let copy = match ov {
        Item::Table(t) => {
            let mut t = fresh_copy(&t);
            if !t.is_dotted() {
                t.set_implicit(false);
                t.decor_mut().set_prefix("\n");
            }
            Item::Table(t)
        }
        Item::Value(mut v) => {
            v.decor_mut().clear();
            Item::Value(v)
        }
        other => other,
    };
    models
        .get_mut(src)
        .and_then(Item::as_table_mut)
        .ok_or_else(|| format!("{src} — не таблица"))?
        .insert(OVERRIDES, copy);
    Ok(true)
}

/// Возврат Kimi Code по ключам (см. модуль): наши ключи `ours`, прежние значения `saved`; строки
/// отчёта — в `notes`. `true` — документ изменён.
pub fn revert(
    doc: &mut DocumentMut,
    ours: &BTreeMap<String, String>,
    saved: &BTreeMap<String, Option<String>>,
    notes: &mut Vec<String>,
) -> bool {
    let mut changed = false;
    let srcs = sources(doc);
    let source_of = |z: &str| srcs.iter().find(|(_, x)| x == z).map(|(s, _)| s.clone());
    // 1. наш default_model — прежнее значение
    let dm_ours = ours.get(DEFAULT_MODEL);
    let dm_cur = default_model(doc);
    let dm_was = saved.get(DEFAULT_MODEL).cloned().flatten();
    let dm_back = dm_ours.is_some_and(|o| dm_cur.as_deref() == Some(o.as_str()));
    if dm_back {
        changed |= TomlKeys(&mut *doc).restore(DEFAULT_MODEL, dm_was.as_deref());
    }
    // 2. алиасы
    let pinned = default_model(doc);
    let mut removed = Vec::new();
    for (key, our) in ours {
        let Some(z) = alias_of(key) else { continue };
        let src = source_of(&z);
        let d = AliasUndo {
            our,
            was: saved.get(key).and_then(|v| v.as_deref()),
            src: src.as_deref(),
            pinned: pinned.as_deref() == Some(z.as_str()),
        };
        if drop_alias(doc, &z, &d, notes) {
            changed = true;
            removed.push((z, src));
        }
    }
    // 3. default_model на убранный алиас — его алиас подписки
    let dm_now = default_model(doc);
    match removed
        .iter()
        .find(|(z, _)| dm_now.as_deref() == Some(z.as_str()))
    {
        Some((z, Some(src))) => {
            set_default_model(doc, src);
            changed = true;
            notes.push(format!(
                "Kimi Code: default_model {z} → {src} (алиас посредника убран)"
            ));
        }
        _ if dm_ours.is_some() && !dm_back && dm_now != dm_was => notes.push(format!(
            "{WARN}Kimi Code: ключ {DEFAULT_MODEL} изменён после включения — не трогаю"
        )),
        _ => {}
    }
    // 4. провайдер посредника — когда на него никто не ссылается
    let provider_key = toml_key(&["providers", ZAM_PROVIDER]);
    if let Some(our) = ours.get(&provider_key) {
        let refs: Vec<String> = doc
            .get("models")
            .and_then(Item::as_table_like)
            .map(|m| {
                m.iter()
                    .filter(|(_, t)| t.get("provider").and_then(Item::as_str) == Some(ZAM_PROVIDER))
                    .map(|(n, _)| n.to_string())
                    .collect()
            })
            .unwrap_or_default();
        if refs.is_empty() {
            let one = BTreeMap::from([(provider_key.clone(), our.clone())]);
            changed |= revert_keys(Agent::Kimi, &mut TomlKeys(&mut *doc), &one, saved, notes);
        } else {
            notes.push(format!(
                "{WARN}Kimi Code: [providers.\"{ZAM_PROVIDER}\"] оставлен — на него ссылается {}",
                refs.join(", ")
            ));
        }
    }
    // прочие наши ключи (прежних версий) — как у других агентов
    let rest: BTreeMap<String, String> = ours
        .iter()
        .filter(|(k, _)| {
            k.as_str() != DEFAULT_MODEL && alias_of(k).is_none() && **k != provider_key
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    changed |= revert_keys(Agent::Kimi, &mut TomlKeys(&mut *doc), &rest, saved, notes);
    changed
}

/// Аварийный возврат Kimi Code (0.0.37-m9.1.1, i:01M9DDS3YJEAH8JBCSJX42R917): адрес провайдера
/// посредника `zam-kimi` — прежний `base_url` провайдера подписки (прямо к API); алиасы `zam/…` и
/// `default_model` — на месте. Kimi Code перечитывает `config.toml` при каждом его изменении
/// (`configService.ts`, наблюдение за файлом): без провайдера открытая сессия с моделью `zam/…`
/// ответила бы «model … does not resolve to a configured provider», а с прямым адресом она
/// работает мимо посредника. Итог — новый текст файла и отпечаток провайдера посредника; нет
/// провайдера подписки или провайдера посредника — что не так (тогда возврат — полный, по копии
/// или ключам).
pub fn retarget(path: &Path, text: &str) -> Result<(String, String), String> {
    let (bom, body, crlf) = toml_split(text);
    let mut doc = toml_doc(path, body).map_err(|e| e.msg)?;
    let direct = subscription(&doc)?
        .table
        .get("base_url")
        .and_then(Item::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("у [providers.\"{MANAGED}\"] нет base_url"))?;
    let ours = doc
        .get_mut("providers")
        .and_then(|p| p.get_mut(ZAM_PROVIDER))
        .and_then(Item::as_table_mut)
        .ok_or_else(|| format!("нет таблицы [providers.\"{ZAM_PROVIDER}\"]"))?;
    put_str(ours, "base_url", &direct);
    let sha = sha_of(ours);
    Ok((toml_join(bom, &doc, crlf), sha))
}

#[cfg(test)]
mod tests {
    use super::*;
    use toml_edit::Value;

    /// Д7 живой проверки (i:01M9DDS3YJEAH8JBCSJX42R917): аварийный возврат переводит провайдер
    /// посредника на адрес подписки — алиас `zam/a`, `default_model`, CRLF и BOM на месте;
    /// без провайдера посредника или подписки — отказ.
    #[test]
    fn retarget_points_provider_direct() {
        let text = "\u{feff}default_model = \"zam/a\"\r\n\r\n\
                    [providers.\"managed:kimi-code\"]\r\ntype = \"kimi\"\r\n\
                    base_url = \"https://api.example.test/coding/v1\"\r\n\r\n\
                    [providers.\"zam-kimi\"]\r\ntype = \"kimi\"\r\n\
                    base_url = \"http://127.0.0.1:7811/k/KEY/kimi/api.example.test/coding/v1\"\r\n\r\n\
                    [models.\"zam/a\"]\r\nprovider = \"zam-kimi\"\r\nmodel = \"a\"\r\n";
        let path = Path::new("config.toml");
        let (out, sha) = retarget(path, text).unwrap();
        assert!(out.starts_with('\u{feff}') && !out.replace("\r\n", "").contains('\n'));
        let doc: DocumentMut = out.trim_start_matches('\u{feff}').parse().unwrap();
        let p = doc["providers"]["zam-kimi"].as_table().unwrap();
        assert_eq!(
            p["base_url"].as_str(),
            Some("https://api.example.test/coding/v1")
        );
        assert_eq!(sha, sha_of(p));
        assert_eq!(doc["default_model"].as_str(), Some("zam/a"));
        assert_eq!(
            doc["models"]["zam/a"]["provider"].as_str(),
            Some("zam-kimi")
        );
        assert!(!out.contains("127.0.0.1"));
        let no_ours = "[providers.\"managed:kimi-code\"]\nbase_url = \"https://h.test/v1\"\n";
        assert!(retarget(path, no_ours).is_err());
        assert!(retarget(path, "[providers.\"zam-kimi\"]\nbase_url = \"x\"\n").is_err());
    }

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

    /// Порог сжатия прямого алиаса не наследуется; прочие пределы и оформление модели сохраняются.
    #[test]
    fn alias_drops_inherited_compaction_threshold() {
        for source in [
            "[models.\"kimi-code/a\"]\nprovider = \"managed:kimi-code\"\nmodel = \"a\"\n\
             max_context_size = 1048576\n[models.\"kimi-code/a\".overrides]\nmax_input_size = 150000\n",
            "[models.\"kimi-code/a\"]\nprovider = \"managed:kimi-code\"\nmodel = \"a\"\n\
             [models.\"kimi-code/a\".overrides]\nmax_input_size = 150000\nreserved_context_size = 20000\n",
        ] {
            let doc: DocumentMut = source.parse().unwrap();
            let copy = alias_table(
                doc["models"]["kimi-code/a"].as_table().unwrap(),
                "kimi-code/a",
            );
            assert_eq!(copy["provider"].as_str(), Some("zam-kimi"));
            assert_eq!(copy["model"].as_str(), Some("a"));
            assert!(
                copy.get(OVERRIDES)
                    .and_then(|o| o.get("max_input_size"))
                    .is_none(),
                "{copy:?}"
            );
            if source.contains("reserved_context_size") {
                assert_eq!(
                    copy[OVERRIDES]["reserved_context_size"].as_integer(),
                    Some(20000)
                );
            } else {
                assert_eq!(copy["max_context_size"].as_integer(), Some(1048576));
                assert!(copy.get(OVERRIDES).is_none(), "{copy:?}");
            }
        }
    }

    fn plan_ctx() -> Ctx<'static> {
        Ctx {
            home: Path::new("h"),
            env: Vec::new(),
            port: 7811,
            key: "0123456789abcdef0123456789abcdef",
        }
    }

    fn legacy_enabled() -> (DocumentMut, AgentEntry) {
        let source = "default_model = \"zam/a\"\n\
                      [providers.\"managed:kimi-code\"]\ntype = \"kimi\"\n\
                      base_url = \"https://api.example.test/coding/v1\"\n\
                      [models.\"kimi-code/a\"]\nprovider = \"managed:kimi-code\"\nmodel = \"a\"\n\
                      [models.\"kimi-code/a\".overrides]\nmax_input_size = 150000\n";
        let mut doc: DocumentMut = source.parse().unwrap();
        let orig = doc["models"]["kimi-code/a"].as_table().unwrap();
        let mut legacy = alias_table(orig, "kimi-code/a");
        legacy[OVERRIDES]["max_input_size"] = toml_edit::value(150000);
        let legacy_sha = sha_of(&legacy);
        doc["models"]
            .as_table_mut()
            .unwrap()
            .insert("zam/a", Item::Table(legacy));
        let entry = AgentEntry {
            enabled: true,
            saved: BTreeMap::from([
                (alias_key("zam/a"), None),
                (DEFAULT_MODEL.to_string(), Some("kimi-code/a".to_string())),
            ]),
            ours: BTreeMap::from([
                (alias_key("zam/a"), legacy_sha),
                (DEFAULT_MODEL.to_string(), "zam/a".to_string()),
            ]),
            ..AgentEntry::default()
        };
        (doc, entry)
    }

    #[test]
    fn plan_migrates_unchanged_legacy_alias_and_reverts() {
        let (doc, entry) = legacy_enabled();
        let change = plan(
            &plan_ctx(),
            Some(&entry),
            Path::new("config.toml"),
            Some(&doc.to_string()),
        )
        .unwrap();
        let mut migrated: DocumentMut = change.text.parse().unwrap();
        assert_eq!(
            migrated["models"]["kimi-code/a"][OVERRIDES]["max_input_size"].as_integer(),
            Some(150000)
        );
        assert!(
            migrated["models"]["zam/a"]
                .get(OVERRIDES)
                .and_then(|o| o.get("max_input_size"))
                .is_none(),
            "{migrated}"
        );
        assert_eq!(migrated[DEFAULT_MODEL].as_str(), Some("zam/a"));

        let mut notes = Vec::new();
        assert!(revert(
            &mut migrated,
            &change.ours,
            &change.saved,
            &mut notes
        ));
        assert!(doc_has_alias(&migrated, "kimi-code/a"));
        assert!(!doc_has_alias(&migrated, "zam/a"));
        assert_eq!(migrated[DEFAULT_MODEL].as_str(), Some("kimi-code/a"));
    }

    #[test]
    fn plan_keeps_user_compaction_threshold() {
        let (mut doc, entry) = legacy_enabled();
        doc["models"]["zam/a"][OVERRIDES]["max_input_size"] = toml_edit::value(120000);
        let change = plan(
            &plan_ctx(),
            Some(&entry),
            Path::new("config.toml"),
            Some(&doc.to_string()),
        )
        .unwrap();
        let migrated: DocumentMut = change.text.parse().unwrap();
        assert_eq!(
            migrated["models"]["zam/a"][OVERRIDES]["max_input_size"].as_integer(),
            Some(120000)
        );
        assert!(
            change.notes.iter().any(|n| n.contains("правки оставлены")),
            "{:?}",
            change.notes
        );
    }

    fn first_enable(doc: &DocumentMut) -> (AgentEntry, String) {
        let change = plan(
            &plan_ctx(),
            None,
            Path::new("config.toml"),
            Some(&doc.to_string()),
        )
        .unwrap();
        let entry = AgentEntry {
            enabled: true,
            saved: change.saved,
            ours: change.ours,
            ..AgentEntry::default()
        };
        (entry, change.text)
    }

    #[test]
    fn plan_keeps_user_provider_and_deleted_alias() {
        let (doc, _) = legacy_enabled();
        let (entry, enabled) = first_enable(&doc);
        let mut edited: DocumentMut = enabled.parse().unwrap();
        edited["providers"]["zam-kimi"]["base_url"] = toml_edit::value("https://user.example/v1");
        let change = plan(
            &plan_ctx(),
            Some(&entry),
            Path::new("config.toml"),
            Some(&edited.to_string()),
        )
        .unwrap();
        let kept: DocumentMut = change.text.parse().unwrap();
        assert_eq!(
            kept["providers"]["zam-kimi"]["base_url"].as_str(),
            Some("https://user.example/v1")
        );
        assert!(
            change.notes.iter().any(|n| n.contains("мимо посредника")),
            "{:?}",
            change.notes
        );

        let mut deleted: DocumentMut = enabled.parse().unwrap();
        deleted["models"].as_table_mut().unwrap().remove("zam/a");
        let change = plan(
            &plan_ctx(),
            Some(&entry),
            Path::new("config.toml"),
            Some(&deleted.to_string()),
        )
        .unwrap();
        let kept: DocumentMut = change.text.parse().unwrap();
        assert!(!doc_has_alias(&kept, "zam/a"));
        assert!(
            change.notes.iter().any(|n| n.contains("не восстанавливаю")),
            "{:?}",
            change.notes
        );
    }

    /// Документ с алиасом подписки `kimi-code/a` и его копией `zam/a` (`extra` — строки в конце
    /// копии): документ и отпечаток копии, как его пишет включение.
    fn with_alias(extra: &str, source_extra: &str) -> (DocumentMut, String) {
        let text = format!(
            "default_model = \"zam/a\"\n\n[providers.\"zam-kimi\"]\ntype = \"kimi\"\n\n\
             [models.\"kimi-code/a\"]\nprovider = \"managed:kimi-code\"\nmodel = \"a\"\n\
             {source_extra}\n[models.\"zam/a\"]\nprovider = \"zam-kimi\"\nmodel = \"a\"\n\
             display_name = \"kimi-code/a (zam)\"\n{extra}"
        );
        let doc: DocumentMut = text.parse().unwrap();
        let src = doc["models"]["kimi-code/a"].as_table().unwrap();
        let our = sha_of(&alias_table(src, "kimi-code/a"));
        (doc, our)
    }

    /// Возврат по ключам: алиас без правок убран, `default_model` на него — алиас подписки,
    /// провайдер убран; изменённый только порогом — порог переходит в алиас подписки.
    #[test]
    fn revert_moves_overrides_and_default_model() {
        let (mut doc, our) =
            with_alias("\n[models.\"zam/a\".overrides]\nmax_input_size = 123\n", "");
        let provider_key = toml_key(&["providers", ZAM_PROVIDER]);
        let ours = BTreeMap::from([
            (alias_key("zam/a"), our),
            (
                provider_key.clone(),
                table_sha(&doc["providers"]["zam-kimi"]),
            ),
        ]);
        let saved = BTreeMap::from([(alias_key("zam/a"), None), (provider_key, None)]);
        let mut notes = Vec::new();
        assert!(revert(&mut doc, &ours, &saved, &mut notes));
        let text = doc.to_string();
        assert!(
            !text.contains("zam/a") && !text.contains("zam-kimi"),
            "{text}"
        );
        assert_eq!(doc["default_model"].as_str(), Some("kimi-code/a"));
        assert_eq!(
            doc["models"]["kimi-code/a"]["overrides"]["max_input_size"].as_integer(),
            Some(123),
            "{text}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n.contains("default_model zam/a → kimi-code/a")),
            "{notes:?}"
        );
    }

    /// Изменённый алиас: у алиаса подписки свои новые `overrides` или правлены другие ключи —
    /// алиас и провайдер остаются (предупреждения), ссылок на убранное нет.
    #[test]
    fn revert_keeps_edited_alias_and_provider() {
        for (extra, source_extra) in [
            (
                "\n[models.\"zam/a\".overrides]\nmax_input_size = 1\n",
                "overrides = { x = 2 }\n",
            ),
            ("max_context_size = 7\n", ""),
        ] {
            let (mut doc, our) = with_alias(extra, "");
            // алиас подписки меняется после включения
            if !source_extra.is_empty() {
                let edited = doc.to_string().replacen(
                    "model = \"a\"\n",
                    &format!("model = \"a\"\n{source_extra}"),
                    1,
                );
                doc = edited.parse().unwrap();
            }
            let provider_key = toml_key(&["providers", ZAM_PROVIDER]);
            let ours = BTreeMap::from([
                (alias_key("zam/a"), our),
                (
                    provider_key.clone(),
                    table_sha(&doc["providers"]["zam-kimi"]),
                ),
            ]);
            let saved = BTreeMap::from([(alias_key("zam/a"), None), (provider_key, None)]);
            let mut notes = Vec::new();
            revert(&mut doc, &ours, &saved, &mut notes);
            let text = doc.to_string();
            assert!(text.contains("[models.\"zam/a\"]"), "{extra}: {text}");
            assert!(text.contains("[providers.\"zam-kimi\"]"), "{extra}: {text}");
            assert_eq!(doc["default_model"].as_str(), Some("zam/a"), "{extra}");
            assert!(
                notes
                    .iter()
                    .any(|n| n.contains("алиас zam/a изменён после включения")),
                "{extra}: {notes:?}"
            );
            assert!(
                notes
                    .iter()
                    .any(|n| n.contains("оставлен — на него ссылается zam/a")),
                "{extra}: {notes:?}"
            );
        }
    }

    /// Рецензия задачи 9, раунд 2 (решение контроллера M9.1): у алиаса подписки после включения
    /// убраны его `overrides` — порог алиаса посредника не переносится (убранное пользователем не
    /// возвращается): алиас остаётся, предупреждение.
    #[test]
    fn revert_keeps_alias_when_source_changed() {
        let (doc, our) = with_alias(
            "\n[models.\"zam/a\".overrides]\nmax_input_size = 1\n",
            "overrides = { max_input_size = 5 }\n",
        );
        let edited = doc
            .to_string()
            .replacen("overrides = { max_input_size = 5 }\n", "", 1);
        let mut doc: DocumentMut = edited.parse().unwrap();
        let provider_key = toml_key(&["providers", ZAM_PROVIDER]);
        let ours = BTreeMap::from([
            (alias_key("zam/a"), our),
            (
                provider_key.clone(),
                table_sha(&doc["providers"]["zam-kimi"]),
            ),
        ]);
        let saved = BTreeMap::from([(alias_key("zam/a"), None), (provider_key, None)]);
        let mut notes = Vec::new();
        revert(&mut doc, &ours, &saved, &mut notes);
        let text = doc.to_string();
        assert!(text.contains("[models.\"zam/a\"]"), "{text}");
        assert!(
            doc["models"]["kimi-code/a"].get("overrides").is_none(),
            "{text}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n.contains("алиас подписки kimi-code/a тоже менялся после включения")),
            "{notes:?}"
        );
    }

    /// Ключ `models."zam/…"` — алиас; прочие пути — нет.
    #[test]
    fn alias_of_keys() {
        assert_eq!(
            alias_of(&alias_key("zam/k3.1")).as_deref(),
            Some("zam/k3.1")
        );
        assert_eq!(alias_of(&toml_key(&["providers", ZAM_PROVIDER])), None);
        assert_eq!(alias_of(DEFAULT_MODEL), None);
    }
}
