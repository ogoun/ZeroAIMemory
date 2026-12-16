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
//!
//! Задача 9 (§4.3, Kimi ≥ порога): порог подменяет `ZAM_TEST_KIMI_INJECT_MIN` (до живой проверки
//! в сборке его нет), версию — готовый кэш `~/.zeroaimemory/kimi-version.json` с ключом
//! бинарника-заглушки `<KIMI_CODE_HOME>/bin/kimi[.exe]`; решение о доставке закрепляет старт
//! сессии ([`start_inject`]). Подсказки — в короткий результат инструмента (`updatedToolOutput`),
//! дайджест старта — полем `additionalContext` с учётом его ссылок; Kimi 2.8.1, версия
//! «неизвестно» и `ZAM_KIMI_INJECT=0` — как после задачи 8 без доставки (F13).
//!
//! Задача 11а (§7 п. 6, живость по процессу агента): настоящие процессы (подмена списка процессов
//! дочернему `zam` недоступна, F5) — агента среди предков `zam` нет, привязка ложится на родителя,
//! живой процесс теста; агентом он считается по отладочной подмене `ZAM_TEST_BINDING_AGENT=parent`;
//! процесса нет — заведомо свободный pid.
//!
//! Release: подмены `ZAM_TEST_KIMI_INJECT_MIN`, `ZAM_TEST_BINDING_AGENT` с
//! `ZAM_TEST_LOCAL_COLLECT_MS` и `ZAM_TEST_PANIC_AFTER_EMIT` читает только отладочная сборка
//! (ловушка i:01M9B4J4VCEEYA2K7ENREM9Q12) — тесты на них, в том числе через константы `MIN_290`,
//! `INJECT` и `INJECT_OFF`, в release пропускаются (`ignore`, решения контроллера M9.1
//! i:01M9B9NHQNEW1TA1QJ4S1EHP6Z, i:01M9BM7MK4EZHS44K8J039758T); щедрый бюджет `ROOMY` — не опора.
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
        self.hook_env(url, kind, agent, ev, &[])
    }

    /// [`Proj::hook`] с переменными `envs`.
    fn hook_env(
        &self,
        url: &str,
        kind: &str,
        agent: &str,
        ev: &Value,
        envs: &[(&str, &str)],
    ) -> Output {
        let mut c = common::zam_cmd();
        c.envs(envs.iter().copied())
            .env("ZAM_URL", url)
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

// ---------- Задача 9 (§4.3): Kimi ≥ порога — подсказки с результатом инструмента ----------

/// Порог доставки в отладочной сборке (`KIMI_INJECT_MIN` до живой проверки — `None`).
const MIN_290: (&str, &str) = ("ZAM_TEST_KIMI_INJECT_MIN", "2.9.0");
/// Kimi ≥ порога: подмена порога 2.9.0.
const INJECT: &[(&str, &str)] = &[MIN_290];
/// Порог 2.9.0 и `ZAM_KIMI_INJECT=0`.
const INJECT_OFF: &[(&str, &str)] = &[MIN_290, ("ZAM_KIMI_INJECT", "0")];

/// Бинарник-заглушка `<kimi_home>/bin/kimi[.exe]` и готовый кэш его версии `version` с его ключом
/// (путь, размер, mtime): проба `kimi --version` не нужна; `None` — без кэша («неизвестно»).
fn kimi_version(p: &Proj, version: Option<&str>) -> PathBuf {
    let exe = p
        .home
        .join("kimi-home")
        .join("bin")
        .join(format!("kimi{}", std::env::consts::EXE_SUFFIX));
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"not a real kimi").unwrap();
    let cache = p.home.join(".zeroaimemory/kimi-version.json");
    if let Some(v) = version {
        let m = std::fs::metadata(&exe).unwrap();
        let mtime = m
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let c = json!({"exe": exe, "size": m.len(), "mtime": mtime, "version": v,
                       "checked_at": 1});
        std::fs::write(&cache, c.to_string()).unwrap();
    }
    cache
}

/// `PostToolUse` Kimi Code (успех) инструмента `tool` с результатом `output`.
fn ok_ev(p: &Proj, session: &str, tool: &str, input: Value, output: Value) -> Value {
    p.ev(
        "PostToolUse",
        session,
        json!({"tool_name": tool, "tool_call_id": "t9", "tool_input": input,
               "tool_output": output}),
    )
}

/// Короткий успешный `Bash` с результатом `output`.
fn bash_ok(p: &Proj, session: &str, output: &str) -> Value {
    ok_ev(p, session, "Bash", json!({"command": "ls"}), json!(output))
}

/// `updatedToolOutput` вывода `post-tool` (вывод — ровно одна строка JSON нужной формы).
fn updated(o: &Output) -> String {
    let s = stdout(o);
    assert!(s.ends_with('\n') && s.matches('\n').count() == 1, "{s:?}");
    let v: Value = serde_json::from_str(&s).unwrap();
    let h = v["hookSpecificOutput"]
        .as_object()
        .expect("hookSpecificOutput");
    assert_eq!(h.len(), 2, "{v}");
    assert_eq!(h["hookEventName"], "PostToolUse", "{v}");
    h["updatedToolOutput"].as_str().unwrap().to_string()
}

/// Ссылка `n:<ULID>` правила дайджеста заглушки.
fn digest_ref() -> String {
    format!("n:01M9{:022}", 99)
}

/// Дайджест старта заглушки [`stub_start`].
fn digest() -> String {
    format!(
        "## Память проекта\nZeroAIMemory: правило проекта [rule·ax] {}",
        digest_ref()
    )
}

/// Заглушка с дайджестом: `/recall` `session_start` — [`digest`], `post_tool` — [`hint`]`(n)` (с
/// `defer: true` — и токен `tok-<n>`), прочие события — пустой ответ; прочие пути — `200 {}`.
fn stub_start() -> (String, common::Seen) {
    common::stub_body(Arc::new(|_: &str, path: &str, n: usize, b: &Value| {
        if path != RECALL {
            return (200, "{}".to_string(), Duration::ZERO);
        }
        let mut v = json!({"text": "", "items": [], "warnings": []});
        if b["event"] == "session_start" {
            v["text"] = json!(digest());
        } else if b["event"] == "post_tool" {
            v = json!({"text": hint(n), "items": [{"id": rf(n), "kind": "insight"}],
                       "warnings": []});
            if b["defer"] == true {
                v["defer_seen"] = json!(format!("tok-{n}"));
            }
        }
        (200, v.to_string(), Duration::ZERO)
    }))
}

/// `SessionStart` Kimi Code с `source`.
fn start_ev(p: &Proj, session: &str, source: &str) -> Value {
    p.ev(
        "SessionStart",
        session,
        json!({"source": source, "model": "k3", "profile": "agent"}),
    )
}

/// Строки `hooks.log` с текстом `needle`.
fn log_count(p: &Proj, needle: &str) -> usize {
    p.log().lines().filter(|l| l.contains(needle)).count()
}

