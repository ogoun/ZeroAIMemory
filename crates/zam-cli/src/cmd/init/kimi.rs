//! Хуки Kimi Code в пользовательском `config.toml` (`zam init --agent kimi`, M8, решение
//! координатора 4).
//!
//! Kimi Code берёт хуки только из `<KIMI_CODE_HOME>/config.toml` (`[[hooks]]`; по умолчанию
//! `~/.kimi-code`), они общие для всех проектов пользователя. Схема записи у Kimi строгая
//! (`.strict()`): ровно `event`, `matcher?`, `command`, `timeout?` (1–600 с), лишнее поле ломает
//! загрузку всего файла — поэтому:
//! - фрагмент сервера (`kimi_config` ответа `GET /agent-setup`) проверяется до записи
//!   ([`parse_fragment`]): только четыре поля, свои команды `zam hook … --agent kimi`;
//! - сроки записей фрагмента — не ниже таблицы клиента и прежнего срока нашей записи
//!   ([`floor_timeouts`], M8.7): старый сервер не опускает их ниже того, что нужно хукам клиента;
//! - правка — `toml_edit` с сохранением оформления ([`merge`]): наши записи (команда `zam hook
//!   <вид> … --agent kimi`, `zam.exe` и путь к `zam` — тоже, [`is_ours`]) заменяются, чужие
//!   записи и прочие настройки остаются на своих местах и байт в байт; наши записи уже совпадают
//!   с фрагментом — файл не меняется;
//! - запись — копия прежнего файла `config.toml.bak-zam` ([`BACKUP_SUFFIX`]), затем временный
//!   файл и rename ([`write()`]: [`write_copy`] и [`replace`], их же берёт `zam proxy enable`);
//!   копия и временный файл — только новые и с правами прежнего файла
//!   с самого создания (`zam_core::fsx::create_new_like`, `create_copy_like`; 0600 с `api_key`
//!   не становится 0644);
//!   символическая ссылка на `config.toml` — пишется её цель ([`write_target`]); BOM и CRLF файла
//!   сохраняются;
//! - автоподъём сроков хуком `session-start` (M8.9 T12, [`raise_timeouts`]) — то же правило «пола»
//!   (`HookAgent::raise_to`) без фрагмента сервера и только вверх; запись без `timeout` — по
//!   умолчанию Kimi (30 с); запись файла и копия — у хука (`hook::raise`).
use std::path::{Path, PathBuf};

use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value};
use zam_core::agent_hooks::{self, HookAgent, TimeoutNeed};

use super::merge::Raised;

/// Поля записи `[[hooks]]`, которые Kimi Code принимает (схема `.strict()`).
pub const FIELDS: [&str; 4] = ["event", "matcher", "command", "timeout"];
/// Предел `timeout` записи, с (схема Kimi: целое 1–600).
pub const TIMEOUT_RANGE: std::ops::RangeInclusive<i64> = 1..=600;
/// Суффикс копии прежнего `config.toml`.
pub const BACKUP_SUFFIX: &str = ".bak-zam";
/// UTF-8 BOM.
const BOM: &str = "\u{feff}";

/// Наша запись: команда `zam hook <вид> … --agent kimi` (`zam.exe`, путь к `zam`, в кавычках —
/// тоже) — `zam_core::agent_hooks::kimi_hook_kind`, одно распознавание со сверкой сроков и
/// автоподъёмом (M8.9, волна правок стыков, W7.8).
pub fn is_ours(command: &str) -> bool {
    agent_hooks::kimi_hook_kind(command).is_some()
}

/// Запись `[[hooks]]` в сравнимом виде.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
    pub timeout: Option<i64>,
}

