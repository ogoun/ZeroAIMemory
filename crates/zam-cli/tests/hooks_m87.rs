//! Хуки M8.7 (спецификация `docs/specs/2026-12-01-m8.7-memory-discipline.md`, клиентская часть
//! §2 и §4) против заглушки сервера (`common::stub_body`): бюджет по сроку хука у агента
//! (§2.2), `timeout_ms` в теле `/recall` (§2.3), доставка с опозданием (§2.4), порядок `prompt`
//! (§2.5), счётчик срывов и строка `zam status` (§2.6), инструкция сжатия со свежестью шага
//! (§4.1), повторяемое напоминание `Stop` (§4.2), совет `/clear` с задачей (§4.4) и сообщение
//! человеку (§4.5). Новый клиент со старым сервером: без `session_tasks`, `updated_at`,
//! `task_stale_min`, `agent_block` и с отказом 400 на `timeout_ms`.
mod common;
use std::path::PathBuf;
use std::process::Output;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e87";

/// Тесты файла — по одному: замеры времени.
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
        let w = common::sandbox("m87", name);
        let repo = w.join("repo");
        let home = w.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"M87\"\n"),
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

    fn cmd(&self, url: &str) -> assert_cmd::Command {
        let mut c = common::zam_cmd();
        c.env("ZAM_URL", url)
            .env("ZAM_TOKEN", "zam_test_token")
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .current_dir(&self.repo);
        c
    }

    /// `zam hook <kind> --agent <agent>` с бюджетом продукта (сроки агента — из файлов проекта
    /// теста) и окружением `envs`: вывод и время внутри процесса.
    fn hook(
        &self,
        url: &str,
        kind: &str,
        agent: &str,
        ev: &Value,
        envs: &[(&str, &str)],
    ) -> (Output, Duration) {
        let mut c = self.cmd(url);
        c.envs(envs.iter().copied())
            .args(["hook", kind, "--agent", agent])
            .write_stdin(ev.to_string().into_bytes());
        let (o, t) = common::hook_timed(c, kind);
        assert_eq!(o.status.code(), Some(0));
        (o, t.hook())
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

    /// Файл кэша сессии `<prefix>-<сессия>-<8 hex>.json`.
    fn session_file(&self, prefix: &str, session: &str) -> Option<PathBuf> {
        let start = format!("{prefix}-{session}-");
        std::fs::read_dir(self.cache())
            .ok()?
            .flatten()
            .find_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                (n.starts_with(&start) && n.ends_with(".json")).then(|| e.path())
            })
    }

    /// `.claude/settings.json` проекта: хуки `zam` со сроками `(событие, команда, с)`.
    fn claude_timeouts(&self, hooks: &[(&str, &str, f64)]) {
        let mut m = serde_json::Map::new();
        for (event, kind, t) in hooks {
            m.insert(
                event.to_string(),
                json!([{"hooks": [{"type": "command", "command": "zam",
                                   "args": ["hook", kind], "timeout": t}]}]),
            );
        }
        std::fs::create_dir_all(self.repo.join(".claude")).unwrap();
        std::fs::write(
            self.repo.join(".claude/settings.json"),
            json!({"hooks": m}).to_string(),
        )
        .unwrap();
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

/// Тела `POST /recall` заглушки с событием `event`.
fn recalls(seen: &common::Seen, event: &str) -> Vec<Value> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, b)| m == "POST" && p == "/api/v1/recall" && b["event"] == event)
        .map(|(_, _, b)| b.clone())
        .collect()
}

/// Заглушка: `/recall` — `reply(событие, номер такого запроса, тело)`, прочее — `{}` сразу.
fn stub(
    reply: impl Fn(&str, usize, &Value) -> (u16, Value, Duration) + Send + Sync + 'static,
) -> (String, common::Seen) {
    common::stub_body(Arc::new(move |m: &str, p: &str, _n: usize, b: &Value| {
        if m == "POST" && p == "/api/v1/recall" {
            let ev = b["event"].as_str().unwrap_or("").to_string();
            // номер запроса этого события считает сама заглушка: `_n` — по пути
            static_count(&ev, |n| {
                let (s, v, d) = reply(&ev, n, b);
                (s, v.to_string(), d)
            })
        } else {
            (200, "{}".to_string(), Duration::ZERO)
        }
    }))
}