/// Старт сессии `session` у Kimi ≥ порога: решение о доставке закрепляется за сессией (без него
/// `post-tool` не вставляет, review T9 Minor 4), дайджест [`stub_start`] — сразу. У заглушки
/// старта свой счётчик запросов: номера подсказок прочих заглушек не сдвигаются. Вызывать до
/// [`write_triggers`] и [`write_refs`]: старт обновляет их кэши с сервера.
fn start_inject(p: &Proj, session: &str) {
    let (url, _) = stub_start();
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(p, session, "startup"),
        INJECT,
    );
    assert!(stdout(&o).contains("additionalContext"), "{}", p.log());
}

/// §4.3: Kimi ≥ порога — короткий результат инструмента (`PostToolUse` успеха) несёт очередь
/// сессии в `updatedToolOutput` (прежний вывод, пустая строка, подсказки) по ценности: ошибка
/// раньше триггера, хотя триггер в очереди раньше; `pre-tool` и `PostToolUseFailure` — по-прежнему
/// в очередь. Выданное снято с очереди, токен ошибки — в подтверждениях, учёт `pre-tool` — по
/// выдаче; следующий запрос его не повторяет; вставлять нечего — результат не трогается.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn kimi_inject_short_output() {
    let _g = serial();
    let p = Proj::new("inject-short");
    let cache = kimi_version(&p, Some("2.9.0"));
    let before = std::fs::read_to_string(&cache).unwrap();
    start_inject(&p, "k1");
    let (url, _) = stub(200);
    let line = format!("ZeroAIMemory: Не форсить main [gotcha·th] {}", rf(7));
    write_triggers(&p, DEAD, &rf(7)[2..]);
    let o = p.hook_env(
        DEAD,
        "pre-tool",
        "kimi",
        &shell(&p, "k1", "git push --force"),
        INJECT,
    );
    assert_eq!(stdout(&o), "", "pre-tool — в очередь");
    let o = p.hook_env(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
        INJECT,
    );
    assert_eq!(stdout(&o), "", "PostToolUseFailure — в очередь");
    let q = p.queue("k1");
    assert_eq!(q.len(), 2, "{q:?}\n{}", p.log());
    assert!(p.session_file("tokens", "k1", ".jsonl").is_none());
    let o = p.hook_env(
        DEAD,
        "post-tool",
        "kimi",
        &bash_ok(&p, "k1", "ok\n"),
        INJECT,
    );
    assert_eq!(
        updated(&o),
        format!("ok\n\n\n{}\n\n{line}", hint(0)),
        "{}",
        p.log()
    );
    assert!(p.queue("k1").is_empty(), "{:?}", p.queue("k1"));
    assert_eq!(p.acks("k1"), Some(vec!["tok-0".to_string()]));
    let tokens =
        std::fs::read_to_string(p.session_file("tokens", "k1", ".jsonl").unwrap()).unwrap();
    assert!(tokens.contains(r#""e":"pre_tool""#), "{tokens}");
    let ids = std::fs::read_to_string(p.session_file("defer-ids", "k1", ".json").unwrap()).unwrap();
    assert!(ids.contains(&rf(0)) && ids.contains(&rf(7)), "{ids}");
    // следующий запрос выданное не повторяет
    let o = p.hook_env(DEAD, "prompt", "kimi", &p.prompt("k1", "Дальше"), INJECT);
    assert!(
        !stdout(&o).contains(&hint(0)) && !stdout(&o).contains(&line),
        "{}",
        stdout(&o)
    );
    // вставлять нечего — результат не трогается
    let o = p.hook_env(DEAD, "post-tool", "kimi", &bash_ok(&p, "k1", "ok"), INJECT);
    assert_eq!(stdout(&o), "");
    // прочие хуки кэш версии не пробуют и не переписывают
    assert_eq!(std::fs::read_to_string(&cache).unwrap(), before);
}

/// §4.3: `tool_output` ровно 2000 единиц UTF-16 (мог быть обрезан Kimi) и длиннее — результат не
/// трогается, очередь ждёт; 1999 единиц — вставка. Единицы UTF-16, а не символы и не байты:
/// эмодзи — пара суррогатов, кириллица — одна единица и два байта.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn utf16_exactly_2000_untouched() {
    let _g = serial();
    let p = Proj::new("inject-2000");
    kimi_version(&p, Some("2.9.0"));
    start_inject(&p, "k1");
    let (url, _) = stub(200);
    p.hook_env(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
        INJECT,
    );
    // 2000 единиц: 1500 символов, 4000 байт
    let exact = format!("{}{}", "😀".repeat(500), "я".repeat(1000));
    assert_eq!(exact.encode_utf16().count(), 2000);
    // 2001 единица: 2000 символов
    let over = format!("{}😀", "a".repeat(1999));
    assert_eq!(over.chars().count(), 2000);
    for out in [&exact, &over, &"я".repeat(2000)] {
        let o = p.hook_env(DEAD, "post-tool", "kimi", &bash_ok(&p, "k1", out), INJECT);
        assert_eq!(stdout(&o), "", "{}", out.encode_utf16().count());
        assert_eq!(p.queue("k1").len(), 1, "очередь ждёт");
    }
    // 1999 единиц: 3998 байт
    let short = format!("{}{}", "😀".repeat(500), "я".repeat(999));
    assert_eq!(short.encode_utf16().count(), 1999);
    let o = p.hook_env(
        DEAD,
        "post-tool",
        "kimi",
        &bash_ok(&p, "k1", &short),
        INJECT,
    );
    assert_eq!(updated(&o), format!("{short}\n\n{}", hint(0)));
    assert!(p.queue("k1").is_empty());
}

/// Индекс `file-refs.json`: `src/pool.rs` — ловушка со ссылкой `pool`, `src/b.rs` — ловушка
/// [`rf`]`(9)`.
fn write_refs(p: &Proj, server: &str, pool: &str) {
    let c = json!({
        "etag": "f1", "fetched_at": "2026-12-06T00:00:00Z", "server": server, "solution": G,
        "refs": [
            {"path": "src/pool.rs", "items": [
                {"id": pool, "kind": "gotcha", "title": "Пул течёт", "state": "ok"}]},
            {"path": "src/b.rs", "items": [
                {"id": rf(9), "kind": "gotcha", "title": "Б хрупкий", "state": "ok"}]},
        ],
    });
    std::fs::create_dir_all(p.cache()).unwrap();
    std::fs::write(p.cache().join("file-refs.json"), c.to_string()).unwrap();
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/pool.rs"), "fn pool() {}\n").unwrap();
    std::fs::write(p.repo.join("src/b.rs"), "fn b() {}\n").unwrap();
}

/// `Read` Kimi Code файла `path` с результатом `output`.
fn read_ok(p: &Proj, session: &str, path: &str, output: &str) -> Value {
    ok_ev(p, session, "Read", json!({"path": path}), json!(output))
}

