//! Раздел `[Unreleased]` из записей `changelog` (Keep a Changelog) и вставка его в файл (M8.5 §3
//! п. 6). Чистые функции над текстом, без сети и модели.
//!
//! - **Разделы** ([`Section::of_kind`]) **[решение исполнителя M8.5]**: `feat` → `Added`, `fix` →
//!   `Fixed`, `refactor` | `ops` | `other` (и неизвестный вид) → `Changed`, `docs` →
//!   `Documentation`, `research` → `Research`. Порядок — как в Keep a Changelog (`Added`,
//!   `Changed`, `Deprecated`, `Removed`, `Fixed`, `Security`), за ними `Documentation` и
//!   `Research`; чужие подразделы файла («Known limitations», «Для разработчиков») — после них.
//! - **Строка записи** ([`item_line`]) — текст записи дословно: `- **<заголовок>** — <начало
//!   тела> <!-- zam:c:<id> -->`. Начало тела ([`snippet`]) — первый абзац (без блоков кода и
//!   заголовков; строки списка — через «; »), пробелы схлопнуты; длиннее [`SNIPPET_MAX`]
//!   символов — до конца последнего предложения в пределе, иначе по слову с «…»
//!   **[решение исполнителя M8.5]**. Метка `<!-- zam:c:<id> -->` — ссылка на запись и признак
//!   «уже внесена» ([`written_ids`]): в отрисованном Markdown её не видно.
//! - **Вставка** ([`insert`]) — в раздел `## [Unreleased]` (нет — создаётся перед первым
//!   заголовком второго уровня, то есть перед последним выпуском; нет файла — файл с заголовком
//!   и разделом): строки — в конец своего подраздела, нет подраздела — новый на своём месте по
//!   порядку. Прочий текст — байт в байт: BOM сохраняется, перевод строки новых строк — как у
//!   файла (CRLF, если он в файле есть), как у `zam init`. Идемпотентно: запись, метка которой
//!   уже есть где угодно в файле (в том числе в разделе выпуска), не вставляется второй раз.
use std::collections::HashSet;

/// Предел начала тела в строке записи, символов.
pub const SNIPPET_MAX: usize = 300;
/// Метка порядка байтов UTF-8.
const BOM: &str = "\u{feff}";
/// Заголовок нового файла журнала изменений.
const NEW_FILE_HEAD: &str =
    "# Журнал изменений\n\nФормат — [Keep a Changelog](https://keepachangelog.com/ru/1.1.0/).\n\n";
/// Порядок чужого подраздела — после всех известных.
const UNKNOWN_ORDER: usize = 1000;

/// Подраздел Keep a Changelog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Added,
    Changed,
    Deprecated,
    Removed,
    Fixed,
    Security,
    Documentation,
    Research,
}

impl Section {
    /// Все подразделы в порядке файла.
    pub const ALL: [Section; 8] = [
        Section::Added,
        Section::Changed,
        Section::Deprecated,
        Section::Removed,
        Section::Fixed,
        Section::Security,
        Section::Documentation,
        Section::Research,
    ];

    /// Подраздел вида записи `data.kind` (см. модуль).
    pub fn of_kind(kind: &str) -> Section {
        match kind {
            "feat" => Section::Added,
            "fix" => Section::Fixed,
            "docs" => Section::Documentation,
            "research" => Section::Research,
            _ => Section::Changed,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Section::Added => "Added",
            Section::Changed => "Changed",
            Section::Deprecated => "Deprecated",
            Section::Removed => "Removed",
            Section::Fixed => "Fixed",
            Section::Security => "Security",
            Section::Documentation => "Documentation",
            Section::Research => "Research",
        }
    }

    /// Подраздел заголовка `### <title>` (без учёта регистра); чужой — `None`.
    fn of_heading(title: &str) -> Option<Section> {
        let t = title.trim();
        Section::ALL
            .into_iter()
            .find(|s| s.title().eq_ignore_ascii_case(t))
    }

    fn order(self) -> usize {
        self as usize
    }
}

/// Строка раздела: запись журнала и её подраздел.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Id записи (без `c:`).
    pub id: String,
    pub section: Section,
    /// Строка списка без перевода строки ([`item_line`]).
    pub line: String,
}

/// Метка записи в файле.
pub fn marker(id: &str) -> String {
    format!("<!-- zam:c:{id} -->")
}

