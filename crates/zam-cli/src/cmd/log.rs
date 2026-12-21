//! Вопросы к человеку — `zam question` ([`super::question`]).
//!
//! `zam log changelog [--kind K] --title T [--body-file F | stdin] [--ref KIND:VALUE]…
//! [--area A] [--solution GUID]` — запись в журнал изменений решения (§7.3).
//!
//! `--ref`: `commit:SHA`, `file:PATH` (или просто путь), `note:ID`, `issue:X` → `data.refs`.
//! Файлы (M4.5 §6.1) ещё и ссылками `refs.files` с `{path, hash, commit}`: путь — относительно
//! корня проекта (абсолютный внутри корня тоже), нормализованный по правилам сервера
//! ([`super::refs::ref_path`]), в `data.refs.files` — тот же путь. Текст — из `--body-file`
//! или stdin (если stdin не терминал). Успех → `<id>@<rev>`.
//!
//! Тело записи (M8.10 §17.6в п. 2): испорченное кодировкой конвейера ([`mangled_body`]) — отказ,
//! код 6, во всех командах с телом из stdin или файла ([`read_body`]: `zam log`, `zam task new`,
//! `zam question ask`, `zam insight supersede|append`, `zam idea new|review`, `zam cache put`,
//! `zam release add`; `zam write` и `zam report` читают сами и зовут [`check_mangled`]); у
//! insight видов [`BODY_REQUIRED_KINDS`] пустое тело — отказ ([`EMPTY_BODY`]).
//!
//! `zam log term --title T --definition D [--alias A]… [--code C]… [--not-to-confuse N]…
//! [--area A] [--solution GUID] [--key K] [--body-file F | stdin]` — термин словаря
//! (M4.5 §2): имя, определение (до 300 символов), псевдонимы, идентификаторы кода, «не путать
//! с», подробности — в теле. Занятое имя или псевдоним — 409 `term-conflict`: список
//! пересечений в stderr, код 4.
use std::io::{IsTerminal, Read};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::{Ctx, post_entry, solution_guid};
use crate::client::CliError;

pub struct Term<'a> {
    pub title: &'a str,
    pub definition: &'a str,
    pub aliases: &'a [String],
    pub code: &'a [String],
    pub not_to_confuse: &'a [String],
    pub body_file: Option<&'a Path>,
    pub area: Option<&'a str>,
    pub solution: Option<&'a str>,
    pub scope: Option<&'a str>,
    pub share_reason: Option<&'a str>,
    pub key: Option<&'a str>,
}

pub struct Changelog<'a> {
    pub kind: &'a str,
    pub title: &'a str,
    pub body_file: Option<&'a Path>,
    pub refs: &'a [String],
    pub area: Option<&'a str>,
    pub solution: Option<&'a str>,
    pub key: Option<&'a str>,
}

/// `commit:SHA` → (`commits`, `SHA`); путь без вида (`src/a.rs`, `C:\p\a.rs`) — файл;
/// неизвестный вид → код 6.
pub fn parse_ref(raw: &str) -> Result<(&'static str, String), CliError> {
    let bad = || {
        CliError::input(localized!(
            crate::cli_help::russian(),
            "--ref “{raw}”: expected commit:SHA, file:PATH (or a path), note:ID or issue:X",
            "--ref «{raw}»: формат commit:SHA, file:PATH (или путь), note:ID или issue:X"
        ))
    };
    let Some((k, v)) = raw.split_once(':') else {
        return if raw.trim().is_empty() {
            Err(bad())
        } else {
            Ok(("files", raw.to_string()))
        };
    };
    // буква диска, путь с двоеточием в имени (`a/b:c`) или символ (`a.rs#Тип::метод`, M5.6) —
    // файл
    if k.len() == 1 && k.bytes().all(|b| b.is_ascii_alphabetic()) || k.contains(['/', '\\', '#']) {
        return Ok(("files", raw.to_string()));
    }
    let key = match k {
        "commit" => "commits",
        "file" => "files",
        "note" => "notes",
        "issue" => "issues",
        _ => return Err(bad()),
    };
    if v.is_empty() {
        return Err(bad());
    }
    Ok((key, v.to_string()))
}