/// §4.3: длинный результат — свой вывод `post-tool` (знание о файле) в очередь, результат не
/// трогается; следующий короткий результат несёт свой вывод первым, затем очередь по ценности
/// (ошибка, затем знание о файле), без обрезки и без повторов.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn long_output_queued_next_short_delivers() {
    let _g = serial();
    let p = Proj::new("inject-long");
    kimi_version(&p, Some("2.9.0"));
    start_inject(&p, "k1");
    write_refs(&p, DEAD, &rf(8));
    let (url, _) = stub(200);
    p.hook_env(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
        INJECT,
    );
    let long = "x".repeat(3000);
    let o = p.hook_env(
        DEAD,
        "post-tool",
        "kimi",
        &read_ok(&p, "k1", "src/pool.rs", &long),
        INJECT,
    );
    assert_eq!(stdout(&o), "", "длинный результат не трогается");
    let q = p.queue("k1");
    assert_eq!(q.len(), 2, "{q:?}\n{}", p.log());
    let pool = q
        .iter()
        .find(|i| i["class"] == "file")
        .expect("знание о файле — в очереди");
    assert_eq!(pool["subject"], "src/pool.rs", "{pool}");
    let pool = pool["text"].as_str().unwrap().to_string();
    assert!(pool.contains(&rf(8)), "{pool}");
    let o = p.hook_env(
        DEAD,
        "post-tool",
        "kimi",
        &read_ok(&p, "k1", "src/b.rs", "fn b() {}\n"),
        INJECT,
    );
    let text = updated(&o);
    let own = format!(
        "ZeroAIMemory: о файле src/b.rs в памяти: Б хрупкий [gotcha] {}",
        rf(9)
    );
    assert_eq!(
        text,
        format!("fn b() {{}}\n\n\n{own}\n\n{}\n\n{pool}", hint(0)),
        "{}",
        p.log()
    );
    assert!(p.queue("k1").is_empty(), "{:?}", p.queue("k1"));
    // учёт своего вывода — по выдаче (оба знания о файле — локальный вывод `post-tool`)
    let tokens =
        std::fs::read_to_string(p.session_file("tokens", "k1", ".jsonl").unwrap()).unwrap();
    assert_eq!(
        tokens.matches(r#""e":"post_tool_local""#).count(),
        2,
        "{tokens}"
    );
}

/// §4.3: при Kimi ≥ порога `PostToolUseFailure` — в очередь (Kimi его не ждёт), и с ожидаемым
/// кодом (`grep` с кодом 1 — исход, а не сбой): результат не переписывается; подсказка уходит со
/// следующим коротким результатом.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn post_tool_failure_queued() {
    let _g = serial();
    let p = Proj::new("inject-failure");
    kimi_version(&p, Some("2.9.0"));
    start_inject(&p, "k1");
    let (url, seen) = stub(200);
    let o = p.hook_env(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
        INJECT,
    );
    assert_eq!(stdout(&o), "");
    let q = p.queue("k1");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(
        (q[0]["class"].as_str(), q[0]["ack"].as_str()),
        (Some("error"), Some("tok-0"))
    );
    assert_eq!(recalls(&seen, "post_tool")[0]["defer"], true);
    // ожидаемый код у `PostToolUseFailure` (с результатом в событии) — тоже без вставки
    let grep = p.ev(
        "PostToolUseFailure",
        "k1",
        json!({"tool_name": "Bash", "tool_call_id": "t3",
               "tool_input": {"command": "grep zzz notes.txt"},
               "tool_output": "", "error": {"name": "ToolError", "message": "Exit code 1"}}),
    );
    let o = p.hook_env(DEAD, "post-tool", "kimi", &grep, INJECT);
    assert_eq!(stdout(&o), "");
    assert_eq!(p.queue("k1").len(), 1);
    let o = p.hook_env(
        DEAD,
        "post-tool",
        "kimi",
        &bash_ok(&p, "k1", "done"),
        INJECT,
    );
    assert_eq!(updated(&o), format!("done\n\n{}", hint(0)));
    assert!(p.queue("k1").is_empty());
}

/// Сценарий Kimi Code одной сессии: старт, `pre-tool` с триггером, ошибка, короткий успех,
/// запрос; выводы хуков по порядку и тела `/recall` (`session_start`, `prompt`).
fn scenario(p: &Proj, envs: &[(&str, &str)]) -> (Vec<String>, Vec<Value>) {
    let (url, seen) = stub_start();
    let mut outs = Vec::new();
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(p, "k1", "startup"),
        envs,
    );
    outs.push(stdout(&o));
    write_triggers(p, DEAD, &rf(7)[2..]);
    let o = p.hook_env(
        DEAD,
        "pre-tool",
        "kimi",
        &shell(p, "k1", "git push --force"),
        envs,
    );
    outs.push(stdout(&o));
    let o = p.hook_env(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
        envs,
    );
    outs.push(stdout(&o));
    let o = p.hook_env(DEAD, "post-tool", "kimi", &bash_ok(p, "k1", "ok"), envs);
    outs.push(stdout(&o));
    let o = p.hook_env(
        &url,
        "prompt",
        "kimi",
        &p.prompt("k1", "Почини деплой"),
        envs,
    );
    outs.push(stdout(&o));
    let mut bodies = recalls(&seen, "session_start");
    bodies.extend(recalls(&seen, "prompt"));
    (outs, bodies)
}

/// §4.3, F13: Kimi 2.8.1 и версия «неизвестно» (нет кэша) при пороге 2.9.0 — вывод байт в байт
/// как у Kimi ≥ порога с `ZAM_KIMI_INJECT=0` (как после задачи 8 без доставки): старт, `pre-tool`,
/// ошибка и успех молчат, всё приходит с запросом — дайджест первым; старт оставляет место ответу
/// запроса — `output_limit` ровно 7500 − 1500: журнала изменений в проекте нет, места строки
/// буфера тоже (M8.10 §17.6в п. 3).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn kimi_281_unchanged() {
    let _g = serial();
    let base = Proj::new("inject-281-off");
    kimi_version(&base, Some("2.9.0"));
    let (want, want_bodies) = scenario(&base, INJECT_OFF);
    assert_eq!(&want[..4], ["", "", "", ""], "{want:?}\n{}", base.log());
    let text = &want[4];
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("нет «{needle}»: {text}"))
    };
    let line = format!("ZeroAIMemory: Не форсить main [gotcha·th] {}", rf(7));
    assert!(
        at(&digest_ref()) < at(&line) && at(&line) < at(&hint(1)),
        "{text}"
    );
    let room = reserved_note(6000, &want_bodies[0]["output_limit"]["max"]);
    assert_eq!(room, 0, "{}", want_bodies[0]);
    assert_eq!(
        log_count(&base, "Kimi 2.9.0: подсказки — со следующим запросом"),
        1
    );
    for (name, version) in [("inject-281", Some("2.8.1")), ("inject-unknown", None)] {
        let p = Proj::new(name);
        kimi_version(&p, version);
        let (got, bodies) = scenario(&p, INJECT);
        assert_eq!(got, want, "{name}\n{}", p.log());
        assert_eq!(bodies.len(), want_bodies.len(), "{name}");
        for (b, w) in bodies.iter().zip(&want_bodies) {
            assert_eq!(b["output_limit"], w["output_limit"], "{name}");
        }
        let ver = version.unwrap_or("(версия неизвестна)");
        assert_eq!(
            log_count(
                &p,
                &format!("Kimi {ver}: подсказки — со следующим запросом")
            ),
            1,
            "{}",
            p.log()
        );
    }
}

