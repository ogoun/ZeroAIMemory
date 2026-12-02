//! Хуки M8.8 «передача дел от субагента» (спецификация `docs/specs/2026-12-01-m8.8-subagent-handoff.md`,
//! клиентская часть) против заглушки сервера (`common::stub_body`, как `hooks_m87.rs`):
//! `subagent-stop` — снимок сессии субагента с регистрацией и итог родителю на его `post-tool`,
//! возврат к записи у Claude Code (один раз), отложенный вывод у Kimi Code; запасной путь из
//! ответа инструмента `Agent`; события хуков внутри субагента (`agent_id`) — в его сессии;
//! тривиальные ошибки без строки петли.
mod common;
use std::path::PathBuf;
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e88";
/// Адрес без сервера (хукам без сети он не нужен).
const DEAD: &str = "http://127.0.0.1:9";
/// Ссылка записи памяти в ответе `memory_log` субагента.
const REF: &str = "01M8T77K1GEW5V1KD0WC0XGFB0";
/// Щедрый бюджет хука ради содержимого (занятая машина не превращает ответ в тишину).
const ROOMY: (&str, &str) = ("ZAM_TEST_HOOK_BUDGET_MS", "10000");

/// Тесты файла — по одному.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Проект с решением и «домашний» каталог теста.
struct Proj {
    repo: PathBuf,
    home: PathBuf,
}

impl Proj {
    fn new(name: &str) -> Proj {
        let w = common::sandbox("m88", name);
        let repo = w.join("repo");
        let home = w.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"M88\"\n"),
        )
        .unwrap();
        // без фоновой `zam code sync` (как в `hooks.rs`)
        std::fs::write(
            home.join(".zeroaimemory/config.toml"),
            "[code]\nauto = false\n",
        )
        .unwrap();
        Proj { repo, home }
    }

    /// `zam hook <kind> --agent <agent>` со щедрым бюджетом и окружением `envs`; код 0.
    fn hook(
        &self,
        url: &str,
        kind: &str,
        agent: &str,
        ev: &Value,
        envs: &[(&str, &str)],
    ) -> Output {
        let mut c = common::zam_cmd();
        c.env("ZAM_URL", url)
            .env("ZAM_TOKEN", "zam_test_token")
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .current_dir(&self.repo)
            .env(ROOMY.0, ROOMY.1)
            .envs(envs.iter().copied())
            .args(["hook", kind, "--agent", agent])
            .write_stdin(ev.to_string().into_bytes());
        let (o, _) = common::hook_timed(c, kind);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        o
    }

    fn ev(&self, event: &str, session: &str, extra: Value) -> Value {
        let mut v = json!({"session_id": session, "transcript_path": self.repo.join("t.jsonl"),
                           "cwd": self.repo, "hook_event_name": event});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    fn cache(&self) -> PathBuf {
        self.repo.join(".zeroaimemory/cache")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.repo.join(".zeroaimemory/logs/hooks.log")).unwrap_or_default()
    }

    /// Файл кэша сессии `<prefix>-<очищенный id>-<8 hex><suffix>` (`clean` — id с `_` вместо
    /// `:`).
    fn session_file(&self, prefix: &str, clean: &str, suffix: &str) -> Option<PathBuf> {
        let start = format!("{prefix}-{clean}-");
        std::fs::read_dir(self.cache())
            .ok()?
            .flatten()
            .find_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let rest = n.strip_prefix(&start)?.strip_suffix(suffix)?;
                (rest.len() == 8 && rest.chars().all(|c| c.is_ascii_hexdigit())).then(|| e.path())
            })
    }

    /// События журнала сессии (`events-*.jsonl`).
    fn events(&self, clean: &str) -> Vec<Value> {
        let Some(f) = self.session_file("events", clean, ".jsonl") else {
            return Vec::new();
        };
        std::fs::read_to_string(f)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Очередь итогов субагентов сессии родителя (`subdone-*.json`).
    fn done(&self, clean: &str) -> Vec<Value> {
        let Some(f) = self.session_file("subdone", clean, ".json") else {
            return Vec::new();
        };
        serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap()
    }

    fn config(&self, text: &str) {
        std::fs::write(self.repo.join(".zeroaimemory/config.toml"), text).unwrap();
    }
}

/// Вывод хука как JSON (пусто — `Null`).
fn json_of(o: &Output) -> Value {
    let s = String::from_utf8_lossy(&o.stdout);
    if s.trim().is_empty() {
        return Value::Null;
    }
    serde_json::from_str(s.trim()).unwrap_or_else(|e| panic!("не JSON ({e}): {s}"))
}