/// Текст из файла или stdin; терминал без файла — пустой текст.
pub fn read_text(file: Option<&Path>) -> Result<String, CliError> {
    let bytes = match file {
        Some(p) => std::fs::read(p).map_err(|e| {
            CliError::input(localized!(
                crate::cli_help::russian(),
                "reading {}: {e}",
                "чтение {}: {e}",
                p.display()
            ))
        })?,
        None if std::io::stdin().is_terminal() => Vec::new(),
        None => {
            let mut b = Vec::new();
            std::io::stdin().lock().read_to_end(&mut b).map_err(|e| {
                CliError::input(localized!(
                    crate::cli_help::russian(),
                    "reading stdin: {e}",
                    "чтение stdin: {e}"
                ))
            })?;
            b
        }
    };
    String::from_utf8(bytes).map_err(|e| {
        CliError::input(localized!(
            crate::cli_help::russian(),
            "invalid UTF-8 at byte {}",
            "текст — не UTF-8 (байт {})",
            e.utf8_error().valid_up_to()
        ))
    })
}

/// Отказ на пустое тело (M8.10 §17.6в п. 2): insight видов из [`BODY_REQUIRED_KINDS`].
const EMPTY_BODY_EN: &str = "Empty body. Provide --body-file <file> or send the text on stdin.";
pub const EMPTY_BODY: &str = "пустое тело: передайте --body-file <файл> или текст в stdin";

/// Виды insight, которым нужно тело (M8.10 §17.6в п. 2): разбор ловушки, сбоя, находки или замера
/// без текста бесполезен. У `decision` суть — в `data.decision`, тело необязательно.
pub const BODY_REQUIRED_KINDS: [&str; 4] = ["failure", "gotcha", "discovery", "experiment"];

/// Наименьшая длина серии `?`, которая считается словом без кириллицы: `??` бывает в коде
/// (`a ?? b`, `x ??= y` в C#, JS, PHP) и в английском тексте, `???` — почти только на месте слова.
const MANGLED_WORD_LEN: usize = 3;
/// Слов-серий ([`MANGLED_WORD_LEN`]) в теле, с которых оно испорчено, если в аргументах команды
/// есть кириллица.
const MANGLED_WORDS: usize = 2;
/// То же без кириллицы в аргументах (`zam insight append`, `zam report` без `--title`): признак
/// слабее — нужно больше слов (или доля `?` от [`MANGLED_SHARE_ALONE_PCT`]).
const MANGLED_WORDS_ALONE: usize = 5;
/// Наименьшая доля `?` среди непробельных символов тела, %: английский текст с цитатой
/// испорченного вывода консоли (`C:\Users\????\…`) испорченным не считается.
const MANGLED_SHARE_PCT: usize = 25;
/// Доля `?`, %, с которой тело без кириллицы в аргументах испорчено уже при [`MANGLED_WORDS`]
/// словах (рецензия T13в N3: короткая дописка `insight append` «????????? ????????? ?? 0.0.35» —
/// 77 %; английский текст с цитатой испорченного пути — 25–46 %).
const MANGLED_SHARE_ALONE_PCT: usize = 50;

/// Слов-серий `?` ([`MANGLED_WORD_LEN`] и длиннее, кроме масок), знаков `?` и непробельных
/// символов в `text`. Маска — серия, соединённая с другой серией `?` одним разделителем без
/// пробела (знак, не буква и не цифра): даты и шаблоны путей `????-??-??`, `????.??.??`,
/// `??/??/????`, `?_?` (рецензия T13в N2 и проверка M8.10 цикл 1: тело из масок путей при
/// русском заголовке получало отказ) **[решение исполнителя волны]**: испорченное слово через
/// дефис («что-то» → `???-??`) тоже не в счёт — прочих слов в испорченном тексте хватает. Точка в
/// конце испорченного слова — не маска: за ней пробел или конец текста.
fn question_stats(text: &str) -> (usize, usize, usize) {
    let c: Vec<char> = text.chars().collect();
    let is = |i: Option<usize>, ch: char| i.and_then(|i| c.get(i)) == Some(&ch);
    let sep = |i: Option<usize>| {
        i.and_then(|i| c.get(i))
            .is_some_and(|x| *x != '?' && !x.is_whitespace() && !x.is_alphanumeric())
    };
    let marks = c.iter().filter(|&&x| x == '?').count();
    let visible = c.iter().filter(|x| !x.is_whitespace()).count();
    let (mut words, mut i) = (0, 0);
    while i < c.len() {
        if c[i] != '?' {
            i += 1;
            continue;
        }
        let start = i;
        while is(Some(i), '?') {
            i += 1;
        }
        let mask = (sep(Some(i)) && is(Some(i + 1), '?'))
            || (sep(start.checked_sub(1)) && is(start.checked_sub(2), '?'));
        if i - start >= MANGLED_WORD_LEN && !mask {
            words += 1;
        }
    }
    (words, marks, visible)
}

