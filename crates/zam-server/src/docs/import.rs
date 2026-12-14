//! Временное хранилище анализа импорта документов (M8.6 §4): `<data_dir>/tmp/import/<token>/`.
//!
//! Каталог токена: `meta.json` ([`Meta`]: пользователь, база, пространство, срок, итог анализа
//! по файлам), исходники `<i>.src` и Markdown `<i>.md` принятых файлов. Токен — 128 случайных
//! бит (32 hex), привязан к пользователю, базе и пространству; живёт [`TTL`] (30 минут).
//!
//! - **Захват** при записи ([`claim`]): каталог атомарно переименовывается в
//!   `<token>.commit-<случайное>` — второй одновременный `commit` того же токена его уже не
//!   найдёт (404), а не создаст заметки дважды. После записи каталог удаляется.
//! - **Уборка** ([`sweep`]) — при каждом анализе и записи и при запуске сервера: каталоги с
//!   истёкшим сроком, без `meta.json` старше срока, брошенные захваты (процесс упал посреди
//!   записи) старше срока. Фоновая задача не нужна: без обращений каталоги лишь ждут следующего
//!   вызова или перезапуска **[решение исполнителя M8.6]**.
//! - **Предел на пользователя** — [`TOKENS_PER_USER`] живых анализов: новый вытесняет самый
//!   старый (место на диске не растёт от брошенных окон импорта).
//!
//! Каталог `tmp/` не входит в копии (`backup` берёт `system.db`, `users/`, `blobs/`).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use zam_core::Id;

/// Срок жизни анализа.
pub const TTL: Duration = Duration::from_secs(30 * 60);
/// Живых анализов на пользователя.
pub const TOKENS_PER_USER: usize = 4;
/// Имя файла итога анализа.
const META: &str = "meta.json";
/// Метка захваченного каталога.
const CLAIMED: &str = ".commit-";

/// Каталог анализов импорта: `<data_dir>/tmp/import`.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("tmp").join("import")
}

/// Новый токен: 32 hex.
pub fn new_token() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// Строка — токен (32 hex в нижнем регистре): иначе к каталогам не обращаемся.
pub fn valid_token(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Итог анализа одного файла (поля ответа `preview`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileMeta {
    pub i: usize,
    pub name: String,
    pub size: u64,
    pub kind: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub title_source: String,
    pub chars: usize,
    pub preview: String,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub recognize: bool,
}

/// Анализ: чей, где, до какого срока, что в нём.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    pub user: Id,
    pub owner: Id,
    pub space: Id,
    /// Секунды UNIX создания и истечения.
    pub created: u64,
    pub expires: u64,
    pub files: Vec<FileMeta>,
}

impl Meta {
    pub fn expired(&self, now: u64) -> bool {
        now >= self.expires
    }
}

/// Секунды UNIX сейчас.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn src_path(dir: &Path, i: usize) -> PathBuf {
    dir.join(format!("{i}.src"))
}

pub fn md_path(dir: &Path, i: usize) -> PathBuf {
    dir.join(format!("{i}.md"))
}

/// Записывает итог анализа (через временный файл и переименование).
pub async fn save(dir: &Path, meta: &Meta) -> std::io::Result<()> {
    let body = serde_json::to_vec(meta).map_err(std::io::Error::other)?;
    let tmp = dir.join(format!("{META}.tmp"));
    tokio::fs::write(&tmp, body).await?;
    tokio::fs::rename(&tmp, dir.join(META)).await
}

/// Итог анализа каталога; нет или не читается — `None`.
pub async fn load(dir: &Path) -> Option<Meta> {
    let b = tokio::fs::read(dir.join(META)).await.ok()?;
    serde_json::from_slice(&b).ok()
}

fn load_sync(dir: &Path) -> Option<Meta> {
    let b = std::fs::read(dir.join(META)).ok()?;
    serde_json::from_slice(&b).ok()
}

/// Захват каталога токена для записи: переименование в `<token>.commit-<случайное>`; нет
/// каталога (истёк, уже записан, захвачен другим запросом) — `None`.
pub async fn claim(root: &Path, token: &str) -> Option<PathBuf> {
    if !valid_token(token) {
        return None;
    }
    let to = root.join(format!("{token}{CLAIMED}{:016x}", rand::random::<u64>()));
    tokio::fs::rename(root.join(token), &to).await.ok()?;
    // время изменения каталога — «сейчас»: уборка считает захват брошенным по возрасту
    // каталога и не тронет идущую запись
    let _ = tokio::fs::write(to.join(".claimed"), b"").await;
    Some(to)
}

