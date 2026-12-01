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
        .send_multipart(
            &format!("/spaces/{space}/docs/import/preview"),
            &format!("multipart/form-data; boundary={boundary}"),
            len,
            stream,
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
            Some(json!({ "i": i, "title": title }))
        })
        .collect();
    let mut errors: Vec<Value> = files
        .iter()
        .filter(|f| f["ok"] != true)
        .map(|f| json!({ "i": f["i"], "reason": f["reason"] }))
        .collect();
    let mut created: Vec<Value> = Vec::new();
    if !items.is_empty() {
        let c = read_json(ctx.client.post_json(
            &format!("/spaces/{space}/docs/import/commit"),
            &json!({
                "token": pv["token"],
                "folder": folder,
                "attach_original": !a.no_original,
                "items": items,
            }),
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
}