/// Тело испорчено кодировкой конвейера (M8.10 §17.6в п. 2: PowerShell 5.1 без `$OutputEncoding`
/// заменяет кириллицу stdin на `?`): в теле нет символов вне ASCII, `?` — не меньше
/// [`MANGLED_SHARE_PCT`] % непробельных символов, и слов-серий `???` ([`question_stats`], маски
/// не в счёт) не меньше [`MANGLED_WORDS`], когда в аргументах команды (заголовок, флаги — они
/// приходят в UTF-16 мимо конвейера) есть не-ASCII (`args_non_ascii`); иначе — не меньше
/// [`MANGLED_WORDS_ALONE`] или не меньше [`MANGLED_WORDS`] при доле `?` от
/// [`MANGLED_SHARE_ALONE_PCT`] % (рецензия T13в N3).
/// Серии `??` (код C#/JS, английский текст) не считаются **[решение исполнителя M8.10, раунд
/// правок 1]**: спецификация считала серии от двух `?`, и тело из кода с `??` при русском
/// заголовке получало отказ.
pub fn mangled_body(body: &str, args_non_ascii: bool) -> bool {
    if !body.is_ascii() {
        return false;
    }
    let (words, marks, visible) = question_stats(body);
    let share = |pct: usize| marks * 100 >= visible * pct;
    if args_non_ascii {
        words >= MANGLED_WORDS && share(MANGLED_SHARE_PCT)
    } else {
        (words >= MANGLED_WORDS_ALONE && share(MANGLED_SHARE_PCT))
            || (words >= MANGLED_WORDS && share(MANGLED_SHARE_ALONE_PCT))
    }
}

/// В аргументах процесса (кроме имени программы) есть символ вне ASCII.
fn args_non_ascii() -> bool {
    std::env::args_os()
        .skip(1)
        .any(|a| !a.to_string_lossy().is_ascii())
}

/// Отказ на тело, испорченное кодировкой ([`mangled_body`]; M8.10 §17.6в п. 2), код 6: тело из
/// stdin — совет `$OutputEncoding` или файл флагом `flag` (`--body-file`, у `zam write` —
/// `--file`); из файла `file` — записать файл заново в UTF-8: кириллица в нём уже заменена на `?`
/// **[решение исполнителя M8.10]**: спецификация даёт текст для stdin, совет «передайте файл»
/// тому, кто его передал, не поможет.
/// Код 6 («неверный ввод»), а не 2 из спецификации: 2 у `zam` — «сервер недоступен»
/// **[решение исполнителя M8.10]**.
pub fn check_mangled(body: &str, file: Option<&Path>, flag: &str) -> Result<(), CliError> {
    if !mangled_body(body, args_non_ascii()) {
        return Ok(());
    }
    Err(CliError::input(match file {
        None => localized!(
            crate::cli_help::russian(),
            "Cyrillic text arrived as ?? on stdin. Set `$OutputEncoding = [Text.UTF8Encoding]::new($false)` in PowerShell or pass a file using `{flag}`.",
            "тело пришло без кириллицы (вместо неё „??“): PowerShell передал stdin не в UTF-8 — задайте `$OutputEncoding = [Text.UTF8Encoding]::new($false)` или передайте файл `{flag}`"
        ),
        Some(p) => localized!(
            crate::cli_help::russian(),
            "The text in {} already contains ?? in place of Cyrillic letters. Save a fresh UTF-8 copy from the original.",
            "тело из {} без кириллицы (вместо неё „??“): текст в файле уже испорчен — запишите файл заново в UTF-8",
            p.display()
        ),
    }))
}