impl Hook {
    /// Запись из таблицы TOML (обычной или встроенной): только известные поля нужных типов.
    fn of(get: impl Fn(&str) -> Option<Value>, keys: Vec<String>) -> Result<Hook, String> {
        if let Some(k) = keys.iter().find(|k| !FIELDS.contains(&k.as_str())) {
            return Err(format!("поле «{k}» Kimi Code не принимает"));
        }
        let s = |k: &str| get(k).and_then(|v| v.as_str().map(str::to_string));
        let event = s("event").filter(|e| !e.is_empty()).ok_or("нет event")?;
        let command = s("command")
            .filter(|c| !c.is_empty())
            .ok_or("нет command")?;
        if get("matcher").is_some_and(|v| !v.is_str()) {
            return Err("matcher — не строка".into());
        }
        let timeout = match get("timeout") {
            None => None,
            Some(v) => Some(
                v.as_integer()
                    .filter(|t| TIMEOUT_RANGE.contains(t))
                    .ok_or("timeout — целое 1–600")?,
            ),
        };
        Ok(Hook {
            event,
            matcher: s("matcher"),
            command,
            timeout,
        })
    }

    fn from_table(t: &Table) -> Result<Hook, String> {
        let keys = t.iter().map(|(k, _)| k.to_string()).collect();
        Hook::of(|k| t.get(k).and_then(Item::as_value).cloned(), keys)
    }

    fn from_inline(t: &InlineTable) -> Result<Hook, String> {
        let keys = t.iter().map(|(k, _)| k.to_string()).collect();
        Hook::of(|k| t.get(k).cloned(), keys)
    }

    /// Таблица `[[hooks]]` в порядке полей схемы.
    fn table(&self) -> Table {
        let mut t = Table::new();
        t.insert("event", toml_edit::value(self.event.as_str()));
        if let Some(m) = &self.matcher {
            t.insert("matcher", toml_edit::value(m.as_str()));
        }
        t.insert("command", toml_edit::value(self.command.as_str()));
        if let Some(s) = self.timeout {
            t.insert("timeout", toml_edit::value(s));
        }
        t
    }

    fn inline(&self) -> InlineTable {
        let mut t = InlineTable::new();
        t.insert("event", self.event.as_str().into());
        if let Some(m) = &self.matcher {
            t.insert("matcher", m.as_str().into());
        }
        t.insert("command", self.command.as_str().into());
        if let Some(s) = self.timeout {
            t.insert("timeout", s.into());
        }
        t
    }
}

/// Команда записи фрагмента сервера: голое `zam` первым словом и наша команда ([`is_ours`]).
/// Путь к `zam`/`zam.exe` (в том числе UNC) и кавычки во фрагменте сервера не принимаются: сервер
/// пишет только `zam hook … --agent kimi`, а записи пользователя в файле распознаёт общее
/// распознавание [`is_ours`] (M8.9, доправка волны стыков, m6).
fn fragment_command_ok(command: &str) -> bool {
    command.split_whitespace().next() == Some("zam") && is_ours(command)
}

/// Записи фрагмента сервера (`[[hooks]]`): каждая — только поля [`FIELDS`] и своя команда с голым
/// `zam` ([`fragment_command_ok`]); иначе — ошибка без записи.
pub fn parse_fragment(text: &str) -> Result<Vec<Hook>, String> {
    let doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("фрагмент хуков Kimi — не TOML: {e}"))?;
    let Some(hooks) = doc.get("hooks").and_then(Item::as_array_of_tables) else {
        return Err("во фрагменте хуков Kimi нет [[hooks]]".into());
    };
    let mut out = Vec::new();
    for t in hooks.iter() {
        let h = Hook::from_table(t).map_err(|e| format!("фрагмент хуков Kimi: {e}"))?;
        if !fragment_command_ok(&h.command) {
            return Err(format!(
                "фрагмент хуков Kimi: команда «{}» — не zam hook … --agent kimi",
                h.command
            ));
        }
        out.push(h);
    }
    if out.is_empty() {
        return Err("фрагмент хуков Kimi пуст".into());
    }
    Ok(out)
}

