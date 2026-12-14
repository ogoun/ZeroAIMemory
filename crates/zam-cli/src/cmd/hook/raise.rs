//! Автоподъём сроков своих хуков и обновление выпущенной инструкции сжатия Codex в файлах агента
//! на `session-start` (M8.9 T12; решение владельца i:01M91HMA2AEP9BN6EWT4EYEBCA «Поднимать
//! автоматически»).
//!
//! [`super::agent_timeout::locate_stale`] находит файл каждой нашей записи со старым сроком;
//! файл, который правит `zam init` (`.claude/settings.json` корня проекта и `CLAUDE_PROJECT_DIR`,
//! `.codex/hooks.json` корня, `config.toml` Kimi Code), хук правит сам — [`raise_file`], в том же
//! проходе по файлам и с уже прочитанным текстом:
//! - **правило — общее** со строкой старых сроков и `zam init` (`zam_core::agent_hooks`:
//!   `HookAgent::raise_to`; `init::merge::raise_timeouts`, `init::kimi::raise_timeouts`): только
//!   наши записи и только вверх — до «пола» таблицы клиента (не фрагмента сервера: старый сервер
//!   отдал бы старые сроки, и к серверу хук за ним не ходит). Запись без `timeout` — по умолчанию
//!   агента для события: ниже «пола» — срок дописывается, не ниже или неизвестно — как есть. Срок
//!   выше «пола» (Codex `SessionEnd` больше 3 с — его опускает только `zam init`), чужие хуки и
//!   прочие ключи — как есть;
//! - **правка точечная**: меняется только значение срока (нет поля — оно дописывается), остальное
//!   — байт в байт: JSON — по диапазонам значений (`init::ojson::Spanned`), TOML — `toml_edit`;
//! - **запись** ([`write_checked`]) — не мягче `zam init`: файл проекта — по пути, разрешённому
//!   `init::resolve_in_root` (символическая ссылка внутри проекта — пишется её цель, ссылка
//!   остаётся ссылкой; ссылка за пределы проекта или висячая — отказ); `config.toml` Kimi — в цель
//!   ссылки на него (`init::kimi::write_target`). Файл только для чтения или не открывается на
//!   запись — отказ (rename в доступный каталог заменил бы и чужой файл). Временный файл рядом с
//!   целью — только новый (`create_new`), с правами прежнего с самого создания
//!   (`zam_core::fsx::create_new_like`, M8.9, волна правок стыков, W3), убирается при любом исходе;
//!   брошенные прошлыми запусками (хук снят по сроку) старше [`TMP_STALE`] убирает следующий
//!   подъём. Перед заменой текст файла сверяется с прочитанным (изменился — отказ), затем копия
//!   прежнего текста (только новым файлом — не по ссылке на её месте) и rename (не вышло — отказ,
//!   поверх не пишется, только что созданная копия убирается, W7.1);
//! - **копия** прежнего текста: файл проекта — в кэше проекта
//!   `.zeroaimemory/cache/backups/<агент>-<имя файла>.<UTC YYYYMMDDTHHMMSSZ>` ([`BACKUP_DIR`]; кэш
//!   — под `.gitignore`, в `git status` копий нет; уборка кэша их не трогает); `config.toml` Kimi —
//!   рядом, `config.toml.bak-zam`, а если она уже есть (копия `zam init`) — не перезаписывается,
//!   копия идёт в `config.toml.bak-zam-<метка>`. Каждая копия — новый файл с правами прежнего
//!   (файл с `api_key` 0600 — копия тоже 0600).
//!
//! Любой отказ — файл не тронут, у его записей остаётся прежний совет (`zam init`), причина — в
//! журнал хуков; хук не падает. Повторный старт с поднятыми сроками ничего не пишет: старых
//! записей нет. Без сети. Поднятые сроки агент возьмёт со следующей сессии — эта держит сроки,
//! закреплённые на её старте до правки ([`super::agent_timeout::start`]).
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::Agent;
use crate::cmd::init::merge::{self, Raised};
use crate::cmd::init::{self, kimi};

/// Каталог копий файлов проекта в кэше проекта: `.zeroaimemory/cache/backups/`.
pub const BACKUP_DIR: &str = "backups";
/// Метка временных файлов автоподъёма: `.<имя>.zam-hook.<pid>.<нс>.tmp`.
const TMP_MARK: &str = ".zam-hook.";
/// Брошенный временный файл автоподъёма старше — убирает следующий подъём в том же каталоге.
pub const TMP_STALE: Duration = Duration::from_secs(3600);
/// Сколько имён пробует копия на одну метку времени (`<имя>`, `<имя>-2` … `<имя>-9`).
const COPY_TRIES: u32 = 9;

/// Обработчик гонки для тестов: в [`write_checked`] после записи временного файла и до сверки
/// текста файла с прочитанным получает путь цели (старт другой сессии поднял файл, m4), а также
/// после копии и до замены ([`BEFORE_RENAME`]).
#[cfg(test)]
type RaceHook = Box<dyn Fn(&Path)>;

