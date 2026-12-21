//! `zam read <target>… [--tier L0|L1|L2] [--section "A > B"] [--rev N] [--locator <loc>]
//! [--focus "<запрос>"] [--range r<rev>:S-E]`.
//!
//! - L2 (по умолчанию) — байты ревизии как сохранены (CRLF, BOM), без добавлений;
//! - L0 и L1 — текст сводки и перевод строки;
//! - `--json` — ответ сервера (`{node, content, rev}`, `{l0, rev}`, `{l1, rev}`);
//!   при нескольких целях — массив;
//! - несколько целей: перед каждой строка `--- <цель> ---` (с новой строки). Ошибка
//!   одной цели печатается в stderr, остальные читаются; код выхода — первой ошибки.
//!
//! **Пачка** (`--batch`, а также `--max-tokens`, `--budget`, `--if-rev`, `--since-rev`; §9.3
//! шаг 2): одна
//! `POST /read` на все цели — Markdown сервера как есть (заголовок на элемент, `…ещё N токенов`,
//! `(budget)`, последняя строка `~N tok`) или с `--json` ответ сервера. Без этих флагов вывод
//! побайтный, как раньше [решение исполнителя: побайтное чтение M1 не меняется]. Ошибка по
//! элементу остаётся в выводе; код выхода — первой ошибки (`not_found`, `invalid` — как у 404 и
//! 422, `forbidden`, `solution_access` — как у 403). `--rev` с пачкой несовместим.
//!
//! **Изменения** (`--since-rev N`, M4.5 §7): пачка из одной цели с `since_rev` — сервер отдаёт
//! унифицированный дифф с ревизии `N` (`(изменения с revN, дифф)`), полный текст, если дифф
//! длиннее (`(дифф длиннее текста — полный текст)`), или `unchanged`; с `--json` — элемент
//! `{rev, diff}` | `{rev, content, diff_skipped: true}` | `{unchanged: true}`.
//!
//! **Ссылки выдачи** (стенд Debian 13, B2): `n:<id>` — узел, `i:|c:|e:|r:|t:|k:|q:|p:|w:<id>` —
//! запись журнала (`w:` — идея, M5.7), как их печатают `zam search` и `/read`. Запись журнала
//! и без пачки читается через `POST /read` (одна цель, без бюджета): печатается текст уровня
//! (`L2` — тело), с `--json` — элемент ответа сервера **[решение исполнителя]**. `--rev` к записи
//! неприменим. Голый id (ULID без префикса, без `--section` и `--rev`), которого нет среди узлов
//! (404), читается одной попыткой как запись журнала `e:<id>`; нет и её — код 5 с подсказкой
//! «укажите префикс: n: узел, i:/k:/c:… запись журнала» (M8.10 §17.6в п. 6).
//!
//! **Снимок сессии** (M8.8): `s:<сессия>` (в том числе сессии субагента `<сессия>:<agent_id>`, на
//! неё ссылаются строки итога субагента) — без пачки `GET /sessions/{id}/snapshot` и текст, как у
//! `zam sessions show` ([`super::session_snapshot::show_text`]), с `--json` — ответ сервера; в
//! пачке — элемент `/read` как есть (сервер 0.0.29+). `--rev`, `--tier`, `--section` к снимку
//! неприменимы.
//!
//! Нет секции `--section` — код 5 с подсказкой: путь секции — заголовки от верхнего или
//! однозначный хвост пути.
//!
//! **Явный фокус** (`--focus "<запрос>"`, можно с `--tier focus`, M6 §6): пачкой, у каждой цели
//! `focus` — сервер отдаёт оглавление, ближайшие к запросу листы и пометки `[пропущено: <адрес>
//! (<подпись>) · ~N t]`: у заметки адрес `range:r<rev>:S-E` — дочитать `--range r<rev>:S-E`, у документа —
//! `--locator`. Короткая цель и запись журнала — целиком. С `--section`, `--locator`,
//! `--since-rev`, `--range` и другим `--tier` несовместим, `--tier focus` без `--focus` — тоже
//! (код 6). `--range r<rev>:S-E` — байты текста L2 ревизии (пачкой; только L2, без `--section` и `--since-rev`).
//!
//! **Вложения** (M5, задача 7): `a:<chunk>` из выдачи `zam search` — фрагмент по `locator`
//! чанка, `b:<sha256>` и `d:<id>` — документ; `--locator page:12|slide:3|para:40|
//! sheet:<лист>!A1:F40` — часть документа, без него у `b:`/`d:` — оглавление. Читаются всегда
//! пачкой (заголовок элемента с файлом и подписью `locator`); `--locator` у заметки или записи —
//! код 6 (`locator-invalid`), части нет в документе — код 5.
use std::io::{ErrorKind, Read, Write};

