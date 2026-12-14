//! Вложения (§6.1, §6.5 ТЗ): файлы блобов пользователя и их привязка к заметкам.
//!
//! **Файлы.** `<data_dir>/blobs/<user_id>/<aa>/<sha256>`, где `aa` — первые два
//! символа хэша; одинаковое содержимое хранится один раз в пределах пользователя.
//! Запись атомарна: поток пишется во временный `<root>/.incoming/<id>.part` с
//! подсчётом sha256 и проверкой лимита на лету, затем `fsync` и `rename` на место.
//! Если файл с таким хэшем уже есть, временный просто удаляется. При любой ошибке
//! (лимит, ввод-вывод, обрыв потока) временный файл удаляется. Файл на месте (новый или уже
//! бывший) получает `mtime` «сейчас» часов хранилища: по нему считает возраст сборщик мусора
//! ([`crate::blob_gc`], M7.4 §7.4 п. 2).
//!
//! **Замок.** От записи файла до фиксации строки (`attach`, `create_report`, импорт) вызывающий
//! держит разделяемый замок блобов пользователя ([`BlobStore::share`]): иначе сборщик мог бы
//! убрать уже бывший файл между `put` и привязкой.
//!
//! **Таблицы.** `attachments` — пара (узел, sha256, имя файла) с MIME и размером;
//! `blobs.refcount` — число таких различных пар (повторная привязка той же пары
//! счётчик не меняет). Строки с `refcount = 0` и файлы без строк убирает сборщик мусора
//! ([`crate::blob_gc`], M7.4). Документ вложения для индексации — `attachment_docs`
//! ([`crate::attachments`], M5).
//!
//! **Ссылка** в Markdown: `_attachments/<sha256[0..16]>/<имя>`; в имени
//! percent-кодируются только символы, ломающие синтаксис ссылки Markdown
//! (пробел, `(`, `)`, `<`, `>`) и символы, которые рендер трактует особо
//! (`%` — начало кода, `?` и `#` — запрос и якорь URL, `&` — начало сущности HTML, `\` —
//! экранирование Markdown).

use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use zam_core::{Id, TargetKind, TargetRef};

use crate::attachments::DocIntake;
use crate::certainty::{CertaintyChange, check_certainty};
use crate::entries::Certainty;
use crate::nodes::AuthorKind;
use crate::paths::NodePath;
use crate::time::fmt_ts;
use crate::{Db, StoreError};

/// Каталог временных файлов загрузки внутри корня пользователя.
pub(crate) const INCOMING: &str = ".incoming";
/// Размер буфера чтения потока, байт.
const BUF: usize = 64 * 1024;
/// Длина префикса хэша в ссылке.
pub const LINK_SHA_LEN: usize = 16;