/// §4.3: Kimi ≥ порога — дайджест старта сразу полем `additionalContext` (JSON), без очереди и без
/// места ответу первого запроса (`output_limit` старта — ровно весь канал: журнала изменений в
/// проекте нет, места строки буфера тоже, M8.10 §17.6в п. 3); запрос дайджест не несёт и отдаёт
/// весь канал своему ответу; строка решения в `hooks.log` — раз за сессию (и при `resume`); кэш
/// версии не переписан (ключ совпал — без пробы).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn session_start_additional_context() {
    let _g = serial();
    let p = Proj::new("inject-start");
    let cache = kimi_version(&p, Some("2.9.0"));
    let before = std::fs::read_to_string(&cache).unwrap();
    let (url, seen) = stub_start();
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k1", "startup"),
        INJECT,
    );
    let s = stdout(&o);
    assert!(s.ends_with('\n') && s.matches('\n').count() == 1, "{s:?}");
    let v: Value = serde_json::from_str(&s).unwrap();
    let h = v["hookSpecificOutput"].as_object().unwrap();
    assert_eq!(h.len(), 2, "{v}");
    assert_eq!(h["hookEventName"], "SessionStart");
    let ctx = h["additionalContext"].as_str().unwrap();
    assert!(ctx.contains(&digest()), "{ctx}");
    assert!(
        p.queue("k1").is_empty(),
        "дайджест не в очереди: {:?}",
        p.queue("k1")
    );
    // ссылки дайджеста — в выданных (§4.1, review T9 Important 1)
    let ids = p
        .session_file("defer-ids", "k1", ".json")
        .expect("defer-ids");
    let ids = std::fs::read_to_string(ids).unwrap();
    assert!(ids.contains(&digest_ref()), "{ids}");
    let b = recalls(&seen, "session_start");
    assert_eq!(b[0]["output_limit"]["unit"], "bytes", "{}", b[0]);
    // журнала изменений нет — места строки буфера нет: предел — весь канал (M8.10 §17.6в п. 3)
    let room = reserved_note(output_max_codex(), &b[0]["output_limit"]["max"]);
    assert_eq!(room, 0, "{}", b[0]);
    let o = p.hook_env(
        &url,
        "prompt",
        "kimi",
        &p.prompt("k1", "Почини деплой"),
        INJECT,
    );
    assert!(!stdout(&o).contains(&digest_ref()), "{}", stdout(&o));
    let r = recalls(&seen, "prompt");
    assert_eq!(
        r[0]["output_limit"],
        json!({"unit": "bytes", "max": 7500}),
        "{}",
        r[0]
    );
    // повторный старт той же сессии — снова `additionalContext`, строка журнала — одна
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k1", "resume"),
        INJECT,
    );
    assert!(stdout(&o).contains("additionalContext"), "{}", stdout(&o));
    assert_eq!(
        log_count(&p, "Kimi 2.9.0: подсказки — с результатом инструмента"),
        1,
        "{}",
        p.log()
    );
    assert_eq!(std::fs::read_to_string(&cache).unwrap(), before);
}

/// Review T9 Important 1 (§4.1 «по id»): дайджест, выданный сразу (`additionalContext`), учтён
/// как дайджест из очереди — прежний дайджест очереди (старт без доставки: Kimi до обновления,
/// `ZAM_KIMI_INJECT=0`) снят, его ссылки — в выданных: знание о файле с той же ссылкой вставка не
/// повторяет (подсказка к ошибке — выдаётся), `prompt` старый дайджест не выдаёт.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn inject_start_remembers_digest_ids() {
    let _g = serial();
    let p = Proj::new("inject-start-ids");
    kimi_version(&p, Some("2.9.0"));
    let (url, _) = stub_start();
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k1", "startup"),
        INJECT_OFF,
    );
    assert_eq!(stdout(&o), "");
    let q = p.queue("k1");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["class"], "digest");
    // старт с доставкой: дайджест — сразу, прежний снят с очереди, его ссылка — в выданных
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k1", "resume"),
        INJECT,
    );
    assert!(stdout(&o).contains(&digest_ref()), "{}", stdout(&o));
    assert!(p.queue("k1").is_empty(), "{:?}", p.queue("k1"));
    let ids = p
        .session_file("defer-ids", "k1", ".json")
        .expect("defer-ids");
    let ids = std::fs::read_to_string(ids).unwrap();
    assert!(ids.contains(&digest_ref()), "{ids}");
    // знание о `src/pool.rs` — со ссылкой дайджеста
    write_refs(&p, DEAD, &digest_ref());
    p.hook_env(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
        INJECT,
    );
    let q = p.queue("k1");
    assert_eq!(q.len(), 1, "{q:?}");
    let err = q[0]["text"].as_str().unwrap().to_string();
    let o = p.hook_env(
        DEAD,
        "post-tool",
        "kimi",
        &read_ok(&p, "k1", "src/pool.rs", "fn pool() {}\n"),
        INJECT,
    );
    assert_eq!(
        updated(&o),
        format!("fn pool() {{}}\n\n\n{err}"),
        "{}",
        p.log()
    );
    assert!(p.queue("k1").is_empty(), "{:?}", p.queue("k1"));
    let o = p.hook_env(DEAD, "prompt", "kimi", &p.prompt("k1", "Дальше"), INJECT);
    assert!(!stdout(&o).contains(&digest_ref()), "{}", stdout(&o));
}

/// §4.3: `ZAM_KIMI_INJECT=0` (и `off`) у Kimi ≥ порога — как у 2.8.1: дайджест и подсказки — в
/// очередь, результат инструмента не трогается; в `hooks.log` — «со следующим запросом».
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn kimi_inject_env_off() {
    let _g = serial();
    let p = Proj::new("inject-env-off");
    kimi_version(&p, Some("2.9.0"));
    let (url, _) = stub_start();
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k1", "startup"),
        INJECT_OFF,
    );
    assert_eq!(stdout(&o), "");
    let q = p.queue("k1");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["class"], "digest");
    p.hook_env(
        &url,
        "post-tool",
        "kimi",
        &p.failure("kimi", "k1", "quasar failed"),
        INJECT_OFF,
    );
    for off in ["0", "off"] {
        let o = p.hook_env(
            DEAD,
            "post-tool",
            "kimi",
            &bash_ok(&p, "k1", "ok"),
            &[MIN_290, ("ZAM_KIMI_INJECT", off)],
        );
        assert_eq!(stdout(&o), "", "{off}");
    }
    assert_eq!(p.queue("k1").len(), 2);
    assert_eq!(
        log_count(&p, "Kimi 2.9.0: подсказки — со следующим запросом"),
        1,
        "{}",
        p.log()
    );
    assert_eq!(log_count(&p, "с результатом инструмента"), 0);
}

// ---------- Задача 11а (§7 п. 6): живость сессии по процессу агента ----------

