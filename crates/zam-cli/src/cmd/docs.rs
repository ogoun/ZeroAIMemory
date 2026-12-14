//! `zam docs import <файлы…> --to <[пространство:]папка> [--title <заголовок>]… [--no-original]`
//! — импорт документов в заметки (M8.6 §4, признак сервера `doc_import`).
//!
//! Тот же путь, что окно импорта WebUI: `POST /spaces/{space}/docs/import/preview` (файлы одним
//! multipart потоком, `Content-Length` известен заранее, без временного файла) → итог анализа →
//! `POST /spaces/{space}/docs/import/commit` с файлами, прошедшими анализ. `--title` — заголовки
//! по порядку файлов (меньше, чем файлов, — остальным заголовок из документа или имени файла).
//! Печать: `создано: n:<id> <путь>` на заметку, `не импортирован: <имя> — <причина>` на отказ
//! анализа или записи; `--json` — `{files, created, errors}` (ответы сервера). Ни одной заметки
//! — код 6 (ввод); старый сервер без признака — код 1 с подсказкой.
//!
//! Ожидание ответа (M8.9, волна правок стыков, W4): сервер разбирает файлы анализа подряд, до
//! `[docs] timeout_ms` (600 с по умолчанию) на файл, и отвечает после всех — `preview` ждётся
//! `файлов × 600 с + 60 с` ([`preview_wait`]), а не 60 с профиля команд. `commit` документы не
//! разбирает (только вид вложения), но копирует исходники и пишет заметки всех файлов до ответа —
//! `файлов × 60 с + 60 с` ([`commit_wait`]).
//!
//! `zam docs retry [<id>…] [--space <пространство>] [--ocr] [--json]` — «Разобрать снова» (M8.10 §5.3,
//! признак `docs_retry`): `POST /spaces/{space}/attachments/retry {ids?, ocr?}`. `--ocr` повторяет
//! только неудавшиеся страницы OCR (признак `ocr`). Пространство по
//! умолчанию — как у `zam export` (решение из `solution.toml`, иначе `knowledge`). Печать —
//! `снова в очереди: N (<причина>: n, …)` или `разбирать снова нечего` и строка на каждый
//! пропущенный id; `--json` — ответ сервера. Старый сервер без признака — код 1 с подсказкой.
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;

use serde_json::{Value, json};

use super::attach::check_name;
use super::{Ctx, emit, emit_json, old_server};
use crate::client::{CliError, read_json};
use crate::target::Loc;

/// Файлов за раз (как у сервера, M8.6 §2).
pub const FILES_MAX: usize = 50;
/// Срок разбора одного документа сервером по умолчанию, мс — копия
/// `zam_server::config::DOCS_TIMEOUT_MS_DEFAULT` (`[docs] timeout_ms`; клиент от сервера не
/// зависит, равенство — тест `parse_ms_matches_server`). Сервер с большим `timeout_ms` в
/// конфигурации клиент не узнаёт: ждёт по умолчанию.
pub const SERVER_PARSE_MS: u64 = 600_000;
/// Запас ожидания ответа сверх работы над файлами, мс: приём тела, очередь пула разбора, ответ.
const WAIT_SPARE_MS: u64 = 60_000;
/// Ожидание ответа `commit` на файл, мс **[решение исполнителя M8.9]**: разбора нет, но исходник
/// (до предела вложения, 100 МиБ) копируется в хранилище и пишется заметка — минута на файл
/// покрывает медленный занятый диск.
const COMMIT_FILE_MS: u64 = 60_000;

/// Ожидание ответа `preview` для `files` файлов: `files × SERVER_PARSE_MS + WAIT_SPARE_MS`.
fn preview_wait(files: usize) -> std::time::Duration {
    wait_for(files, SERVER_PARSE_MS)
}

/// Ожидание ответа `commit` для `files` файлов: `files × COMMIT_FILE_MS + WAIT_SPARE_MS`.
fn commit_wait(files: usize) -> std::time::Duration {
    wait_for(files, COMMIT_FILE_MS)
}

