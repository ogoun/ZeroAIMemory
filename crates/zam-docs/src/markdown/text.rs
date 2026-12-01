//! Текст, Markdown и исходники: раскодирование и абзацы как есть.
//!
//! Кодировка ([`decode`]): BOM UTF-8 или UTF-16; иначе UTF-8, если байты им являются (единичные
//! ошибки — замена, как у CSV); иначе однобайтовая кириллица по эвристике — CP866 (буквы в
//! `0x80–0xAF`), KOI8-R (строчные в `0xC0–0xDF`) или Windows-1251 (строчные в `0xE0–0xFF`);
//! мало байтов старше `0x7F` относительно латиницы — Windows-1252. Эвристика — с
//! предупреждением.

use encoding_rs::{Encoding, IBM866, KOI8_R, UTF_16BE, UTF_16LE, WINDOWS_1251, WINDOWS_1252};

use super::inline::code_block;
use super::{Md, Warnings};
use crate::ctx::Ctx;

/// Байты как текст; однобайтовая кодировка по эвристике — с предупреждением в `w`.
pub(crate) fn decode(bytes: &[u8], w: &mut Warnings) -> String {
    if let Some(b) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(b).into_owned();
    }
    match bytes {
        [0xFF, 0xFE, rest @ ..] => {
            return UTF_16LE.decode_without_bom_handling(rest).0.into_owned();
        }
        [0xFE, 0xFF, rest @ ..] => {
            return UTF_16BE.decode_without_bom_handling(rest).0.into_owned();
        }
        _ => {}
    }
    if mostly_utf8(bytes) {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let enc = guess_single_byte(bytes);
    w.push(format!(
        "кодировка не указана — определена как {}",
        enc.name().to_ascii_lowercase()
    ));
    enc.decode_without_bom_handling(bytes).0.into_owned()
}

/// UTF-8 с единичными ошибками (не больше 0,1 % байтов) — UTF-8.
fn mostly_utf8(b: &[u8]) -> bool {
    let Err(e) = std::str::from_utf8(b) else {
        return true;
    };
    if e.error_len().is_none() {
        return true;
    }
    let bad: usize = b.utf8_chunks().map(|c| c.invalid().len()).sum();
    bad.saturating_mul(1000) <= b.len()
}