/// Текст `config.toml` с нашими записями `ours` (см. модуль); `existing` — прежний текст
/// (`None` — файла нет). Наши записи уже такие же — прежний текст без изменений. Ошибка —
/// некорректный TOML, `hooks` не массив таблиц или чужая запись, которую не разобрать.
pub fn merge(existing: Option<&str>, ours: &[Hook]) -> Result<String, String> {
    let old = existing.unwrap_or("");
    let (bom, body) = match old.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", old),
    };
    let crlf = body.contains("\r\n");
    let mut doc: DocumentMut = body.parse().map_err(|e| {
        format!("некорректный TOML ({e}) — исправьте файл, zam init его не перезаписывает")
    })?;
    let have = ours_in(&doc)?;
    if have == ours {
        return Ok(old.to_string());
    }
    let command_of = |get: Option<&str>| get.is_some_and(is_ours);
    match doc.get_mut("hooks") {
        Some(Item::Value(Value::Array(a))) => {
            a.retain(|v| {
                !command_of(
                    v.as_inline_table()
                        .and_then(|t| t.get("command"))
                        .and_then(Value::as_str),
                )
            });
            for h in ours {
                a.push(h.inline());
            }
        }
        Some(Item::ArrayOfTables(a)) => {
            a.retain(|t| !command_of(t.get("command").and_then(Item::as_str)));
            for h in ours {
                a.push(spaced(h.table()));
            }
        }
        _ => {
            // пустой файл — первая таблица без пустой строки перед ней
            let empty = body.trim().is_empty();
            let mut a = ArrayOfTables::new();
            for (i, h) in ours.iter().enumerate() {
                a.push(if empty && i == 0 {
                    h.table()
                } else {
                    spaced(h.table())
                });
            }
            doc.insert("hooks", Item::ArrayOfTables(a));
        }
    }
    let mut text = doc.to_string();
    if crlf {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Ok(format!("{bom}{text}"))
}

/// Наши записи `hooks` документа (обычные или встроенные таблицы; неразборные пропускаются);
/// `hooks` не массив таблиц — ошибка.
fn ours_in(doc: &DocumentMut) -> Result<Vec<Hook>, String> {
    Ok(match doc.get("hooks") {
        None => Vec::new(),
        Some(Item::ArrayOfTables(a)) => a
            .iter()
            .filter_map(|t| Hook::from_table(t).ok())
            .filter(|h| is_ours(&h.command))
            .collect(),
        Some(Item::Value(Value::Array(a))) => a
            .iter()
            .filter_map(|v| v.as_inline_table())
            .filter_map(|t| Hook::from_inline(t).ok())
            .filter(|h| is_ours(&h.command))
            .collect(),
        Some(_) => return Err("поле hooks — не массив таблиц".into()),
    })
}

/// Команда нашей записи `zam hook <вид> … --agent kimi` ([`is_ours`]); чужая запись или без вида
/// — `None`.
fn kind_of(command: &str) -> Option<&str> {
    agent_hooks::kimi_hook_kind(command).filter(|k| !k.is_empty())
}

/// Пол сроков наших записей (M8.7, `zam init`; как `merge::floor_timeouts` у Claude Code и
/// Codex): срок каждой записи фрагмента `ours` поднимается до большего из срока таблицы клиента
/// ([`HookAgent::timeout_s`]) и срока нашей записи того же события и команды в прежнем тексте
/// `existing` — только вверх, в пределах схемы Kimi ([`TIMEOUT_RANGE`]); больший срок фрагмента
/// не трогается. Прежний текст битый — пол только по таблице (ошибку скажет [`merge`]).
pub fn floor_timeouts(ours: &mut [Hook], existing: Option<&str>) {
    let kept = existing
        .map(|t| t.strip_prefix(BOM).unwrap_or(t))
        .and_then(|t| t.parse::<DocumentMut>().ok())
        .and_then(|doc| ours_in(&doc).ok())
        .unwrap_or_default();
    for h in ours.iter_mut() {
        let Some(kind) = kind_of(&h.command).map(str::to_string) else {
            continue;
        };
        let user = kept
            .iter()
            .filter(|k| k.event == h.event && kind_of(&k.command) == Some(kind.as_str()))
            .filter_map(|k| k.timeout)
            .max();
        if let Some(t) = table_floor(&h.event, &kind)
            .max(user)
            .and_then(|f| lifted(&h.event, h.timeout, f))
        {
            h.timeout = Some(t);
        }
        // предел агента (как `merge::floor_timeouts`; у Kimi пределов сверх схемы нет)
        let ms = HookAgent::Kimi
            .entry_timeout(&h.event, secs_ms(h.timeout))
            .ms;
        if let Some(TimeoutNeed::Lower(max)) = HookAgent::Kimi.timeout_need(&h.event, &kind, ms) {
            h.timeout = Some(i64::from(max));
        }
    }
}