/// Счётчик запросов `/recall` по событию (на процесс тестов; тесты идут по одному и берут
/// события со своими сессиями — счётчик сбрасывает [`reset_counts`]).
fn static_count<T>(ev: &str, f: impl FnOnce(usize) -> T) -> T {
    let n = {
        let mut m = COUNTS.lock().unwrap();
        let e = m.entry(ev.to_string()).or_insert(0);
        *e += 1;
        *e - 1
    };
    f(n)
}

static COUNTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
    std::sync::LazyLock::new(Default::default);

fn reset_counts() {
    COUNTS.lock().unwrap().clear();
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// §2.2: бюджет хука — таблица, ограниченная сроком хука у агента минус 1000 мс (M8.9 T10); срок
/// неизвестен — 1700 мс. Сервер молчит: `session-start` со сроком агента 2 с выходит около
/// 1 с, без срока — около 1,7 с; срок `session-start` ниже «пола» клиента (60 с) — строка «сроки хуков
/// старые» и `systemMessage` человеку (ниже — в `digest_stale_hooks_and_human_note`).
#[test]
fn budget_capped_by_agent_timeout() {
    let _g = serial();
    reset_counts();
    let (url, _seen) = stub(|_, _, _| (200, json!({"text": "Д"}), Duration::from_secs(6)));
    let p = Proj::new("budget-cap");
    let ev = p.ev("SessionStart", "bc-1", json!({"source": "startup"}));
    // срок неизвестен — 1700 мс (минус резерв HTTP)
    let (o, d) = p.hook(&url, "session-start", "claude", &ev, &[]);
    assert!(
        d >= Duration::from_millis(1500) && d < Duration::from_millis(3000),
        "{d:?}"
    );
    let c = context(&o);
    assert!(c.contains("не ответил за срок хука"), "{c}");
    // срок агента 2 с — 1000 мс
    p.claude_timeouts(&[("SessionStart", "session-start", 2.0)]);
    let ev = p.ev("SessionStart", "bc-2", json!({"source": "startup"}));
    let (o, d) = p.hook(&url, "session-start", "claude", &ev, &[]);
    assert!(
        d >= Duration::from_millis(850) && d < Duration::from_millis(2000),
        "{d:?}"
    );
    // срок 2 с < 60 с: первой строкой — «сроки хуков старые» со списком, человеку — `systemMessage`
    let v = json_of(&o);
    assert_eq!(
        v["systemMessage"],
        "ZeroAIMemory: обновите подключение — zam init (сроки хуков)"
    );
    assert!(
        context(&o).starts_with(&format!(
            "{}: SessionStart 2 с (нужно 60)",
            common::HOOKS_STALE
        )),
        "{v}"
    );
    // закрепление сроков за сессией: `hookto-<сессия>.json` со всеми хуками
    let pin: Value = serde_json::from_str(
        &std::fs::read_to_string(p.session_file("hookto", "bc-2").unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(pin["hooks"]["SessionStart:session-start"], 2000, "{pin}");
}

/// §2.3: тело `POST /recall` хука несёт `timeout_ms` — остаток срока клиента минус 100 мс;
/// сервер старше M8.7 с меньшим пределом поля (400 про `timeout_ms`) — повтор без поля, дайджест
/// на месте.
#[test]
fn recall_timeout_ms_and_old_server_400() {
    let _g = serial();
    reset_counts();
    let (url, seen) = stub(|_, _, _| (200, json!({"text": "Дайджест."}), Duration::ZERO));
    let p = Proj::new("timeout-ms");
    // новые шаблоны: `session-start` 60 с, `prompt` 330 с
    p.claude_timeouts(&[
        ("SessionStart", "session-start", 60.0),
        ("UserPromptSubmit", "prompt", 330.0),
    ]);
    let ev = p.ev("SessionStart", "tm-1", json!({"source": "startup"}));
    let (o, _) = p.hook(&url, "session-start", "claude", &ev, &[]);
    assert_eq!(context(&o), "Дайджест.");
    assert!(json_of(&o).get("systemMessage").is_none(), "сроки новые");
    let b = recalls(&seen, "session_start").pop().unwrap();
    let t = b["timeout_ms"].as_u64().unwrap();
    assert!(t > 1500 && t <= 15_000 - 30 - 100, "бюджет 15 000: {t}");
    let pr = p.ev(
        "UserPromptSubmit",
        "tm-1",
        json!({"prompt": "почему квазар яркий"}),
    );
    p.hook(&url, "prompt", "claude", &pr, &[]);
    let b = recalls(&seen, "prompt").pop().unwrap();
    let t = b["timeout_ms"].as_u64().unwrap();
    assert!(t > 1000 && t <= 10_000 - 30 - 100, "бюджет 10 000: {t}");
    // старый сервер: 400 на `timeout_ms` — повтор без поля
    reset_counts();
    let (old, seen) = stub(|_, _, b| {
        if b.get("timeout_ms").is_some() {
            (
                400,
                json!({"status": 400, "detail": "timeout_ms: вне 1..=2000"}),
                Duration::ZERO,
            )
        } else {
            (200, json!({"text": "Дайджест старого."}), Duration::ZERO)
        }
    });
    let q = Proj::new("timeout-ms-old");
    let ev = q.ev("SessionStart", "tm-2", json!({"source": "startup"}));
    let (o, _) = q.hook(&old, "session-start", "claude", &ev, &[]);
    assert_eq!(context(&o), "Дайджест старого.");
    let all = recalls(&seen, "session_start");
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[1].get("timeout_ms").is_none());
    assert!(
        q.log().contains("сервер не принял timeout_ms"),
        "{}",
        q.log()
    );
}

/// §2.4: `/recall(session_start)` не уложился в срок — отсоединённый `zam hook late` повторяет
/// запрос, пишет `late-<сессия>.json`; ближайший `pre-tool` выводит его один раз перед своим
/// текстом, второй — нет. Строка агенту на старте говорит, что дайджест придёт с опозданием.
#[test]
fn late_delivery_next_hook_once() {
    let _g = serial();
    reset_counts();
    // первый `/recall(session_start)` — дольше бюджета, повтор — сразу
    let (url, seen) = stub(|ev, n, _| match (ev, n) {
        ("session_start", 0) => (200, json!({"text": "рано"}), Duration::from_secs(4)),
        ("session_start", _) => (200, json!({"text": "Дайджест поздний."}), Duration::ZERO),
        _ => (200, json!({"text": ""}), Duration::ZERO),
    });
    let p = Proj::new("late");
    p.claude_timeouts(&[("SessionStart", "session-start", 2.0)]);
    let s = "lt-1";
    let ev = p.ev("SessionStart", s, json!({"source": "startup"}));
    let (o, _) = p.hook(&url, "session-start", "claude", &ev, &[common::LATE_ON]);
    let c = context(&o);
    assert!(
        c.contains("дайджест и Rules этой сессии придут с опозданием"),
        "{c}"
    );
    assert!(
        p.log().contains("доставка с опозданием: запущена"),
        "{}",
        p.log()
    );
    // процесс `late` — отсоединённый: ждём его файл
    let t0 = Instant::now();
    while p.session_file("late", s).is_none() {
        assert!(
            t0.elapsed() < Duration::from_secs(60),
            "нет late-файла; hooks.log: {}",
            p.log()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let late: Value =
        serde_json::from_str(&std::fs::read_to_string(p.session_file("late", s).unwrap()).unwrap())
            .unwrap();
    assert_eq!(late["event"], "session_start");
    assert_eq!(late["source"], "startup");
    assert_eq!(late["text"], "Дайджест поздний.");
    assert!(late["fetched_at"].is_string());
    // повтор — то же тело и `timeout_ms` по сроку процесса (300 с)
    let bodies = recalls(&seen, "session_start");
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert_eq!(bodies[1]["session_id"], s);
    assert!(bodies[1]["timeout_ms"].as_u64().unwrap() > 30_000);
    // ближайший хук — `pre-tool`, один раз
    let pre = p.ev(
        "PreToolUse",
        s,
        json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
    );
    let (o, _) = p.hook(&url, "pre-tool", "claude", &pre, &[]);
    assert_eq!(
        context(&o),
        "ZeroAIMemory: дайджест с опозданием (сервер не успел к старту сессии):\nДайджест поздний."
    );
    assert!(p.session_file("late", s).is_none());
    let (o, _) = p.hook(&url, "pre-tool", "claude", &pre, &[]);
    assert_eq!(context(&o), "");
    // выключено по умолчанию в тестах (`ZAM_TEST_LATE=0`) — процесс не запускается
    reset_counts();
    let ev = p.ev("SessionStart", "lt-2", json!({"source": "startup"}));
    let before = p.log().matches("доставка с опозданием: запущена").count();
    let (o, _) = p.hook(&url, "session-start", "claude", &ev, &[]);
    assert!(context(&o).contains("не получены"), "{}", context(&o));
    assert_eq!(
        p.log().matches("доставка с опозданием: запущена").count(),
        before
    );
}

/// §2.5: `prompt` — сначала `/recall(prompt)`, затем `POST /files/changed` в остаток срока.
#[test]
fn prompt_recall_before_files_changed() {
    let _g = serial();
    reset_counts();
    let (url, seen) = stub(|ev, _, _| match ev {
        "prompt" => (
            200,
            json!({"text": "ZeroAIMemory: подсказка."}),
            Duration::from_millis(400),
        ),
        _ => (200, json!({"text": ""}), Duration::ZERO),
    });
    let p = Proj::new("prompt-order");
    let s = "po-1";
    std::fs::write(p.repo.join("a.rs"), "fn a() {}\n").unwrap();
    let edit = p.ev(
        "PostToolUse",
        s,
        json!({"tool_name": "Edit", "tool_input": {"file_path": p.repo.join("a.rs")}}),
    );
    p.hook(&url, "post-tool", "claude", &edit, &[]);
    assert!(
        std::fs::read_dir(p.cache())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("changed-")),
        "очередь изменённых"
    );
    let pr = p.ev(
        "UserPromptSubmit",
        s,
        json!({"prompt": "почему квазар яркий"}),
    );
    let (o, _) = p.hook(&url, "prompt", "claude", &pr, &[]);
    assert_eq!(context(&o), "ZeroAIMemory: подсказка.");
    let order: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, _, _)| m == "POST")
        .map(|(_, p, _)| p.clone())
        .collect();
    let recall = order.iter().position(|x| x == "/api/v1/recall");
    let changed = order.iter().position(|x| x == "/api/v1/files/changed");
    assert!(
        recall.is_some() && changed.is_some() && recall < changed,
        "{order:?}\n{}",
        p.log()
    );
}

/// §2.6: сетевой вызов хука и срыв по сроку — строкой в `hookstat-<YYYYMMDD>.jsonl`; `zam status`
/// — строка «Хуки за 24 ч: вызовов N, срывов по сроку M (x %)» и самые частые виды срывов.
#[test]
fn hookstat_and_status_line() {
    let _g = serial();
    reset_counts();
    let (slow, _seen) = stub(|_, _, _| (200, json!({"text": "Д"}), Duration::from_secs(5)));
    let p = Proj::new("hookstat");
    p.claude_timeouts(&[
        ("SessionStart", "session-start", 1.5),
        ("UserPromptSubmit", "prompt", 1.5),
    ]);
    let ev = p.ev("SessionStart", "hs-1", json!({"source": "startup"}));
    p.hook(&slow, "session-start", "claude", &ev, &[]);
    // `pre-tool` — без сети: не считается
    let pre = p.ev(
        "PreToolUse",
        "hs-1",
        json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
    );
    p.hook(&slow, "pre-tool", "claude", &pre, &[]);
    let file = std::fs::read_dir(p.cache())
        .unwrap()
        .flatten()
        .find(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("hookstat-") && n.ends_with(".jsonl")
        })
        .unwrap()
        .path();
    let lines = || -> Vec<Value> {
        std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let day = lines();
    assert_eq!(day.len(), 1, "pre-tool без сети не считается: {day:?}");
    assert_eq!(day[0]["h"], "session-start");
    assert_eq!(day[0]["to"], 1);
    assert!(
        day[0]["by"]
            .as_array()
            .unwrap()
            .contains(&json!("recall(session_start)")),
        "{day:?}"
    );
    assert!(day[0]["t"].as_u64().unwrap() > 1_700_000_000);
    // ответ без срыва — вызов без срыва
    reset_counts();
    let (fast, _seen) = stub(|_, _, _| (200, json!({"text": "Дайджест."}), Duration::ZERO));
    let ev = p.ev("SessionStart", "hs-2", json!({"source": "startup"}));
    p.hook(&fast, "session-start", "claude", &ev, &[]);
    let day = lines();
    assert_eq!(day.len(), 2, "{day:?}");
    assert_eq!(
        (&day[1]["h"], &day[1]["to"]),
        (&json!("session-start"), &json!(0))
    );
    assert!(day[1].get("by").is_none(), "{day:?}");
    // `zam status` (заглушка отвечает и `/health`, и `/spaces`)
    let (st, _) = common::stub_body(Arc::new(|_: &str, _: &str, _: usize, _: &Value| {
        (
            200,
            json!({"version": "0.0.28", "git": "x", "user": {"name": "Анна", "id": "u"},
                   "access": "rw", "spaces": []})
            .to_string(),
            Duration::ZERO,
        )
    }));
    let o = p.cmd(&st).args(["status"]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    let line = out
        .lines()
        .find(|l| l.starts_with("Хуки за 24 ч:"))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(
        line.starts_with("Хуки за 24 ч: вызовов 2, срывов по сроку 1 (50.0 %); чаще всего: ")
            && line.contains("session-start → recall(session_start) 1"),
        "{line}"
    );
    let o = p.cmd(&st).args(["status", "--json"]).output().unwrap();
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["hooks_24h"]["calls"], 2, "{v}");
    assert_eq!(v["hooks_24h"]["timeouts"], 1, "{v}");
}

/// §4.5: ответ `/recall` с `agent_block {current, outdated: true}` и старый срок хуков —
/// `systemMessage` человеку у Claude Code «(блок v8 → v11, сроки хуков)»; у Codex — только строка
/// дайджеста; старый сервер без `agent_block` и новые сроки — без сообщения.
#[test]
fn digest_stale_hooks_and_human_note() {
    let _g = serial();
    reset_counts();
    let (url, _seen) = stub(|_, _, b| {
        let mut v = json!({"text": "Дайджест."});
        if b["agent_block_version"].as_u64().is_some_and(|x| x < 11) {
            v["agent_block"] = json!({"current": 11, "outdated": true});
        }
        (200, v, Duration::ZERO)
    });
    let p = Proj::new("human-note");
    std::fs::write(
        p.repo.join("CLAUDE.md"),
        "<!-- zeroaimemory:begin v8 -->\nZeroAIMemoryUrl=http://h\n<!-- zeroaimemory:end -->\n",
    )
    .unwrap();
    p.claude_timeouts(&[("SessionStart", "session-start", 2.0)]);
    let ev = p.ev("SessionStart", "hn-1", json!({"source": "startup"}));
    let (o, _) = p.hook(&url, "session-start", "claude", &ev, &[]);
    let v = json_of(&o);
    assert_eq!(
        v["systemMessage"],
        "ZeroAIMemory: обновите подключение — zam init (блок v8 → v11, сроки хуков)"
    );
    let c = context(&o);
    assert!(
        c.starts_with(common::HOOKS_STALE) && c.ends_with("\nДайджест."),
        "{c}"
    );
    // Codex: без `systemMessage`, строка — в дайджесте
    std::fs::create_dir_all(p.repo.join(".codex")).unwrap();
    std::fs::write(
        p.repo.join(".codex/hooks.json"),
        json!({"hooks": {"SessionStart": [{"hooks": [{"type": "command",
            "command": "zam hook session-start --agent codex", "timeout": 2}]}]}})
        .to_string(),
    )
    .unwrap();
    let (o, _) = p.hook(&url, "session-start", "codex", &ev, &[]);
    let v = json_of(&o);
    assert!(v.get("systemMessage").is_none(), "{v}");
    assert!(context(&o).starts_with(common::HOOKS_STALE));
    // новые сроки и актуальный блок — тишина для человека
    p.claude_timeouts(&[("SessionStart", "session-start", 60.0)]);
    std::fs::write(
        p.repo.join("CLAUDE.md"),
        "<!-- zeroaimemory:begin v11 -->\nZeroAIMemoryUrl=http://h\n<!-- zeroaimemory:end -->\n",
    )
    .unwrap();
    let ev = p.ev("SessionStart", "hn-2", json!({"source": "startup"}));
    let (o, _) = p.hook(&url, "session-start", "claude", &ev, &[]);
    let v = json_of(&o);
    assert!(v.get("systemMessage").is_none(), "{v}");
    assert_eq!(context(&o), "Дайджест.");
}

/// Ответ `GET /sessions/{id}` заглушки с задачей сессии `01A`, шаг которой обновлён `age` секунд
/// назад.
fn sessions_stub(age: u64, extra: Value) -> (String, common::Seen) {
    let at = zam_core::time::rfc3339_from_secs((now_secs() - age) as i64);
    let mut body = json!({"id": "x", "memory_writes": 3, "task_stale_min": 30,
        "session_tasks": [{"id": "01A", "title": "Прогон L7", "status": "in_progress",
                           "next_step": "ждать команды", "updated_at": at, "claimed": false}],
        "claimed_tasks": []});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let body = body.to_string();
    common::stub_body(Arc::new(move |m: &str, p: &str, _: usize, _: &Value| {
        if m == "GET" && p.starts_with("/api/v1/sessions/") {
            (200, body.clone(), Duration::ZERO)
        } else {
            (200, json!({"text": ""}).to_string(), Duration::ZERO)
        }
    }))
}

/// §4.1, §4.4: `PreCompact` Claude Code с задачей сессии, шаг которой старше `task_stale_min`, —
/// инструкция сводки описать фактическое состояние; ответ `GET /sessions` — в кэш
/// `sessinfo-<сессия>.json`, и совет о большом контексте у `prompt` — «сначала обнови задачу».
#[test]
fn precompact_stale_step_and_clear_hint() {
    let _g = serial();
    let (url, _seen) = sessions_stub(3 * 3600, json!({}));
    let p = Proj::new("precompact-stale");
    let s = "pcs-1";
    let ev = p.ev("PreCompact", s, json!({"trigger": "auto"}));
    let (o, _) = p.hook(&url, "checkpoint", "claude", &ev, &[]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(text.starts_with("Сводка — короткая:"), "{text}");
    assert!(
        text.contains("Задача в работе — k:01A «Прогон L7»: её next_step от ")
            && text.contains(" UTC устарел — сессия работала после.")
            && text.contains("после сжатия первым делом обнови задачу."),
        "{text}"
    );
    assert!(p.session_file("sessinfo", s).is_some());
    // совет `/clear` при большом контексте — с задачей
    let usage = json!({"type": "assistant", "message": {"usage": {
        "input_tokens": 10, "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": 400_000, "output_tokens": 0}}});
    std::fs::write(p.repo.join("t.jsonl"), format!("{usage}\n")).unwrap();
    let pr = p.ev("UserPromptSubmit", s, json!({"prompt": "дальше"}));
    let (o, _) = p.hook(&url, "prompt", "claude", &pr, &[]);
    let v = json_of(&o);
    let note = v["systemMessage"].as_str().unwrap_or_default();
    assert!(
        note.starts_with(
            "ZeroAIMemory: контекст ~400 тыс. токенов — сначала обнови задачу k:01A (шаг от "
        ) && note.ends_with(" UTC), затем новую задачу начните с `/clear`."),
        "{v}"
    );
    // свежий шаг — прежний совет и время в инструкции
    let (url, _seen) = sessions_stub(60, json!({}));
    let q = Proj::new("precompact-fresh");
    let (o, _) = q.hook(
        &url,
        "checkpoint",
        "claude",
        &q.ev("PreCompact", s, json!({})),
        &[],
    );
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        text.contains("k:01A «Прогон L7», next_step (от ")
            && text.contains(" UTC): «ждать команды»."),
        "{text}"
    );
    // старый сервер: без `session_tasks` и `updated_at` — прежний текст
    let (old, _seen) = sessions_stub(
        0,
        json!({"session_tasks": null, "task_stale_min": null,
               "claimed_tasks": [{"id": "01C", "title": "Старая", "status": "in_progress",
                                  "next_step": "шаг"}]}),
    );
    let r = Proj::new("precompact-old");
    let (o, _) = r.hook(
        &old,
        "checkpoint",
        "claude",
        &r.ev("PreCompact", s, json!({})),
        &[],
    );
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        text.contains("Задача в работе — k:01C «Старая», next_step: «шаг»."),
        "{text}"
    );
}