/// Однобайтовая кодировка по распределению байтов старше `0x7F`.
pub(crate) fn guess_single_byte(b: &[u8]) -> &'static Encoding {
    let (mut latin, mut high) = (0usize, 0usize);
    let (mut dos, mut koi_lower, mut win_lower) = (0usize, 0usize, 0usize);
    for &c in b.iter().take(1 << 20) {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => latin += 1,
            0x80..=0xFF => {
                high += 1;
                match c {
                    0x80..=0xAF => dos += 1,
                    0xC0..=0xDF => koi_lower += 1,
                    0xE0..=0xFF => win_lower += 1,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    // латиница с редкими диакритиками — западная кодировка
    if high * 10 < latin * 3 {
        return WINDOWS_1252;
    }
    if dos * 2 > high {
        IBM866
    } else if koi_lower > win_lower * 2 {
        KOI8_R
    } else {
        WINDOWS_1251
    }
}

/// Простой текст: абзацы через пустую строку как есть (строки абзаца — через перевод строки).
pub(crate) fn plain(bytes: &[u8], md: &mut Md, w: &mut Warnings, ctx: &mut Ctx) -> Option<String> {
    let text = decode(bytes, w);
    let mut para = String::new();
    for line in text.lines() {
        if !ctx.tick() || md.full() {
            break;
        }
        let line = line.trim_end();
        if line.trim().is_empty() {
            md.block(&para);
            para.clear();
            continue;
        }
        if !para.is_empty() {
            para.push('\n');
        }
        para.push_str(line.trim_end_matches('\u{1A}'));
    }
    md.block(&para);
    None
}

/// Конец frontmatter (`---` … `---`) в начале текста, байт; без frontmatter — 0.
pub(crate) fn frontmatter_end(s: &str) -> usize {
    let Some(rest) = s.strip_prefix("---\n") else {
        return 0;
    };
    let mut at = 4;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        let l = line.trim_end();
        if l == "---" || l == "..." {
            return at;
        }
    }
    0
}

/// Markdown как есть (переводы строк — `\n`); заголовок — `title:` frontmatter или первый `# `.
pub(crate) fn markdown(bytes: &[u8], md: &mut Md, w: &mut Warnings) -> Option<String> {
    let text = decode(bytes, w).replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim_start_matches('\u{FEFF}');
    let fm_end = frontmatter_end(text);
    let mut title = text[..fm_end].lines().find_map(|l| {
        let v = l.strip_prefix("title:")?.trim();
        let v = v
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(v);
        (!v.is_empty()).then(|| v.to_string())
    });
    if title.is_none() {
        let mut fence = false;
        for l in text[fm_end..].lines() {
            let t = l.trim_start();
            if t.starts_with("```") || t.starts_with("~~~") {
                fence = !fence;
                continue;
            }
            if !fence && let Some(h) = t.strip_prefix("# ") {
                title = Some(super::inline::unescape(
                    h.trim().trim_end_matches('#').trim(),
                ));
                break;
            }
        }
    }
    md.block(text);
    title
}

/// Исходник или файл настроек: один блок кода с языком по расширению.
pub(crate) fn code(bytes: &[u8], name: &str, md: &mut Md, w: &mut Warnings) -> Option<String> {
    let text = decode(bytes, w).replace("\r\n", "\n");
    if text.trim().is_empty() {
        return None;
    }
    md.block(&code_block(&super::detect::code_lang(name), &text));
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        let mut w = Warnings::default();
        assert_eq!(decode(b"\xEF\xBB\xBFtext", &mut w), "text");
        assert_eq!(decode(&[0xFF, 0xFE, 0x11, 0x04], &mut w), "Б");
        assert!(w.0.is_empty());
        // «Привет мир» в Windows-1251 и KOI8-R, CP866
        let (win, _, _) = WINDOWS_1251.encode("Привет, мир! Текст");
        assert_eq!(decode(&win, &mut w), "Привет, мир! Текст");
        assert!(w.0[0].contains("windows-1251"), "{:?}", w.0);
        let (koi, _, _) = KOI8_R.encode("привет, мир! текст");
        assert_eq!(decode(&koi, &mut Warnings::default()), "привет, мир! текст");
        let (dos, _, _) = IBM866.encode("привет, мир! текст");
        assert_eq!(decode(&dos, &mut Warnings::default()), "привет, мир! текст");
        let (lat, _, _) = WINDOWS_1252.encode("Café crème brûlée and some more text");
        assert_eq!(
            decode(&lat, &mut Warnings::default()),
            "Café crème brûlée and some more text"
        );
    }

    #[test]
    fn markdown_title_and_frontmatter() {
        let mut md = Md::new(1 << 20);
        let t = markdown(
            b"---\ntitle: \"Mine\"\ntags: [a]\n---\n# Other\n",
            &mut md,
            &mut Warnings::default(),
        );
        assert_eq!(t.as_deref(), Some("Mine"));
        assert_eq!(
            md.finish().0,
            "---\ntitle: \"Mine\"\ntags: [a]\n---\n# Other\n"
        );
        let mut md = Md::new(1 << 20);
        let t = markdown(
            b"```\n# no\n```\n# Yes \\#1\n",
            &mut md,
            &mut Warnings::default(),
        );
        assert_eq!(t.as_deref(), Some("Yes #1"));
        assert_eq!(frontmatter_end("---\na: 1\n---\nx"), 13);
        assert_eq!(frontmatter_end("--- x"), 0);
    }
}
