//! Общие помощники интеграционных тестов.
#![allow(dead_code)]
use std::path::{Path, PathBuf};

pub mod api;
pub mod attach;
pub mod check;
pub mod fake_github;
pub mod heavy;
pub mod ml;
pub mod mock_model;
pub mod models;
pub mod process;
pub mod qdrant;
pub mod read;
pub mod reports;

use zam_server::config::ServerConfig;

/// Уникальный (по имени) пустой каталог внутри target. Остаток прошлого прогона удаляется с
/// повторами ([`remove_dir_retry`]); не удалился — паника с путём: тест на грязном стенде падал
/// бы непонятно (рецензия A, T5: на Windows — занятый файл утёкшего процесса).
pub fn tmp(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("boot-{name}"));
    if let Err(e) = remove_dir_retry(&d) {
        panic!("каталог прошлого прогона {} не удалён: {e}", d.display());
    }
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Удаляет каталог `dir` целиком: на Windows файл только что остановленного процесса теста
/// (сервер, рабочий процесс разбора) может быть занят ещё мгновение — до 50 попыток через
/// 100 мс. Каталога нет — успех; не удалился — последняя ошибка.
pub fn remove_dir_retry(dir: &Path) -> std::io::Result<()> {
    let mut last = None;
    for _ in 0..50 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => last = Some(e),
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("каталог не удалён")))
}

/// Конфигурация теста в каталоге `dir`. Рабочий процесс разбора документов — бинарник пакета:
/// текущий исполняемый файл теста подкоманды `doc-worker` не знает. Ночная проверка выключена
/// (M7.3, решение 67): умолчание `check = "nightly"` в 04:30 UTC запускало бы её в любом тестовом
/// сервере в окне, в том числе при часах, замороженных в окне; тесты ночи включают её сами.
/// Проверка выпусков на GitHub выключена (M8.9 §4): процесс `serve` с конфигурацией из этой
/// функции (`toml::to_string(&cfg_in(..))`) через 2 мин пошёл бы на api.github.com; тесты
/// проверки включают её сами с адресом поддельного API (`common::fake_github`).
pub fn cfg_in(dir: PathBuf) -> ServerConfig {
    let mut c = ServerConfig {
        data_dir: dir,
        ..ServerConfig::default()
    };
    c.docs.worker_program = Some(PathBuf::from(env!("CARGO_BIN_EXE_zam-server")));
    c.works.check = zam_server::config::CheckMode::Off;
    c.update.check = false;
    c
}

/// Файлы каталога (рекурсивно), содержащие байты `needle` (нет каталога — пусто).
pub fn files_containing(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_containing(&p, needle));
        } else if let Ok(b) = std::fs::read(&p)
            && b.windows(needle.len()).any(|w| w == needle)
        {
            out.push(p);
        }
    }
    out
}

/// Семь таблиц миграции 0027 базы пользователя (M7.3): только новые, прежние не меняются.
pub const TABLES_0027: [&str; 7] = [
    "check_results",
    "check_runs",
    "probes",
    "proposals",
    "usage_opened",
    "work_calls",
    "works",
];

/// Четыре таблицы миграции 0028 базы пользователя (M9.1, посредник памяти). Из прежних таблиц 0028
/// меняет только `sessions`: столбец [`SESSIONS_COLUMN_0028`] и индекс [`SESSIONS_INDEX_0028`].
pub const TABLES_0028: [&str; 4] = [
    "agent_quota",
    "model_usage_daily",
    "session_steps",
    "usage_batches",
];

pub use zam_store::{SESSIONS_COLUMN_0028, SESSIONS_INDEX_0028};

/// Объект схемы базы до 0028 — `(тип, имя, SQL без лишних пробелов)` — каким его оставляет 0028:
/// у таблицы `sessions` — столбец [`SESSIONS_COLUMN_0028`] в конце, прочие объекты — как есть.
pub fn with_0028_sessions(o: &(String, String, String)) -> (String, String, String) {
    let mut o = o.clone();
    if o.0 == "table" && o.1 == "sessions" {
        assert!(!o.2.contains("last_step_at"), "{}", o.2);
        let head = o.2.strip_suffix(')').expect("SQL sessions — до скобки");
        o.2 = format!("{head}, {SESSIONS_COLUMN_0028})");
    }
    o
}

/// Объекты 0027 базы `db` — `(тип, имя)` таблиц миграции и их индексов (тесты миграций старых
/// баз сверяют прежние объекты схемы без них; эталон 0027 —
/// `zam-store/tests/migrate_rebuild.rs::objects_0027`).
pub async fn objects_0027(db: &zam_store::Db) -> Vec<(String, String)> {
    objects_of(db, &TABLES_0027).await
}