use serde_json::{Value, json};

use super::{Ctx, emit, emit_json};
use crate::client::{
    CliError, EXIT_INPUT, EXIT_NOT_FOUND, EXIT_TOKEN, EXIT_UNREACHABLE, into_reader, read_json,
    read_text,
};
use crate::target::{Loc, doc_ref, entry_ref, is_node_id, session_ref};

/// Параметры чтения.
pub struct Opts<'a> {
    pub tier: Option<&'a str>,
    pub section: Option<&'a str>,
    pub rev: Option<i64>,
    /// Пачкой через `POST /read` (иначе только если задан один из флагов ниже).
    pub batch: bool,
    pub max_tokens: Option<u32>,
    pub budget: Option<u32>,
    pub if_rev: Option<i64>,
    /// Изменения с ревизии (M4.5 §7).
    pub since_rev: Option<i64>,
    /// Часть вложения (M5): `page:12`, `sheet:Итоги!A1:F40`.
    pub locator: Option<&'a str>,
    /// Явный фокус (M6 §6): текст запроса.
    pub focus: Option<&'a str>,
    /// Байты `S-E` текста L2 (адрес пропуска фокуса, M6 §6).
    pub range: Option<&'a str>,
}

impl Opts<'_> {
    fn batched(&self) -> bool {
        self.batch
            || self.max_tokens.is_some()
            || self.budget.is_some()
            || self.if_rev.is_some()
            || self.since_rev.is_some()
            || self.locator.is_some()
            || self.focus.is_some()
            || self.range.is_some()
            || self.tier.is_some_and(|t| t.eq_ignore_ascii_case("focus"))
    }
}

/// Результат одной цели.
enum Out {
    /// JSON для общего вывода.
    Json(Value),
    Printed {
        ends_with_newline: bool,
    },
}

pub fn run(ctx: &Ctx, targets: &[String], o: &Opts) -> Result<(), CliError> {
    if o.batched() || targets.iter().any(|t| doc_ref(t)) {
        return batch(ctx, targets, o);
    }
    let many = targets.len() > 1;
    let mut first_err: Option<CliError> = None;
    let mut jsons = Vec::new();
    // вывод предыдущей цели закончился переводом строки
    let mut at_line_start = true;
    for t in targets {
        if many && !ctx.json {
            let nl = if at_line_start { "" } else { "\n" };
            emit(format!("{nl}--- {t} ---\n").as_bytes())?;
            at_line_start = true;
        }
        match one(ctx, t, o) {
            Ok(Out::Json(v)) => jsons.push(v),
            Ok(Out::Printed { ends_with_newline }) => at_line_start = ends_with_newline,
            Err(e) => {
                let e = e.context(t);
                eprintln!("{e}");
                first_err.get_or_insert(e);
            }
        }
    }
    if ctx.json {
        if many {
            emit_json(&Value::Array(jsons))?;
        } else if let Some(v) = jsons.pop() {
            emit_json(&v)?;
        }
    }
    match first_err {
        // текст уже напечатан
        Some(e) => Err(CliError::new(e.code, String::new())),
        None => Ok(()),
    }
}

