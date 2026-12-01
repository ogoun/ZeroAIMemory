//! PDF → Markdown по строкам страниц в порядке чтения ([`crate::pdf_layout`]); страницы и
//! кегль читает [`crate::pdf::pdf_markdown`] в рабочем процессе.
//!
//! - **Колонтитулы** — как у извлечения: строка в верхних или нижних 8 % страницы, повторяющаяся
//!   (цифры не различаются) на ≥ 60 % страниц, убирается.
//! - **Абзацы**: новый абзац — при просвете больше высоты строки, переходе вверх (новая колонка
//!   или страница), пункте списка (`•`, `–`, `-`, `▪` … в начале строки) и после заголовка;
//!   абзац продолжается на следующей странице, если он не кончился знаком препинания, а строка
//!   начинается со строчной буквы. Строки абзаца склеиваются через пробел, перенос слова
//!   («проце-» + «дура») снимается.
//! - **Заголовки по кеглю — только если надёжно** **[решение исполнителя M8.6]**: основной кегль —
//!   кегль большинства символов; строка-кандидат — кегль не меньше основного × 1,15 и на 1 пт
//!   больше, не длиннее 120 символов, с буквами; кандидатов не больше 20 % символов документа
//!   (одна такая строка — заголовок короткой записки — допускается всегда);
//!   классы кегля кандидатов (с точностью 1 пт), три крупнейших — `##`, `###`, `####`. Нет
//!   кегля (0) или правило не выполнено — заголовков нет, только абзацы. Строки заголовка подряд
//!   одного класса (перенос длинного заголовка) склеиваются.

use std::collections::{HashMap, HashSet};

use super::Md;
use super::inline::escape_text;
use crate::pdf_layout::{REPEAT_SHARE, Row, edge_key, in_edge};

/// Строки одной страницы.
pub(crate) struct PageRows {
    pub no: u32,
    pub rows: Vec<Row>,
    pub bottom: f32,
    pub top: f32,
}

/// Убирает колонтитулы: строки зон краёв, повторяющиеся на ≥ [`REPEAT_SHARE`] из `total`
/// страниц (не меньше двух).
pub(crate) fn strip_repeated(pages: &mut [PageRows], total: usize) {
    if total < 2 {
        return;
    }
    let need = (total as f64 * REPEAT_SHARE).ceil() as usize;
    let mut count: HashMap<String, usize> = HashMap::new();
    for p in pages.iter() {
        let keys: HashSet<String> = p
            .rows
            .iter()
            .filter(|r| in_edge(r, p.bottom, p.top))
            .map(|r| edge_key(&r.text))
            .filter(|k| !k.is_empty())
            .collect();
        for k in keys {
            *count.entry(k).or_default() += 1;
        }
    }
    count.retain(|_, n| *n >= need);
    if count.is_empty() {
        return;
    }
    for p in pages.iter_mut() {
        let (bottom, top) = (p.bottom, p.top);
        p.rows
            .retain(|r| !(in_edge(r, bottom, top) && count.contains_key(&edge_key(&r.text))));
    }
}

/// Классы кегля заголовков (по убыванию) и основной кегль; `None` — заголовки ненадёжны.
fn heading_classes(pages: &[PageRows]) -> Option<(f32, Vec<f32>)> {
    let mut hist: HashMap<i32, usize> = HashMap::new();
    let mut total = 0usize;
    for r in pages.iter().flat_map(|p| &p.rows) {
        let n = r.text.chars().count();
        total += n;
        if r.size > 0.0 && r.size.is_finite() {
            *hist.entry((r.size * 2.0).round() as i32).or_default() += n;
        }
    }
    let (&body_key, _) = hist.iter().max_by_key(|(k, n)| (**n, -**k))?;
    let body = body_key as f32 / 2.0;
    if body <= 0.0 || total == 0 {
        return None;
    }
    let is_cand = |r: &Row| {
        r.size >= body * 1.15
            && r.size - body >= 1.0
            && r.text.chars().count() <= 120
            && r.text.chars().any(char::is_alphabetic)
    };
    let mut cand_chars = 0usize;
    let mut sizes: Vec<f32> = Vec::new();
    for r in pages.iter().flat_map(|p| &p.rows) {
        if is_cand(r) {
            cand_chars += r.text.chars().count();
            sizes.push(r.size);
        }
    }
    if sizes.is_empty() || (sizes.len() > 1 && cand_chars * 5 > total) {
        return None;
    }
    sizes.sort_by(|a, b| b.total_cmp(a));
    let mut classes: Vec<f32> = Vec::new();
    for s in sizes {
        if classes.last().is_none_or(|c| c - s >= 1.0) {
            classes.push(s);
        }
    }
    classes.truncate(3);
    Some((body, classes))
}