fn wait_for(files: usize, per_file_ms: u64) -> std::time::Duration {
    let ms = (files as u64)
        .saturating_mul(scaled(per_file_ms))
        .saturating_add(scaled(WAIT_SPARE_MS));
    std::time::Duration::from_millis(ms)
}

/// Срок `ms` с тестовой точкой: отладочная сборка или фича `test-hooks` —
/// `ZAM_TEST_DOCS_WAIT_UNIT_MS` (минута ожидания → столько мс: тест ждёт секунды, а не минуты, в
/// тех же пропорциях).
fn scaled(ms: u64) -> u64 {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(unit) = std::env::var("ZAM_TEST_DOCS_WAIT_UNIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return ms / 60_000 * unit;
    }
    ms
}

/// Подсказка серверу без «Разобрать снова».
pub const RETRY_OLD_SERVER: &str =
    "сервер не умеет разбирать документы снова: нужен 0.0.35-m8.10 или новее — обновите zam-server";

/// Причины повтора в печати `zam docs retry` (ключи `by_reason` ответа, порядок сервера).
const RETRY_LABELS: [(&str, &str); 8] = [
    ("parse_timeout", "не уложились в срок"),
    ("parse_crash", "сбой разбора"),
    ("parse_oom", "не хватило памяти"),
    ("blob_missing", "файл вернулся"),
    ("partial", "разобраны не полностью"),
    ("parse_error", "ошибка разбора"),
    ("unsupported", "вид не поддерживался"),
    ("ocr_failed", "ошибки OCR"),
];

/// Аргументы `zam docs retry`.
pub struct RetryArgs<'a> {
    /// Документы (`<id>` или `d:<id>`); пусто — все сбои и частичные пространства.
    pub ids: &'a [String],
    pub space: Option<&'a str>,
    pub ocr: bool,
}

/// Текст итога `zam docs retry` по ответу сервера (см. модуль).
pub fn retry_text(r: &Value) -> String {
    let queued = r["queued"].as_u64().unwrap_or(0);
    let mut out = if queued == 0 {
        "разбирать снова нечего\n".to_string()
    } else {
        let parts: Vec<String> = RETRY_LABELS
            .iter()
            .filter_map(|(k, label)| {
                let n = r["by_reason"][*k].as_u64().filter(|n| *n > 0)?;
                Some(format!("{label}: {n}"))
            })
            .collect();
        if parts.is_empty() {
            format!("снова в очереди: {queued}\n")
        } else {
            format!("снова в очереди: {queued} ({})\n", parts.join(", "))
        }
    };
    for s in r["skipped"].as_array().into_iter().flatten() {
        let why = match s["reason"].as_str().unwrap_or("") {
            "not_found" => "не найден в пространстве",
            "too_large" => "файл больше предела разбора — повтор не поможет",
            "blob_missing" => "файла всё ещё нет",
            "pending" => "уже в очереди на разбор",
            "done" => "разобран полностью",
            other => other,
        };
        out.push_str(&format!(
            "пропущен: d:{} — {why}\n",
            s["id"].as_str().unwrap_or("?")
        ));
    }
    out
}

/// `zam docs retry` (см. модуль).
pub fn retry(ctx: &Ctx, a: &RetryArgs) -> Result<(), CliError> {
    let space = super::transfer::space_of(ctx, a.space)?;
    let mut body = json!({});
    if !a.ids.is_empty() {
        body["ids"] = json!(a.ids);
    }
    if a.ocr {
        body["ocr"] = json!(true);
    }
    let r = ctx
        .client
        .post_json(&format!("/spaces/{space}/attachments/retry"), &body)
        .and_then(read_json)
        .map_err(|e| {
            let e = old_server(ctx, e, &[404, 405], "docs_retry", RETRY_OLD_SERVER);
            if a.ocr {
                old_server(ctx, e, &[400], "ocr", "сервер не умеет повторять страницы OCR: нужен выпуск с признаком ocr — обновите zam-server")
            } else {
                e
            }
        })?;
    if ctx.json {
        emit_json(&r)
    } else {
        emit(retry_text(&r).as_bytes())
    }
}