/// Файлы блобов одного пользователя.
#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    /// `blobs_dir` — [`crate::DataDir::blobs_dir`]; корень — `<blobs_dir>/<user>`.
    pub fn new(blobs_dir: &Path, user: Id) -> BlobStore {
        BlobStore {
            root: blobs_dir.join(user.to_string()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Путь файла блоба (без проверки существования).
    pub fn path_of(&self, sha256: &str) -> PathBuf {
        let aa = sha256.get(..2).unwrap_or("00");
        self.root.join(aa).join(sha256)
    }

    /// Замок блобов пользователя ([`crate::blob_gc::BlobGate`]).
    pub fn gate(&self) -> crate::blob_gc::BlobGate {
        crate::blob_gc::BlobGate::of(&self.root)
    }

    /// Разделяемый замок записи блобов (см. модуль): держать от [`BlobStore::put`] до фиксации
    /// строки.
    pub async fn share(&self) -> crate::blob_gc::BlobShare {
        self.gate().share().await
    }

    /// Поток → временный файл → sha256 → файл на месте. Больше `limit` байт →
    /// `BadInput("too large")`. Возвращает `(sha256 hex, размер)`.
    pub async fn put<R: AsyncRead + Unpin>(
        &self,
        r: R,
        limit: u64,
    ) -> Result<(String, u64), StoreError> {
        let incoming = self.root.join(INCOMING);
        let mk = incoming.clone();
        tokio::task::spawn_blocking(move || zam_core::fsx::create_dir_all_synced(&mk))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))??;
        let part = incoming.join(format!("{}.part", Id::new()));
        match self.write_part(r, limit, &part).await {
            Ok((sha, size)) => match self.commit(&part, &sha).await {
                Ok(()) => Ok((sha, size)),
                Err(e) => {
                    let _ = tokio::fs::remove_file(&part).await;
                    Err(e)
                }
            },
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                Err(e)
            }
        }
    }

    /// [`BlobStore::put`] для синхронного чтения (поток `spawn_blocking`: распаковка архива
    /// импорта, M6 §12б.5). Временный файл — тот же `<root>/.incoming/<id>.part`, удаляется при
    /// любой ошибке.
    pub fn put_blocking<R: std::io::Read>(
        &self,
        mut r: R,
        limit: u64,
    ) -> Result<(String, u64), StoreError> {
        use std::io::Write as _;
        let incoming = self.root.join(INCOMING);
        zam_core::fsx::create_dir_all_synced(&incoming)?;
        let part = incoming.join(format!("{}.part", Id::new()));
        let res = (|| -> Result<(String, u64), StoreError> {
            let mut f = std::fs::File::create(&part)?;
            let mut hasher = Sha256::new();
            let mut size: u64 = 0;
            let mut buf = vec![0u8; BUF];
            loop {
                let n = r.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                size += n as u64;
                if size > limit {
                    return Err(StoreError::BadInput("too large".into()));
                }
                hasher.update(&buf[..n]);
                f.write_all(&buf[..n])?;
            }
            f.sync_all()?;
            drop(f);
            let sha = hex(&hasher.finalize());
            publish(&part, &self.path_of(&sha), &sha)?;
            Ok((sha, size))
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        res
    }

    /// Копирует неизменяемый блоб другого пользователя, предпочитая hard link; на другой файловой
    /// системе использует обычную потоковую запись. Источник и результат сверяются с `sha256`.
    pub async fn copy_from(
        &self,
        source: &BlobStore,
        sha256: &str,
        limit: u64,
    ) -> Result<(String, u64), StoreError> {
        self.copy_from_using(source, sha256, limit, |from, to| {
            std::fs::hard_link(from, to)
        })
        .await
    }

    async fn copy_from_using<F>(
        &self,
        source: &BlobStore,
        sha256: &str,
        limit: u64,
        link: F,
    ) -> Result<(String, u64), StoreError>
    where
        F: FnOnce(&Path, &Path) -> std::io::Result<()> + Send + 'static,
    {
        let source_path = source.path_of(sha256);
        let target = self.clone();
        let sha = sha256.to_string();
        tokio::task::spawn_blocking(move || {
            let size = std::fs::metadata(&source_path)?.len();
            if size > limit {
                return Err(StoreError::BadInput("too large".into()));
            }
            if file_sha256(&source_path)? != sha {
                return Err(StoreError::BadInput("attachment changed".into()));
            }
            let target_path = target.path_of(&sha);
            let dir = target_path
                .parent()
                .ok_or_else(|| StoreError::BadInput("путь блоба без каталога".into()))?;
            zam_core::fsx::create_dir_all_synced(dir)?;
            match link(&source_path, &target_path) {
                Ok(()) => {
                    zam_core::fsx::sync_dir(dir)?;
                    touch_logged(&target_path);
                    return Ok((sha, size));
                }
                Err(_) if file_sha256(&target_path).is_ok_and(|h| h == sha) => {
                    touch_logged(&target_path);
                    return Ok((sha, size));
                }
                Err(_) => {}
            }
            target.put_blocking(std::fs::File::open(&source_path)?, limit)
        })
        .await
        .map_err(|e| StoreError::Io(std::io::Error::other(e.to_string())))?
    }

    async fn write_part<R: AsyncRead + Unpin>(
        &self,
        mut r: R,
        limit: u64,
        part: &Path,
    ) -> Result<(String, u64), StoreError> {
        let mut f = tokio::fs::File::create(part).await?;
        let mut hasher = Sha256::new();
        let mut size: u64 = 0;
        let mut buf = vec![0u8; BUF];
        loop {
            let n = r.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            size += n as u64;
            if size > limit {
                return Err(StoreError::BadInput("too large".into()));
            }
            hasher.update(&buf[..n]);
            f.write_all(&buf[..n]).await?;
        }
        f.flush().await?;
        f.sync_all().await?;
        drop(f);
        Ok((hex(&hasher.finalize()), size))
    }

    /// Временный файл → `<root>/<aa>/<sha256>` ([`publish`], в блокирующем пуле: сверка
    /// существующего файла читает его целиком).
    async fn commit(&self, part: &Path, sha: &str) -> Result<(), StoreError> {
        let (part, target, sha) = (part.to_path_buf(), self.path_of(sha), sha.to_string());
        tokio::task::spawn_blocking(move || publish(&part, &target, &sha))
            .await
            .map_err(|e| StoreError::Io(std::io::Error::other(e.to_string())))?
    }
}

/// `mtime` файла — «сейчас» часов хранилища (`time::now()`): возраст блоба для сборщика мусора
/// (M7.4 §7.4 п. 2). Атрибуты меняются без записи содержимого: Windows — доступ
/// `FILE_WRITE_ATTRIBUTES`, unix — дескриптор только для чтения (`futimens` владельца файла).
pub(crate) fn touch(path: &Path) -> std::io::Result<()> {
    let t = std::time::SystemTime::from(crate::time::now());
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        /// `FILE_WRITE_ATTRIBUTES` (winnt.h).
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .open(path)?
    };
    #[cfg(not(windows))]
    let f = std::fs::File::open(path)?;
    f.set_modified(t)
}

