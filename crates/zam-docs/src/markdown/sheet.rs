//! Таблицы (XLSX, XLS, ODS, CSV/TSV) → `## <лист>` и таблица Markdown на лист.
//!
//! Ячейки приходят от общих разборщиков листов ([`crate::sheet::feed`]) приёмником
//! [`crate::sheet::Sink`]; пустые строки пропускаются, хвостовые пустые столбцы отбрасываются.
//! Пределы — [`super::MdOptions::sheet_rows`] строк под шапкой и
//! [`super::MdOptions::sheet_cols`] столбцов на лист: сверх них — обрезка и предупреждение
//! «таблица «…» обрезана до N строк». У CSV один безымянный лист — без заголовка `##`.

use super::inline::{escape_cell, table};
use super::{ImportKind, Md, MdOptions, Warnings, props};
use crate::cfb::Cfb;
use crate::ctx::Ctx;
use crate::ooxml::Package;
use crate::sheet::{Sink, feed};
use crate::{DocError, DocKind};

struct MdSheets<'a> {
    md: &'a mut Md,
    w: &'a mut Warnings,
    rows_max: usize,
    cols_max: usize,
    named: bool,
    name: String,
    rows: Vec<Vec<String>>,
    row: Vec<(u32, String)>,
    cell: Option<(u32, String)>,
    cut_rows: bool,
    cut_cols: bool,
    sheets: usize,
}

impl Sink for MdSheets<'_> {
    fn sheet(&mut self, name: &str, _ctx: &mut Ctx) -> bool {
        self.name = name.to_string();
        self.rows.clear();
        self.cut_rows = false;
        self.cut_cols = false;
        !self.md.full()
    }

    fn open(&mut self, _row: u32, col: u32, _ctx: &mut Ctx) {
        if self.rows.len() > self.rows_max {
            self.cut_rows = true;
            return;
        }
        if col as usize >= self.cols_max {
            self.cut_cols = true;
            return;
        }
        self.cell = Some((col, String::new()));
    }

    fn text(&mut self, s: &str, _ctx: &mut Ctx) {
        if let Some((_, c)) = &mut self.cell
            && c.len() < 32 * 1024
        {
            c.push_str(s);
        }
    }

    fn close(&mut self, _ctx: &mut Ctx) {
        if let Some((col, text)) = self.cell.take()
            && !text.trim().is_empty()
        {
            self.row.push((col, escape_cell(&text)));
        }
    }

    fn end_row(&mut self, _row: u32, _ctx: &mut Ctx) {
        let cells = std::mem::take(&mut self.row);
        let Some(width) = cells.iter().map(|(c, _)| *c as usize + 1).max() else {
            return;
        };
        if self.rows.len() > self.rows_max {
            self.cut_rows = true;
            return;
        }
        let mut row = vec![String::new(); width];
        for (c, t) in cells {
            row[c as usize] = t;
        }
        self.rows.push(row);
    }

    fn end_sheet(&mut self, _ctx: &mut Ctx) {
        let rows = std::mem::take(&mut self.rows);
        if rows.is_empty() {
            return;
        }
        self.sheets += 1;
        if self.named {
            self.md.heading(2, &self.name);
        }
        self.md.block(&table(&rows));
        let what = if self.named {
            format!("таблица «{}»", self.name)
        } else {
            "таблица".to_string()
        };
        if self.cut_rows {
            self.w
                .push(format!("{what} обрезана до {} строк", self.rows_max));
        }
        if self.cut_cols {
            self.w
                .push(format!("{what} обрезана до {} столбцов", self.cols_max));
        }
    }
}

/// Листы книги вида `kind`; заголовок — из свойств книги.
pub(crate) fn convert(
    kind: ImportKind,
    bytes: &[u8],
    opts: &MdOptions,
    md: &mut Md,
    w: &mut Warnings,
    ctx: &mut Ctx,
) -> Result<Option<String>, super::Refusal> {
    let dk = match kind {
        ImportKind::Xlsx => DocKind::Xlsx,
        ImportKind::Xls => DocKind::Xls,
        ImportKind::Ods => DocKind::Ods,
        _ => DocKind::Csv,
    };
    let title = match dk {
        DocKind::Xlsx => Package::open(bytes, ctx)?
            .and_then(|mut p| props::ooxml_title(&mut p, ctx).ok().flatten()),
        DocKind::Ods => Package::open(bytes, ctx)?
            .and_then(|mut p| props::odf_title(&mut p, ctx).ok().flatten()),
        DocKind::Xls => Cfb::open(bytes, ctx)
            .ok()
            .and_then(|c| props::ole_title(&c, ctx)),
        _ => None,
    };
    let mut sink = MdSheets {
        md,
        w,
        rows_max: opts.sheet_rows,
        cols_max: opts.sheet_cols.max(1),
        named: dk != DocKind::Csv,
        name: String::new(),
        rows: Vec::new(),
        row: Vec::new(),
        cell: None,
        cut_rows: false,
        cut_cols: false,
        sheets: 0,
    };
    match feed(dk, bytes, &mut sink, ctx) {
        Ok(()) => {}
        Err(DocError::Malformed(m)) if m.starts_with("xls") || m.starts_with("cfb") => {
            return Err(super::Refusal::Damaged);
        }
        Err(e) => return Err(e.into()),
    }
    Ok(title)
}

/// Книга зашифрована (`skipped: Workbook` XLS, `skipped: EncryptedPackage`).
pub(crate) fn encrypted(parse_warnings: &[String]) -> bool {
    parse_warnings
        .iter()
        .any(|w| w == "skipped: Workbook" || w == "skipped: EncryptedPackage")
}