/// Ids записей, метки которых ([`marker`]) уже есть в тексте.
pub fn written_ids(text: &str) -> HashSet<String> {
    const OPEN: &str = "<!-- zam:c:";
    let mut out = HashSet::new();
    let mut rest = text;
    while let Some(i) = rest.find(OPEN) {
        rest = &rest[i + OPEN.len()..];
        let id: String = rest
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        if !id.is_empty() && rest[id.len()..].trim_start().starts_with("-->") {
            out.insert(id);
        }
    }
    out
}

/// Строка списка записи (см. модуль): заголовок жирным и начало тела; тела нет (или оно
/// повторяет заголовок) — только заголовок.
pub fn item_line(title: &str, body: &str, id: &str) -> String {
    let title = flat(title);
    let text = snippet(body);
    if text.is_empty() || text == title {
        format!("- {title} {}", marker(id))
    } else {
        format!("- **{title}** — {text} {}", marker(id))
    }
}

/// Пробелы и переводы строк — одним пробелом.
fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Начало тела записи (см. модуль).
pub fn snippet(body: &str) -> String {
    shorten(&first_paragraph(body), SNIPPET_MAX)
}

/// Маркер пункта списка в начале строки (`- `, `* `, `+ `, `1. `): длина в байтах.
fn list_marker(t: &str) -> Option<usize> {
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
        return Some(2);
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && t[digits..].starts_with(". ")).then_some(digits + 2)
}

/// Первый абзац тела: без блоков кода и заголовков; строки — через пробел, пункты списка — через
/// «; ».
fn first_paragraph(body: &str) -> String {
    let mut fence: Option<&str> = None;
    let mut out = String::new();
    for line in body.lines() {
        let t = line.trim();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            continue;
        }
        let opens = ["```", "~~~"].into_iter().find(|f| t.starts_with(f));
        let heading = t.starts_with('#') && t.trim_start_matches('#').starts_with([' ', '\t']);
        if t.is_empty() || opens.is_some() || heading || t.starts_with("<!--") {
            if !out.is_empty() {
                break;
            }
            fence = opens;
            continue;
        }
        let (sep, text) = match list_marker(t) {
            Some(n) => ("; ", &t[n..]),
            None => (" ", t),
        };
        if !out.is_empty() {
            out.push_str(sep);
        }
        out.push_str(&flat(text));
    }
    out
}

/// Текст до `max` символов: целиком, до конца последнего предложения в пределе (не короче трети
/// предела) или по последнему пробелу с «…».
fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    let end = [". ", "! ", "? ", "… ", "; "]
        .iter()
        .filter_map(|e| cut.rfind(e).map(|i| i + e.len() - 1))
        .max()
        .filter(|&i| cut[..i].chars().count() >= max / 3);
    if let Some(i) = end {
        return cut[..i].trim_end().to_string();
    }
    match cut.rfind(' ') {
        Some(i) if i > 0 => format!("{}…", cut[..i].trim_end()),
        _ => format!("{cut}…"),
    }
}

/// Записи по подразделам в порядке файла; внутри подраздела — порядок `items`.
fn grouped<'a>(items: &[&'a Item]) -> Vec<(Section, Vec<&'a Item>)> {
    Section::ALL
        .into_iter()
        .filter_map(|s| {
            let g: Vec<&Item> = items.iter().copied().filter(|i| i.section == s).collect();
            (!g.is_empty()).then_some((s, g))
        })
        .collect()
}

/// Раздел `## [Unreleased]` целиком (переводы строк — `\n`, в конце один).
pub fn render_section(items: &[Item]) -> String {
    let refs: Vec<&Item> = items.iter().collect();
    let mut s = String::from("## [Unreleased]\n");
    for (sec, g) in grouped(&refs) {
        s.push_str(&format!("\n### {}\n\n", sec.title()));
        for i in g {
            s.push_str(&i.line);
            s.push('\n');
        }
    }
    s
}

/// Итог вставки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inserted {
    /// Новый текст файла (без новых записей — прежний байт в байт).
    pub text: String,
    /// Ids вставленных записей в порядке вставки.
    pub added: Vec<String>,
}

/// Заголовок Markdown вне блока кода.
struct Heading {
    idx: usize,
    level: usize,
    title: String,
}