fn context(o: &Output) -> String {
    json_of(o)["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Заглушка: на всё — `200 {}`.
fn stub() -> (String, common::Seen) {
    common::stub_body(Arc::new(|_: &str, _: &str, _: usize, _: &Value| {
        (200, "{}".to_string(), Duration::ZERO)
    }))
}

fn seen(s: &common::Seen) -> Vec<(String, String, Value)> {
    s.lock().unwrap().clone()
}

/// Запись журнала субагента Claude Code (`subagents/agent-<id>.jsonl`): `isSidechain: true`,
/// `sessionId` родителя.
fn sub_line(p: &Proj, parent: &str, kind: &str, content: Value) -> String {
    let role = if kind == "user" { "user" } else { "assistant" };
    let mut v = json!({"parentUuid": null, "isSidechain": true, "agentId": "a7", "type": kind,
                       "message": {"role": role, "content": content},
                       "uuid": "00000000-0000-4000-9000-0000000000f1",
                       "timestamp": "2026-12-02T10:00:00.000Z", "cwd": p.repo,
                       "sessionId": parent, "version": "2.1.314"});
    if content_has_result(&v) {
        v["toolUseResult"] = json!({});
    }
    v.to_string()
}

fn content_has_result(v: &Value) -> bool {
    v["message"]["content"]
        .as_array()
        .is_some_and(|a| a.iter().any(|b| b["type"] == "tool_result"))
}

fn call(id: &str, name: &str, input: Value) -> Value {
    json!([{"type": "tool_use", "id": id, "name": name, "input": input}])
}

fn result(id: &str, text: &str, error: bool) -> Value {
    json!([{"type": "tool_result", "tool_use_id": id, "is_error": error,
            "content": [{"type": "text", "text": text}]}])
}

/// Журнал субагента: запрос, `bash` команд (`cargo test` с ошибкой — первая), запись в память
/// (`write`) и отчёт `SubagentHandback`.
fn sub_journal(p: &Proj, parent: &str, bash: usize, write: bool) -> PathBuf {
    let mut lines = vec![sub_line(p, parent, "user", json!("Найди чтение журнала"))];
    for i in 0..bash {
        let id = format!("b{i}");
        let cmd = if i == 0 { "cargo test" } else { "cat src/a.rs" };
        lines.push(sub_line(
            p,
            parent,
            "assistant",
            call(&id, "Bash", json!({"command": cmd})),
        ));
        lines.push(sub_line(p, parent, "user", result(&id, "вывод", i == 0)));
    }
    if write {
        lines.push(sub_line(
            p,
            parent,
            "assistant",
            call(
                "w1",
                "mcp__zeroaimemory__memory_log",
                json!({"kind": "insight"}),
            ),
        ));
        lines.push(sub_line(
            p,
            parent,
            "user",
            result(
                "w1",
                &format!("Записано i:{REF} insight/discovery «x» rev1"),
                false,
            ),
        ));
    }
    lines.push(sub_line(
        p,
        parent,
        "assistant",
        call(
            "h1",
            "SubagentHandback",
            json!({"message": "Итог: журнал читает src/a.rs:12."}),
        ),
    ));
    let f = p
        .repo
        .parent()
        .unwrap()
        .join(format!("agent-{parent}.jsonl"));
    std::fs::write(&f, lines.join("\n") + "\n").unwrap();
    f
}

/// Вход `SubagentStop` Claude Code.
fn stop_ev(p: &Proj, parent: &str, agent_id: &str, transcript: &PathBuf, active: bool) -> Value {
    p.ev(
        "SubagentStop",
        parent,
        json!({"agent_id": agent_id, "agent_type": "Explore",
               "agent_transcript_path": transcript, "last_assistant_message": "Готово.",
               "stop_hook_active": active}),
    )
}

/// `PostToolUse` инструмента `Agent` у родителя (ответ — завершённый субагент `agent_id`);
/// заголовок задачи (`description`) — сама задача.
fn agent_done(p: &Proj, parent: &str, agent_id: &str, prompt: &str, text: &str) -> Value {
    p.ev(
        "PostToolUse",
        parent,
        json!({"tool_name": "Agent", "tool_use_id": "u7",
               "tool_input": {"description": prompt, "subagent_type": "Plan", "prompt": prompt},
               "tool_response": {"status": "completed", "agentId": agent_id, "prompt": prompt,
                                 "content": [{"type": "text", "text": text}],
                                 "totalToolUseCount": 3, "totalDurationMs": 1000}}),
    )
}

/// Ошибка `Bash` (`PostToolUseFailure`); `agent_id` — хук внутри субагента.
fn bash_fail(p: &Proj, session: &str, agent_id: Option<&str>, cmd: &str, error: &str) -> Value {
    let mut v = p.ev(
        "PostToolUseFailure",
        session,
        json!({"tool_name": "Bash", "tool_input": {"command": cmd}, "error": error}),
    );
    if let Some(a) = agent_id {
        v["agent_id"] = json!(a);
    }
    v
}

/// `subagent-stop`: задача — от `subagent-start` (очередь запусков `pre-tool` на `Agent`),
/// регистрация сессии субагента `<родитель>:<agent_id>` с `parent_id` до `PUT` снимка (повод
/// `stop`, итог — отчёт `SubagentHandback`, запись, задача); вывода нет. `post-tool` родителя на
/// `Agent` — строка итога (тип, задача, запись, неудачная команда, ссылка `s:`) один раз; повтор
/// `SubagentStop` того же субагента — без второй записи.
#[test]
fn subagent_stop_snapshot_and_handoff() {
    let _g = serial();
    let p = Proj::new("handoff");
    let (url, seen_req) = stub();
    let pre = p.ev(
        "PreToolUse",
        "p1",
        json!({"tool_name": "Agent", "tool_use_id": "u1",
               "tool_input": {"description": "Чтение журнала\nвторая строка",
                              "subagent_type": "Explore",
                              "prompt": "Найди чтение журнала сессии"}}),
    );
    p.hook(DEAD, "pre-tool", "claude", &pre, &[]);
    let start = p.ev(
        "SubagentStart",
        "p1",
        json!({"agent_id": "a7", "agent_type": "Explore"}),
    );
    p.hook(DEAD, "subagent-start", "claude", &start, &[]);
    let t = sub_journal(&p, "p1", 2, true);
    let o = p.hook(
        &url,
        "subagent-stop",
        "claude",
        &stop_ev(&p, "p1", "a7", &t, false),
        &[],
    );
    assert!(
        String::from_utf8_lossy(&o.stdout).trim().is_empty(),
        "{o:?}"
    );
    let reqs = seen(&seen_req);
    let reg = reqs
        .iter()
        .position(|(m, path, b)| m == "POST" && path == "/api/v1/sessions" && b["id"] == "p1:a7")
        .unwrap_or_else(|| panic!("регистрация: {reqs:?}\n{}", p.log()));
    let (_, _, body) = &reqs[reg];
    assert_eq!(body["parent_id"], "p1");
    assert_eq!(body["agent_type"], "Explore");
    assert_eq!(body["solution"], G);
    let put = reqs
        .iter()
        .position(|(m, path, _)| m == "PUT" && path == "/api/v1/sessions/p1%3Aa7/snapshot")
        .unwrap_or_else(|| panic!("PUT: {reqs:?}\n{}", p.log()));
    assert!(reg < put, "регистрация — до снимка");
    let snap = &reqs[put].2;
    assert_eq!(snap["trigger"], "stop");
    let sub = &snap["data"]["subagent"];
    assert_eq!(sub["task"], "Найди чтение журнала сессии", "{snap}");
    // заголовок задачи — первая строка `description` (M8.8.3)
    assert_eq!(sub["title"], "Чтение журнала", "{snap}");
    assert_eq!(sub["agent_type"], "Explore");
    assert_eq!(sub["result"], "Итог: журнал читает src/a.rs:12.");
    assert_eq!(sub["entries"], json!([format!("i:{REF}")]));
    assert_eq!(sub["actions"], 3);
    assert_eq!(sub["source"], "subagent_stop");
    // задача взята: файла задачи нет
    assert!(p.session_file("subtask", "p1_a7", ".json").is_none());
    let d = p.done("p1");
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0]["delivered"], false);
    // родитель: строка итога на `post-tool` инструмента `Agent`
    let ev = agent_done(&p, "p1", "a7", "Найди чтение журнала сессии", "Итог.");
    let c = context(&p.hook(DEAD, "post-tool", "claude", &ev, &[]));
    assert!(
        c.starts_with("ZeroAIMemory: итог субагента Explore («Чтение журнала»)"),
        "{c}"
    );
    for part in [
        format!("записал i:{REF}"),
        "не вышло: `cargo test`".to_string(),
        "Полный разбор — memory_read s:p1:a7.".to_string(),
    ] {
        assert!(c.contains(&part), "{part}: {c}");
    }
    assert!(!c.contains("не записал находки"), "{c}");
    assert!(context(&p.hook(DEAD, "post-tool", "claude", &ev, &[])).is_empty());
    assert_eq!(p.done("p1")[0]["delivered"], true);
    // повтор `SubagentStop` — без второй записи итога
    p.hook(
        &url,
        "subagent-stop",
        "claude",
        &stop_ev(&p, "p1", "a7", &t, true),
        &[],
    );
    assert_eq!(p.done("p1").len(), 1);
}