/// Уровень заголовка строки (с 0 — самый крупный класс) или `None`.
fn level_of(r: &Row, body: f32, classes: &[f32]) -> Option<usize> {
    if r.size < body * 1.15 || r.size - body < 1.0 || r.text.chars().count() > 120 {
        return None;
    }
    if !r.text.chars().any(char::is_alphabetic) {
        return None;
    }
    // крупнейший класс, до которого кегль строки дотягивает с точностью 1 пт; мельче всех
    // классов (их не больше трёх) — последний
    classes
        .iter()
        .position(|&c| r.size >= c - 1.0)
        .or(Some(classes.len().saturating_sub(1)))
}

/// Маркер пункта списка в начале строки: текст без маркера.
fn bullet(text: &str) -> Option<&str> {
    let t = text.trim_start();
    let mut chars = t.chars();
    let c = chars.next()?;
    if !matches!(
        c,
        '•' | '●'
            | '○'
            | '◦'
            | '▪'
            | '■'
            | '□'
            | '‣'
            | '⁃'
            | '–'
            | '—'
            | '-'
            | '*'
            | '·'
            | '✓'
            | '➢'
            | '►'
            | '▶'
    ) {
        return None;
    }
    let rest = chars.as_str();
    rest.starts_with(char::is_whitespace)
        .then(|| rest.trim_start())
}

/// Дописывает строку `line` к абзацу: перенос слова снимается, иначе — через пробел.
fn append(para: &mut String, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    if para.is_empty() {
        para.push_str(line);
        return;
    }
    let hyphen = para.ends_with('-') || para.ends_with('\u{AD}');
    let before = para
        .trim_end_matches(['-', '\u{AD}'])
        .chars()
        .last()
        .is_some_and(char::is_alphabetic);
    let lower = line.chars().next().is_some_and(char::is_lowercase);
    if hyphen && before && lower {
        let cut = para.trim_end_matches(['-', '\u{AD}']).len();
        para.truncate(cut);
        para.push_str(line);
    } else {
        para.push(' ');
        para.push_str(line);
    }
}

/// Абзац или пункт в разборе.
#[derive(Default)]
struct Block {
    text: String,
    item: bool,
}

fn flush(b: &mut Block, md: &mut Md) {
    let text = std::mem::take(&mut b.text);
    if !text.trim().is_empty() {
        let t = escape_text(&text);
        if b.item {
            md.item(0, false, &t);
        } else {
            md.block(&t);
        }
    }
    b.item = false;
}