/// Заголовки `#`…`######` строк `lines` вне блоков кода.
fn headings(lines: &[String]) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    for (idx, l) in lines.iter().enumerate() {
        let t = l.trim_end_matches(['\r', '\n']);
        let ts = t.trim_start();
        if let Some(f) = fence {
            if ts.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| ts.starts_with(f)) {
            fence = Some(f);
            continue;
        }
        // заголовок — с начала строки (отступ 4+ — код)
        if t.len() - ts.len() > 3 {
            continue;
        }
        let level = ts.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&level) {
            let rest = &ts[level..];
            if rest.is_empty() || rest.starts_with([' ', '\t']) {
                out.push(Heading {
                    idx,
                    level,
                    title: rest.trim().to_string(),
                });
            }
        }
    }
    out
}

/// `[Unreleased]`, `Unreleased`, `[Unreleased] - …` (без учёта регистра).
fn is_unreleased(title: &str) -> bool {
    let t = title.trim().trim_start_matches('[');
    let word: String = t.chars().take_while(|c| c.is_alphabetic()).collect();
    word.eq_ignore_ascii_case("unreleased")
}

fn blank(l: &str) -> bool {
    l.trim().is_empty()
}

/// Строка — пункт списка или его продолжение (отступ).
fn list_like(l: &str) -> bool {
    l.starts_with([' ', '\t']) || list_marker(l.trim_start()).is_some()
}

/// Индекс после последней непустой строки в `[from, to)`; пустой диапазон — `from`.
fn after_last_text(lines: &[String], from: usize, to: usize) -> usize {
    (from..to)
        .rev()
        .find(|&i| !blank(&lines[i]))
        .map_or(from, |i| i + 1)
}

/// Вставляет записи `items` в раздел `[Unreleased]` текста `existing` (см. модуль). Записи,
/// метки которых уже есть в тексте, и повторы id в `items` пропускаются.
pub fn insert(existing: Option<&str>, items: &[Item]) -> Inserted {
    let original = existing.unwrap_or("");
    let (bom, text) = match original.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", original),
    };
    let mut have = written_ids(text);
    let fresh: Vec<&Item> = items.iter().filter(|i| have.insert(i.id.clone())).collect();
    if fresh.is_empty() {
        return Inserted {
            text: original.to_string(),
            added: Vec::new(),
        };
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let groups = grouped(&fresh);
    let added: Vec<String> = groups
        .iter()
        .flat_map(|(_, g)| g.iter().map(|i| i.id.clone()))
        .collect();
    let owned: Vec<Item> = fresh.iter().map(|i| (*i).clone()).collect();
    if text.trim().is_empty() {
        let body = format!("{NEW_FILE_HEAD}{}", render_section(&owned));
        return Inserted {
            text: format!("{bom}{}", body.replace('\n', nl)),
            added,
        };
    }
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    if let Some(l) = lines.last_mut()
        && !l.ends_with('\n')
    {
        l.push_str(nl);
    }
    let line = |s: &str| format!("{s}{nl}");
    let heads = headings(&lines);
    let Some(unrel) = heads
        .iter()
        .find(|h| h.level == 2 && is_unreleased(&h.title))
    else {
        // раздела нет: перед первым заголовком второго уровня (последний выпуск) или в конце
        let at = heads
            .iter()
            .find(|h| h.level == 2)
            .map_or(lines.len(), |h| h.idx);
        let block: Vec<String> = render_section(&owned).lines().map(line).collect();
        splice(&mut lines, vec![(at, block)]);
        return Inserted {
            text: format!("{bom}{}", lines.concat()),
            added,
        };
    };
    let start = unrel.idx + 1;
    let end = heads
        .iter()
        .find(|h| h.idx > unrel.idx && h.level <= 2)
        .map_or(lines.len(), |h| h.idx);
    // подразделы раздела: (заголовок, конец, подраздел или чужой)
    let subs: Vec<(usize, usize, Option<Section>)> = heads
        .iter()
        .filter(|h| h.idx > unrel.idx && h.idx < end && h.level == 3)
        .map(|h| {
            let to = heads
                .iter()
                .find(|x| x.idx > h.idx && x.level <= 3)
                .map_or(end, |x| x.idx.min(end));
            (h.idx, to, Section::of_heading(&h.title))
        })
        .collect();
    let mut inserts: Vec<(usize, Vec<String>)> = Vec::new();
    for (sec, g) in &groups {
        let item_lines = g.iter().map(|i| line(&i.line));
        if let Some(&(h, to, _)) = subs.iter().find(|(_, _, s)| *s == Some(*sec)) {
            let at = after_last_text(&lines, h + 1, to);
            let mut block = Vec::new();
            // после текста (не списка) и сразу после заголовка — пустая строка
            if at == h + 1 || !list_like(&lines[at - 1]) {
                block.push(nl.to_string());
            }
            block.extend(item_lines);
            inserts.push((at, block));
            continue;
        }
        let mut block = vec![line(&format!("### {}", sec.title())), nl.to_string()];
        block.extend(item_lines);
        match subs
            .iter()
            .find(|(_, _, s)| s.map_or(UNKNOWN_ORDER, Section::order) > sec.order())
        {
            Some(&(h, _, _)) => {
                block.push(nl.to_string());
                inserts.push((h, block));
            }
            None => {
                let at = after_last_text(&lines, start, end);
                block.insert(0, nl.to_string());
                inserts.push((at, block));
            }
        }
    }
    splice(&mut lines, inserts);
    Inserted {
        text: format!("{bom}{}", lines.concat()),
        added,
    }
}