/// Возврат захваченного каталога (токен чужого пользователя или пространства: владельцу анализ
/// ещё нужен).
pub async fn unclaim(root: &Path, claimed: &Path, token: &str) {
    if let Err(e) = tokio::fs::rename(claimed, root.join(token)).await {
        tracing::warn!(error = %e, "каталог анализа импорта не возвращён");
        remove(claimed.to_path_buf()).await;
    }
}

/// Удаляет каталог анализа (ошибка — в журнал).
pub async fn remove(dir: PathBuf) {
    if let Err(e) = tokio::fs::remove_dir_all(&dir).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %dir.display(), error = %e, "каталог анализа импорта не удалён");
    }
}

/// Возраст записи каталога по времени изменения.
fn age(p: &Path, now: SystemTime) -> Duration {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| now.duration_since(t).ok())
        .unwrap_or(Duration::ZERO)
}

/// Уборка: истёкшие анализы, каталоги без итога и брошенные захваты старше [`TTL`]; анализы
/// пользователя `keep_for` сверх [`TOKENS_PER_USER`] − 1 (место под новый) — самые старые.
pub fn sweep_sync(root: &Path, keep_for: Option<Id>) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    let now = now_secs();
    let sys_now = SystemTime::now();
    let mut mine: Vec<(u64, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let token_dir = valid_token(&name);
        let stale = match load_sync(&p) {
            Some(m) if token_dir => {
                if keep_for == Some(m.user) && !m.expired(now) {
                    mine.push((m.created, p.clone()));
                }
                m.expired(now)
            }
            // захват (запись идёт или процесс упал) и каталог без итога (анализ идёт) — по
            // возрасту
            _ => age(&p, sys_now) > TTL,
        };
        if stale && let Err(err) = std::fs::remove_dir_all(&p) {
            tracing::warn!(path = %p.display(), error = %err, "старый анализ импорта не удалён");
        }
    }
    if mine.len() >= TOKENS_PER_USER {
        mine.sort();
        let extra = mine.len() + 1 - TOKENS_PER_USER;
        for (_, p) in mine.into_iter().take(extra) {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
}

/// [`sweep_sync`] вне потока async.
pub async fn sweep(root: PathBuf, keep_for: Option<Id>) {
    let _ = tokio::task::spawn_blocking(move || sweep_sync(&root, keep_for)).await;
}

/// Каталог анализа, удаляемый при выходе из области, если не снят ([`DirGuard::keep`]).
pub struct DirGuard(Option<PathBuf>);

impl DirGuard {
    pub fn new(dir: PathBuf) -> Self {
        DirGuard(Some(dir))
    }

    pub fn path(&self) -> &Path {
        self.0.as_deref().expect("каталог есть")
    }

    /// Каталог остаётся.
    pub fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for DirGuard {
    fn drop(&mut self) {
        if let Some(d) = self.0.take() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let t = new_token();
        assert!(valid_token(&t), "{t}");
        assert_ne!(t, new_token());
        for bad in ["", "../x", &"A".repeat(32), &"0".repeat(31)] {
            assert!(!valid_token(bad));
        }
    }

    #[test]
    fn sweep_removes_expired_and_keeps_live() {
        let base = crate::test_util::dir_in_target("import-sweep");
        let user = Id::new();
        let mk = |token: &str, created: u64, expires: u64| {
            let d = base.join(token);
            std::fs::create_dir_all(&d).unwrap();
            let m = Meta {
                user,
                owner: user,
                space: Id::new(),
                created,
                expires,
                files: Vec::new(),
            };
            std::fs::write(d.join(META), serde_json::to_vec(&m).unwrap()).unwrap();
            d
        };
        let now = now_secs();
        let old = mk(&"1".repeat(32), now - 4000, now - 10);
        let live: Vec<PathBuf> = (0..4)
            .map(|k| mk(&format!("{k:032x}"), now - 100 + k, now + 1000))
            .collect();
        sweep_sync(&base, Some(user));
        assert!(!old.exists());
        // четыре живых, место под новый: самый старый вытеснен
        assert!(!live[0].exists());
        assert!(live[1..].iter().all(|d| d.exists()));
        let _ = std::fs::remove_dir_all(&base);
    }
}