#[cfg(test)]
thread_local! {
    /// Точка подмены для тестов ([`RaceHook`]); у каждого потока теста — своя.
    pub static BEFORE_CHECK: std::cell::RefCell<Option<RaceHook>> =
        const { std::cell::RefCell::new(None) };
    /// Точка подмены для тестов перед заменой файла (после копии): получает путь цели — тест
    /// делает замену невозможной, не закрывая каталог на запись (M8.9, доправка волны стыков, R1).
    pub static BEFORE_RENAME: std::cell::RefCell<Option<RaceHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Где лежит файл агента: от этого — проверка ссылок и место копии.
#[derive(Debug, Clone, Copy)]
pub enum Place<'a> {
    /// Файл проекта: `dir` — каталог проекта этого файла (ссылки — только внутри него), `root` —
    /// корень проекта ZeroAIMemory (копия — в его кэше, [`BACKUP_DIR`]).
    Project { dir: &'a Path, root: &'a Path },
    /// Общий файл пользователя (`config.toml` Kimi Code): копия — рядом.
    User,
}

/// Итог подъёма: новый текст файла, поднятые сроки и путь копии прежнего текста.
#[derive(Debug)]
pub struct Done {
    pub text: String,
    pub raised: Vec<Raised>,
    pub backup: PathBuf,
}

/// Поднимает сроки наших записей в файле агента `path` (лежит в `place`), прочитанном как `old`
/// (весь текст, с BOM): новый текст, поднятые сроки и копия ([`write_checked`]); поднимать нечего
/// — `Ok(None)`, файл не тронут. Ошибка (текст не разбирается, ссылка за пределы проекта, файл
/// только для чтения, изменился, не записался) — файл не тронут.
pub fn raise_file(
    agent: Agent,
    place: Place<'_>,
    path: &Path,
    old: &str,
) -> Result<Option<Done>, String> {
    let raised = match agent {
        Agent::Kimi => kimi::raise_timeouts(old)?,
        Agent::Claude | Agent::Codex => merge::raise_timeouts(old, agent.hook_agent())?,
    };
    let Some((text, raised)) = raised else {
        return Ok(None);
    };
    let backup = write_checked(agent, place, path, old, &text)?;
    Ok(Some(Done {
        text,
        raised,
        backup,
    }))
}

/// Замена файла `path` агента `agent` (лежит в `place`), прочитанного как `old`, текстом `new`
/// (см. модуль); итог — путь копии прежнего текста. Ссылка за пределы проекта, только для
/// чтения, изменился после чтения, копия или замена не удались — ошибка, файл не тронут
/// (временный файл убирается; копия при сбое замены — тоже: в ней тот же текст, что в файле,
/// M8.9, волна правок стыков, W7.1). Копия и временный файл — с правами файла с самого создания
/// (`zam_core::fsx::create_new_like`, W3).
pub fn write_checked(
    agent: Agent,
    place: Place<'_>,
    path: &Path,
    old: &str,
    new: &str,
) -> Result<PathBuf, String> {
    let target = match place {
        Place::Project { dir, .. } => init::resolve_in_root(dir, path).map_err(|e| e.msg)?,
        Place::User => kimi::write_target(path).map_err(|e| e.to_string())?,
    };
    let meta = std::fs::metadata(&target).map_err(|e| format!("не читается: {e}"))?;
    if meta.permissions().readonly() {
        return Err("файл только для чтения".into());
    }
    // право записи в сам файл (чужой владелец на Unix, занятый файл на Windows): rename в
    // доступный каталог заменил бы и такой файл — проверка открытием на дозапись, без изменения
    std::fs::OpenOptions::new()
        .append(true)
        .open(&target)
        .map_err(|e| format!("нет права записи: {e}"))?;
    let dir = target.parent().unwrap_or(Path::new("."));
    sweep_tmp(dir);
    let tmp = Tmp::create(dir, &target, new.as_bytes(), &meta)?;
    #[cfg(test)]
    BEFORE_CHECK.with(|f| {
        if let Some(f) = f.borrow().as_ref() {
            f(&target);
        }
    });
    // гонка: файл правили между чтением и записью (человек, `zam init`, старт другой сессии) — не
    // трогать: следующий старт сессии сверит заново
    let now = std::fs::read(&target).map_err(|e| format!("не читается: {e}"))?;
    if now != old.as_bytes() {
        return Err("файл изменился после чтения".to_string());
    }
    let backup = match place {
        Place::Project { root, .. } => project_backup(agent, root, path, old, &meta)?,
        Place::User => user_backup(path, old, &meta)?,
    };
    #[cfg(test)]
    BEFORE_RENAME.with(|f| {
        if let Some(f) = f.borrow().as_ref() {
            f(&target);
        }
    });
    // замена не удалась — файл не тронут, копия лишняя (W7.1: иначе при постоянном сбое каждый
    // старт сессии добавлял бы копию); путь копии в проекте — от корня как есть, а не канонический
    if let Err(e) = std::fs::rename(&tmp.path, &target) {
        let _ = std::fs::remove_file(&backup);
        return Err(format!("замена: {e}"));
    }
    Ok(backup)
}

/// Временный файл автоподъёма: создаётся только новым (`create_new` — не по пути, где уже лежит
/// файл или подложенная ссылка) и сразу с правами файла `like` (W3), убирается при любом исходе
/// ([`Drop`]); после rename убирать нечего.
struct Tmp {
    path: PathBuf,
}

