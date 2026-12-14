//! `zam attach <target-заметки> <файл>` — загрузка вложения потоком.
//!
//! Multipart собирается вручную: префикс (поле `node`, заголовок части `file`),
//! файл как reader, суффикс; длина известна заранее (`Content-Length`, без chunked).
//! Печатается ссылка `_attachments/…` для вставки в Markdown (`--json` — ответ сервера).
use std::io::Read;
use std::path::Path;

use serde_json::{Value, json};

use super::{Ctx, emit, emit_json, old_server};
use crate::client::{CliError, read_json};

/// Части тела multipart вокруг содержимого файла.
pub struct Multipart {
    pub content_type: String,
    pub head: Vec<u8>,
    pub tail: Vec<u8>,
}

/// Имя файла для заголовка части: кавычки, `\` и управляющие символы недопустимы.
pub(crate) fn check_name(name: &str) -> Result<(), CliError> {
    if name.is_empty()
        || name
            .chars()
            .any(|c| c == '"' || c == '\\' || c.is_control())
    {
        return Err(CliError::input(format!(
            "недопустимое имя файла вложения: {name:?}"
        )));
    }
    Ok(())
}

pub fn multipart(boundary: &str, node: &str, filename: &str) -> Multipart {
    let head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"node\"\r\n\r\n{node}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    );
    Multipart {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        head: head.into_bytes(),
        tail: format!("\r\n--{boundary}--\r\n").into_bytes(),
    }
}

pub struct AttachArgs<'a> {
    pub target: &'a str,
    pub file: &'a Path,
    pub recognize: bool,
    pub keep_original: bool,
    pub append: bool,
    pub no_wait: bool,
}