/// Объекты 0028 базы `db` — как [`objects_0027`], и индекс [`SESSIONS_INDEX_0028`] на прежней
/// таблице `sessions` (эталон — `zam-store/tests/migrate_rebuild.rs::objects_0028`).
pub async fn objects_0028(db: &zam_store::Db) -> Vec<(String, String)> {
    let mut objs = objects_of(db, &TABLES_0028).await;
    let index = ("index".to_string(), SESSIONS_INDEX_0028.to_string());
    assert!(
        objects_of(db, &["sessions"]).await.contains(&index),
        "нет индекса {SESSIONS_INDEX_0028}"
    );
    objs.push(index);
    objs.sort();
    objs
}

/// Объекты 0029, которых нет в старых базах или чей SQL меняет миграция. Столбец 0030 у
/// `session_steps` уже покрыт [`objects_0028`]: функция берёт и индекс этой таблицы.
pub async fn objects_0029(db: &zam_store::Db) -> Vec<(String, String)> {
    objects_of(
        db,
        &[
            "attachment_docs",
            "blob_extract",
            "blob_ocr_pages",
            "proposals",
            "recognize_jobs",
            "team_review_files",
            "team_sources",
        ],
    )
    .await
}

/// 0031–0032 добавляют таблицу и два триггера на существующей таблице nodes.
/// Сама nodes и её прежние триггеры участвуют в сравнении старой и новой схемы.
pub async fn reflection_objects(db: &zam_store::Db) -> Vec<(String, String)> {
    let mut result = objects_of(db, &["reflection_jobs"]).await;
    assert!(result.contains(&("table".into(), "reflection_jobs".into())));
    assert!(result.contains(&("index".into(), "reflection_due".into())));
    let nodes = objects_of(db, &["nodes"]).await;
    for name in ["reflection_revoke", "reflection_discard_draft"] {
        let trigger = ("trigger".to_owned(), name.to_owned());
        assert!(nodes.contains(&trigger));
        result.push(trigger);
    }
    result
}

/// 0033 добавляет три таблицы. В каждой есть первичный ключ и одно
/// ограничение UNIQUE. Проверяем точный набор до сравнения прежней схемы.
pub async fn chat_objects(db: &zam_store::Db) -> Vec<(String, String)> {
    let tables = ["agent_chats", "agent_chat_members", "agent_chat_messages"];
    let mut expected = Vec::new();
    for table in tables {
        expected.push(("table".to_owned(), table.to_owned()));
        for i in 1..=2 {
            expected.push(("index".to_owned(), format!("sqlite_autoindex_{table}_{i}")));
        }
    }
    expected.sort();
    let actual = objects_of(db, &tables).await;
    assert_eq!(actual, expected);
    actual
}

/// `(тип, имя)` объектов `sqlite_master` таблиц `tables` базы `db` по порядку.
async fn objects_of(db: &zam_store::Db, tables: &[&str]) -> Vec<(String, String)> {
    let list = serde_json::to_string(tables).unwrap();
    db.read(move |c| {
        let mut st = c.prepare(
            "SELECT type, name FROM sqlite_master WHERE tbl_name IN
               (SELECT value FROM json_each(?1)) ORDER BY type, name",
        )?;
        let rows = st
            .query_map([list], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    })
    .await
    .unwrap()
}

/// Несуществующая ссылка того же вида, что `r`: префикс до `:` тот же, каждая цифра — другая
/// цифра, буква — другая буква того же регистра (Crockford у id, `a`–`f` у hex). Оценка токенов
/// без модели (M6, задача 5: подсерии по смене вида символа) у неё та же, что у `r`, и `~N tok`
/// ответов совпадает.
pub fn ghost_like(r: &str) -> String {
    const CROCKFORD: &[u8] = b"ABCDEFGHJKMNPQRSTVWXYZ";
    let (pre, rest) = r.rsplit_once(':').map_or(("", r), |(p, x)| (p, x));
    let body: String = rest
        .chars()
        .map(|c| match c {
            '0'..='9' => char::from(b'0' + (c as u8 - b'0' + 1) % 10),
            'a'..='f' => char::from(b'a' + (c as u8 - b'a' + 1) % 6),
            'A'..='Z' => {
                let i = CROCKFORD.iter().position(|&x| x == c as u8).unwrap_or(0);
                char::from(CROCKFORD[(i + 1) % CROCKFORD.len()])
            }
            c => c,
        })
        .collect();
    if pre.is_empty() {
        body
    } else {
        format!("{pre}:{body}")
    }
}
