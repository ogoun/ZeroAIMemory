//! Word 97–2003 (`.doc`, MS-DOC) → текст абзацами, best-effort: форматирование, заголовки и
//! списки не восстанавливаются (предупреждение).
//!
//! Разбор: поток `WordDocument` — FIB (`wIdent = 0xA5EC`, `nFib ≥ 0x00C1`: Word 97 и новее; Word
//! 6/95 — «не поддерживается»), флаги `fEncrypted`/`fObfuscated` — «зашифрован», `fWhichTblStm`
//! — поток таблиц `0Table`/`1Table`; `ccpText` — длина основного текста; `fcClx`/`lcbClx` —
//! таблица кусков (`Clx` → `Pcdt` → `PlcPcd`): куски сжатые (Windows-1252, байт на символ) или
//! UTF-16LE. Служебные символы: `\r` и `\x0C` — конец абзаца, `\x07` — конец ячейки (две подряд —
//! конец строки таблицы), `\x0B` — перенос строки, поля `\x13 инструкция \x14 результат \x15` —
//! только результат; картинки и объекты (`\x01`, `\x08`) пропускаются. Заголовок — свойство Title
//! из `SummaryInformation`. Смещения и длины проверяются по потокам; символов — не больше
//! `max_chars`.

use encoding_rs::WINDOWS_1252;

use super::inline::escape_text;
use super::{Md, Refusal, W_PLAIN, Warnings, props};
use crate::cfb::Cfb;
use crate::ctx::Ctx;

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Номер пары `fcClx`/`lcbClx` в `FibRgFcLcb97`.
const CLX_PAIR: usize = 33;

pub(crate) fn convert(
    bytes: &[u8],
    md: &mut Md,
    w: &mut Warnings,
    ctx: &mut Ctx,
) -> Result<Option<String>, Refusal> {
    let cfb = Cfb::open(bytes, ctx)?;
    let title = props::ole_title(&cfb, ctx);
    let wd = cfb.find(&["WordDocument"]).ok_or(Refusal::Damaged)?;
    let wd = cfb.read(wd, ctx)?;
    let text = main_text(&cfb, &wd, ctx)?;
    drop(wd);
    write_paragraphs(&text, md, ctx);
    w.push(W_PLAIN);
    Ok(title)
}