/// [`touch`] с WARN вместо ошибки: запись блоба от неё не зависит (её защищает замок блобов), а
/// не обновлённое время лишь раньше отдаёт непривязанный файл сборщику.
/// Проверенный временный файл `part` (sha256 `sha`, уже `fsync`) → `target`
/// (`<root>/<aa>/<sha256>`); файл на месте получает `mtime` «сейчас» ([`touch`]).
///
/// - **Долговечность** (аудит 2, B01): созданный каталог шарда и переименование файла
///   синхронизируются в своих каталогах ([`zam_core::fsx`]) до возврата — строка блоба в SQLite
///   (`synchronous=FULL`, `server.durable_commits`) не переживёт сам файл после сбоя питания.
/// - **Сверка существующего** (аудит 2, B02): файл с этим именем уже есть — его sha256
///   пересчитывается; совпал — временный удаляется (дедупликация), не совпал или не читается —
///   испорченный файл заменяется проверенной загрузкой (WARN): повторная загрузка исходного файла
///   чинит порчу на диске, а не привязывается к неверным байтам. Читатели с открытым файлом
///   дочитывают прежний (Linux); на Windows занятый файл не заменяется — ошибка, повтор позже.
/// - Параллельная загрузка того же содержимого успела раньше (`rename` не удался, на месте —
///   верный файл) — временный удаляется.
fn publish(part: &Path, target: &Path, sha: &str) -> Result<(), StoreError> {
    let dir = target
        .parent()
        .ok_or_else(|| StoreError::BadInput("путь блоба без каталога".into()))?;
    zam_core::fsx::create_dir_all_synced(dir)?;
    if target.exists() {
        match file_sha256(target) {
            Ok(h) if h == sha => {
                std::fs::remove_file(part)?;
                touch_logged(target);
                return Ok(());
            }
            Ok(_) => tracing::warn!(
                path = %target.display(),
                "блоб на диске не совпадает со своим sha256 — заменяется проверенной загрузкой"
            ),
            Err(e) => tracing::warn!(
                path = %target.display(),
                error = %e,
                "блоб на диске не прочитан — заменяется проверенной загрузкой"
            ),
        }
    }
    match std::fs::rename(part, target) {
        Ok(()) => {}
        Err(_) if file_sha256(target).is_ok_and(|h| h == sha) => std::fs::remove_file(part)?,
        Err(e) => return Err(e.into()),
    }
    zam_core::fsx::sync_dir(dir)?;
    touch_logged(target);
    Ok(())
}

