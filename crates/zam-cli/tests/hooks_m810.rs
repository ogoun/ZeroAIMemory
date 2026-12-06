//! Хуки M8.10 «Доводка после 0.0.33» (спецификация `docs/specs/2026-12-05-m8.10-after-0.0.33.md`)
//! против заглушки сервера (`common::stub_body`, как `hooks_m88.rs`).
//!
//! Задача 8 (§4.2, показ по факту доставки): Kimi Code просит подсказки к ошибке с `defer: true`
//! и хранит токен `defer_seen` в записи очереди; запись ушла с `prompt` — токен в подтверждениях
//! `cache/defer-ack-<сессия>.json`; следующий `/recall` сессии несёт их полем `ack`, ответ 2xx
//! снимает отправленное, сбой (5xx, сеть) — оставляет; больше 32 — старейшие отбрасываются со
//! строкой в `hooks.log` (Review Focus 5). Хук при этом не ждёт и не падает. Раунд правок 1:
//! повтор триггера через 30 вызовов у Kimi доходит до модели (решение контроллера,
//! i:01M94WDZ94EAWARGXMTZ8XDQD6); ссылки ответа `prompt` — в выданных, снятая фильтром запись
//! подтверждается; после сжатия подтверждения несёт пакет восстановления, а не `prompt` (review
//! T8 N1).
mod common;
use std::path::PathBuf;
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e10";
/// Адрес без сервера: сбой сети.
const DEAD: &str = "http://127.0.0.1:9";
/// Щедрый бюджет хука ради содержимого (занятая машина не превращает ответ в тишину).
const ROOMY: (&str, &str) = ("ZAM_TEST_HOOK_BUDGET_MS", "10000");
const RECALL: &str = "/api/v1/recall";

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
        let w = common::sandbox("m810", name);
        let repo = w.join("repo");
        let home = w.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"M810\"\n"),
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

    /// `zam hook <kind> --agent <agent>` со щедрым бюджетом; код 0.
    fn hook(&self, url: &str, kind: &str, agent: &str, ev: &Value) -> Output {
        let mut c = common::zam_cmd();
        c.env("ZAM_URL", url)
            .env("ZAM_TOKEN", "zam_test_token")
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env(zam_core::KIMI_HOME_ENV, self.home.join("kimi-home"))
            .current_dir(&self.repo)
            .env(ROOMY.0, ROOMY.1)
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
        let mut v = json!({"session_id": session, "cwd": self.repo, "hook_event_name": event});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    /// `PostToolUseFailure` команды `./deploy.sh` с текстом ошибки `msg` (у Kimi Code ошибка —
    /// объект `{name, message}`, у Claude Code — строка).
    fn failure(&self, agent: &str, session: &str, msg: &str) -> Value {
        let error = if agent == "kimi" {
            json!({"name": "ToolError", "message": msg})
        } else {
            json!(msg)
        };
        self.ev(
            "PostToolUseFailure",
            session,
            json!({"tool_name": "Bash", "tool_call_id": "t1",
                   "tool_input": {"command": "./deploy.sh"}, "error": error}),
        )
    }

    /// `UserPromptSubmit` Kimi Code (запрос — частями).
    fn prompt(&self, session: &str, text: &str) -> Value {
        self.ev(
            "UserPromptSubmit",
            session,
            json!({"prompt": [{"type": "text", "text": text}], "is_steer": false}),
        )
    }

    fn cache(&self) -> PathBuf {
        self.repo.join(".zeroaimemory/cache")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.repo.join(".zeroaimemory/logs/hooks.log")).unwrap_or_default()
    }

    /// Файл кэша сессии `<prefix>-<id>-<8 hex><suffix>`.
    fn session_file(&self, prefix: &str, id: &str, suffix: &str) -> Option<PathBuf> {
        let start = format!("{prefix}-{id}-");
        std::fs::read_dir(self.cache())
            .ok()?
            .flatten()
            .find_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let rest = n.strip_prefix(&start)?.strip_suffix(suffix)?;
                (rest.len() == 8 && rest.chars().all(|c| c.is_ascii_hexdigit())).then(|| e.path())
            })
    }

    /// Очередь отложенного вывода сессии (нет файла — пусто).
    fn queue(&self, id: &str) -> Vec<Value> {
        self.session_file("defer", id, ".json")
            .map(|f| serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap())
            .unwrap_or_default()
    }

    /// Подтверждения показа сессии (нет файла — `None`).
    fn acks(&self, id: &str) -> Option<Vec<String>> {
        self.session_file("defer-ack", id, ".json")
            .map(|f| serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap())
    }
}