pub struct ImportArgs<'a> {
    pub files: &'a [PathBuf],
    pub to: &'a str,
    pub titles: &'a [String],
    pub no_original: bool,
}

/// Тело multipart: части `file` по порядку; (тип содержимого, длина, поток).
fn body(files: &[PathBuf], boundary: &str) -> Result<(u64, Box<dyn Read>), CliError> {
    let mut total = 0u64;
    let mut stream: Box<dyn Read> = Box::new(Cursor::new(Vec::new()));
    for path in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CliError::input(format!("нет имени файла: {}", path.display())))?
            .to_string();
        check_name(&name)?;
        let f = std::fs::File::open(path)
            .map_err(|e| CliError::input(format!("открытие {}: {e}", path.display())))?;
        let len = f
            .metadata()
            .map_err(|e| CliError::input(format!("{}: {e}", path.display())))?
            .len();
        let head = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        total += head.len() as u64 + len + 2;
        stream = Box::new(
            stream
                .chain(Cursor::new(head))
                .chain(f.take(len))
                .chain(Cursor::new(b"\r\n".to_vec())),
        );
    }
    let tail = format!("--{boundary}--\r\n").into_bytes();
    total += tail.len() as u64;
    Ok((total, Box::new(stream.chain(Cursor::new(tail)))))
}