/// Markdown страниц в `md`; возвращает первый заголовок крупнейшего класса на первой странице
/// с текстом (кандидат в заголовок документа).
pub(crate) fn render(pages: &[PageRows], md: &mut Md) -> Option<String> {
    let classes = heading_classes(pages);
    let mut title = None;
    let mut b = Block::default();
    // заголовок в разборе: уровень и текст (строки подряд одного класса склеиваются)
    let mut head: Option<(usize, String)> = None;
    // `head` — заголовок документа (первый крупнейший на первой странице)
    let mut title_open = false;
    let first_page = pages.first().map(|p| p.no);
    for p in pages {
        let mut prev: Option<&Row> = None;
        for r in &p.rows {
            if md.full() {
                return title;
            }
            let level = classes
                .as_ref()
                .and_then(|(body, cl)| level_of(r, *body, cl));
            if let Some(l) = level {
                flush(&mut b, md);
                let merge = head.as_ref().is_some_and(|(hl, _)| *hl == l)
                    && prev.is_some_and(|q| q.y0 - r.y1 <= (q.y1 - q.y0).max(1.0));
                if merge {
                    if let Some((_, text)) = &mut head {
                        text.push(' ');
                        text.push_str(r.text.trim());
                    }
                    if title_open {
                        title = head.as_ref().map(|(_, t)| t.clone());
                    }
                } else {
                    if let Some((hl, text)) = head.take() {
                        md.heading((hl + 2) as u8, &text);
                    }
                    head = Some((l, r.text.trim().to_string()));
                    title_open = l == 0 && title.is_none() && Some(p.no) == first_page;
                    if title_open {
                        title = Some(r.text.trim().to_string());
                    }
                }
                prev = Some(r);
                continue;
            }
            title_open = false;
            if let Some((hl, text)) = head.take() {
                md.heading((hl + 2) as u8, &text);
            }
            let item = bullet(&r.text);
            let new_para = match prev {
                None => {
                    // начало страницы: абзац продолжается, если не кончился, а строка — со
                    // строчной буквы
                    let open = !b.text.is_empty()
                        && !b.text.trim_end().ends_with(['.', '!', '?', ':', ';', '…']);
                    let lower = r
                        .text
                        .trim_start()
                        .chars()
                        .next()
                        .is_some_and(char::is_lowercase);
                    !(open && lower) || item.is_some()
                }
                Some(q) => {
                    let h = (q.y1 - q.y0).max(r.y1 - r.y0).max(1.0);
                    q.y0 - r.y1 > h || r.y1 > q.y1 || item.is_some()
                }
            };
            if new_para {
                flush(&mut b, md);
            }
            match item {
                Some(rest) => {
                    b.item = true;
                    append(&mut b.text, rest);
                }
                None => append(&mut b.text, &r.text),
            }
            prev = Some(r);
        }
    }
    if let Some((hl, text)) = head.take() {
        md.heading((hl + 2) as u8, &text);
    }
    flush(&mut b, md);
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, y: f32, size: f32) -> Row {
        Row {
            text: text.into(),
            y0: y,
            y1: y + size,
            size,
        }
    }

    #[test]
    fn paragraphs_headings_bullets() {
        let body = |t: &str, y: f32| row(t, y, 10.0);
        let pages = vec![
            PageRows {
                no: 1,
                rows: vec![
                    row("Большой заголовок", 700.0, 20.0),
                    body("Первая строка абзаца с перено-", 660.0),
                    body("сом слова и продолжением.", 648.0),
                    body("Второй абзац после просвета", 600.0),
                    row("Раздел", 560.0, 14.0),
                    body("• пункт один", 530.0),
                    body("• пункт два", 518.0),
                    body(
                        "обычный текст тоже длинный достаточно чтобы основным быть",
                        480.0,
                    ),
                    body("и ещё строка основного текста для веса кегля", 468.0),
                    body("переходит на страницу", 456.0),
                ],
                bottom: 0.0,
                top: 792.0,
            },
            PageRows {
                no: 2,
                rows: vec![body("следующую без точки.", 700.0)],
                bottom: 0.0,
                top: 792.0,
            },
        ];
        let mut md = Md::new(1 << 20);
        let title = render(&pages, &mut md);
        assert_eq!(title.as_deref(), Some("Большой заголовок"));
        assert_eq!(
            md.finish().0,
            "## Большой заголовок\n\nПервая строка абзаца с переносом слова и продолжением.\n\n\
             Второй абзац после просвета\n\n### Раздел\n\n- пункт один\n- пункт два\n\n\
             обычный текст тоже длинный достаточно чтобы основным быть и ещё строка основного \
             текста для веса кегля переходит на страницу следующую без точки.\n"
        );
    }

    #[test]
    fn no_headings_when_unreliable() {
        // половина текста крупным кеглем — заголовки не выделяются
        let pages = vec![PageRows {
            no: 1,
            rows: vec![
                row("крупная строка один", 700.0, 16.0),
                row("мелкая строка один", 680.0, 10.0),
            ],
            bottom: 0.0,
            top: 792.0,
        }];
        let mut md = Md::new(1 << 20);
        assert_eq!(render(&pages, &mut md), None);
        assert!(!md.finish().0.contains('#'));
    }

    #[test]
    fn short_memo_single_big_line_is_title() {
        let pages = vec![PageRows {
            no: 1,
            rows: vec![
                row("Служебная записка", 700.0, 20.0),
                row("короткий текст самой записки", 660.0, 10.0),
            ],
            bottom: 0.0,
            top: 792.0,
        }];
        let mut md = Md::new(1 << 20);
        assert_eq!(
            render(&pages, &mut md).as_deref(),
            Some("Служебная записка")
        );
        assert_eq!(
            md.finish().0,
            "## Служебная записка\n\nкороткий текст самой записки\n"
        );
    }

    #[test]
    fn running_headers_removed() {
        let mk = |n: u32| PageRows {
            no: n,
            rows: vec![
                row("Отчёт 2026", 770.0, 10.0),
                row(&format!("текст {n}"), 400.0, 10.0),
                row(&format!("стр. {n}"), 10.0, 10.0),
            ],
            bottom: 0.0,
            top: 792.0,
        };
        let mut pages: Vec<PageRows> = (1..=4).map(mk).collect();
        strip_repeated(&mut pages, 4);
        assert!(pages.iter().all(|p| p.rows.len() == 1));
    }
}