/// Одна цель: печать или JSON.
fn one(ctx: &Ctx, raw: &str, o: &Opts) -> Result<Out, CliError> {
    if entry_ref(raw).is_some() {
        return one_entry(ctx, raw, o);
    }
    if let Some(id) = session_ref(raw) {
        return one_session(ctx, id, o);
    }
    let r = one_node(ctx, raw, o);
    // голый id: узла нет — одна попытка как записи журнала (M8.10 §17.6в п. 6)
    if let Err(e) = &r
        && e.code == EXIT_NOT_FOUND
        && o.section.is_none()
        && o.rev.is_none()
        && is_node_id(raw)
    {
        return one_entry(ctx, &format!("e:{raw}"), o).map_err(|e| {
            if e.code == EXIT_NOT_FOUND {
                e.context(localized!(crate::cli_help::russian(), "Node or journal entry not found. Prefix a node with n: or an entry with i:, k:, c: or its corresponding type.", "нет узла и записи журнала: {BARE_ID_HINT}"))
            } else {
                e
            }
        });
    }
    r.map_err(|e| match o.section {
        Some(s) if e.code == EXIT_NOT_FOUND => e.context(localized!(crate::cli_help::russian(), "Note or section “{s}” not found. Use a heading path such as A > B or a unique suffix of that path.", "нет заметки или секции «{s}» (секция — путь заголовков от верхнего «A > B» или его однозначный хвост)"
        )),
        _ => e,
    })
}

/// Подсказка к голому id, которого нет ни среди узлов, ни среди записей журнала (M8.10 §17.6в
/// п. 6).
const BARE_ID_HINT: &str = "укажите префикс: n: узел, i:/k:/c:… запись журнала";

/// Запись журнала `i:|c:|e:|r:|t:|k:|q:|p:|w:<id>`: одна цель `POST /read` без бюджета.
fn one_entry(ctx: &Ctx, raw: &str, o: &Opts) -> Result<Out, CliError> {
    if o.rev.is_some() {
        return Err(CliError::input(super::copy(
            "--rev does not apply to a journal entry.",
            "--rev неприменим к записи журнала",
        )));
    }
    let tier = o.tier.map(str::to_ascii_uppercase);
    let mut it = json!({ "id": raw });
    if let Some(t) = &tier {
        it["tier"] = json!(t);
    }
    if let Some(s) = o.section {
        it["section"] = json!(s);
    }
    // бюджет не ограничивает одну цель: текст печатается целиком, как у заметки
    let body = json!({ "items": [it], "format": "json", "budget_tokens": u32::MAX });
    let v = read_json(ctx.client.post_json("/read", &body)?)?;
    let item = v["items"][0].clone();
    if let Some(code) = item["error"].as_str() {
        let detail = item["detail"]
            .as_str()
            .map(|d| format!(": {d}"))
            .unwrap_or_default();
        return Err(CliError::new(error_exit(code), format!("{code}{detail}")));
    }
    if ctx.json {
        return Ok(Out::Json(item));
    }
    let mut text = item["text"].as_str().unwrap_or("").to_string();
    if matches!(tier.as_deref(), Some("L0" | "L1")) && !text.ends_with('\n') {
        text.push('\n');
    }
    emit(text.as_bytes())?;
    Ok(Out::Printed {
        ends_with_newline: text.is_empty() || text.ends_with('\n'),
    })
}

