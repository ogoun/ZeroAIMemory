//! Мелочи CLI `zam` под агентом без терминала (M8.10 §17.6в п. 2, 6) против заглушки HTTP:
//! отказ на тело, испорченное кодировкой конвейера, и на пустое тело разбора — до запроса к
//! серверу; голый id в `zam read` — одна попытка как записи журнала; строка умолчания
//! `certainty` — после строки id, когда вывод не в терминал.
mod common;

use std::path::Path;
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

/// Id записи, которую отдаёт заглушка.
const ID: &str = "01J0000000000000000000000E";
/// Строка stderr об умолчании агента (как `DEFAULT_CERTAINTY_NOTE` клиента).
const NOTE: &str =
    "certainty: hypothesis (умолчание агента; проверено — --certainty theorem и доказательство)";
/// Тело, которое PowerShell 5.1 без `$OutputEncoding` передаёт вместо кириллицы.
const MANGLED: &str = "## ?????? ??????\n\n???? ?? ?????? CRLF ? shebang.\n";
/// Длинное испорченное тело: его узнают и без кириллицы в аргументах (`zam insight append`).
const MANGLED_LONG: &str =
    "## ???????? ??????\n\n???????? ?????? ?? ????????? ????? ???????? ????? CRLF.\n";
/// GUID решения для команд с `--solution`.
const SOL: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e5a";

/// Заглушка записи журнала: `POST …/entries` — 201 с записью [`ID`] (`certainty: hypothesis`).
fn entry_stub() -> (String, common::Seen) {
    common::stub_body(Arc::new(|_: &str, _: &str, _: usize, _: &Value| {
        let e = json!({"id": ID, "rev": 1, "kind": "insight", "certainty": "hypothesis"});
        (201, e.to_string(), Duration::ZERO)
    }))
}

/// `zam` в каталоге `dir` (он же «домашний») с адресом `url` и токеном.
fn cmd(url: &str, dir: &Path) -> assert_cmd::Command {
    let mut c = common::zam_cmd();
    c.env("ZAM_URL", url)
        .env("ZAM_TOKEN", "zam_x")
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .current_dir(dir);
    c
}

fn zam(url: &str, dir: &Path, args: &[&str], stdin: &[u8]) -> Output {
    cmd(url, dir)
        .args(args)
        .write_stdin(stdin.to_vec())
        .output()
        .unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// `zam log insight` в Knowledge с видом `kind` и заголовком на кириллице.
fn log_args<'a>(kind: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec![
        "log",
        "insight",
        "--kind",
        kind,
        "--title",
        "Сборка документа",
        "--scope",
        "global",
    ];
    a.extend_from_slice(extra);
    a
}

/// M8.10 §17.6в п. 2: тело только из ASCII с сериями «???», а в заголовке кириллица — отказ,
/// код 6, до запроса: из stdin — совет `$OutputEncoding` или `--body-file`, из файла — записать
/// его заново в UTF-8; то же у `zam log changelog` и `zam write` (флаг файла — `--file`).
#[test]
fn log_refuses_question_marks_body() {
    let (url, seen) = entry_stub();
    let d = common::sandbox("cli", "mangled-body");
    let o = zam(&url, &d, &log_args("gotcha", &[]), MANGLED.as_bytes());
    assert_eq!(o.status.code(), Some(6), "{}", err(&o));
    let e = err(&o);
    assert!(
        e.contains(
            "тело пришло без кириллицы (вместо неё „??“): PowerShell передал stdin не в UTF-8 — \
             задайте `$OutputEncoding = [Text.UTF8Encoding]::new($false)` или передайте файл \
             `--body-file`"
        ),
        "{e}"
    );
    let f = d.join("body.md");
    std::fs::write(&f, MANGLED).unwrap();
    let o = zam(
        &url,
        &d,
        &log_args("gotcha", &["--body-file", f.to_str().unwrap()]),
        b"",
    );
    assert_eq!(o.status.code(), Some(6), "{}", err(&o));
    assert!(
        err(&o).contains("запишите файл заново в UTF-8"),
        "{}",
        err(&o)
    );
    let o = zam(
        &url,
        &d,
        &[
            "log",
            "changelog",
            "--kind",
            "fix",
            "--title",
            "Починка сборки",
            "--solution",
            SOL,
        ],
        MANGLED.as_bytes(),
    );
    assert_eq!(o.status.code(), Some(6), "{}", err(&o));
    assert!(err(&o).contains("`--body-file`"), "{}", err(&o));
    let o = zam(
        &url,
        &d,
        &["write", "knowledge:Сборка/Документы"],
        MANGLED.as_bytes(),
    );
    assert_eq!(o.status.code(), Some(6), "{}", err(&o));
    assert!(
        err(&o).contains("или передайте файл `--file`"),
        "{}",
        err(&o)
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
}

/// M8.10 §17.6в п. 2: у `gotcha`, `failure`, `discovery`, `experiment` пустое тело (нет stdin и
/// `--body-file`, одни пробелы) — отказ, код 6, до запроса; у `pattern` тело необязательно.
#[test]
fn log_refuses_empty_insight_body() {
    let (url, seen) = entry_stub();
    let d = common::sandbox("cli", "empty-body");
    for kind in ["gotcha", "failure", "discovery", "experiment"] {
        for stdin in [&b""[..], b" \n\t\n"] {
            let o = zam(&url, &d, &log_args(kind, &[]), stdin);
            assert_eq!(o.status.code(), Some(6), "{kind}: {}", err(&o));
            assert!(
                err(&o).contains("пустое тело: передайте --body-file <файл> или текст в stdin"),
                "{kind}: {}",
                err(&o)
            );
        }
    }
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
    let o = zam(&url, &d, &log_args("pattern", &[]), b"");
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// M8.10 §17.6в п. 2: английский текст с «??» в одном-двух местах при кириллице в заголовке —
/// не испорченное тело: запись уходит как есть.
#[test]
fn log_accepts_ascii_body_with_questions() {
    let (url, seen) = entry_stub();
    let d = common::sandbox("cli", "ascii-questions");
    let body = "Why?? The build failed on CI, retry with -v?? Fixed by LF.\n";
    let o = zam(&url, &d, &log_args("gotcha", &[]), body.as_bytes());
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout), format!("{ID}@1\n"));
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), 1, "{s:?}");
    assert!(s[0].1.ends_with("/spaces/knowledge/entries"), "{s:?}");
    assert_eq!(s[0].2["body"], body);
}