/// §4.2: задача сессии устарела (шаг 2 ч назад) и в журнале 25 событий работы — `Stop`
/// напоминает с охлаждением; правка задачи через MCP (`memory_update_entry action=status`) — в
/// журнал как `memory_write {kind: task}`.
#[test]
fn stop_stale_task_reminder_and_mcp_task_write() {
    let _g = serial();
    let (url, seen) = sessions_stub(2 * 3600, json!({}));
    let p = Proj::new("stop-stale");
    let s = "ss-1";
    for i in 0..25 {
        let ev = p.ev(
            "PostToolUse",
            s,
            json!({"tool_name": "Bash", "tool_input": {"command": format!("cargo test {i}")}}),
        );
        p.hook(&url, "post-tool", "claude", &ev, &[]);
    }
    let stop = p.ev("Stop", s, json!({"stop_hook_active": false}));
    let (o, _) = p.hook(&url, "checkpoint", "claude", &stop, &[]);
    let v = json_of(&o);
    assert_eq!(v["decision"], "block", "{v}");
    let r = v["reason"].as_str().unwrap();
    assert!(
        r.starts_with("ZeroAIMemory: задача k:01A — шаг не обновлялся с ")
            && r.contains(" UTC (25 событий работы после) — обнови status и next_step; веха")
            && r.contains("повод записать итог (insight experiment)."),
        "{r}"
    );
    // охлаждение 60 мин — второй `Stop` молчит и без запроса к серверу
    let gets = |seen: &common::Seen| {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(m, _, _)| m == "GET")
            .count()
    };
    let before = gets(&seen);
    let (o, _) = p.hook(&url, "checkpoint", "claude", &stop, &[]);
    assert_eq!(json_of(&o), Value::Null);
    assert_eq!(gets(&seen), before);
    // `stop_hook_active` — ничего
    let active = p.ev("Stop", "ss-2", json!({"stop_hook_active": true}));
    assert_eq!(
        json_of(&p.hook(&url, "checkpoint", "claude", &active, &[]).0),
        Value::Null
    );
    // правка задачи через MCP — в журнал сессии
    let upd = p.ev(
        "PostToolUse",
        s,
        json!({"tool_name": "mcp__zeroaimemory__memory_update_entry",
               "tool_input": {"id": "k:01A", "action": "status", "status": "in_progress",
                              "next_step": "дальше", "rev": 3},
               "tool_response": {"content": [{"type": "text", "text": "ok"}]}}),
    );
    p.hook(&url, "post-tool", "claude", &upd, &[]);
    let note = p.ev(
        "PostToolUse",
        s,
        json!({"tool_name": "mcp__zeroaimemory__memory_write",
               "tool_input": {"path": "a/b", "body": "x"}}),
    );
    p.hook(&url, "post-tool", "claude", &note, &[]);
    let journal = std::fs::read_dir(p.cache())
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(&format!("events-{s}-"))
        })
        .unwrap()
        .path();
    let text = std::fs::read_to_string(journal).unwrap();
    assert!(
        text.contains(r#""ev":"memory_write","kind":"task""#),
        "{text}"
    );
    assert!(
        text.contains(r#""ev":"memory_write","kind":"note""#),
        "{text}"
    );
}