/// Служебный агент Claude Code (здесь — сжатие контекста): `SubagentStop` без `agent_type` и без
/// `SubagentStart`, журнала на диске нет, итог — конспект сжатия — ни снимка, ни регистрации,
/// ни строки родителю; запись в журнале хуков.
#[test]
fn subagent_stop_skips_compaction_agent() {
    let _g = serial();
    let p = Proj::new("compact");
    let (url, seen_req) = stub();
    let stop = p.ev(
        "SubagentStop",
        "p1",
        json!({"agent_id": "a0c", "agent_transcript_path": p.repo.join("agent-a0c.jsonl"),
               "last_assistant_message": "<analysis>\nсводка\n</analysis>\n<summary>\n1. Цель\n</summary>",
               "stop_hook_active": false}),
    );
    let o = p.hook(&url, "subagent-stop", "claude", &stop, &[]);
    assert!(
        String::from_utf8_lossy(&o.stdout).trim().is_empty(),
        "{o:?}"
    );
    let reqs = seen(&seen_req);
    assert!(
        !reqs
            .iter()
            .any(|(_, path, _)| path.starts_with("/api/v1/sessions")),
        "{reqs:?}"
    );
    assert!(p.done("p1").is_empty());
    assert!(p.log().contains("служебный агент без типа"), "{}", p.log());
}

