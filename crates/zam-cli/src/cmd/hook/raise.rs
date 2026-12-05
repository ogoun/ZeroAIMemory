//! Автоподъём сроков своих хуков в файлах агента на `session-start` (M8.9 T12; решение владельца
//! i:01M91HMA2AEP9BN6EWT4EYEBCA «Поднимать автоматически»).
//!
//! [`super::agent_timeout::locate_stale`] находит файл каждой нашей записи со старым сроком;
//! файл, который правит `zam init` (`.claude/settings.json` корня проекта и `CLAUDE_PROJECT_DIR`,
//! `.codex/hooks.json` корня, `config.toml` Kimi Code), хук правит сам — [`raise_file`], в том же
//! проходе по файлам и с уже прочитанным текстом:
//! - **правило — общее с `zam init`** (`init::merge::raise_timeouts`,
//!   `init::kimi::raise_timeouts`): только наши записи и только вверх — до «пола» таблицы клиента
//!   `zam_core::agent_hooks` (не фрагмента сервера: старый сервер отдал бы старые сроки, и к серверу
//!   хук за ним не ходит). Срок выше «пола» (Codex `SessionEnd` больше 3 с — его опускает только
//!   `zam init`) и запись без срока — как есть; чужие хуки и прочие ключи — тоже;
//! - **формат — как у `zam init`**: порядок ключей и отступ JSON, BOM и CRLF; комментарии и
//!   порядок TOML (`toml_edit`);
//! - **запись** ([`write_checked`]): файл только для чтения или не открывается на запись — отказ
//!   (rename в доступный каталог заменил бы и чужой файл); временный файл рядом с
//!   правами прежнего; перед заменой текст файла сверяется с прочитанным (изменился — отказ);
//!   копия прежнего текста — `<файл>.bak-zam`; затем rename (не вышло — отказ, поверх не пишется).
//!
//! Любой отказ — файл не тронут, у его записей остаётся прежний совет (`zam init`), причина — в
//! журнал хуков; хук не падает. Повторный старт с поднятыми сроками ничего не пишет: старых
//! записей нет. Без сети. Поднятые сроки агент возьмёт со следующей сессии — эта держит сроки,
//! закреплённые на её старте до правки ([`super::agent_timeout::start`]).
use std::path::Path;

use super::Agent;
use crate::cmd::init::kimi;
use crate::cmd::init::merge::{self, MergeError, Raised};

/// Поднимает сроки наших записей в файле агента `path`, прочитанном как `old` (весь текст, с BOM):
/// новый текст и поднятые сроки ([`write_checked`]); поднимать нечего — `Ok(None)`, файл не
/// тронут. Ошибка (текст не разбирается, файл только для чтения, изменился, не записался) — файл
/// не тронут.
pub fn raise_file(
    agent: Agent,
    path: &Path,
    old: &str,
) -> Result<Option<(String, Vec<Raised>)>, String> {
    let raised = match agent {
        Agent::Kimi => kimi::raise_timeouts(old)?,
        Agent::Claude | Agent::Codex => {
            let mut raised = Vec::new();
            let text = merge::json_text(Some(old), true, |j| {
                raised = merge::raise_timeouts(j, agent.hook_agent());
                Ok(())
            })
            .map_err(|e| match e {
                MergeError::Parse(e) => format!("некорректный JSON ({e})"),
                MergeError::Apply(e) => e,
            })?;
            (!raised.is_empty()).then_some((text, raised))
        }
    };
    let Some((text, raised)) = raised else {
        return Ok(None);
    };
    write_checked(path, old, &text)?;
    Ok(Some((text, raised)))
}

