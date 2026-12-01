//! PPTX → Markdown: слайды по порядку показа — `## Слайд N. <заголовок>`, строки фигур
//! абзацами, таблицы — таблицами, заметки докладчика — абзацем «**Заметки докладчика:**» и их
//! строками. Разбор слайдов — общий с извлечением для индексации ([`crate::pptx::shapes`]).
//! Заголовок — свойство Title, иначе заголовок первого слайда.

use super::inline::escape_text;
use super::{Md, Warnings, props};
use crate::DocError;
use crate::ctx::Ctx;
use crate::ooxml::Package;
use crate::pptx::{NOTES, NOTES_SKIP, Piece, shapes, slide_order};

pub(crate) fn convert(
    bytes: &[u8],
    md: &mut Md,
    _w: &mut Warnings,
    ctx: &mut Ctx,
) -> Result<Option<String>, DocError> {
    let Some(mut pkg) = Package::open(bytes, ctx)? else {
        return Ok(None);
    };
    let core_title = props::ooxml_title(&mut pkg, ctx)?;
    let main = pkg
        .rels("", ctx)?
        .into_iter()
        .find(|r| r.kind == "officeDocument")
        .map(|r| r.target)
        .filter(|t| pkg.has(t))
        .unwrap_or_else(|| "ppt/presentation.xml".to_string());
    let slides = slide_order(&mut pkg, &main, ctx)?;
    let mut first_title: Option<String> = None;
    for (i, slide) in slides.iter().enumerate() {
        if md.full() || !ctx.tick() {
            break;
        }
        let Some(text) = shapes(&mut pkg, slide, &[], ctx)? else {
            continue;
        };
        let n = i + 1;
        match &text.title {
            Some(t) => {
                if first_title.is_none() {
                    first_title = Some(t.clone());
                }
                md.heading(2, &format!("Слайд {n}. {t}"));
            }
            None => md.heading(2, &format!("Слайд {n}")),
        }
        for (piece, kind) in &text.pieces {
            match kind {
                Piece::Title => {}
                Piece::Line => md.block(&escape_text(piece)),
                Piece::Table => md.block(piece),
            }
        }
        let notes = pkg
            .rels(slide, ctx)?
            .into_iter()
            .find(|r| r.kind == "notesSlide")
            .map(|r| r.target);
        if let Some(notes) = notes
            && let Some(t) = shapes(&mut pkg, &notes, NOTES_SKIP, ctx)?
            && t.pieces.iter().any(|(p, _)| !p.trim().is_empty())
        {
            md.block(&format!("**{NOTES}:**"));
            for (piece, kind) in &t.pieces {
                match kind {
                    Piece::Table => md.block(piece),
                    _ => md.block(&escape_text(piece)),
                }
            }
        }
    }
    Ok(core_title.filter(|t| !t.trim().is_empty()).or(first_title))
}