/// Тело записи из файла `file` или stdin ([`read_text`]) с отказом на испорченное кодировкой
/// ([`check_mangled`]; `flag` — флаг файла команды для совета): одна точка для всех команд с
/// телом (M8.10 §17.6в п. 2, раунд правок 1).
pub fn read_body(file: Option<&Path>, flag: &str) -> Result<String, CliError> {
    let text = read_text(file)?;
    check_mangled(&text, file, flag)?;
    Ok(text)
}

/// Отказ на пустое тело ([`EMPTY_BODY`], код 6; M8.10 §17.6в п. 2).
pub fn require_body(body: &str) -> Result<(), CliError> {
    if body.trim().is_empty() {
        return Err(CliError::input(super::copy(EMPTY_BODY_EN, EMPTY_BODY)));
    }
    Ok(())
}

/// `data` записи: вид и сгруппированные ссылки.
pub fn changelog_data(kind: &str, refs: &[String]) -> Result<Value, CliError> {
    let mut data = json!({ "kind": kind });
    if !refs.is_empty() {
        let mut groups: Map<String, Value> = Map::new();
        for r in refs {
            let (k, v) = parse_ref(r)?;
            groups
                .entry(k)
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .expect("массив")
                .push(json!(v));
        }
        data["refs"] = Value::Object(groups);
    }
    Ok(data)
}

pub fn changelog(ctx: &Ctx, o: &Changelog) -> Result<(), CliError> {
    let mut data = changelog_data(o.kind, o.refs)?;
    let files: Vec<String> = data
        .pointer("/refs/files")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let refs = super::refs::request_refs(&files)?;
    if let Some(r) = &refs {
        // в `data.refs.files` — нормализованные пути (те же, что у ссылок), у ссылки на символ —
        // `путь#qual` (M5.6 §8)
        data["refs"]["files"] = Value::Array(
            r["files"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| match f["symbol"].as_str() {
                    Some(q) => json!(format!("{}#{q}", f["path"].as_str().unwrap_or_default())),
                    None => f["path"].clone(),
                })
                .collect(),
        );
    }
    let guid = solution_guid(ctx, o.solution)?;
    let body = read_body(o.body_file, "--body-file")?;
    let mut req = json!({ "kind": "changelog", "title": o.title, "body": body, "data": data });
    if let Some(r) = refs {
        req["refs"] = r;
    }
    post_entry(ctx, &guid, &req, o.key, o.area)
}

/// Тело запроса термина (`POST /spaces/{guid}/entries`, `kind: term`).
pub fn term_body(o: &Term, body: &str) -> Value {
    json!({
        "kind": "term",
        "title": o.title,
        "body": body,
        "data": {
            "definition": o.definition,
            "aliases": o.aliases,
            "code": o.code,
            "not_to_confuse": o.not_to_confuse,
        },
    })
}

/// 409 `term-conflict` → пересечения построчно, код 4; прочие ошибки — как есть.
fn explain_term_conflict(e: CliError, ru: bool) -> CliError {
    let Some(p) = e
        .problem
        .as_ref()
        .filter(|p| p["type"] == "/problems/term-conflict")
    else {
        return e;
    };
    let mut msg = String::from(if ru {
        "имя или псевдоним уже занят действующим термином:\n"
    } else {
        "An existing term already uses this name or alias:\n"
    });
    for c in p["conflicts"].as_array().into_iter().flatten() {
        msg.push_str(&localized!(
            ru,
            "  «{}» — term «{}» ({})\n",
            "  «{}» — термин «{}» ({})\n",
            c["matched"].as_str().unwrap_or(""),
            c["title"].as_str().unwrap_or(""),
            c["id"].as_str().unwrap_or("?"),
        ));
    }
    msg.push_str(
        if ru { "что дальше: выберите другое имя или псевдоним либо замените существующий термин (zam glossary <имя> покажет карточку)" } else { "Choose a different name or alias, or replace the existing term. Run zam glossary <name> to view the entry." },
    );
    CliError::with_problem(crate::client::EXIT_CONFLICT, msg, e.problem)
}