/// §7 п. 6: `session-start` несёт `local_sessions` — живость сессий проекта по процессам этой
/// машины. Агент — процесс теста (`ZAM_TEST_BINDING_AGENT=parent`): привязка `s-live` с его
/// временем создания, именем и меткой среды (копия под другим именем файла — файл процесса теста
/// перезапишут следующие старты). Старт без агента в цепочке (своего процесса агента нет):
/// `s-live` — `live`; привязка на заведомо свободный pid — `gone`; привязка без новых полей
/// (клиент до 0.0.35) и своя сессия — не в списках. Старт с тем же процессом агента — ключ своего
/// процесса явный (без ожидания своей привязки, рецензия T11а, Important 1): процесс ведёт уже
/// новую сессию — `s-live` ни в один список. Срок сбора — с запасом на занятую машину.
#[cfg(any(windows, target_os = "linux"))]
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn session_start_sends_local_live_and_gone() {
    let _g = serial();
    let p = Proj::new("local-live");
    let (url, seen) = stub_start();
    let start = |session: &str| p.ev("SessionStart", session, json!({"source": "startup"}));
    let collect = ("ZAM_TEST_LOCAL_COLLECT_MS", "5000");
    let agent = ("ZAM_TEST_BINDING_AGENT", "parent");
    p.hook_env(
        &url,
        "session-start",
        "claude",
        &start("s-live"),
        &[collect, agent],
    );
    let me = p.cache().join(format!("agent-{}.json", std::process::id()));
    let text = std::fs::read_to_string(&me).unwrap();
    let b: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(b["session_id"], "s-live", "{b}");
    assert_eq!(b["agent_pid"], std::process::id(), "{b}");
    assert!(b["agent_started_at"].as_u64().is_some(), "{b}");
    assert!(
        b["agent_exe"].as_str().is_some_and(|s| !s.is_empty()),
        "{b}"
    );
    let host = b["agent_host"]
        .as_str()
        .unwrap_or_else(|| panic!("{b}"))
        .to_string();
    #[cfg(target_os = "linux")]
    assert!(b["agent_start_ticks"].as_u64().is_some(), "{b}");
    std::fs::write(p.cache().join("agent-4000000002.json"), &text).unwrap();
    // процесса нет: pid `u32::MAX - 1` не бывает (Windows — pid кратны 4, Linux — больше
    // `pid_max`)
    let gone = json!({"session_id": "s-gone", "agent_pid": u32::MAX - 1,
                      "started_at": "2026-12-06T00:00:00Z", "agent_started_at": 1000,
                      "agent_exe": "zam", "agent_host": host});
    std::fs::write(p.cache().join("agent-4000000003.json"), gone.to_string()).unwrap();
    // привязка клиента до 0.0.35 на живой процесс — без времени создания и имени
    let old = json!({"session_id": "s-old", "agent_pid": std::process::id(),
                     "started_at": "2026-12-06T00:00:00Z"});
    std::fs::write(p.cache().join("agent-4000000001.json"), old.to_string()).unwrap();
    let local = |session: &str| {
        let bodies = recalls(&seen, "session_start");
        let own = bodies
            .iter()
            .find(|b| b["session_id"] == session)
            .unwrap_or_else(|| panic!("{session}: {bodies:?}\n{}", p.log()));
        own["local_sessions"].clone()
    };
    // агента в цепочке нет: своего процесса агента нет, `s-live` — текущая сессия процесса теста
    p.hook_env(
        &url,
        "session-start",
        "claude",
        &start("s-own"),
        &[collect, ("ZAM_TEST_BINDING_AGENT", "none")],
    );
    assert_eq!(
        local("s-own"),
        json!({"live": ["s-live"], "gone": ["s-gone"]}),
        "{}",
        p.log()
    );
    // тот же процесс агента ведёт новую сессию — `s-live` ни в один список
    p.hook_env(
        &url,
        "session-start",
        "claude",
        &start("s-next"),
        &[collect, agent],
    );
    assert_eq!(
        local("s-next"),
        json!({"live": [], "gone": ["s-gone"]}),
        "{}",
        p.log()
    );
}

// ---------- Задача 12 (§11): итог обновления `zam` в выводе старта ----------

/// Последняя строка дайджеста заглушки [`stub_exact`]: по ней видно, что хвост не обрезан.
const DIGEST_END: &str = "КОНЕЦ ДАЙДЖЕСТА";

/// Текст ровно `max` байт UTF-8: заголовок, строки-заполнители и последняя строка
/// [`DIGEST_END`].
fn exact_text(max: usize) -> String {
    let end = format!("\n{DIGEST_END}");
    let mut s = String::from("## Память проекта");
    let left = |s: &String| max - s.len() - end.len();
    while left(&s) > 82 {
        s.push('\n');
        s.push_str(&"x".repeat(80));
    }
    match left(&s) {
        0 => {}
        1 => s.push('y'),
        n => {
            s.push('\n');
            s.push_str(&"y".repeat(n - 1));
        }
    }
    s.push_str(&end);
    assert_eq!(s.len(), max);
    s
}

/// Заглушка: `/recall` `session_start` — дайджест ровно в `output_limit.max` байт
/// ([`exact_text`]; сервер укладывает текст в предел), прочие события — пустой ответ.
fn stub_exact() -> (String, common::Seen) {
    common::stub_body(Arc::new(|_: &str, path: &str, _: usize, b: &Value| {
        let mut v = json!({"text": "", "items": [], "warnings": []});
        if path == RECALL && b["event"] == "session_start" {
            let max = b["output_limit"]["max"].as_u64().unwrap() as usize;
            v["text"] = json!(exact_text(max));
        }
        (200, v.to_string(), Duration::ZERO)
    }))
}

impl Proj {
    /// `~/.zeroaimemory/update.json`.
    fn update_record(&self) -> PathBuf {
        self.home.join(".zeroaimemory/update.json")
    }

    /// Итог фонового обновления `zam`, ещё не показанный человеку (`reported: false`), с полями
    /// `extra` поверх.
    fn write_update(&self, ok: bool, extra: Value) {
        let mut r = json!({"from": "0.0.33", "to": "0.0.35", "at": "2026-12-06T00:00:00Z",
                           "ok": ok, "error": if ok { Value::Null } else { json!("что-то иное") },
                           "reported": false});
        for (k, x) in extra.as_object().unwrap() {
            r[k] = x.clone();
        }
        std::fs::write(self.update_record(), r.to_string()).unwrap();
    }

    /// Поле `reported` итога обновления.
    fn update_reported(&self) -> Option<bool> {
        let text = std::fs::read_to_string(self.update_record()).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["reported"].as_bool()
    }
}

