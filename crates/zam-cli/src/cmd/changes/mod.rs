//! Буфер изменений (M8.5 §3 п. 6, просьба владельца 2026-11-30): по ходу работы агент пишет в
//! память запись `changelog` (вид, что и зачем, `refs.files`) и не открывает CHANGELOG.md и
//! документы; в ключевой точке (выпуск, слияние ветки, конец этапа, просьба человека) одна
//! команда собирает раздел журнала изменений из записей памяти и выдаёт долг документации. Образцы
//! — Changesets (`changeset version`), towncrier (news fragments), git-cliff.
//!
//! `zam changes flush [--since <выпуск|тег|дата|all>] [--write [ФАЙЛ]] [--all-entries]
//! [--no-docs | --all-docs] [--solution GUID] [--json]`:
//! - **Буфер** — живые записи `changelog` решения с точки `--since` ([`resolve_since`]): по
//!   умолчанию — с последнего релиза решения (запись `release` с самым поздним временем создания,
//!   граница — как у `zam release compare`: записи строго после неё), релизов нет — весь журнал;
//!   `--since` — версия релиза (`data.version`), его `git_tag` или id, git-тег проекта (дата
//!   создания тега), дата `YYYY-MM-DD` / момент RFC 3339 (включительно) или `all`. Записи, метка
//!   которых уже есть в журнале изменений ([`render::written_ids`]), в раздел не идут
//!   (`--all-entries` — показать и их; `--write` их всё равно не дублирует).
//! - **Раздел** ([`render`]) — Keep a Changelog, текст записей дословно, без модели; без
//!   `--write` — Markdown в stdout, с `--write` — вставка в `## [Unreleased]` файла (по умолчанию
//!   журнал проекта — см. ниже; путь — от текущего каталога), в stdout — итог одной строкой.
//! - **Журнал изменений** ([`changelog_path`], M8.10 §17.6в п. 3): путь `--write <файл>` внутри
//!   корня запоминается в `.zeroaimemory/config.toml` проекта (`[changes] file`, от корня,
//!   [`remember_file`]); без пути — запомненный журнал, иначе `CHANGELOG.md` корня. По нему же
//!   сверяет метки строка дайджеста ([`note`]). Путь журнала не из явного `--write <файл>` (и
//!   запомненный, и `CHANGELOG.md` по умолчанию) — только внутри корня; проверка одна для чтения
//!   и записи ([`inside_root`], [`in_root`]; раунд правок 1, проверки 2–3): `..`, абсолютный вне
//!   корня, на Windows `\x` и `C:x`, сетевой путь и путь устройства (отвергаются до обращения к
//!   файловой системе), ссылка или точка соединения наружу, висячая ссылка. Такой путь не
//!   берётся: `flush` без явного `--write <файл>` — отказ, код 6, хуки — как без журнала. Явный
//!   `--write <файл>` внутри корня по тексту проверяется так же (ссылка наружу — отказ, код 6),
//!   вне корня по тексту — пишется куда указан ([`journal`], проверка 3, M1).
//! - **Долг документации** ([`docs`]) — раздел «Документы к пересмотру» (`--no-docs` — без него,
//!   `--all-docs` — и по документам-записям: планам, журналам этапов, ADR).
//!
//! Сервер не меняется: хватает ленты записей `GET /spaces/{guid}/entries` (`kind`, `since`) и
//! индекса ссылок `GET /file-refs`; признака `/health.features` нет **[решение исполнителя
//! M8.5]**. Имя команды — `zam changes flush` (как в спецификации) **[решение исполнителя M8.5]**.
//!
//! Напоминание у ключевой точки в дайджесте старта сессии — [`note`].
pub mod docs;
pub mod note;
pub mod render;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{Ctx, agent_time, emit, emit_json, home_dir, hook, list_entries, solution_guid};
use crate::client::{CliError, Client, read_json};
use render::{Item, Section};

/// Имя журнала изменений в корне проекта.
pub const CHANGELOG_FILE: &str = "CHANGELOG.md";
/// Предел журнала изменений при сверке меток, байт.
pub const CHANGELOG_MAX: u64 = 32 * 1024 * 1024;
/// Документов в тексте долга документации; остальные — числом (`--json` — все).
const DOCS_SHOWN: usize = 60;
/// Причин у документа в тексте.
const REASONS_SHOWN: usize = 4;
/// Записей у причины в тексте.
const ENTRIES_SHOWN: usize = 3;

/// Параметры `zam changes flush`.
pub struct Flush<'a> {
    pub since: Option<&'a str>,
    /// `Some(None)` — `--write` без пути (журнал в корне проекта).
    pub write: Option<Option<&'a Path>>,
    pub all_entries: bool,
    pub no_docs: bool,
    /// Долг документации — и по документам-записям ([`docs::is_record`]).
    pub all_docs: bool,
    pub solution: Option<&'a str>,
}

/// Точка отсчёта буфера.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Since {
    /// `release` | `tag` | `date` | `all`.
    pub by: &'static str,
    /// Версия, тег или дата как задана; у `all` — пусто.
    pub label: String,
    /// Момент RFC 3339 или `None` — с начала журнала.
    pub at: Option<String>,
    /// Только записи строго позже `at` (граница — запись релиза).
    pub strict: bool,
}

impl Since {
    pub fn all() -> Since {
        Since {
            by: "all",
            label: String::new(),
            at: None,
            strict: false,
        }
    }

    /// Точка — релиз `e` (запись журнала `release`).
    pub fn of_release(e: &Value) -> Since {
        Since {
            by: "release",
            label: e["data"]["version"].as_str().unwrap_or("?").to_string(),
            at: e["created_at"].as_str().map(str::to_string),
            strict: true,
        }
    }

    /// «с выпуска X (время)», «с тега T (время)», «с D», «с начала журнала».
    pub fn text(&self) -> String {
        let at = self.at.as_deref().map(agent_time).unwrap_or_default();
        match self.by {
            "release" => format!("с выпуска {} ({at})", self.label),
            "tag" => format!("с тега {} ({at})", self.label),
            "date" => format!("с {}", self.label),
            _ => "с начала журнала".to_string(),
        }
    }

    fn json(&self) -> Value {
        json!({"by": self.by, "label": self.label, "at": self.at})
    }
}

/// Дата `YYYY-MM-DD` или момент RFC 3339.
fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    let day = b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        });
    day || zam_core::time::unix_secs(s).is_some()
}

