//! Заголовок документа из свойств: `docProps/core.xml` (OOXML, `dc:title`), `meta.xml` (ODF,
//! `dc:title`) и поток `\x05SummaryInformation` составного документа OLE (`PIDSI_TITLE`).

use crate::DocError;
use crate::cfb::Cfb;
use crate::ctx::Ctx;
use crate::ooxml::{Ev, Package, Xml, local};

/// Предел текста свойства, символов (дальше — не заголовок, а мусор).
const PROP_MAX: usize = 4096;
/// Предел потока свойств OLE, байт.
const SUMMARY_MAX: usize = 1 << 20;

/// Текст первого элемента `dc:title` части `name` (`None` — нет части или элемента).
fn dc_title(pkg: &mut Package, name: &str, ctx: &mut Ctx) -> Result<Option<String>, DocError> {
    let Some(part) = pkg.read(name, ctx)? else {
        return Ok(None);
    };
    let mut xml = Xml::new(&part, ctx);
    let mut inside = false;
    let mut out = String::new();
    while let Some(ev) = xml.next(ctx)? {
        match ev {
            Ev::Start(e) if local(&e) == "title" => inside = true,
            Ev::End(n) if inside && n == "title" => return Ok(Some(out)),
            Ev::Text(t) if inside && out.len() < PROP_MAX => out.push_str(&t),
            _ => {}
        }
    }
    Ok(None)
}

/// Заголовок OOXML: часть свойств по отношению `core-properties` корня, иначе
/// `docProps/core.xml`.
pub(crate) fn ooxml_title(pkg: &mut Package, ctx: &mut Ctx) -> Result<Option<String>, DocError> {
    let core = pkg
        .rels("", ctx)?
        .into_iter()
        .find(|r| r.kind == "core-properties")
        .map(|r| r.target)
        .filter(|t| pkg.has(t))
        .unwrap_or_else(|| "docProps/core.xml".to_string());
    dc_title(pkg, &core, ctx)
}

/// Заголовок ODF: `meta.xml`.
pub(crate) fn odf_title(pkg: &mut Package, ctx: &mut Ctx) -> Result<Option<String>, DocError> {
    dc_title(pkg, "meta.xml", ctx)
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Заголовок из `SummaryInformation` (MS-OLEPS): первая секция, свойство 2 (`VT_LPSTR` в
/// кодировке свойства 1 `CODEPAGE` или `VT_LPWSTR`).
pub(crate) fn ole_title(cfb: &Cfb, ctx: &mut Ctx) -> Option<String> {
    let i = cfb.find(&["\u{5}SummaryInformation"])?;
    let b = cfb.read(i, ctx).ok()?;
    let b = &b[..b.len().min(SUMMARY_MAX)];
    summary_title(b)
}

/// Разбор потока свойств (вынесен ради тестов).
pub(crate) fn summary_title(b: &[u8]) -> Option<String> {
    if u16_at(b, 0)? != 0xFFFE || u32_at(b, 24)? == 0 {
        return None;
    }
    let sec = u32_at(b, 44)? as usize;
    let count = (u32_at(b, sec + 4)? as usize).min(1024);
    let mut codepage = 1252u16;
    let mut title_at = None;
    for k in 0..count {
        let id = u32_at(b, sec + 8 + k * 8)?;
        let off = sec + u32_at(b, sec + 12 + k * 8)? as usize;
        match id {
            1 if (u32_at(b, off)? & 0xFFFF) == 2 => codepage = u16_at(b, off + 4)?,
            2 => title_at = Some(off),
            _ => {}
        }
    }
    let off = title_at?;
    let ty = u32_at(b, off)? & 0xFFFF;
    let n = (u32_at(b, off + 4)? as usize).min(PROP_MAX);
    let s = match ty {
        0x1E => {
            let raw = b.get(off + 8..off + 8 + n)?;
            let raw = raw.split(|&c| c == 0).next().unwrap_or_default();
            match codepage {
                1200 => encoding_rs::UTF_16LE
                    .decode_without_bom_handling(raw)
                    .0
                    .into_owned(),
                65001 => String::from_utf8_lossy(raw).into_owned(),
                cp => crate::xls::codepage(cp)
                    .decode_without_bom_handling(raw)
                    .0
                    .into_owned(),
            }
        }
        0x1F => {
            let raw = b.get(off + 8..off + 8 + n * 2)?;
            let units: Vec<u16> = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .take_while(|&u| u != 0)
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => return None,
    };
    Some(s)
}

/// Поток `SummaryInformation` с заголовком `title` в Windows-1251 (тесты импорта DOC и XLS).
#[cfg(test)]
pub(crate) fn summary_stream(title: &str) -> Vec<u8> {
    let (raw, _, _) = encoding_rs::WINDOWS_1251.encode(title);
    let mut sec = Vec::new();
    // размер, число свойств, пары (id, смещение): CODEPAGE и TITLE
    let props_at = 8 + 2 * 8;
    let cp_at = props_at;
    let title_at = cp_at + 8;
    let mut body = Vec::new();
    body.extend_from_slice(&2u32.to_le_bytes());
    body.extend_from_slice(&1251u16.to_le_bytes());
    body.extend_from_slice(&[0, 0]);
    body.extend_from_slice(&0x1Eu32.to_le_bytes());
    body.extend_from_slice(&(raw.len() as u32 + 1).to_le_bytes());
    body.extend_from_slice(&raw);
    body.push(0);
    while body.len() % 4 != 0 {
        body.push(0);
    }
    sec.extend_from_slice(&((props_at + body.len()) as u32).to_le_bytes());
    sec.extend_from_slice(&2u32.to_le_bytes());
    sec.extend_from_slice(&1u32.to_le_bytes());
    sec.extend_from_slice(&(cp_at as u32).to_le_bytes());
    sec.extend_from_slice(&2u32.to_le_bytes());
    sec.extend_from_slice(&(title_at as u32).to_le_bytes());
    sec.extend_from_slice(&body);
    let mut out = Vec::new();
    out.extend_from_slice(&0xFFFEu16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&[0x11u8; 16]);
    out.extend_from_slice(&48u32.to_le_bytes());
    out.extend_from_slice(&sec);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_information_title() {
        assert_eq!(
            summary_title(&summary_stream("Годовой отчёт")).as_deref(),
            Some("Годовой отчёт")
        );
        assert_eq!(summary_title(b"garbage"), None);
    }
}