/// `additionalContext` вывода старта (одна строка JSON).
fn start_context(o: &Output) -> String {
    let v: Value = serde_json::from_str(stdout(o).trim())
        .unwrap_or_else(|e| panic!("не JSON ({e}): {}", stdout(o)));
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// M8.10 §11, D55: итог обновления `zam` и строка подъёма сроков читаются до тела `/recall`, их
/// место вычтено из `output_limit`: сервер, уложивший дайджест ровно в предел, не теряет хвост —
/// без страховочной обрезки клиента. Codex: итог первой строкой, затем строка подъёма срока
/// `SessionStart` (5 с в `.codex/hooks.json`, как `hooks_m87.rs`); Kimi Code ≥ порога (дайджест
/// сразу полем `additionalContext`) — итог первой строкой; Claude Code — итог в `systemMessage`,
/// места в контексте не занимает. Итог отмечен показанным после вывода. Журнала изменений в
/// проекте нет — места строки буфера нет (M8.10 §17.6в п. 3): предел — ровно канал минус известные
/// строки, невычтенная строка видна (точность D55, рецензия T13а, Minor 1).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn session_start_pending_note_within_output_limit() {
    let _g = serial();
    let note = "ZeroAIMemory: zam обновлён до 0.0.35";
    let cut = "подсказки ZeroAIMemory обрезаны";
    let starts = |seen: &common::Seen| recalls(seen, "session_start");

    // Codex: итог и строка подъёма сроков
    let p = Proj::new("note-limit-codex");
    std::fs::create_dir_all(p.repo.join(".codex")).unwrap();
    std::fs::write(
        p.repo.join(".codex/hooks.json"),
        json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command",
            "command": "zam hook session-start --agent codex", "timeout": 5}]}]}})
        .to_string(),
    )
    .unwrap();
    p.write_update(true, json!({}));
    let (url, seen) = stub_exact();
    let ev = p.ev("SessionStart", "c1", json!({"source": "startup"}));
    let o = p.hook(&url, "session-start", "codex", &ev);
    let ctx = start_context(&o);
    let lines: Vec<&str> = ctx.lines().collect();
    assert_eq!(lines[0], note, "{ctx}");
    assert!(
        common::is_raised_line(lines[1], ".codex/hooks.json", "codex-hooks.json."),
        "{ctx}"
    );
    assert_eq!(lines[2], "## Память проекта", "{ctx}");
    assert!(ctx.ends_with(&format!("\n{DIGEST_END}")), "{ctx}");
    assert!(!ctx.contains(cut), "{ctx}");
    let b = starts(&seen);
    let room = note_room(&b[0]["output_limit"]["max"], &[note, lines[1]]);
    assert_eq!(room, 0, "{}", b[0]);
    assert_eq!(
        ctx.len(),
        output_max_codex(),
        "канал занят ровно: итог, строка подъёма и дайджест"
    );
    assert!(!p.log().contains("обрезан клиентом"), "{}", p.log());
    assert_eq!(p.update_reported(), Some(true));

    // Kimi Code ≥ порога: итог — первой строкой `additionalContext`
    let p = Proj::new("note-limit-kimi");
    kimi_version(&p, Some("2.9.0"));
    p.write_update(false, json!({"class": "server"}));
    let (url, seen) = stub_exact();
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k1", "startup"),
        INJECT,
    );
    let ctx = start_context(&o);
    let kimi_note = "ZeroAIMemory: не удалось обновить zam до 0.0.35 (сервер) — zam update";
    assert!(
        ctx.starts_with(&format!("{kimi_note}\n## Память проекта\n")),
        "{ctx}"
    );
    assert!(ctx.ends_with(&format!("\n{DIGEST_END}")), "{ctx}");
    assert!(!ctx.contains(cut), "{ctx}");
    let b = starts(&seen);
    let room = note_room(&b[0]["output_limit"]["max"], &[kimi_note]);
    assert_eq!(room, 0, "{}", b[0]);
    assert!(!p.log().contains("обрезан клиентом"), "{}", p.log());
    assert_eq!(p.update_reported(), Some(true));

    // Claude Code: итог — в `systemMessage`, предел канала — весь
    let p = Proj::new("note-limit-claude");
    p.write_update(true, json!({}));
    let (url, seen) = stub_exact();
    let ev = p.ev("SessionStart", "a1", json!({"source": "startup"}));
    let o = p.hook(&url, "session-start", "claude", &ev);
    let v: Value = serde_json::from_str(stdout(&o).trim()).unwrap();
    assert_eq!(v["systemMessage"], note, "{v}");
    let b = starts(&seen);
    assert_eq!(b[0]["output_limit"]["unit"], "chars", "{}", b[0]);
    let room = reserved_note(9000, &b[0]["output_limit"]["max"]);
    assert_eq!(room, 0, "{}", b[0]);
    assert!(start_context(&o).ends_with(DIGEST_END));
    assert_eq!(p.update_reported(), Some(true));
}

/// Предел канала Codex и Kimi Code, байт (`output::CODEX_MAX_BYTES`).
fn output_max_codex() -> usize {
    7500
}

/// M8.10 §11, D50 и D59: Kimi Code без доставки сразу — итог обновления (класс «версия» — из поля
/// `class`, текст причины его не задаёт) уходит первой строкой дайджеста в очередь сессии;
/// отметка «показан» — после записи в очередь; следующий запрос выдаёт строку агенту, следующий
/// старт — уже без неё. Старт без сессии (вывод некуда записать) итог не отмечает.
#[test]
fn kimi_update_note_via_queue() {
    let _g = serial();
    let p = Proj::new("kimi-update-note");
    let (url, _) = stub_start();
    let line = "ZeroAIMemory: не удалось обновить zam до 0.0.35 (версия) — zam update";
    p.write_update(false, json!({"class": "version"}));
    // без сессии — вывод некуда записать: не отмечен
    let ev = json!({"cwd": p.repo, "hook_event_name": "SessionStart", "source": "startup"});
    let o = p.hook(&url, "session-start", "kimi", &ev);
    assert_eq!(stdout(&o), "");
    assert_eq!(p.update_reported(), Some(false), "{}", p.log());
    // старт сессии — дайджест с итогом в очередь, итог отмечен
    let o = p.hook(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k1", "startup"),
    );
    assert_eq!(stdout(&o), "", "дайджест — в очередь");
    let q = p.queue("k1");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["class"], "digest");
    assert_eq!(
        q[0]["text"].as_str().unwrap(),
        format!("{line}\n{}", digest()),
        "{q:?}"
    );
    assert_eq!(p.update_reported(), Some(true), "{}", p.log());
    // следующий запрос выдаёт строку агенту
    let o = p.hook(DEAD, "prompt", "kimi", &p.prompt("k1", "Дальше"));
    assert!(stdout(&o).contains(line), "{}", stdout(&o));
    // следующий старт — без строки
    p.hook(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k2", "startup"),
    );
    let q = p.queue("k2");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["text"].as_str().unwrap(), digest(), "{q:?}");
}

/// Правка рецензии T12 (Minor 2): паника действия «после вывода» (тестовая подмена
/// `ZAM_TEST_PANIC_AFTER_EMIT` отладочной сборки) — код выхода хука 0 (проверяет `hook_env`),
/// вывод записан целиком (JSON с текстом старта без сервера), в `hooks.log` — строка паники, и
/// следующее действие выполнено.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn after_emit_panic_keeps_exit_0() {
    let _g = serial();
    let p = Proj::new("emit-panic");
    let ev = p.ev("SessionStart", "e1", json!({"source": "startup"}));
    let o = p.hook_env(
        DEAD,
        "session-start",
        "claude",
        &ev,
        &[("ZAM_TEST_PANIC_AFTER_EMIT", "1")],
    );
    assert!(!start_context(&o).is_empty(), "{}", stdout(&o));
    let log = p.log();
    assert!(
        log.contains("паника после вывода: проверка: паника после вывода"),
        "{log}"
    );
    assert!(log.contains("после паники"), "{log}");
}