/// «Пол» срока нашей записи события `event` с командой `kind` — срок таблицы клиента
/// ([`HookAgent::timeout_s`]); пара вне таблицы — `None`.
fn table_floor(event: &str, kind: &str) -> Option<i64> {
    HookAgent::Kimi.timeout_s(event, kind).map(i64::from)
}

/// Срок записи, с → мс: положительное целое; иначе `None`.
fn secs_ms(t: Option<i64>) -> Option<u64> {
    t.filter(|s| *s > 0).map(|s| s as u64 * 1000)
}

/// Только вверх (M8.7, `zam init`): срок записи события `event` — `cur` или умолчание Kimi
/// (`HookAgent::entry_timeout`, M8.9 T12) — ниже `floor`: `floor` в пределах схемы Kimi
/// ([`TIMEOUT_RANGE`]); иначе — `None` (срок остаётся).
fn lifted(event: &str, cur: Option<i64>, floor: i64) -> Option<i64> {
    let t = HookAgent::Kimi.entry_timeout(event, secs_ms(cur));
    let up = !t.known || floor.max(0) as u64 * 1000 > t.ms;
    up.then(|| floor.clamp(*TIMEOUT_RANGE.start(), *TIMEOUT_RANGE.end()))
}

/// Автоподъём сроков (M8.9 T12, хук `session-start`; как `merge::raise_timeouts`): в тексте
/// `config.toml` `old` срок каждой нашей записи `[[hooks]]` ([`is_ours`], вид — [`kind_of`])
/// ниже «пола» таблицы клиента поднимается до «пола» — правило `HookAgent::raise_to`, общее со
/// строкой старых сроков и `zam init`: только вверх и без фрагмента сервера. Запись без
/// `timeout` — по умолчанию Kimi (30 с): ниже «пола» — `timeout` дописывается последним полем
/// записи. Чужие записи, комментарии, порядок и прочие ключи — как были (`toml_edit`;
/// оформление значения срока — тоже); BOM и CRLF сохраняются. Итог — новый текст и поднятые
/// сроки; поднимать нечего — `None`. Некорректный TOML или `hooks` не массив таблиц — ошибка.
pub fn raise_timeouts(old: &str) -> Result<Option<(String, Vec<Raised>)>, String> {
    let (bom, body) = match old.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", old),
    };
    let crlf = body.contains("\r\n");
    let mut doc: DocumentMut = body
        .parse()
        .map_err(|e| format!("некорректный TOML ({e})"))?;
    let mut raised = Vec::new();
    // наша запись: событие, команда и срок (число, мс; нет поля или не число — `None`) → до
    // какого срока поднять
    let mut need = |event: Option<&str>, command: Option<&str>, cur: Option<&Value>| {
        let (event, kind) = (event?, kind_of(command?)?);
        let ms = cur.and_then(value_ms);
        let to = HookAgent::Kimi.raise_to(event, kind, ms)?;
        raised.push(Raised::new(HookAgent::Kimi, event, kind, ms, to));
        Some(i64::from(to))
    };
    // новое значение срока с прежним оформлением
    let set = |v: &mut Value, t: i64| {
        let decor = v.decor().clone();
        *v = Value::from(t);
        *v.decor_mut() = decor;
    };
    match doc.get_mut("hooks") {
        None => {}
        Some(Item::ArrayOfTables(a)) => {
            for t in a.iter_mut() {
                let event = t.get("event").and_then(Item::as_str).map(str::to_string);
                let command = t.get("command").and_then(Item::as_str).map(str::to_string);
                let cur = t.get("timeout").and_then(Item::as_value);
                let Some(to) = need(event.as_deref(), command.as_deref(), cur) else {
                    continue;
                };
                match t.get_mut("timeout").and_then(Item::as_value_mut) {
                    Some(v) => set(v, to),
                    None => {
                        t.insert("timeout", toml_edit::value(to));
                    }
                }
            }
        }
        Some(Item::Value(Value::Array(a))) => {
            for v in a.iter_mut() {
                let Some(t) = v.as_inline_table_mut() else {
                    continue;
                };
                let event = t.get("event").and_then(Value::as_str).map(str::to_string);
                let command = t.get("command").and_then(Value::as_str).map(str::to_string);
                let Some(to) = need(event.as_deref(), command.as_deref(), t.get("timeout")) else {
                    continue;
                };
                match t.get_mut("timeout") {
                    Some(v) => set(v, to),
                    None => {
                        // пробел перед `}` — после нового последнего поля, а не перед запятой
                        let tail = t.iter_mut().last().and_then(|(_, v)| {
                            let s = v.decor().suffix().cloned();
                            v.decor_mut().set_suffix("");
                            s
                        });
                        t.insert("timeout", to.into());
                        if let (Some(s), Some(v)) = (tail, t.get_mut("timeout")) {
                            v.decor_mut().set_suffix(s);
                        }
                    }
                }
            }
        }
        Some(_) => return Err("поле hooks — не массив таблиц".into()),
    }
    if raised.is_empty() {
        return Ok(None);
    }
    Ok(Some((super::merge::toml_join(bom, &doc, crlf), raised)))
}

