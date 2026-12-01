//! EPUB → Markdown: `META-INF/container.xml` → пакет OPF → главы в порядке `spine` через
//! HTML-преобразование ([`super::html::Conv`], заголовки глав на уровень ниже: `#` — книга).
//!
//! Главы с защитой (DRM: `META-INF/encryption.xml` шифрует документы глав, а не только шрифты)
//! — [`Refusal::Encrypted`]. Заголовок — `dc:title` пакета.

use std::collections::HashMap;

use super::html::Conv;
use super::{Md, Refusal, W_IMAGES, Warnings};
use crate::ctx::Ctx;
use crate::ooxml::{Ev, Package, Xml, attr, local};

/// Путь `href` относительно каталога `dir` (без `..` выше корня), %-коды раскрыты.
fn join(dir: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or_default();
    let mut parts: Vec<String> = if href.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    for seg in percent_decode(href).split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s.to_string()),
        }
    }
    parts.join("/")
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let hex = |c: &u8| (*c as char).to_digit(16);
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).and_then(hex), b.get(i + 2).and_then(hex))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn convert(
    bytes: &[u8],
    md: &mut Md,
    w: &mut Warnings,
    ctx: &mut Ctx,
) -> Result<Option<String>, Refusal> {
    let Some(mut pkg) = Package::open(bytes, ctx)? else {
        return Ok(None);
    };
    // корневой пакет OPF
    let container = pkg
        .read("META-INF/container.xml", ctx)?
        .ok_or(Refusal::Damaged)?;
    let mut opf_path = None;
    let mut xml = Xml::new(&container, ctx);
    while let Some(ev) = xml.next(ctx)? {
        if let Ev::Start(e) | Ev::Empty(e) = ev
            && local(&e) == "rootfile"
            && let Some(p) = attr(&e, "full-path")
        {
            opf_path = Some(p);
            break;
        }
    }
    drop(xml);
    let opf_path = opf_path.ok_or(Refusal::Damaged)?;
    let opf = pkg.read(&opf_path, ctx)?.ok_or(Refusal::Damaged)?;
    let dir = opf_path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let mut title: Option<String> = None;
    let mut in_title = false;
    let mut items: HashMap<String, (String, String)> = HashMap::new();
    let mut spine: Vec<String> = Vec::new();
    let mut xml = Xml::new(&opf, ctx);
    while let Some(ev) = xml.next(ctx)? {
        match ev {
            Ev::Start(e) if local(&e) == "title" && title.is_none() => in_title = true,
            Ev::Text(t) if in_title => {
                let s = title.get_or_insert_with(String::new);
                if s.len() < 4096 {
                    s.push_str(&t);
                }
            }
            Ev::End(n) if n == "title" => in_title = false,
            Ev::Start(e) | Ev::Empty(e) => match local(&e) {
                "item" => {
                    if let (Some(id), Some(href)) = (attr(&e, "id"), attr(&e, "href"))
                        && items.len() < 10_000
                    {
                        let mt = attr(&e, "media-type").unwrap_or_default();
                        items.insert(id, (join(&dir, &href), mt));
                    }
                }
                "itemref" => {
                    if let Some(id) = attr(&e, "idref")
                        && spine.len() < 10_000
                    {
                        spine.push(id);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    drop(xml);
    drop(opf);
    // защищённые главы
    if let Some(enc) = pkg.read("META-INF/encryption.xml", ctx)? {
        let low = enc.text.to_ascii_lowercase();
        let chapters = spine
            .iter()
            .filter_map(|id| items.get(id))
            .any(|(path, _)| {
                let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
                low.contains(&file)
            });
        if chapters {
            return Err(Refusal::Encrypted);
        }
    }
    let mut images = false;
    for id in &spine {
        if md.full() || ctx.stopped() {
            break;
        }
        let Some((path, mt)) = items.get(id) else {
            continue;
        };
        if !(mt.contains("html") || mt.is_empty()) {
            continue;
        }
        let Some(part) = pkg.read(path, ctx)? else {
            continue;
        };
        let mut c = Conv::new(1);
        c.run(&part.text, md, ctx);
        images |= c.images;
    }
    if images {
        w.push(W_IMAGES);
    }
    Ok(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hrefs_resolve() {
        assert_eq!(
            join("OEBPS", "Text/ch%201.xhtml#x"),
            "OEBPS/Text/ch 1.xhtml"
        );
        assert_eq!(join("OEBPS/a", "../b.xhtml"), "OEBPS/b.xhtml");
        assert_eq!(join("", "../../c.xhtml"), "c.xhtml");
    }
}