/// Возврат к записи (M8.8 §5): Claude Code, действий не меньше `subagent_min_actions`, записей
/// нет — `decision: block` и ничего не отправлено; второй `SubagentStop` (`stop_hook_active`) —
/// снимок и строка «не записал находки»; возврат — один раз и на субагента. Codex — без
/// возврата; ключ `subagent_handoff = false` — тишина без сети.
#[test]
fn subagent_stop_blocks_once_without_writes() {
    let _g = serial();
    let p = Proj::new("block");
    p.config("[hooks]\nsubagent_min_actions = 2\n");
    let (url, seen_req) = stub();
    let t = sub_journal(&p, "p2", 3, false);
    let o = p.hook(
        &url,
        "subagent-stop",
        "claude",
        &stop_ev(&p, "p2", "a7", &t, false),
        &[],
    );
    let v = json_of(&o);
    assert_eq!(v["decision"], "block", "{v}");
    let reason = v["reason"].as_str().unwrap();
    assert!(
        reason.starts_with(
            "ZeroAIMemory: перед завершением (3 действий, в память ничего не записано)"
        ),
        "{reason}"
    );
    assert!(seen(&seen_req).is_empty(), "{:?}", seen(&seen_req));
    assert!(p.done("p2").is_empty());
    // второй раз: агент уже возвращал субагента — снимок и итог со строкой «не записал находки»
    let o = p.hook(
        &url,
        "subagent-stop",
        "claude",
        &stop_ev(&p, "p2", "a7", &t, true),
        &[],
    );
    assert!(String::from_utf8_lossy(&o.stdout).trim().is_empty());
    assert!(
        seen(&seen_req)
            .iter()
            .any(|(m, path, _)| m == "PUT" && path == "/api/v1/sessions/p2%3Aa7/snapshot"),
        "{:?}",
        seen(&seen_req)
    );
    let d = p.done("p2");
    assert!(
        d[0]["lines"]
            .as_str()
            .unwrap()
            .contains("ZeroAIMemory: субагент не записал находки (3 действий)"),
        "{d:?}"
    );
    // метка возврата есть — без `stop_hook_active` тоже не блокирует (другой ключ — не повтор)
    let o = p.hook(
        &url,
        "subagent-stop",
        "claude",
        &stop_ev(&p, "p2", "a7", &t, false),
        &[],
    );
    assert!(json_of(&o).is_null(), "{o:?}");
    // Codex — возврата нет
    let o = p.hook(
        &url,
        "subagent-stop",
        "codex",
        &stop_ev(&p, "p3", "c1", &t, false),
        &[],
    );
    assert!(json_of(&o).is_null(), "{o:?}");
    assert_eq!(p.done("p3").len(), 1);
    // выключено — тишина без сети
    p.config("[hooks]\nsubagent_handoff = false\n");
    let before = seen(&seen_req).len();
    let o = p.hook(
        &url,
        "subagent-stop",
        "claude",
        &stop_ev(&p, "p4", "a1", &t, false),
        &[],
    );
    assert!(json_of(&o).is_null());
    assert_eq!(seen(&seen_req).len(), before);
    assert!(p.done("p4").is_empty());
}