/// Срок записи TOML, мс: положительное число (целое или дробное, как у сверки сроков
/// `hook::agent_timeout`); иначе `None` — по умолчанию Kimi.
fn value_ms(v: &Value) -> Option<u64> {
    v.as_integer()
        .map(|i| i as f64)
        .or_else(|| v.as_float())
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| (s * 1000.0).round() as u64)
}

/// Таблица с пустой строкой перед заголовком (как записи `[[hooks]]` в примерах Kimi).
fn spaced(mut t: Table) -> Table {
    t.decor_mut().set_prefix("\n");
    t
}

/// Путь копии прежнего файла: `<файл>.bak-zam`.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(BACKUP_SUFFIX);
    PathBuf::from(s)
}

/// Куда на самом деле пишется `config.toml` `path` (M8.9 T12, раунд правок 1, I1): символическая
/// ссылка на сам файл (общий конфиг в репозитории настроек) — её цель, ссылка остаётся ссылкой;
/// висячая ссылка — ошибка, а не замена ссылки обычным файлом; иначе — сам путь.
pub fn write_target(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("висячая символическая ссылка {} ({e})", path.display()),
            )
        }),
        _ => Ok(path.to_path_buf()),
    }
}

/// Имя временного файла `zam init` рядом с `config.toml`: `<base>.<pid>.<нс>.tmp` — у каждого
/// запуска своё (создаётся только новым).
fn tmp_name(base: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!("{base}.{}.{nanos}.tmp", std::process::id())
}

/// Имя файла `path` для временных имён (не UTF-8 — `file`).
fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
}

/// Запись `config.toml` (`zam init`): был файл — сначала его копия ([`backup_path`],
/// [`write_copy`]); затем замена файла ([`replace`]). Каталог создаётся.
pub fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let target = write_target(path)?;
    if let Some(m) = std::fs::metadata(&target).ok().filter(|m| m.is_file()) {
        let old = std::fs::read(&target)?;
        write_copy(&backup_path(path), &old, Some(&m))?;
    }
    replace(path, text.as_bytes())
}