impl Tmp {
    fn create(
        dir: &Path,
        target: &Path,
        bytes: &[u8],
        like: &std::fs::Metadata,
    ) -> Result<Tmp, String> {
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let path = dir.join(format!(
            ".{name}{TMP_MARK}{}.{nanos}.tmp",
            std::process::id()
        ));
        let mut f = zam_core::fsx::create_new_like(&path, Some(like))
            .map_err(|e| format!("временный файл: {e}"))?;
        // создан — с этого места убирается при любом исходе
        let tmp = Tmp { path };
        let res = f.write_all(bytes);
        drop(f);
        res.map_err(|e| format!("временный файл: {e}"))?;
        Ok(tmp)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Убирает брошенные временные файлы автоподъёма (`.*.zam-hook.*.tmp`) в каталоге `dir` старше
/// [`TMP_STALE`]: хук сняли по сроку между записью и rename (m1). Свежие — может быть, идущий
/// подъём другой сессии — не трогает.
fn sweep_tmp(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let n = e.file_name();
        let Some(n) = n.to_str() else { continue };
        if !(n.starts_with('.') && n.contains(TMP_MARK) && n.ends_with(".tmp")) {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > TMP_STALE);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Метка времени копии: UTC `YYYYMMDDTHHMMSSZ`.
fn stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    zam_core::time::rfc3339_from_secs(secs).replace(['-', ':'], "")
}

/// Копия файла проекта `path` с текстом `old` в кэше проекта `root`:
/// `.zeroaimemory/cache/backups/<агент>-<имя файла>.<метка>` ([`BACKUP_DIR`], [`stamp`]); каталог
/// кэша — ссылка за пределы проекта — отказ. Права копии — файла `like` с создания (W3).
fn project_backup(
    agent: Agent,
    root: &Path,
    path: &Path,
    old: &str,
    like: &std::fs::Metadata,
) -> Result<PathBuf, String> {
    let dir = root.join(".zeroaimemory").join("cache").join(BACKUP_DIR);
    let real = init::resolve_in_root(root, &dir).map_err(|e| format!("копия: {}", e.msg))?;
    std::fs::create_dir_all(&real).map_err(|e| format!("копия {}: {e}", real.display()))?;
    // копии — постоянные файлы кэша: `cache/.gitignore` (M8.10 §11, D92)
    if let Some(cache) = real.parent() {
        let _ = super::cache::create_cache_dir(cache);
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let made = create_unique(
        &real,
        &format!("{}-{name}.{}", agent.arg(), stamp()),
        old,
        like,
    )?;
    // путь — от корня проекта как есть (для строки и журнала), а не канонический: ссылки на
    // пути к кэшу ведут внутрь проекта — это тот же файл
    Ok(made.file_name().map_or(made.clone(), |n| dir.join(n)))
}

/// Копия `config.toml` Kimi `path` с текстом `old` рядом с ним: `config.toml.bak-zam`, если её
/// нет; есть (копия `zam init`, из неё README советует восстанавливать) — не перезаписывается,
/// копия — `config.toml.bak-zam-<метка>`. Права копии — `config.toml` с создания (W3: файл с
/// `api_key` 0600 — копия тоже 0600).
fn user_backup(path: &Path, old: &str, like: &std::fs::Metadata) -> Result<PathBuf, String> {
    let first = kimi::backup_path(path);
    match create_new(&first, old.as_bytes(), like) {
        Ok(()) => Ok(first),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let dir = path.parent().unwrap_or(Path::new("."));
            let name = first
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            create_unique(dir, &format!("{name}-{}", stamp()), old, like)
        }
        Err(e) => Err(format!("копия {}: {e}", first.display())),
    }
}

/// Новый файл `dir/<base>` с текстом `old` (занято — `<base>-2` … `<base>-9`): прежние копии и
/// подложенные ссылки не перезаписываются. Права — файла `like` с создания.
fn create_unique(
    dir: &Path,
    base: &str,
    old: &str,
    like: &std::fs::Metadata,
) -> Result<PathBuf, String> {
    for n in 1..=COPY_TRIES {
        let p = if n == 1 {
            dir.join(base)
        } else {
            dir.join(format!("{base}-{n}"))
        };
        match create_new(&p, old.as_bytes(), like) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("копия {}: {e}", p.display())),
        }
    }
    Err(format!(
        "копия: имена {base} … {base}-{COPY_TRIES} в {} заняты",
        dir.display()
    ))
}