/// Запасной путь (M8.8 §2.2): `SubagentStop` не было — `post-tool` родителя на завершённом
/// `Agent` берёт итог из ответа, файлы и ошибки — из журнала событий сессии субагента (туда пишут
/// его хуки инструментов по `agent_id`; тривиальная ошибка — не «не вышло»); снимок — в очередь
/// без отправки, строка — без ссылки `s:`; один раз. Журнал родителя работы субагента не видит,
/// очередь изменённых файлов — у родителя.
#[test]
fn fallback_from_agent_response() {
    let _g = serial();
    let p = Proj::new("fallback");
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/x.rs"), "fn x() {}\n").unwrap();
    // хуки внутри субагента a9 (Claude Code передаёт `agent_id`)
    let fail = bash_fail(
        &p,
        "p5",
        Some("a9"),
        "cargo build",
        "Exit code 101\nerror[E0425]: cannot find value `y` in this scope",
    );
    p.hook(DEAD, "post-tool", "claude", &fail, &[]);
    let missing = bash_fail(
        &p,
        "p5",
        Some("a9"),
        "ls nofile.txt",
        "Exit code 2\nls: cannot access 'nofile.txt': No such file or directory",
    );
    p.hook(DEAD, "post-tool", "claude", &missing, &[]);
    let mut write = p.ev(
        "PostToolUse",
        "p5",
        json!({"tool_name": "Write", "tool_use_id": "u2",
               "tool_input": {"file_path": p.repo.join("src/x.rs"), "content": "fn x() {}\n"},
               "tool_response": {"success": true}}),
    );
    write["agent_id"] = json!("a9");
    p.hook(DEAD, "post-tool", "claude", &write, &[]);
    let child = p.events("p5_a9");
    let kinds: Vec<&str> = child.iter().filter_map(|e| e["ev"].as_str()).collect();
    assert_eq!(
        kinds.iter().filter(|k| **k == "error").count(),
        1,
        "{child:?}"
    );
    assert!(
        child
            .iter()
            .any(|e| e["ev"] == "cmd" && e["exe"] == "ls" && e["trivial"] == true),
        "{child:?}"
    );
    assert!(
        child
            .iter()
            .any(|e| e["ev"] == "edit" && e["path"] == "src/x.rs"),
        "{child:?}"
    );
    assert!(p.events("p5").is_empty(), "{:?}", p.events("p5"));
    assert!(
        p.session_file("changed", "p5", ".jsonl").is_some(),
        "очередь изменённых файлов — у родителя"
    );
    // правка задачи субагентом — в журнал субагента и родителя (задача общая; иначе родителю —
    // ложное «задача устарела»); прочие записи памяти субагента — только в его журнал
    for (action, tid) in [("status", "u3"), ("append", "u4")] {
        let mut upd = p.ev(
            "PostToolUse",
            "p5",
            json!({"tool_name": "mcp__zeroaimemory__memory_update_entry", "tool_use_id": tid,
                   "tool_input": {"id": "k:01M8", "action": action, "rev": 1},
                   "tool_response": [{"type": "text", "text": "Обновлено k:01M8"}]}),
        );
        upd["agent_id"] = json!("a9");
        p.hook(DEAD, "post-tool", "claude", &upd, &[]);
    }
    let writes = |s: &str| -> Vec<String> {
        p.events(s)
            .iter()
            .filter(|e| e["ev"] == "memory_write")
            .map(|e| e["kind"].as_str().unwrap_or_default().to_string())
            .collect()
    };
    assert_eq!(writes("p5"), ["task"], "{:?}", p.events("p5"));
    assert_eq!(
        writes("p5_a9"),
        ["task", "update"],
        "{:?}",
        p.events("p5_a9")
    );
    // родитель: `Agent` завершился, итога `SubagentStop` нет
    let ev = agent_done(&p, "p5", "a9", "Почини сборку", "Сборка починена.");
    let c = context(&p.hook(DEAD, "post-tool", "claude", &ev, &[]));
    assert!(
        c.starts_with("ZeroAIMemory: итог субагента Plan («Почини сборку»)"),
        "{c}"
    );
    assert!(c.contains("изменены src/x.rs"), "{c}");
    assert!(c.contains("не вышло: `cargo`"), "{c}");
    assert!(!c.contains("`ls`") && !c.contains("memory_read s:"), "{c}");
    assert!(
        p.session_file("snapq", "p5_a9", ".json").is_some(),
        "снимок — в очереди"
    );
    let d = p.done("p5");
    assert_eq!(
        (d.len(), &d[0]["delivered"], &d[0]["key"]),
        (1, &json!(true), &json!("a9"))
    );
    assert!(context(&p.hook(DEAD, "post-tool", "claude", &ev, &[])).is_empty());
    // `Stop` родителя отправляет очередь снимка субагента: регистрация, затем `PUT` с итогом
    let (url, s) = stub();
    p.hook(
        &url,
        "checkpoint",
        "claude",
        &p.ev("Stop", "p5", json!({})),
        &[],
    );
    let calls = seen(&s);
    let put = calls
        .iter()
        .find(|(m, path, _)| m == "PUT" && path == "/api/v1/sessions/p5%3Aa9/snapshot")
        .unwrap_or_else(|| panic!("PUT: {calls:?}\n{}", p.log()));
    assert_eq!(put.2["data"]["subagent"]["source"], "post_tool", "{put:?}");
    assert!(
        calls
            .iter()
            .any(|(m, path, b)| m == "POST" && path == "/api/v1/sessions" && b["id"] == "p5:a9"),
        "{calls:?}"
    );
    // фоновый запуск — без запасного пути
    let mut bg = agent_done(&p, "p6", "b1", "Фон", "Запущен.");
    bg["tool_input"]["run_in_background"] = json!(true);
    bg["tool_response"]["status"] = json!("async_launched");
    assert!(context(&p.hook(DEAD, "post-tool", "claude", &bg, &[])).is_empty());
    assert!(p.done("p6").is_empty());
}