/// Замена файла `path`, прочитанного как `old`, текстом `new` (см. модуль): только для чтения,
/// изменился после чтения, копия или замена не удались — ошибка, файл не тронут (временный файл
/// убирается; копия `<файл>.bak-zam` при сбое замены остаётся — в ней тот же текст, что в файле).
pub fn write_checked(path: &Path, old: &str, new: &str) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("не читается: {e}"))?;
    if meta.permissions().readonly() {
        return Err("файл только для чтения".into());
    }
    // право записи в сам файл (чужой владелец на Unix, занятый файл на Windows): rename в
    // доступный каталог заменил бы и такой файл — проверка открытием на дозапись, без изменения
    std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| format!("нет права записи: {e}"))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.zam-hook.{}.tmp", std::process::id()));
    std::fs::write(&tmp, new.as_bytes()).map_err(|e| format!("временный файл: {e}"))?;
    let _ = std::fs::set_permissions(&tmp, meta.permissions());
    let done = (|| {
        // гонка: файл правили между чтением и записью (человек, `zam init`, другой агент) — не
        // трогать: следующий старт сессии сверит заново
        let now = std::fs::read(path).map_err(|e| format!("не читается: {e}"))?;
        if now != old.as_bytes() {
            return Err("файл изменился после чтения".to_string());
        }
        let backup = kimi::backup_path(path);
        std::fs::write(&backup, old.as_bytes())
            .map_err(|e| format!("копия {}: {e}", backup.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("замена: {e}"))
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::SystemTime;

    /// Каталог теста под `target/test-tmp` (пересоздаётся).
    fn dir(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-raise")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn mtime(p: &Path) -> SystemTime {
        std::fs::metadata(p).unwrap().modified().unwrap()
    }

    fn bak(p: &Path) -> PathBuf {
        kimi::backup_path(p)
    }

    /// Claude Code: старый срок нашей записи поднят до «пола» (старт 15 → 60, `pre-tool` 1 → 30);
    /// выше «пола» (`Stop` 90) и без срока — как есть; чужой хук того же события и прочие ключи
    /// не тронуты; порядок ключей, отступ (4 пробела), CRLF и BOM сохранены; копия `.bak-zam` —
    /// прежний текст; повтор ничего не пишет (время изменения прежнее).
    #[test]
    fn claude_raised_up_only_format_kept() {
        let d = dir("claude");
        let p = d.join("settings.json");
        let old = "\u{feff}{\r\n    \"permissions\": {\"allow\": [\"Bash(ls)\"]},\r\n    \"hooks\": {\r\n      \
                   \"SessionStart\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"session-start\"], \"timeout\": 15}]}],\r\n      \
                   \"PreToolUse\": [{\"matcher\": \"Bash\", \"hooks\": [{\"type\": \"command\", \"command\": \"my-lint\", \"timeout\": 1}, \
                   {\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"pre-tool\"], \"timeout\": 1}]}],\r\n      \
                   \"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"checkpoint\"], \"timeout\": 90}]}],\r\n      \
                   \"PreCompact\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"zam\", \"args\": [\"hook\", \"checkpoint\"]}]}]\r\n    },\r\n    \
                   \"model\": \"opus\"\r\n}\r\n";
        std::fs::write(&p, old).unwrap();
        let (text, raised) = raise_file(Agent::Claude, &p, old).unwrap().unwrap();
        let got: Vec<(&str, f64, f64)> = raised
            .iter()
            .map(|r| (r.event.as_str(), r.from, r.to))
            .collect();
        assert_eq!(
            got,
            [("SessionStart", 15.0, 60.0), ("PreToolUse", 1.0, 30.0)]
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        assert_eq!(std::fs::read_to_string(bak(&p)).unwrap(), old);
        // формат: BOM, CRLF без голых LF, отступ уровня — 4 пробела, порядок ключей
        assert!(
            text.starts_with("\u{feff}{\r\n    \"permissions\""),
            "{text:?}"
        );
        assert!(!text.replace("\r\n", "").contains('\n'), "{text:?}");
        let body = text.trim_start_matches('\u{feff}');
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        let keys: Vec<&str> = body
            .lines()
            .filter(|l| l.starts_with("    \"") && !l.starts_with("     "))
            .map(|l| l.trim().split('"').nth(1).unwrap())
            .collect();
        assert_eq!(keys, ["permissions", "hooks", "model"]);
        let hook = |ev: &str, i: usize| v["hooks"][ev][0]["hooks"][i].clone();
        assert_eq!(hook("SessionStart", 0)["timeout"], 60);
        assert_eq!(hook("PreToolUse", 0)["command"], "my-lint");
        assert_eq!(hook("PreToolUse", 0)["timeout"], 1, "чужой хук не тронут");
        assert_eq!(hook("PreToolUse", 1)["timeout"], 30);
        assert_eq!(hook("Stop", 0)["timeout"], 90, "выше «пола» — не опущен");
        assert!(hook("PreCompact", 0).get("timeout").is_none(), "без срока");
        assert_eq!(v["permissions"]["allow"][0], "Bash(ls)");
        assert_eq!(v["model"], "opus");
        // повтор: поднимать нечего — файл не пишется
        let before = mtime(&p);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(raise_file(Agent::Claude, &p, &text).unwrap().is_none());
        assert_eq!(mtime(&p), before);
        assert_eq!(std::fs::read_to_string(bak(&p)).unwrap(), old);
    }

    /// Codex: старый срок поднят (запрос 130 → 330, `post-tool` 5 → 30); `SessionEnd` 10 с (выше
    /// предела агента 3 с) не тронут — его опускает только `zam init`; `SessionEnd` 2 с — до 3.
    #[test]
    fn codex_raised_session_end_not_lowered() {
        let d = dir("codex");
        let p = d.join("hooks.json");
        let old = r#"{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "zam hook prompt --agent codex", "timeout": 130}]}],
    "PostToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "zam hook post-tool --agent codex", "timeout": 5},
                                                  {"type": "command", "command": "notify", "timeout": 5}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex", "timeout": 10}]}]
  }
}
"#;
        std::fs::write(&p, old).unwrap();
        let (text, raised) = raise_file(Agent::Codex, &p, old).unwrap().unwrap();
        let got: Vec<(&str, f64, f64)> = raised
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
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"], 10);
        assert_eq!(v["hooks"]["PostToolUse"][0]["hooks"][1]["timeout"], 5);
        assert!(
            text.starts_with("{\n  \"hooks\": {\n    \"UserPromptSubmit\""),
            "{text}"
        );
        assert_eq!(std::fs::read_to_string(bak(&p)).unwrap(), old);
        // `SessionEnd` ниже предела — вверх до 3 с
        let low = r#"{"hooks": {"SessionEnd": [{"hooks": [{"type": "command", "command": "zam hook checkpoint --agent codex", "timeout": 2}]}]}}"#;
        std::fs::write(&p, low).unwrap();
        let (_, raised) = raise_file(Agent::Codex, &p, low).unwrap().unwrap();
        assert_eq!((raised[0].from, raised[0].to), (2.0, 3.0));
        // повтор по поднятому — без записи
        let now = std::fs::read_to_string(&p).unwrap();
        let before = mtime(&p);
        assert!(raise_file(Agent::Codex, &p, &now).unwrap().is_none());
        assert_eq!(mtime(&p), before);
    }

    /// Kimi Code: срок нашей записи поднят (старт 2 → 60, `pre-tool` 1 → 30); комментарии,
    /// порядок, чужая запись того же события, запись без срока и прочие настройки — байт в байт;
    /// BOM и CRLF сохранены; копия `.bak-zam`; повтор — без записи.
    #[test]
    fn kimi_raised_comments_and_order_kept() {
        let d = dir("kimi");
        let p = d.join("config.toml");
        let old = "\u{feff}# мои настройки\r\ndefault_model = \"k3\"  # модель\r\n\r\n\
                   [[hooks]]\r\nevent = \"SessionStart\"\r\ncommand = \"zam hook session-start --agent kimi\"\r\ntimeout = 2  # старый\r\n\r\n\
                   [[hooks]]\r\nevent = \"PreToolUse\"\r\nmatcher = \"^Bash$\"\r\ncommand = \"my-guard\"\r\ntimeout = 1\r\n\r\n\
                   [[hooks]]\r\nevent = \"PreToolUse\"\r\nmatcher = \"^(Bash|Write|Edit)$\"\r\ncommand = \"zam hook pre-tool --agent kimi\"\r\ntimeout = 1\r\n\r\n\
                   [[hooks]]\r\nevent = \"Stop\"\r\ncommand = \"zam hook checkpoint --agent kimi\"\r\n\r\n\
                   [ui]\r\ntheme = \"dark\"\r\n";
        std::fs::write(&p, old).unwrap();
        let (text, raised) = raise_file(Agent::Kimi, &p, old).unwrap().unwrap();
        let got: Vec<(&str, f64, f64)> = raised
            .iter()
            .map(|r| (r.event.as_str(), r.from, r.to))
            .collect();
        assert_eq!(
            got,
            [("SessionStart", 2.0, 60.0), ("PreToolUse", 1.0, 30.0)]
        );
        // только два значения срока сменились — остальное байт в байт
        let want = old
            .replace("timeout = 2  # старый", "timeout = 60  # старый")
            .replace(
                "command = \"zam hook pre-tool --agent kimi\"\r\ntimeout = 1",
                "command = \"zam hook pre-tool --agent kimi\"\r\ntimeout = 30",
            );
        assert_eq!(text, want);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), want);
        assert_eq!(std::fs::read_to_string(bak(&p)).unwrap(), old);
        let before = mtime(&p);
        assert!(raise_file(Agent::Kimi, &p, &text).unwrap().is_none());
        assert_eq!(mtime(&p), before);
        // встроенный массив `hooks = [{…}]`
        let inline = "hooks = [{ event = \"Stop\", command = \"zam hook checkpoint --agent kimi\", timeout = 10 }, { event = \"Stop\", command = \"notify\", timeout = 1 }]\nx = 1\n";
        std::fs::write(&p, inline).unwrap();
        let (text, _) = raise_file(Agent::Kimi, &p, inline).unwrap().unwrap();
        assert_eq!(text, inline.replace("timeout = 10 }", "timeout = 60 }"));
        // битый TOML — ошибка, файл не тронут
        std::fs::write(&p, "x = [").unwrap();
        assert!(raise_file(Agent::Kimi, &p, "x = [").is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "x = [");
    }

    /// Файл только для чтения и файл, изменённый между чтением и записью, — отказ, файл и копия
    /// не тронуты, временных файлов не осталось.
    #[test]
    fn readonly_or_changed_file_untouched() {
        let d = dir("refuse");
        let p = d.join("settings.json");
        let old = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "zam", "args": ["hook", "session-start"], "timeout": 2}]}]}}"#;
        std::fs::write(&p, old).unwrap();
        let mut perm = std::fs::metadata(&p).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&p, perm.clone()).unwrap();
        let e = raise_file(Agent::Claude, &p, old).unwrap_err();
        assert!(e.contains("только для чтения"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), old);
        assert!(!bak(&p).exists());
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&p, perm).unwrap();
        // текст файла сменился после чтения: прочитан `old`, в файле уже другое
        let theirs = old.replace("\"timeout\": 2", "\"timeout\": 5");
        std::fs::write(&p, &theirs).unwrap();
        let e = raise_file(Agent::Claude, &p, old).unwrap_err();
        assert!(e.contains("изменился"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), theirs);
        assert!(!bak(&p).exists());
        let left: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["settings.json"], "временный файл убран");
    }
}