/// Последний релиз решения по времени создания (`GET …/entries?kind=release&limit=1`: лента —
/// новые созданные первыми).
pub fn latest_release(client: &Client, guid: &str) -> Result<Option<Value>, CliError> {
    let v = read_json(client.get(
        &format!("/spaces/{guid}/entries"),
        &[("kind", "release"), ("limit", "1")],
    )?)?;
    Ok(v["items"].as_array().and_then(|a| a.first()).cloned())
}

/// Время создания git-тега `tag` проекта `root` (аннотированного — дата тега, лёгкого — коммита),
/// RFC 3339 UTC; нет тега или git — `None`.
fn git_tag_time(root: &Path, tag: &str) -> Option<String> {
    let out = super::code::scan::git_run(
        root,
        &[
            "for-each-ref",
            "--format=%(creatordate:unix)",
            &format!("refs/tags/{tag}"),
        ],
    )
    .ok()?;
    let secs: i64 = String::from_utf8_lossy(&out)
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()?;
    Some(zam_core::time::rfc3339_from_secs(secs))
}

/// Точка `--since` (см. модуль).
pub fn resolve_since(
    ctx: &Ctx,
    guid: &str,
    root: &Path,
    raw: Option<&str>,
) -> Result<Since, CliError> {
    let raw = raw.map(str::trim).filter(|s| !s.is_empty());
    let Some(raw) = raw else {
        return Ok(
            latest_release(&ctx.client, guid)?.map_or_else(Since::all, |e| Since::of_release(&e))
        );
    };
    if raw.eq_ignore_ascii_case("all") {
        return Ok(Since::all());
    }
    if is_date(raw) {
        return Ok(Since {
            by: "date",
            label: raw.to_string(),
            at: Some(raw.to_string()),
            strict: false,
        });
    }
    let releases = list_entries(ctx, guid, &[("kind", "release")], None, true)?;
    let found = releases["items"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["data"]["version"] == raw || e["data"]["git_tag"] == raw || e["id"] == raw);
    if let Some(e) = found {
        return Ok(Since::of_release(e));
    }
    if !raw.starts_with('-')
        && let Some(at) = git_tag_time(root, raw)
    {
        return Ok(Since {
            by: "tag",
            label: raw.to_string(),
            at: Some(at),
            strict: false,
        });
    }
    Err(CliError::input(format!(
        "--since «{raw}»: не версия релиза решения, не git-тег и не дата (YYYY-MM-DD, RFC 3339); \
         с начала журнала — --since all"
    )))
}

/// Живые записи буфера по возрастанию времени: строго после точки у релиза, без замещённых и
/// отозванных.
pub fn live_after(items: &[Value], since: &Since) -> Vec<Value> {
    let mut out: Vec<Value> = items
        .iter()
        .filter(|e| !matches!(e["status"].as_str(), Some("superseded" | "retracted")))
        .filter(|e| e["deleted_at"].is_null())
        .filter(|e| match (&since.at, since.strict) {
            (Some(at), true) => e["created_at"].as_str().is_some_and(|c| c > at.as_str()),
            _ => true,
        })
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        (a["created_at"].as_str(), a["id"].as_str())
            .cmp(&(b["created_at"].as_str(), b["id"].as_str()))
    });
    out
}

/// Строка раздела записи `e`.
pub fn item_of(e: &Value) -> Item {
    let id = e["id"].as_str().unwrap_or("?");
    Item {
        id: id.to_string(),
        section: Section::of_kind(e["data"]["kind"].as_str().unwrap_or("other")),
        line: render::item_line(
            e["title"].as_str().unwrap_or(""),
            e["body"].as_str().unwrap_or(""),
            id,
        ),
    }
}

/// Текст журнала изменений `path` (нет файла — `None`; больше [`CHANGELOG_MAX`] — ошибка).
fn read_changelog(path: &Path) -> Result<Option<String>, CliError> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > CHANGELOG_MAX => {
            return Err(CliError::config(format!(
                "{}: больше {} МиБ",
                path.display(),
                CHANGELOG_MAX / 1024 / 1024
            )));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(CliError::config(format!("{}: {e}", path.display()))),
    }
    let bytes = std::fs::read(path)
        .map_err(|e| CliError::config(format!("чтение {}: {e}", path.display())))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| CliError::input(format!("{}: не UTF-8", path.display())))
}

/// Файл настроек проекта (от корня), где [`remember_file`] хранит путь журнала изменений.
const PROJECT_CONFIG: &str = ".zeroaimemory/config.toml";
/// Таблица пути журнала изменений в [`PROJECT_CONFIG`].
const CONFIG_TABLE: &str = "changes";
/// Ключ пути журнала изменений (от корня, `/`) в таблице [`CONFIG_TABLE`].
const CONFIG_KEY: &str = "file";
/// Предел [`PROJECT_CONFIG`] при чтении пути, байт (как у настроек хуков).
const PROJECT_CONFIG_MAX: u64 = 1024 * 1024;

/// Запомненный путь журнала изменений проекта `root` — `[changes] file` в
/// `.zeroaimemory/config.toml` (от корня; M8.10 §17.6в п. 3, пишет [`remember_file`]): `Ok` —
/// путь от корня (`/`), `Err` — значение как есть, если оно ведёт вне проекта ([`inside_root`]).
/// Нет файла, таблицы, ключа, значение пустое или файл не разобран — `None`.
pub fn remembered_file(root: &Path) -> Option<Result<String, String>> {
    let raw = remembered_raw(root)?;
    Some(inside_root(root, &raw).ok_or(raw))
}