/// Тривиальные ошибки (M8.8): чтение несуществующего файла и поиск без совпадений не дают строки
/// петли и не пишут `error` в журнал; обычная ошибка трижды — строка петли.
#[test]
fn trivial_errors_no_loop_line() {
    let _g = serial();
    let p = Proj::new("trivial");
    const LOOP: &str = "ZeroAIMemory: эта ошибка повторяется";
    for _ in 0..3 {
        let o = p.hook(
            DEAD,
            "post-tool",
            "claude",
            &bash_fail(
                &p,
                "p7",
                None,
                "cat notes.md",
                "Exit code 1\ncat: notes.md: No such file or directory",
            ),
            &[],
        );
        assert!(!String::from_utf8_lossy(&o.stdout).contains(LOOP));
        let o = p.hook(
            DEAD,
            "post-tool",
            "claude",
            &bash_fail(&p, "p7", None, "cd src && grep -rn needle .", "Exit code 1"),
            &[],
        );
        assert!(!String::from_utf8_lossy(&o.stdout).contains(LOOP));
    }
    let ev = p.events("p7");
    assert!(
        ev.iter().all(|e| e["ev"] != "error"),
        "тривиальные — без error: {ev:?}"
    );
    assert_eq!(
        ev.iter()
            .filter(|e| e["ev"] == "cmd" && e["trivial"] == true)
            .count(),
        6,
        "{ev:?}"
    );
    let mut last = String::new();
    for i in 0..3 {
        let o = p.hook(
            DEAD,
            "post-tool",
            "claude",
            &bash_fail(
                &p,
                "p7",
                None,
                "npm run build",
                &format!("Error: boom at a.js:{i}:1"),
            ),
            &[],
        );
        last = String::from_utf8_lossy(&o.stdout).into_owned();
    }
    assert!(last.contains(LOOP), "{last}");
}

/// Журнал субагента Kimi Code `agent` сессии `parent` (`<KIMI_CODE_HOME>/sessions/…/agents/
/// <agent>/wire.jsonl`, рядом — журнал `main`): задача «Найди конфиг», чтение `src/c.rs` и итог.
fn kimi_sub_wire(kimi: &std::path::Path, parent: &str, agent: &str) {
    let sdir = kimi
        .join("sessions/wd_repo_000000000000")
        .join(parent)
        .join("agents");
    std::fs::create_dir_all(sdir.join("main")).unwrap();
    std::fs::write(
        sdir.join("main/wire.jsonl"),
        "{\"type\":\"metadata\",\"protocol_version\":\"1.5\"}\n",
    )
    .unwrap();
    std::fs::create_dir_all(sdir.join(agent)).unwrap();
    let ev = |event: Value| {
        json!({"type": "context.append_loop_event", "agentId": agent, "event": event,
               "time": 1_795_912_760_000u64})
        .to_string()
    };
    let prompt = json!({"type": "turn.prompt", "agentId": agent,
                        "input": [{"type": "text", "text": "Найди конфиг"}],
                        "origin": {"kind": "system_trigger"}, "time": 1_795_912_760_000u64});
    let lines = [
        r#"{"type":"metadata","protocol_version":"1.5"}"#.to_string(),
        prompt.to_string(),
        ev(
            json!({"type": "tool.call", "toolCallId": "k1", "name": "Read",
                  "args": {"path": "src/c.rs"}}),
        ),
        ev(json!({"type": "content.part", "stepUuid": "s2",
                  "part": {"type": "text", "text": "Конфиг — src/c.rs:7."}})),
    ];
    std::fs::write(sdir.join(agent).join("wire.jsonl"), lines.join("\n") + "\n").unwrap();
}