/// Копия `bak` прежнего содержимого `old` файла с метаданными `meta` (общая с `zam proxy
/// enable`, своя копия `.zam-proxy.bak` **[решение контроллера M9.1]**): своим временным файлом
/// `.<имя копии>.zam-init.<pid>.<нс>.tmp` рядом и rename — копия не пишется по ссылке, лежащей на
/// её месте. Временный файл — только новый и с правами прежнего файла с самого создания, до
/// записи содержимого (`zam_core::fsx::write_copy_like`; M8.9, волна правок стыков, W3): копия
/// файла 0600 с `api_key` — тоже 0600, а не 0644 по umask; на Windows атрибут «только чтение» на
/// копию не переносится — следующая копия её заменит (доправка, m8).
pub fn write_copy(bak: &Path, old: &[u8], meta: Option<&std::fs::Metadata>) -> std::io::Result<()> {
    let dir = bak.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(tmp_name(&format!(".{}.zam-init", file_name(bak))));
    zam_core::fsx::write_copy_like(&tmp, old, meta)
        .and_then(|()| std::fs::rename(&tmp, bak))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// Замена файла `path` байтами `bytes` без копии (общая часть [`write()`] и `zam proxy
/// enable|disable` **[решение контроллера M9.1]**): временный файл `.<имя>.zam-init.<pid>.<нс>.tmp`
/// рядом с целью ([`write_target`]: ссылка на файл — в её цель) — только новый и с правами
/// прежнего файла с самого создания (`zam_core::fsx::write_new_like`) — и rename
/// (`zam_core::fsx::rename_over`: файл «только для чтения» заменяется и на Windows, атрибут
/// остаётся; 3 попытки через 50 мс: файл бывает занят агентом, антивирусом или редактором), не
/// вышло — запись поверх. Каталог цели создаётся.
pub fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = write_target(path)?;
    let dir = target.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let meta = std::fs::metadata(&target).ok().filter(|m| m.is_file());
    let tmp = dir.join(tmp_name(&format!(".{}.zam-init", file_name(path))));
    zam_core::fsx::write_new_like(&tmp, bytes, meta.as_ref())?;
    for attempt in 0..3 {
        if zam_core::fsx::rename_over(&tmp, &target).is_ok() {
            return Ok(());
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&target, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAGMENT: &str = "[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 2\n\n[[hooks]]\nevent = \"PreToolUse\"\nmatcher = \"^(Write|Edit|Bash|Read|Grep|Glob|Agent|Task)$\"\ncommand = \"zam hook pre-tool --agent kimi\"\ntimeout = 1\n";

    #[test]
    fn ours_by_command() {
        assert!(is_ours("zam hook prompt --agent kimi"));
        assert!(is_ours("  zam hook checkpoint --agent kimi"));
        assert!(!is_ours("zam hook prompt --agent codex"));
        assert!(!is_ours("my-lint --agent kimi"));
        assert!(!is_ours("zam guide --agent kimi"));
        // W7.8: `zam.exe`, путь и кавычки — как у сверки сроков хуком
        assert!(is_ours("zam.exe hook prompt --agent kimi"));
        assert!(is_ours(
            r#""C:\Program Files\zam\zam.exe" hook stop --agent kimi"#
        ));
        assert!(is_ours("/usr/local/bin/zam hook prompt --agent kimi"));
        assert_eq!(
            kind_of(r#""C:\Program Files\zam\zam.exe" hook stop --agent kimi"#),
            Some("stop")
        );
    }

    #[test]
    fn fragment_is_validated() {
        let h = parse_fragment(FRAGMENT).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(
            h[1].matcher.as_deref(),
            Some("^(Write|Edit|Bash|Read|Grep|Glob|Agent|Task)$")
        );
        for bad in [
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ncwd = \"/x\"\n",
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"rm -rf ~\"\n",
            // m6: во фрагменте сервера — только голое `zam`, без пути и кавычек
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"zam.exe hook checkpoint --agent kimi\"\n",
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"/opt/x/zam hook checkpoint --agent kimi\"\n",
            r#"[[hooks]]
event = "Stop"
command = '\\srv\share\zam.exe hook checkpoint --agent kimi'
"#,
            r#"[[hooks]]
event = "Stop"
command = '"C:\zam\zam.exe" hook checkpoint --agent kimi'
"#,
            "[[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 0\n",
            "[[hooks]]\nevent = \"Stop\"\n",
            "hooks = 1\n",
            "x = [",
        ] {
            assert!(parse_fragment(bad).is_err(), "{bad}");
        }
    }

    /// M8.4 §3: хук запроса со сроком 330 с (M8.9 T11; в пределах схемы Kimi 1–600) заменяет
    /// прежнюю нашу запись со сроком 2 с; чужой хук того же события остаётся.
    #[test]
    fn prompt_hook_timeout_upgraded() {
        let ours = parse_fragment(
            "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"zam hook prompt --agent kimi\"\n\
             timeout = 330\n",
        )
        .unwrap();
        assert_eq!(ours[0].timeout, Some(330));
        let old = "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"my-guard\"\ntimeout = 5\n\n\
                   [[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"zam hook prompt --agent kimi\"\n\
                   timeout = 2\n";
        let new = merge(Some(old), &ours).unwrap();
        let doc: toml::Table = toml::from_str(&new).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        let t: Vec<(&str, i64)> = hooks
            .iter()
            .map(|h| {
                (
                    h["command"].as_str().unwrap(),
                    h["timeout"].as_integer().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            t,
            [("my-guard", 5), ("zam hook prompt --agent kimi", 330)],
            "{new}"
        );
    }

    /// Чужие записи и настройки целы и на своих местах, наши — заменены; повтор — без изменений.
    #[test]
    fn merge_keeps_foreign_and_is_idempotent() {
        let ours = parse_fragment(FRAGMENT).unwrap();
        let old = "# мои настройки\ndefault_model = \"k3\"  # модель\n\n[[hooks]]\nevent = \"PreToolUse\"\nmatcher = \"Bash\"\ncommand = \"my-guard\"\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 9\n\n[ui]\ntheme = \"dark\"\n";
        let new = merge(Some(old), &ours).unwrap();
        assert!(
            new.starts_with("# мои настройки\ndefault_model = \"k3\"  # модель\n"),
            "{new}"
        );
        assert!(new.contains("command = \"my-guard\""), "{new}");
        assert!(new.contains("[ui]\ntheme = \"dark\"\n"), "{new}");
        assert!(
            !new.contains("timeout = 9"),
            "прежняя наша запись заменена: {new}"
        );
        let doc: toml::Table = toml::from_str(&new).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 3, "{new}");
        assert_eq!(hooks[0]["command"].as_str(), Some("my-guard"));
        assert_eq!(
            hooks[1]["command"].as_str(),
            Some("zam hook session-start --agent kimi")
        );
        for h in hooks {
            for k in h.as_table().unwrap().keys() {
                assert!(FIELDS.contains(&k.as_str()), "{k}");
            }
        }
        assert_eq!(
            merge(Some(&new), &ours).unwrap(),
            new,
            "повтор ничего не меняет"
        );
        // нет файла — только наши записи
        let fresh = merge(None, &ours).unwrap();
        let doc: toml::Table = toml::from_str(&fresh).unwrap();
        assert_eq!(doc["hooks"].as_array().unwrap().len(), 2, "{fresh}");
        assert_eq!(merge(Some(&fresh), &ours).unwrap(), fresh);
    }

    /// Встроенный массив `hooks = [{…}]`, BOM и CRLF; битый TOML и `hooks` не массив — ошибка.
    #[test]
    fn merge_inline_bom_crlf_and_errors() {
        let ours = parse_fragment(FRAGMENT).unwrap();
        let old = "\u{feff}hooks = [{ event = \"Stop\", command = \"zam hook checkpoint --agent kimi\" }, { event = \"Stop\", command = \"notify\" }]\r\nx = 1\r\n";
        let new = merge(Some(old), &ours).unwrap();
        assert!(new.starts_with('\u{feff}'), "{new:?}");
        assert!(
            !new.replace("\r\n", "").contains('\n'),
            "CRLF файла: {new:?}"
        );
        let doc: toml::Table = toml::from_str(new.trim_start_matches('\u{feff}')).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 3, "{new}");
        assert_eq!(hooks[0]["command"].as_str(), Some("notify"));
        assert_eq!(doc["x"].as_integer(), Some(1));
        assert_eq!(merge(Some(&new), &ours).unwrap(), new);
        assert!(merge(Some("x = ["), &ours).is_err());
        assert!(merge(Some("hooks = 1\n"), &ours).is_err());
    }

    /// Оформление: записи `[[hooks]]` через пустую строку; новые — сразу после прежних записей
    /// `hooks`, раньше следующих таблиц файла.
    #[test]
    fn merge_layout() {
        let ours = parse_fragment(FRAGMENT).unwrap();
        let ours_text = "[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 2\n\n[[hooks]]\nevent = \"PreToolUse\"\nmatcher = \"^(Write|Edit|Bash|Read|Grep|Glob|Agent|Task)$\"\ncommand = \"zam hook pre-tool --agent kimi\"\ntimeout = 1\n";
        assert_eq!(merge(None, &ours).unwrap(), ours_text);
        let old = "x = 1\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"my\"\n\n[ui]\nt = 1\n";
        assert_eq!(
            merge(Some(old), &ours).unwrap(),
            format!(
                "x = 1\n\n[[hooks]]\nevent = \"Stop\"\ncommand = \"my\"\n\n{ours_text}\n[ui]\nt = 1\n"
            )
        );
    }

    /// Фрагмент старого сервера (старт 2 с, `pre-tool` 1 с) — сроки таблицы клиента (60 и 30,
    /// M8.9 T10); больший срок нашей записи в файле (пользователя) сохраняется, меньший —
    /// поднимается; чужая запись того же события не влияет и не меняется; больший срок фрагмента
    /// не трогается; повтор ничего не меняет; итог — целое в схеме Kimi (1–600).
    #[test]
    fn floor_raises_old_fragment_keeps_user_and_foreign() {
        let old_server = "[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 2\n\n\
                          [[hooks]]\nevent = \"PreToolUse\"\nmatcher = \"^(Write|Edit|Bash)$\"\ncommand = \"zam hook pre-tool --agent kimi\"\ntimeout = 1\n\n\
                          [[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 2\n\n\
                          [[hooks]]\nevent = \"PostToolUseFailure\"\nmatcher = \"^Bash$\"\ncommand = \"zam hook post-tool --agent kimi\"\ntimeout = 2\n";
        let timeouts = |hooks: &[Hook]| -> Vec<(String, Option<i64>)> {
            hooks.iter().map(|h| (h.event.clone(), h.timeout)).collect()
        };
        // нет файла — таблица
        let mut ours = parse_fragment(old_server).unwrap();
        floor_timeouts(&mut ours, None);
        assert_eq!(
            timeouts(&ours),
            [
                ("SessionStart".to_string(), Some(60)),
                ("PreToolUse".to_string(), Some(30)),
                ("Stop".to_string(), Some(60)),
                ("PostToolUseFailure".to_string(), Some(30)),
            ]
        );
        assert!(
            ours.iter()
                .all(|h| h.timeout.is_some_and(|t| TIMEOUT_RANGE.contains(&t)))
        );
        // файл: наш старт 90 (пользователь), наш Stop 3, чужой Stop 300
        let file = "default_model = \"k3\"\n\n[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 90\n\n\
                    [[hooks]]\nevent = \"Stop\"\ncommand = \"zam hook checkpoint --agent kimi\"\ntimeout = 3\n\n\
                    [[hooks]]\nevent = \"Stop\"\ncommand = \"notify\"\ntimeout = 300\n";
        let mut ours = parse_fragment(old_server).unwrap();
        floor_timeouts(&mut ours, Some(file));
        assert_eq!(ours[0].timeout, Some(90), "больший срок пользователя");
        assert_eq!(ours[2].timeout, Some(60), "меньший — до таблицы");
        let new = merge(Some(file), &ours).unwrap();
        let doc: toml::Table = toml::from_str(&new).unwrap();
        let hooks = doc["hooks"].as_array().unwrap();
        let notify = hooks
            .iter()
            .find(|h| h["command"].as_str() == Some("notify"))
            .unwrap();
        assert_eq!(notify["timeout"].as_integer(), Some(300), "{new}");
        // повтор: пол по записанному файлу — те же сроки, файл не меняется
        let mut again = parse_fragment(old_server).unwrap();
        floor_timeouts(&mut again, Some(&new));
        assert_eq!(again, ours);
        assert_eq!(merge(Some(&new), &again).unwrap(), new);
        // больший срок фрагмента (новый сервер) — как есть; битый файл — пол по таблице
        let mut newer = parse_fragment(
            "[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 120\n",
        )
        .unwrap();
        floor_timeouts(&mut newer, Some("x = ["));
        assert_eq!(newer[0].timeout, Some(120));
    }

    #[test]
    fn backup_next_to_file() {
        assert_eq!(
            backup_path(Path::new("/h/.kimi-code/config.toml")),
            PathBuf::from("/h/.kimi-code/config.toml.bak-zam")
        );
    }
}