/// `std::process::Command` с программой, аргументами, окружением и каталогом `c` — чтобы
/// направить stdout и stderr в один файл (у `assert_cmd::Command` своих потоков нет).
fn to_std(c: &assert_cmd::Command) -> std::process::Command {
    let mut s = std::process::Command::new(c.get_program());
    s.args(c.get_args());
    for (k, v) in c.get_envs() {
        match v {
            Some(v) => s.env(k, v),
            None => s.env_remove(k),
        };
    }
    if let Some(dir) = c.get_current_dir() {
        s.current_dir(dir);
    }
    s
}

#[test]
fn log_default_language_preserves_id_and_user_text() {
    let (url, seen) = entry_stub();
    let d = common::sandbox("cli", "english-log");
    let body = "Сборка документа\n";
    let result = cmd(&url, &d)
        .env_remove("ZAM_LANG")
        .args(log_args("gotcha", &[]))
        .write_stdin(body.as_bytes())
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", err(&result));
    assert_eq!(result.stdout, format!("{ID}@1\n").as_bytes());
    assert!(err(&result).contains("certainty: hypothesis (agent default)"));
    let bad = cmd(&url, &d)
        .env_remove("ZAM_LANG")
        .args(log_args("gotcha", &[]))
        .write_stdin(Vec::<u8>::new())
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(6));
    assert!(err(&bad).contains("Empty body."));
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].2["body"], body);
}

/// M8.10 §17.6в п. 6: stdout и stderr — один файл (не терминал, как у Codex): строка умолчания
/// `certainty` идёт после строки id и отделена переводом строки — не склеивается с id.
#[test]
fn log_certainty_note_after_id_when_not_tty() {
    let (url, _seen) = entry_stub();
    let d = common::sandbox("cli", "certainty-order");
    let body = d.join("body.md");
    std::fs::write(&body, "Разбор: CRLF ломает shebang.\n").unwrap();
    let mut c = cmd(&url, &d);
    c.args(log_args("gotcha", &["--body-file", body.to_str().unwrap()]));
    let out = d.join("out.txt");
    let f = std::fs::File::create(&out).unwrap();
    let status = to_std(&c)
        .stdin(Stdio::null())
        .stdout(f.try_clone().unwrap())
        .stderr(f)
        .status()
        .unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(status.success(), "{text}");
    assert_eq!(text, format!("{ID}@1\n\n{NOTE}\n"));
}

