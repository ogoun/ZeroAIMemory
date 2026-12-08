//! Инструменты агентов для снимка сессии (M9.1 §8.4): какие вызовы меняют файлы и какие — команды
//! оболочки. Одна таблица у адаптеров журналов хуков (`zam-cli`, `cmd/hook/snapshot/*`) и у
//! снимка из шагов посредника на сервере ([`super::steps`]) **[решение контроллера M9.1]**:
//! «Имена инструментов по агентам — как в адаптерах».
//!
//! - Claude Code — команда `Bash`, `PowerShell` (`command`); файл — `Edit`, `Write`, `MultiEdit`,
//!   `NotebookEdit` (`file_path`, запасное — `notebook_path`);
//! - Codex — команда `shell`, `shell_command`, `exec_command`, `container.exec`,
//!   `local_shell_call` (`command` строкой или массивом, `cmd`); патч `apply_patch` (файлы — из
//!   заголовков, [`crate::toolpath::patch_files`]);
//! - Kimi Code — команда `Bash` (журнал Kimi Code 2.7–2.8) и `Shell` (имя у модели, как у
//!   посредника `zam proxy`; **[решение исполнителя M9.1]**); файл — `Write`, `Edit` (`path`).
//!
//! Чтение файла (`Read`, `read_file`) — не изменение: [`ToolKind::Other`]
//! (**[решение контроллера M9.1]** спецификация §8.4 — как в адаптерах).
//!
//! Имена агентов — и хуков (`claude-code`, `codex`, `kimi-code`), и снимка (`claude`, `codex`,
//! `kimi`): [`snapshot_agent`] сводит первые ко вторым.
use serde_json::Value;

/// Семейство агента: таблица имён инструментов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Claude,
    Codex,
    Kimi,
}

/// Семейство агента по имени хуков или снимка; незнакомый агент — `None`.
pub fn family(agent: &str) -> Option<Family> {
    match agent {
        "claude" | "claude-code" => Some(Family::Claude),
        "codex" => Some(Family::Codex),
        "kimi" | "kimi-code" => Some(Family::Kimi),
        _ => None,
    }
}

/// Имя агента в снимке (`SnapshotRow.agent`): `claude-code` → `claude`, `kimi-code` → `kimi`;
/// прочее — как есть.
pub fn snapshot_agent(agent: &str) -> &str {
    match agent {
        "claude-code" => "claude",
        "kimi-code" => "kimi",
        other => other,
    }
}

/// Что делает вызов инструмента для снимка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    /// Правка файла: путь — в поле аргументов `path_key` (запасное — [`alt_path_key`]).
    File { path_key: &'static str },
    /// Патч `apply_patch` (Codex): файлы — из заголовков текста патча.
    Patch,
    /// Команда оболочки: поле `command` или `cmd` ([`command_arg`]).
    Command,
    /// Прочее, в том числе чтение файла.
    Other,
}

/// Вид вызова инструмента `name` агента `agent` (см. модуль); незнакомый агент — `Other`.
pub fn tool_kind(agent: &str, name: &str) -> ToolKind {
    match (family(agent), name) {
        (Some(Family::Claude), "Bash" | "PowerShell") => ToolKind::Command,
        (Some(Family::Claude), "Edit" | "Write" | "MultiEdit" | "NotebookEdit") => ToolKind::File {
            path_key: "file_path",
        },
        (
            Some(Family::Codex),
            "shell" | "shell_command" | "exec_command" | "container.exec" | "local_shell_call",
        ) => ToolKind::Command,
        (Some(Family::Codex), "apply_patch") => ToolKind::Patch,
        (Some(Family::Kimi), "Bash" | "Shell") => ToolKind::Command,
        (Some(Family::Kimi), "Write" | "Edit") => ToolKind::File { path_key: "path" },
        _ => ToolKind::Other,
    }
}

/// Запасное поле пути: у `file_path` — `notebook_path` (Claude Code `NotebookEdit` по
/// документации; адаптер принимает оба у всех инструментов правки).
pub fn alt_path_key(path_key: &str) -> Option<&'static str> {
    (path_key == "file_path").then_some("notebook_path")
}

/// Путь файла из аргументов-объекта: поле `path_key`, нет (или `null`) — запасное
/// ([`alt_path_key`]); не строка — `None`.
pub fn file_arg<'a>(args: &'a Value, path_key: &str) -> Option<&'a str> {
    let get = |k: &str| args.get(k).filter(|v| !v.is_null());
    get(path_key)
        .or_else(|| alt_path_key(path_key).and_then(get))
        .and_then(Value::as_str)
}

