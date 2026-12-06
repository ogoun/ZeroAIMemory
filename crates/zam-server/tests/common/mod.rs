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

/// Уникальный (по имени) пустой каталог внутри target.
pub fn tmp(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("boot-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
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

/// Объекты 0027 базы `db` — `(тип, имя)` таблиц миграции и их индексов (тесты миграций старых
/// баз сверяют прежние объекты схемы без них; эталон 0027 —
/// `zam-store/tests/migrate_rebuild.rs::objects_0027`).
pub async fn objects_0027(db: &zam_store::Db) -> Vec<(String, String)> {
    db.read(|c| {
        let mut st = c.prepare(
            "SELECT type, name FROM sqlite_master WHERE tbl_name IN
               (SELECT value FROM json_each(?1)) ORDER BY type, name",
        )?;
        let list = serde_json::to_string(&TABLES_0027).unwrap();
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