pub fn import(ctx: &Ctx, a: &ImportArgs) -> Result<(), CliError> {
    if a.files.len() > FILES_MAX {
        return Err(CliError::input(format!(
            "не больше {FILES_MAX} файлов за раз"
        )));
    }
    if a.titles.len() > a.files.len() {
        return Err(CliError::input("заголовков (--title) больше, чем файлов"));
    }
    let loc = ctx.locate(a.to)?;
    ctx.ensure_solution(&loc)?;
    let (space, folder) = match loc {
        Loc::Path { space, path, .. } => (space, path),
        Loc::Node(_) => {
            return Err(CliError::input(
                "--to: папка вида [пространство:]путь, а не id узла",
            ));
        }
    };
    let boundary = format!("zam-{}", zam_core::Id::new());
    let (len, stream) = body(a.files, &boundary)?;
    let pv = ctx
        .client
        .send_multipart_waiting(
            &format!("/spaces/{space}/docs/import/preview"),
            &format!("multipart/form-data; boundary={boundary}"),
            len,
            stream,
            preview_wait(a.files.len()),
        )
        .and_then(read_json)
        .map_err(|e| {
            old_server(
                ctx,
                e,
                &[404, 405],
                "doc_import",
                "сервер не умеет импортировать документы: нужен 0.0.27-m8.6 или новее",
            )
        })?;
    let files = pv["files"].as_array().cloned().unwrap_or_default();
    let names: HashMap<u64, String> = files
        .iter()
        .filter_map(|f| Some((f["i"].as_u64()?, f["name"].as_str()?.to_string())))
        .collect();
    let items: Vec<Value> = files
        .iter()
        .filter(|f| f["ok"] == true)
        .filter_map(|f| {
            let i = f["i"].as_u64()?;
            let title = a.titles.get(usize::try_from(i).ok()?);
            let mut item = json!({ "i": i, "title": title });
            if f["recognize"] == true {
                item["recognize"] = json!(true);
            }
            Some(item)
        })
        .collect();
    let mut errors: Vec<Value> = files
        .iter()
        .filter(|f| f["ok"] != true)
        .map(|f| json!({ "i": f["i"], "reason": f["reason"] }))
        .collect();
    let mut created: Vec<Value> = Vec::new();
    if !items.is_empty() {
        let c = read_json(ctx.client.post_json_waiting(
            &format!("/spaces/{space}/docs/import/commit"),
            &json!({
                "token": pv["token"],
                "folder": folder,
                "attach_original": !a.no_original,
                "items": items,
            }),
            commit_wait(items.len()),
        )?)?;
        created = c["created"].as_array().cloned().unwrap_or_default();
        errors.extend(c["errors"].as_array().cloned().unwrap_or_default());
        if !created.is_empty() {
            ctx.note_write("doc");
        }
    }
    errors.sort_by_key(|e| e["i"].as_u64());
    if ctx.json {
        emit_json(&json!({ "files": files, "created": created, "errors": errors }))?;
    } else {
        let mut out = String::new();
        for c in &created {
            out.push_str(&format!(
                "создано: n:{} {}\n",
                c["id"].as_str().unwrap_or("?"),
                c["path"].as_str().unwrap_or("?")
            ));
            if let Some(w) = c["warnings"].as_array() {
                for w in w.iter().filter_map(Value::as_str) {
                    out.push_str(&format!("  предупреждение: {w}\n"));
                }
            }
        }
        for e in &errors {
            let name = e["i"]
                .as_u64()
                .and_then(|i| names.get(&i))
                .map_or("?", String::as_str);
            out.push_str(&format!(
                "не импортирован: {name} — {}\n",
                e["reason"].as_str().unwrap_or("причина не указана")
            ));
        }
        emit(out.as_bytes())?;
    }
    if created.is_empty() {
        return Err(CliError::input("ни один файл не импортирован"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_body_layout() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli/docs-body");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (p1, p2) = (dir.join("a b.txt"), dir.join("отчёт.md"));
        std::fs::write(&p1, b"one").unwrap();
        std::fs::write(&p2, "# два").unwrap();
        let (len, mut r) = body(&[p1, p2], "B").unwrap();
        let mut s = Vec::new();
        r.read_to_end(&mut s).unwrap();
        assert_eq!(s.len() as u64, len);
        let s = String::from_utf8(s).unwrap();
        assert!(s.starts_with(
            "--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a b.txt\"\r\n"
        ));
        assert!(s.contains("\r\n\r\none\r\n--B\r\n"));
        assert!(s.contains("filename=\"отчёт.md\""));
        assert!(s.ends_with("# два\r\n--B--\r\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// M8.10 §5.3: итог «Разобрать снова» — число и ненулевые причины по порядку сервера, ничего
    /// — «разбирать снова нечего»; пропущенные — строкой с понятной причиной.
    #[test]
    fn retry_text_reasons_and_skipped() {
        let r = json!({
            "queued": 3,
            "by_reason": {"parse_timeout": 2, "parse_crash": 0, "parse_oom": 0,
                          "blob_missing": 0, "partial": 1, "parse_error": 0, "unsupported": 0},
            "skipped": [],
        });
        assert_eq!(
            retry_text(&r),
            "снова в очереди: 3 (не уложились в срок: 2, разобраны не полностью: 1)\n"
        );
        let none = json!({
            "queued": 0,
            "by_reason": {},
            "skipped": [{"id": "01M8AAAAAAAAAAAAAAAAAAAAAA", "reason": "too_large"},
                        {"id": "01M8BBBBBBBBBBBBBBBBBBBBBB", "reason": "pdfium_unavailable"}],
        });
        assert_eq!(
            retry_text(&none),
            "разбирать снова нечего\n\
             пропущен: d:01M8AAAAAAAAAAAAAAAAAAAAAA — файл больше предела разбора — повтор не \
             поможет\n\
             пропущен: d:01M8BBBBBBBBBBBBBBBBBBBBBB — pdfium_unavailable\n"
        );
    }

    /// M8.9, волна правок стыков, W4: срок разбора, по которому ждётся `preview`, — умолчание
    /// сервера `[docs] timeout_ms`; ожидание — по числу файлов (без тестовой точки).
    #[test]
    fn parse_ms_matches_server() {
        assert_eq!(SERVER_PARSE_MS, zam_server::config::DOCS_TIMEOUT_MS_DEFAULT);
        if std::env::var_os("ZAM_TEST_DOCS_WAIT_UNIT_MS").is_none() {
            assert_eq!(preview_wait(1).as_secs(), 660);
            assert_eq!(preview_wait(50).as_secs(), 50 * 600 + 60);
            assert_eq!(commit_wait(3).as_secs(), 3 * 60 + 60);
        }
    }
}