/// Сессия `s:<сессия>` (M8.8): `POST /read` — снимок, итог субагента и итоги её субагентов, как
/// у `memory_read`; сервер без цели `s:` (старше 0.0.29) — `GET /sessions/{id}/snapshot`.
fn one_session(ctx: &Ctx, id: &str, o: &Opts) -> Result<Out, CliError> {
    if o.rev.is_some() || o.tier.is_some() || o.section.is_some() {
        return Err(CliError::input(super::copy(
            "--rev, --tier and --section do not apply to a session snapshot s:<session>.",
            "--rev, --tier и --section неприменимы к снимку сессии s:<сессия>",
        )));
    }
    let body = json!({
        "items": [{ "id": format!("s:{id}") }],
        "format": "json",
        "budget_tokens": u32::MAX,
    });
    if let Ok(v) = ctx.client.post_json("/read", &body).and_then(read_json) {
        let item = v["items"][0].clone();
        if item["kind"].as_str() == Some("session") && item["error"].is_null() {
            if ctx.json {
                return Ok(Out::Json(item));
            }
            let mut text = item["text"].as_str().unwrap_or("").to_string();
            if !text.ends_with('\n') {
                text.push('\n');
            }
            emit(text.as_bytes())?;
            return Ok(Out::Printed {
                ends_with_newline: true,
            });
        }
    }
    let v = ctx
        .client
        .get(
            &format!("/sessions/{}/snapshot", super::hook::encode_segment(id)),
            &[],
        )
        .and_then(read_json)
        .map_err(|e| {
            if e.code == EXIT_NOT_FOUND {
                CliError::new(
                    EXIT_NOT_FOUND,
                    localized!(
                        crate::cli_help::russian(),
                        "The server has no snapshot for session {id}.",
                        "снимка сессии {id} нет на сервере"
                    ),
                )
            } else {
                e.context(super::copy("session snapshot", "снимок сессии"))
            }
        })?;
    if ctx.json {
        return Ok(Out::Json(v));
    }
    let text = super::session_snapshot::show_text(id, &v);
    emit(text.as_bytes())?;
    Ok(Out::Printed {
        ends_with_newline: text.is_empty() || text.ends_with('\n'),
    })
}

/// Узел по пути или id: печать или JSON.
fn one_node(ctx: &Ctx, raw: &str, o: &Opts) -> Result<Out, CliError> {
    let loc = ctx.locate(raw)?;
    let tier = o.tier.map(str::to_ascii_uppercase);
    let rev = o.rev.map(|r| r.to_string());
    let summary = matches!(tier.as_deref(), Some("L0" | "L1"));
    let format = if ctx.json || summary { "json" } else { "md" };
    let mut q: Vec<(&str, &str)> = vec![("format", format)];
    if let Some(t) = tier.as_deref() {
        q.push(("tier", t));
    }
    if let Some(s) = o.section {
        q.push(("section", s));
    }
    if let Some(r) = rev.as_deref() {
        q.push(("rev", r));
    }
    let resp = ctx.get_node(&loc, &q)?;
    if ctx.json {
        return Ok(Out::Json(read_json(resp)?));
    }
    if summary {
        let v = read_json(resp)?;
        let key = if tier.as_deref() == Some("L0") {
            "l0"
        } else {
            "l1"
        };
        let mut text = v[key].as_str().unwrap_or("").to_string();
        text.push('\n');
        emit(text.as_bytes())?;
        return Ok(Out::Printed {
            ends_with_newline: true,
        });
    }
    copy_out(&mut into_reader(resp))
}

/// Тело ответа в stdout как есть; запоминается, был ли последний байт `\n`.
fn copy_out(r: &mut impl Read) -> Result<Out, CliError> {
    let mut out = std::io::stdout().lock();
    let mut buf = vec![0u8; 64 * 1024];
    let mut last = b'\n';
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(CliError::new(
                    EXIT_UNREACHABLE,
                    localized!(
                        crate::cli_help::russian(),
                        "reading the response: {e}",
                        "чтение ответа: {e}"
                    ),
                ));
            }
        };
        last = buf[n - 1];
        match out.write_all(&buf[..n]) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::BrokenPipe => break,
            Err(e) => {
                return Err(CliError::config(localized!(
                    crate::cli_help::russian(),
                    "writing to stdout: {e}",
                    "запись в stdout: {e}"
                )));
            }
        }
    }
    let _ = out.flush();
    Ok(Out::Printed {
        ends_with_newline: last == b'\n',
    })
}

/// Код выхода по `error` элемента `/read`.
fn error_exit(code: &str) -> u8 {
    match code {
        "not_found" => EXIT_NOT_FOUND,
        "forbidden" | "solution_access" => EXIT_TOKEN,
        _ => EXIT_INPUT,
    }
}

