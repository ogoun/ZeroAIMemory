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
//! `kimi`): [`snapshot_agent`] сводит первые ко вторым. Посредник памяти, не знающий агента
//! вызова, берёт команды оболочки отсюда же ([`is_command_tool`]) **[решение контроллера M9.1]**.
use serde_json::Value;

/// Семейство агента: таблица имён инструментов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Claude,
    Codex,
    Kimi,
}

impl Family {
    /// Все семейства таблицы.
    pub const ALL: [Family; 3] = [Family::Claude, Family::Codex, Family::Kimi];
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
    family(agent).map_or(ToolKind::Other, |f| kind_in(f, name))
}

/// Вид вызова инструмента `name` в таблице семейства `fam` (см. модуль).
pub fn kind_in(fam: Family, name: &str) -> ToolKind {
    match (fam, name) {
        (Family::Claude, "Bash" | "PowerShell") => ToolKind::Command,
        (Family::Claude, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") => ToolKind::File {
            path_key: "file_path",
        },
        (
            Family::Codex,
            "shell" | "shell_command" | "exec_command" | "container.exec" | "local_shell_call",
        ) => ToolKind::Command,
        (Family::Codex, "apply_patch") => ToolKind::Patch,
        (Family::Kimi, "Bash" | "Shell") => ToolKind::Command,
        (Family::Kimi, "Write" | "Edit") => ToolKind::File { path_key: "path" },
        _ => ToolKind::Other,
    }
}

/// Инструмент `name` — команда оболочки у какого-либо семейства (агент вызова неизвестен):
/// посредник памяти маскирует аргументы таких вызовов ещё и правилами флагов командной строки —
/// по этой же таблице, а не своим списком (M9.1 §8.4) **[решение контроллера M9.1]**.
pub fn is_command_tool(name: &str) -> bool {
    Family::ALL
        .iter()
        .any(|f| kind_in(*f, name) == ToolKind::Command)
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

/// Текст команды: строка или массив аргументов; обёртка оболочки снимается общим разбором
/// [`strip_shell_wrapper`] (массив предварительно соединяется пробелами, как делает посредник).
pub fn command_text(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    let argv: Vec<&str> = v.as_array()?.iter().filter_map(Value::as_str).collect();
    if argv.is_empty() {
        return None;
    }
    Some(strip_shell_wrapper(&argv.join(" ")).to_string())
}

/// Команда из аргументов-объекта инструмента оболочки: поле `command`, иначе `cmd`
/// ([`command_text`]).
pub fn command_arg(args: &Value) -> Option<String> {
    args.get("command")
        .or_else(|| args.get("cmd"))
        .and_then(command_text)
}

/// Вид оболочки по программе (см. [`is_shell`]): ключи разбираются по-своему.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellKind {
    /// `bash`, `sh`, `zsh`: короткие ключи `-x` (связками `-lc`), длинные `--login`.
    Posix,
    /// `pwsh`, `powershell`: ключи `-Имя` без учёта регистра.
    PowerShell,
    /// `cmd`: ключи `/c`.
    Cmd,
}

/// Вид оболочки программы `program`; не оболочка — `None`.
fn shell_kind(program: &str) -> Option<ShellKind> {
    if !is_shell(program) {
        return None;
    }
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    Some(match base.trim_end_matches(".exe") {
        "pwsh" | "powershell" => ShellKind::PowerShell,
        "cmd" => ShellKind::Cmd,
        _ => ShellKind::Posix,
    })
}

/// Слово после оболочки: ключ команды, ключ, ключ со значением или не ключ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    /// Ключ команды: за ним — текст команды.
    Command,
    /// Ключ без значения.
    Plain,
    /// Ключ, следующее слово — его значение.
    WithValue,
    /// Конец разбора: не ключ (путь скрипта, `--`) или скрипт файлом (`-File`) — не обёртка
    /// команды.
    Stop,
}

/// Ключи PowerShell со значением (`-ExecutionPolicy Bypass`; имена и сокращения, нижний регистр).
const PS_WITH_VALUE: [&str; 16] = [
    "executionpolicy",
    "ep",
    "ex",
    "workingdirectory",
    "wd",
    "windowstyle",
    "w",
    "outputformat",
    "of",
    "o",
    "inputformat",
    "if",
    "configurationname",
    "configurationfile",
    "settingsfile",
    "custompipename",
];

/// Вид слова `word` после оболочки вида `kind` (см. [`strip_shell_wrapper`]).
fn flag_kind(kind: ShellKind, word: &str) -> Flag {
    match kind {
        ShellKind::Posix => {
            if word == "--" {
                return Flag::Stop;
            }
            if let Some(long) = word.strip_prefix("--") {
                return if matches!(long, "rcfile" | "init-file") {
                    Flag::WithValue
                } else {
                    Flag::Plain
                };
            }
            let short = word.strip_prefix('-').or_else(|| word.strip_prefix('+'));
            match short {
                Some(k) if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphabetic()) => {
                    if word.starts_with('-') && k.contains('c') {
                        Flag::Command
                    } else if k.ends_with(['o', 'O']) {
                        Flag::WithValue
                    } else {
                        Flag::Plain
                    }
                }
                _ => Flag::Stop,
            }
        }
        ShellKind::PowerShell => {
            let Some(name) = word.strip_prefix('-').filter(|n| !n.is_empty()) else {
                return Flag::Stop;
            };
            let name = name.to_ascii_lowercase();
            let command = name == "c"
                || (name.len() >= 3 && "command".starts_with(name.as_str()))
                || matches!(name.as_str(), "commandwithargs" | "cwa");
            if command {
                Flag::Command
            } else if matches!(name.as_str(), "file" | "f") {
                Flag::Stop
            } else if PS_WITH_VALUE.contains(&name.as_str()) {
                Flag::WithValue
            } else {
                Flag::Plain
            }
        }
        ShellKind::Cmd => match word.strip_prefix('/') {
            Some(k) if k.eq_ignore_ascii_case("c") || k.eq_ignore_ascii_case("k") => Flag::Command,
            Some(_) => Flag::Plain,
            None => Flag::Stop,
        },
    }
}