/// Ссылка `i:<ULID>` с номером `n`.
fn rf(n: usize) -> String {
    format!("i:01M9{n:022}")
}

/// Подсказка к ошибке заглушки: `n` — номер запроса `/recall`.
fn hint(n: usize) -> String {
    format!(
        "ZeroAIMemory: эта ошибка уже разбиралась: Квазар {n} [gotcha·th] {}",
        rf(n)
    )
}

/// Заглушка: `/recall` `post_tool` — подсказка [`hint`] (с `defer: true` — и токен
/// `defer_seen` `tok-<n>`), прочие события — `prompt_status` с пустым ответом; прочие пути —
/// `200 {}`.
fn stub(prompt_status: u16) -> (String, common::Seen) {
    common::stub_body(Arc::new(move |_: &str, path: &str, n: usize, b: &Value| {
        if path != RECALL {
            return (200, "{}".to_string(), Duration::ZERO);
        }
        if b["event"] == "post_tool" {
            let mut v = json!({"text": hint(n), "items": [{"id": rf(n), "kind": "insight"}],
                               "warnings": []});
            if b["defer"] == true {
                v["defer_seen"] = json!(format!("tok-{n}"));
            }
            return (200, v.to_string(), Duration::ZERO);
        }
        let v = json!({"text": "", "items": [], "warnings": []});
        (prompt_status, v.to_string(), Duration::ZERO)
    }))
}

/// Тела запросов `/recall` события `event` по порядку.
fn recalls(s: &common::Seen, event: &str) -> Vec<Value> {
    s.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, b)| m == "POST" && p == RECALL && b["event"] == event)
        .map(|(_, _, b)| b.clone())
        .collect()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Kimi Code: `post-tool` на ошибку шлёт `defer: true` (подтверждений ещё нет — без `ack`), вывод
/// — в очередь записью `error` с предметом `Bash:<сигнатура>` и токеном `defer_seen`; Claude Code
/// `defer` не шлёт.
#[test]
fn kimi_post_tool_sends_defer_and_keeps_token() {
    let _g = serial();
    let p = Proj::new("defer");
    let (url, seen) = stub(200);
    let o = p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
    );
    assert_eq!(stdout(&o).trim(), "", "PostToolUse* у Kimi — без ответа");
    let r = recalls(&seen, "post_tool");
    assert_eq!(r.len(), 1, "{r:?}\n{}", p.log());
    assert_eq!(r[0]["defer"], true, "{}", r[0]);
    assert!(r[0].get("ack").is_none(), "{}", r[0]);
    let q = p.queue("k1");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["class"], "error", "{}", q[0]);
    assert_eq!(q[0]["ack"], "tok-0", "{}", q[0]);
    assert_eq!(q[0]["text"], hint(0), "{}", q[0]);
    assert!(
        q[0]["subject"]
            .as_str()
            .is_some_and(|s| s.starts_with("Bash:") && s.len() > "Bash:".len()),
        "{}",
        q[0]
    );
    assert!(p.acks("k1").is_none(), "до выдачи — не подтверждено");
    // Claude Code — показ при выдаче, как раньше
    p.hook(
        &url,
        "post-tool",
        "claude",
        &p.failure("claude", "c1", "quasar failed"),
    );
    let r = recalls(&seen, "post_tool");
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r[1].get("defer").is_none(), "{}", r[1]);
}