/// `id` элемента `/read` для цели: ссылка записи `i:|c:|e:|r:|t:|k:|q:<id>` и вложения
/// `a:|b:|d:` как есть, id
/// узла — голый (сервер ищет узел, затем запись), путь — `<пространство>:/<путь>`.
fn item_id(ctx: &Ctx, raw: &str) -> Result<String, CliError> {
    if entry_ref(raw).is_some() || doc_ref(raw) || session_ref(raw).is_some() {
        return Ok(raw.to_string());
    }
    Ok(match ctx.locate(raw)? {
        Loc::Node(id) => id,
        Loc::Path { space, path, .. } => format!("{space}:/{path}"),
    })
}

/// Пачка: одна `POST /read` на все цели.
fn batch(ctx: &Ctx, targets: &[String], o: &Opts) -> Result<(), CliError> {
    if o.rev.is_some() {
        return Err(CliError::input(super::copy(
            "--rev cannot be combined with batch options (--batch, --max-tokens, --budget, --if-rev, --since-rev, --locator, --focus, --range or attachments).",
            "--rev несовместим с пачкой (--batch, --max-tokens, --budget, --if-rev, --since-rev, --locator, --focus, --range, вложения)",
        )));
    }
    if (o.if_rev.is_some() || o.since_rev.is_some()) && targets.len() > 1 {
        return Err(CliError::input(super::copy(
            "--if-rev and --since-rev require exactly one target.",
            "--if-rev и --since-rev задают ревизию одной цели: передайте ровно одну цель",
        )));
    }
    let tier_focus = o.tier.is_some_and(|t| t.eq_ignore_ascii_case("focus"));
    if tier_focus && o.focus.is_none() {
        return Err(CliError::input(super::copy(
            "--tier focus requires --focus \"<query>\"",
            "--tier focus требует --focus \"<запрос>\"",
        )));
    }
    if o.focus.is_some()
        && ((o.tier.is_some() && !tier_focus)
            || o.section.is_some()
            || o.locator.is_some()
            || o.since_rev.is_some()
            || o.range.is_some())
    {
        return Err(CliError::input(super::copy(
            "--focus cannot be combined with --section, --locator, --since-rev, --range or a --tier other than focus.",
            "--focus несовместим с --section, --locator, --since-rev, --range и --tier кроме focus",
        )));
    }
    if o.range.is_some() && (o.section.is_some() || o.since_rev.is_some() || o.tier.is_some()) {
        return Err(CliError::input(super::copy(
            "--range cannot be combined with --section, --since-rev or --tier.",
            "--range несовместим с --section, --since-rev и --tier",
        )));
    }
    let mut items = Vec::with_capacity(targets.len());
    for t in targets {
        let mut it = json!({ "id": item_id(ctx, t)? });
        if let Some(v) = o.tier.filter(|_| !tier_focus) {
            it["tier"] = json!(v.to_ascii_uppercase());
        }
        if let Some(v) = o.section {
            it["section"] = json!(v);
        }
        if let Some(v) = o.max_tokens {
            it["max_tokens"] = json!(v);
        }
        if let Some(v) = o.if_rev {
            it["if_rev"] = json!(v);
        }
        if let Some(v) = o.since_rev {
            it["since_rev"] = json!(v);
        }
        if let Some(v) = o.locator {
            it["locator"] = json!(v);
        }
        if let Some(v) = o.focus {
            it["focus"] = json!(v);
        }
        if let Some(v) = o.range {
            it["range"] = json!(v);
        }
        items.push(it);
    }
    let mut body = json!({ "items": items, "format": if ctx.json { "json" } else { "md" } });
    if let Some(b) = o.budget {
        body["budget_tokens"] = json!(b);
    }
    let resp = ctx.client.post_json("/read", &body)?;
    let first = if ctx.json {
        let v = read_json(resp)?;
        emit_json(&v)?;
        v["items"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|i| i["error"].as_str().map(error_exit))
    } else {
        // ошибки — по заголовку ответа, а не по тексту: заметка может содержать строку `### x  error: y`
        let code = resp
            .headers()
            .get("x-zam-read-error")
            .and_then(|v| v.to_str().ok())
            .map(error_exit);
        emit(read_text(resp)?.as_bytes())?;
        code
    };
    match first {
        Some(code) => Err(CliError::new(code, String::new())),
        None => Ok(()),
    }
}