/// `PostToolUse` инструмента `Agent` у родителя Kimi Code 2.8: ответ — строка с заголовком
/// (`agent_id: …`), `[summary]` и подсказкой продолжения.
fn kimi_agent_done(p: &Proj, parent: &str, agent: &str) -> Value {
    let out = format!(
        "agent_id: {agent}\nactual_subagent_type: explore\nstatus: completed\n\
         stop_reason: completed\n\n[summary]\nКонфиг — src/c.rs:7.\n\n\
         resume_hint: Continue with Agent(resume=\"{agent}\", prompt=\"...\")."
    );
    p.ev(
        "PostToolUse",
        parent,
        json!({"tool_name": "Agent", "tool_call_id": "t9",
               "tool_input": {"description": "d", "subagent_type": "explore",
                              "prompt": "Найди конфиг"},
               "tool_output": out}),
    )
}

/// `UserPromptSubmit` Kimi Code (запрос — частями).
fn kimi_prompt(p: &Proj, parent: &str, text: &str) -> Value {
    p.ev(
        "UserPromptSubmit",
        parent,
        json!({"prompt": [{"type": "text", "text": text}], "is_steer": false}),
    )
}

/// Kimi Code 2.8: `SubagentStop` без `agent_id` и журнала (`agent_name`, `response`) — журнал
/// субагента — свежий `agents/<id>/wire.jsonl` сессии родителя, id — его каталог: снимок сессии
/// `<родитель>:agent-1` уходит на сервер, строки итога ждут в `subdone-*` невыданными и приходят
/// с запросом человека (`prompt`) один раз; `post-tool` родителя на `Agent` того же субагента
/// (ответ `agent_id: agent-1`) — ни второй записи, ни снимка запасного пути.
#[test]
fn kimi_subagent_stop_deferred() {
    let _g = serial();
    let p = Proj::new("kimi");
    let (url, seen_req) = stub();
    let kimi = p.home.join("kimi-home");
    kimi_sub_wire(&kimi, "pk1", "agent-1");
    let kimi_env = [("KIMI_CODE_HOME", kimi.to_str().unwrap())];
    // `pre-tool` родителя на `Agent`: задача и её заголовок (`description`, M8.8.3) — в очередь
    let pre = p.ev(
        "PreToolUse",
        "pk1",
        json!({"tool_name": "Agent", "tool_call_id": "t9",
               "tool_input": {"description": "Поиск конфига", "subagent_type": "explore",
                              "prompt": "Найди конфиг"}}),
    );
    p.hook(DEAD, "pre-tool", "kimi", &pre, &kimi_env);
    let stop = p.ev(
        "SubagentStop",
        "pk1",
        json!({"agent_name": "explore", "response": "Конфиг — src/c.rs:7."}),
    );
    let o = p.hook(&url, "subagent-stop", "kimi", &stop, &kimi_env);
    assert!(
        String::from_utf8_lossy(&o.stdout).trim().is_empty(),
        "{o:?}"
    );
    let reqs = seen(&seen_req);
    let put = reqs
        .iter()
        .find(|(m, path, _)| m == "PUT" && path == "/api/v1/sessions/pk1%3Aagent-1/snapshot")
        .unwrap_or_else(|| panic!("PUT: {reqs:?}\n{}", p.log()));
    assert_eq!(
        put.2["data"]["subagent"]["task"], "Найди конфиг",
        "{}",
        put.2
    );
    assert_eq!(put.2["data"]["subagent"]["result"], "Конфиг — src/c.rs:7.");
    assert_eq!(put.2["data"]["subagent"]["title"], "Поиск конфига");
    assert_eq!(put.2["data"]["subagent"]["files_read"], json!(["src/c.rs"]));
    assert_eq!(put.2["data"]["subagent"]["agent_type"], "explore");
    assert!(p.session_file("defer", "pk1", ".json").is_none());
    let d = p.done("pk1");
    assert_eq!(
        (d.len(), &d[0]["key"], &d[0]["delivered"]),
        (1, &json!("agent-1"), &json!(false)),
        "{d:?}"
    );
    // `post-tool` родителя на `Agent` того же субагента — без запасного пути и без вывода
    let o = p.hook(
        DEAD,
        "post-tool",
        "kimi",
        &kimi_agent_done(&p, "pk1", "agent-1"),
        &kimi_env,
    );
    assert!(String::from_utf8_lossy(&o.stdout).trim().is_empty());
    assert_eq!(p.done("pk1").len(), 1, "{:?}", p.done("pk1"));
    assert!(p.session_file("snapq", "pk1_agent-1", ".json").is_none());
    // строки итога — с запросом человека, один раз
    let o = p.hook(
        DEAD,
        "prompt",
        "kimi",
        &kimi_prompt(&p, "pk1", "Что нашёл субагент?"),
        &kimi_env,
    );
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        text.matches("итог субагента explore («Поиск конфига»)")
            .count(),
        1,
        "{text}"
    );
    // Kimi Code — без MCP: готовая команда `zam read` (M8.8.3)
    assert!(text.contains("zam read s:pk1:agent-1"), "{text}");
    assert_eq!(p.done("pk1")[0]["delivered"], true);
    let o = p.hook(
        DEAD,
        "prompt",
        "kimi",
        &kimi_prompt(&p, "pk1", "Ещё"),
        &kimi_env,
    );
    assert!(!String::from_utf8_lossy(&o.stdout).contains("итог субагента"));
}