/// Новая копия `path` с `bytes` и правами файла `like` с создания
/// (`zam_core::fsx::write_copy_like`: на Windows без «только чтение»): уже есть (файл или
/// ссылка, в том числе висячая) — `AlreadyExists`; сбой записи — файл убран.
fn create_new(path: &Path, bytes: &[u8], like: &std::fs::Metadata) -> std::io::Result<()> {
    zam_core::fsx::write_copy_like(path, bytes, Some(like))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    /// Каталог теста под `target/test-tmp` (пересоздаётся; корень проекта — с
    /// `.zeroaimemory/cache`, как у `zam init`).
    fn dir(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-raise")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".zeroaimemory/cache")).unwrap();
        d
    }

    fn mtime(p: &Path) -> SystemTime {
        std::fs::metadata(p).unwrap().modified().unwrap()
    }

    /// Файлы каталога по имени.
    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    /// Копии проекта `d` по имени.
    fn backups(d: &Path) -> Vec<PathBuf> {
        let b = d.join(".zeroaimemory/cache").join(BACKUP_DIR);
        names(&b).into_iter().map(|n| b.join(n)).collect()
    }

    /// Файл проекта `d` под `rel`: каталог создаётся, текст пишется.
    fn put(d: &Path, rel: &str, text: &str) -> PathBuf {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    fn project(d: &Path) -> Place<'_> {
        Place::Project { dir: d, root: d }
    }

    /// Имя копии: `<агент>-<имя файла>.<YYYYMMDDTHHMMSSZ>` (возможно, с `-N`).
    fn copy_name_ok(p: &Path, prefix: &str) -> bool {
        let n = p.file_name().unwrap().to_string_lossy().into_owned();
        let Some(rest) = n.strip_prefix(prefix) else {
            return false;
        };
        let st = rest.split('-').next().unwrap();
        st.len() == 16
            && st.as_bytes()[8] == b'T'
            && st.ends_with('Z')
            && st[..8].bytes().all(|b| b.is_ascii_digit())
            && st[9..15].bytes().all(|b| b.is_ascii_digit())
    }

    const CLAUDE_OLD: &str = "\u{feff}{\r\n    \"permissions\": {\"allow\": [\"Bash(ls)\"]},\r\n    \"hooks\": {\r\n      \
        \"SessionStart\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"session-start\"], \"timeout\": 15}]}],\r\n      \
        \"PreToolUse\": [{\"matcher\": \"Bash\", \"hooks\": [{\"type\": \"command\", \"command\": \"my-lint\", \"timeout\": 1}, \
        {\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"pre-tool\"], \"timeout\": 1}]}],\r\n      \
        \"UserPromptSubmit\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"prompt\"]}]}],\r\n      \
        \"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"checkpoint\"], \"timeout\": 90}]}],\r\n      \
        \"PreCompact\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"checkpoint\"]}]}]\r\n    },\r\n    \
        \"model\": \"\\u043e\"\r\n}\r\n";

    /// Claude Code: старый срок нашей записи поднят до «пола» (старт 15 → 60, `pre-tool` 1 → 30);
    /// без срока — по умолчанию агента (I3): `UserPromptSubmit` (30 с) — дописан 330,
    /// `PreCompact` (600 с) — не тронут; выше «пола» (`Stop` 90) и чужой хук — как есть. Правка
    /// точечная (m2): кроме чисел срока и дописанного члена — байт в байт (BOM, CRLF, встроенные
    /// массивы, `\u` в строке). Копия (I2) — в
    /// `.zeroaimemory/cache/backups/claude-settings.json.<метка>` с прежним текстом, рядом с файлом
    /// `.bak-zam` нет; повтор ничего не пишет.
    #[test]
    fn claude_raised_point_edit_backup_in_cache() {
        let d = dir("claude");
        let p = put(&d, ".claude/settings.json", CLAUDE_OLD);
        let done = raise_file(Agent::Claude, project(&d), &p, CLAUDE_OLD)
            .unwrap()
            .unwrap();
        let got: Vec<(&str, f64, f64)> = done
            .raised
            .iter()
            .map(|r| (r.event.as_str(), r.from, r.to))
            .collect();
        assert_eq!(
            got,
            [
                ("SessionStart", 15.0, 60.0),
                ("PreToolUse", 1.0, 30.0),
                ("UserPromptSubmit", 30.0, 330.0)
            ]
        );
        let want = CLAUDE_OLD
            .replace(
                "\"session-start\"], \"timeout\": 15}",
                "\"session-start\"], \"timeout\": 60}",
            )
            .replace(
                "\"pre-tool\"], \"timeout\": 1}",
                "\"pre-tool\"], \"timeout\": 30}",
            )
            .replace("\"prompt\"]}", "\"prompt\"], \"timeout\": 330}");
        assert_eq!(done.text, want);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), want);
        // копия — в кэше проекта, с прежним текстом; рядом с файлом — ничего лишнего
        assert_eq!(backups(&d), std::slice::from_ref(&done.backup));
        assert!(
            copy_name_ok(&done.backup, "claude-settings.json."),
            "{:?}",
            done.backup
        );
        assert_eq!(std::fs::read_to_string(&done.backup).unwrap(), CLAUDE_OLD);
        assert_eq!(names(&d.join(".claude")), ["settings.json"]);
        // повтор: поднимать нечего — файл не пишется, копий не прибавилось
        let before = mtime(&p);
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            raise_file(Agent::Claude, project(&d), &p, &want)
                .unwrap()
                .is_none()
        );
        assert_eq!(mtime(&p), before);
        assert_eq!(backups(&d).len(), 1);
    }

    /// Повторный подъём (новый «пол» после обновления `zam`: в файле снова старый срок) — вторая
    /// копия, первая цела (I2); метка та же секунда — имя с `-2`.
    #[test]
    fn second_raise_new_copy_first_intact() {
        let d = dir("twice");
        let v1 = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam hook session-start --agent codex", "timeout": 2}]}]}}"#;
        let p = put(&d, ".codex/hooks.json", v1);
        let first = raise_file(Agent::Codex, project(&d), &p, v1)
            .unwrap()
            .unwrap()
            .backup;
        let v2 = v1.replace("\"timeout\": 2", "\"timeout\": 5");
        std::fs::write(&p, &v2).unwrap();
        let second = raise_file(Agent::Codex, project(&d), &p, &v2)
            .unwrap()
            .unwrap()
            .backup;
        assert_ne!(first, second);
        assert_eq!(backups(&d).len(), 2);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), v1);
        assert_eq!(std::fs::read_to_string(&second).unwrap(), v2);
        assert!(copy_name_ok(&second, "codex-hooks.json."), "{second:?}");
    }

    /// Codex: старый срок поднят (запрос 130 → 330, `post-tool` 5 → 30); `SessionEnd` 10 с (выше
    /// предела агента 3 с) не тронут — его опускает только `zam init`; `SessionEnd` 2 с — до 3.
    #[test]
    fn codex_raised_session_end_not_lowered() {
        let d = dir("codex");
        let old = r#"{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "zam hook prompt --agent codex", "timeout": 130}]}],
    "PostToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "zam hook post-tool --agent codex", "timeout": 5},
                                                  {"type": "command", "command": "notify", "timeout": 5}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex", "timeout": 10}]}]
  }
}
"#;
        let p = put(&d, ".codex/hooks.json", old);
        let done = raise_file(Agent::Codex, project(&d), &p, old)
            .unwrap()
            .unwrap();
        let got: Vec<(&str, f64, f64)> = done
            .raised
            .iter()
            .map(|r| (r.event.as_str(), r.from, r.to))
            .collect();
        assert_eq!(
            got,
            [
                ("UserPromptSubmit", 130.0, 330.0),
                ("PostToolUse", 5.0, 30.0)
            ]
        );
        assert_eq!(
            done.text,
            old.replace("\"timeout\": 130", "\"timeout\": 330").replace(
                "--agent codex\", \"timeout\": 5}",
                "--agent codex\", \"timeout\": 30}"
            )
        );
        assert_eq!(std::fs::read_to_string(&done.backup).unwrap(), old);
        // `SessionEnd` ниже предела — вверх до 3 с
        let low = r#"{"hooks": {"SessionEnd": [{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex", "timeout": 2}]}]}}"#;
        std::fs::write(&p, low).unwrap();
        let done = raise_file(Agent::Codex, project(&d), &p, low)
            .unwrap()
            .unwrap();
        assert_eq!((done.raised[0].from, done.raised[0].to), (2.0, 3.0));
        // повтор по поднятому — без записи
        let now = std::fs::read_to_string(&p).unwrap();
        let before = mtime(&p);
        assert!(
            raise_file(Agent::Codex, project(&d), &p, &now)
                .unwrap()
                .is_none()
        );
        assert_eq!(mtime(&p), before);
    }

    /// Kimi Code: срок нашей записи поднят (старт 2 → 60, `pre-tool` 1 → 30), запись без срока
    /// (умолчание Kimi 30 с, I3) — `timeout = 60` дописан у `Stop`; комментарии, порядок, чужая
    /// запись того же события и прочие настройки — байт в байт; BOM и CRLF сохранены. Копия (I2):
    /// `.bak-zam` нет — в неё; есть (копия `zam init`) — не изменена, копия — в
    /// `.bak-zam-<метка>`. Повтор — без записи; битый TOML — ошибка, файл не тронут.
    #[test]
    fn kimi_raised_comments_kept_bak_zam_not_overwritten() {
        let d = dir("kimi");
        let p = d.join("config.toml");
        let old = "\u{feff}# мои настройки\r\ndefault_model = \"k3\"  # модель\r\n\r\n\
                   [[hooks]]\r\nevent = \"SessionStart\"\r\ncommand = \"zam hook session-start --agent kimi\"\r\ntimeout = 2  # старый\r\n\r\n\
                   [[hooks]]\r\nevent = \"PreToolUse\"\r\nmatcher = \"^Bash$\"\r\ncommand = \"my-guard\"\r\ntimeout = 1\r\n\r\n\
                   [[hooks]]\r\nevent = \"PreToolUse\"\r\nmatcher = \"^(Bash|Write|Edit)$\"\r\ncommand = \"zam hook pre-tool --agent kimi\"\r\ntimeout = 1\r\n\r\n\
                   [[hooks]]\r\nevent = \"Stop\"\r\ncommand = \"zam hook checkpoint --agent kimi\"\r\n\r\n\
                   [ui]\r\ntheme = \"dark\"\r\n";
        std::fs::write(&p, old).unwrap();
        let done = raise_file(Agent::Kimi, Place::User, &p, old)
            .unwrap()
            .unwrap();
        let got: Vec<(&str, f64, f64, bool)> = done
            .raised
            .iter()
            .map(|r| (r.event.as_str(), r.from, r.to, r.had))
            .collect();
        assert_eq!(
            got,
            [
                ("SessionStart", 2.0, 60.0, true),
                ("PreToolUse", 1.0, 30.0, true),
                ("Stop", 30.0, 60.0, false)
            ]
        );
        // только сроки сменились (и дописан срок `Stop`) — остальное байт в байт
        let want = old
            .replace("timeout = 2  # старый", "timeout = 60  # старый")
            .replace(
                "command = \"zam hook pre-tool --agent kimi\"\r\ntimeout = 1",
                "command = \"zam hook pre-tool --agent kimi\"\r\ntimeout = 30",
            )
            .replace(
                "command = \"zam hook checkpoint --agent kimi\"\r\n",
                "command = \"zam hook checkpoint --agent kimi\"\r\ntimeout = 60\r\n",
            );
        assert_eq!(done.text, want);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), want);
        let bak = kimi::backup_path(&p);
        assert_eq!(done.backup, bak);
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), old);
        let before = mtime(&p);
        assert!(
            raise_file(Agent::Kimi, Place::User, &p, &want)
                .unwrap()
                .is_none()
        );
        assert_eq!(mtime(&p), before);
        // `.bak-zam` уже есть — не перезаписывается, копия — `.bak-zam-<метка>`
        let inline = "hooks = [{ event = \"Stop\", command = \"zam hook checkpoint --agent kimi\", timeout = 10 }, { event = \"Stop\", command = \"notify\", timeout = 1 }, { event = \"SessionStart\", command = \"zam hook session-start --agent kimi\" }]\nx = 1\n";
        std::fs::write(&p, inline).unwrap();
        let done = raise_file(Agent::Kimi, Place::User, &p, inline)
            .unwrap()
            .unwrap();
        assert_eq!(
            done.text,
            inline
                .replace("timeout = 10 }", "timeout = 60 }")
                .replace("--agent kimi\" }", "--agent kimi\", timeout = 60 }")
        );
        assert_eq!(
            std::fs::read_to_string(&bak).unwrap(),
            old,
            "копия zam init цела"
        );
        assert!(
            copy_name_ok(&done.backup, "config.toml.bak-zam-"),
            "{:?}",
            done.backup
        );
        assert_eq!(done.backup.parent(), p.parent());
        assert_eq!(std::fs::read_to_string(&done.backup).unwrap(), inline);
        // битый TOML — ошибка, файл не тронут
        std::fs::write(&p, "x = [").unwrap();
        assert!(raise_file(Agent::Kimi, Place::User, &p, "x = [").is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "x = [");
    }

    /// Claude Code `PreToolUse` без срока (умолчание 600 с не ниже «пола» 30 с) — не старая:
    /// поднимать нечего, файл и копии не тронуты (I3).
    #[test]
    fn claude_no_timeout_default_above_floor_untouched() {
        let d = dir("claude-default");
        let old = r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "pre-tool"]}]}]}}"#;
        let p = put(&d, ".claude/settings.json", old);
        assert!(
            raise_file(Agent::Claude, project(&d), &p, old)
                .unwrap()
                .is_none()
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), old);
        assert!(backups(&d).is_empty());
    }

    /// Файл только для чтения и файл, изменённый между чтением и записью, — отказ, файл не тронут,
    /// копий нет, временных файлов не осталось (m1).
    #[test]
    fn readonly_or_changed_file_untouched() {
        let d = dir("refuse");
        let old = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 2}]}]}}"#;
        let p = put(&d, ".claude/settings.json", old);
        let mut perm = std::fs::metadata(&p).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&p, perm.clone()).unwrap();
        let e = raise_file(Agent::Claude, project(&d), &p, old).unwrap_err();
        assert!(e.contains("только для чтения"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), old);
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&p, perm).unwrap();
        // текст файла сменился после чтения: прочитан `old`, в файле уже другое
        let theirs = old.replace("\"timeout\": 2", "\"timeout\": 5");
        std::fs::write(&p, &theirs).unwrap();
        let e = raise_file(Agent::Claude, project(&d), &p, old).unwrap_err();
        assert!(e.contains("изменился"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), theirs);
        assert!(backups(&d).is_empty());
        assert_eq!(
            names(&d.join(".claude")),
            ["settings.json"],
            "временный файл убран"
        );
    }

    /// M8.9, волна правок стыков, W7.1: замена не удалась — файл не тронут, только что созданная
    /// копия убрана (иначе каждый старт сессии добавлял бы копию), временного файла нет. Отказ
    /// замены — одинаково на Windows и Unix и под root (доправка волны стыков, R1): перед rename
    /// (после копии) на месте цели — непустой каталог (`BEFORE_RENAME`), а файл отложен рядом;
    /// rename файла поверх каталога отказывает (Linux — `EISDIR`, Windows — отказ в доступе), а
    /// каталог `.claude` остаётся открытым на запись — удаление временного файла (`Drop`) и копии
    /// проходит. Прежний способ (Unix: каталог 0555) закрывал на запись и удаление — временный
    /// файл оставался, проверка падала.
    #[test]
    fn failed_replace_removes_fresh_copy() {
        let d = dir("replace-fails");
        let old = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 2}]}]}}"#;
        let p = put(&d, ".claude/settings.json", old);
        let aside = d.join("settings.json.aside");
        // что было перед заменой: копий, временных файлов в `.claude`
        let seen = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
        let (a2, d2, s2) = (aside.clone(), d.clone(), seen.clone());
        BEFORE_RENAME.with(|f| {
            *f.borrow_mut() = Some(Box::new(move |t: &Path| {
                let tmps = names(&d2.join(".claude"))
                    .iter()
                    .filter(|n| n.contains(TMP_MARK))
                    .count();
                s2.set((backups(&d2).len(), tmps));
                std::fs::rename(t, &a2).unwrap();
                std::fs::create_dir(t).unwrap();
                std::fs::write(t.join("keep"), "x").unwrap();
            }));
        });
        let r = raise_file(Agent::Claude, project(&d), &p, old);
        BEFORE_RENAME.with(|f| *f.borrow_mut() = None);
        // копия и временный файл убраны кодом, пока на месте цели ещё каталог
        let left = names(&d.join(".claude"));
        let copies = backups(&d);
        std::fs::remove_dir_all(&p).unwrap();
        std::fs::rename(&aside, &p).unwrap();
        assert_eq!(seen.get(), (1, 1), "перед заменой — копия и временный файл");
        let e = r.unwrap_err();
        assert!(e.starts_with("замена:"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), old);
        assert!(copies.is_empty(), "копия убрана: {copies:?}");
        assert_eq!(left, ["settings.json"], "временного файла нет: {left:?}");
    }

    /// W3 (Unix): `config.toml` Kimi 0600 (в нём `api_key`) — после автоподъёма у нового файла и у
    /// копии те же 0600, а не 0644 по umask. Ход (подъём, копия) — на всех платформах, права — на
    /// Unix (M8.9, доправка волны стыков, R1).
    #[test]
    fn kimi_raise_keeps_mode_0600() {
        let base = dir("kimi-mode");
        let old = "api_key = \"k\"\n\n[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 2\n";
        let p = put(&base, "kimi-home/config.toml", old);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let done = raise_file(Agent::Kimi, Place::User, &p, old)
            .unwrap()
            .unwrap();
        assert!(
            !std::fs::read_to_string(&p)
                .unwrap()
                .contains("timeout = 2\n")
        );
        assert_eq!(std::fs::read_to_string(&done.backup).unwrap(), old);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |q: &Path| std::fs::metadata(q).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&p), 0o600);
            assert_eq!(mode(&done.backup), 0o600);
        }
    }

    /// m1: брошенный временный файл прошлого подъёма (хук снят по сроку) старше часа убирает
    /// следующий подъём; свежий (идущий подъём другой сессии) и чужие файлы — на месте.
    #[test]
    fn stale_tmp_swept_fresh_kept() {
        let d = dir("sweep");
        let old = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 2}]}]}}"#;
        let p = put(&d, ".claude/settings.json", old);
        let stale = put(&d, ".claude/.settings.json.zam-hook.1.2.tmp", "x");
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(SystemTime::now() - TMP_STALE - Duration::from_secs(60))
            .unwrap();
        put(&d, ".claude/.settings.json.zam-hook.3.4.tmp", "y");
        put(&d, ".claude/.notes.tmp", "z");
        raise_file(Agent::Claude, project(&d), &p, old)
            .unwrap()
            .unwrap();
        assert_eq!(
            names(&d.join(".claude")),
            [
                ".notes.tmp",
                ".settings.json.zam-hook.3.4.tmp",
                "settings.json"
            ]
        );
    }

    /// Символическая ссылка (или точка соединения Windows — без прав администратора) `link` на
    /// каталог `target`.
    fn dir_link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            let win = |p: &Path| {
                let full = match (p.parent().map(std::fs::canonicalize), p.file_name()) {
                    (Some(Ok(dir)), Some(name)) => dir.join(name),
                    _ => p.to_path_buf(),
                };
                let s = full.to_string_lossy().replace('/', "\\");
                s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
            };
            std::os::windows::fs::symlink_dir(target, link).is_ok()
                || std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(win(link))
                    .arg(win(target))
                    .output()
                    .is_ok_and(|o| o.status.success())
        }
    }

    /// Символическая ссылка `link` на файл `target`: Unix; Windows — только с правом создавать
    /// ссылки (режим разработчика), иначе `false` — проверка пропускается.
    fn file_link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
    }

    fn is_link(p: &Path) -> bool {
        std::fs::read_link(p).is_ok()
    }

    const LINKED: &str = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 2}]}]}}"#;

    /// I1: каталог `.claude` — ссылка за пределы проекта: отказ (как у `zam init`), файл вне
    /// корня не тронут, копий нет; ссылка внутри проекта — поднята цель, ссылка осталась ссылкой.
    /// Точка соединения Windows создаётся без прав администратора.
    #[test]
    fn dir_link_outside_refused_inside_target_raised() {
        let base = dir("dirlink");
        let d = base.join("proj");
        std::fs::create_dir_all(d.join(".zeroaimemory/cache")).unwrap();
        let outside = put(&base, "outside/settings.json", LINKED);
        let link = d.join(".claude");
        assert!(dir_link(&base.join("outside"), &link), "ссылка на каталог");
        let p = link.join("settings.json");
        let e = raise_file(Agent::Claude, project(&d), &p, LINKED).unwrap_err();
        assert!(e.contains("за пределы проекта"), "{e}");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), LINKED);
        assert_eq!(names(&base.join("outside")), ["settings.json"]);
        assert!(backups(&d).is_empty());
        // ссылка внутри проекта
        std::fs::remove_dir(&link)
            .or_else(|_| std::fs::remove_file(&link))
            .unwrap();
        let inside = put(&d, "shared/settings.json", LINKED);
        assert!(dir_link(&d.join("shared"), &link));
        let done = raise_file(Agent::Claude, project(&d), &p, LINKED)
            .unwrap()
            .unwrap();
        assert!(
            std::fs::read_to_string(&inside)
                .unwrap()
                .contains("\"timeout\": 60")
        );
        assert!(is_link(&link), "ссылка осталась ссылкой");
        assert_eq!(std::fs::read_to_string(&done.backup).unwrap(), LINKED);
    }

    /// I1: каталог кэша `.zeroaimemory/cache` — ссылка за пределы проекта: копия туда не пишется —
    /// отказ, файл не тронут.
    #[test]
    fn backup_dir_link_outside_refused() {
        let base = dir("cachelink");
        let d = base.join("proj");
        std::fs::create_dir_all(d.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(base.join("elsewhere")).unwrap();
        assert!(dir_link(
            &base.join("elsewhere"),
            &d.join(".zeroaimemory/cache")
        ));
        let p = put(&d, ".claude/settings.json", LINKED);
        let e = raise_file(Agent::Claude, project(&d), &p, LINKED).unwrap_err();
        assert!(
            e.contains("копия") && e.contains("за пределы проекта"),
            "{e}"
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), LINKED);
        assert!(names(&base.join("elsewhere")).is_empty());
        assert_eq!(names(&d.join(".claude")), ["settings.json"]);
    }

    /// I1 (ссылки на файлы — Unix; Windows — при праве создавать ссылки): `settings.json` —
    /// ссылка за пределы проекта — отказ, файл вне корня не тронут; ссылка внутри проекта —
    /// поднята цель, ссылка осталась ссылкой; на месте имени копии — ссылка на файл вне корня:
    /// он не изменён, копия — под следующим именем (`-2`).
    #[test]
    fn file_links_outside_untouched() {
        let base = dir("filelink");
        let d = base.join("proj");
        std::fs::create_dir_all(d.join(".zeroaimemory/cache")).unwrap();
        std::fs::create_dir_all(d.join(".claude")).unwrap();
        let outside = put(&base, "outside.json", LINKED);
        let p = d.join(".claude/settings.json");
        if !file_link(&outside, &p) {
            eprintln!("ссылки на файлы здесь не создаются — проверка пропущена");
            return;
        }
        let e = raise_file(Agent::Claude, project(&d), &p, LINKED).unwrap_err();
        assert!(e.contains("за пределы проекта"), "{e}");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), LINKED);
        assert!(backups(&d).is_empty());
        std::fs::remove_file(&p).unwrap();
        let inside = put(&d, "shared.json", LINKED);
        assert!(file_link(&inside, &p));
        let done = raise_file(Agent::Claude, project(&d), &p, LINKED)
            .unwrap()
            .unwrap();
        assert!(is_link(&p), "ссылка осталась ссылкой");
        assert!(
            std::fs::read_to_string(&inside)
                .unwrap()
                .contains("\"timeout\": 60")
        );
        assert_eq!(std::fs::read_to_string(&done.backup).unwrap(), LINKED);
        // имя копии занято ссылкой на файл вне корня
        let victim = put(&base, "victim.txt", "чужое");
        let bdir = d.join(".zeroaimemory/cache").join(BACKUP_DIR);
        let planted = bdir.join("claude-settings.json.X");
        assert!(file_link(&victim, &planted));
        let like = std::fs::metadata(&p).unwrap();
        let c = create_unique(&bdir, "claude-settings.json.X", "старый текст", &like).unwrap();
        assert_eq!(c, bdir.join("claude-settings.json.X-2"));
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "чужое");
        assert_eq!(std::fs::read_to_string(&c).unwrap(), "старый текст");
    }

    /// I1, Kimi Code: `config.toml` — ссылка на файл (общий конфиг в репозитории настроек) —
    /// поднята цель, ссылка осталась ссылкой; `config.toml.bak-zam` — ссылка на файл вне каталога:
    /// не изменён, копия — `config.toml.bak-zam-<метка>`.
    #[test]
    fn kimi_link_target_raised_backup_not_through_link() {
        let base = dir("kimilink");
        let home = base.join("kimi-home");
        std::fs::create_dir_all(&home).unwrap();
        let old = "[[hooks]]\nevent = \"SessionStart\"\ncommand = \"zam hook session-start --agent kimi\"\ntimeout = 2\n";
        let real = put(&base, "dotfiles/config.toml", old);
        let p = home.join("config.toml");
        if !file_link(&real, &p) {
            eprintln!("ссылки на файлы здесь не создаются — проверка пропущена");
            return;
        }
        let victim = put(&base, "victim.txt", "чужое");
        assert!(file_link(&victim, &kimi::backup_path(&p)));
        let done = raise_file(Agent::Kimi, Place::User, &p, old)
            .unwrap()
            .unwrap();
        assert!(is_link(&p), "ссылка осталась ссылкой");
        assert!(
            std::fs::read_to_string(&real)
                .unwrap()
                .contains("timeout = 60")
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "чужое");
        assert!(
            copy_name_ok(&done.backup, "config.toml.bak-zam-"),
            "{:?}",
            done.backup
        );
        assert_eq!(std::fs::read_to_string(&done.backup).unwrap(), old);
    }
}