/// Запись ушла с `prompt` — токен из очереди переходит в подтверждения; запрос `prompt` не
/// прошёл (сеть) — подтверждение ждёт в файле.
#[test]
fn prompt_delivery_moves_token_to_ack() {
    let _g = serial();
    let p = Proj::new("deliver");
    let (url, _) = stub(200);
    p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
    );
    let o = p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Почини деплой"));
    assert!(stdout(&o).contains(&hint(0)), "{}", stdout(&o));
    assert!(p.queue("k1").is_empty(), "выданное снято с очереди");
    assert_eq!(p.acks("k1"), Some(vec!["tok-0".to_string()]));
}

/// Следующий `/recall` сессии (любое событие) несёт подтверждения полем `ack`; ответ 2xx
/// снимает отправленное.
#[test]
fn next_recall_carries_ack_and_clears_on_2xx() {
    let _g = serial();
    let p = Proj::new("clear");
    let (url, seen) = stub(200);
    p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
    );
    p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Почини деплой"));
    assert_eq!(p.acks("k1"), Some(vec!["tok-0".to_string()]));
    // `post-tool` другой ошибки: подтверждение — в его запросе, 2xx — файл снят
    p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "nebula broken"),
    );
    let r = recalls(&seen, "post_tool");
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!(r[1]["ack"], json!(["tok-0"]), "{}", r[1]);
    assert_eq!(r[1]["defer"], true);
    assert!(p.acks("k1").is_none(), "2xx — подтверждения сняты");
    // `prompt` выдаёт новую подсказку, её токен уходит этим же запросом и снимается
    let o = p.hook(&url, "prompt", "kimi", &p.prompt("k1", "Ещё"));
    assert!(stdout(&o).contains(&hint(1)), "{}", stdout(&o));
    let r = recalls(&seen, "prompt");
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0]["ack"], json!(["tok-1"]), "{}", r[0]);
    assert!(p.acks("k1").is_none());
    assert!(p.queue("k1").is_empty());
}

/// Review Focus 5: `/recall` с `ack` не прошёл (5xx, сеть) — файл подтверждений сохранён и уходит
/// со следующим запросом; больше 32 — старейшие отброшены со строкой в `hooks.log`; хук выдаёт
/// подсказки и кончается с кодом 0.
#[test]
fn ack_file_kept_on_failure_capped_32() {
    let _g = serial();
    let p = Proj::new("cap");
    let (url, seen) = stub(500);
    p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
    );
    // 32 подтверждения уже ждут: файл рядом с очередью (та же часть имени сессии)
    let queue = p.session_file("defer", "k1", ".json").unwrap();
    let name = queue.file_name().unwrap().to_string_lossy().into_owned();
    let ack = queue.with_file_name(name.replacen("defer-", "defer-ack-", 1));
    let old: Vec<String> = (0..32).map(|i| format!("old-{i}")).collect();
    std::fs::write(&ack, serde_json::to_string(&old).unwrap()).unwrap();
    // выдача добавляет 33-е — старейшее отброшено; `prompt` получил 500 — файл тот же
    let o = p.hook(&url, "prompt", "kimi", &p.prompt("k1", "Почини деплой"));
    assert!(stdout(&o).contains(&hint(0)), "{}", stdout(&o));
    let mut want: Vec<String> = old[1..].to_vec();
    want.push("tok-0".into());
    let r = recalls(&seen, "prompt");
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0]["ack"], json!(want), "{}", r[0]);
    assert_eq!(p.acks("k1"), Some(want.clone()), "5xx — подтверждения ждут");
    assert!(
        p.log()
            .contains("подтверждения показа: больше 32 — старейшие отброшены: 1"),
        "{}",
        p.log()
    );
    // сбой сети — тоже ждут
    p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Ещё"));
    assert_eq!(p.acks("k1"), Some(want.clone()));
    // сервер ответил — сняты
    let (ok_url, ok_seen) = stub(200);
    p.hook(&ok_url, "prompt", "kimi", &p.prompt("k1", "Снова"));
    assert_eq!(recalls(&ok_seen, "prompt")[0]["ack"], json!(want));
    assert!(p.acks("k1").is_none());
}