/// Программа — оболочка (`bash`, `sh`, `zsh`, `pwsh`, `powershell`, `cmd`; путь и `.exe`
/// допускаются).
pub fn is_shell(program: &str) -> bool {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    matches!(
        base.trim_end_matches(".exe"),
        "bash" | "sh" | "zsh" | "pwsh" | "powershell" | "cmd"
    )
}

/// Текст команды: строка или массив аргументов; `[оболочка, ключ, скрипт, …]` → скрипт.
pub fn command_text(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    let argv: Vec<&str> = v.as_array()?.iter().filter_map(Value::as_str).collect();
    match argv.as_slice() {
        [sh, flag, script, ..] if is_shell(sh) && flag.starts_with(['-', '/']) => {
            Some(script.to_string())
        }
        [] => None,
        _ => Some(argv.join(" ")),
    }
}

/// Команда из аргументов-объекта инструмента оболочки: поле `command`, иначе `cmd`
/// ([`command_text`]).
pub fn command_arg(args: &Value) -> Option<String> {
    args.get("command")
        .or_else(|| args.get("cmd"))
        .and_then(command_text)
}

/// Обёртка оболочки в команде-строке: `bash -lc cargo test` → `cargo test`, `pwsh -NoProfile
/// -Command 'x'` → `x` (ключи после оболочки снимаются все; скрипт в одних кавычках целиком —
/// без них). Не обёртка — как есть. Посредник пересобирает массив `command` Codex строкой через
/// пробел, и снимок из шагов видит обёртку, которую адаптер Codex снимает с массива
/// ([`command_text`]) **[решение исполнителя M9.1]**.
pub fn strip_shell_wrapper(cmd: &str) -> &str {
    let s = cmd.trim();
    let word_end = |s: &str| s.find(char::is_whitespace).unwrap_or(s.len());
    let first = &s[..word_end(s)];
    if !is_shell(first) {
        return s;
    }
    // ключи `cmd` — и `/c`; у прочих оболочек `/` — начало пути скрипта
    let cmd_exe = {
        let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
        base.trim_end_matches(".exe") == "cmd"
    };
    let is_flag = |r: &str| r.starts_with('-') || (cmd_exe && r.starts_with('/'));
    let mut rest = s[first.len()..].trim_start();
    let mut flags = 0;
    while is_flag(rest) {
        let w = word_end(rest);
        rest = rest[w..].trim_start();
        flags += 1;
    }
    if flags == 0 || rest.is_empty() {
        return s;
    }
    for q in ['\'', '"'] {
        if rest.len() >= 2
            && rest.starts_with(q)
            && rest.ends_with(q)
            && !rest[1..rest.len() - 1].contains(q)
        {
            return &rest[1..rest.len() - 1];
        }
    }
    rest
}

/// Команда — патч `apply_patch` (Codex вызывает его и командой оболочки).
pub fn is_patch_command(cmd: &str) -> bool {
    cmd.trim_start().starts_with("apply_patch")
}

/// Исход по выводу инструмента Codex: `metadata.exit_code` (JSON — строкой или объектом),
/// `success`, либо строка «Exit code: N» / «Process exited with code N». `None` — неизвестно.
pub fn exit_failed(out: &Value) -> Option<bool> {
    let obj = match out {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(v) if v.is_object() => v,
            _ => return exit_from_text(s),
        },
        v => v.clone(),
    };
    if let Some(code) = obj.pointer("/metadata/exit_code").and_then(Value::as_i64) {
        return Some(code != 0);
    }
    if let Some(ok) = obj.get("success").and_then(Value::as_bool) {
        return Some(!ok);
    }
    obj.get("output")
        .or_else(|| obj.get("content"))
        .and_then(Value::as_str)
        .and_then(exit_from_text)
}