/// M8.10 §17.6в п. 6: `zam read <ULID>` без префикса — узла нет (404), id читается одной
/// попыткой как запись журнала `e:<id>`; нет и записи — код 5 с подсказкой о префиксах; с
/// `--section` попытки нет.
#[test]
fn read_bare_id_falls_back_to_entry() {
    let missing = "01J0000000000000000000000Z";
    let (url, seen) =
        common::stub_body(Arc::new(move |_: &str, path: &str, _: usize, b: &Value| {
            if path.contains("/nodes/") {
                let p = json!({"type": "/problems/not-found", "title": "нет узла", "status": 404});
                return (404, p.to_string(), Duration::ZERO);
            }
            let id = b["items"][0]["id"].as_str().unwrap_or_default().to_string();
            let item = if id == format!("e:{ID}") {
                json!({"id": id, "text": "# Запись\n\nТекст записи.\n"})
            } else {
                json!({"id": id, "error": "not_found"})
            };
            (200, json!({"items": [item]}).to_string(), Duration::ZERO)
        }));
    let d = common::sandbox("cli", "read-bare-id");
    let o = zam(&url, &d, &["read", ID], b"");
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        "# Запись\n\nТекст записи.\n"
    );
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.len(), 2, "{s:?}");
        assert!(s[0].1.contains(&format!("/nodes/{ID}")), "{s:?}");
        assert!(s[1].1.ends_with("/read"), "{s:?}");
        assert_eq!(s[1].2["items"][0]["id"], format!("e:{ID}"));
    }
    let o = zam(&url, &d, &["read", missing], b"");
    assert_eq!(o.status.code(), Some(5), "{}", err(&o));
    assert!(
        err(&o).contains(&format!(
            "{missing}: нет узла и записи журнала: укажите префикс: n: узел, i:/k:/c:… запись \
             журнала"
        )),
        "{}",
        err(&o)
    );
    // с `--section` — только узел
    let before = seen.lock().unwrap().len();
    let o = zam(&url, &d, &["read", ID, "--section", "Итоги"], b"");
    assert_eq!(o.status.code(), Some(5), "{}", err(&o));
    assert!(
        err(&o).contains("нет заметки или секции «Итоги»"),
        "{}",
        err(&o)
    );
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), before + 1, "{s:?}");
    assert!(!s[before].1.ends_with("/read"), "{s:?}");
}

/// Отказ на испорченное тело: код 6, текст про кириллицу, без запросов к серверу.
fn assert_mangled(o: &Output, seen: &common::Seen, what: &str, text: &str) {
    assert_eq!(o.status.code(), Some(6), "{what}: {}", err(o));
    assert!(err(o).contains(text), "{what}: {}", err(o));
    assert!(err(o).contains("без кириллицы"), "{what}: {}", err(o));
    let s = seen.lock().unwrap();
    assert!(s.is_empty(), "{what}: {s:?}");
}

/// M8.10 §17.6в п. 2, раунд правок 1: проверка испорченного тела — во всех командах, где тело
/// приходит из stdin или файла: `task new`, `question ask`, `insight supersede`, `insight
/// append` (без кириллицы в аргументах — длинное тело), `idea new --file`, `idea review
/// --summary-file`, `report`, `cache put`, `release add --notes-file`; до запроса к серверу.
#[test]
fn every_body_command_refuses_mangled_body() {
    let (url, seen) = entry_stub();
    let d = common::sandbox("cli", "mangled-everywhere");
    let f = d.join("body.md");
    std::fs::write(&f, MANGLED).unwrap();
    let long = d.join("long.md");
    std::fs::write(&long, MANGLED_LONG).unwrap();
    let (f, long) = (f.to_str().unwrap(), long.to_str().unwrap());
    let (idea, source) = (format!("w:{ID}"), format!("n:{ID}"));
    let stdin_text = "или передайте файл `--body-file`";
    let file_text = "запишите файл заново в UTF-8";
    let cases: [(&str, Vec<&str>, &[u8], &str); 10] = [
        (
            "task new",
            vec!["task", "new", "--title", "Сборка", "--solution", SOL],
            MANGLED.as_bytes(),
            stdin_text,
        ),
        (
            "question ask",
            vec![
                "question",
                "ask",
                "--title",
                "Какой путь?",
                "--solution",
                SOL,
            ],
            MANGLED.as_bytes(),
            stdin_text,
        ),
        (
            "insight supersede",
            vec![
                "insight",
                "supersede",
                ID,
                "--kind",
                "gotcha",
                "--title",
                "Сборка документа",
                "--body-file",
                f,
            ],
            b"",
            file_text,
        ),
        (
            "insight append",
            vec!["insight", "append", ID],
            MANGLED_LONG.as_bytes(),
            stdin_text,
        ),
        (
            "insight append --body-file",
            vec!["insight", "append", ID, "--body-file", long],
            b"",
            file_text,
        ),
        (
            "idea new --file",
            vec![
                "idea", "new", "Идея", "--file", f, "--origin", "agent", "--global",
            ],
            b"",
            file_text,
        ),
        (
            "idea review --summary-file",
            vec!["idea", "review", &idea, "--decline", "--summary-file", long],
            b"",
            file_text,
        ),
        (
            "report",
            vec!["report", f, "--title", "Отчёт о сборке", "--solution", SOL],
            b"",
            file_text,
        ),
        (
            "cache put",
            vec![
                "cache",
                "put",
                "--query",
                "Как собрать документ",
                "--sources",
                &source,
            ],
            MANGLED.as_bytes(),
            "или передайте файл `--file`",
        ),
        (
            "release add --notes-file",
            vec![
                "release",
                "add",
                "1.2.0",
                "--notes-file",
                long,
                "--solution",
                SOL,
            ],
            b"",
            file_text,
        ),
    ];
    for (what, args, stdin, text) in cases {
        let o = zam(&url, &d, &args, stdin);
        assert_mangled(&o, &seen, what, text);
    }
}