// ---------- Задача 13а (§17.3): свои строки старта в пределе канала ----------

/// Строка срока препроцессинга: срок закреплён за сессией, в файлах агента уже новый
/// (`agent_timeout::STALE_NEXT_LINE`).
const PRE_NEXT: &str = "ZeroAIMemory: препроцессинг включён, но срок хука запроса у агента старый в \
                        этой сессии — новый срок уже в файлах агента и действует со следующей \
                        сессии; пока — обычные подсказки.";
/// Строка срока препроцессинга: срок старый или неизвестен (`agent_timeout::STALE_LINE`).
const PRE_STALE: &str = "ZeroAIMemory: препроцессинг включён, но срок хука запроса у агента старый \
                         — обновите хуки: `zam init` (с новой сессии агента); пока — обычные \
                         подсказки.";
/// Начало строки буфера изменений заглушки [`stub_exact_changes`] (25 записей без меток).
const CHANGES_25: &str = "ZeroAIMemory: в буфере изменений 25 записей changelog, ещё не в \
                          CHANGELOG.md (записей не меньше 20)";

/// [`stub_exact`] с буфером изменений решения: записей `changelog` — 25 (строка буфера —
/// «записей не меньше 20»: песочница без git), выпусков нет.
fn stub_exact_changes() -> (String, common::Seen) {
    let entries = format!("/api/v1/spaces/{G}/entries?");
    common::stub_body(Arc::new(move |_: &str, path: &str, _: usize, b: &Value| {
        let mut v = json!({"text": "", "items": [], "warnings": []});
        if path == RECALL && b["event"] == "session_start" {
            let max = b["output_limit"]["max"].as_u64().unwrap() as usize;
            v["text"] = json!(exact_text(max));
        } else if path.starts_with(&entries) && path.contains("kind=changelog") {
            let items: Vec<Value> = (0..25)
                .map(|i| {
                    json!({"id": format!("01M9C{i:021}"), "kind": "changelog",
                           "status": "active", "title": format!("Изменение {i}"),
                           "created_at": format!("2026-12-06T00:00:{i:02}Z"),
                           "deleted_at": null, "data": {"kind": "fix"}})
                })
                .collect();
            v = json!({"items": items, "next_cursor": null});
        }
        (200, v.to_string(), Duration::ZERO)
    }))
}

impl Proj {
    /// Кэш настроек сервера с включённым препроцессингом запроса (`hooks.preprocess`, срок 5 с):
    /// строка срока препроцессинга известна до `/recall`.
    fn write_preprocess_on(&self, url: &str) {
        std::fs::create_dir_all(self.cache()).unwrap();
        std::fs::write(
            self.cache().join("hooks.json"),
            json!({"fetched_at": "2026-12-06T00:00:00Z", "server": url, "hooks": {},
                   "preprocess": {"on": true, "budget_ms": 5000}})
            .to_string(),
        )
        .unwrap();
    }

    /// `CHANGELOG.md` в корне проекта (без меток записей).
    fn write_changelog(&self) {
        std::fs::write(
            self.repo.join("CHANGELOG.md"),
            "# Журнал изменений\n\n## [Unreleased]\n",
        )
        .unwrap();
    }
}

/// Эталон места строки буфера изменений наибольшей формы с разделителем
/// (`changes::note::reserve`) в единицах агента `agent`: старт новой сессии проекта с решением и
/// `CHANGELOG.md` без прочих строк — предел канала минус `output_limit.max` (около 359 байт у
/// Codex и Kimi Code — у них байты, одно место; около 271 символа у Claude Code). Тесты сверяют
/// место строки с ним на равенство: потеря вычета любой строки старта (D55) видна (рецензия T13а,
/// Minor 1: диапазон 300..=400 её прятал), а текст строки буфера тестам не нужен.
fn note_room_ref(agent: &str) -> usize {
    static BYTES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    static CHARS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let (cell, full, agent) = if agent == "claude" {
        (&CHARS, 9000, "claude")
    } else {
        (&BYTES, output_max_codex(), "codex")
    };
    *cell.get_or_init(|| {
        let p = Proj::new(&format!("note-room-ref-{agent}"));
        p.write_changelog();
        let (url, seen) = stub_exact();
        let ev = p.ev("SessionStart", "ref-1", json!({"source": "startup"}));
        p.hook(&url, "session-start", agent, &ev);
        let b = recalls(&seen, "session_start");
        let room = reserved_note(full, &b[0]["output_limit"]["max"]);
        assert!(room > 0, "эталон без места строки буфера: {}", b[0]);
        room
    })
}

/// Место строки буфера изменений в `output_limit` старта: предел `full` без неё минус `max` тела
/// `/recall`.
fn reserved_note(full: usize, max: &Value) -> usize {
    full - max.as_u64().unwrap() as usize
}

/// Место строки буфера изменений в `output_limit`: предел канала минус известные строки
/// `known` (каждая с разделителем) минус `max` тела `/recall`.
fn note_room(max: &Value, known: &[&str]) -> usize {
    let lines: usize = known.iter().map(|l| l.len() + 1).sum();
    reserved_note(output_max_codex() - lines, max)
}

/// M8.10 §17.3: Codex — итог обновления `zam`, строка подъёма сроков (`SessionStart` 5 с и
/// `UserPromptSubmit` 2 с в `.codex/hooks.json`), строка срока препроцессинга (кэш настроек:
/// включён, срок 5 с не вмещается в закреплённые 2 с) и строка буфера изменений (25 записей,
/// `CHANGELOG.md` в корне) стоят перед дайджестом сервера, уложенным ровно в `output_limit.max`:
/// их место вычтено заранее — вывод ≤ 7500 байт, хвост дайджеста цел, страховка не сработала.
#[test]
fn codex_start_lines_within_7500() {
    let _g = serial();
    let note = "ZeroAIMemory: zam обновлён до 0.0.35";
    let cut = "подсказки ZeroAIMemory обрезаны";
    let p = Proj::new("start-lines-codex");
    std::fs::create_dir_all(p.repo.join(".codex")).unwrap();
    std::fs::write(
        p.repo.join(".codex/hooks.json"),
        json!({"hooks": {
            "SessionStart": [{"hooks": [{"type": "command",
                "command": "zam hook session-start --agent codex", "timeout": 5}]}],
            "UserPromptSubmit": [{"hooks": [{"type": "command",
                "command": "zam hook prompt --agent codex", "timeout": 2}]}]}})
        .to_string(),
    )
    .unwrap();
    p.write_update(true, json!({}));
    p.write_changelog();
    let (url, seen) = stub_exact_changes();
    p.write_preprocess_on(&url);
    let ev = p.ev("SessionStart", "c13", json!({"source": "startup"}));
    let o = p.hook(&url, "session-start", "codex", &ev);
    let ctx = start_context(&o);
    let lines: Vec<&str> = ctx.lines().collect();
    assert_eq!(lines[0], note, "{ctx}");
    assert!(
        common::is_raised_line(lines[1], ".codex/hooks.json", "codex-hooks.json."),
        "{ctx}"
    );
    assert_eq!(lines[2], PRE_NEXT, "{ctx}");
    assert!(lines[3].starts_with(CHANGES_25), "{ctx}");
    assert_eq!(lines[4], "## Память проекта", "{ctx}");
    assert!(ctx.ends_with(&format!("\n{DIGEST_END}")), "{ctx}");
    assert!(!ctx.contains(cut), "{ctx}");
    assert!(ctx.len() <= output_max_codex(), "{}", ctx.len());
    // предел `/recall`: известные строки и место строки буфера наибольшей формы (эталон)
    let b = recalls(&seen, "session_start");
    let room = note_room(&b[0]["output_limit"]["max"], &[note, lines[1], PRE_NEXT]);
    assert_eq!(room, note_room_ref("codex"), "{}", b[0]);
    assert!(lines[3].len() <= room, "{}", lines[3]);
    let log = p.log();
    assert!(!log.contains("обрезан"), "{log}");
}