/// Исход по первым строкам текста: «Exit code: N» или «Process exited with code N».
pub fn exit_from_text(s: &str) -> Option<bool> {
    s.lines().take(4).find_map(|l| {
        let l = l.trim();
        let n = l
            .strip_prefix("Exit code:")
            .or_else(|| l.strip_prefix("Process exited with code"))?;
        n.trim().parse::<i64>().ok().map(|c| c != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Таблица по агентам (оба вида имён); чтение — не файл; незнакомый агент — `Other`.
    #[test]
    fn tool_table_by_agent() {
        let file = |k| ToolKind::File { path_key: k };
        for a in ["claude", "claude-code"] {
            assert_eq!(tool_kind(a, "Bash"), ToolKind::Command);
            assert_eq!(tool_kind(a, "PowerShell"), ToolKind::Command);
            for n in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
                assert_eq!(tool_kind(a, n), file("file_path"), "{n}");
            }
            assert_eq!(tool_kind(a, "Read"), ToolKind::Other);
            assert_eq!(tool_kind(a, "apply_patch"), ToolKind::Other);
        }
        for n in [
            "shell",
            "shell_command",
            "exec_command",
            "container.exec",
            "local_shell_call",
        ] {
            assert_eq!(tool_kind("codex", n), ToolKind::Command, "{n}");
        }
        assert_eq!(tool_kind("codex", "apply_patch"), ToolKind::Patch);
        assert_eq!(tool_kind("codex", "read_file"), ToolKind::Other);
        assert_eq!(tool_kind("codex", "Bash"), ToolKind::Other);
        for a in ["kimi", "kimi-code"] {
            assert_eq!(tool_kind(a, "Bash"), ToolKind::Command);
            assert_eq!(tool_kind(a, "Shell"), ToolKind::Command);
            assert_eq!(tool_kind(a, "Write"), file("path"));
            assert_eq!(tool_kind(a, "Edit"), file("path"));
            assert_eq!(tool_kind(a, "Read"), ToolKind::Other);
        }
        assert_eq!(tool_kind("gemini", "Bash"), ToolKind::Other);
        assert_eq!(snapshot_agent("claude-code"), "claude");
        assert_eq!(snapshot_agent("kimi-code"), "kimi");
        assert_eq!(snapshot_agent("codex"), "codex");
    }

    /// Путь: основное поле, затем запасное; `null` — нет поля; не строка — `None`.
    #[test]
    fn file_arg_with_fallback() {
        let v = json!({"file_path": "a.rs", "notebook_path": "b.ipynb"});
        assert_eq!(file_arg(&v, "file_path"), Some("a.rs"));
        let v = json!({"file_path": null, "notebook_path": "b.ipynb"});
        assert_eq!(file_arg(&v, "file_path"), Some("b.ipynb"));
        let v = json!({"file_path": 1, "notebook_path": "b.ipynb"});
        assert_eq!(file_arg(&v, "file_path"), None);
        assert_eq!(file_arg(&json!({"path": "c.rs"}), "path"), Some("c.rs"));
        assert_eq!(file_arg(&json!({"notebook_path": "x"}), "path"), None);
    }

    /// Команда: строка, массив с обёрткой оболочки и без, поле `cmd`.
    #[test]
    fn command_forms() {
        assert_eq!(
            command_arg(&json!({"command": "cargo test"})).as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            command_arg(&json!({"command": ["bash", "-lc", "cargo test"]})).as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            command_arg(&json!({"command": ["ls", "-la"]})).as_deref(),
            Some("ls -la")
        );
        assert_eq!(
            command_arg(&json!({"cmd": "git status"})).as_deref(),
            Some("git status")
        );
        assert_eq!(command_arg(&json!({"command": []})), None);
        assert_eq!(command_arg(&json!({"x": 1})), None);
    }

    /// Обёртка оболочки в строке снимается; не обёртка — как есть.
    #[test]
    fn shell_wrapper_in_string() {
        assert_eq!(strip_shell_wrapper("bash -lc cargo test"), "cargo test");
        assert_eq!(
            strip_shell_wrapper("/bin/zsh -lc 'git status'"),
            "git status"
        );
        assert_eq!(
            strip_shell_wrapper("pwsh.exe -NoProfile -Command \"Get-Item x\""),
            "Get-Item x"
        );
        assert_eq!(strip_shell_wrapper("cmd /c dir"), "dir");
        assert_eq!(
            strip_shell_wrapper("bash -lc /usr/bin/env ls"),
            "/usr/bin/env ls"
        );
        assert_eq!(strip_shell_wrapper("  cargo test  "), "cargo test");
        assert_eq!(strip_shell_wrapper("bash script.sh"), "bash script.sh");
        assert_eq!(strip_shell_wrapper("bash -lc"), "bash -lc");
        // кавычки внутри — скрипт как есть
        assert_eq!(strip_shell_wrapper("sh -c 'a' && 'b'"), "'a' && 'b'");
        assert!(is_patch_command("  apply_patch <<'EOF'"));
        assert!(!is_patch_command("git apply x.patch"));
    }

    /// Исход Codex: `metadata.exit_code`, `success`, текст «Exit code» и «Process exited».
    #[test]
    fn exit_codes() {
        let s = |t: &str| Value::String(t.to_string());
        assert_eq!(
            exit_failed(&s(r#"{"output":"x","metadata":{"exit_code":2}}"#)),
            Some(true)
        );
        assert_eq!(exit_failed(&json!({"success": true})), Some(false));
        assert_eq!(exit_failed(&s("Exit code: 0\nWall time: 1s")), Some(false));
        assert_eq!(exit_failed(&s("Process exited with code 1\n")), Some(true));
        assert_eq!(exit_failed(&s("{\"output\":\"обрыв")), None);
        assert_eq!(exit_failed(&s("просто вывод")), None);
    }
}