/// Кэш триггеров вручную: `command_regex` `^git push --force` записи `entry` (сервер `server`).
fn write_triggers(p: &Proj, server: &str, entry: &str) {
    let c = json!({
        "etag": "e1", "fetched_at": "2026-12-06T00:00:00Z", "server": server, "solution": G,
        "triggers": [{"id": "t1", "entry_id": entry, "type": "command_regex",
                      "pattern": "^git push --force", "tools": null, "title": "Не форсить main",
                      "insight_kind": "gotcha", "certainty": "theorem", "space": "knowledge"}],
    });
    std::fs::create_dir_all(p.cache()).unwrap();
    std::fs::write(p.cache().join("triggers.json"), c.to_string()).unwrap();
}

/// `PreToolUse` Kimi Code: команда `cmd`.
fn shell(p: &Proj, session: &str, cmd: &str) -> Value {
    p.ev(
        "PreToolUse",
        session,
        json!({"tool_name": "Bash", "tool_call_id": "t1", "tool_input": {"command": cmd}}),
    )
}

/// Решение контроллера M8.10 (i:01M94WDZ94EAWARGXMTZ8XDQD6, review T8 Important 2): у Kimi
/// напоминание о триггере через 30 вызовов `pre-tool` (M8.7 §4.3) доходит до модели, хотя
/// ссылка уже выдана в сессии (фильтр §4.1); до срока повтора строки нет.
#[test]
fn kimi_trigger_repeat_after_30_calls_delivered() {
    let _g = serial();
    let p = Proj::new("repeat");
    let entry = rf(7)[2..].to_string();
    let line = format!("ZeroAIMemory: Не форсить main [gotcha·th] {}", rf(7));
    write_triggers(&p, DEAD, &entry);
    p.hook(
        DEAD,
        "pre-tool",
        "kimi",
        &shell(&p, "k1", "git push --force"),
    );
    assert_eq!(p.queue("k1").len(), 1, "{}", p.log());
    let o = p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Дальше"));
    assert!(stdout(&o).contains(&line), "{}", stdout(&o));
    // до срока повтора — строки нет: показ уже отмечен
    p.hook(
        DEAD,
        "pre-tool",
        "kimi",
        &shell(&p, "k1", "git push --force"),
    );
    assert!(p.queue("k1").is_empty(), "{:?}", p.queue("k1"));
    for _ in 0..28 {
        p.hook(DEAD, "pre-tool", "kimi", &shell(&p, "k1", "ls"));
    }
    // 31-й вызов: с прошлого показа 30 вызовов — повтор, ссылка забыта, строка выдаётся снова
    p.hook(
        DEAD,
        "pre-tool",
        "kimi",
        &shell(&p, "k1", "git push --force"),
    );
    assert_eq!(p.queue("k1").len(), 1, "{}", p.log());
    let o = p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Ещё"));
    assert!(
        stdout(&o).contains(&line),
        "повтор M8.7 §4.3: {}",
        stdout(&o)
    );
    assert!(p.queue("k1").is_empty());
}

/// Заглушка review T8: `/recall` `prompt` — подсказка со ссылкой [`rf`]`(5)`, `post_tool` —
/// подсказка к ошибке с той же ссылкой (с `defer: true` — и токен `tok-p`), прочие события —
/// пустой ответ; прочие пути — `200 {}`.
fn stub_same_ref() -> (String, common::Seen) {
    common::stub_body(Arc::new(|_: &str, path: &str, _: usize, b: &Value| {
        if path != RECALL {
            return (200, "{}".to_string(), Duration::ZERO);
        }
        let text = if b["event"] == "post_tool" {
            format!(
                "ZeroAIMemory: эта ошибка уже разбиралась: Квазар [gotcha·th] {}",
                rf(5)
            )
        } else if b["event"] == "prompt" {
            format!("ZeroAIMemory: Квазар коварен [gotcha·th] {}", rf(5))
        } else {
            String::new()
        };
        let mut v = json!({"text": text, "items": [], "warnings": []});
        if b["defer"] == true {
            v["defer_seen"] = json!("tok-p");
        }
        (200, v.to_string(), Duration::ZERO)
    }))
}