/// Значение `[changes] file` как записано (без пробелов по краям); см. [`remembered_file`].
fn remembered_raw(root: &Path) -> Option<String> {
    let path = in_root(root, PROJECT_CONFIG)?;
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > PROJECT_CONFIG_MAX {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let t: toml::Table = text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .parse()
        .ok()?;
    let f = t.get(CONFIG_TABLE)?.get(CONFIG_KEY)?.as_str()?.trim();
    (!f.is_empty()).then(|| f.to_string())
}

/// Журнал изменений проекта `root` для сверки меток (M8.10 §17.6в п. 3): запомненный путь
/// ([`remembered_file`]), иначе `CHANGELOG.md` корня, если он есть и внутри проекта ([`in_root`]:
/// ссылка наружу или висячая — как будто файла нет; проверка 3, G2); ни того, ни другого — `None`.
/// Запомненный путь вне проекта — как будто ключа нет (хук молчит об ошибке настройки; `flush`
/// отказывает сам, [`check_journal`]).
pub fn changelog_path(root: &Path) -> Option<PathBuf> {
    if let Some(Ok(rel)) = remembered_file(root) {
        return Some(root.join(rel));
    }
    let p = root.join(CHANGELOG_FILE);
    (std::fs::symlink_metadata(&p).is_ok()
        && in_root(root, CHANGELOG_FILE).is_some()
        && p.is_file())
    .then_some(p)
}

/// Путь журнала изменений `raw` из настроек от корня `root` (`/`) — внутри проекта, иначе `None`
/// (M8.10 §17.6в п. 3; раунд правок 1, проверки 2–3). Сначала по тексту, без обращения к
/// файловой системе: относительный — только имена ([`is_inside`]); абсолютный — по частям под
/// заданным корнем ([`under`]), затем по диску. Так сетевой путь
/// (`\\host\share\x`, `//host/share/x`, `\\?\UNC\…`), путь устройства (`\\.\…`), `\x` и `C:x`
/// отвергаются до `canonicalize` (проверка 3, G1: иначе SMB-сессия с NTLM-ответом пользователя
/// прямо из хука старта сессии). Затем по диску — [`in_root`].
fn inside_root(root: &Path, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if has_device_name(raw) {
        return None;
    }
    let p = Path::new(raw);
    let prefixed = matches!(p.components().next(), Some(std::path::Component::Prefix(_)));
    let rel = if prefixed || p.has_root() || raw.starts_with(['/', '\\']) {
        if !p.is_absolute() {
            // Windows: `\x` и `/x` — от корня текущего диска, `C:x` — от его текущего каталога
            return None;
        }
        let rest = under(p, root)?;
        rest.to_string_lossy().replace('\\', "/")
    } else {
        raw.replace('\\', "/").trim_start_matches("./").to_string()
    };
    (is_inside(&rel) && in_root(root, &rel).is_some()).then_some(rel)
}

/// Зарезервированное имя устройства Windows в любой части пути. Проверяется на всех ОС: проект и
/// его настройки могут быть перенесены на Windows, а `canonicalize` такого имени обращается к
/// устройству ещё до проверки результата.
fn has_device_name(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|part| {
        let part = part.trim_end_matches([' ', '.']);
        let stem = part.split(['.', ':']).next().unwrap_or_default();
        matches!(
            stem.to_ascii_uppercase().as_str(),
            "CON" | "PRN" | "AUX" | "NUL"
        ) || (stem.len() == 4
            && (stem.as_bytes()[..3].eq_ignore_ascii_case(b"COM")
                || stem.as_bytes()[..3].eq_ignore_ascii_case(b"LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
    })
}

/// Остаток пути `p` под `base` — по частям, без обращения к файловой системе (проверка 3, G1):
/// диск `C:` и `\\?\C:` — одно, на Windows буквы и имена — без учёта регистра. Не под `base` —
/// `None`; сам `base` — пустой остаток.
fn under(p: &Path, base: &Path) -> Option<PathBuf> {
    let mut parts = p.components();
    base.components()
        .all(|b| parts.next().is_some_and(|c| same_part(c, b)))
        .then(|| parts.as_path().to_path_buf())
}

/// Одна и та же часть пути для [`under`].
fn same_part(a: std::path::Component, b: std::path::Component) -> bool {
    use std::path::{Component as C, Prefix as P};
    match (a, b) {
        (C::Prefix(x), C::Prefix(y)) => match (x.kind(), y.kind()) {
            (P::Disk(d) | P::VerbatimDisk(d), P::Disk(e) | P::VerbatimDisk(e)) => {
                d.eq_ignore_ascii_case(&e)
            }
            _ => x.as_os_str().eq_ignore_ascii_case(y.as_os_str()),
        },
        (C::Normal(x), C::Normal(y)) if cfg!(windows) => {
            x.to_string_lossy().to_lowercase() == y.to_string_lossy().to_lowercase()
        }
        _ => a == b,
    }
}

/// Предел переходов по ссылкам на пути журнала изменений (как `MAXSYMLINKS` в Linux).
const LINK_HOPS: usize = 40;

#[cfg(test)]
thread_local! {
    /// Проверок по диску ([`in_root`]) в потоке: тест G1 — сетевой путь отвергается до них.
    static DISK_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Канонический корень с учётом обращения к диску для теста сетевых путей.
fn canonical_root(root: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    DISK_CHECKS.set(DISK_CHECKS.get() + 1);
    std::fs::canonicalize(root).ok()
}

/// Где на диске журнал изменений `rel` проекта `root` (`rel` — только имена, [`is_inside`]) —
/// одна точка проверки для сверки меток и записи журнала (проверка 3, G1–G3):
/// - ссылки и точки соединения по пути проходятся вручную ([`walk_in_root`]): цель вне корня
///   (наружу, сетевой путь, путь устройства) отвергается до обращения к ней;
/// - затем `init::resolve_in_root`: висячая ссылка — отказ (запись заменила бы ссылку или ушла
///   бы в её цель), итог сверяется с каноническим корнем.
///
/// `Some` — путь записи: у ссылки внутри проекта — её цель, ссылка остаётся ссылкой. Если сам
/// корень не канонизируется, разрешён только обычный путь без ссылок, уже пройденный вручную.
fn in_root(root: &Path, rel: &str) -> Option<PathBuf> {
    let croot = canonical_root(root);
    let roots = croot
        .as_ref()
        .map_or_else(|| vec![root], |c| vec![root, c.as_path()]);
    let mut hops = 0;
    let walked = walk_in_root(&roots, root.to_path_buf(), Path::new(rel), &mut hops)?;
    if croot.is_some() {
        super::init::resolve_in_root(root, &root.join(rel)).ok()
    } else {
        (walked == root.join(rel)).then_some(walked)
    }
}

/// Путь `rest` от `cur` по частям, как его проходит система, но цель каждой ссылки читается
/// (`read_link`, без перехода) до того, как по ней пойти: часть пути вне корня (`roots` — корень
/// как есть и канонический) — `None` без обращения к ней; предки корня и сам корень не
/// опрашиваются. Итог — путь без ссылок, по частям внутри корня.
fn walk_in_root(
    roots: &[&Path],
    mut cur: PathBuf,
    rest: &Path,
    hops: &mut usize,
) -> Option<PathBuf> {
    use std::path::Component as C;
    let inside = |p: &Path| roots.iter().any(|r| under(p, r).is_some());
    for c in rest.components() {
        match c {
            C::Prefix(_) | C::RootDir => cur.push(c.as_os_str()),
            C::CurDir => {}
            C::ParentDir => {
                cur.pop();
            }
            C::Normal(name) => {
                cur.push(name);
                if roots.iter().any(|r| under(r, &cur).is_some()) {
                    continue; // предок корня или сам корень — не опрашивается
                }
                if !inside(&cur) {
                    return None; // вне корня — без обращения к нему
                }
                if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
                    *hops += 1;
                    let target = std::fs::read_link(&cur)
                        .ok()
                        .filter(|_| *hops <= LINK_HOPS)?;
                    cur.pop();
                    cur = walk_in_root(roots, cur, &target, hops)?;
                }
            }
        }
    }
    inside(&cur).then_some(cur)
}

/// Журнал `flush` — до запросов (M8.10 §17.6в п. 3; проверка 3, G2, M1): путь сверки и записи и
/// он же от корня (`own`), если журнал внутри корня по тексту, — такой пишется только через
/// [`in_root`]:
/// - явный `--write <файл>` (от текущего каталога `cwd`): вне корня по тексту — куда указан
///   (намерение человека); внутри корня по тексту, а на диске наружу (ссылка, висячая ссылка) —
///   отказ, код 6, как у `zam init` (иначе `--write CHANGELOG.md` писал бы по ссылке наружу);
/// - без пути — запомненный журнал, иначе `CHANGELOG.md` корня ([`check_journal`]).
fn journal(
    cwd: &Path,
    root: &Path,
    write: Option<Option<&Path>>,
) -> Result<(PathBuf, Option<String>), CliError> {
    if let Some(Some(p)) = write {
        let Some(rel) = rel_by_text(root, &cwd.join(p)) else {
            return Ok((cwd.join(p), None));
        };
        if inside_root(root, &rel).is_none() {
            return Err(outside(&p.display().to_string(), INSIDE_ADVICE));
        }
        return Ok((root.join(&rel), Some(rel)));
    }
    check_journal(root)?;
    let rel = match remembered_file(root) {
        Some(Ok(rel)) => rel,
        _ => CHANGELOG_FILE.to_string(),
    };
    Ok((root.join(&rel), Some(rel)))
}

/// Путь `p` от корня `root` по тексту, без обращения к файловой системе (кроме канонизации самого
/// корня): `.` и `..` — по частям; внутри корня (как есть или канонического, [`under`]) —
/// остаток через `/`, иначе `None`.
fn rel_by_text(root: &Path, p: &Path) -> Option<String> {
    use std::path::Component as C;
    let mut norm = PathBuf::new();
    for c in p.components() {
        match c {
            C::CurDir => {}
            C::ParentDir => {
                norm.pop();
            }
            c => norm.push(c.as_os_str()),
        }
    }
    let rest = under(&norm, root).or_else(|| under(&norm, &std::fs::canonicalize(root).ok()?))?;
    Some(rest.to_string_lossy().replace('\\', "/"))
}

/// Совет отказа, когда журнал внутри корня по тексту, а на диске — ссылка наружу или висячая
/// (проверка 3, M1: явный путь к той же ссылке тоже отказ — советовать его нельзя).
const INSIDE_ADVICE: &str =
    "замените ссылку обычным файлом или укажите другой файл внутри проекта (--write <файл>)";

/// Отказ `flush` (код 6), если журнал изменений без явного `--write <файл>` ведёт вне проекта:
/// запомненный путь ([`remembered_file`], раунд правок 1) или `CHANGELOG.md` корня — ссылка
/// наружу или висячая ([`in_root`], проверка 3, G2). По нему писали бы и сверяли метки.
fn check_journal(root: &Path) -> Result<(), CliError> {
    match remembered_file(root) {
        Some(Err(raw)) => Err(outside(
            &format!("{PROJECT_CONFIG}: [{CONFIG_TABLE}] {CONFIG_KEY} = \"{raw}\""),
            "исправьте или удалите ключ, либо передайте путь явно (--write <файл>)",
        )),
        Some(Ok(_)) => Ok(()),
        None if std::fs::symlink_metadata(root.join(CHANGELOG_FILE)).is_ok()
            && in_root(root, CHANGELOG_FILE).is_none() =>
        {
            Err(outside(CHANGELOG_FILE, INSIDE_ADVICE))
        }
        None => Ok(()),
    }
}

/// Ошибка «путь журнала изменений `what` вне проекта» (код 6) с советом `fix`.
fn outside(what: &str, fix: &str) -> CliError {
    CliError::input(format!(
        "{what} — путь вне проекта (`..`, абсолютный вне корня, `\\x` или `C:x`, сетевой путь, \
         ссылка наружу или висячая): журнал изменений — внутри проекта; {fix}"
    ))
}

/// Текст `.zeroaimemory/config.toml` (`old`, нет — пусто) с `[changes] file = rel`: прочие
/// таблицы, комментарии, BOM и CRLF — на месте (`toml_edit`, как у `zam agent-memory`); уже
/// записано — `None`; файл не разобран или `changes` — не таблица — ошибка.
pub fn with_remembered(old: Option<&str>, rel: &str) -> Result<Option<String>, String> {
    use super::init::merge;
    let (bom, body, crlf) = merge::toml_split(old.unwrap_or(""));
    let mut doc = merge::toml_parse(body)?;
    if doc
        .get(CONFIG_TABLE)
        .and_then(|t| t.get(CONFIG_KEY))
        .and_then(|v| v.as_str())
        == Some(rel)
    {
        return Ok(None);
    }
    if doc.get(CONFIG_TABLE).is_none() {
        doc.insert(
            CONFIG_TABLE,
            toml_edit::Item::Table(toml_edit::Table::new()),
        );
    }
    let t = doc
        .get_mut(CONFIG_TABLE)
        .and_then(toml_edit::Item::as_table_like_mut)
        .ok_or_else(|| format!("{CONFIG_TABLE} — не таблица TOML"))?;
    t.insert(CONFIG_KEY, toml_edit::value(rel));
    Ok(Some(merge::toml_join(bom, &doc, crlf)))
}

/// `--write <файл>` (M8.10 §17.6в п. 3): путь `rel` (от корня `root`, `/`) запоминается в
/// `[changes] file` файла `.zeroaimemory/config.toml` проекта — по нему сверяет метки строка
/// дайджеста ([`note::pending`]) и `flush` без пути. Сбой записи — предупреждение в stderr:
/// журнал уже записан, команда успешна.
fn remember_file(root: &Path, rel: &str) {
    let path = root.join(PROJECT_CONFIG);
    let r = super::init::read_opt(&path)
        .map_err(|e| e.msg)
        .and_then(|old| with_remembered(old.as_deref(), rel))
        .and_then(|text| match text {
            None => Ok(()),
            Some(t) => super::init::resolve_in_root(root, &path)
                .and_then(|target| super::init::write_project_file(&target, t.as_bytes()))
                .map_err(|e| e.msg),
        });
    if let Err(e) = r {
        eprintln!(
            "предупреждение: путь журнала изменений не запомнен в {PROJECT_CONFIG} ({e}) — \
             задайте [{CONFIG_TABLE}] {CONFIG_KEY} = \"{rel}\" вручную"
        );
    }
}

/// Путь `rel` ([`rel_to`]) — внутри корня: только имена (и `.`), хотя бы одно имя. Без `..`,
/// корня и префикса диска: на Windows `\x` (от корня диска) и `C:x` (от текущего каталога диска)
/// — относительные для [`Path::is_relative`], но ведут вне проекта (проверка 2, F1).
fn is_inside(rel: &str) -> bool {
    use std::path::Component as C;
    let p = Path::new(rel);
    p.components().any(|c| matches!(c, C::Normal(_)))
        && p.components()
            .all(|c| matches!(c, C::Normal(_) | C::CurDir))
}

/// Путь `p` от корня проекта `/` (вне корня — как есть); файла и его каталогов может ещё не быть.
fn rel_to(root: &Path, p: &Path) -> String {
    let (r, f) = (resolved(root), resolved(p));
    match f.strip_prefix(&r) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => p.display().to_string(),
    }
}

/// Путь `x` в виде, сравнимом с каноническим корнем: канонический путь ближайшего существующего
/// предка и остаток пути — каталогов `--write docs/new/CHANGES.md` может ещё не быть (иначе
/// путь не сравнился бы с корнем и не запомнился). Остаток с `..` — `x` как есть (вне корня).
fn resolved(x: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = x;
    loop {
        if let Ok(c) = std::fs::canonicalize(cur) {
            return tail.iter().rev().fold(c, |p, n| p.join(n));
        }
        match (cur.parent(), cur.file_name()) {
            (Some(up), Some(name)) => {
                tail.push(name);
                cur = up;
            }
            _ => return x.to_path_buf(),
        }
    }
}

/// `zam changes flush` (см. модуль).
pub fn flush(ctx: &Ctx, o: &Flush) -> Result<(), CliError> {
    let guid = solution_guid(ctx, o.solution)?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = hook::project_root(&cwd, &home_dir());
    // журнал вне проекта — отказ до запросов: по нему писали бы и сверяли метки
    let (file, own) = journal(&cwd, &root, o.write)?;
    let since = resolve_since(ctx, &guid, &root, o.since)?;
    let mut q: Vec<(&str, &str)> = vec![("kind", "changelog")];
    if let Some(at) = &since.at {
        q.push(("since", at));
    }
    let v = list_entries(ctx, &guid, &q, None, true)?;
    let entries = live_after(v["items"].as_array().map_or(&[][..], Vec::as_slice), &since);
    let file_rel = rel_to(&root, &file);
    let existing = read_changelog(&file)?;
    let have = existing
        .as_deref()
        .map(render::written_ids)
        .unwrap_or_default();
    let pending: Vec<&Value> = entries
        .iter()
        .filter(|e| !e["id"].as_str().is_some_and(|id| have.contains(id)))
        .collect();
    let shown: Vec<&Value> = if o.all_entries {
        entries.iter().collect()
    } else {
        pending.clone()
    };
    let items: Vec<Item> = shown.iter().map(|e| item_of(e)).collect();
    let mut written: Option<Value> = None;
    if o.write.is_some() {
        let pend: Vec<Item> = pending.iter().map(|e| item_of(e)).collect();
        let r = render::insert(existing.as_deref(), &pend);
        if !r.added.is_empty() {
            let target = match &own {
                // проверка 3 (G3): та же точка, что у сверки, — и в момент записи
                Some(rel) => {
                    in_root(&root, rel).ok_or_else(|| outside(rel, "исправьте путь или ссылку"))?
                }
                // явный путь вне корня по тексту — куда указан (намерение человека); существующая
                // ссылка остаётся ссылкой
                None => std::fs::canonicalize(&file).unwrap_or_else(|_| file.clone()),
            };
            super::init::write_project_file(&target, r.text.as_bytes())?;
        }
        // путь `--write <файл>` внутри корня — запомнить для дайджеста и `flush` без пути (только
        // тот, что потом будет принят, [`inside_root`])
        if matches!(o.write, Some(Some(_))) && inside_root(&root, &file_rel).is_some() {
            remember_file(&root, &file_rel);
        }
        written = Some(json!({"path": file_rel, "added": r.added.len()}));
    }
    let doc_entries: Vec<Value> = shown.iter().map(|e| (*e).clone()).collect();
    let debt =
        (!o.no_docs).then(|| doc_debt(ctx, &guid, &root, &doc_entries, &file_rel, o.all_docs));
    let already = entries.len() - pending.len();
    if ctx.json {
        let list: Vec<Value> = shown
            .iter()
            .zip(&items)
            .map(|(e, it)| {
                json!({
                    "id": it.id,
                    "ref": format!("c:{}", it.id),
                    "kind": e["data"]["kind"].as_str().unwrap_or("other"),
                    "section": it.section.title(),
                    "title": e["title"],
                    "line": it.line,
                    "created_at": e["created_at"],
                    "files": e["data"]["refs"]["files"].as_array().cloned().unwrap_or_default(),
                    "in_file": have.contains(&it.id),
                })
            })
            .collect();
        return emit_json(&json!({
            "since": since.json(),
            "file": file_rel,
            "entries": list,
            "pending": pending.len(),
            "already": already,
            "markdown": (!items.is_empty()).then(|| render::render_section(&items)),
            "written": written,
            "docs": debt.as_ref().map(Debt::json),
        }));
    }
    let mut s = format!(
        "Буфер изменений {}: записей {}, уже в {file_rel} — {already}, к внесению — {}.\n",
        since.text(),
        entries.len(),
        pending.len()
    );
    match &written {
        Some(w) => {
            let n = w["added"].as_u64().unwrap_or(0);
            if n > 0 {
                s.push_str(&format!(
                    "{file_rel}: в [Unreleased] внесено {n} {}.\n",
                    zam_core::text::plural_ru(n, "запись", "записи", "записей")
                ));
            } else {
                s.push_str(&format!("{file_rel}: вносить нечего, файл не изменён.\n"));
            }
        }
        None if !items.is_empty() => {
            s.push('\n');
            s.push_str(&render::render_section(&items));
        }
        None => {}
    }
    if let Some(d) = &debt {
        s.push('\n');
        s.push_str(&d.render());
    }
    emit(s.as_bytes())
}

/// Долг документации: документы проекта и записи памяти.
pub struct Debt {
    files: Vec<docs::DocHit>,
    memory: Vec<docs::MemHit>,
    /// Записей буфера без `refs.files`.
    bare: usize,
    /// Изменённых путей и символов.
    changed: usize,
    /// Индекс ссылок не получен (ни сервер, ни кэш хуков).
    no_index: bool,
    /// Обход или чтение документов остановлены по сроку ([`docs::SCAN_TIME`]).
    stopped: Option<Stop>,
}

/// Остановка обхода документов по сроку (M8.10 §17.6в п. 5, раунд правок 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stop {
    /// Найдено документов обходом.
    found: usize,
    /// Прочитано из них.
    checked: usize,
    /// Обход каталогов закончен (срок вышел на чтении).
    walk_done: bool,
}

/// Долг документации по записям `entries` (см. [`docs`]); `changelog` — путь журнала изменений от
/// корня (сам он — не долг); `records` — и документы-записи.
fn doc_debt(
    ctx: &Ctx,
    guid: &str,
    root: &Path,
    entries: &[Value],
    changelog: &str,
    records: bool,
) -> Debt {
    let (changed, bare) = docs::changed_refs(entries);
    if changed.is_empty() {
        return Debt {
            files: Vec::new(),
            memory: docs::memory_hits(None, &changed, entries),
            bare,
            changed: 0,
            no_index: false,
            stopped: None,
        };
    }
    // обход и чтение документов — до срока (M8.10 §17.6в п. 5); обходу — до половины срока,
    // остаток — чтению найденного: иначе обход, съевший срок, оставлял «0 файлов» (раунд правок 1)
    let start = std::time::Instant::now();
    let until = start + docs::SCAN_TIME;
    // вне git — ещё и каталог журнала изменений (документы вложенного проекта, раунд правок 1)
    let extra = is_inside(changelog)
        .then(|| changelog.rsplit_once('/').map_or("", |(dir, _)| dir))
        .filter(|d| !d.is_empty());
    let (files, walk_stopped) = docs::doc_files(root, records, start + docs::SCAN_TIME / 2, extra);
    let scan = docs::scan_docs(
        root,
        &files,
        &changed,
        entries,
        &[changelog.to_string()],
        until,
    );
    let index = super::refs::refs_index(ctx, guid, root);
    Debt {
        stopped: (walk_stopped || scan.stopped).then_some(Stop {
            found: files.len(),
            checked: scan.checked,
            walk_done: !walk_stopped,
        }),
        files: scan.hits,
        memory: docs::memory_hits(index.as_ref(), &changed, entries),
        bare,
        changed: changed.len(),
        no_index: index.is_none(),
    }
}

/// Строка остановки обхода документов по сроку (M8.10 §17.6в п. 5): срок вышел на чтении —
/// «…: N файлов» (прочитано); на обходе каталогов — что обход не закончен, сколько найдено и
/// прочитано (раунд правок 1).
fn stopped_line(s: Stop) -> String {
    let files = |n: usize| {
        format!(
            "{n} {}",
            zam_core::text::plural_ru(n as u64, "файл", "файла", "файлов")
        )
    };
    if s.walk_done {
        format!("обход документов остановлен по сроку: {}", files(s.checked))
    } else {
        format!(
            "обход документов остановлен по сроку: каталоги пройдены не все, прочитано {} из \
             найденных {}",
            files(s.checked),
            s.found
        )
    }
}

/// `c:E1, c:E2 +N`.
fn entry_list(ids: &[String]) -> String {
    let mut s = ids
        .iter()
        .take(ENTRIES_SHOWN)
        .map(|i| format!("c:{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    if ids.len() > ENTRIES_SHOWN {
        s.push_str(&format!(" +{}", ids.len() - ENTRIES_SHOWN));
    }
    s
}

/// Причины строки: `` `изменённое` (как `форма`; c:…) ``; длинный список — с «ещё N».
fn reasons_text(rs: &[docs::Reason]) -> String {
    let mut parts: Vec<String> = rs
        .iter()
        .take(REASONS_SHOWN)
        .map(|r| {
            let what = if r.changed == "refs.notes" {
                "указана в refs.notes".to_string()
            } else {
                format!("`{}`", r.changed)
            };
            match &r.form {
                Some(f) => format!("{what} (как `{f}`; {})", entry_list(&r.entries)),
                None => format!("{what} ({})", entry_list(&r.entries)),
            }
        })
        .collect();
    if rs.len() > REASONS_SHOWN {
        parts.push(format!("ещё {}", rs.len() - REASONS_SHOWN));
    }
    parts.join("; ")
}

impl Debt {
    /// Раздел «Документы к пересмотру» (Markdown).
    pub fn render(&self) -> String {
        let mut s = String::from("## Документы к пересмотру\n\n");
        if self.changed == 0 && self.memory.is_empty() {
            s.push_str(
                "Не найти: у записей буфера нет `refs.files` — документы, упоминающие изменённое, \
                 ищите сами.\n",
            );
            return s;
        }
        if self.files.is_empty() && self.memory.is_empty() {
            s.push_str("Нет: изменённые файлы и символы документы не упоминают.\n");
        }
        for h in self.files.iter().take(DOCS_SHOWN) {
            s.push_str(&format!(
                "- `{}` — упоминает {}\n",
                h.path,
                reasons_text(&h.reasons)
            ));
        }
        if self.files.len() > DOCS_SHOWN {
            s.push_str(&format!(
                "- … ещё документов: {} (все — --json)\n",
                self.files.len() - DOCS_SHOWN
            ));
        }
        for m in &self.memory {
            let title = if m.title.is_empty() {
                String::new()
            } else {
                format!(" «{}»", m.title)
            };
            let lead = if m.reasons.iter().all(|r| r.changed == "refs.notes") {
                ""
            } else {
                "ссылается на "
            };
            s.push_str(&format!(
                "- {}{title} ({}) — {lead}{}\n",
                m.id,
                m.kind,
                reasons_text(&m.reasons)
            ));
        }
        if self.bare > 0 {
            s.push_str(&format!(
                "\nЗаписей без `refs.files`: {} — их документы по ссылкам не найти.\n",
                self.bare
            ));
        }
        if self.no_index {
            s.push_str(
                "Индекс ссылок памяти (`GET /file-refs`) не получен — записи памяти не сверены.\n",
            );
        }
        if let Some(st) = self.stopped {
            s.push_str(&stopped_line(st));
            s.push('\n');
        }
        s
    }

    pub fn json(&self) -> Value {
        json!({
            "files": self.files.iter().map(|h| json!({
                "path": h.path,
                "reasons": h.reasons.iter().map(docs::Reason::json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "memory": self.memory.iter().map(|m| json!({
                "id": m.id,
                "kind": m.kind,
                "title": m.title,
                "reasons": m.reasons.iter().map(docs::Reason::json).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "entries_without_files": self.bare,
            "index": !self.no_index,
            "stopped_after": self.stopped.map(|s| s.checked),
            "walk_complete": self.stopped.is_none_or(|s| s.walk_done),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_recognized() {
        assert!(is_date("2026-11-30"));
        assert!(is_date("2026-11-30T10:00:00Z"));
        assert!(is_date("2026-11-30T10:00:00.5+03:00"));
        assert!(!is_date("0.0.24-m8.3"));
        assert!(!is_date("v2026-11-30"));
    }

    #[test]
    fn live_after_strict_and_sorted() {
        let items = [
            json!({"id": "B", "created_at": "2026-11-30T10:00:02.000000Z", "deleted_at": null}),
            json!({"id": "A", "created_at": "2026-11-30T10:00:01.000000Z", "deleted_at": null}),
            json!({"id": "R", "created_at": "2026-11-30T10:00:00.000000Z", "deleted_at": null}),
            json!({"id": "X", "created_at": "2026-11-30T10:00:03.000000Z", "deleted_at": null,
                   "status": "retracted"}),
        ];
        let rel = json!({"data": {"version": "1.0"}, "created_at": "2026-11-30T10:00:00.000000Z"});
        let ids = |v: Vec<Value>| -> Vec<String> {
            v.iter()
                .map(|e| e["id"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            ids(live_after(&items, &Since::of_release(&rel))),
            ["A", "B"]
        );
        assert_eq!(ids(live_after(&items, &Since::all())), ["R", "A", "B"]);
        assert_eq!(
            Since::of_release(&rel).text(),
            "с выпуска 1.0 (2026-11-30 10:00:00)"
        );
    }

    #[test]
    fn debt_render_forms() {
        let d = Debt {
            files: vec![docs::DocHit {
                path: "docs/a.md".into(),
                reasons: vec![docs::Reason {
                    changed: "src/x.rs".into(),
                    form: Some("x.rs".into()),
                    entries: vec!["E1".into(), "E2".into(), "E3".into(), "E4".into()],
                }],
            }],
            memory: vec![docs::MemHit {
                id: "n:N1".into(),
                kind: "note".into(),
                title: "Сборка".into(),
                reasons: vec![docs::Reason {
                    changed: "src/x.rs".into(),
                    form: None,
                    entries: vec!["E1".into()],
                }],
            }],
            bare: 2,
            changed: 1,
            no_index: false,
            stopped: None,
        };
        let r = d.render();
        assert!(!r.contains("по сроку"), "{r}");
        assert!(
            r.contains("- `docs/a.md` — упоминает `src/x.rs` (как `x.rs`; c:E1, c:E2, c:E3 +1)\n"),
            "{r}"
        );
        assert!(
            r.contains("- n:N1 «Сборка» (note) — ссылается на `src/x.rs` (c:E1)\n"),
            "{r}"
        );
        assert!(r.contains("Записей без `refs.files`: 2"), "{r}");
        assert_eq!(d.json()["walk_complete"], true);
        // M8.10 §17.6в п. 5: остановка по сроку — строка с числом прочитанных документов
        let stop = |found, checked, walk_done| Stop {
            found,
            checked,
            walk_done,
        };
        let d = Debt {
            stopped: Some(stop(40, 21, true)),
            ..d
        };
        let r = d.render();
        assert!(
            r.ends_with("\nобход документов остановлен по сроку: 21 файл\n"),
            "{r}"
        );
        assert_eq!(d.json()["stopped_after"], 21);
        assert_eq!(d.json()["walk_complete"], true);
        assert_eq!(
            stopped_line(stop(9, 5, true)),
            "обход документов остановлен по сроку: 5 файлов"
        );
        // раунд правок 1: срок вышел на обходе — не «0 файлов», а что обход не закончен
        let d = Debt {
            stopped: Some(stop(12, 0, false)),
            ..d
        };
        assert!(
            d.render().ends_with(
                "\nобход документов остановлен по сроку: каталоги пройдены не все, прочитано 0 \
                 файлов из найденных 12\n"
            ),
            "{}",
            d.render()
        );
        assert_eq!(d.json()["stopped_after"], 0);
        assert_eq!(d.json()["walk_complete"], false);
    }

    /// M8.10 §17.6в п. 3, раунд правок 1: `[changes] file` — относительный без `..` или
    /// абсолютный внутри корня; `../x.md` и абсолютный путь вне корня — `Err` (значение как
    /// есть), `changelog_path` их не берёт (как будто ключа нет). Проверка 2 (F1): на Windows
    /// `\x.md` и `C:x.md` — тоже `Err`.
    #[test]
    fn remembered_file_inside_root_only() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        let root = base.join("zam-cli-changes-remembered");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        let set = |v: &str| {
            let t = format!("[changes]\nfile = {}\n", toml::Value::String(v.into()));
            std::fs::write(root.join(PROJECT_CONFIG), t).unwrap();
        };
        assert_eq!(remembered_file(&root), None);
        set("docs/CHANGES.md");
        assert_eq!(remembered_file(&root), Some(Ok("docs/CHANGES.md".into())));
        assert_eq!(changelog_path(&root), Some(root.join("docs/CHANGES.md")));
        set("./sub\\CHANGELOG.md");
        assert_eq!(remembered_file(&root), Some(Ok("sub/CHANGELOG.md".into())));
        let abs_in = root.join("docs").join("CHANGES.md");
        set(abs_in.to_str().unwrap());
        assert_eq!(remembered_file(&root), Some(Ok("docs/CHANGES.md".into())));
        // проверка 2 (F1): на Windows `\x` — от корня диска, `C:x` — от текущего каталога диска;
        // `.` — сам корень, не файл
        let mut bads = vec!["../x.md", "docs/../../x.md", "/x.md", ".", "./"];
        if cfg!(windows) {
            bads.extend([r"\x.md", "C:x.md", r"C:docs\x.md"]);
        }
        for bad in bads {
            set(bad);
            assert_eq!(remembered_file(&root), Some(Err(bad.to_string())), "{bad}");
            assert_eq!(changelog_path(&root), None, "{bad}");
            assert!(check_journal(&root).is_err_and(|e| e.code == crate::client::EXIT_INPUT));
        }
        let abs_out = base.join("elsewhere").join("CHANGELOG.md");
        set(abs_out.to_str().unwrap());
        assert!(matches!(remembered_file(&root), Some(Err(_))));
        std::fs::write(root.join("CHANGELOG.md"), "# Журнал\n").unwrap();
        assert_eq!(changelog_path(&root), Some(root.join("CHANGELOG.md")));
        set("docs/CHANGES.md");
        assert!(check_journal(&root).is_ok());
    }

    /// Проверка 3 (G1): сетевой путь, путь устройства и абсолютный путь вне корня в
    /// `[changes] file` отвергаются по тексту — до проверки по диску ([`in_root`] не вызывается,
    /// счётчик [`DISK_CHECKS`] не растёт): иначе `canonicalize` открыл бы SMB-сессию с
    /// NTLM-ответом пользователя прямо из хука старта сессии.
    #[test]
    fn journal_network_path_refused_before_disk() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("zam-cli-changes-unc");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut bads = vec!["//127.0.0.1/zam-nope/x.md", "/elsewhere/x.md"];
        if cfg!(windows) {
            bads.extend([
                r"\\127.0.0.1\zam-nope\x.md",
                r"\\?\UNC\127.0.0.1\zam-nope\x.md",
                r"\\.\pipe\zam-nope",
                r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x.md",
                r"\x.md",
                "C:x.md",
            ]);
        }
        let before = DISK_CHECKS.get();
        for bad in bads {
            assert_eq!(inside_root(&root, bad), None, "{bad}");
            assert_eq!(DISK_CHECKS.get(), before, "{bad}");
        }
        // путь внутри корня — проверка по диску есть
        assert_eq!(inside_root(&root, "docs/x.md"), Some("docs/x.md".into()));
        assert_eq!(DISK_CHECKS.get(), before + 1);
    }

    #[test]
    fn device_names_refused_before_disk() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("zam-cli-changes-devices");
        let before = DISK_CHECKS.get();
        for bad in [
            "CON",
            "con.md",
            "docs/NUL.",
            "docs/AUX ",
            "PRN.txt",
            "COM1",
            "com9.md",
            "LPT1",
            "lpt9...",
            "docs/CON/CHANGELOG.md",
        ] {
            assert_eq!(inside_root(&root, bad), None, "{bad}");
            assert_eq!(DISK_CHECKS.get(), before, "{bad}");
        }
        for good in ["console.md", "COM0.md", "COM10.md", "docs/null.md"] {
            assert!(inside_root(&root, good).is_some(), "{good}");
        }
    }

    #[test]
    fn ordinary_path_works_when_root_cannot_be_canonicalized() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("zam-cli-changes-no-root/missing");
        let _ = std::fs::remove_dir_all(root.parent().unwrap());
        assert_eq!(
            inside_root(&root, "CHANGELOG.md"),
            Some("CHANGELOG.md".into())
        );
        assert_eq!(
            in_root(&root, "docs/new.md"),
            Some(root.join("docs/new.md"))
        );
    }

    /// Проверка 3: [`under`] — по частям, без файловой системы; на Windows диск и имена — без
    /// учёта регистра, `C:` и `\\?\C:` — одно.
    #[test]
    fn under_by_parts() {
        let u = |p: &str, b: &str| under(Path::new(p), Path::new(b));
        assert_eq!(u("/a/b/x.md", "/a/b"), Some(PathBuf::from("x.md")));
        assert_eq!(u("/a/b", "/a/b"), Some(PathBuf::new()));
        assert_eq!(u("/a/bc/x.md", "/a/b"), None);
        assert_eq!(u("/a", "/a/b"), None);
        if cfg!(windows) {
            assert_eq!(
                u(r"\\?\c:\A\b\x.md", r"C:\a\B"),
                Some(PathBuf::from("x.md"))
            );
            assert_eq!(u(r"\\h\s\a\x.md", r"C:\a"), None);
            assert_eq!(u(r"D:\a\x.md", r"C:\a"), None);
        } else {
            assert_eq!(u("/a/B/x.md", "/a/b"), None);
        }
        // проверка 3 (M1): явный путь `--write` от корня по тексту — `.` и `..` по частям
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let t = |p: PathBuf| rel_by_text(root, &p);
        assert_eq!(t(root.join("x.md")), Some("x.md".into()));
        assert_eq!(t(root.join("./docs/../x.md")), Some("x.md".into()));
        assert_eq!(t(root.join("docs").join("x.md")), Some("docs/x.md".into()));
        assert_eq!(t(root.join("../x.md")), None);
        assert_eq!(t(root.join("docs/../../x.md")), None);
    }

    /// Проверка 1 (D5): путь журнала в каталогах, которых ещё нет (`--write docs/CHANGES.md` в
    /// проекте без `docs/`), — от корня, как у существующих: иначе он не запоминался; `..` в
    /// несуществующих каталогах — вне корня (путь как есть).
    #[test]
    fn rel_to_missing_dirs_inside_root() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp");
        let root = base.join("zam-cli-changes-rel-to");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(rel_to(&root, &root.join("CHANGELOG.md")), "CHANGELOG.md");
        assert_eq!(
            rel_to(&root, &root.join("docs/CHANGES.md")),
            "docs/CHANGES.md"
        );
        assert_eq!(
            rel_to(&root, &root.join("docs").join("new").join("CHANGES.md")),
            "docs/new/CHANGES.md"
        );
        let out = root.join("nodir").join("..").join("..").join("x.md");
        assert!(!is_inside(&rel_to(&root, &out)), "{}", rel_to(&root, &out));
        let set = |v: &str| {
            let t = format!("[changes]\nfile = {}\n", toml::Value::String(v.into()));
            std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
            std::fs::write(root.join(PROJECT_CONFIG), t).unwrap();
        };
        let abs_new = root.join("notes").join("CHANGES.md");
        set(abs_new.to_str().unwrap());
        assert_eq!(remembered_file(&root), Some(Ok("notes/CHANGES.md".into())));
    }
}