/// Обёртка оболочки в команде-строке: `bash -lc cargo test` → `cargo test`,
/// `bash -e -o pipefail -c 'make'` → `make`, `pwsh -NoProfile -Command 'x'` → `x`,
/// `cmd /d /c dir` → `dir` (скрипт в одних кавычках целиком — без них). Обёртка — только с ключом
/// команды: `-c` (и в связке `-lc`) у `sh`-оболочек, `-Command` (`-c`, сокращения от `-com`,
/// `-CommandWithArgs`) у PowerShell, `/c` и `/k` у `cmd`; ключи до него пропускаются, у ключей со
/// значением (`-o pipefail`, `--rcfile f`, `-ExecutionPolicy Bypass`) — и значение. Без ключа
/// команды (`bash -x s.sh`, `pwsh -File s.ps1`, `bash -- x`) — как есть. Посредник пересобирает
/// массив `command` Codex строкой через пробел, и снимок из шагов видит обёртку, которую адаптер
/// Codex снимает с массива ([`command_text`]) **[решение исполнителя M9.1]**.
pub fn strip_shell_wrapper(cmd: &str) -> &str {
    let s = cmd.trim();
    let word_end = |s: &str| s.find(char::is_whitespace).unwrap_or(s.len());
    let first = &s[..word_end(s)];
    let Some(kind) = shell_kind(first) else {
        return s;
    };
    let mut rest = s[first.len()..].trim_start();
    // каждый проход снимает хотя бы одно непустое слово (`rest` без пробелов в начале): цикл
    // конечен; слов не осталось — ключа команды нет
    let script = loop {
        let w = word_end(rest);
        if w == 0 {
            return s;
        }
        let after = rest[w..].trim_start();
        match flag_kind(kind, &rest[..w]) {
            Flag::Command => break after,
            Flag::Plain => rest = after,
            Flag::WithValue => rest = after[word_end(after)..].trim_start(),
            Flag::Stop => return s,
        }
    };
    if script.is_empty() {
        return s;
    }
    for q in ['\'', '"'] {
        if script.len() >= 2
            && script.starts_with(q)
            && script.ends_with(q)
            && !script[1..script.len() - 1].contains(q)
        {
            return &script[1..script.len() - 1];
        }
    }
    script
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
            command_arg(&json!({"command": ["bash", "-x", "s.sh"]})).as_deref(),
            Some("bash -x s.sh")
        );
        assert_eq!(
            command_arg(&json!({"command": ["pwsh", "-ep", "Bypass", "-Command", "Get-Date"]}))
                .as_deref(),
            Some("Get-Date")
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
    }

    /// Ключи до ключа команды снимаются (и значения ключей со значением); без ключа команды —
    /// как есть: скрипт файлом, `--`, `-File`.
    #[test]
    fn shell_wrapper_flags_before_command() {
        assert_eq!(
            strip_shell_wrapper("bash -e -o pipefail -c 'set -x; make'"),
            "set -x; make"
        );
        assert_eq!(strip_shell_wrapper("bash -eo pipefail -c ls"), "ls");
        assert_eq!(
            strip_shell_wrapper("bash --noprofile --norc --rcfile r -c 'ls -la'"),
            "ls -la"
        );
        assert_eq!(strip_shell_wrapper("sh +o history -c ls"), "ls");
        assert_eq!(strip_shell_wrapper("bash -x s.sh"), "bash -x s.sh");
        assert_eq!(
            strip_shell_wrapper("bash -x -o pipefail s.sh"),
            "bash -x -o pipefail s.sh"
        );
        assert_eq!(strip_shell_wrapper("bash -- -c ls"), "bash -- -c ls");
        assert_eq!(strip_shell_wrapper("bash -o"), "bash -o");
        assert_eq!(
            strip_shell_wrapper("pwsh -ExecutionPolicy Bypass -NoLogo -Command \"Get-Date\""),
            "Get-Date"
        );
        assert_eq!(strip_shell_wrapper("powershell -c dir"), "dir");
        assert_eq!(strip_shell_wrapper("pwsh -File s.ps1"), "pwsh -File s.ps1");
        assert_eq!(
            strip_shell_wrapper("pwsh -NoProfile s.ps1"),
            "pwsh -NoProfile s.ps1"
        );
        assert_eq!(strip_shell_wrapper("cmd /d /s /c \"dir\""), "dir");
        assert_eq!(strip_shell_wrapper("cmd.exe /K echo"), "echo");
        assert_eq!(strip_shell_wrapper("cmd dir"), "cmd dir");
    }

    /// Команды оболочки у какого-либо семейства — для маски посредника; правки и чтение — нет.
    /// Команда `apply_patch …` — патч.
    #[test]
    fn command_tools_any_family() {
        for n in [
            "Bash",
            "PowerShell",
            "shell",
            "shell_command",
            "exec_command",
            "local_shell_call",
            "container.exec",
            "Shell",
        ] {
            assert!(is_command_tool(n), "{n}");
        }
        for n in ["Edit", "Write", "Read", "apply_patch", "read_file", "bash"] {
            assert!(!is_command_tool(n), "{n}");
        }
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