/// sha256 файла (hex).
fn file_sha256(path: &Path) -> std::io::Result<String> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; BUF];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub(crate) fn touch_logged(path: &Path) {
    if let Err(e) = touch(path) {
        tracing::warn!(path = %path.display(), error = %e, "mtime блоба не обновлён");
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 64 символа hex в нижнем регистре.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Имя файла вложения — по правилам одного сегмента [`NodePath`].
pub fn check_filename(name: &str) -> Result<(), StoreError> {
    if name.contains('/') {
        return Err(StoreError::BadInput(
            "имя файла не может содержать «/»".into(),
        ));
    }
    NodePath::parse(name).map(|_| ())
}

/// `_attachments/<sha[0..16]>/<имя>` (см. модуль о кодировании имени).
pub fn attachment_link(sha256: &str, filename: &str) -> String {
    let mut name = String::with_capacity(filename.len());
    for ch in filename.chars() {
        match ch {
            // `&` — иначе `&copy;` в имени Markdown прочтёт как сущность, `\` — как экранирование
            ' ' | '(' | ')' | '<' | '>' | '%' | '?' | '#' | '&' | '\\' => {
                name.push_str(&format!("%{:02X}", ch as u32));
            }
            _ => name.push(ch),
        }
    }
    format!(
        "_attachments/{}/{name}",
        &sha256[..LINK_SHA_LEN.min(sha256.len())]
    )
}

/// Привязывает блоб к живой заметке `node`; возвращает ссылку для Markdown.
/// Новая пара (узел, sha256, имя) добавляет строку `attachments` и увеличивает
/// `blobs.refcount` (или создаёт блоб); повтор пары ничего не меняет. Вложение — изменение
/// заметки по матрице `certainty` (`author`; с M4 к `axiom` — любому автору, §7.5).
/// Пара получает документ `attachment_docs` (M5) в состоянии по `intake` ([`DocIntake`]):
/// поддерживаемый вид — `pending` с заданием индексации `Attachment`, больше `docs.max_bytes` —
/// `failed` (`too_large`), неподдерживаемый — `unsupported`; два последних — без задания.
/// Вызывающий держит [`BlobStore::share`] с записи файла ([`BlobStore::put`]) до возврата.
#[allow(clippy::too_many_arguments)]
pub async fn attach(
    db: &Db,
    node: Id,
    sha256: &str,
    size: u64,
    filename: &str,
    mime: &str,
    intake: DocIntake,
    author: AuthorKind,
) -> Result<String, StoreError> {
    if !is_sha256(sha256) {
        return Err(StoreError::BadInput("sha256: 64 символа hex".into()));
    }
    check_filename(filename)?;
    let link = attachment_link(sha256, filename);
    let size = i64::try_from(size).map_err(|_| StoreError::BadInput("размер".into()))?;
    let (sha, name, mime) = (sha256.to_string(), filename.to_string(), mime.to_string());
    db.write(move |t| {
        let live_note: Option<Option<Certainty>> = t
            .query_row(
                "SELECT certainty FROM nodes
                 WHERE id = ?1 AND kind = 'note' AND deleted_at IS NULL",
                [node],
                |r| r.get(0),
            )
            .optional()?;
        let Some(certainty) = live_note else {
            return Err(StoreError::NotFound);
        };
        check_certainty(author, certainty, &CertaintyChange::ModifyOther, None, None)?;
        let now = fmt_ts(crate::time::now());
        t.execute(
            "INSERT INTO blobs (sha256, size, mime, refcount, created_at)
             VALUES (?1, ?2, ?3, 0, ?4) ON CONFLICT (sha256) DO NOTHING",
            params![sha, size, mime, now],
        )?;
        let new_pair = t.execute(
            "INSERT INTO attachments (node_id, blob_sha256, filename, mime, size, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (node_id, blob_sha256, filename) DO NOTHING",
            params![node, sha, name, mime, size, now],
        )?;
        // документ пары: новый или возвращённый после открепления; живой не меняется
        crate::attachments::ensure_doc(t, node, &sha, &name, &mime, intake, &now)?;
        if new_pair == 1 {
            t.execute(
                "UPDATE blobs SET refcount = refcount + 1 WHERE sha256 = ?1",
                [&sha],
            )?;
            // новое вложение источника — выжимки кэша по нему недействительны (§9.4)
            crate::cache::invalidate_target(
                t,
                TargetRef {
                    kind: TargetKind::Node,
                    id: node,
                },
                crate::cache::StaleKind::Changed,
            )?;
        }
        Ok(())
    })
    .await?;
    Ok(link)
}

/// Где искать вложение при разрешении ссылки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachScope {
    /// Пространство рендеримой заметки: его вложения предпочитаются.
    pub prefer_space: Option<Id>,
    /// `false` — вложения узлов пространства Human не видны (запрос по токену).
    pub allow_human: bool,
    /// `true` — только пространство `prefer_space` (участник общего решения в базе
    /// владельца не видит вложений других его пространств, §11.6).
    pub only_space: bool,
}

/// Ссылка `_attachments/<sha16>/<имя>` → `(sha256, mime)`. `sha16` — без учёта
/// регистра. Порядок выбора: пространство `prefer_space`, затем живой узел,
/// затем более новая привязка.
pub async fn resolve_attachment(
    db: &Db,
    sha16: &str,
    filename: &str,
    scope: AttachScope,
) -> Result<Option<(String, String)>, StoreError> {
    let sha16 = sha16.to_ascii_lowercase();
    if sha16.len() != LINK_SHA_LEN || !sha16.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let name = filename.to_string();
    db.read(move |c| {
        Ok(c.query_row(
            "SELECT a.blob_sha256, COALESCE(a.mime, 'application/octet-stream')
             FROM attachments a
             JOIN nodes n ON n.id = a.node_id
             JOIN spaces s ON s.id = n.space_id
             WHERE substr(a.blob_sha256, 1, 16) = ?1 AND a.filename = ?2
               AND (?3 OR s.kind <> 'human')
               AND (NOT ?5 OR n.space_id IS ?4)
             ORDER BY (n.space_id IS ?4) DESC, (n.deleted_at IS NULL) DESC, a.created_at DESC
             LIMIT 1",
            params![
                sha16,
                name,
                scope.allow_human,
                scope.prefer_space,
                scope.only_space
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
    })
    .await
}

/// MIME и размер пары (sha256, имя), если она привязана хоть к одному узлу
/// доступного пространства (`allow_human = false` — без Human).
pub async fn blob_meta(
    db: &Db,
    sha256: &str,
    filename: &str,
    allow_human: bool,
) -> Result<Option<(String, u64)>, StoreError> {
    let (sha, name) = (sha256.to_string(), filename.to_string());
    db.read(move |c| {
        let row: Option<(String, i64)> = c
            .query_row(
                "SELECT COALESCE(a.mime, 'application/octet-stream'), a.size
                 FROM attachments a
                 JOIN nodes n ON n.id = a.node_id
                 JOIN spaces s ON s.id = n.space_id
                 WHERE a.blob_sha256 = ?1 AND a.filename = ?2
                   AND (?3 OR s.kind <> 'human')
                 ORDER BY (n.deleted_at IS NULL) DESC, a.created_at DESC
                 LIMIT 1",
                params![sha, name, allow_human],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(m, s)| (m, u64::try_from(s).unwrap_or(0))))
    })
    .await
}

/// MIME и размер пары (sha256, имя), если она привязана хоть к одному узлу пространства
/// `space` (участник общего решения в базе владельца — только пространство решения).
pub async fn blob_meta_in_space(
    db: &Db,
    sha256: &str,
    filename: &str,
    space: Id,
) -> Result<Option<(String, u64)>, StoreError> {
    let (sha, name) = (sha256.to_string(), filename.to_string());
    db.read(move |c| {
        let row: Option<(String, i64)> = c
            .query_row(
                "SELECT COALESCE(a.mime, 'application/octet-stream'), a.size
                 FROM attachments a
                 JOIN nodes n ON n.id = a.node_id
                 WHERE a.blob_sha256 = ?1 AND a.filename = ?2 AND n.space_id = ?3
                 ORDER BY (n.deleted_at IS NULL) DESC, a.created_at DESC
                 LIMIT 1",
                params![sha, name, space],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(m, s)| (m, u64::try_from(s).unwrap_or(0))))
    })
    .await
}

/// Привязка блоба к узлу по одному `sha256` (без имени файла): превью (`/previews/{sha}`, M5
/// задача 8). MIME, размер и имя файла первой привязки — те же правила, что у [`blob_meta`]:
/// Human — только при `allow_human`, живые узлы раньше удалённых, новые раньше старых.
pub async fn blob_meta_by_sha(
    db: &Db,
    sha256: &str,
    allow_human: bool,
) -> Result<Option<(String, u64, String)>, StoreError> {
    let sha = sha256.to_string();
    db.read(move |c| {
        let row: Option<(String, i64, String)> = c
            .query_row(
                "SELECT COALESCE(a.mime, 'application/octet-stream'), a.size, a.filename
                 FROM attachments a
                 JOIN nodes n ON n.id = a.node_id
                 JOIN spaces s ON s.id = n.space_id
                 WHERE a.blob_sha256 = ?1 AND (?2 OR s.kind <> 'human')
                 ORDER BY (n.deleted_at IS NULL) DESC, a.created_at DESC
                 LIMIT 1",
                params![sha, allow_human],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(row.map(|(m, s, f)| (m, u64::try_from(s).unwrap_or(0), f)))
    })
    .await
}

/// [`blob_meta_by_sha`] в пределах пространства `space` (участник общего решения в базе
/// владельца — только пространство решения).
pub async fn blob_meta_by_sha_in_space(
    db: &Db,
    sha256: &str,
    space: Id,
) -> Result<Option<(String, u64, String)>, StoreError> {
    let sha = sha256.to_string();
    db.read(move |c| {
        let row: Option<(String, i64, String)> = c
            .query_row(
                "SELECT COALESCE(a.mime, 'application/octet-stream'), a.size, a.filename
                 FROM attachments a
                 JOIN nodes n ON n.id = a.node_id
                 WHERE a.blob_sha256 = ?1 AND n.space_id = ?2
                 ORDER BY (n.deleted_at IS NULL) DESC, a.created_at DESC
                 LIMIT 1",
                params![sha, space],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(row.map(|(m, s, f)| (m, u64::try_from(s).unwrap_or(0), f)))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_encoding() {
        let sha = "ab".repeat(32);
        assert_eq!(
            attachment_link(&sha, "a b(c)<d>%?#.png"),
            format!(
                "_attachments/{}/a%20b%28c%29%3Cd%3E%25%3F%23.png",
                &sha[..16]
            )
        );
        // сущность и обратная косая не теряются при разборе Markdown
        assert_eq!(
            attachment_link(&sha, "x&copy;\\y.png"),
            format!("_attachments/{}/x%26copy;%5Cy.png", &sha[..16])
        );
        let body = format!("![a]({})", attachment_link(&sha, "x&copy;.png"));
        let doc = zam_markdown::parse(&body);
        let (_, name) = zam_markdown::attachment_ref(&doc.links[0].target).unwrap();
        assert_eq!(name.as_deref(), Some("x&copy;.png"));
        assert_eq!(
            attachment_link(&sha, "кот.png"),
            format!("_attachments/{}/кот.png", &sha[..16])
        );
    }

    #[test]
    fn sha_check() {
        assert!(is_sha256(&"0f".repeat(32)));
        assert!(!is_sha256(&"0F".repeat(32)));
        assert!(!is_sha256(&"0f".repeat(31)));
    }

    fn copy_stores(name: &str) -> (PathBuf, BlobStore, BlobStore) {
        let root = PathBuf::from("target/test-tmp")
            .join(format!("team-blob-copy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        (
            root.clone(),
            BlobStore::new(&root, Id::new()),
            BlobStore::new(&root, Id::new()),
        )
    }

    #[tokio::test]
    async fn copy_from_falls_back_and_verifies_sha() {
        let (root, source, target) = copy_stores("fallback");
        let body = b"team file copy fallback";
        let (sha, _) = source.put_blocking(&body[..], 1024).unwrap();
        let copied = target
            .copy_from_using(&source, &sha, 1024, |_, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "forced",
                ))
            })
            .await
            .unwrap();
        assert_eq!(copied.0, sha);
        assert_eq!(std::fs::read(target.path_of(&sha)).unwrap(), body);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    #[ignore = "пишет 3 ГиБ; приёмочный замер — в release на свободном диске"]
    async fn team_copy_1gib_benchmark() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let (root, source, linked) = copy_stores("1gib");
        let copied = BlobStore::new(&root, Id::new());
        let (sha, _) = source
            .put_blocking(std::io::Read::take(std::io::repeat(0x5a), GIB), GIB)
            .unwrap();
        let before = fs4::available_space(&root).unwrap();
        let started = std::time::Instant::now();
        linked.copy_from(&source, &sha, GIB).await.unwrap();
        let linked_ms = started.elapsed().as_secs_f64() * 1000.0;
        let after_link = fs4::available_space(&root).unwrap();
        let started = std::time::Instant::now();
        copied
            .copy_from_using(&source, &sha, GIB, |_, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "forced",
                ))
            })
            .await
            .unwrap();
        let copy_ms = started.elapsed().as_secs_f64() * 1000.0;
        let after_copy = fs4::available_space(&root).unwrap();
        let linked_free_delta = before as i128 - after_link as i128;
        let copy_free_delta = after_link as i128 - after_copy as i128;
        println!(
            "TEAM_COPY_1GIB linked_ms={linked_ms:.1} copy_ms={copy_ms:.1} linked_free_delta={linked_free_delta} copy_free_delta={copy_free_delta}",
        );
        assert!(linked_ms < 1000.0, "жёсткая ссылка: {linked_ms:.1} мс");
        assert!(
            linked_free_delta < 16 * 1024 * 1024,
            "жёсткая ссылка заняла {linked_free_delta} байт"
        );
        assert!(
            copy_free_delta >= i128::from(GIB),
            "копия заняла только {copy_free_delta} байт"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
