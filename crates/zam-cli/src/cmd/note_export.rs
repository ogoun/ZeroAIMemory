//! `zam export <заметка> --format md|pdf -o <файл>` (M8.6 §4, признак `note_export`): одна заметка
//! в файл — `GET /nodes/{id}/export` или `/nodes/by-path/export`. Заметка — `[пространство:]путь`
//! или `n:<id>`, как у `zam read`; без `--format` формат — по расширению `-o` (`.pdf` — PDF, иначе
//! Markdown) **[решение исполнителя M8.6]**.
//!
//! - Markdown — текст как сохранён (с frontmatter); по токену значения секретов заменены
//!   `‹secret›` (исходник — экспорт из WebUI); PDF собирает сервер (Typst, до минуты).
//! - Файл пишется в новый `<файл>.<pid>.part` рядом с целью, затем переименовывается: оборванная
//!   загрузка цель не трогает.
//! - Сервер без маршрута (404 и нет признака `note_export` в `/health`) — код 1 с пояснением.
use std::io::Write;
use std::path::Path;

use serde_json::json;

use super::{Ctx, emit, emit_json, old_server};
use crate::client::{CliError, EXIT_UNREACHABLE, Timeouts, into_reader};
use crate::target::Loc;

/// Сообщение для сервера без экспорта заметки.
pub const OLD_SERVER: &str =
    "сервер не поддерживает экспорт заметки (признак note_export): нужен zam-server M8.6 или новее";

/// Формат: явный `--format` или по расширению файла.
pub fn format_of(format: Option<&str>, out: &Path) -> &'static str {
    match format {
        Some("pdf") => "pdf",
        Some(_) => "md",
        None if out
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf")) =>
        {
            "pdf"
        }
        None => "md",
    }
}

pub fn run(ctx: &mut Ctx, note: &str, format: Option<&str>, out: &Path) -> Result<(), CliError> {
    if out.as_os_str().is_empty() || out.is_dir() {
        return Err(CliError::input("-o: нужен путь файла"));
    }
    let format = format_of(format, out);
    let loc = ctx.locate(note)?;
    // PDF сервер собирает до минуты: заголовки ответа — после сборки
    ctx.client.set_timeouts(Timeouts::Download);
    let resp = match &loc {
        Loc::Node(id) => ctx
            .client
            .get(&format!("/nodes/{id}/export"), &[("format", format)]),
        Loc::Path { space, path, .. } => ctx.client.get(
            "/nodes/by-path/export",
            &[("space", space), ("path", path), ("format", format)],
        ),
    };
    ctx.client.set_timeouts(Timeouts::Transfer);
    let resp = resp.map_err(|e| old_server(ctx, e, &[404], "note_export", OLD_SERVER))?;
    let (part, mut f) = super::transfer::create_part(out)
        .map_err(|e| CliError::config(format!("{}: {e}", out.display())))?;
    let res = (|| {
        let io = |e: std::io::Error| CliError::config(format!("{}: {e}", part.display()));
        let n = std::io::copy(&mut into_reader(resp), &mut f)
            .map_err(|e| CliError::new(EXIT_UNREACHABLE, format!("загрузка прервана: {e}")))?;
        f.flush().map_err(io)?;
        f.sync_all().map_err(io)?;
        drop(f);
        zam_core::fsx::rename_retry(&part, out, |_, _, _| {})
            .map_err(|e| CliError::config(format!("{}: {e}", out.display())))?;
        Ok(n)
    })();
    let bytes = match res {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    if ctx.json {
        return emit_json(&json!({
            "file": out.display().to_string(),
            "bytes": bytes,
            "format": format,
        }));
    }
    emit(format!("{} ({bytes} байт)\n", out.display()).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_by_flag_or_extension() {
        assert_eq!(format_of(Some("pdf"), Path::new("a.md")), "pdf");
        assert_eq!(format_of(Some("md"), Path::new("a.pdf")), "md");
        assert_eq!(format_of(None, Path::new("Отчёт.PDF")), "pdf");
        assert_eq!(format_of(None, Path::new("a.md")), "md");
        assert_eq!(format_of(None, Path::new("a")), "md");
    }
}