pub fn run(ctx: &Ctx, a: AttachArgs<'_>) -> Result<(), CliError> {
    let file = a.file;
    let filename = file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CliError::input(format!("нет имени файла: {}", file.display())))?
        .to_string();
    check_name(&filename)?;
    let f = std::fs::File::open(file)
        .map_err(|e| CliError::input(format!("открытие {}: {e}", file.display())))?;
    let len = f
        .metadata()
        .map_err(|e| CliError::input(format!("{}: {e}", file.display())))?
        .len();
    let loc = ctx.locate(a.target)?;
    let node = ctx.node_id(&loc)?;
    // граница — случайный id: в содержимом файла не встречается на практике
    let boundary = format!("zam-{}", zam_core::Id::new());
    let mut mp = multipart(&boundary, &node, &filename);
    let path = if a.recognize {
        mp.head = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n"
        ).into_bytes();
        format!(
            "/nodes/{node}/recognize?keep_original={}&append={}&insert={}",
            a.keep_original, a.append, a.append
        )
    } else {
        "/blobs".into()
    };
    let total = mp.head.len() as u64 + len + mp.tail.len() as u64;
    let body = std::io::Cursor::new(mp.head)
        .chain(f.take(len))
        .chain(std::io::Cursor::new(mp.tail));
    let mut v = read_json(
        ctx.client
            .send_multipart(&path, &mp.content_type, total, body)?,
    )
    .map_err(|e| {
        if a.recognize {
            old_server(
                ctx,
                e,
                &[404, 405],
                "attach_recognize",
                "сервер не умеет распознавать вложения: нужен выпуск с признаком attach_recognize — обновите zam-server",
            )
        } else {
            e
        }
    })?;
    if a.recognize && !a.no_wait {
        let id = v["id"].as_str().unwrap_or_default().to_string();
        let space = v["space"].as_str().unwrap_or_default().to_string();
        let status_path = format!("/spaces/{space}/recognize/{id}");
        loop {
            if matches!(v["state"].as_str(), Some("ready" | "inserted" | "taken")) {
                if a.append {
                    break;
                }
                v = read_json(ctx.client.get(&format!("{status_path}/markdown"), &[])?)?;
                break;
            }
            if matches!(
                v["state"].as_str(),
                Some("failed" | "too_large" | "cancelled" | "expired")
            ) {
                return Err(CliError::input(format!(
                    "распознавание не выполнено: {}",
                    v["reason"]
                        .as_str()
                        .unwrap_or(v["state"].as_str().unwrap_or("failed"))
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
            v = read_json(ctx.client.get(&status_path, &[])?)?;
        }
    }
    if ctx.json {
        return emit_json(&v);
    }
    if a.recognize {
        if let Some(markdown) = v["markdown"].as_str() {
            return emit(format!("{markdown}\n").as_bytes());
        }
        let id = v["id"].as_str().unwrap_or_default();
        return emit(format!("задание распознавания: {id}\n").as_bytes());
    }
    let link = v["link"].as_str().unwrap_or_default();
    emit(format!("{link}\n").as_bytes())
}

pub enum RecognizeAction {
    List,
    Status(String),
    Cancel(String),
    Retry(String),
}

/// Управление заданиями `zam attach --recognize`.
pub fn recognize(ctx: &Ctx, space: Option<&str>, action: RecognizeAction) -> Result<(), CliError> {
    let space = super::transfer::space_of(ctx, space)?;
    let base = format!("/spaces/{space}/recognize");
    let (path, result) = match action {
        RecognizeAction::List => (base.clone(), ctx.client.get(&base, &[])),
        RecognizeAction::Status(id) => {
            let path = format!("{base}/{id}");
            (path.clone(), ctx.client.get(&path, &[]))
        }
        RecognizeAction::Cancel(id) => {
            let path = format!("{base}/{id}");
            (path.clone(), ctx.client.delete(&path))
        }
        RecognizeAction::Retry(id) => {
            let path = format!("{base}/{id}/retry");
            (path.clone(), ctx.client.post_json(&path, &json!({})))
        }
    };
    let v = result.and_then(read_json).map_err(|e| {
        old_server(
            ctx,
            e,
            &[404, 405],
            "attach_recognize",
            "сервер не умеет управлять распознаванием: нужен выпуск с признаком attach_recognize — обновите zam-server",
        )
    })?;
    if ctx.json {
        return emit_json(&v);
    }
    if path == base {
        let jobs = v["jobs"].as_array().cloned().unwrap_or_default();
        if jobs.is_empty() {
            return emit("заданий распознавания нет\n".as_bytes());
        }
        let mut out = String::new();
        for job in jobs {
            out.push_str(&recognize_line(&job));
        }
        emit(out.as_bytes())
    } else {
        emit(recognize_line(&v).as_bytes())
    }
}

fn recognize_line(v: &Value) -> String {
    let id = v["id"].as_str().unwrap_or("?");
    let name = v["filename"].as_str().unwrap_or("");
    let state = v["state"].as_str().unwrap_or("unknown");
    let pages = match (v["pages_done"].as_u64(), v["pages_total"].as_u64()) {
        (Some(done), Some(total)) if total > 0 => format!(", страницы {done}/{total}"),
        _ => String::new(),
    };
    let reason = v["reason"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| format!(", причина: {s}"))
        .unwrap_or_default();
    format!("{id}  {state}  {name}{pages}{reason}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_layout() {
        let mp = multipart("B", "ID", "a b.png");
        let head = String::from_utf8(mp.head).unwrap();
        assert!(head.starts_with(
            "--B\r\nContent-Disposition: form-data; name=\"node\"\r\n\r\nID\r\n--B\r\n"
        ));
        assert!(head.contains("name=\"file\"; filename=\"a b.png\"\r\n"));
        assert!(head.ends_with("\r\n\r\n"));
        assert_eq!(mp.tail, b"\r\n--B--\r\n");
        assert_eq!(mp.content_type, "multipart/form-data; boundary=B");
    }

    #[test]
    fn bad_names() {
        for n in ["", "a\"b", "a\\b", "a\nb"] {
            assert!(check_name(n).is_err(), "{n:?}");
        }
        assert!(check_name("схема 1.png").is_ok());
    }
}