/// M8.10 §17.3: Kimi Code ≥ порога (дайджест сразу полем `additionalContext`, без места подсказкам
/// первого запроса) — итог обновления, строка срока препроцессинга (срок хука запроса неизвестен:
/// файла хуков Kimi нет) и строка буфера изменений перед дайджестом, уложенным ровно в предел, —
/// вывод в пределе 7500 байт, хвост цел, страховка не сработала.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn kimi_start_lines_within_limit() {
    let _g = serial();
    let note = "ZeroAIMemory: zam обновлён до 0.0.35";
    let p = Proj::new("start-lines-kimi");
    kimi_version(&p, Some("2.9.0"));
    p.write_update(true, json!({}));
    p.write_changelog();
    let (url, seen) = stub_exact_changes();
    p.write_preprocess_on(&url);
    let o = p.hook_env(
        &url,
        "session-start",
        "kimi",
        &start_ev(&p, "k13", "startup"),
        INJECT,
    );
    let ctx = start_context(&o);
    let lines: Vec<&str> = ctx.lines().collect();
    assert_eq!(lines[0], note, "{ctx}");
    assert_eq!(lines[1], PRE_STALE, "{ctx}");
    assert!(lines[2].starts_with(CHANGES_25), "{ctx}");
    assert_eq!(lines[3], "## Память проекта", "{ctx}");
    assert!(ctx.ends_with(&format!("\n{DIGEST_END}")), "{ctx}");
    assert!(!ctx.contains("подсказки ZeroAIMemory обрезаны"), "{ctx}");
    assert!(ctx.len() <= output_max_codex(), "{}", ctx.len());
    let b = recalls(&seen, "session_start");
    let room = note_room(&b[0]["output_limit"]["max"], &[note, PRE_STALE]);
    assert_eq!(room, note_room_ref("kimi"), "{}", b[0]);
    assert!(!p.log().contains("обрезан"), "{}", p.log());
}

/// M8.10 §17.3: место строки буфера изменений вычитается, только если строка возможна — старт
/// новой сессии (`startup`, `clear`) проекта с решением и журналом изменений (`CHANGELOG.md` в
/// корне; без журнала строки нет — M8.10 §17.6в п. 3); на `compact`/`resume` и без решения предел
/// — весь канал.
#[test]
fn start_reserve_note_only_when_possible() {
    let _g = serial();
    let max = |p: &Proj, session: &str, source: &str| -> Value {
        let (url, seen) = stub_exact();
        let ev = p.ev("SessionStart", session, json!({"source": source}));
        p.hook(&url, "session-start", "codex", &ev);
        let b = recalls(&seen, "session_start");
        b[0]["output_limit"]["max"].clone()
    };
    let p = Proj::new("reserve-note");
    assert_eq!(
        max(&p, "r1", "startup"),
        output_max_codex(),
        "без CHANGELOG.md"
    );
    p.write_changelog();
    let room = reserved_note(output_max_codex(), &max(&p, "r2", "startup"));
    assert_eq!(room, note_room_ref("codex"));
    assert_eq!(
        reserved_note(output_max_codex(), &max(&p, "r3", "clear")),
        room,
        "clear"
    );
    for (session, source) in [("r4", "compact"), ("r5", "resume")] {
        assert_eq!(max(&p, session, source), output_max_codex(), "{source}");
    }
    // без решения проекта строки нет — и места под неё
    std::fs::remove_file(p.repo.join(".zeroaimemory/solution.toml")).unwrap();
    assert_eq!(max(&p, "r6", "startup"), output_max_codex(), "без решения");
}

/// M8.10 §17.6в п. 3: проект без `CHANGELOG.md` в корне и без запомненного журнала — строки
/// буфера нет (25 записей буфера, ключевая точка есть); журнал по запомненному пути
/// (`[changes] file` в `.zeroaimemory/config.toml`, файл без меток) — строка стоит перед
/// дайджестом Codex, уложенным ровно в `output_limit.max`; её место вычтено заранее (правка
/// рецензии T13а, Important 1) — вывод ≤ 7500 байт, хвост дайджеста цел, страховка не сработала.
#[test]
fn codex_note_remembered_changelog_within_7500() {
    let _g = serial();
    let p = Proj::new("note-remembered-changelog");
    assert!(!p.repo.join("CHANGELOG.md").exists());
    let (url, _) = stub_exact_changes();
    let ev = p.ev("SessionStart", "n0", json!({"source": "startup"}));
    let ctx = start_context(&p.hook(&url, "session-start", "codex", &ev));
    assert!(!ctx.contains("в буфере изменений"), "{ctx}");
    std::fs::create_dir_all(p.repo.join("ZeroTranslator/docs")).unwrap();
    std::fs::write(
        p.repo.join("ZeroTranslator/docs/CHANGELOG.md"),
        "# Журнал изменений\n\n## [Unreleased]\n",
    )
    .unwrap();
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[changes]\nfile = \"ZeroTranslator/docs/CHANGELOG.md\"\n",
    )
    .unwrap();
    let (url, seen) = stub_exact_changes();
    let ev = p.ev("SessionStart", "n1", json!({"source": "startup"}));
    let o = p.hook(&url, "session-start", "codex", &ev);
    let ctx = start_context(&o);
    let lines: Vec<&str> = ctx.lines().collect();
    assert!(lines[0].starts_with(CHANGES_25), "{ctx}");
    assert_eq!(lines[1], "## Память проекта", "{ctx}");
    assert!(ctx.ends_with(&format!("\n{DIGEST_END}")), "{ctx}");
    assert!(!ctx.contains("подсказки ZeroAIMemory обрезаны"), "{ctx}");
    assert!(ctx.len() <= output_max_codex(), "{}", ctx.len());
    let b = recalls(&seen, "session_start");
    let room = note_room(&b[0]["output_limit"]["max"], &[]);
    assert_eq!(room, note_room_ref("codex"), "{}", b[0]);
    assert!(lines[0].len() < room, "{}", lines[0]);
    assert!(!p.log().contains("обрезан"), "{}", p.log());
}