/// Kimi Code 2.8 (живая проверка M8.8, i:01M8VD3JA6EKKAG2D7N7QBNC78): `SubagentStop` Kimi не
/// ждёт, и `post-tool` родителя на `Agent` успевает первым — запасной путь занимает ключ
/// `agent-1` из ответа (запись `fallback`, снимок в очереди, вывода нет); `SubagentStop` того же
/// субагента заменяет запись своим итогом (ссылка `s:`) и снимок в очереди — полным: один
/// ребёнок `<родитель>:agent-1`, одна строка с запросом.
#[test]
fn kimi_fallback_first_then_subagent_stop() {
    let _g = serial();
    let p = Proj::new("kimi-race");
    let kimi = p.home.join("kimi-home");
    kimi_sub_wire(&kimi, "pk2", "agent-1");
    let kimi_env = [("KIMI_CODE_HOME", kimi.to_str().unwrap())];
    let o = p.hook(
        DEAD,
        "post-tool",
        "kimi",
        &kimi_agent_done(&p, "pk2", "agent-1"),
        &kimi_env,
    );
    assert!(String::from_utf8_lossy(&o.stdout).trim().is_empty());
    let d = p.done("pk2");
    assert_eq!(
        (d.len(), &d[0]["key"], &d[0]["fallback"], &d[0]["delivered"]),
        (1, &json!("agent-1"), &json!(true), &json!(false)),
        "{d:?}"
    );
    assert!(
        p.session_file("snapq", "pk2_agent-1", ".json").is_some(),
        "снимок запасного пути — в очереди"
    );
    let (url, seen_req) = stub();
    let stop = p.ev(
        "SubagentStop",
        "pk2",
        json!({"agent_name": "explore", "response": "Конфиг — src/c.rs:7."}),
    );
    p.hook(&url, "subagent-stop", "kimi", &stop, &kimi_env);
    let reqs = seen(&seen_req);
    let puts: Vec<_> = reqs
        .iter()
        .filter(|(m, path, _)| m == "PUT" && path.ends_with("/snapshot"))
        .collect();
    assert_eq!(puts.len(), 1, "{puts:?}\n{}", p.log());
    assert_eq!(puts[0].1, "/api/v1/sessions/pk2%3Aagent-1/snapshot");
    assert_eq!(puts[0].2["data"]["subagent"]["source"], "subagent_stop");
    assert_eq!(
        puts[0].2["data"]["subagent"]["files_read"],
        json!(["src/c.rs"])
    );
    assert!(
        p.session_file("snapq", "pk2_agent-1", ".json").is_none(),
        "очередь — полный снимок, отправлен"
    );
    let d = p.done("pk2");
    assert_eq!(
        (d.len(), &d[0]["fallback"], &d[0]["delivered"]),
        (1, &json!(false), &json!(false)),
        "{d:?}"
    );
    let o = p.hook(
        DEAD,
        "prompt",
        "kimi",
        &kimi_prompt(&p, "pk2", "Что нашёл субагент?"),
        &kimi_env,
    );
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(text.matches("итог субагента").count(), 1, "{text}");
    assert!(text.contains("zam read s:pk2:agent-1"), "{text}");
}