/// `zam log term`.
pub fn term(ctx: &Ctx, o: &Term) -> Result<(), CliError> {
    let team = o.scope == Some("team");
    let share_reason = if team {
        Some(
            o.share_reason
                .filter(|r| !r.trim().is_empty())
                .ok_or_else(|| {
                    CliError::input(super::copy(
                        "--scope team requires --share-reason (20–2000 characters)",
                        "--scope team требует --share-reason (20–2000 символов)",
                    ))
                })?,
        )
    } else {
        None
    };
    let guid = if matches!(o.scope, Some("global" | "team")) {
        "knowledge".to_string()
    } else {
        solution_guid(ctx, o.solution)?
    };
    let body = read_body(o.body_file, "--body-file")?;
    let req = term_body(o, &body);
    if let Some(reason) = share_reason {
        let mut headers = Vec::new();
        if let Some(key) = o.key {
            headers.push(("Idempotency-Key", key));
        }
        if let Some(area) = o.area {
            headers.push(("X-Zam-Area", area));
        }
        let response = ctx
            .client
            .post_json_with("/spaces/knowledge/entries", &req, &headers)
            .map_err(|e| explain_term_conflict(e, crate::cli_help::russian()))?;
        let created = response.status().as_u16() == 201;
        let entry = crate::client::read_json(response)?;
        if created {
            ctx.note_write("term");
        }
        return super::team::share_created(ctx, &entry, created, reason);
    }
    post_entry(ctx, &guid, &req, o.key, o.area)
        .map_err(|e| explain_term_conflict(e, crate::cli_help::russian()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.10 §17.6в п. 2 (раунд правок 1): слово — серия от трёх `?`, маски `????-??-??`, `?-?`
    /// (T13в N2) и через `.`, `/`, `_` (проверка 1) — не слова; испорченное тело — только ASCII,
    /// `?` не меньше четверти
    /// непробельных и слов не меньше 2 при кириллице в аргументах; без неё — 5 слов или 2 при
    /// доле `?` от половины (T13в N3); кириллица в теле, код с `??`, английский текст и цитата
    /// испорченного пути — не испорченное; пустое тело — отказ [`EMPTY_BODY`].
    #[test]
    fn mangled_and_empty_body() {
        assert_eq!(question_stats("?? ? ???? a?b ???"), (2, 11, 13));
        assert_eq!(question_stats("Why? What?").0, 0);
        // маски дат и шаблоны `?-?` — не слова; знаки `?` в них считаются
        assert_eq!(question_stats("????-??-?? ???-? ?-??? ????"), (1, 20, 24));
        // проверка M8.10 цикл 1: маски через любой разделитель без пробела — не слова; точка в
        // конце слова (за ней пробел или конец текста) — слово
        assert_eq!(
            question_stats("????.??.?? ??/??/???? ?_? ???:??"),
            (0, 23, 29)
        );
        assert_eq!(question_stats("?????. ?????."), (2, 10, 12));
        assert_eq!(question_stats("C:\\????\\x ???,???"), (1, 10, 16));
        let masks = "docs/plans/????-??-??-*.md docs/research/????-??-??-*.md\n";
        assert!(
            !mangled_body(masks, true),
            "маски путей при русском заголовке"
        );
        assert!(!mangled_body(masks, false));
        let dots = "logs/????.??.??/run.txt, backup ??/??/????.tar, ids ???_??? and ?_?\n";
        assert!(
            !mangled_body(dots, true),
            "маски через . / _ при русском заголовке"
        );
        let pwsh = "## ?????? ??????\n\n???? ?? ?????? CRLF.\n";
        assert!(mangled_body(pwsh, true));
        assert!(
            mangled_body(pwsh, false),
            "4 слова без кириллицы в аргументах, доля `?` 77 % — испорчено"
        );
        // короткая дописка без кириллицы в аргументах: 2 слова, 77 %
        assert!(mangled_body("????????? ????????? ?? 0.0.35", false));
        // 2 слова при доле ниже половины — мало без кириллицы в аргументах
        let half = "?????? ?????? run cargo test --workspace again\n";
        assert!(mangled_body(half, true));
        assert!(!mangled_body(half, false));
        let long = "???????? ?????? ?? ????????? ????? ???????? ????? CRLF.\n";
        assert!(mangled_body(long, false));
        assert!(!mangled_body("Why?? It failed?? Twice??", true));
        assert!(!mangled_body("Почему?? ?? ??", true));
        assert!(!mangled_body("Why?? It failed. Retry with -v??", true));
        let code = "var name = user?.Name ?? \"guest\";\nopts ??= new Options();\nreturn a ?? b;\n";
        assert!(!mangled_body(code, true));
        let quote = "Python failed: C:\\Users\\????????\\AppData\\python.exe not found, see \
                     ??????? in the log of the installer run on the build agent.\n";
        assert!(!mangled_body(quote, true));
        assert!(
            require_body(" \n\t").is_err_and(|e| e.code == crate::client::EXIT_INPUT
                && e.msg
                    == if crate::cli_help::russian() {
                        EMPTY_BODY
                    } else {
                        EMPTY_BODY_EN
                    })
        );
        assert!(require_body("x").is_ok());
    }

    #[test]
    fn term_request_body() {
        let aliases = vec!["summary".to_string()];
        let o = Term {
            title: "Выжимка",
            definition: "Короткая сводка записи",
            aliases: &aliases,
            code: &[],
            not_to_confuse: &[],
            body_file: None,
            area: None,
            solution: None,
            scope: None,
            share_reason: None,
            key: None,
        };
        let b = term_body(&o, "подробности");
        assert_eq!(b["kind"], "term");
        assert_eq!(b["title"], "Выжимка");
        assert_eq!(b["body"], "подробности");
        assert_eq!(b["data"]["definition"], "Короткая сводка записи");
        assert_eq!(b["data"]["aliases"], json!(["summary"]));
        assert_eq!(b["data"]["code"], json!([]));
    }

    #[test]
    fn term_conflict_explained() {
        let e = CliError::with_problem(
            4,
            "x",
            Some(json!({
                "type": "/problems/term-conflict",
                "conflicts": [{"id": "i1", "title": "Выжимка", "matched": "summary"}],
            })),
        );
        let r = explain_term_conflict(e, true);
        assert_eq!(r.code, crate::client::EXIT_CONFLICT);
        assert!(
            r.msg.contains("«summary» — термин «Выжимка» (i1)"),
            "{}",
            r.msg
        );
        // чужая ошибка не меняется
        let other = CliError::with_problem(4, "иное", None);
        assert_eq!(explain_term_conflict(other, true).msg, "иное");
    }

    #[test]
    fn refs_grouped() {
        let d = changelog_data(
            "feat",
            &[
                "commit:abc".into(),
                "file:src/a.rs".into(),
                "commit:def".into(),
                "issue:42".into(),
                "note:01ABC".into(),
            ],
        )
        .unwrap();
        assert_eq!(d["refs"]["commits"], json!(["abc", "def"]));
        assert_eq!(d["refs"]["files"], json!(["src/a.rs"]));
        assert_eq!(d["refs"]["issues"], json!(["42"]));
        assert_eq!(d["refs"]["notes"], json!(["01ABC"]));
        assert!(changelog_data("fix", &[]).unwrap().get("refs").is_none());
    }

    #[test]
    fn bad_refs() {
        for r in ["url:x", "commit:", ":x", "", "file:"] {
            assert_eq!(
                parse_ref(r).unwrap_err().code,
                crate::client::EXIT_INPUT,
                "{r}"
            );
        }
        // двоеточие внутри значения сохраняется
        assert_eq!(parse_ref("file:C:/a").unwrap(), ("files", "C:/a".into()));
        // путь без вида — файл (в том числе с буквой диска и с `\`)
        assert_eq!(parse_ref("src/a.rs").unwrap(), ("files", "src/a.rs".into()));
        assert_eq!(
            parse_ref("C:\\p\\a.rs").unwrap(),
            ("files", "C:\\p\\a.rs".into())
        );
        assert_eq!(parse_ref("abc").unwrap(), ("files", "abc".into()));
        assert_eq!(parse_ref("dir/a:b").unwrap(), ("files", "dir/a:b".into()));
    }
}