/// Вставка блоков строк по индексам исходных `lines` (блоки одного индекса — подряд, в порядке
/// `inserts`); после блока перед непустой строкой — пустая, перед блоком с заголовком после
/// непустой — тоже (пункты списка продолжают список без пустой строки).
fn splice(lines: &mut Vec<String>, inserts: Vec<(usize, Vec<String>)>) {
    let nl = if lines.iter().any(|l| l.ends_with("\r\n")) {
        "\r\n"
    } else {
        "\n"
    };
    let mut at_idx: Vec<(usize, Vec<String>)> = Vec::new();
    for (i, block) in inserts {
        match at_idx.iter_mut().find(|(j, _)| *j == i) {
            Some((_, b)) => b.extend(block),
            None => at_idx.push((i, block)),
        }
    }
    at_idx.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (i, mut block) in at_idx {
        if i < lines.len() && !blank(&lines[i]) && block.last().is_some_and(|l| !blank(l)) {
            block.push(nl.to_string());
        }
        if i > 0 && !blank(&lines[i - 1]) && block.first().is_some_and(|l| l.starts_with('#')) {
            block.insert(0, nl.to_string());
        }
        lines.splice(i..i, block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: &str, title: &str) -> Item {
        Item {
            id: id.into(),
            section: Section::of_kind(kind),
            line: item_line(title, "", id),
        }
    }

    #[test]
    fn kinds_to_sections() {
        assert_eq!(Section::of_kind("feat"), Section::Added);
        assert_eq!(Section::of_kind("fix"), Section::Fixed);
        for k in ["refactor", "ops", "other", "неизвестно"] {
            assert_eq!(Section::of_kind(k), Section::Changed, "{k}");
        }
        assert_eq!(Section::of_kind("docs"), Section::Documentation);
        assert_eq!(Section::of_kind("research"), Section::Research);
    }

    #[test]
    fn snippet_is_verbatim_first_paragraph() {
        assert_eq!(snippet(""), "");
        assert_eq!(
            snippet("Первая строка\nвторая строка.\n\nВторой абзац."),
            "Первая строка вторая строка."
        );
        // код и заголовки пропускаются, список — через «; »
        assert_eq!(
            snippet("## Что\n\n```rust\nlet x = 1;\n```\n\n- раз\n- два\n\nхвост"),
            "раз; два"
        );
        // длинное — до конца предложения в пределе
        let long = format!("{}. {}", "а".repeat(200), "б".repeat(200));
        assert_eq!(snippet(&long), format!("{}.", "а".repeat(200)));
        // без конца предложения — по слову с «…»
        let words = "слово ".repeat(80);
        let s = snippet(&words);
        assert!(s.ends_with("слово…"), "{s}");
        assert!(s.chars().count() <= SNIPPET_MAX + 1, "{s}");
    }

    #[test]
    fn item_line_forms() {
        assert_eq!(
            item_line("Починка входа", "", "01A"),
            "- Починка входа <!-- zam:c:01A -->"
        );
        assert_eq!(
            item_line("Починка входа", "Токен\nпроверяется раньше.", "01A"),
            "- **Починка входа** — Токен проверяется раньше. <!-- zam:c:01A -->"
        );
        assert_eq!(
            item_line("Повтор", "Повтор", "01A"),
            "- Повтор <!-- zam:c:01A -->"
        );
    }

    #[test]
    fn written_ids_found() {
        let t = "- a <!-- zam:c:01ABC -->\n- b <!--zam:c:x-->\n<!-- zam:c:01DEF   -->";
        let ids = written_ids(t);
        assert!(ids.contains("01ABC") && ids.contains("01DEF"), "{ids:?}");
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn new_file_and_idempotent() {
        let items = [item("1A", "feat", "Новое"), item("1B", "fix", "Починка")];
        let r = insert(None, &items);
        assert_eq!(r.added, ["1A", "1B"]);
        assert!(r.text.starts_with("# Журнал изменений\n"), "{}", r.text);
        assert!(
            r.text.ends_with(
                "## [Unreleased]\n\n### Added\n\n- Новое <!-- zam:c:1A -->\n\n### Fixed\n\n- \
                 Починка <!-- zam:c:1B -->\n"
            ),
            "{}",
            r.text
        );
        let again = insert(Some(&r.text), &items);
        assert!(again.added.is_empty());
        assert_eq!(again.text, r.text);
    }

    #[test]
    fn into_existing_unreleased_keeps_rest() {
        let old = "# Журнал\n\nВступление.\n\n## [Unreleased]\n\nПроза этапа.\n\n### Added\n\n\
                   - Было <!-- zam:c:0A -->\n  продолжение\n\n### Known limitations\n\n- Огр.\n\n\
                   ## [1.0] - 2026-01-01\n\n### Fixed\n\n- Старое\n";
        let items = [
            item("0A", "feat", "Повтор"),
            item("2A", "feat", "Добавлено"),
            item("2B", "fix", "Исправлено"),
            item("2C", "research", "Замер"),
        ];
        let r = insert(Some(old), &items);
        assert_eq!(r.added, ["2A", "2B", "2C"]);
        let want = "# Журнал\n\nВступление.\n\n## [Unreleased]\n\nПроза этапа.\n\n### Added\n\n\
                    - Было <!-- zam:c:0A -->\n  продолжение\n- Добавлено <!-- zam:c:2A -->\n\n\
                    ### Fixed\n\n- Исправлено <!-- zam:c:2B -->\n\n### Research\n\n\
                    - Замер <!-- zam:c:2C -->\n\n### Known limitations\n\n- Огр.\n\n\
                    ## [1.0] - 2026-01-01\n\n### Fixed\n\n- Старое\n";
        assert_eq!(r.text, want);
        assert_eq!(insert(Some(&r.text), &items).text, want);
    }

    #[test]
    fn unreleased_created_before_last_release_crlf_bom() {
        let old = "\u{feff}# Журнал\r\n\r\n## [1.0]\r\n\r\n- Старое\r\n";
        let r = insert(Some(old), &[item("3A", "ops", "Сборка")]);
        assert_eq!(
            r.text,
            "\u{feff}# Журнал\r\n\r\n## [Unreleased]\r\n\r\n### Changed\r\n\r\n\
             - Сборка <!-- zam:c:3A -->\r\n\r\n## [1.0]\r\n\r\n- Старое\r\n"
        );
        // без заголовков второго уровня и без перевода строки в конце — в конец файла
        let r = insert(Some("# Журнал"), &[item("3B", "docs", "Справка")]);
        assert_eq!(
            r.text,
            "# Журнал\n\n## [Unreleased]\n\n### Documentation\n\n- Справка <!-- zam:c:3B -->\n"
        );
    }

    #[test]
    fn empty_unreleased_and_heading_in_code_ignored() {
        let old = "## [Unreleased]\n\n## [0.1]\n\n```\n## [Unreleased]\n```\n";
        let r = insert(Some(old), &[item("4A", "feat", "Новое")]);
        assert_eq!(
            r.text,
            "## [Unreleased]\n\n### Added\n\n- Новое <!-- zam:c:4A -->\n\n## [0.1]\n\n```\n\
             ## [Unreleased]\n```\n"
        );
    }
}