/// Основной текст документа по таблице кусков.
fn main_text(cfb: &Cfb, wd: &[u8], ctx: &mut Ctx) -> Result<String, Refusal> {
    let bad = || Refusal::Damaged;
    if u16_at(wd, 0).ok_or_else(bad)? != 0xA5EC {
        return Err(Refusal::Damaged);
    }
    if u16_at(wd, 2).ok_or_else(bad)? < 0x00C1 {
        return Err(Refusal::Unsupported);
    }
    let flags = u16_at(wd, 0x0A).ok_or_else(bad)?;
    if flags & 0x0100 != 0 || flags & 0x8000 != 0 {
        return Err(Refusal::Encrypted);
    }
    let table_name = if flags & 0x0200 != 0 {
        "1Table"
    } else {
        "0Table"
    };
    let csw = usize::from(u16_at(wd, 32).ok_or_else(bad)?);
    let lw_at = 34 + csw * 2;
    let cslw = usize::from(u16_at(wd, lw_at).ok_or_else(bad)?);
    let lw = lw_at + 2;
    let ccp_text = u32_at(wd, lw + 3 * 4).ok_or_else(bad)? as usize;
    let rg_at = lw + cslw * 4;
    let cb_rg = usize::from(u16_at(wd, rg_at).ok_or_else(bad)?);
    if cb_rg <= CLX_PAIR {
        return Err(Refusal::Damaged);
    }
    let rg = rg_at + 2;
    let fc_clx = u32_at(wd, rg + CLX_PAIR * 8).ok_or_else(bad)? as usize;
    let lcb_clx = u32_at(wd, rg + CLX_PAIR * 8 + 4).ok_or_else(bad)? as usize;
    let tbl = cfb.find(&[table_name]).ok_or_else(bad)?;
    let tbl = cfb.read(tbl, ctx)?;
    let clx = tbl
        .get(fc_clx..fc_clx.checked_add(lcb_clx).ok_or_else(bad)?)
        .ok_or_else(bad)?;
    // `Clx`: `Prc` (0x01, cbGrpprl) повторяются, затем `Pcdt` (0x02, lcb, PlcPcd)
    let mut i = 0;
    let plc = loop {
        match clx.get(i) {
            Some(1) => {
                let cb = u16_at(clx, i + 1).ok_or_else(bad)? as i16;
                i += 3 + usize::try_from(cb.max(0)).unwrap_or(0);
            }
            Some(2) => {
                let lcb = u32_at(clx, i + 1).ok_or_else(bad)? as usize;
                break clx
                    .get(i + 5..(i + 5).checked_add(lcb).ok_or_else(bad)?)
                    .ok_or_else(bad)?;
            }
            _ => return Err(Refusal::Damaged),
        }
    };
    if plc.len() < 4 {
        return Err(Refusal::Damaged);
    }
    let n = (plc.len() - 4) / 12;
    let max_chars = usize::try_from(ctx.limits.max_chars).unwrap_or(usize::MAX);
    let mut out = String::new();
    let mut chars = 0usize;
    for k in 0..n {
        if !ctx.tick() {
            break;
        }
        let cp0 = u32_at(plc, k * 4).ok_or_else(bad)? as usize;
        let cp1 = u32_at(plc, (k + 1) * 4).ok_or_else(bad)? as usize;
        if cp0 >= ccp_text || cp1 <= cp0 {
            continue;
        }
        let len = (cp1.min(ccp_text) - cp0).min(max_chars.saturating_sub(chars));
        if len == 0 {
            ctx.truncated("max_chars");
            break;
        }
        let pcd = 4 * (n + 1) + k * 8;
        let fcv = u32_at(plc, pcd + 2).ok_or_else(bad)?;
        let compressed = fcv & 0x4000_0000 != 0;
        let fc = (fcv & 0x3FFF_FFFF) as usize;
        if compressed {
            let start = fc / 2;
            let Some(raw) = wd.get(start..start + len) else {
                continue;
            };
            out.push_str(&WINDOWS_1252.decode_without_bom_handling(raw).0);
        } else {
            let Some(raw) = wd.get(fc..fc + len * 2) else {
                continue;
            };
            let units: Vec<u16> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            out.push_str(&String::from_utf16_lossy(&units));
        }
        chars += len;
    }
    Ok(out)
}

/// Текст со служебными символами Word → абзацы в `md`.
fn write_paragraphs(text: &str, md: &mut Md, ctx: &mut Ctx) {
    let mut para = String::new();
    // поля: `true` — уже результат (после `\x14`)
    let mut fields: Vec<bool> = Vec::new();
    let mut last_cell = false;
    let flush = |para: &mut String, md: &mut Md| {
        let p = std::mem::take(para);
        let p = p.trim().trim_end_matches('|').trim();
        if !p.is_empty() {
            md.block(&escape_text(p));
        }
    };
    for c in text.chars() {
        if !ctx.tick() || md.full() {
            break;
        }
        match c {
            '\u{13}' => {
                fields.push(false);
                continue;
            }
            '\u{14}' => {
                if let Some(f) = fields.last_mut() {
                    *f = true;
                }
                continue;
            }
            '\u{15}' => {
                fields.pop();
                continue;
            }
            _ => {}
        }
        if fields.iter().any(|f| !f) {
            continue;
        }
        let cell = c == '\u{07}';
        match c {
            '\r' | '\u{0C}' => flush(&mut para, md),
            '\u{07}' if last_cell => flush(&mut para, md),
            '\u{07}' => para.push_str(" | "),
            '\u{0B}' => para.push('\n'),
            '\u{1E}' => para.push('-'),
            '\u{A0}' | '\t' => para.push(' '),
            c if c.is_control() => {}
            c => para.push(c),
        }
        last_cell = cell && !last_cell;
    }
    flush(&mut para, md);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_characters() {
        let limits = crate::Limits::default();
        let mut ctx = Ctx::new(
            &limits,
            std::time::Instant::now() + std::time::Duration::from_secs(10),
        );
        let mut md = Md::new(1 << 20);
        write_paragraphs(
            "Первый\u{0B}строка\r\u{13} HYPERLINK \"x\" \u{14}ссылка\u{15} и \u{01}текст\r\
             a\u{07}b\u{07}\u{07}\u{0C}конец",
            &mut md,
            &mut ctx,
        );
        assert_eq!(
            md.finish().0,
            "Первый\\\nстрока\n\nссылка и текст\n\na | b\n\nконец\n"
        );
    }
}