/// M8.10 §17.6в п. 2, раунд правок 1: код с `??` и `??=` (C#, JS) при русском заголовке — не
/// испорченное тело: серии из двух `?` не считаются, запись уходит как есть.
#[test]
fn log_accepts_code_body_with_null_coalescing() {
    let (url, seen) = entry_stub();
    let d = common::sandbox("cli", "code-questions");
    let body = "```cs\nvar name = user?.Name ?? \"guest\";\ncache ??= new();\n\
                var x = a ?? b ?? c;\n```\n";
    let o = zam(&url, &d, &log_args("gotcha", &[]), body.as_bytes());
    assert!(o.status.success(), "{}", err(&o));
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), 1, "{s:?}");
    assert_eq!(s[0].2["body"], body);
}

/// M8.10 §17.6в п. 4, раунд правок 1: предупреждения ответа записи (`warnings`) — строками
/// «предупреждение: …» в stderr после строки записи; с `--json` — только в JSON.
#[test]
fn log_prints_entry_warnings() {
    let warning = "trigger_too_broad: python — ловит любую команду программы";
    let (url, _seen) = common::stub_body(Arc::new(move |_: &str, _: &str, _: usize, _: &Value| {
        let e = json!({
            "id": ID, "rev": 1, "kind": "insight", "certainty": "hypothesis",
            "warnings": [warning],
        });
        (201, e.to_string(), Duration::ZERO)
    }));
    let d = common::sandbox("cli", "entry-warnings");
    let args = log_args("gotcha", &["--trigger", "command_regex:python"]);
    let o = zam(&url, &d, &args, "Разбор: CRLF ломает shebang.\n".as_bytes());
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout), format!("{ID}@1\n"));
    assert!(
        err(&o).contains(&format!("предупреждение: {warning}\n")),
        "{}",
        err(&o)
    );
    let mut args = args;
    args.push("--json");
    let o = zam(&url, &d, &args, "Разбор: CRLF ломает shebang.\n".as_bytes());
    assert!(o.status.success(), "{}", err(&o));
    assert!(!err(&o).contains("предупреждение:"), "{}", err(&o));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("trigger_too_broad"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

/// Поправка 0.0.37-m9.1.1 (Д3 живой проверки): `zam recall <событие>` — `POST /api/v1/recall` с
/// событием и полями, текст пакета в stdout; `post_tool` без `--error` — отказ до запроса (код 6).
#[test]
fn recall_posts_event_and_prints_text() {
    let (url, seen) = common::stub_body(Arc::new(|_: &str, p: &str, _: usize, _: &Value| {
        let body = if p.ends_with("/recall") {
            json!({"text": "### Задачи\nZeroAIMemory: [open] пример — k:01J0", "hints": []})
        } else {
            json!({})
        };
        (200, body.to_string(), Duration::ZERO)
    }));
    let d = common::sandbox("cli", "recall");
    let o = zam(
        &url,
        &d,
        &["recall", "brief", "--task", "почини парсер"],
        b"",
    );
    assert!(o.status.success(), "{}", err(&o));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout),
        "### Задачи\nZeroAIMemory: [open] пример — k:01J0\n"
    );
    let posted: Vec<Value> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "POST" && p.ends_with("/recall"))
        .map(|(_, _, b)| b.clone())
        .collect();
    assert_eq!(
        posted,
        vec![json!({"event": "brief", "task": "почини парсер"})]
    );
    let o = zam(&url, &d, &["recall", "post_tool"], b"");
    assert_eq!(o.status.code(), Some(6), "{}", err(&o));
    assert!(err(&o).contains("--error"), "{}", err(&o));
    let n = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, p, _)| p.ends_with("/recall"))
        .count();
    assert_eq!(n, 1, "отказ — без запроса");
}