/// Review T8 Minor 2 и Minor 1: ссылка из ответа самого `prompt` — в выданных сессии; подсказка
/// к ошибке с той же ссылкой из очереди не повторяется, но её токен уходит в подтверждения: цель
/// агент уже видел.
#[test]
fn prompt_output_ids_suppress_queue_and_ack_filtered() {
    let _g = serial();
    let p = Proj::new("prompt-ids");
    let (url, _) = stub_same_ref();
    let o = p.hook(
        &url,
        "prompt",
        "kimi",
        &p.prompt("k1", "Расскажи про квазар"),
    );
    assert!(stdout(&o).contains(&rf(5)), "{}", stdout(&o));
    let ids = p
        .session_file("defer-ids", "k1", ".json")
        .map(|f| std::fs::read_to_string(f).unwrap())
        .unwrap_or_default();
    assert!(ids.contains(&rf(5)), "{ids}\n{}", p.log());
    p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
    );
    let q = p.queue("k1");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["ack"], "tok-p", "{}", q[0]);
    let o = p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Дальше"));
    assert!(
        !stdout(&o).contains("эта ошибка уже разбиралась"),
        "{}",
        stdout(&o)
    );
    assert!(
        p.queue("k1").is_empty(),
        "снятая фильтром запись — с очереди"
    );
    assert_eq!(p.acks("k1"), Some(vec!["tok-p".to_string()]));
}

/// Review T8 N1: после сжатия `prompt` шлёт пакет восстановления и подсказки запроса
/// параллельно — подтверждения подсказок, выданных до сжатия, несёт пакет восстановления (сервер
/// пишет их в эпоху до сжатия), `/recall(prompt)` — без `ack`. Пакет восстановления выключен —
/// метка сжатия снимается тем же `prompt`, подтверждения уходят с ним.
#[test]
fn recovery_carries_ack_after_compact() {
    let _g = serial();
    let p = Proj::new("recovery-ack");
    let (url, seen) = stub(200);
    let compact = || {
        // сжатие посреди хода: метка ставится без сети
        p.hook(
            DEAD,
            "checkpoint",
            "kimi",
            &p.ev("PostCompact", "k1", json!({"trigger": "auto"})),
        );
        assert!(
            p.session_file("kcompact", "k1", ".json").is_some(),
            "{}",
            p.log()
        );
    };
    p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
    );
    p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Почини деплой"));
    assert_eq!(p.acks("k1"), Some(vec!["tok-0".to_string()]));
    compact();
    p.hook(&url, "prompt", "kimi", &p.prompt("k1", "Продолжай"));
    let rec = recalls(&seen, "recovery");
    assert_eq!(rec.len(), 1, "{rec:?}\n{}", p.log());
    assert_eq!(rec[0]["ack"], json!(["tok-0"]), "{}", rec[0]);
    let r = recalls(&seen, "prompt");
    assert_eq!(r.len(), 1, "{r:?}");
    assert!(r[0].get("ack").is_none(), "{}", r[0]);
    assert!(p.acks("k1").is_none());
    assert!(p.session_file("kcompact", "k1", ".json").is_none());
    // пакет восстановления выключен: метка снимается, подтверждения несёт `/recall(prompt)`
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\nrecovery = false\n",
    )
    .unwrap();
    p.hook(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "nebula failed"),
    );
    p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Дальше"));
    // до второй ошибки — три `/recall`: post_tool, recovery, prompt
    assert_eq!(p.acks("k1"), Some(vec!["tok-3".to_string()]), "{}", p.log());
    compact();
    p.hook(&url, "prompt", "kimi", &p.prompt("k1", "Ещё"));
    assert_eq!(recalls(&seen, "recovery").len(), 1, "{}", p.log());
    let r = recalls(&seen, "prompt");
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!(r[1]["ack"], json!(["tok-3"]), "{}", r[1]);
    assert!(p.acks("k1").is_none());
    assert!(p.session_file("kcompact", "k1", ".json").is_none());
}
