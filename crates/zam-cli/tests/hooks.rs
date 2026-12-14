//! Хуки `zam hook …` (§10.3; задача 10 M4) против настоящего zam-server в том же процессе тестов:
//! вывод по контракту Claude Code и Codex, локальный кэш триггеров (ETag), один показ за сессию,
//! напоминание `checkpoint` (R1), переключатели (R5), fail-open и время. Сервер без моделей
//! (поиск — FTS). Каталоги проекта и «домашний» — во временном каталоге целей сборки
//! (`CARGO_TARGET_TMPDIR`), не в профиле пользователя.
//!
//! **Время (задача 17b-http M6).** Бюджет хука §10.3 отсчитывается от старта процесса `zam`
//! (`started` в `main`), поэтому тесты сверяют с ним время **внутри процесса** ([`Times::inner`]:
//! хук сам пишет его в файл по `ZAM_TEST_HOOK_TIMING`), а не время запуска и выхода отладочного
//! exe глазами теста — под нагрузкой растёт именно оно. Пределы серии ([`assert_series`]):
//! медиана — сам бюджет, p95 — прежний запас R3, ×4 бюджета ([`max_for`]: хвост отладочной сборки
//! на занятом HDD — остановки диска, не хук); лучший из повторов (медленный или выключенный
//! сервер, [`Proj::hook_best`]) — полтора бюджета ([`max_inner`]); одиночный замер, который
//! повторить нельзя, — [`max_for`]; запуск и выход процесса —
//! отдельно, нормировкой по пустому вызову `zam hook` в том же цикле ([`assert_launch`]). Тесты содержимого идут со щедрым бюджетом ([`Proj::hook`], [`hook_slow`]):
//! успеет ли отладочная сборка на занятой машине в 70–270 мс — не свойство содержимого.
//!
//! **Release.** Тестовые подмены `ZAM_TEST_*` и точки сбоя (`<журнал>.stall-ms`,
//! `.decide-stall-ms`, `.write-stall-ms`, `snapshot.put-stall-ms`, `snapshot.log-stall-until-ms`,
//! `<журнал>.panic`) читает только отладочная сборка и фича `test-hooks` (ловушка
//! i:01M9B4J4VCEEYA2K7ENREM9Q12). Тесты, которые на них опираются, в release пропускаются
//! (`ignore`, решение контроллера M9.1 i:01M9B9NHQNEW1TA1QJ4S1EHP6Z): задержки и сбои
//! (`ZAM_TEST_BINDING_STALL_MS`, `_GC_STALL_MS`, `_FLUSH_STALL_MS`, `_TOUCH_FAIL`, точки выше) и
//! свой срок под проверку (бюджет хука 1–4 с, срок снимка 500 мс). Щедрые сроки (бюджет 10 с,
//! `ZAM_TEST_SNAPSHOT_MS` 5 с, `ZAM_TEST_SNAPSHOT_PUT_MS` 8–10 с, метка контрольной группы и
//! `/code/impact` 2–10 с) — запас отладочной сборки под нагрузкой, не опора: такие тесты не
//! пропускаются; канал времени `ZAM_TEST_HOOK_TIMING` без подмены даёт время процесса целиком.
mod common;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Output;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use serde_json::{Value, json};
use zam_server::build;
use zam_server::config::ServerConfig;
use zam_store::Access;

const G: &str = "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e61";
/// Адрес, где заведомо никто не слушает (порт discard).
const DEAD: &str = "http://127.0.0.1:9";
/// Предел одиночного замера и p95 серии времени хука внутри процесса по команде (R3, fix round
/// 1, m-1): ×4 от бюджета замера — `pre-tool` 200 мс, `checkpoint` 400 мс, `session-start`
/// 1200 мс, `prompt` и `post-tool` 1000 мс. Запас — на остановки диска отладочной сборки (запись
/// строки `hooks.log`, возврат очереди: на занятом HDD одна операция с файлом — до сотен мс); сам
/// бюджет сверяют медиана серии ([`assert_series`]) и лучший из повторов ([`max_inner`]).
fn max_for(kind: &str) -> Duration {
    Duration::from_millis(4 * budget_ms(kind))
}
/// Бюджет хука в замерах, мс: прежний бюджет §10.3 (`common::legacy_budget_ms`). С M8.7 бюджет
/// продукта — таблица §2.1, ограниченная сроком хука у агента (§2.2); замеры идут со сроками
/// агента `common::legacy_hook_env` ([`Proj::hook_at`]), при которых действующий бюджет равен
/// этому: быстрый путь с отвечающим сервером обязан укладываться в прежние сотни мс.
fn budget_ms(kind: &str) -> u64 {
    common::legacy_budget_ms(kind)
}
/// Предел времени хука внутри процесса ([`Times::inner`]) у лучшего из повторов с медленным
/// сервером: полтора бюджета §10.3 (`session-start` 450 мс, `checkpoint` 150 мс). Срок HTTP —
/// бюджет минус 30 мс, но ожидание сокета возвращается с шагом таймера ОС (Windows — до 15,6 мс),
/// а отладочная сборка на HDD после него ещё пишет строки `hooks.log` и возвращает очередь
/// (замер 17b-http при бюджете 300 мс: 283–307 мс на тихой машине, 281–540 мс под чужой сборкой
/// на том же диске). Второй срок запроса сверх первого (дефект 17b-http) давал не меньше 557 мс —
/// 1,86 бюджета — и на тихой машине.
fn max_inner(kind: &str) -> Duration {
    Duration::from_millis(budget_ms(kind) * 3 / 2)
}
/// Бюджет хука тестов содержимого, мс (`ZAM_TEST_HOOK_BUDGET_MS`).
const ROOMY_BUDGET_MS: &str = "10000";
/// Запас нормировки запуска процесса ([`assert_launch`]).
const LAUNCH_SLACK: Duration = Duration::from_millis(30);
/// Серий одного хука в `hooks_with_server_within_margin`: засчитывается первая уложившаяся.
const MARGIN_ATTEMPTS: usize = 3;

/// Медиана.
fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

/// Разброс времени пустого вызова `zam hook` ([`Proj::idle`]) в серии: p95 − минимум. На тихой
/// машине — единицы мс; на занятой (все ядра в работе, очередь к диску) — десятки и сотни: столько
/// машина в этот момент прибавляет процессу, который ничего не делает.
fn jitter(idle: &[Duration]) -> Duration {
    match idle.iter().min() {
        Some(min) => p95(idle.to_vec()).saturating_sub(*min),
        None => Duration::ZERO,
    }
}

/// Серия замеров времени хука `kind` внутри процесса: медиана — не больше бюджета `budget`
/// (§10.3; устойчива к остановкам диска), p95 — не больше `p95_max` (запас R3) и разброса пустого
/// вызова в той же серии ([`jitter`]; `idle` пуст — без него): хвост серии нормируется тем, что
/// занятая машина делает с пустым процессом.
fn assert_series(
    what: &str,
    inner: Vec<Duration>,
    budget: Duration,
    p95_max: Duration,
    idle: &[Duration],
) -> Duration {
    check_series(what, inner, budget, p95_max, idle).unwrap_or_else(|e| panic!("{e}"))
}

/// Проверка [`assert_series`] без паники: p95 серии или причина отказа.
fn check_series(
    what: &str,
    inner: Vec<Duration>,
    budget: Duration,
    p95_max: Duration,
    idle: &[Duration],
) -> Result<Duration, String> {
    let (q, mid) = (p95(inner.clone()), median(inner));
    if mid > budget {
        return Err(format!("{what}: медиана {mid:?} при бюджете {budget:?}"));
    }
    let noise = jitter(idle);
    if q > p95_max + noise {
        return Err(format!(
            "{what}: p95 {q:?} при пределе {p95_max:?} и разбросе пустого вызова {noise:?}"
        ));
    }
    Ok(q)
}

/// Запуск и выход процесса хука (вне бюджета: [`Times::launch`]) — нормировкой по пустому вызову
/// `zam hook` в том же цикле (`idle` — [`Proj::idle`]): медиана не больше двух медиан пустого
/// вызова и [`LAUNCH_SLACK`]. Занятая машина замедляет оба одинаково; хук, который дорого
/// стартует или не выходит (ждёт поток, держит процесс), — только первое.
fn assert_launch(what: &str, hooks: &[Times], idle: &[Duration]) {
    check_launch(what, hooks, idle).unwrap_or_else(|e| panic!("{e}"));
}

/// Проверка [`assert_launch`] без паники.
fn check_launch(what: &str, hooks: &[Times], idle: &[Duration]) -> Result<(), String> {
    let launch = median(hooks.iter().map(|t| t.launch()).collect());
    let base = median(idle.to_vec());
    eprintln!(
        "ZAM_TIMING {what}: запуск и выход процесса {launch:?} (медиана), пустой вызов {base:?}"
    );
    if launch > base * 2 + LAUNCH_SLACK {
        return Err(format!(
            "{what}: запуск и выход процесса {launch:?} при пустом вызове {base:?}"
        ));
    }
    Ok(())
}
/// Предел для прочих замеров процесса (без сети, огромный ввод).
const OTHER_MAX: Duration = Duration::from_secs(1);

/// Тесты файла идут по одному: замеры времени (R3) и бюджеты хуков (270 мс у
/// `session-start`, 70 мс у `checkpoint`) не должны зависеть от соседних тестов.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// HTTP-клиент тестов без системного прокси.
fn http() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .http_status_as_error(false)
            .build(),
    )
}

fn tmp(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-hooks-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Сервер в фоновом потоке: адрес и токен `rw` пользователя «Анна».
fn start(name: &str) -> (String, String) {
    start_opt(name, false)
}

/// [`start`]; `rules_write` — агентам разрешена запись в Rules (`rules.agent_write`).
fn start_opt(name: &str, rules_write: bool) -> (String, String) {
    let data = tmp(&format!("{name}-data"));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut cfg = ServerConfig {
                data_dir: data,
                ..common::server_defaults()
            };
            // отладочная сборка на HDD: сервер не обрезает сбор (бюджет — у клиента)
            cfg.recall.timeout_ms = 30_000;
            let (app, st, _) = build(cfg, Some("pw".into())).await.unwrap();
            if rules_write {
                st.system
                    .set_setting("rules.agent_write", &true)
                    .await
                    .unwrap();
            }
            let u = st.system.create_user("Анна", false).await.unwrap();
            let (_, t) = st.system.issue_token(u.id, "t", Access::Rw).await.unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tx.send((url, t)).unwrap();
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
    });
    let (url, tok): (String, String) = rx.recv().unwrap();
    // прогрев: база пользователя и первые запросы отладочной сборки — до замеров и бюджетов
    let a = http();
    let auth = format!("Bearer {tok}");
    for _ in 0..2 {
        let _ = a
            .post(&format!("{url}/api/v1/recall"))
            .header("Authorization", &auth)
            .content_type("application/json")
            .send(r#"{"event":"session_start","session_id":"warmup"}"#);
        let _ = a
            .get(&format!("{url}/api/v1/sessions/warmup"))
            .header("Authorization", &auth)
            .call();
        let _ = a
            .get(&format!("{url}/api/v1/triggers"))
            .header("Authorization", &auth)
            .call();
    }
    (url, tok)
}

/// Времена одного вызова хука. `inner` — внутри процесса, от старта `main` до конца вывода (от
/// того же момента отсчитывается бюджет хука, §10.3); `outer` — весь процесс глазами теста:
/// запуск отладочного exe, `inner` и выход. Разность — запуск и выход процесса: под нагрузкой
/// растёт она, а не хук (журнал M6, «Расследование: нестабильные тесты хуков под нагрузкой»).
#[derive(Debug, Clone, Copy)]
struct Times {
    inner: Duration,
    outer: Duration,
}

impl Times {
    /// Запуск и выход процесса (вне бюджета хука).
    fn launch(self) -> Duration {
        self.outer.saturating_sub(self.inner)
    }
}

/// Проект с решением и «домашний» каталог.
struct Proj {
    url: String,
    token: String,
    repo: PathBuf,
    home: PathBuf,
}

impl Proj {
    fn new(name: &str, url: &str, token: &str) -> Proj {
        let root = tmp(name);
        let repo = root.join("repo");
        let home = root.join("home");
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        std::fs::create_dir_all(home.join(".zeroaimemory")).unwrap();
        std::fs::write(
            repo.join(".zeroaimemory/solution.toml"),
            format!("agent_solution_id = \"{G}\"\nname = \"Хуки\"\n"),
        )
        .unwrap();
        // ревью задачи 6, M8: хуки тестов не запускают настоящую `zam code sync --background`
        // (каталог теста занят, лишние запросы к тестовому серверу); автозапуск проверяют
        // тесты, снявшие это ([`Proj::auto_on`])
        std::fs::write(
            home.join(".zeroaimemory/config.toml"),
            "[code]\nauto = false\n",
        )
        .unwrap();
        Proj {
            url: url.into(),
            token: token.into(),
            repo,
            home,
        }
    }

    fn cmd(&self, url: &str) -> Command {
        let mut c = common::zam_cmd();
        c.env("ZAM_URL", url)
            .env("ZAM_TOKEN", &self.token)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("COMPUTERNAME", "hook-box")
            .env("HOSTNAME", "hook-box")
            .current_dir(&self.repo);
        c
    }

    /// `zam <args>` с stdin.
    fn zam(&self, args: &[&str], stdin: &[u8]) -> Output {
        self.cmd(&self.url)
            .args(args)
            .write_stdin(stdin.to_vec())
            .output()
            .unwrap()
    }

    /// `zam hook <kind> [--agent codex]` с JSON на stdin, с бюджетом продукта: вывод и время
    /// хука **внутри процесса** ([`Times::inner`]) — с ним сверяются бюджеты.
    fn hook_at(&self, url: &str, kind: &str, agent: &str, stdin: &[u8]) -> (Output, Duration) {
        let (o, t) = self.hook_times(url, kind, agent, stdin);
        (o, t.inner)
    }

    /// [`Proj::hook_at`] для одиночной проверки бюджета, устойчивой к остановке диска: вызов
    /// повторяется (до трёх раз), пока время внутри процесса не уложится в [`max_inner`]; вывод —
    /// первого вызова, время — лучшее. Обычно вызов один. Остановка диска (на занятом HDD одна
    /// операция с файлом — до секунд) случайна и повтором снимается; хук, который в бюджет не
    /// укладывается, не уложится все три раза. Только там, где повтор события безвреден.
    fn hook_best(&self, url: &str, kind: &str, agent: &str, stdin: &[u8]) -> (Output, Duration) {
        let (first, mut best) = self.hook_at(url, kind, agent, stdin);
        for _ in 0..2 {
            if best <= max_inner(kind) {
                break;
            }
            best = best.min(self.hook_at(url, kind, agent, stdin).1);
        }
        (first, best)
    }

    /// [`Proj::hook_at`] с обоими временами вызова ([`Times`]).
    fn hook_times(&self, url: &str, kind: &str, agent: &str, stdin: &[u8]) -> (Output, Times) {
        self.hook_env(url, kind, agent, stdin, &[])
    }

    /// Пустой вызов `zam hook <kind>` (stdin пуст — хук сразу выходит): время процесса целиком —
    /// мера запуска и выхода отладочного exe на этой машине в этот момент ([`assert_launch`]).
    fn idle(&self, kind: &str) -> Duration {
        self.hook_times(DEAD, kind, "claude", b"").1.outer
    }

    /// Хук с переменными окружения `envs` (подмены тестов) и обоими временами вызова. Время внутри
    /// процесса хук пишет сам (тестовый канал `ZAM_TEST_HOOK_TIMING`, свой файл на вызов); строки
    /// нет — в отладочной сборке это падение теста, в release без канала — время снаружи (оно не
    /// меньше).
    fn hook_env(
        &self,
        url: &str,
        kind: &str,
        agent: &str,
        stdin: &[u8],
        envs: &[(&str, &str)],
    ) -> (Output, Times) {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = self
            .repo
            .parent()
            .unwrap()
            .join(format!("hook-timing-{n}.txt"));
        let mut c = self.cmd(url);
        // замер с бюджетом продукта — со сроками хуков агента, при которых он равен прежнему
        // (M8.7 §2.2, `common::legacy_budget_ms`); щедрый бюджет содержимого — без них (строки
        // «сроки хуков старые» в дайджесте нет); тест задал сроки агента в проекте сам — его
        // сроки
        let own = self.repo.join(".claude/settings.json").exists()
            || self.repo.join(".codex/hooks.json").exists();
        if !own && !envs.iter().any(|(k, _)| *k == "ZAM_TEST_HOOK_BUDGET_MS") {
            c.envs(common::legacy_hook_env());
        }
        c.env("ZAM_TEST_HOOK_TIMING", &file)
            .envs(envs.iter().copied())
            .args(["hook", kind, "--agent", agent])
            .write_stdin(stdin.to_vec());
        let t = Instant::now();
        let o = c.output().unwrap();
        let outer = t.elapsed();
        let inner = std::fs::read_to_string(&file)
            .ok()
            .and_then(|s| {
                let (k, us) = s.lines().last()?.split_once(' ')?;
                (k == kind).then(|| us.trim().parse().ok()).flatten()
            })
            .map(Duration::from_micros);
        let _ = std::fs::remove_file(&file);
        // отладочная сборка: канал обязан сработать — иначе все проверки времени молча вернулись
        // бы к времени снаружи; release без фичи `test-hooks` канала не имеет
        assert!(
            inner.is_some() || !cfg!(debug_assertions) || !o.status.success(),
            "хук {kind} не записал время в {}",
            file.display()
        );
        let inner = inner.unwrap_or(outer);
        (o, Times { inner, outer })
    }

    /// Хук ради содержимого (вывод, кэш, запросы): со щедрым бюджетом ([`ROOMY_BUDGET_MS`]) —
    /// занятая машина не превращает ответ в тишину. Время и бюджеты — [`Proj::hook_at`].
    fn hook(&self, kind: &str, v: &Value) -> Output {
        self.hook_roomy(&self.url, kind, "claude", v).0
    }

    /// [`Proj::hook_at`] ради содержимого: тот же вызов со щедрым бюджетом (время — справочно).
    fn hook_content(&self, url: &str, kind: &str, agent: &str, stdin: &[u8]) -> (Output, Duration) {
        let (o, t) = self.hook_env(
            url,
            kind,
            agent,
            stdin,
            &[("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS)],
        );
        (o, t.inner)
    }

    /// [`Proj::hook`] с адресом, агентом и временем внутри процесса (справочно: щедрый бюджет
    /// хук не обрезает).
    fn hook_roomy(&self, url: &str, kind: &str, agent: &str, v: &Value) -> (Output, Duration) {
        self.hook_content(url, kind, agent, v.to_string().as_bytes())
    }

    /// Событие с общими полями (`session_id`, `cwd`).
    fn ev(&self, event: &str, session: &str, extra: Value) -> Value {
        let mut v = json!({
            "session_id": session,
            "transcript_path": self.repo.join("t.jsonl"),
            "cwd": self.repo,
            "hook_event_name": event,
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    }

    /// Автозапуск фоновой синхронизации карты — по умолчанию клиента (снимает `auto = false`).
    fn auto_on(&self) {
        let _ = std::fs::remove_file(self.home.join(".zeroaimemory/config.toml"));
    }

    fn cache(&self) -> PathBuf {
        self.repo.join(".zeroaimemory/cache")
    }

    /// Файл кэша сессии: `<prefix>-<сессия>-<8 hex>[<suffix>]` (имя с хэшем id, m-9).
    fn session_file(&self, prefix: &str, session: &str, suffix: &str) -> Option<PathBuf> {
        let start = format!("{prefix}-{session}-");
        std::fs::read_dir(self.cache())
            .ok()?
            .flatten()
            .find_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let rest = n.strip_prefix(&start)?.strip_suffix(suffix)?;
                (rest.len() == 8 && rest.chars().all(|c| c.is_ascii_hexdigit())).then(|| e.path())
            })
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.repo.join(".zeroaimemory/logs/hooks.log")).unwrap_or_default()
    }

    /// `zam log insight` с триггерами; id записи.
    fn insight(&self, title: &str, kind: &str, scope: &str, triggers: &[&str]) -> String {
        let mut args = vec![
            "log", "insight", "--kind", kind, "--title", title, "--scope", scope,
        ];
        for t in triggers {
            args.push("--trigger");
            args.push(t);
        }
        let o = self.zam(&args, "Разобрано на практике.\n".as_bytes());
        id_of(&ok(&o))
    }

    /// `GET /sessions/{id}` через сервер.
    fn session(&self, id: &str) -> Value {
        let r = http()
            .get(&format!("{}/api/v1/sessions/{id}", self.url))
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .unwrap();
        serde_json::from_str(&r.into_body().read_to_string().unwrap()).unwrap()
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn ok(o: &Output) -> String {
    assert_eq!(
        o.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        out(o),
        String::from_utf8_lossy(&o.stderr)
    );
    out(o)
}

fn id_of(s: &str) -> String {
    s.trim().split('@').next().unwrap().to_string()
}

/// Вывод хука: код 0 и JSON (или пусто → `Null`).
fn hook_json(o: &Output) -> Value {
    let s = ok(o);
    if s.trim().is_empty() {
        return Value::Null;
    }
    serde_json::from_str(s.trim()).unwrap_or_else(|e| panic!("не JSON ({e}): {s}"))
}

/// `additionalContext` вывода хука (событие проверяется).
fn context(o: &Output, event: &str) -> String {
    let v = hook_json(o);
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], event, "{v}");
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_else(|| panic!("нет additionalContext: {v}"))
        .to_string()
}

fn empty(o: &Output) {
    assert_eq!(ok(o).trim(), "", "ожидалась тишина");
}

/// Вывод `checkpoint` на `PreCompact` Claude Code (M8.5 §3 п. 3): тишина или инструкция сводки
/// сжатия — простой текст, не JSON (прочие проверки тишины этих тестов — о снимке и эпохе).
fn compact_quiet(o: &Output) {
    let out = ok(o);
    let t = out.trim();
    assert!(
        t.is_empty()
            || (t.starts_with("Сводка для продолжения работы — короткая") && !t.starts_with('{')),
        "ожидалась тишина или инструкция сводки: {t}"
    );
}

/// Начало строки агенту, когда `/recall` старта не удался (аудит 3, A19).
const UNAVAILABLE: &str = "ZeroAIMemory: сервер памяти ";

/// `session-start` без дайджеста: одна строка о сбое `/recall` (без сводки журнала); у замера
/// со сроками агента `common::legacy_hook_env` перед ней — строка «сроки хуков старые» (M8.7
/// §2.2).
fn unavailable_only(o: &Output) {
    let c = context(o, "SessionStart");
    let c = common::without_hooks_stale(&c);
    assert!(
        c.starts_with(UNAVAILABLE)
            && c.contains("Rules этой сессии не получены")
            && !c.contains('\n'),
        "{c}"
    );
}

fn p95(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[(v.len() * 95).div_ceil(100) - 1]
}

/// Предел повторов хука, пропустившего работу по причине среды ([`until_hook_done`]).
const ENV_RETRY_LIMIT: Duration = Duration::from_secs(120);
/// Строка `hooks.log`: очередь изменённых файлов не отправлена и осталась на месте (срок, занятый
/// замок, сбой rename на занятом диске) — пропуск по причине среды ([`until_hook_done`]).
const SKIP_FLUSH: &str = "files/changed: очередь не отправлена";
/// Строки `hooks.log`: кэш `session-start` не обновлён по причине среды — сеть или срок запроса
/// (`RefreshError::reason`). Ответ сервера с ошибкой (`(ответ: <код>)`), неразобранный ответ и
/// сбой записи кэша (`(кэш: …)`) — не среда: на них повтора нет.
const TRIGGERS_NET: &str = "кэш триггеров не обновлён (сеть:";
const TRIGGERS_DEADLINE: &str = "кэш триггеров не обновлён (срок:";
const FILE_REFS_NET: &str = "кэш file-refs не обновлён (сеть:";
const FILE_REFS_DEADLINE: &str = "кэш file-refs не обновлён (срок:";
/// Строка `hooks.log`: `session.json` и привязка не дописаны за `CRITICAL_WAIT_MAX` (остановка
/// диска).
const SKIP_CRITICAL: &str = "привязка MCP к сессии: запись не завершилась";

/// Строки журнала `log` говорят о пропуске работы по причине среды: строка из `skips` или
/// `HOOK_BUDGET_SPENT` (запрос не начат за сроком).
fn env_skipped(log: &str, skips: &[&str]) -> bool {
    skips
        .iter()
        .chain(&[zam_core::HOOK_BUDGET_SPENT])
        .any(|s| log.contains(s))
}

/// Хук ради действия (кэш, очередь) — условием, а не одним вызовом в пределах срока (M7.1,
/// задача 7): `run` — вызов хука с щедрым бюджетом, `done` — то же утверждение теста. Не выполнено
/// — повтор, только если вызов записал в `hooks.log` пропуск по причине среды ([`env_skipped`]):
/// работа не потеряна (очередь, кэш на месте) и делается следующим вызовом, как в продукте. Без
/// такой строки — отказ сразу (повтор не прячет сбой хука), с ней — до [`ENV_RETRY_LIMIT`]. Только
/// где повтор события безвреден (как [`Proj::hook_best`]). Вывод — первого вызова.
///
/// Строки вызова — хвост журнала с длины до вызова. В него могут попасть и строки фонового
/// процесса прошлого вызова (`zam code sync --background` пишет в тот же журнал; в тестах автозапуск
/// выключен, [`Proj::auto_on`]).
fn until_hook_done(
    p: &Proj,
    what: &str,
    skips: &[&str],
    run: impl Fn() -> Output,
    done: impl Fn() -> bool,
) -> Output {
    let t = Instant::now();
    let mut since = p.log().len();
    let first = run();
    while !done() {
        let log = p.log();
        // журнал короче прежнего — ротация по размеру (`LOG_MAX`): файл новый, читать с начала
        let new = if log.len() < since {
            log.as_str()
        } else {
            log.get(since..).unwrap_or(log.as_str())
        };
        assert!(
            env_skipped(new, skips),
            "{what}: не выполнено, пропуска по причине среды нет; hooks.log вызова: {new}"
        );
        assert!(
            t.elapsed() < ENV_RETRY_LIMIT,
            "{what}: не выполнено за {:?}; hooks.log вызова: {new}",
            t.elapsed()
        );
        eprintln!(
            "ZAM_TIMING {what}: хук пропустил работу по причине среды, повтор: {}",
            new.trim()
        );
        since = log.len();
        run();
    }
    first
}

/// Кэш триггеров вручную: один `file_glob`, один `command_regex`, один `error_regex`.
fn write_cache(p: &Proj, server: &str) {
    let t = |id: &str, kind: &str, pattern: &str, title: &str| {
        json!({"id": format!("t{id}"), "entry_id": format!("E{id}"), "type": kind,
               "pattern": pattern, "tools": null, "title": title, "insight_kind": "gotcha",
               "certainty": "theorem", "space": "knowledge"})
    };
    let c = json!({
        "etag": "e1", "fetched_at": "2026-10-27T00:00:00Z", "server": server, "solution": G,
        "triggers": [
            t("1", "file_glob", "**/*.sh", "Скрипты — только LF"),
            t("2", "command_regex", "^git push --force", "Не форсить main"),
            t("3", "error_regex", "bad interpreter", "CRLF в shebang"),
        ],
    });
    std::fs::create_dir_all(p.cache()).unwrap();
    std::fs::write(p.cache().join("triggers.json"), c.to_string()).unwrap();
}

fn write_ev(p: &Proj, session: &str, file: &str) -> Value {
    p.ev(
        "PreToolUse",
        session,
        json!({"tool_name": "Write", "tool_use_id": "u1",
               "tool_input": {"file_path": p.repo.join(file), "content": "#!/bin/sh\n"}}),
    )
}

/// Д3 живой проверки 2026-12-09 (поправка 0.0.37-m9.1.1): `zam hook … --agent codex`, запущенный
/// моделью командой (есть `CODEX_TOOL_CALL_ID`), ничего не делает — пустой вывод, подсказка в
/// stderr, сессии нет; тот же хук без переменной (его зовёт Codex) — работает.
#[test]
fn codex_hook_from_model_command_skipped() {
    let _g = serial();
    let p = Proj::new("codex-model-hook", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let ev = p.ev(
        "PreToolUse",
        "codex-direct-1-ledger-repair",
        json!({
        "tool_name": "Bash", "tool_input": {"command": "git push --force origin"}}),
    );
    let (o, _) = p.hook_env(
        DEAD,
        "pre-tool",
        "codex",
        ev.to_string().as_bytes(),
        &[("CODEX_TOOL_CALL_ID", "call_fx_1")],
    );
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).trim().is_empty());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("вызов пропущен"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let (o, _) = p.hook_env(DEAD, "pre-tool", "codex", ev.to_string().as_bytes(), &[]);
    assert!(o.status.success());
    assert!(!String::from_utf8_lossy(&o.stderr).contains("вызов пропущен"));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("Не форсить main"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

/// Сервер выключен: `pre-tool` сопоставляет маску по кэшу без сети; 100 запусков — p95 в
/// журнал этапа (R3: ≤ 200 мс).
#[test]
fn pre_tool_matches_glob_from_cache_without_network() {
    let _g = serial();
    let p = Proj::new("pre-offline", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let (o, _) = p.hook_at(
        DEAD,
        "pre-tool",
        "claude",
        write_ev(&p, "s1", "scripts/deploy.sh")
            .to_string()
            .as_bytes(),
    );
    let c = context(&o, "PreToolUse");
    assert_eq!(
        c,
        "ZeroAIMemory: для **/*.sh: Скрипты — только LF [gotcha·th] i:E1"
    );
    // команда — command_regex; не совпало — тишина
    let bash = |cmd: &str, s: &str| {
        p.ev(
            "PreToolUse",
            s,
            json!({"tool_name": "Bash", "tool_input": {"command": cmd}}),
        )
    };
    let (o, _) = p.hook_at(
        DEAD,
        "pre-tool",
        "claude",
        bash("git push --force origin", "s1").to_string().as_bytes(),
    );
    assert!(context(&o, "PreToolUse").contains("Не форсить main [gotcha·th] i:E2"));
    let (o, _) = p.hook_at(
        DEAD,
        "pre-tool",
        "claude",
        bash("ls -la", "s1").to_string().as_bytes(),
    );
    empty(&o);
    let (o, _) = p.hook_at(
        DEAD,
        "pre-tool",
        "claude",
        write_ev(&p, "s1", "src/a.rs").to_string().as_bytes(),
    );
    empty(&o);
}

#[test]
fn pre_tool_under_50ms() {
    let _g = serial();
    let p = Proj::new("pre-timing", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let (mut times, mut idle) = (Vec::new(), Vec::new());
    for i in 0..100 {
        let v = write_ev(&p, &format!("t{i}"), "scripts/deploy.sh").to_string();
        let (o, t) = p.hook_times(DEAD, "pre-tool", "claude", v.as_bytes());
        assert!(context(&o, "PreToolUse").contains("i:E1"));
        times.push(t);
        idle.push(p.idle("pre-tool"));
    }
    let inner: Vec<Duration> = times.iter().map(|t| t.inner).collect();
    let q = p95(inner.clone());
    let min = inner.iter().min().unwrap();
    eprintln!(
        "ZAM_TIMING pre-tool внутри процесса p95={q:?} min={min:?} (100 запусков); процесс целиком p95={:?}",
        p95(times.iter().map(|t| t.outer).collect())
    );
    // бюджет `pre-tool` §10.3 — 50 мс от старта процесса: медиана — в бюджете, p95 — ×4
    let budget = Duration::from_millis(budget_ms("pre-tool"));
    assert_series("pre-tool", inner, budget, max_for("pre-tool"), &idle);
    assert_launch("pre-tool", &times, &idle);
}

/// Запись показывается не больше раза за сессию; другая сессия — снова; Write отмечает правку.
#[test]
fn pre_tool_once_per_session() {
    let _g = serial();
    let p = Proj::new("pre-once", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let run = |s: &str, f: &str| {
        p.hook_at(
            DEAD,
            "pre-tool",
            "claude",
            write_ev(&p, s, f).to_string().as_bytes(),
        )
        .0
    };
    assert!(context(&run("a", "x.sh"), "PreToolUse").contains("i:E1"));
    empty(&run("a", "y/z.sh"));
    assert!(context(&run("b", "x.sh"), "PreToolUse").contains("i:E1"));
    let shown: Value = serde_json::from_str(
        &std::fs::read_to_string(p.session_file("shown", "a", ".json").unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(shown["shown"], json!(["E1"]));
    // факт правки — отдельный маркер (m-2)
    assert!(p.session_file("edits", "a", "").is_some());
    // Bash правкой не считается
    let bash = p.ev(
        "PreToolUse",
        "c",
        json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
    );
    p.hook_at(DEAD, "pre-tool", "claude", bash.to_string().as_bytes());
    assert!(p.session_file("edits", "c", "").is_none());
}

/// Пути `file_path` нормализуются (`.`, `..`); путь выше корня — не сопоставляется (fix round 2).
#[test]
fn pre_tool_normalizes_paths() {
    let _g = serial();
    let p = Proj::new("pre-norm", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let run = |s: &str, f: &str| {
        p.hook_at(
            DEAD,
            "pre-tool",
            "claude",
            write_ev(&p, s, f).to_string().as_bytes(),
        )
        .0
    };
    assert!(context(&run("n1", "a/./b/../deploy.sh"), "PreToolUse").contains("i:E1"));
    empty(&run("n2", "../outside.sh"));
    empty(&run("n3", "a/../../outside.sh"));
}

/// Хук из подкаталога решения с `solution.toml` в монорепо: корень — каталог решения, а не
/// корень git (fix round 2).
#[test]
fn hook_root_is_solution_dir_in_monorepo() {
    let _g = serial();
    let p = Proj::new("monorepo", DEAD, "zam_x");
    // монорепо: .git наверху, решение M0 (`solution.toml`) — в svc/
    let mono = p.repo.join("mono");
    let svc = mono.join("svc");
    let cwd = svc.join("src");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(mono.join(".git"), "gitdir: x").unwrap();
    std::fs::write(
        svc.join("solution.toml"),
        format!("agent_solution_id = \"{G}\"\nname = \"svc\"\n"),
    )
    .unwrap();
    let c = json!({
        "etag": "e1", "fetched_at": "x", "server": DEAD, "solution": G,
        "triggers": [{"id": "t9", "entry_id": "E9", "type": "file_glob", "pattern": "scripts/*.sh",
                      "tools": null, "title": "Скрипты svc", "insight_kind": "gotcha",
                      "certainty": null, "space": "knowledge"}],
    });
    std::fs::create_dir_all(svc.join(".zeroaimemory/cache")).unwrap();
    std::fs::write(svc.join(".zeroaimemory/cache/triggers.json"), c.to_string()).unwrap();
    let ev = json!({
        "session_id": "m1", "cwd": cwd, "hook_event_name": "PreToolUse", "tool_name": "Write",
        "tool_input": {"file_path": svc.join("scripts/run.sh"), "content": "x"},
    });
    let (o, _) = p.hook_at(DEAD, "pre-tool", "claude", ev.to_string().as_bytes());
    assert!(context(&o, "PreToolUse").contains("для scripts/*.sh: Скрипты svc"));
    // без .zeroaimemory/ в svc корень находится по solution.toml
    std::fs::remove_dir_all(svc.join(".zeroaimemory")).unwrap();
    let ev2 = json!({
        "session_id": "m2", "cwd": cwd, "hook_event_name": "PreToolUse", "tool_name": "Write",
        "tool_input": {"file_path": svc.join("a.txt"), "content": "x"},
    });
    p.hook_at(DEAD, "pre-tool", "claude", ev2.to_string().as_bytes());
    let marker = std::fs::read_dir(svc.join(".zeroaimemory/cache"))
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("edits-m2-"));
    assert!(marker, "маркер правок — в кэше каталога решения");
}

/// Codex `apply_patch` (I-3): пути — из заголовков патча, правка отмечается.
#[test]
fn pre_tool_codex_apply_patch_paths() {
    let _g = serial();
    let p = Proj::new("pre-patch", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let patch = "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-a\n+b\n*** Add File: scripts/deploy.sh\n+#!/bin/sh\n*** End Patch\n";
    let ev = p.ev(
        "PreToolUse",
        "px",
        json!({"tool_name": "apply_patch", "tool_use_id": "c1",
               "tool_input": {"command": patch}}),
    );
    let (o, _) = p.hook_at(DEAD, "pre-tool", "codex", ev.to_string().as_bytes());
    let c = context(&o, "PreToolUse");
    assert!(c.contains("для **/*.sh: Скрипты — только LF"), "{c}");
    // command_regex к тексту патча не применяется
    assert!(!c.contains("i:E2"), "{c}");
    assert!(p.session_file("edits", "px", "").is_some());
    // патч без подходящих файлов — тишина, но правка отмечена
    let ev = p.ev(
        "PreToolUse",
        "py",
        json!({"tool_name": "apply_patch",
               "tool_input": {"command": "*** Begin Patch\n*** Delete File: a.txt\n*** End Patch\n"}}),
    );
    empty(
        &p.hook_at(DEAD, "pre-tool", "codex", ev.to_string().as_bytes())
            .0,
    );
    assert!(p.session_file("edits", "py", "").is_some());
}

/// ETag `GET /triggers` решения теста — как его видит сервер.
fn triggers_etag(p: &Proj) -> String {
    let r = http()
        .get(&format!("{}/api/v1/triggers?solution={G}", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .call()
        .unwrap();
    let v: Value = serde_json::from_str(&r.into_body().read_to_string().unwrap()).unwrap();
    v["etag"]
        .as_str()
        .unwrap_or_else(|| panic!("{v}"))
        .to_string()
}

/// `session-start`: сессия на сервере, дайджест с ловушкой, кэш триггеров с ETag; повтор —
/// `If-None-Match` (304: кэш не переписывается составом), новый триггер — новый ETag (ETag
/// сервера). Действия хука — условием ([`until_hook_done`]), а не одним вызовом в сроке.
#[test]
fn session_start_outputs_digest_and_refreshes_cache_with_etag() {
    let _g = serial();
    let (url, tok) = start("session-start");
    let p = Proj::new("session-start", &url, &tok);
    std::fs::write(
        p.repo.join("CLAUDE.md"),
        "<!-- zeroaimemory:begin v1 -->\nZeroAIMemoryUrl=http://x\n<!-- zeroaimemory:end -->\n",
    )
    .unwrap();
    let id = p.insight(
        "Скрипты — только LF",
        "gotcha",
        "solution",
        &["file_glob:**/*.sh"],
    );
    let ev = p.ev(
        "SessionStart",
        "ss-1",
        json!({"source": "startup", "model": "m"}),
    );
    let path = p.cache().join("triggers.json");
    let read =
        || -> Value { serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap() };
    // дайджест — первого вызова; кэш, пропущенный по причине среды, дописывает повтор
    // ([`until_hook_done`]: дайджест повтора не проверяется — запись уже показана в сессии)
    let first = until_hook_done(
        &p,
        "session-start: кэш триггеров",
        &[TRIGGERS_NET, TRIGGERS_DEADLINE],
        || p.hook("session-start", &ev),
        || path.is_file(),
    );
    let c = context(&first, "SessionStart");
    assert!(
        c.contains(&format!("Скрипты — только LF [gotcha·hyp] i:{id}")),
        "{c}"
    );
    // R2: блок v1 устарел — сервер напоминает
    assert!(
        c.contains(&format!(
            "устарел (v1 → v{})",
            zam_core::AGENT_BLOCK_VERSION
        )),
        "{c}"
    );
    let s = p.session("ss-1");
    assert_eq!(s["agent"], "claude-code", "{s}");
    assert_eq!(s["solution"], G, "{s}");
    assert_eq!(s["machine"], "hook-box", "{s}");
    let c1 = read();
    assert_eq!(c1["server"], url.as_str());
    assert_eq!(c1["solution"], G);
    assert_eq!(c1["triggers"][0]["entry_id"], id.as_str(), "{c1}");
    let etag = c1["etag"].as_str().unwrap().to_string();
    assert!(!etag.is_empty());
    assert_eq!(etag, triggers_etag(&p), "кэш — ETag сервера");
    // 304: подменённый состав остаётся — значит, ответ без тела
    let mut tampered = c1.clone();
    tampered["triggers"] = json!([]);
    tampered["fetched_at"] = json!("2000-01-01T00:00:00Z");
    std::fs::write(&path, tampered.to_string()).unwrap();
    until_hook_done(
        &p,
        "session-start: 304",
        &[TRIGGERS_NET, TRIGGERS_DEADLINE],
        || p.hook("session-start", &ev),
        || read()["fetched_at"] != "2000-01-01T00:00:00Z",
    );
    let c2 = read();
    assert_eq!(c2["etag"], etag.as_str());
    assert_eq!(c2["triggers"], json!([]));
    assert_ne!(c2["fetched_at"], "2000-01-01T00:00:00Z");
    // новый триггер — новый ETag и состав: ETag сервера сменился сразу (считается синхронно из
    // строк базы), кэш хука — ровно он (флейк CI: «etag не сменился», журнал M5.5, п. 10)
    p.insight(
        "Не форсить main",
        "failure",
        "global",
        &["command_regex:^git push --force"],
    );
    let fresh = triggers_etag(&p);
    assert_ne!(fresh, etag, "ETag сервера после нового триггера");
    let session = p.cache().join("session.json");
    until_hook_done(
        &p,
        "session-start: новый ETag",
        &[TRIGGERS_NET, TRIGGERS_DEADLINE, SKIP_CRITICAL],
        || p.hook("session-start", &ev),
        || {
            read()["etag"] == fresh.as_str()
                && std::fs::read_to_string(&session).is_ok_and(|s| s.contains("ss-1"))
        },
    );
    let c3 = read();
    assert_ne!(c3["etag"], etag.as_str());
    assert_eq!(c3["etag"], fresh.as_str());
    assert_eq!(c3["triggers"].as_array().unwrap().len(), 2, "{c3}");
    // настройки сервера (R5) и текущая сессия для CLI
    let h: Value =
        serde_json::from_str(&std::fs::read_to_string(p.cache().join("hooks.json")).unwrap())
            .unwrap();
    assert_eq!(h["hooks"]["pre_tool"], true, "{h}");
    assert!(
        std::fs::read_to_string(p.cache().join("session.json"))
            .unwrap()
            .contains("ss-1")
    );
    // `zam triggers sync` — принудительно
    std::fs::write(&path, tampered.to_string()).unwrap();
    let o = p.zam(&["triggers", "sync"], b"");
    assert!(ok(&o).contains("триггеров: 2"), "{}", out(&o));
    assert_eq!(read()["triggers"].as_array().unwrap().len(), 2);
}

/// M7.1, задача 7 (ревью, Important 1): причина в строке «кэш … не обновлён» — `(ответ: 500)` у
/// ответа сервера с ошибкой (без текста ответа, §10.7) и `(сеть: …)` или `(срок: …)` у
/// недоступного сервера. Первое средой не считается — [`until_hook_done`] на нём хук не повторяет
/// и падает сразу, второе считается.
#[test]
fn cache_refresh_failure_reason_in_log() {
    let _g = serial();
    let (bad, _) = common::stub(
        500,
        r#"{"type":"/problems/internal","status":500,"detail":"тайна ответа"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("refresh-reason", &bad, "zam_x");
    let ev = p.ev("SessionStart", "rr-1", json!({"source": "startup"}));
    let (o, _) = p.hook_content(&bad, "session-start", "claude", ev.to_string().as_bytes());
    ok(&o);
    let log = p.log();
    for what in ["кэш триггеров не обновлён", "кэш file-refs не обновлён"]
    {
        let line = log
            .lines()
            .find(|l| l.contains(what))
            .unwrap_or_else(|| panic!("нет строки «{what}»: {log}"));
        assert!(line.ends_with(&format!("{what} (ответ: 500)")), "{line}");
    }
    assert!(
        !log.lines()
            .filter(|l| l.contains("не обновлён"))
            .any(|l| l.contains("тайна")),
        "текст ответа в строке кэша: {log}"
    );
    let env = [
        TRIGGERS_NET,
        TRIGGERS_DEADLINE,
        FILE_REFS_NET,
        FILE_REFS_DEADLINE,
    ];
    assert!(!env_skipped(&log, &env), "ответ 500 — не среда: {log}");
    // сервер недоступен — сеть или срок (на Windows отказ закрытого порта приходит позже срока):
    // причина — в самой строке кэша, а не в любой строке журнала (`HOOK_BUDGET_SPENT` другой
    // строки её не заменяет; финальное ревью M7.1, отложенный Minor задачи 7)
    let dead = Proj::new("refresh-reason-dead", DEAD, "zam_x");
    let ev = dead.ev("SessionStart", "rr-2", json!({"source": "startup"}));
    let _ = dead.hook_at(DEAD, "session-start", "claude", ev.to_string().as_bytes());
    let log = dead.log();
    assert!(env_skipped(&log, &env), "недоступный сервер — среда: {log}");
    for (what, net, deadline) in [
        ("кэш триггеров не обновлён", TRIGGERS_NET, TRIGGERS_DEADLINE),
        (
            "кэш file-refs не обновлён",
            FILE_REFS_NET,
            FILE_REFS_DEADLINE,
        ),
    ] {
        let line = log
            .lines()
            .find(|l| l.contains(what))
            .unwrap_or_else(|| panic!("нет строки «{what}»: {log}"));
        assert!(
            line.contains(net) || line.contains(deadline),
            "причина не сеть и не срок: {line}"
        );
    }
}

/// M6, задача 5 (A): привязка `zam mcp` к сессии (цепочка предков и файл `agent-<pid>.json`)
/// и прочая локальная уборка хука не тратят бюджет `session-start` до запроса: после `compact`
/// пакет восстановления приходит с сервера, даже когда привязка пишется медленно (подмена
/// `ZAM_TEST_BINDING_STALL_MS`, фича `test-hooks`), в том числе в проекте без файла привязки.
/// Раньше уборка шла до запроса, и задержка ≥ 270 мс давала «бюджет исчерпан» и пакет без
/// сервера (пилот ТС-2, `sh-01` r1: 1543 → 80 токенов).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn session_start_compact_budget_kept_with_slow_binding() {
    let _g = serial();
    let (url, tok) = start("ss-compact-budget");
    let p = Proj::new("ss-compact-budget", &url, &tok);
    let id = p.insight("Миграции — под замком", "gotcha", "solution", &[]);
    assert!(
        std::fs::read_dir(p.cache())
            .map(|rd| rd
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().starts_with("agent-")))
            .unwrap_or(true),
        "в проекте ещё нет файла привязки"
    );
    let ev = p.ev("SessionStart", "ss-compact", json!({"source": "compact"}));
    let mut c = p.cmd(&url);
    c.env("ZAM_TEST_BINDING_STALL_MS", "600")
        .args(["hook", "session-start", "--agent", "claude"])
        .write_stdin(ev.to_string().into_bytes());
    let t = Instant::now();
    let o = c.output().unwrap();
    let took = t.elapsed();
    let log = p.log();
    assert!(!log.contains(zam_core::HOOK_BUDGET_SPENT), "{log}");
    let text = context(&o, "SessionStart");
    assert!(
        text.contains(&format!("i:{id}")),
        "пакет восстановления сервера: {text}\n{log}"
    );
    // хук ждёт запись привязки (ревью задачи 5, I-1), но не дольше потолка 1,5 с
    assert!(
        took < max_for("session-start") + Duration::from_millis(1500),
        "{took:?}"
    );
    // после выхода хука привязка `zam mcp` и `session.json` — уже новой сессии (§7.1)
    assert_eq!(binding_session(&p).as_deref(), Some("ss-compact"));
    let cur = std::fs::read_to_string(p.cache().join("session.json")).unwrap();
    assert!(cur.contains("ss-compact"), "{cur}");
    // `/clear` — новая сессия того же агента: привязка перезаписана, хотя запись медленная
    let ev = p.ev("SessionStart", "ss-after-clear", json!({"source": "clear"}));
    let mut c = p.cmd(&url);
    c.env("ZAM_TEST_BINDING_STALL_MS", "600")
        .args(["hook", "session-start", "--agent", "claude"])
        .write_stdin(ev.to_string().into_bytes());
    c.output().unwrap();
    assert_eq!(binding_session(&p).as_deref(), Some("ss-after-clear"));
    let cur = std::fs::read_to_string(p.cache().join("session.json")).unwrap();
    assert!(cur.contains("ss-after-clear"), "{cur}");
}

/// Сессия из файла привязки `zam mcp` (`agent-<pid>.json`): у `zam` в тесте агента среди
/// предков нет, файл пишется на непосредственного родителя — процесс теста.
fn binding_session(p: &Proj) -> Option<String> {
    let f = p.cache().join(format!("agent-{}.json", std::process::id()));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(f).ok()?).ok()?;
    v["session_id"].as_str().map(str::to_string)
}

/// Ревью задачи 5, I-1: уборка большого кэша (`gc_cache` тысяч просроченных файлов) идёт после
/// записи привязки и не задерживает её: после выхода хука привязка — новой сессии, хук не
/// ждёт уборку дольше бюджета.
///
/// Две части (ревью 17b-http). Настоящая уборка 3000 файлов: привязка — новой сессии, бюджет
/// запросов цел; время одиночного замера не сверяется — на занятом HDD уборка и записи хука
/// делят один каталог, и хук выходил на 1,6–3,4 с без всякого ожидания уборки. Суть — подменой
/// `ZAM_TEST_GC_STALL_MS`: уборка «идёт» 30 с, а привязка записана (значит, до уборки), и хук
/// вышел на порядок раньше её конца (значит, не ждал).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn session_start_big_cache_gc_does_not_delay_binding() {
    let _g = serial();
    let (url, tok) = start("ss-big-gc");
    let p = Proj::new("ss-big-gc", &url, &tok);
    std::fs::create_dir_all(p.cache()).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
    for i in 0..3000 {
        let f = p
            .cache()
            .join(format!("shown-old-{i}-0000000{}.json", i % 10));
        std::fs::write(&f, "{}").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    // прогрев: первый запуск нового бинарника на Windows проверяет антивирус
    p.zam(&["--version"], b"");
    let ev = p.ev("SessionStart", "ss-big", json!({"source": "startup"}));
    let (o, _) = p.hook_at(&url, "session-start", "claude", ev.to_string().as_bytes());
    assert!(o.status.success());
    assert_eq!(binding_session(&p).as_deref(), Some("ss-big"));
    let log = p.log();
    assert!(!log.contains(zam_core::HOOK_BUDGET_SPENT), "{log}");
    // уборка занята 30 с: привязка новой сессии того же агента (`clear`) уже записана, хук
    // уборку не ждал (ждал бы — шёл бы 30 с; запись привязки после уборки — хук ждал бы её до
    // потолка 1,5 с и вышел со старой привязкой и строкой в журнале)
    let ev = p.ev("SessionStart", "ss-big-2", json!({"source": "clear"}));
    let (o, t) = p.hook_env(
        &url,
        "session-start",
        "claude",
        ev.to_string().as_bytes(),
        &[("ZAM_TEST_GC_STALL_MS", STALL_MS)],
    );
    assert!(o.status.success());
    let log = p.log();
    assert_eq!(binding_session(&p).as_deref(), Some("ss-big-2"), "{log}");
    assert!(!log.contains("привязка MCP к сессии"), "{log}");
    assert!(
        t.inner <= LATE_THREAD_MAX,
        "хук ждал уборку кэша: {:?} при паузе уборки 30 с: {log}",
        t.inner
    );
}

/// `PostToolUseFailure`: `error_regex` — с сервером и (сервер выключен) по кэшу.
#[test]
fn post_tool_failure_error_regex_hint() {
    let _g = serial();
    let (url, tok) = start("post-failure");
    let p = Proj::new("post-failure", &url, &tok);
    let id = p.insight(
        "CRLF в shebang",
        "failure",
        "global",
        &["error_regex:bad interpreter"],
    );
    let ev = p.ev(
        "PostToolUseFailure",
        "pf-1",
        json!({"tool_name": "Bash", "tool_input": {"command": "./deploy.sh"},
               "error": "Exit code 126\n/bin/bash^M: bad interpreter: No such file or directory"}),
    );
    let c = context(&p.hook("post-tool", &ev), "PostToolUseFailure");
    let line =
        format!("ZeroAIMemory: эта ошибка уже разбиралась: CRLF в shebang [failure·hyp] i:{id}");
    assert!(c.contains(&line), "{c}");
    assert_eq!(c.matches(&format!("i:{id}")).count(), 1, "без дублей: {c}");
    // повторная ошибка — снова подсказка
    assert!(context(&p.hook("post-tool", &ev), "PostToolUseFailure").contains(&line));
    // кэш с тем же error_regex: локальная и серверная подсказки не дублируются
    p.hook(
        "session-start",
        &p.ev("SessionStart", "pf-1", json!({"source": "startup"})),
    );
    let c = context(&p.hook("post-tool", &ev), "PostToolUseFailure");
    assert_eq!(c.matches(&format!("i:{id}")).count(), 1, "без дублей: {c}");
    // сервер выключен: кэш того же адреса — локальная подсказка. Замер — в новой сессии: сроки
    // хуков закреплены за сессией на её старте (M8.7 §2.2), а `pf-1` начата без сроков агента
    // (бюджет 1700 мс; отказ соединения с закрытым портом на Windows — около 2 с)
    write_cache(&p, DEAD);
    let mut ev = ev.clone();
    ev["session_id"] = json!("pf-2");
    let (o, d) = p.hook_best(DEAD, "post-tool", "claude", ev.to_string().as_bytes());
    let c = context(&o, "PostToolUseFailure");
    assert!(
        c.contains("эта ошибка уже разбиралась: CRLF в shebang [gotcha·th] i:E3"),
        "{c}"
    );
    assert!(d <= max_inner("post-tool"), "{d:?}");
    // другая ошибка — тишина
    let other = p.ev(
        "PostToolUseFailure",
        "pf-1",
        json!({"tool_name": "Bash", "error": "permission denied"}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", other.to_string().as_bytes())
            .0,
    );
}

/// Codex: `PostToolUse` с непустым `tool_response.stderr`; пустой stderr — тишина.
#[test]
fn post_tool_codex_stderr_hint() {
    let _g = serial();
    let (url, tok) = start("post-codex");
    let p = Proj::new("post-codex", &url, &tok);
    let id = p.insight(
        "CRLF в shebang",
        "failure",
        "global",
        &["error_regex:bad interpreter"],
    );
    let ev = |stderr: &str| {
        p.ev(
            "PostToolUse",
            "pc-1",
            json!({"tool_name": "Bash", "tool_input": {"command": "./deploy.sh"},
                   "tool_response": {"stdout": "", "stderr": stderr}}),
        )
    };
    let (o, _) = p.hook_content(
        &url,
        "post-tool",
        "codex",
        ev("/bin/bash^M: bad interpreter").to_string().as_bytes(),
    );
    let c = context(&o, "PostToolUse");
    assert!(c.contains(&format!("i:{id}")), "{c}");
    let (o, _) = p.hook_content(&url, "post-tool", "codex", ev("").to_string().as_bytes());
    empty(&o);
}

/// Сессия входов хука Codex 0.174 из фикстур `fixtures/codex-0.174/`.
const CODEX_0174_SESSION: &str = "019af2c1-0000-7000-8000-0000000000c2";

/// Вход хука Codex 0.174 из фикстуры `tests/fixtures/codex-0.174/<name>` (форма входа и строк
/// журнала — по исходникам тега `rust-v0.174.0`: `PostToolUseCommandInput`,
/// `ExecCommandToolOutput::post_tool_use_response` — `tool_response` только строка вывода):
/// журнал сессии `transcript.jsonl` того же каталога — копией в проект, `transcript_path` и
/// `cwd` — пути проекта.
fn codex_0174_ev(p: &Proj, name: &str) -> Value {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex-0.174");
    let t = p.repo.join("t.jsonl");
    std::fs::copy(dir.join("transcript.jsonl"), &t).unwrap();
    let mut v: Value = serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap();
    v["transcript_path"] = json!(t);
    v["cwd"] = json!(p.repo);
    v
}

/// M8.10 §17.6в п. 1: у Codex 0.174 `tool_response` Bash — строка вывода без кода; код 126 — из
/// журнала сессии: ошибка по выводу — подсказка `error_regex` из кэша (сервер выключен), событие
/// `error` и `cmd {ok: false}`.
#[test]
fn post_tool_codex_exit_code_output_is_error() {
    let _g = serial();
    let p = Proj::new("post-codex-0174", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let ev = codex_0174_ev(&p, "post-tool-bash-fail.json");
    assert!(ev["tool_response"].is_string(), "{ev}");
    let (o, _) = p.hook_content(DEAD, "post-tool", "codex", ev.to_string().as_bytes());
    let c = context(&o, "PostToolUse");
    assert!(
        c.contains("ZeroAIMemory: эта ошибка уже разбиралась: CRLF в shebang [gotcha·th] i:E3"),
        "{c}"
    );
    let e = events(&p, CODEX_0174_SESSION);
    assert_eq!(e.len(), 2, "{e:?}");
    assert_eq!(
        (e[0]["ev"].as_str(), e[0]["tool"].as_str()),
        (Some("error"), Some("Bash"))
    );
    assert!(
        e[0]["text"].as_str().unwrap().contains("bad interpreter"),
        "{e:?}"
    );
    assert_eq!(
        (
            e[1]["ev"].as_str(),
            e[1]["exe"].as_str(),
            e[1]["ok"].as_bool()
        ),
        (Some("cmd"), Some("deploy.sh"), Some(false))
    );
}

/// M8.10 §17.6в п. 1: код 0 в журнале Codex 0.174 — успех, хотя в выводе есть текст
/// `error_regex` («bad interpreter»): тишина и `cmd {ok: true}`.
#[test]
fn post_tool_codex_exit_zero_ok() {
    let _g = serial();
    let p = Proj::new("post-codex-0174-ok", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let ev = codex_0174_ev(&p, "post-tool-bash-ok.json");
    assert!(
        ev["tool_response"]
            .as_str()
            .unwrap()
            .contains("bad interpreter"),
        "{ev}"
    );
    empty(
        &p.hook_content(DEAD, "post-tool", "codex", ev.to_string().as_bytes())
            .0,
    );
    let e = events(&p, CODEX_0174_SESSION);
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(
        (
            e[0]["ev"].as_str(),
            e[0]["exe"].as_str(),
            e[0]["ok"].as_bool()
        ),
        (Some("cmd"), Some("make"), Some(true))
    );
}

/// M8.10 §17.6в п. 1, рецензия B Important 1: строки команды с `tool_use_id` нет в журнале Codex
/// (и после повтора) — команда успешна, как прежде; промахи сессии считаются в
/// `cache/codexexit-<сессия>.json`, на третьем подряд — одна строка `hooks.log` за сессию «код
/// выхода Codex не находится в журнале сессии …», четвёртый промах строки не добавляет.
#[test]
fn post_tool_codex_exit_code_missing_logged() {
    let _g = serial();
    let p = Proj::new("post-codex-0174-missing", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let ids: Vec<String> = (1..=4)
        .map(|i| format!("exec-00000000-0000-4000-8000-00000000000{i}"))
        .collect();
    for id in &ids {
        let mut ev = codex_0174_ev(&p, "post-tool-bash-fail.json");
        ev["tool_use_id"] = json!(id);
        empty(
            &p.hook_content(DEAD, "post-tool", "codex", ev.to_string().as_bytes())
                .0,
        );
    }
    let log = p.log();
    let lines: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("код выхода Codex"))
        .collect();
    assert_eq!(lines.len(), 1, "{log}");
    assert!(
        lines[0].contains(&format!(
            "код выхода Codex не находится в журнале сессии (промахов подряд: 3, последний \
             tool_use_id {}; всего промахов 3, найден 0) — дальше без повтора и без окна 4 МБ, \
             команды без кода считаются успешными; счёт — ",
            ids[2]
        )),
        "{log}"
    );
    let file = std::fs::read_dir(p.cache())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|f| {
            f.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("codexexit-"))
        })
        .expect("codexexit-<сессия>.json");
    let c: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        (&c["misses"], &c["missed"], &c["found"], &c["noted"]),
        (&json!(4), &json!(4), &json!(0), &json!(true)),
        "{c}"
    );
    let e = events(&p, CODEX_0174_SESSION);
    assert_eq!(e.len(), 4, "{e:?}");
    assert!(
        e.iter()
            .all(|e| e["ev"].as_str() == Some("cmd") && e["ok"].as_bool() == Some(true)),
        "{e:?}"
    );
}

/// `checkpoint`: напоминание одно за сессию и только после правок без записи в память;
/// `stop_hook_active` — тишина; запись через `zam` в сессии хуков снимает напоминание.
#[test]
fn checkpoint_reminds_once_and_respects_stop_hook_active() {
    let _g = serial();
    let (url, tok) = start("checkpoint");
    let p = Proj::new("checkpoint", &url, &tok);
    let start_s = |s: &str| {
        p.hook(
            "session-start",
            &p.ev("SessionStart", s, json!({"source": "startup"})),
        )
    };
    let stop = |s: &str, active: bool| {
        p.hook(
            "checkpoint",
            &p.ev(
                "Stop",
                s,
                json!({"stop_hook_active": active, "last_assistant_message": "x"}),
            ),
        )
    };
    start_s("cp-1");
    // правок не было — тишина
    empty(&stop("cp-1", false));
    p.hook("pre-tool", &write_ev(&p, "cp-1", "a.txt"));
    empty(&stop("cp-1", true));
    let v = hook_json(&stop("cp-1", false));
    assert_eq!(v["decision"], "block", "{v}");
    assert!(
        v["reason"].as_str().unwrap().contains("zam log changelog"),
        "{v}"
    );
    empty(&stop("cp-1", false));
    // PreCompact — без напоминания (m-3; с M8.5 у Claude Code — инструкция сводки); сервер
    // выключен — тишина
    start_s("cp-2");
    p.hook("pre-tool", &write_ev(&p, "cp-2", "a.txt"));
    let pc = p.ev(
        "PreCompact",
        "cp-2",
        json!({"trigger": "auto", "custom_instructions": ""}),
    );
    compact_quiet(&p.hook("checkpoint", &pc));
    let st = p.ev("Stop", "cp-2", json!({"stop_hook_active": false}));
    empty(
        &p.hook_at(DEAD, "checkpoint", "claude", st.to_string().as_bytes())
            .0,
    );
    // напоминание не израсходовано ни PreCompact, ни выключенным сервером
    assert_eq!(hook_json(&stop("cp-2", false))["decision"], "block");
    // сессии на сервере нет (404), маркер правок есть — напоминание (fix round 2), одно
    p.hook("pre-tool", &write_ev(&p, "cp-unknown", "a.txt"));
    assert_eq!(hook_json(&stop("cp-unknown", false))["decision"], "block");
    empty(&stop("cp-unknown", false));
    // запись агентом через CLI в текущей сессии хуков (session.json) — напоминания нет
    start_s("cp-3");
    p.hook("pre-tool", &write_ev(&p, "cp-3", "a.txt"));
    let o = p
        .cmd(&p.url)
        .env("CLAUDECODE", "1")
        .args(["log", "changelog", "--kind", "fix", "--title", "Итог"])
        .write_stdin("Сделано.\n")
        .output()
        .unwrap();
    ok(&o);
    assert!(p.session("cp-3")["memory_writes"].as_i64().unwrap() >= 1);
    empty(&stop("cp-3", false));
}

/// Задача журнала (M4.5 §3): `in_progress`, захваченная сессией, и правки — единственное
/// напоминание просит обновить `next_step`, даже если в память уже писали (захват — запись).
/// Задача `open` напоминания не вызывает. Заодно — `zam task new|claim|status|show|list`.
#[test]
fn checkpoint_reminds_next_step_for_claimed_task() {
    let _g = serial();
    let (url, tok) = start("checkpoint-task");
    let p = Proj::new("checkpoint-task", &url, &tok);
    let start_s = |s: &str| {
        p.hook(
            "session-start",
            &p.ev("SessionStart", s, json!({"source": "startup"})),
        )
    };
    let stop = |s: &str| {
        p.hook(
            "checkpoint",
            &p.ev("Stop", s, json!({"stop_hook_active": false})),
        )
    };
    let task = |envs: bool, args: &[&str]| {
        let mut c = p.cmd(&p.url);
        if envs {
            c.env("CLAUDECODE", "1");
        }
        c.args(["task"])
            .args(args)
            .write_stdin(
                "План.
",
            )
            .output()
            .unwrap()
    };
    let new_task = |title: &str| {
        id_of(&ok(&task(
            false,
            &["new", "--global", "--title", title, "--next", "первый шаг"],
        )))
    };
    // сессия с задачей в работе
    start_s("cp-t1");
    let t1 = new_task("Рефакторинг");
    let k1 = format!("k:{t1}");
    ok(&task(true, &["claim", &k1, "--ttl", "30"]));
    ok(&task(
        true,
        &["status", &k1, "in_progress", "--next", "второй шаг"],
    ));
    let card = ok(&task(false, &["show", &k1]));
    assert!(card.contains("[in_progress] «Рефакторинг»"), "{card}");
    assert!(card.contains("захвачена: сессия cp-t1"), "{card}");
    assert!(card.contains("далее: второй шаг"), "{card}");
    assert!(ok(&task(false, &["list", "--global"])).contains(&t1));
    let j = p.session("cp-t1");
    assert_eq!(j["claimed_tasks"][0]["id"], t1.as_str(), "{j}");
    assert!(j["memory_writes"].as_i64().unwrap() >= 2, "{j}");
    // без правок — тишина; с правками — напоминание о next_step, один раз (сервер до M8.7: у
    // задачи нет `updated_at`); сервер M8.7 (`updated_at` есть, шаг только что обновлён) —
    // тишина: о шаге напоминает застой (M8.7 §4.2), а не правка файла
    empty(&stop("cp-t1"));
    p.hook("pre-tool", &write_ev(&p, "cp-t1", "a.txt"));
    if j["claimed_tasks"][0]["updated_at"].is_null() {
        let v = hook_json(&stop("cp-t1"));
        assert_eq!(v["decision"], "block", "{v}");
        let reason = v["reason"].as_str().unwrap();
        assert!(
            reason.contains(&format!("обнови next_step задачи {k1} («Рефакторинг»)")),
            "{reason}"
        );
        assert!(
            !reason.contains("zam log changelog"),
            "в память уже писали: {reason}"
        );
    }
    empty(&stop("cp-t1"));
    // захваченная, но не in_progress — напоминания нет
    start_s("cp-t2");
    let t2 = new_task("Только открыта");
    // без агентского окружения сессии нет — захват невозможен (400), задача свободна
    let o = task(false, &["claim", &format!("k:{t2}")]);
    assert_ne!(o.status.code(), Some(0));
    ok(&task(true, &["claim", &format!("k:{t2}")]));
    p.hook("pre-tool", &write_ev(&p, "cp-t2", "a.txt"));
    empty(&stop("cp-t2"));
    // чужая сессия: захваченная в cp-t1 задача занята — код 4
    let o = {
        let mut c = p.cmd(&p.url);
        c.env("CLAUDECODE", "1").env("ZAM_SESSION", "cp-t3");
        c.args(["task", "claim", &k1]).output().unwrap()
    };
    assert_eq!(
        o.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("cp-t1"));
}

/// Напоминание `Stop` (задача 5 M7.1, спецификация M7 §4.3.1 п. 5; задача памяти
/// `k:01M7XTYJKSE7RAHM1NWWE7EMYW`): заголовок захваченной задачи с ключом — маской `zam-secrets`
/// до обрезки: значения в напоминании нет, даже если сервер (старый) прислал его исходником.
#[test]
fn stop_reminder_title_masked() {
    let _g = serial();
    // фиктивный ключ собирается из частей: в исходнике его нет целиком (push protection)
    let key = format!("gh{}_{}", "p", "aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1eF3hJ5");
    let body = json!({"memory_writes": 0, "claimed_tasks": [
        {"id": "01M7ZZZZZZZZZZZZZZZZZZZZZZ", "title": format!("Ротация {key} на стенде"),
         "status": "in_progress"}]})
    .to_string();
    let (url, _seen) = common::stub_body(std::sync::Arc::new(
        move |_: &str, _: &str, _: usize, _: &Value| (200, body.clone(), Duration::ZERO),
    ));
    let p = Proj::new("stop-mask", &url, "zam_x");
    let s = "sm-1";
    // правка в сессии — маркер правок для напоминания
    ok(&p.hook("pre-tool", &write_ev(&p, s, "a.txt")));
    let v = hook_json(&p.hook(
        "checkpoint",
        &p.ev("Stop", s, json!({"stop_hook_active": false})),
    ));
    assert_eq!(v["decision"], "block", "{v}");
    let reason = v["reason"].as_str().unwrap();
    assert!(!reason.contains(&key), "{reason}");
    assert!(
        reason.contains("k:01M7ZZZZZZZZZZZZZZZZZZZZZZ («Ротация ‹secret› на стенде»)"),
        "{reason}"
    );
}

/// I-1: `zam` подставляет сессию хуков, только если его запустил агент (`CLAUDECODE=1`,
/// переменные Codex, `ZAM_AGENT=1`; Kimi Code — своя сессия из `KIMI_CODE_SESSION_ID`, M8.3);
/// явный `ZAM_SESSION` сильнее файла, `ZAM_SESSION=-` — без сессии; человек в терминале — без
/// сессии.
#[test]
fn cli_session_only_when_launched_by_agent() {
    let _g = serial();
    let (url, tok) = start("cli-session");
    let p = Proj::new("cli-session", &url, &tok);
    p.hook(
        "session-start",
        &p.ev("SessionStart", "hs-1", json!({"source": "startup"})),
    );
    let writes = |id: &str| p.session(id)["memory_writes"].as_i64().unwrap_or(0);
    let log = |envs: &[(&str, &str)], title: &str| {
        let mut c = p.cmd(&p.url);
        for (k, v) in envs {
            c.env(k, v);
        }
        let o = c
            .args(["log", "changelog", "--kind", "fix", "--title", title])
            .write_stdin("x\n")
            .output()
            .unwrap();
        ok(&o);
    };
    // человек: сессии нет, хотя session.json свежий
    log(&[], "человек");
    assert_eq!(writes("hs-1"), 0);
    // агенты
    log(&[("CLAUDECODE", "1")], "claude");
    let w1 = writes("hs-1");
    assert!(w1 >= 1, "{w1}");
    log(&[("CODEX_SANDBOX", "seatbelt")], "codex");
    let w2 = writes("hs-1");
    assert!(w2 > w1, "{w2}");
    log(&[("ZAM_AGENT", "1")], "явно");
    let w3 = writes("hs-1");
    assert!(w3 > w2, "{w3}");
    // M8.3: Kimi Code — `KIMI_CODE_SESSION_ID` из окружения его `Bash`: запись идёт в сессию
    // самого агента, а не в сессию свежего `session.json` (там hs-1)
    log(&[("KIMI_CODE_SESSION_ID", "session_k-1")], "kimi");
    assert!(writes("session_k-1") >= 1);
    assert_eq!(writes("hs-1"), w3);
    // ZAM_SESSION сильнее файла; «-» — без сессии
    log(
        &[("CLAUDECODE", "1"), ("ZAM_SESSION", "explicit-1")],
        "своя",
    );
    assert!(writes("explicit-1") >= 1);
    assert_eq!(writes("hs-1"), w3);
    log(&[("CLAUDECODE", "1"), ("ZAM_SESSION", "-")], "без");
    assert_eq!(writes("hs-1"), w3);
}

/// Токен отклонён (401: отозван, неверный, пользователь отключён): `session-start` говорит агенту
/// заменить токен, а не повторить позже; текст ответа сервера агенту не уходит (решение владельца
/// 2026-11-30).
#[test]
fn session_start_rejected_token_note() {
    let _g = serial();
    let (url, _seen) = common::stub(
        401,
        r#"{"title":"Unauthorized","status":401,"detail":"token revoked"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("token-401", &url, "zam_x");
    let ev = p.ev("SessionStart", "t401", json!({"source": "startup"}));
    let (o, _) = p.hook_at(&url, "session-start", "claude", ev.to_string().as_bytes());
    unavailable_only(&o);
    let c = context(&o, "SessionStart");
    assert!(
        c.contains("отклонил токен") && c.contains("zam init --token"),
        "{c}"
    );
    assert!(!c.contains("token revoked"), "{c}");
}

/// Токен без этого проекта в области (403 `/problems/token-scope`, M8.2 §1.4): `session-start`
/// говорит агенту, что нужен токен с этим проектом, — своя строка, не «повторите позже»; текст
/// ответа сервера агенту не уходит.
#[test]
fn session_start_token_scope_note() {
    let _g = serial();
    let (url, _seen) = common::stub(
        403,
        r#"{"type":"/problems/token-scope","title":"Forbidden","status":403,"detail":"scope-detail-marker"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("token-scope-403", &url, "zam_x");
    let ev = p.ev("SessionStart", "t403", json!({"source": "startup"}));
    let (o, _) = p.hook_at(&url, "session-start", "claude", ev.to_string().as_bytes());
    let c = context(&o, "SessionStart");
    // замер со сроками агента — первой строкой «сроки хуков старые» (M8.7 §2.2)
    let c = common::without_hooks_stale(&c);
    assert!(
        c.starts_with("ZeroAIMemory: токен не даёт доступа к этому проекту — дайджест и Rules не получены; нужен токен с этим проектом (`zam init --token <токен>`)")
            && !c.contains('\n'),
        "{c}"
    );
    assert!(!c.contains("scope-detail-marker"), "{c}");
    // прочий 403 — обычная строка «ответил ошибкой»
    let (url, _seen) = common::stub(
        403,
        r#"{"type":"about:blank","title":"Forbidden","status":403,"detail":"x"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("token-403-other", &url, "zam_x");
    let ev = p.ev("SessionStart", "t403b", json!({"source": "startup"}));
    let (o, _) = p.hook_at(&url, "session-start", "claude", ev.to_string().as_bytes());
    unavailable_only(&o);
    assert!(context(&o, "SessionStart").contains("HTTP 403"));
}

/// Сервер выключен: код 0, строка в `hooks.log`, время в пределе; вывод пуст, кроме
/// `session-start` — у него строка о несостоявшемся дайджесте (аудит 3, A19).
#[test]
fn fail_open_server_down_empty_exit_0() {
    let _g = serial();
    let p = Proj::new("fail-down", DEAD, "zam_x");
    let cases = [
        (
            "session-start",
            p.ev("SessionStart", "d1", json!({"source": "startup"})),
        ),
        (
            "prompt",
            p.ev(
                "UserPromptSubmit",
                "d1",
                json!({"prompt": "секретный промпт пользователя"}),
            ),
        ),
        (
            "post-tool",
            p.ev(
                "PostToolUseFailure",
                "d1",
                json!({"tool_name": "Bash", "error": "boom"}),
            ),
        ),
        (
            "checkpoint",
            p.ev("Stop", "d1", json!({"stop_hook_active": false})),
        ),
    ];
    for (k, v) in &cases {
        let (o, d) = p.hook_best(DEAD, k, "claude", v.to_string().as_bytes());
        if *k == "session-start" {
            // дайджеста нет — агенту одна строка, иначе сбой не отличить от тишины (аудит 3, A19);
            // причина — «недоступен» или «не ответил за срок»: на Windows отказ закрытого порта
            // приходит позже срока
            unavailable_only(&o);
        } else {
            empty(&o);
        }
        assert!(d <= max_inner(k), "{k}: {d:?}");
    }
    let log = p.log();
    assert!(
        log.contains("session-start") && log.contains("недоступен"),
        "{log}"
    );
    assert!(!log.contains("секретный промпт"), "{log}");
}

/// Мусор на stdin — тишина и код 0 у всех команд; неверные аргументы `zam hook` — тоже 0.
#[test]
fn fail_open_garbage_stdin() {
    let _g = serial();
    let p = Proj::new("fail-garbage", DEAD, "zam_x");
    for k in [
        "session-start",
        "prompt",
        "pre-tool",
        "post-tool",
        "checkpoint",
    ] {
        for stdin in [
            &b""[..],
            b"not json",
            b"[1,2,3]",
            b"{\"hook_event_name\": 5}",
            &[0xff, 0xfe, 0x00][..],
        ] {
            let (o, _) = p.hook_at(DEAD, k, "claude", stdin);
            empty(&o);
        }
    }
    let o = p.cmd(DEAD).args(["hook", "nope"]).output().unwrap();
    assert_eq!(o.status.code(), Some(0));
    let o = p
        .cmd(DEAD)
        .args(["hook", "pre-tool", "--agent", "nope"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
}

/// Неизвестное или чужое событие — тишина.
#[test]
fn fail_open_unknown_event() {
    let _g = serial();
    let p = Proj::new("fail-event", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let mut v = write_ev(&p, "u1", "x.sh");
    v["hook_event_name"] = json!("SomethingNew");
    empty(
        &p.hook_at(DEAD, "pre-tool", "claude", v.to_string().as_bytes())
            .0,
    );
    // событие другой команды
    v["hook_event_name"] = json!("PostToolUse");
    empty(
        &p.hook_at(DEAD, "pre-tool", "claude", v.to_string().as_bytes())
            .0,
    );
    v["hook_event_name"] = json!("PreToolUse");
    empty(
        &p.hook_at(DEAD, "checkpoint", "claude", v.to_string().as_bytes())
            .0,
    );
}

/// Огромный `tool_input.content` (3 МБ): читается 1 МБ, поля спасаются, подсказка есть.
#[test]
fn huge_tool_input_truncated_read() {
    let _g = serial();
    let p = Proj::new("huge", DEAD, "zam_x");
    write_cache(&p, DEAD);
    // порядок полей — как у Claude Code: tool_name и file_path раньше content
    let f = p.repo.join("big/deploy.sh");
    let stdin = format!(
        "{{\"session_id\":\"h1\",\"transcript_path\":\"t\",\"cwd\":{},         \"hook_event_name\":\"PreToolUse\",\"tool_name\":\"Write\",         \"tool_input\":{{\"file_path\":{},\"content\":\"{}\"}}}}",
        json!(p.repo),
        json!(f),
        "x".repeat(3 * 1024 * 1024)
    );
    let (o, d) = p.hook_at(DEAD, "pre-tool", "claude", stdin.as_bytes());
    assert!(context(&o, "PreToolUse").contains("i:E1"));
    assert!(d <= OTHER_MAX, "{d:?}");
}

/// Битый кэш: `pre-tool` молчит и пишет в журнал, `session-start` переписывает файл.
#[test]
fn corrupt_cache_is_ignored_and_rewritten() {
    let _g = serial();
    let (url, tok) = start("corrupt");
    let p = Proj::new("corrupt", &url, &tok);
    std::fs::create_dir_all(p.cache()).unwrap();
    let path = p.cache().join("triggers.json");
    std::fs::write(&path, "{не json").unwrap();
    empty(&p.hook("pre-tool", &write_ev(&p, "c1", "x.sh")));
    assert!(p.log().contains("кэш триггеров битый"), "{}", p.log());
    p.hook(
        "session-start",
        &p.ev("SessionStart", "c1", json!({"source": "startup"})),
    );
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(v["etag"].as_str().is_some_and(|e| !e.is_empty()), "{v}");
    assert_eq!(v["triggers"], json!([]));
    // временных файлов не осталось
    let left: Vec<_> = std::fs::read_dir(p.cache())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(left.is_empty());
}

/// Вывод — JSON `hookSpecificOutput` с событием из stdin у обоих агентов; Codex — тот же формат.
#[test]
fn output_is_valid_hook_json_with_event_name() {
    let _g = serial();
    let (url, tok) = start("output");
    let p = Proj::new("output", &url, &tok);
    // ловушка — в дайджест старта
    p.insight("Скрипты — только LF", "gotcha", "global", &[]);
    for i in 0..3 {
        p.insight(
            &format!("Квазар и пульсар, заметка {i}"),
            "discovery",
            "global",
            &[],
        );
    }
    let ss = p.ev("SessionStart", "o1", json!({"source": "startup"}));
    for agent in ["claude", "codex"] {
        // формат — со щедрым бюджетом (содержимое); время — отдельным вызовом с бюджетом продукта
        let (o, _) = p.hook_roomy(&url, "session-start", agent, &ss);
        let s = ok(&o);
        assert_eq!(s.lines().count(), 1, "{s}");
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 1, "{v}");
        assert_eq!(v["hookSpecificOutput"].as_object().unwrap().len(), 2, "{v}");
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
        let (o, d) = p.hook_best(&url, "session-start", agent, ss.to_string().as_bytes());
        ok(&o);
        assert!(d <= max_inner("session-start"), "{agent}: {d:?}");
    }
    // prompt: подсказка (повтор в той же сессии сервер гасит — каждый раз новая сессия)
    let mut found = None;
    for i in 0..5 {
        let pr = p.ev(
            "UserPromptSubmit",
            &format!("op{i}"),
            json!({"prompt": "почему квазар светит"}),
        );
        let (o, d) = p.hook_roomy(&url, "prompt", "claude", &pr);
        assert_eq!(o.status.code(), Some(0));
        if !out(&o).trim().is_empty() {
            found = Some((context(&o, "UserPromptSubmit"), d));
            break;
        }
    }
    let (c, d) = found.expect("prompt без подсказки за 5 попыток");
    assert!(c.contains("Квазар и пульсар"), "{c}");
    eprintln!("ZAM_TIMING prompt (тёплый) {d:?}");
}

/// R5: `[hooks]` проекта сильнее домашнего; выключено на сервере (кэш) — выключено.
#[test]
fn hooks_settings_disable_types() {
    let _g = serial();
    let p = Proj::new("settings", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let pre = |s: &str| {
        p.hook_at(
            DEAD,
            "pre-tool",
            "claude",
            write_ev(&p, s, "x.sh").to_string().as_bytes(),
        )
        .0
    };
    std::fs::create_dir_all(p.home.join(".zeroaimemory")).unwrap();
    std::fs::write(
        p.home.join(".zeroaimemory/config.toml"),
        "url = \"http://x\"\n[hooks]\npre_tool = false\n",
    )
    .unwrap();
    empty(&pre("a"));
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\npre_tool = true\n",
    )
    .unwrap();
    assert!(context(&pre("b"), "PreToolUse").contains("i:E1"));
    std::fs::write(
        p.cache().join("hooks.json"),
        json!({"fetched_at": "x", "server": DEAD, "hooks": {"pre_tool": false}}).to_string(),
    )
    .unwrap();
    empty(&pre("c"));
    // правка при выключенных подсказках всё равно отмечается для checkpoint
    assert!(p.session_file("edits", "c", "").is_some());
    // M5.6: `code_map` выключен в клиенте — фоновой синхронизации карты нет
    git_head(&p, &sha(1));
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]
pre_tool = true
code_map = false
",
    )
    .unwrap();
    let ev = p.ev("SessionStart", "d", json!({"source": "startup"}));
    let _ = p.hook_at(DEAD, "session-start", "claude", ev.to_string().as_bytes());
    assert!(spawns_logged(&p).is_empty(), "{}", p.log());
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]
pre_tool = true
",
    )
    .unwrap();
    let ev = p.ev("SessionStart", "e", json!({"source": "startup"}));
    let _ = p.hook_at(DEAD, "session-start", "claude", ev.to_string().as_bytes());
    assert_eq!(spawns_logged(&p).len(), 1, "{}", p.log());
}

/// R3: время `session-start`, `prompt`, `post-tool` и `checkpoint` с сервером — 20 запусков
/// каждого, **внутри процесса** ([`assert_series`]): медиана — не больше бюджета §10.3 (300, 250,
/// 250 и 100 мс), p95 — не больше ×4 от него (1200, 1000, 1000 и 400 мс; прежде — только p95 и
/// на весь процесс); запуск и выход процесса — отдельно, нормировкой по пустому вызову
/// ([`assert_launch`]); пустых ответов (хук замолчал по
/// внутреннему сроку, fail-open) — не больше 5 % из 80 вызовов засчитанных серий, как у
/// `m4_acceptance::hook_budgets`: на общем раннере CI отладочная сборка изредка не укладывается
/// в бюджет (ubuntu: 872cfc4, e32fe1f, d020f16; на стенде A/B p95 ~15 мс без пустых — журнал
/// M5, «Финальное ревью ветки»).
///
/// Серия хука, не уложившаяся во время, повторяется до [`MARGIN_ATTEMPTS`] раз: засчитывается
/// первая уложившаяся, все печатаются. Пределы не меняются. Остановка диска под общим прогоном
/// даёт два-три выброса из 20 и роняет p95 одной серии при разбросе пустого вызова в единицы
/// мс (M6.6: `checkpoint` p95 812 мс при пределе 400 мс и разбросе 1,6 мс, отдельно — проходит);
/// систематическое замедление хука не проходит ни одной серии (M6.6, задача 12). Повтор идёт
/// тем же путём, что первая серия: в свежих сессиях `tm{i}-{хук}-{попытка}` (в сессиях первой
/// серии `checkpoint` уже напомнил — `reminded` — и молчал бы без сети), перед замером —
/// неизмеряемые `session-start` этих сессий, у `checkpoint` — ещё `pre-tool` с Write. Пустые
/// ответы отвергнутых серий печатаются отдельно и в долю не входят.
#[test]
fn hooks_with_server_within_margin() {
    let _g = serial();
    let (url, tok) = start("timing");
    let p = Proj::new("timing", &url, &tok);
    p.insight(
        "CRLF в shebang",
        "failure",
        "global",
        &["error_regex:bad interpreter"],
    );
    // ловушка — в дайджест старта, «квазары» — подсказки к запросу
    p.insight("Скрипты — только LF", "gotcha", "global", &[]);
    for i in 0..3 {
        p.insight(
            &format!("Квазар и пульсар, заметка {i}"),
            "discovery",
            "global",
            &[],
        );
    }
    let (mut report, mut calls) = (Vec::new(), 0usize);
    // пустые ответы засчитанных серий (критерий) и отвергнутых по времени (только печать)
    let (mut silent, mut silent_rejected) = (Vec::new(), Vec::new());
    // сессия вызова `i` хука `k` в попытке `a`: первая серия всех хуков — `tm{i}` (их начинает
    // серия `session-start`), повтор — свои свежие сессии, чтобы хук шёл тем же путём
    let sid = |k: &str, a: usize, i: usize| {
        if a == 0 {
            format!("tm{i}")
        } else {
            format!("tm{i}-{k}-{a}")
        }
    };
    for (k, mk) in [
        (
            "session-start",
            Box::new(|s: &str| p.ev("SessionStart", s, json!({"source": "startup"})))
                as Box<dyn Fn(&str) -> Value>,
        ),
        (
            "prompt",
            Box::new(|s: &str| {
                p.ev(
                    "UserPromptSubmit",
                    s,
                    json!({"prompt": "почему квазар светит"}),
                )
            }),
        ),
        (
            "post-tool",
            Box::new(|s: &str| {
                p.ev(
                    "PostToolUseFailure",
                    s,
                    json!({"tool_name": "Bash", "error": "/bin/bash^M: bad interpreter"}),
                )
            }),
        ),
        (
            "checkpoint",
            Box::new(|s: &str| p.ev("Stop", s, json!({"stop_hook_active": false}))),
        ),
    ] {
        let mut failed = Vec::new();
        for a in 0..MARGIN_ATTEMPTS {
            // повтор: свежие сессии начинаются, как в первой серии, — до замера и не в замер
            if a > 0 && k != "session-start" {
                for i in 0..20 {
                    let ev = p.ev("SessionStart", &sid(k, a, i), json!({"source": "startup"}));
                    p.hook("session-start", &ev);
                }
            }
            let (mut times, mut idle, mut quiet) = (Vec::new(), Vec::new(), Vec::new());
            for i in 0..20 {
                let s = sid(k, a, i);
                if k == "checkpoint" {
                    p.hook("pre-tool", &write_ev(&p, &s, "a.txt"));
                }
                let (o, t) = p.hook_times(&url, k, "claude", mk(&s).to_string().as_bytes());
                if ok(&o).trim().is_empty() {
                    quiet.push(format!("{k} #{}.{i} {:?}", a + 1, t.inner));
                }
                times.push(t);
                idle.push(p.idle(k));
            }
            let series = check_series(
                k,
                times.iter().map(|t| t.inner).collect(),
                Duration::from_millis(budget_ms(k)),
                max_for(k),
                &idle,
            )
            .and_then(|q| check_launch(k, &times, &idle).map(|()| q));
            match series {
                Ok(q) => {
                    report.push(format!(
                        "{k} внутри процесса p95={q:?}, процесс целиком p95={:?}, серия {}",
                        p95(times.iter().map(|t| t.outer).collect()),
                        a + 1
                    ));
                    calls += times.len();
                    silent.extend(quiet);
                    break;
                }
                Err(e) => {
                    eprintln!("ZAM_TIMING серия {} не уложилась: {e}", a + 1);
                    failed.push(e);
                    silent_rejected.extend(quiet);
                }
            }
        }
        assert!(
            failed.len() < MARGIN_ATTEMPTS,
            "ни одна из {MARGIN_ATTEMPTS} серий не уложилась:\n{}",
            failed.join("\n")
        );
    }
    eprintln!(
        "ZAM_TIMING {}; пустые: {silent:?}; пустые отвергнутых серий: {silent_rejected:?}",
        report.join(", ")
    );
    assert!(
        silent.len() * 20 <= calls,
        "пустые ответы {silent:?} из {calls} вызовов засчитанных серий (> 5 %)"
    );
}

// ---------- M4.5, задача 8: журнал сессии, знание о файле, очередь изменённых файлов ----------

/// Индекс `file-refs.json` вручную: `src/pool.rs` — ловушка (`ok`) и заметка (`stale`).
fn write_file_refs(p: &Proj, server: &str) {
    let c = json!({
        "etag": "f1", "fetched_at": "2026-10-29T00:00:00Z", "server": server, "solution": G,
        "refs": [
            {"path": "src/pool.rs", "hash": "a".repeat(64), "items": [
                {"id": "i:E7", "kind": "gotcha", "title": "Пул соединений течёт", "state": "ok"},
                {"id": "n:N1", "kind": "note", "title": "Архитектура пула", "state": "stale"},
            ]},
            {"path": "scripts/deploy.sh", "items": [
                {"id": "c:C1", "kind": "changelog", "title": "Деплой через systemd", "state": "ok"},
            ]},
        ],
    });
    std::fs::create_dir_all(p.cache()).unwrap();
    std::fs::write(p.cache().join("file-refs.json"), c.to_string()).unwrap();
}

/// Строка знания о `src/pool.rs` из [`write_file_refs`].
const POOL_LINE: &str = "ZeroAIMemory: о файле src/pool.rs в памяти: Пул соединений течёт [gotcha] \
i:E7; Архитектура пула [note·возможно устарело] n:N1";

/// Claude `PostToolUse` (успех) инструмента `tool` с `tool_input`.
fn post_ok(p: &Proj, session: &str, tool: &str, input: Value) -> Value {
    p.ev(
        "PostToolUse",
        session,
        json!({"tool_name": tool, "tool_use_id": "u9", "tool_input": input,
               "tool_response": {"success": true}}),
    )
}

/// События журнала сессии (`events-<сессия>.jsonl`), строки JSON.
fn events(p: &Proj, session: &str) -> Vec<Value> {
    let Some(f) = p.session_file("events", session, ".jsonl") else {
        return Vec::new();
    };
    std::fs::read_to_string(f)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Очередь изменённых файлов сессии (`changed-<сессия>.jsonl`).
fn queue(p: &Proj, session: &str) -> Vec<Value> {
    let Some(f) = p.session_file("changed", session, ".jsonl") else {
        return Vec::new();
    };
    std::fs::read_to_string(f)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn blake(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[test]
fn post_tool_read_shows_file_knowledge_offline() {
    let _g = serial();
    let p = Proj::new("post-read", DEAD, "zam_x");
    write_file_refs(&p, DEAD);
    let read = post_ok(
        &p,
        "r1",
        "Read",
        json!({"file_path": p.repo.join("src").join("pool.rs")}),
    );
    let (o, _) = p.hook_at(DEAD, "post-tool", "claude", read.to_string().as_bytes());
    assert_eq!(context(&o, "PostToolUse"), POOL_LINE);
    // путь относительно cwd и с `./` — тот же файл (другая сессия)
    let rel = post_ok(
        &p,
        "r2",
        "Read",
        json!({"file_path": "./src/../src/pool.rs"}),
    );
    let (o, _) = p.hook_at(DEAD, "post-tool", "claude", rel.to_string().as_bytes());
    assert_eq!(context(&o, "PostToolUse"), POOL_LINE);
    // файл, о котором память ничего не знает, — тишина; чтение записано в журнал
    let other = post_ok(
        &p,
        "r1",
        "Read",
        json!({"file_path": p.repo.join("README.md")}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", other.to_string().as_bytes())
            .0,
    );
    let ev = events(&p, "r1");
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert_eq!(ev[0]["ev"], "read");
    assert_eq!(ev[0]["path"], "src/pool.rs");
    assert_eq!(ev[1]["path"], "README.md");
    assert!(ev[0]["ts"].as_u64().is_some());
    // кэш другого сервера не используется
    let s2 = post_ok(&p, "r3", "Read", json!({"file_path": "src/pool.rs"}));
    empty(
        &p.hook_at(
            "http://127.0.0.1:10",
            "post-tool",
            "claude",
            s2.to_string().as_bytes(),
        )
        .0,
    );
    // ошибки хука в журнале нет
    assert_eq!(p.log(), "", "hooks.log");
}

#[test]
fn post_tool_read_once_per_file() {
    let _g = serial();
    let p = Proj::new("post-read-once", DEAD, "zam_x");
    write_file_refs(&p, DEAD);
    let read = |s: &str, f: &str| {
        let v = post_ok(&p, s, "Read", json!({"file_path": p.repo.join(f)}));
        p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes())
            .0
    };
    assert_eq!(
        context(&read("o1", "src/pool.rs"), "PostToolUse"),
        POOL_LINE
    );
    empty(&read("o1", "src/pool.rs"));
    // другой файл в той же сессии — показывается; правка уже показанного — без строки о файле
    assert!(context(&read("o1", "scripts/deploy.sh"), "PostToolUse").contains("c:C1"));
    let pre = p.ev(
        "PreToolUse",
        "o1",
        json!({"tool_name": "Edit", "tool_input": {"file_path": p.repo.join("src/pool.rs")}}),
    );
    empty(
        &p.hook_at(DEAD, "pre-tool", "claude", pre.to_string().as_bytes())
            .0,
    );
    // новая сессия — снова; pre-tool на правку показывает знание раньше триггеров file_glob
    assert_eq!(
        context(&read("o2", "src/pool.rs"), "PostToolUse"),
        POOL_LINE
    );
    write_cache(&p, DEAD);
    let pre = p.ev(
        "PreToolUse",
        "o3",
        json!({"tool_name": "Write",
               "tool_input": {"file_path": p.repo.join("scripts/deploy.sh"), "content": "x"}}),
    );
    let c = context(
        &p.hook_at(DEAD, "pre-tool", "claude", pre.to_string().as_bytes())
            .0,
        "PreToolUse",
    );
    let lines: Vec<&str> = c.lines().collect();
    assert_eq!(lines.len(), 2, "{c}");
    assert!(lines[0].starts_with("ZeroAIMemory: о файле scripts/deploy.sh в памяти: Деплой через systemd [changelog] c:C1"), "{c}");
    assert!(lines[1].contains("для **/*.sh"), "{c}");
    // показанное — ключом file:<путь> в shown-файле сессии
    let shown = std::fs::read_to_string(p.session_file("shown", "o1", ".json").unwrap()).unwrap();
    assert!(shown.contains("file:src/pool.rs"), "{shown}");
}

#[test]
fn post_tool_edit_queues_hash() {
    let _g = serial();
    let p = Proj::new("post-edit", DEAD, "zam_x");
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/a.rs"), b"fn a() {}\n").unwrap();
    std::fs::write(p.repo.join("src/b.rs"), b"fn b() {}\n").unwrap();
    for (tool, input) in [
        (
            "Edit",
            json!({"file_path": p.repo.join("src/a.rs"), "old_string": "a", "new_string": "b"}),
        ),
        (
            "Write",
            json!({"file_path": p.repo.join("src/b.rs"), "content": "fn b() {}\n"}),
        ),
        (
            "MultiEdit",
            json!({"file_path": p.repo.join("src/a.rs"), "edits": []}),
        ),
        (
            "NotebookEdit",
            json!({"notebook_path": p.repo.join("gone.ipynb")}),
        ),
    ] {
        let v = post_ok(&p, "e1", tool, input);
        empty(
            &p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes())
                .0,
        );
    }
    let q = queue(&p, "e1");
    assert_eq!(
        q,
        vec![
            json!({"path": "src/a.rs", "hash": blake(b"fn a() {}\n")}),
            json!({"path": "src/b.rs", "hash": blake(b"fn b() {}\n")}),
            json!({"path": "src/a.rs", "hash": blake(b"fn a() {}\n")}),
            // удалённый файл — «хэш» нулей
            json!({"path": "gone.ipynb", "hash": "0".repeat(64)}),
        ]
    );
    let ev = events(&p, "e1");
    let edits: Vec<&str> = ev
        .iter()
        .filter(|e| e["ev"] == "edit")
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(edits, ["src/a.rs", "src/b.rs", "src/a.rs", "gone.ipynb"]);
    // правка отмечена для checkpoint; Bash — событие cmd без аргументов
    assert!(p.session_file("edits", "e1", "").is_some());
    let bash = post_ok(
        &p,
        "e1",
        "Bash",
        json!({"command": "cargo test --secret-flag"}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", bash.to_string().as_bytes())
            .0,
    );
    let last = events(&p, "e1").pop().unwrap();
    assert_eq!(last["ev"], "cmd");
    assert_eq!(last["exe"], "cargo");
    assert_eq!(last["ok"], true);
    // файл вне корня — ни события, ни очереди
    let out = post_ok(
        &p,
        "e2",
        "Edit",
        json!({"file_path": p.repo.parent().unwrap().join("x.rs")}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", out.to_string().as_bytes())
            .0,
    );
    assert!(queue(&p, "e2").is_empty());
    assert!(events(&p, "e2").is_empty());
    // ошибка инструмента — error и cmd {ok: false} с отпечатком
    let fail = p.ev(
        "PostToolUseFailure",
        "e3",
        json!({"tool_name": "Bash", "tool_input": {"command": "./build.sh --token abc"},
               "error": "/bin/bash^M: bad interpreter at line 12"}),
    );
    let _ = p.hook_at(DEAD, "post-tool", "claude", fail.to_string().as_bytes());
    let ev = events(&p, "e3");
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert_eq!(ev[0]["ev"], "error");
    assert_eq!(ev[0]["tool"], "Bash");
    assert_eq!(ev[1]["ev"], "cmd");
    assert_eq!(ev[1]["exe"], "build.sh");
    assert_eq!(ev[1]["ok"], false);
    assert_eq!(ev[0]["err_fp"], ev[1]["err_fp"]);
    assert_eq!(ev[0]["err_fp"].as_str().unwrap().len(), 16);
    assert!(!ev[0]["text"].as_str().unwrap().contains("12"), "{ev:?}");
    let raw = std::fs::read_to_string(p.session_file("events", "e3", ".jsonl").unwrap()).unwrap();
    assert!(
        !raw.contains("abc"),
        "аргументы команды не в журнале: {raw}"
    );
}

/// Codex: `PostToolUse` `apply_patch` без stderr — успех: правка каждого файла патча в журнал
/// и очередь; со stderr — режим ошибки.
#[test]
fn codex_apply_patch_edit_events() {
    let _g = serial();
    let p = Proj::new("codex-patch-post", DEAD, "zam_x");
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/main.rs"), b"fn main() {}\n").unwrap();
    std::fs::write(p.repo.join("new.txt"), b"new\n").unwrap();
    let patch = "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-a\n+b\n*** Add File: new.txt\n+new\n*** Delete File: old.txt\n*** End Patch\n";
    let ev = p.ev(
        "PostToolUse",
        "cx",
        json!({"tool_name": "apply_patch", "tool_input": {"command": patch},
               "tool_response": "{\"stdout\":\"Success. Updated the following files\"}"}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "codex", ev.to_string().as_bytes())
            .0,
    );
    let edits: Vec<String> = events(&p, "cx")
        .iter()
        .filter(|e| e["ev"] == "edit")
        .map(|e| e["path"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(edits, ["src/main.rs", "new.txt", "old.txt"]);
    let q = queue(&p, "cx");
    assert_eq!(q.len(), 3);
    assert_eq!(q[0]["hash"], blake(b"fn main() {}\n"));
    assert_eq!(q[2]["hash"], "0".repeat(64));
    // Bash Codex со stderr — ошибка, без строки в очереди
    let bad = p.ev(
        "PostToolUse",
        "cx",
        json!({"tool_name": "Bash", "tool_input": {"command": "make"},
               "tool_response": {"stdout": "", "stderr": "make: *** No rule"}}),
    );
    let _ = p.hook_at(DEAD, "post-tool", "codex", bad.to_string().as_bytes());
    let last = events(&p, "cx").pop().unwrap();
    assert_eq!(
        (last["ev"].as_str(), last["ok"].as_bool()),
        (Some("cmd"), Some(false))
    );
    assert_eq!(queue(&p, "cx").len(), 3);
}

/// Успешный `post-tool` без сети — 100 запусков (чтение со знанием о файле и журналом, правка
/// файла с символьной ссылкой в кэше — разбор ≤ 20 мс, M5.6): p95 ≤ 200 мс (×4 от бюджета
/// 50 мс, как `pre_tool_under_50ms`); значения — в журнал этапа.
#[test]
fn post_tool_success_under_50ms() {
    let _g = serial();
    let p = Proj::new("post-timing", DEAD, "zam_x");
    write_symbol_refs(
        &p,
        DEAD,
        &[(
            "src/pool.rs",
            &[
                ("i:E7", "gotcha", "Пул соединений течёт", Some("Pool::get")),
                ("n:N1", "note", "Архитектура пула", None),
            ],
        )],
    );
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    let mut src = String::from(
        "pub struct Pool;
impl Pool {
    pub fn get(&self) -> u32 { 0 }
}
",
    );
    let mut k = 0;
    while src.len() < 64 * 1024 {
        src.push_str(&format!(
            "pub fn f{k}(x: u32) -> u32 {{
    x + {k}
}}
"
        ));
        k += 1;
    }
    std::fs::write(p.repo.join("src/pool.rs"), &src).unwrap();
    let line = "ZeroAIMemory: о файле src/pool.rs в памяти: `Pool::get`: Пул соединений течёт \
                [gotcha] i:E7; Архитектура пула [note] n:N1";
    let (mut times, mut idle) = (Vec::new(), Vec::new());
    for i in 0..100 {
        let (tool, input) = if i % 2 == 0 {
            ("Read", json!({"file_path": p.repo.join("src/pool.rs")}))
        } else {
            (
                "Edit",
                json!({"file_path": p.repo.join("src/pool.rs"), "old_string": "x"}),
            )
        };
        let v = post_ok(&p, &format!("pt{i}"), tool, input);
        let (o, t) = p.hook_times(DEAD, "post-tool", "claude", v.to_string().as_bytes());
        if tool == "Read" {
            assert_eq!(context(&o, "PostToolUse"), line);
        } else {
            empty(&o);
        }
        times.push(t);
        idle.push(p.idle("post-tool"));
    }
    // правки с символьной ссылкой: в очереди — хэши символов (или строка без них по отсечке)
    let q = queue(&p, "pt1");
    assert_eq!(q.len(), 1, "{q:?}");
    eprintln!(
        "ZAM_TIMING post-tool: символов в очереди {}",
        q[0]["symbols"].as_array().map_or(0, Vec::len)
    );
    let inner: Vec<Duration> = times.iter().map(|t| t.inner).collect();
    let q = p95(inner.clone());
    let min = inner.iter().min().unwrap();
    eprintln!(
        "ZAM_TIMING post-tool (успех) внутри процесса p95={q:?} min={min:?} (100 запусков); процесс целиком p95={:?}",
        p95(times.iter().map(|t| t.outer).collect())
    );
    // успешный `post-tool` — без сети, 50 мс от старта процесса (M4.5 §9.1), как `pre-tool`:
    // медиана — в бюджете, p95 — ×4
    let budget = Duration::from_millis(budget_ms("pre-tool"));
    assert_series(
        "post-tool (успех)",
        inner,
        budget,
        max_for("pre-tool"),
        &idle,
    );
    assert_launch("post-tool (успех)", &times, &idle);
    assert_eq!(p.log(), "", "hooks.log");
}

/// Выключенный `file_context` (клиент или сервер) — без строк о файле; журнал и очередь
/// остаются; выключенный `session_journal` — журнала нет.
#[test]
fn file_context_disabled_silent() {
    let _g = serial();
    let p = Proj::new("file-ctx-off", DEAD, "zam_x");
    write_file_refs(&p, DEAD);
    write_cache(&p, DEAD);
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\nfile_context = false\n",
    )
    .unwrap();
    let read = post_ok(
        &p,
        "f1",
        "Read",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", read.to_string().as_bytes())
            .0,
    );
    assert_eq!(events(&p, "f1").len(), 1, "журнал ведётся");
    // pre-tool: знания о файле нет, триггер file_glob — есть
    let pre = p.ev(
        "PreToolUse",
        "f1",
        json!({"tool_name": "Write",
               "tool_input": {"file_path": p.repo.join("scripts/deploy.sh"), "content": "x"}}),
    );
    let c = context(
        &p.hook_at(DEAD, "pre-tool", "claude", pre.to_string().as_bytes())
            .0,
        "PreToolUse",
    );
    assert!(!c.contains("о файле"), "{c}");
    assert!(c.contains("i:E1"), "{c}");
    // выключено на сервере (hooks.json), в клиенте включено
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\nfile_context = true\nsession_journal = false\n",
    )
    .unwrap();
    std::fs::write(
        p.cache().join("hooks.json"),
        json!({"fetched_at": "x", "server": DEAD, "hooks": {"file_context": false}}).to_string(),
    )
    .unwrap();
    let read = post_ok(
        &p,
        "f2",
        "Read",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", read.to_string().as_bytes())
            .0,
    );
    assert!(events(&p, "f2").is_empty(), "session_journal = false");
    let prompt = p.ev("UserPromptSubmit", "f2", json!({"prompt": "секрет"}));
    empty(
        &p.hook_at(DEAD, "prompt", "claude", prompt.to_string().as_bytes())
            .0,
    );
    assert!(events(&p, "f2").is_empty());
}

/// `hooks.json` старого сервера (пять ключей M4) и `config.toml` без новых ключей — новые
/// типы включены.
#[test]
fn old_hooks_json_without_new_keys_enables() {
    let _g = serial();
    let p = Proj::new("old-hooks-json", DEAD, "zam_x");
    write_file_refs(&p, DEAD);
    std::fs::write(
        p.cache().join("hooks.json"),
        json!({"fetched_at": "2026-10-27T00:00:00Z", "server": DEAD,
               "hooks": {"session_start": true, "prompt": true, "pre_tool": true,
                         "post_tool": true, "checkpoint": true}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\nprompt = true\n",
    )
    .unwrap();
    let read = post_ok(
        &p,
        "h1",
        "Read",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    let (o, _) = p.hook_at(DEAD, "post-tool", "claude", read.to_string().as_bytes());
    assert_eq!(context(&o, "PostToolUse"), POOL_LINE);
    let prompt = p.ev(
        "UserPromptSubmit",
        "h1",
        json!({"prompt": "почему пул течёт"}),
    );
    let _ = p.hook_at(DEAD, "prompt", "claude", prompt.to_string().as_bytes());
    let ev = events(&p, "h1");
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert_eq!(ev[1], json!({"ts": ev[1]["ts"], "ev": "prompt", "len": 16}));
}

/// `GET /file-refs` с решением: записи со ссылками (`zam log … --ref`).
fn file_refs_index(p: &Proj) -> Value {
    let r = http()
        .get(&format!("{}/api/v1/file-refs?solution={G}", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .call()
        .unwrap();
    serde_json::from_str(&r.into_body().read_to_string().unwrap()).unwrap()
}

fn ref_state(idx: &Value, path: &str) -> Vec<String> {
    idx["refs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == path)
        .map(|r| {
            r["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["state"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Правка файла уходит очередью `POST /files/changed` из `prompt`: ссылка `stale`, очередь
/// пуста; `session-start` кэширует индекс `file-refs.json` (ETag), `Read` показывает знание.
/// Тест содержимого: хуки с живым сервером идут со щедрым бюджетом ([`hook_slow`]) — на занятой
/// машине отладочная сборка не доходит до запроса за 70–220 мс (запуск потока — до кванта
/// планировщика, каждая операция с файлом очереди — десятки мс), и это свойство машины, а не
/// порядка отправки; бюджеты меряют `m4_acceptance::hook_budgets` (release) и тесты времени.
/// Отправка очереди и кэш — условием ([`until_hook_done`]): пропуск по причине среды (замок,
/// rename на занятом диске) хук пишет в журнал, и очередь уходит следующим вызовом.
#[test]
fn prompt_flushes_changed_queue() {
    let _g = serial();
    let (url, tok) = start("flush");
    let p = Proj::new("flush", &url, &tok);
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/pool.rs"), b"v1\n").unwrap();
    let o = p.zam(
        &[
            "log",
            "insight",
            "--kind",
            "gotcha",
            "--title",
            "Пул соединений течёт",
            "--ref",
            "src/pool.rs",
        ],
        "Разобрано.\n".as_bytes(),
    );
    let id = id_of(&ok(&o));
    assert_eq!(ref_state(&file_refs_index(&p), "src/pool.rs"), ["ok"]);
    // session-start: индекс в кэш
    let ss = p.ev("SessionStart", "fl", json!({"source": "startup"}));
    let refs = p.cache().join("file-refs.json");
    ok(&until_hook_done(
        &p,
        "session-start: кэш file-refs",
        &[FILE_REFS_NET, FILE_REFS_DEADLINE, SKIP_FLUSH],
        || hook_slow(&p, &url, "session-start", &ss),
        || refs.is_file(),
    ));
    let cache: Value = serde_json::from_str(&std::fs::read_to_string(&refs).unwrap()).unwrap();
    assert_eq!(cache["solution"], G);
    assert!(!cache["etag"].as_str().unwrap().is_empty());
    assert_eq!(cache["refs"][0]["items"][0]["id"], format!("i:{id}"));
    let read = post_ok(
        &p,
        "fl",
        "Read",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    let o = hook_slow(&p, &url, "post-tool", &read);
    assert!(context(&o, "PostToolUse").contains(&format!("Пул соединений течёт [insight] i:{id}")));
    // правка → очередь → prompt отправляет
    std::fs::write(p.repo.join("src/pool.rs"), b"v2\n").unwrap();
    let edit = post_ok(
        &p,
        "fl",
        "Edit",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    ok(&hook_slow(&p, &url, "post-tool", &edit));
    assert_eq!(queue(&p, "fl").len(), 1);
    let pr = p.ev("UserPromptSubmit", "fl", json!({"prompt": "что с пулом"}));
    ok(&until_hook_done(
        &p,
        "prompt: очередь изменённых",
        &[SKIP_FLUSH],
        || hook_slow(&p, &url, "prompt", &pr),
        || queue(&p, "fl").is_empty(),
    ));
    assert!(
        queue(&p, "fl").is_empty(),
        "очередь отправлена: {}",
        p.log()
    );
    assert_eq!(ref_state(&file_refs_index(&p), "src/pool.rs"), ["stale"]);
    // сервер недоступен — очередь остаётся до следующего раза
    std::fs::write(p.repo.join("src/pool.rs"), b"v1\n").unwrap();
    ok(&hook_slow(&p, &url, "post-tool", &edit));
    // недоступный сервер — с бюджетом продукта: отказ соединения ждать дольше незачем
    let _ = p.hook_at(DEAD, "prompt", "claude", pr.to_string().as_bytes());
    assert_eq!(queue(&p, "fl").len(), 1, "ошибка — очередь цела");
    let stop = p.ev("Stop", "fl", json!({"stop_hook_active": false}));
    ok(&until_hook_done(
        &p,
        "checkpoint: очередь изменённых",
        &[SKIP_FLUSH],
        || hook_slow(&p, &url, "checkpoint", &stop),
        || queue(&p, "fl").is_empty(),
    ));
    assert!(
        queue(&p, "fl").is_empty(),
        "checkpoint отправил: {}",
        p.log()
    );
    assert_eq!(
        ref_state(&file_refs_index(&p), "src/pool.rs"),
        ["ok"],
        "хэш вернулся"
    );
    let ev = events(&p, "fl");
    assert!(ev.iter().any(|e| e["ev"] == "prompt"), "{ev:?}");
}

/// M6.6 §3.3 (замечание 22): пересланное сообщение (отчёт субагента, уведомление фоновой задачи)
/// — не слова человека: хук `prompt` молчит, не зовёт `/recall` и не пишет событие `prompt` в
/// журнал сессии, а очередь `files/changed` уходит как прежде. Тот же текст без маркера — обычный
/// запрос.
#[test]
fn prompt_hook_skips_relayed_message() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"stale":0,"text":""}"#, Duration::ZERO);
    let p = Proj::new("relayed", &url, "zam_x");
    let posts = |path: &str| {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(m, q, _)| m == "POST" && q == path)
            .count()
    };
    let msgs = [
        "[Subagent hand-back] Отчёт: квазар найден, правки в src/a.rs",
        "\n<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>",
        "  <agent-message from=\"explore\">готово</agent-message>",
    ];
    for (i, msg) in msgs.iter().enumerate() {
        let s = format!("rl{i}");
        put_queue(&p, &s, &[("src/a.rs".into(), 'a')]);
        let pr = p.ev("UserPromptSubmit", &s, json!({"prompt": msg}));
        let (o, _) = p.hook_content(&url, "prompt", "claude", pr.to_string().as_bytes());
        empty(&o);
        assert!(queue(&p, &s).is_empty(), "очередь отправлена: {}", p.log());
        let ev = events(&p, &s);
        assert!(!ev.iter().any(|e| e["ev"] == "prompt"), "{msg:?}: {ev:?}");
    }
    assert_eq!(posts("/api/v1/recall"), 0, "{:?}", seen.lock().unwrap());
    assert_eq!(posts("/api/v1/files/changed"), msgs.len(), "{}", p.log());
    assert!(!p.log().contains("recall(prompt)"), "{}", p.log());
    // без маркера — обычный запрос и событие журнала
    let pr = p.ev(
        "UserPromptSubmit",
        "rl-plain",
        json!({"prompt": "Отчёт: квазар найден, правки в src/a.rs"}),
    );
    let (o, _) = p.hook_content(&url, "prompt", "claude", pr.to_string().as_bytes());
    empty(&o);
    assert_eq!(posts("/api/v1/recall"), 1, "{}", p.log());
    let ev = events(&p, "rl-plain");
    assert!(ev.iter().any(|e| e["ev"] == "prompt"), "{ev:?}");
}

/// `memory_write` из `zam` агента — только в журнал, который уже завели хуки этой сессии;
/// без журнала команда ничего не создаёт.
#[test]
fn cli_memory_write_only_into_existing_journal() {
    let _g = serial();
    let (url, tok) = start("memwrite");
    let p = Proj::new("memwrite", &url, &tok);
    let log = |session: &str| {
        let o = p
            .cmd(&url)
            .env("ZAM_SESSION", session)
            .args(["log", "changelog", "--kind", "fix", "--title", "Правка"])
            .write_stdin(b"x\n".to_vec())
            .output()
            .unwrap();
        ok(&o);
    };
    log("mw-none");
    assert!(p.session_file("events", "mw-none", ".jsonl").is_none());
    let pr = p.ev("UserPromptSubmit", "mw1", json!({"prompt": "п"}));
    let _ = p.hook_at(DEAD, "prompt", "claude", pr.to_string().as_bytes());
    log("mw1");
    let ev = events(&p, "mw1");
    assert_eq!(ev.last().unwrap()["ev"], "memory_write", "{ev:?}");
    assert_eq!(ev.last().unwrap()["kind"], "changelog");
}

// ---------- fix round 1 задачи 8 ----------

/// I-1: успешный Bash у Claude Code со stderr (предупреждения, прогресс) — успех: `cmd {ok:
/// true}`, ни `error`, ни запроса к серверу.
#[test]
fn claude_bash_stderr_on_success_is_not_error() {
    let _g = serial();
    let (url, seen) = common::stub(200, "{}", Duration::ZERO);
    let p = Proj::new("claude-stderr", &url, "zam_x");
    let ev = p.ev(
        "PostToolUse",
        "cs",
        json!({"tool_name": "Bash", "tool_input": {"command": "cargo build"},
               "tool_response": {"stdout": "", "stderr": "warning: unused variable",
                                 "interrupted": false}}),
    );
    empty(
        &p.hook_at(&url, "post-tool", "claude", ev.to_string().as_bytes())
            .0,
    );
    let ev = events(&p, "cs");
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        (ev[0]["ev"].as_str(), ev[0]["ok"].as_bool()),
        (Some("cmd"), Some(true))
    );
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
    // Codex с кодом выхода 0 — тоже успех
    let cx = p.ev(
        "PostToolUse",
        "cs",
        json!({"tool_name": "Bash", "tool_input": {"command": "make"},
               "tool_response": {"stdout": "", "stderr": "make: progress", "exit_code": 0}}),
    );
    empty(
        &p.hook_at(&url, "post-tool", "codex", cx.to_string().as_bytes())
            .0,
    );
    assert_eq!(events(&p, "cs").last().unwrap()["ok"], true);
    assert!(seen.lock().unwrap().is_empty());
}

/// Очередь `changed-<сессия>.jsonl` вручную (имя — как у хуков: очищенный id и 8 hex blake3).
fn put_queue(p: &Proj, session: &str, files: &[(String, char)]) {
    std::fs::create_dir_all(p.cache()).unwrap();
    let mut s = String::new();
    for (path, h) in files {
        s.push_str(&json!({"path": path, "hash": h.to_string().repeat(64)}).to_string());
        s.push('\n');
    }
    let part = format!("{session}-{}", &blake(session.as_bytes())[..8]);
    std::fs::write(p.cache().join(format!("changed-{part}.jsonl")), s).unwrap();
}

/// I-2: пять очередей — один `POST /files/changed` (повтор пути — последний хэш), очереди
/// очищены; медленный сервер — `session-start` укладывается в бюджет, очереди целы.
#[test]
fn session_start_flushes_all_queues_in_one_request() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"stale":0,"text":""}"#, Duration::ZERO);
    let p = Proj::new("flush-one", &url, "zam_x");
    let hashes = ['a', 'b', 'c', 'd', 'e'];
    for (i, h) in hashes.iter().enumerate() {
        put_queue(
            &p,
            &format!("q{i}"),
            &[("src/common.rs".into(), *h), (format!("src/f{i}.rs"), 'f')],
        );
    }
    let ss = p.ev("SessionStart", "q-new", json!({"source": "startup"}));
    // содержимое («один запрос на все очереди») — со щедрым бюджетом; бюджет — во второй части
    ok(&hook_slow(&p, &url, "session-start", &ss));
    let s = seen.lock().unwrap().clone();
    let posts: Vec<&Value> = s
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/files/changed")
        .map(|(_, _, b)| b)
        .collect();
    // пропуск отправки по остатку бюджета виден в журнале хука («files/changed: очередь не
    // отправлена — … (прошло N мс)»)
    assert_eq!(posts.len(), 1, "журнал хука: {:?}; запросы: {s:?}", p.log());
    let files = posts[0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 6, "{files:?}");
    assert_eq!(
        files
            .iter()
            .filter(|f| f["path"] == "src/common.rs")
            .count(),
        1
    );
    for i in 0..5 {
        assert!(
            queue(&p, &format!("q{i}")).is_empty(),
            "очередь q{i} отправлена"
        );
    }
    // медленный сервер: в бюджете, очереди возвращены
    let (slow, slow_seen) = common::stub(200, r#"{"stale":0}"#, Duration::from_secs(3));
    let p = Proj::new("flush-slow", &slow, "zam_x");
    for i in 0..5 {
        put_queue(&p, &format!("s{i}"), &[(format!("src/f{i}.rs"), 'b')]);
    }
    let ss = p.ev("SessionStart", "s-new", json!({"source": "startup"}));
    // лучший из повторов — полтора бюджета (повтор — только если время не уложилось: после срока
    // запроса хук ещё возвращает очередь, а создание файла на занятом диске изредка стоит секунды)
    let posts = || {
        slow_seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, path, _)| path == "/api/v1/files/changed")
            .count()
    };
    let (mut attempts, mut d) = (0, Duration::MAX);
    while attempts < 3 && d > max_inner("session-start") {
        let before = posts();
        let (_, t) = p.hook_at(&slow, "session-start", "claude", ss.to_string().as_bytes());
        attempts += 1;
        d = d.min(t);
        // прирост — этого хука: счёт берётся, когда заглушка дочитала принятое (два равных
        // чтения через 50 мс), иначе опоздавшая запись ушла бы в счёт следующей попытки
        let mut now = posts();
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(50));
            let next = posts();
            if next == now {
                break;
            }
            now = next;
        }
        let sent = now - before;
        assert!(
            sent <= 1,
            "не больше одного запроса на хук: {sent} (попытка {attempts}): {}",
            p.log()
        );
    }
    assert!(
        d <= max_inner("session-start"),
        "session-start {d:?}: {}",
        p.log()
    );
    let left: usize = (0..5).map(|i| queue(&p, &format!("s{i}")).len()).sum();
    assert_eq!(left, 5, "тайм-аут — очереди целы");
}

/// Задача 17b-http: срок HTTP хука — абсолютный (старт процесса + бюджет − резерв), один на все
/// запросы хука. Заглушка молчит 3 с на каждый запрос: `session-start` шлёт `POST /files/changed`
/// и следом, тем же клиентом, `GET /file-refs`. Со сроком «от начала запроса» второй запрос
/// получал ещё один полный срок — 600–1100 мс при бюджете 300 мс; с абсолютным — не начинается
/// вовсе (одна строка в `hooks.log`), и хук выходит в свой бюджет.
///
/// Две проверки. Без времени: `GET /file-refs` до заглушки не доходит ни разу — отправка очереди
/// кончилась сроком, значит, остатка у второго запроса нет. По времени **внутри процесса**
/// ([`Times::inner`]) с бюджетом продукта: лучший из трёх — полтора бюджета ([`max_inner`]; двойной
/// срок давал 557–2464 мс). Худший не сверяется: после срока запроса хук ещё возвращает очередь
/// (создание файла), а на занятом диске это изредка стоит секунду и больше.
#[test]
fn session_start_slow_server_one_deadline_for_all_requests() {
    let _g = serial();
    let (slow, seen) = common::stub(200, r#"{"stale":0}"#, Duration::from_secs(3));
    let p = Proj::new("deadline-seq", &slow, "zam_x");
    // прогрев процесса (первый запуск отладочного exe — с диска)
    let _ = p.hook_at(
        DEAD,
        "pre-tool",
        "claude",
        write_ev(&p, "d-warm", "a.txt").to_string().as_bytes(),
    );
    let mut times = Vec::new();
    for i in 0..3 {
        put_queue(&p, &format!("dq{i}"), &[(format!("src/f{i}.rs"), 'b')]);
        let ss = p.ev(
            "SessionStart",
            &format!("d-new{i}"),
            json!({"source": "startup"}),
        );
        let (o, t) = p.hook_times(&slow, "session-start", "claude", ss.to_string().as_bytes());
        // `/recall` не уложился в срок — строка о сбое (аудит 3, A19)
        unavailable_only(&o);
        times.push(t);
    }
    eprintln!("ZAM_TIMING session-start, медленный сервер: {times:?}");
    let sent = seen.lock().unwrap().clone();
    // путь у заглушки — со строкой запроса (`/file-refs?solution=…`)
    let count = |method: &str, path: &str| {
        sent.iter()
            .filter(|(m, q, _)| m == method && q.split('?').next() == Some(path))
            .count()
    };
    let log = p.log();
    let posts = count("POST", "/api/v1/files/changed");
    assert!(posts >= 1, "отправка очереди ушла: {sent:?}; {log}");
    // Отправка очереди ушла и кончилась сроком — второго запроса потока у этого хука нет. Хук, не
    // успевший до отправки (до срока оставалось меньше 15 мс — `FLUSH_MIN_LEFT`), очередь не шлёт,
    // а `GET /file-refs` с остатком в 1–15 мс начать вправе: запрос уходит и снимается сроком
    // (строка «… не обновлён (срок: сервер … timeout)» — правда о нём). Поэтому: запросов `GET` —
    // не больше, чем хуков без отправки; строка о запросе к серверу запрещена, только когда
    // отправка была у всех
    let gets = count("GET", "/api/v1/file-refs");
    assert!(
        gets <= 3 - posts,
        "запрос после срока хука: GET {gets} при отправках {posts}: {sent:?}; {log}"
    );
    if posts == 3 {
        let unsent = format!(
            "кэш file-refs не обновлён (срок: {})",
            zam_core::HOOK_BUDGET_SPENT
        );
        assert_eq!(log.matches(&unsent).count(), 3, "одна строка на хук: {log}");
        assert!(
            !log.contains("file-refs не обновлён (срок: сервер")
                && !log.contains("file-refs не обновлён (сеть:"),
            "{log}"
        );
    }
    let inner: Vec<Duration> = times.iter().map(|t| t.inner).collect();
    let best = *inner.iter().min().unwrap();
    assert!(
        best <= max_inner("session-start"),
        "session-start внутри процесса {best:?} при бюджете 300 мс: {times:?}\n{log}"
    );
    // срок — очереди целы
    let left: usize = (0..3).map(|i| queue(&p, &format!("dq{i}")).len()).sum();
    assert_eq!(left, 3, "{log}");
}

/// M-6: постоянная ошибка 4xx — очередь отбрасывается со строкой в `hooks.log`; 429 — остаётся.
#[test]
fn changed_queue_dropped_on_permanent_4xx() {
    let _g = serial();
    let (url, _) = common::stub(
        422,
        r#"{"type":"/problems/unprocessable","status":422,"detail":"files[0]: путь"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("flush-422", &url, "zam_x");
    put_queue(&p, "d1", &[("src/a.rs".into(), 'a')]);
    let pr = p.ev("UserPromptSubmit", "d1", json!({"prompt": "x"}));
    let _ = p.hook_content(&url, "prompt", "claude", pr.to_string().as_bytes());
    assert!(queue(&p, "d1").is_empty());
    assert!(p.log().contains("отброшена"), "{}", p.log());
    let (url, _) = common::stub(
        429,
        r#"{"status":429,"detail":"медленнее"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("flush-429", &url, "zam_x");
    put_queue(&p, "d2", &[("src/a.rs".into(), 'a')]);
    let pr = p.ev("UserPromptSubmit", "d2", json!({"prompt": "x"}));
    let _ = p.hook_content(&url, "prompt", "claude", pr.to_string().as_bytes());
    assert_eq!(queue(&p, "d2").len(), 1, "429 — повтор позже");
    // задача 9: 403, 404, 410 бывают временными (доступ не одобрен, старый сервер) — очередь
    // остаётся; 400 и 413 — отбрасывается
    for (code, keep) in [
        (403, true),
        (404, true),
        (410, true),
        (400, false),
        (413, false),
    ] {
        let (url, _) = common::stub(
            code,
            Box::leak(format!(r#"{{"status":{code},"detail":"x"}}"#).into_boxed_str()),
            Duration::ZERO,
        );
        let p = Proj::new(&format!("flush-{code}"), &url, "zam_x");
        put_queue(&p, "d3", &[("src/a.rs".into(), 'a')]);
        let pr = p.ev("UserPromptSubmit", "d3", json!({"prompt": "x"}));
        // содержимое (судьба очереди), не время: очередь уходит после `/recall(prompt)` в
        // остаток срока (M8.7 §2.5) — со щедрым бюджетом
        let _ = p.hook_content(&url, "prompt", "claude", pr.to_string().as_bytes());
        assert_eq!(queue(&p, "d3").len(), usize::from(keep), "{code}");
    }
}

/// M-8: отказ `apply_patch` (Codex, stderr) ставит пути патча в очередь — патч мог
/// примениться частично.
#[test]
fn failed_apply_patch_still_queues_paths() {
    let _g = serial();
    let p = Proj::new("patch-fail", DEAD, "zam_x");
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/a.rs"), b"half\n").unwrap();
    let patch = "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-a\n+b\n\
                 *** Update File: src/b.rs\n*** End Patch\n";
    let ev = p.ev(
        "PostToolUse",
        "pf",
        json!({"tool_name": "apply_patch", "tool_input": {"command": patch},
               "tool_response": {"stdout": "", "stderr": "error: hunk failed", "exit_code": 1}}),
    );
    let _ = p.hook_at(DEAD, "post-tool", "codex", ev.to_string().as_bytes());
    let q = queue(&p, "pf");
    assert_eq!(q.len(), 2, "{q:?}");
    assert_eq!(q[0], json!({"path": "src/a.rs", "hash": blake(b"half\n")}));
    assert_eq!(q[1]["hash"], "0".repeat(64));
    let ev = events(&p, "pf");
    assert_eq!(ev[0]["ev"], "error", "{ev:?}");
}

/// Ошибка Bash (`PostToolUseFailure`) командой `command` с текстом `error`.
fn bash_fail(p: &Proj, session: &str, command: &str, error: &str) -> Value {
    p.ev(
        "PostToolUseFailure",
        session,
        json!({"tool_name": "Bash", "tool_input": {"command": command}, "error": error}),
    )
}

/// Пара «ошибка → исправление» в журнале сессии: `cargo build` с ошибкой, правка `src/a.rs`,
/// `cargo build` без ошибки (сеть хукам не нужна — `DEAD`).
fn fix_pair(p: &Proj, session: &str) {
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/a.rs"), b"fn main() {}\n").unwrap();
    let steps = [
        bash_fail(
            p,
            session,
            "cargo build",
            "error[E0425]: cannot find value `x` in this scope",
        ),
        post_ok(
            p,
            session,
            "Edit",
            json!({"file_path": p.repo.join("src/a.rs")}),
        ),
        post_ok(p, session, "Bash", json!({"command": "cargo build"})),
    ];
    for s in steps {
        let _ = p.hook_at(DEAD, "post-tool", "claude", s.to_string().as_bytes());
    }
}

/// §9.2: `session-start` после `compact` (и `resume`) дописывает сводку журнала после текста
/// сервера; `startup` — без сводки; сервер недоступен — только сводка; журнала нет — только
/// сервер. Ключ `recovery` выключен в клиенте — без сводки.
#[test]
fn session_start_compact_appends_summary() {
    let _g = serial();
    let (url, tok) = start("compact-summary");
    let p = Proj::new("compact-summary", &url, &tok);
    p.insight("Пул соединений течёт", "gotcha", "global", &[]);
    let ss = |s: &str, src: &str| p.ev("SessionStart", s, json!({"source": src}));
    let _ = p.hook("session-start", &ss("cs", "startup"));
    fix_pair(&p, "cs");
    let c = context(
        &p.hook("session-start", &ss("cs", "compact")),
        "SessionStart",
    );
    let at = c
        .find("ZeroAIMemory: До сжатия в этой сессии: правились src/a.rs; ошибки: 1 (последняя: ")
        .unwrap_or_else(|| panic!("нет сводки: {c}"));
    assert!(
        c[..at].contains("Пул соединений течёт"),
        "сервер — первым: {c}"
    );
    assert!(
        c[at..].contains("исправлены: ")
            && c[at..].contains("cannot find value")
            && c[at..].contains("→ src/a.rs; записей в память: 0"),
        "{c}"
    );
    assert!(c.ends_with("записей в память: 0"), "{c}");
    let c = context(
        &p.hook("session-start", &ss("cs", "resume")),
        "SessionStart",
    );
    assert!(c.contains("До сжатия в этой сессии"), "{c}");
    let c = context(
        &p.hook("session-start", &ss("cs", "startup")),
        "SessionStart",
    );
    assert!(!c.contains("До сжатия"), "{c}");
    // сервер недоступен — строка о сбое и сводка (аудит 3, A19)
    let (o, _) = p.hook_at(
        DEAD,
        "session-start",
        "claude",
        ss("cs", "compact").to_string().as_bytes(),
    );
    let c = context(&o, "SessionStart");
    let at = c
        .find("\n\nZeroAIMemory: До сжатия в этой сессии")
        .unwrap_or_else(|| panic!("нет сводки: {c}"));
    assert!(
        c[..at].starts_with(UNAVAILABLE) && !c[..at].contains('\n'),
        "{c}"
    );
    // журнала нет — только сервер
    let c = context(
        &p.hook("session-start", &ss("cs-new", "compact")),
        "SessionStart",
    );
    assert!(
        c.contains("Пул соединений") && !c.contains("До сжатия"),
        "{c}"
    );
    // `recovery` выключен в клиенте
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\nrecovery = false\n",
    )
    .unwrap();
    let c = context(
        &p.hook("session-start", &ss("cs", "compact")),
        "SessionStart",
    );
    assert!(!c.contains("До сжатия"), "{c}");
}

/// Задача 9 (замечание ревью задачи 8): очереди изменённых файлов уходят до `GET /file-refs` —
/// индекс `file-refs.json` после `session-start` уже несёт устарелость по отправленным хэшам.
#[test]
fn session_start_flushes_before_file_refs() {
    let _g = serial();
    let (url, tok) = start("flush-order");
    let p = Proj::new("flush-order", &url, &tok);
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/pool.rs"), b"v1\n").unwrap();
    let o = p.zam(
        &[
            "log",
            "insight",
            "--kind",
            "gotcha",
            "--title",
            "Пул течёт",
            "--ref",
            "src/pool.rs",
        ],
        "Разобрано.\n".as_bytes(),
    );
    ok(&o);
    std::fs::write(p.repo.join("src/pool.rs"), b"v2\n").unwrap();
    let edit = post_ok(
        &p,
        "fo",
        "Edit",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    let _ = p.hook_at(DEAD, "post-tool", "claude", edit.to_string().as_bytes());
    assert_eq!(queue(&p, "fo").len(), 1);
    let ss = p.ev("SessionStart", "fo", json!({"source": "startup"}));
    let _ = p.hook_content(&url, "session-start", "claude", ss.to_string().as_bytes());
    assert!(queue(&p, "fo").is_empty(), "{}", p.log());
    let cache: Value =
        serde_json::from_str(&std::fs::read_to_string(p.cache().join("file-refs.json")).unwrap())
            .unwrap();
    assert_eq!(cache["refs"][0]["items"][0]["state"], "stale", "{cache}");
}

/// §9.3: пара «ошибка → исправление» и правки — единственное напоминание `Stop` предлагает
/// записать новую повторно полезную ловушку и выбрать `error_regex` после ошибки и `command_regex`
/// с подкомандой, скриптом или ключом до команды (M8.7 §4.3, M8.10 §17.6в п. 4, текст M9.2);
/// второго на ту же пару нет.
#[test]
fn checkpoint_reminds_fix_once() {
    let _g = serial();
    let (url, tok) = start("checkpoint-fix");
    let p = Proj::new("checkpoint-fix", &url, &tok);
    let _ = p.hook(
        "session-start",
        &p.ev("SessionStart", "fx", json!({"source": "startup"})),
    );
    fix_pair(&p, "fx");
    let stop = p.ev("Stop", "fx", json!({"stop_hook_active": false}));
    let v = hook_json(&p.hook("checkpoint", &stop));
    assert_eq!(v["decision"], "block", "{v}");
    let r = v["reason"].as_str().unwrap();
    assert!(r.contains("zam log changelog"), "{r}");
    let line = r
        .lines()
        .find(|l| {
            l.starts_with(
                "ZeroAIMemory: если это новая повторно полезная ловушка — запиши gotcha/failure и выбери подходящие триггеры: error_regex — после ошибки «",
            )
        })
        .unwrap_or_else(|| panic!("нет строки пары: {r}"));
    assert!(
        line.contains("cannot find value")
            && line.contains(
                "command_regex на `cargo` вместе с подкомандой, скриптом или ключом \
                 (`python\\s+build_docx\\.py`, не голое имя) — предупредит до команды"
            )
            && line.contains("(правки: src/a.rs)"),
        "{line}"
    );
    empty(&p.hook("checkpoint", &stop));
}

/// §9.3: после пары записан insight — CLI агента (`zam log insight`) или MCP `memory_log`
/// (`post-tool`) — строки пары в напоминании нет.
#[test]
fn checkpoint_no_fix_reminder_after_insight_write() {
    let _g = serial();
    let (url, tok) = start("checkpoint-nofix");
    let p = Proj::new("checkpoint-nofix", &url, &tok);
    let stop = |s: &str| {
        p.hook(
            "checkpoint",
            &p.ev("Stop", s, json!({"stop_hook_active": false})),
        )
    };
    // CLI в сессии хуков (session.json): запись insight — в журнал и `memory_writes`
    let _ = p.hook(
        "session-start",
        &p.ev("SessionStart", "nf-1", json!({"source": "startup"})),
    );
    fix_pair(&p, "nf-1");
    let o = p
        .cmd(&p.url)
        .env("CLAUDECODE", "1")
        .args([
            "log",
            "insight",
            "--kind",
            "gotcha",
            "--title",
            "E0425 после переименования",
        ])
        .write_stdin("Разбор.\n")
        .output()
        .unwrap();
    ok(&o);
    assert!(
        events(&p, "nf-1")
            .iter()
            .any(|e| e["ev"] == "memory_write" && e["kind"] == "insight")
    );
    empty(&stop("nf-1"));
    // MCP memory_log (успешный PostToolUse) — `memory_write` в журнал; сервер счётчик MCP здесь
    // не видит, поэтому общее напоминание остаётся, а строки пары нет
    let _ = p.hook(
        "session-start",
        &p.ev("SessionStart", "nf-2", json!({"source": "startup"})),
    );
    fix_pair(&p, "nf-2");
    let failed = p.ev(
        "PostToolUse",
        "nf-2",
        json!({"tool_name": "mcp__zeroaimemory__memory_log",
               "tool_input": {"kind": "insight", "title": "x"},
               "tool_response": {"isError": true}}),
    );
    let _ = p.hook_at(DEAD, "post-tool", "claude", failed.to_string().as_bytes());
    assert!(!events(&p, "nf-2").iter().any(|e| e["ev"] == "memory_write"));
    let mcp = post_ok(
        &p,
        "nf-2",
        "mcp__zeroaimemory__memory_log",
        json!({"kind": "insight", "title": "E0425"}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", mcp.to_string().as_bytes())
            .0,
    );
    assert!(
        events(&p, "nf-2")
            .iter()
            .any(|e| e["ev"] == "memory_write" && e["kind"] == "insight")
    );
    let v = hook_json(&stop("nf-2"));
    let r = v["reason"].as_str().unwrap_or_default();
    assert!(!r.contains("error_regex"), "{v}");
}

/// §9.3: тот же отпечаток ошибки третий раз за сессию — строка о повторе, раз на отпечаток;
/// другая ошибка считается отдельно; `post_tool` выключен — строка всё равно есть.
#[test]
fn post_tool_loop_third_time_hint() {
    let _g = serial();
    let p = Proj::new("loop", DEAD, "zam_x");
    let run = |s: &str, err: &str| {
        let ev = bash_fail(&p, s, "npm test", err);
        let (o, _) = p.hook_at(DEAD, "post-tool", "claude", ev.to_string().as_bytes());
        ok(&o)
    };
    const LOOP: &str = "ZeroAIMemory: эта ошибка повторяется";
    // номер строки в тексте ошибки не меняет отпечаток
    assert!(!run("lp", "Error: boom at a.js:10:5").contains(LOOP));
    assert!(!run("lp", "Error: boom at a.js:11:2").contains(LOOP));
    let third = run("lp", "Error: boom at a.js:12:1");
    let v: Value = serde_json::from_str(third.trim()).unwrap();
    let c = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        c.contains(
            "ZeroAIMemory: эта ошибка повторяется 3-й раз в сессии — проверь память \
             (memory_search) или запиши разбор"
        ),
        "{c}"
    );
    assert!(
        !run("lp", "Error: boom at a.js:13:1").contains(LOOP),
        "раз на отпечаток"
    );
    for _ in 0..2 {
        assert!(!run("lp", "TypeError: other").contains(LOOP));
    }
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\npost_tool = false\n",
    )
    .unwrap();
    assert!(run("lp", "TypeError: other").contains("повторяется 3-й раз"));
    // другая сессия — счёт заново
    assert!(!run("lp2", "Error: boom at a.js:1:1").contains(LOOP));
}

// ---------- M4.5, задача 10: очередь запусков субагентов, `subagent-start` ----------

/// `PreToolUse` запуска субагента (Claude: `Agent`/`Task`).
fn spawn_ev(p: &Proj, session: &str, tool: &str, agent_type: Option<&str>, prompt: &str) -> Value {
    let mut ti = json!({"description": "d", "prompt": prompt});
    if let Some(t) = agent_type {
        ti["subagent_type"] = json!(t);
    }
    p.ev(
        "PreToolUse",
        session,
        json!({"tool_name": tool, "tool_use_id": "u1", "tool_input": ti}),
    )
}

fn sub_ev(p: &Proj, session: &str, agent_id: &str, agent_type: &str) -> Value {
    p.ev(
        "SubagentStart",
        session,
        json!({"agent_id": agent_id, "agent_type": agent_type}),
    )
}

/// Очередь запусков сессии (`spawn-<сессия>.json`); нет файла — пусто.
fn spawns(p: &Proj, session: &str) -> Vec<Value> {
    let Some(f) = p.session_file("spawn", session, ".json") else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<Value>>(&std::fs::read_to_string(f).unwrap()).unwrap()
}

/// `pre-tool` без сети на сервере `DEAD`.
fn pre_dead(p: &Proj, ev: &Value) -> Output {
    p.hook_at(DEAD, "pre-tool", "claude", ev.to_string().as_bytes())
        .0
}

/// `pre-tool` на `Agent`/`Task` пишет запуск в очередь: тип (нет — `general-purpose`) и первые
/// 2000 символов задачи; вывода нет. Выключенный `pre_tool` очередь не гасит; гасят выключенные
/// вместе `subagent_start` и `subagent_handoff` (M8.8: задачу берёт и `subagent-stop`).
#[test]
fn pre_tool_agent_queues_spawn() {
    let _g = serial();
    let p = Proj::new("spawn-queue", DEAD, "zam_x");
    let long = format!("Найди кэш {}", "я".repeat(3000));
    empty(&pre_dead(
        &p,
        &spawn_ev(&p, "sq", "Agent", Some("Explore"), &long),
    ));
    empty(&pre_dead(&p, &spawn_ev(&p, "sq", "Task", None, "вторая")));
    let q = spawns(&p, "sq");
    assert_eq!(q.len(), 2, "{q:?}");
    assert_eq!(q[0]["agent_type"], "Explore");
    let task = q[0]["task"].as_str().unwrap();
    assert_eq!(task.chars().count(), 2000);
    assert!(task.starts_with("Найди кэш я"), "{task}");
    assert!(q[0]["at"].as_u64().unwrap() > 0);
    assert_eq!(q[1]["agent_type"], "general-purpose");
    assert_eq!(q[1]["task"], "вторая");
    // другой инструмент — не запуск
    empty(&pre_dead(&p, &spawn_ev(&p, "sq", "Bash", Some("x"), "y")));
    assert_eq!(spawns(&p, "sq").len(), 2);
    let cfg = p.repo.join(".zeroaimemory/config.toml");
    std::fs::write(&cfg, "[hooks]\npre_tool = false\n").unwrap();
    pre_dead(&p, &spawn_ev(&p, "sq", "Agent", Some("Plan"), "третья"));
    assert_eq!(spawns(&p, "sq").len(), 3);
    std::fs::write(&cfg, "[hooks]\nsubagent_start = false\n").unwrap();
    pre_dead(&p, &spawn_ev(&p, "sq", "Agent", Some("Plan"), "четвёртая"));
    assert_eq!(spawns(&p, "sq").len(), 4);
    std::fs::write(
        &cfg,
        "[hooks]\nsubagent_start = false\nsubagent_handoff = false\n",
    )
    .unwrap();
    pre_dead(&p, &spawn_ev(&p, "sq", "Agent", Some("Plan"), "пятая"));
    assert_eq!(spawns(&p, "sq").len(), 4);
}

/// До 8 записей (старейшие отбрасываются); запись старше 10 минут не выдаётся и удаляется;
/// выданная запись уходит из очереди (тип — без учёта регистра).
#[test]
fn spawn_queue_ttl_and_cap() {
    let _g = serial();
    let p = Proj::new("spawn-ttl", DEAD, "zam_x");
    for i in 0..10 {
        pre_dead(
            &p,
            &spawn_ev(&p, "st", "Agent", Some("Explore"), &format!("t{i}")),
        );
    }
    let q = spawns(&p, "st");
    let tasks: Vec<&str> = q.iter().map(|s| s["task"].as_str().unwrap()).collect();
    assert_eq!(tasks, ["t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"]);
    // просроченная запись: время первой — 11 минут назад
    let f = p.session_file("spawn", "st", ".json").unwrap();
    let mut q = q.clone();
    let now = q[7]["at"].as_u64().unwrap();
    q[0]["at"] = json!(now - 11 * 60 * 1000);
    q[0]["agent_type"] = json!("Plan");
    std::fs::write(&f, serde_json::to_string(&q).unwrap()).unwrap();
    // сервер выключен: вывода нет, но очередь обработана
    let sub = |id: &str, t: &str| {
        p.hook_at(
            DEAD,
            "subagent-start",
            "claude",
            sub_ev(&p, "st", id, t).to_string().as_bytes(),
        )
        .0
    };
    empty(&sub("a1", "Plan"));
    let tasks: Vec<String> = spawns(&p, "st")
        .iter()
        .map(|s| s["task"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(tasks, ["t3", "t4", "t5", "t6", "t7", "t8", "t9"]);
    // старейшая подходящая уходит
    empty(&sub("a2", "explore"));
    let q = spawns(&p, "st");
    assert_eq!(q.len(), 6);
    assert_eq!(q[0]["task"], "t4");
}

/// Сервер с ловушками в Knowledge: запуск субагента `Plan` с задачей про пульсар — пакет под
/// задачу (только найденное), сессия `<session>:<agent_id>` с `parent_id` и `agent_type`,
/// событие `subagent` в журнале родителя; запись `Explore` остаётся в очереди.
#[test]
fn subagent_start_uses_matching_spawn() {
    let _g = serial();
    let (url, tok) = start("subagent-match");
    let p = Proj::new("subagent-match", &url, &tok);
    let pulsar = p.insight("Пульсар мигает по таймеру", "gotcha", "global", &[]);
    let quasar = p.insight("Квазар светит ярко", "gotcha", "global", &[]);
    for (t, task) in [("Explore", "квазар светит"), ("Plan", "пульсар мигает")]
    {
        p.hook("pre-tool", &spawn_ev(&p, "sm", "Agent", Some(t), task));
    }
    let c = context(
        &p.hook("subagent-start", &sub_ev(&p, "sm", "ag-1", "Plan")),
        "SubagentStart",
    );
    assert!(c.contains("### Ловушки"), "{c}");
    assert!(c.contains(&format!("i:{pulsar}")), "{c}");
    assert!(!c.contains(&format!("i:{quasar}")), "{c}");
    let q = spawns(&p, "sm");
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["agent_type"], "Explore");
    let s = p.session("sm:ag-1");
    assert_eq!(s["parent_id"], "sm", "{s}");
    assert_eq!(s["agent_type"], "Plan", "{s}");
    assert_eq!(s["agent"], "claude-code", "{s}");
    assert_eq!(s["solution"], G, "{s}");
    let ev = events(&p, "sm");
    assert!(
        ev.iter()
            .any(|e| e["ev"] == "subagent" && e["agent_type"] == "Plan" && e["agent_id"] == "ag-1"),
        "{ev:?}"
    );
    // Codex: тот же формат вывода
    p.hook(
        "pre-tool",
        &spawn_ev(&p, "sm", "Agent", Some("Plan"), "пульсар мигает"),
    );
    let (o, _) = p.hook_content(
        &url,
        "subagent-start",
        "codex",
        sub_ev(&p, "sm", "ag-2", "Plan").to_string().as_bytes(),
    );
    assert!(context(&o, "SubagentStart").contains(&format!("i:{pulsar}")));
    // выключенный subagent_start — тишина
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\nsubagent_start = false\n",
    )
    .unwrap();
    empty(&p.hook("subagent-start", &sub_ev(&p, "sm", "ag-3", "Explore")));
}

/// Нет подходящей записи в очереди — общий мини-дайджест (ловушки, без разделов пакета под
/// задачу); очередь другого типа не трогается; без `agent_id` — пакет в своей сессии субагента.
#[test]
fn subagent_start_without_spawn_generic() {
    let _g = serial();
    let (url, tok) = start("subagent-generic");
    let p = Proj::new("subagent-generic", &url, &tok);
    let pulsar = p.insight("Пульсар мигает по таймеру", "gotcha", "global", &[]);
    let quasar = p.insight("Квазар светит ярко", "gotcha", "global", &[]);
    p.hook(
        "pre-tool",
        &spawn_ev(&p, "sg", "Agent", Some("Explore"), "квазар"),
    );
    let c = context(
        &p.hook("subagent-start", &sub_ev(&p, "sg", "ag-1", "Plan")),
        "SubagentStart",
    );
    assert!(c.contains("### Ловушки"), "{c}");
    assert!(c.contains(&format!("i:{pulsar}")), "{c}");
    assert!(c.contains(&format!("i:{quasar}")), "{c}");
    for s in ["### Решения", "### Термины", "### Файлы"] {
        assert!(!c.contains(s), "{s}: {c}");
    }
    assert_eq!(spawns(&p, "sg").len(), 1);
    let ev = p.ev("SubagentStart", "sg2", json!({"agent_type": "Plan"}));
    let c = context(&p.hook("subagent-start", &ev), "SubagentStart");
    assert!(c.contains("### Ловушки"), "{c}");
    // задача 19 M6: пакет — в своей сессии субагента с parent_id родителя
    assert_eq!(t19_children(&p, "sg2").len(), 1);
}

/// Сервер недоступен — тишина и код 0; событие `subagent` в журнале есть, запись очереди взята.
#[test]
fn subagent_start_server_down_silent() {
    let _g = serial();
    let p = Proj::new("subagent-down", DEAD, "zam_x");
    pre_dead(&p, &spawn_ev(&p, "sd", "Agent", Some("Plan"), "пульсар"));
    assert_eq!(spawns(&p, "sd").len(), 1);
    let (o, d) = p.hook_best(
        DEAD,
        "subagent-start",
        "claude",
        sub_ev(&p, "sd", "a1", "Plan").to_string().as_bytes(),
    );
    empty(&o);
    assert!(d <= max_inner("subagent-start"), "{d:?}");
    assert!(spawns(&p, "sd").is_empty());
    let ev = events(&p, "sd");
    assert!(ev.iter().any(|e| e["ev"] == "subagent"), "{ev:?}");
}

/// Бюджет 300 мс: с живым сервером внутри процесса медиана — в бюджете, p95 ≤ 1200 мс (×4, как
/// `session-start`; [`assert_series`]); сервер, который принимает соединение и молчит, — тишина
/// не дольше полутора бюджетов (лучший из повторов).
#[test]
fn subagent_start_budget_300ms() {
    let _g = serial();
    let (url, tok) = start("subagent-budget");
    let p = Proj::new("subagent-budget", &url, &tok);
    p.insight("Пульсар мигает по таймеру", "gotcha", "global", &[]);
    let mut times = Vec::new();
    let mut answered = 0;
    for i in 0..20 {
        let s = format!("sb{i}");
        p.hook(
            "pre-tool",
            &spawn_ev(&p, &s, "Agent", Some("Plan"), "пульсар мигает"),
        );
        let (o, d) = p.hook_at(
            &url,
            "subagent-start",
            "claude",
            sub_ev(&p, &s, "a1", "Plan").to_string().as_bytes(),
        );
        // отладочная сборка на HDD: запись учёта показа (fsync) изредка не укладывается в
        // бюджет — тогда хук молчит, что и проверяется; большинство ответов — с пакетом
        if !ok(&o).trim().is_empty() {
            answered += 1;
        }
        times.push(d);
    }
    // ревью задачи 10: release-сборка обязана ответить пакетом на все 20 вызовов, послабление
    // 15 из 20 — только для отладочной сборки
    let need = if cfg!(debug_assertions) { 15 } else { 20 };
    assert!(
        answered >= need,
        "с пакетом только {answered} из 20 (нужно {need})"
    );
    let q = assert_series(
        "subagent-start",
        times,
        Duration::from_millis(budget_ms("subagent-start")),
        max_for("subagent-start"),
        &[],
    );
    eprintln!("ZAM_TIMING subagent-start внутри процесса p95={q:?}");
    // «чёрная дыра»: соединение принято, ответа нет
    let hole = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", hole.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut keep = Vec::new();
        for s in hole.incoming().flatten() {
            keep.push(s);
        }
    });
    let (o, d) = p.hook_best(
        &addr,
        "subagent-start",
        "claude",
        sub_ev(&p, "sb-hole", "a1", "Plan").to_string().as_bytes(),
    );
    empty(&o);
    assert!(d <= max_inner("subagent-start"), "{d:?}");
}

/// Ревью задачи 10 (M-2): `session-start` снимает просроченные записи очереди своей сессии, а
/// файл очереди без изменений дольше часа удаляется уборкой кэша (не через 7 дней).
#[test]
fn spawn_queue_pruned_on_session_start_and_gc() {
    let _g = serial();
    let p = Proj::new("spawn-gc", DEAD, "zam_x");
    for s in ["sp", "old"] {
        pre_dead(
            &p,
            &spawn_ev(&p, s, "Agent", Some("Plan"), &format!("{s}-1")),
        );
        pre_dead(
            &p,
            &spawn_ev(&p, s, "Agent", Some("Plan"), &format!("{s}-2")),
        );
    }
    // первая запись `sp` — 11 минут назад
    let f = p.session_file("spawn", "sp", ".json").unwrap();
    let mut q = spawns(&p, "sp");
    let now = q[1]["at"].as_u64().unwrap();
    q[0]["at"] = json!(now - 11 * 60 * 1000);
    std::fs::write(&f, serde_json::to_string(&q).unwrap()).unwrap();
    // файл `old` не менялся два часа
    let old = p.session_file("spawn", "old", ".json").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))
        .unwrap();
    let ev = p.ev("SessionStart", "sp", json!({"source": "startup"}));
    let (o, _) = p.hook_at(DEAD, "session-start", "claude", ev.to_string().as_bytes());
    ok(&o);
    let tasks: Vec<String> = spawns(&p, "sp")
        .iter()
        .map(|s| s["task"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(tasks, ["sp-2"]);
    assert!(!old.exists(), "файл очереди старше часа не удалён");
}

/// Очередь учёта токенов сессии (`tokens-<сессия>.jsonl`), строки JSON.
fn token_queue(p: &Proj, session: &str) -> Vec<Value> {
    let Some(f) = p.session_file("tokens", session, ".jsonl") else {
        return Vec::new();
    };
    std::fs::read_to_string(f)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Оценка токенов клиента (как `zam_markdown::ApproxCounter`): ⌈символы / 3,5⌉.
fn approx_tokens(s: &str) -> u64 {
    (s.chars().count() as u64 * 2).div_ceil(7)
}

/// Хуки с локальным выводом (M4.5 §9.5): `pre-tool` копит выданное в очереди учёта без сети;
/// сервер недоступен — очередь цела; следующий сетевой хук (`prompt`) отправляет её пачкой
/// `POST /sessions {tokens}` и удаляет; `GET /sessions/{id}` отдаёт `pre_tool: {calls, tokens}`.
#[test]
fn local_tokens_flushed_by_hook() {
    let _g = serial();
    let (url, tok) = start("tokens");
    let p = Proj::new("tokens", &url, &tok);
    write_cache(&p, &url);
    let mut want = 0;
    let (o, _) = p.hook_content(
        &url,
        "pre-tool",
        "claude",
        write_ev(&p, "tk", "scripts/deploy.sh")
            .to_string()
            .as_bytes(),
    );
    want += approx_tokens(&context(&o, "PreToolUse"));
    let push = p.ev(
        "PreToolUse",
        "tk",
        json!({"tool_name": "Bash", "tool_input": {"command": "git push --force"}}),
    );
    let (o, _) = p.hook_content(&url, "pre-tool", "claude", push.to_string().as_bytes());
    want += approx_tokens(&context(&o, "PreToolUse"));
    // тишина — не выдача
    let quiet = p.ev(
        "PreToolUse",
        "tk",
        json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}),
    );
    let (o, _) = p.hook_content(&url, "pre-tool", "claude", quiet.to_string().as_bytes());
    empty(&o);
    let q = token_queue(&p, "tk");
    assert_eq!(q.len(), 2, "{q:?}");
    assert!(q.iter().all(|l| l["e"] == "pre_tool"), "{q:?}");
    assert_eq!(
        q.iter().map(|l| l["t"].as_u64().unwrap()).sum::<u64>(),
        want
    );
    // сервер недоступен — очередь остаётся до следующего сетевого хука
    let pr = p.ev("UserPromptSubmit", "tk", json!({"prompt": "zzqx"}));
    let _ = p.hook_at(DEAD, "prompt", "claude", pr.to_string().as_bytes());
    assert_eq!(token_queue(&p, "tk").len(), 2, "ошибка — очередь цела");
    let _ = p.hook_content(&url, "prompt", "claude", pr.to_string().as_bytes());
    assert!(token_queue(&p, "tk").is_empty(), "очередь отправлена");
    let s = p.session("tk");
    assert_eq!(
        s["tokens"]["pre_tool"],
        json!({"calls": 2, "tokens": want}),
        "{s}"
    );
}

/// Ревью задачи 12: очередь учёта токенов — жёсткий предел 64 КиБ. Полная очередь не растёт,
/// выдача хука не меняется, причина — строка в `hooks.log`.
#[test]
fn token_queue_capped_at_64k() {
    let _g = serial();
    let p = Proj::new("tokens-cap", DEAD, "zam_x");
    write_cache(&p, DEAD);
    let ev = write_ev(&p, "tc", "scripts/deploy.sh").to_string();
    let (o, _) = p.hook_at(DEAD, "pre-tool", "claude", ev.as_bytes());
    let first = context(&o, "PreToolUse");
    assert!(!first.is_empty(), "{o:?}");
    assert_eq!(token_queue(&p, "tc").len(), 1);
    let f = p.session_file("tokens", "tc", ".jsonl").unwrap();
    // почти полная очередь: следующая строка уже не помещается в 64 КиБ
    let line = "{\"e\":\"pre_tool\",\"t\":1}\n";
    let have = std::fs::metadata(&f).unwrap().len() as usize;
    let pad = line.repeat((64 * 1024 - have) / line.len());
    let mut text = std::fs::read_to_string(&f).unwrap();
    text.push_str(&pad);
    std::fs::write(&f, &text).unwrap();
    let before = std::fs::metadata(&f).unwrap().len();
    assert!(before <= 64 * 1024 && before + 30 > 64 * 1024, "{before}");
    // другой триггер — выдача есть, но в очередь уже не попадает
    let push = p.ev(
        "PreToolUse",
        "tc",
        json!({"tool_name": "Bash", "tool_input": {"command": "git push --force"}}),
    );
    let (o, _) = p.hook_at(DEAD, "pre-tool", "claude", push.to_string().as_bytes());
    assert!(!context(&o, "PreToolUse").is_empty(), "{o:?}");
    assert_eq!(
        std::fs::metadata(&f).unwrap().len(),
        before,
        "сверх предела не дописано"
    );
    assert!(
        p.log().contains("очередь учёта токенов полна (64 КиБ)"),
        "{}",
        p.log()
    );
}

// ---------- M5.6, задача 6: символы в хуках и автосинхронизация карты кода ----------

/// Элемент индекса: `(id, вид, заголовок, символ)`.
type Item<'a> = (&'a str, &'a str, &'a str, Option<&'a str>);

/// Индекс `file-refs.json` с элементами по путям.
fn write_symbol_refs(p: &Proj, server: &str, paths: &[(&str, &[Item])]) {
    let refs: Vec<Value> = paths
        .iter()
        .map(|(path, items)| {
            let items: Vec<Value> = items
                .iter()
                .map(|(id, kind, title, symbol)| {
                    let mut o = json!({"id": id, "kind": kind, "title": title, "state": "ok"});
                    if let Some(s) = symbol {
                        o["symbol"] = json!(s);
                    }
                    o
                })
                .collect();
            json!({"path": path, "items": items})
        })
        .collect();
    let c = json!({"etag": "s1", "fetched_at": "2026-11-03T00:00:00Z", "server": server,
                   "solution": G, "refs": refs});
    std::fs::create_dir_all(p.cache()).unwrap();
    std::fs::write(p.cache().join("file-refs.json"), c.to_string()).unwrap();
}

const LIB_RS: &[u8] = b"pub fn foo() -> u32 {\n    1\n}\n\npub fn bar() -> u32 {\n    2\n}\n";

#[test]
fn post_tool_edit_queues_symbol_hashes_for_symbol_refs() {
    let _g = serial();
    let p = Proj::new("post-edit-sym", DEAD, "zam_x");
    write_symbol_refs(
        &p,
        DEAD,
        &[
            ("src/lib.rs", &[("n:N1", "note", "О foo", Some("foo"))]),
            ("src/plain.rs", &[("i:I1", "gotcha", "Файл", None)]),
            ("src/gone.rs", &[("n:N2", "note", "О baz", Some("baz"))]),
        ],
    );
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/lib.rs"), LIB_RS).unwrap();
    std::fs::write(p.repo.join("src/plain.rs"), LIB_RS).unwrap();
    for f in ["src/lib.rs", "src/plain.rs", "src/gone.rs"] {
        let v = post_ok(
            &p,
            "sy1",
            "Edit",
            json!({"file_path": p.repo.join(f), "old_string": "1", "new_string": "1"}),
        );
        empty(
            &p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes())
                .0,
        );
    }
    let q = queue(&p, "sy1");
    assert_eq!(q.len(), 3, "{q:?}");
    assert_eq!(q[0]["path"], "src/lib.rs");
    assert_eq!(q[0]["hash"], blake(LIB_RS));
    // все символы файла, а не только из ссылок (решение составителя плана 5)
    let syms = q[0]["symbols"]
        .as_array()
        .unwrap_or_else(|| panic!("{q:?}"));
    let quals: Vec<&str> = syms.iter().map(|s| s["qual"].as_str().unwrap()).collect();
    assert_eq!(quals, ["foo", "bar"], "{q:?}");
    for s in syms {
        let b = s["body_hash"].as_str().unwrap();
        assert_eq!(b.len(), 16, "{s}");
        assert!(b.bytes().all(|c| c.is_ascii_hexdigit()), "{s}");
    }
    // у пути без символьных ссылок — без symbols (как M4.5)
    assert_eq!(q[1], json!({"path": "src/plain.rs", "hash": blake(LIB_RS)}));
    // удалённый — нули без символов (сервер: symbol_removed)
    assert_eq!(q[2], json!({"path": "src/gone.rs", "hash": "0".repeat(64)}));
}

#[test]
fn post_tool_edit_big_file_no_symbols() {
    let _g = serial();
    let p = Proj::new("post-edit-big", DEAD, "zam_x");
    write_symbol_refs(
        &p,
        DEAD,
        &[("src/big.rs", &[("n:N1", "note", "О foo", Some("foo"))])],
    );
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    let mut big = LIB_RS.to_vec();
    while big.len() <= 512 * 1024 {
        big.extend_from_slice(b"// padding padding padding padding padding padding padding\n");
    }
    std::fs::write(p.repo.join("src/big.rs"), &big).unwrap();
    let v = post_ok(
        &p,
        "big1",
        "Write",
        json!({"file_path": p.repo.join("src/big.rs"), "content": "x"}),
    );
    empty(
        &p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes())
            .0,
    );
    assert_eq!(
        queue(&p, "big1"),
        vec![json!({"path": "src/big.rs", "hash": blake(&big)})]
    );
}

/// Обе формы строки знания о файле (решение составителя плана 13): только ссылки на один
/// символ — «о `Sym` в <путь>», смесь — «о файле <путь>: `Sym`: …» (символьные первыми).
#[test]
fn file_hint_names_symbol() {
    let _g = serial();
    let p = Proj::new("hint-sym", DEAD, "zam_x");
    write_symbol_refs(
        &p,
        DEAD,
        &[
            (
                "src/store.rs",
                &[
                    ("i:I1", "gotcha", "Открытие базы", Some("Store::open")),
                    ("n:N1", "note", "Схема", Some("Store::open")),
                ],
            ),
            (
                "src/api.rs",
                &[
                    ("c:C1", "changelog", "Маршруты", None),
                    ("i:I2", "gotcha", "Ошибки", Some("ApiError")),
                ],
            ),
        ],
    );
    let read = |s: &str, f: &str| {
        let v = post_ok(&p, s, "Read", json!({"file_path": p.repo.join(f)}));
        context(
            &p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes())
                .0,
            "PostToolUse",
        )
    };
    assert_eq!(
        read("h1", "src/store.rs"),
        "ZeroAIMemory: о `Store::open` в src/store.rs в памяти: Открытие базы [gotcha] i:I1; \
         Схема [note] n:N1"
    );
    assert_eq!(
        read("h1", "src/api.rs"),
        "ZeroAIMemory: о файле src/api.rs в памяти: `ApiError`: Ошибки [gotcha] i:I2; \
         Маршруты [changelog] c:C1"
    );
    // pre-tool перед правкой — та же строка
    let pre = p.ev(
        "PreToolUse",
        "h2",
        json!({"tool_name": "Edit", "tool_input": {"file_path": p.repo.join("src/store.rs")}}),
    );
    let c = context(
        &p.hook_at(DEAD, "pre-tool", "claude", pre.to_string().as_bytes())
            .0,
        "PreToolUse",
    );
    assert!(
        c.starts_with("ZeroAIMemory: о `Store::open` в src/store.rs в памяти:"),
        "{c}"
    );
}

/// §17 п. 12: кэш `file-refs.json` без поля `symbol` (клиент M4.5) читается.
#[test]
fn old_file_refs_cache_without_symbol_reads() {
    let _g = serial();
    let p = Proj::new("old-refs-cache", DEAD, "zam_x");
    write_file_refs(&p, DEAD);
    let raw = std::fs::read_to_string(p.cache().join("file-refs.json")).unwrap();
    assert!(!raw.contains("symbol"), "{raw}");
    let v = post_ok(
        &p,
        "old1",
        "Read",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    let (o, _) = p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes());
    assert_eq!(context(&o, "PostToolUse"), POOL_LINE);
}

/// Строки очереди `changed-*.jsonl` без `symbols` (клиент M4.5) и с ними — обе уходят на сервер.
#[test]
fn old_changed_queue_line_without_symbols_reads() {
    let _g = serial();
    let (url, tok) = start("old-queue");
    let p = Proj::new("old-queue", &url, &tok);
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/x.rs"), b"x").unwrap();
    let o = p.zam(
        &[
            "log", "insight", "--kind", "gotcha", "--title", "О x", "--scope", "solution", "--ref",
            "src/x.rs",
        ],
        "Подробно.\n".as_bytes(),
    );
    ok(&o);
    let line_old = json!({"path": "src/x.rs", "hash": "1".repeat(64)});
    let line_new = json!({"path": "src/y.rs", "hash": "2".repeat(64),
                          "symbols": [{"qual": "foo", "body_hash": "a".repeat(16)}]});
    // очереди создаёт хук правки (имя файла — с хэшем id); затем строки подменяются
    for (s, l) in [("oq1", &line_old), ("oq2", &line_new)] {
        let v = post_ok(
            &p,
            s,
            "Write",
            json!({"file_path": p.repo.join("src/x.rs")}),
        );
        let _ = p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes());
        let f = p.session_file("changed", s, ".jsonl").expect("очередь");
        std::fs::write(&f, format!("{l}\n")).unwrap();
    }
    let o = p.hook(
        "session-start",
        &p.ev("SessionStart", "oq3", json!({"source": "startup"})),
    );
    ok(&o);
    assert!(
        p.session_file("changed", "oq1", ".jsonl").is_none(),
        "{}",
        p.log()
    );
    assert!(
        p.session_file("changed", "oq2", ".jsonl").is_none(),
        "{}",
        p.log()
    );
    assert!(!p.log().contains("files/changed"), "{}", p.log());
    let idx = file_refs_index(&p);
    assert_eq!(ref_state(&idx, "src/x.rs"), ["stale"], "{idx}");
}

/// Ненастроенный адрес: фоновая `zam code sync` запускается (хуку сервер для запуска не нужен)
/// и сразу выходит с ошибкой конфигурации — без замка и сети.
const NO_URL: &str = "no-url";

/// Фиктивный `.git` проекта: `HEAD` → ветка `main` с коммитом `sha`.
fn git_head(p: &Proj, sha: &str) {
    let g = p.repo.join(".git");
    std::fs::create_dir_all(g.join("refs/heads")).unwrap();
    std::fs::write(g.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(g.join("refs/heads/main"), format!("{sha}\n")).unwrap();
}

/// Запуски фоновой синхронизации в `hooks.log`: время запуска, мс.
fn spawns_logged(p: &Proj) -> Vec<f64> {
    spawn_parts(p).into_iter().map(|x| x.total).collect()
}

/// Время запуска фоновой синхронизации по частям, мс (строка `hooks.log` «запущена за T мс
/// (проверки C мс, процесс P мс, отметка W мс)»): проверки, создание процесса, запись отметки
/// запуска `code-auto.json`.
#[derive(Debug, Clone, Copy)]
struct SpawnParts {
    total: f64,
    checks: f64,
    process: f64,
    mark: f64,
}

fn spawn_parts(p: &Proj) -> Vec<SpawnParts> {
    p.log()
        .lines()
        .filter_map(|l| {
            let rest = l.split("фоновая синхронизация карты запущена за ").nth(1)?;
            let num = |after: &str| -> Option<f64> {
                let r = if after.is_empty() {
                    rest
                } else {
                    rest.split(after).nth(1)?
                };
                r.split_whitespace().next()?.parse().ok()
            };
            Some(SpawnParts {
                total: num("")?,
                checks: num("(проверки ")?,
                process: num(", процесс ")?,
                mark: num(", отметка ")?,
            })
        })
        .collect()
}

/// p95 чисел.
fn p95_f(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[(v.len() * 95).div_ceil(100) - 1]
}

fn sha(n: u32) -> String {
    format!("{n:040x}")
}

#[test]
fn session_start_spawns_background_sync_once_per_interval() {
    let _g = serial();
    let p = Proj::new("auto-sync", NO_URL, "zam_x");
    p.auto_on();
    git_head(&p, &sha(1));
    let start = |s: &str| {
        let ev = p.ev("SessionStart", s, json!({"source": "startup"}));
        p.hook_at(NO_URL, "session-start", "claude", ev.to_string().as_bytes())
    };
    let _ = start("a1");
    assert_eq!(spawns_logged(&p).len(), 1, "{}", p.log());
    // в интервале и при том же HEAD — не стартует
    let _ = start("a2");
    assert_eq!(spawns_logged(&p).len(), 1, "{}", p.log());
    // смена HEAD (файл ветки) — стартует
    git_head(&p, &sha(2));
    let _ = start("a3");
    assert_eq!(spawns_logged(&p).len(), 2, "{}", p.log());
    // ветка только в packed-refs
    std::fs::remove_file(p.repo.join(".git/refs/heads/main")).unwrap();
    std::fs::write(
        p.repo.join(".git/packed-refs"),
        format!(
            "# pack-refs with: peeled fully-peeled sorted\n{} refs/heads/main\n",
            sha(3)
        ),
    )
    .unwrap();
    let _ = start("a4");
    assert_eq!(spawns_logged(&p).len(), 3, "{}", p.log());
    // замок занят (идёт синхронизация — блокировка ОС) — не стартует даже при новом HEAD
    let lock = p.cache().join("code-sync.lock");
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock)
        .unwrap();
    held.lock().unwrap();
    git_head(&p, &sha(4));
    let _ = start("a5");
    assert_eq!(spawns_logged(&p).len(), 3, "{}", p.log());
    // отпущен, файл остался — стартует
    held.unlock().unwrap();
    drop(held);
    git_head(&p, &sha(5));
    let _ = start("a6");
    assert_eq!(spawns_logged(&p).len(), 4, "{}", p.log());
    // 20 запусков, каждый со сменой HEAD (отсоединённый): время запуска p95 ≤ 10 мс
    let (mut hook_times, mut idle) = (Vec::new(), Vec::new());
    for i in 0..20 {
        std::fs::write(p.repo.join(".git/HEAD"), format!("{}\n", sha(200 + i))).unwrap();
        let (o, d) = start(&format!("t{i}"));
        empty(&o);
        hook_times.push(d);
        idle.push(p.idle("session-start"));
    }
    let t: Vec<SpawnParts> = spawn_parts(&p).into_iter().skip(4).collect();
    assert_eq!(t.len(), 20, "{}", p.log());
    // запуск — проверки и создание процесса: то, чего хук «не ждёт»; отметка `code-auto.json` —
    // запись файла кэша, как любая другая у хука
    let launch = p95_f(t.iter().map(|x| x.checks + x.process).collect());
    let mut marks: Vec<f64> = t.iter().map(|x| x.mark).collect();
    marks.sort_by(f64::total_cmp);
    let mark_p50 = marks[marks.len() / 2];
    eprintln!(
        "ZAM_TIMING запуск фоновой синхронизации p95={:.2} мс (проверки и процесс p95={launch:.2} мс, \
         отметка p50={mark_p50:.2} мс, max={:.2} мс); хук внутри процесса p95={:?}",
        p95_f(t.iter().map(|x| x.total).collect()),
        marks[marks.len() - 1],
        p95(hook_times.clone())
    );
    // ≤ 10 мс (§10) — у release; отладочная сборка — ×4 (замер release — в журнале этапа). По
    // p95 — проверки и создание процесса. Отметка — по медиане: время запуска двухмодальное
    // (≈ 6 мс и 45–120 мс у 10–15 % запусков), и второй горб — создание временного файла отметки
    // на занятом диске, а не процесс (замер 17b-http M6: та же запись без запуска процесса даёт
    // тот же хвост; создание процесса — p95 3 мс); p95 из 20 попадал в него
    // Хвост создания процесса нормируется разбросом пустого вызова `zam hook` в той же серии
    // ([`jitter`]): когда все ядра заняты, `CreateProcess` стоит сотни мс и тесту, и хуку
    let max = if cfg!(debug_assertions) { 40.0 } else { 10.0 };
    let noise = jitter(&idle).as_secs_f64() * 1000.0;
    assert!(
        launch <= max + noise,
        "запуск p95 {launch} мс при разбросе пустого вызова {noise:.2} мс: {t:?}"
    );
    assert!(mark_p50 <= max, "отметка запуска p50 {mark_p50} мс: {t:?}");
    // хук не ждёт фоновый процесс: бюджет `session-start` внутри процесса
    assert_series(
        "session-start с запуском синхронизации",
        hook_times,
        Duration::from_millis(budget_ms("session-start")),
        max_for("session-start"),
        &idle,
    );
}

#[test]
fn checkpoint_spawns_only_after_edits() {
    let _g = serial();
    let p = Proj::new("auto-checkpoint", NO_URL, "zam_x");
    p.auto_on();
    git_head(&p, &sha(1));
    let stop = |s: &str| {
        let ev = p.ev("Stop", s, json!({"stop_hook_active": false}));
        p.hook_at(NO_URL, "checkpoint", "claude", ev.to_string().as_bytes())
    };
    let _ = stop("c1");
    assert!(spawns_logged(&p).is_empty(), "без правок: {}", p.log());
    p.hook_at(
        NO_URL,
        "pre-tool",
        "claude",
        write_ev(&p, "c1", "a.txt").to_string().as_bytes(),
    );
    let _ = stop("c1");
    assert_eq!(spawns_logged(&p).len(), 1, "после правок: {}", p.log());
    // повтор в интервале — нет
    let _ = stop("c1");
    assert_eq!(spawns_logged(&p).len(), 1, "{}", p.log());
}

#[test]
fn code_map_flag_off_no_spawn() {
    let _g = serial();
    let p = Proj::new("auto-off", NO_URL, "zam_x");
    p.auto_on();
    git_head(&p, &sha(1));
    let start = |s: &str| {
        let ev = p.ev("SessionStart", s, json!({"source": "startup"}));
        let _ = p.hook_at(NO_URL, "session-start", "claude", ev.to_string().as_bytes());
    };
    // тип подсказок `code_map` выключен на сервере (кэш hooks.json)
    std::fs::create_dir_all(p.cache()).unwrap();
    std::fs::write(
        p.cache().join("hooks.json"),
        json!({"fetched_at": "x", "server": NO_URL, "hooks": {"code_map": false}}).to_string(),
    )
    .unwrap();
    start("f1");
    assert!(spawns_logged(&p).is_empty(), "{}", p.log());
    std::fs::remove_file(p.cache().join("hooks.json")).unwrap();
    // `[hooks] code_map = false`, `code.auto = false`, `code.enabled = false`
    for (i, cfg) in [
        "[hooks]\ncode_map = false\n",
        "[code]\nauto = false\n",
        "[code]\nenabled = false\n",
    ]
    .iter()
    .enumerate()
    {
        std::fs::write(p.repo.join(".zeroaimemory/config.toml"), cfg).unwrap();
        git_head(&p, &sha(10 + i as u32));
        start("f2");
        assert!(spawns_logged(&p).is_empty(), "{cfg}: {}", p.log());
    }
    // без решения — нет
    std::fs::remove_file(p.repo.join(".zeroaimemory/config.toml")).unwrap();
    std::fs::remove_file(p.repo.join(".zeroaimemory/solution.toml")).unwrap();
    git_head(&p, &sha(77));
    start("f3");
    assert!(spawns_logged(&p).is_empty(), "{}", p.log());
}

/// Ревью задачи 6, I1: очередь из 30 файлов × 1500 символов (≈ 2,5 МБ) уходит пачками по
/// байтам без потерь — каждая символьная ссылка получает `symbol_changed`.
#[test]
fn changed_queue_with_many_symbols_flushed_without_loss() {
    let _g = serial();
    let (url, tok) = start("big-queue");
    let p = Proj::new("big-queue", &url, &tok);
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    let mut args: Vec<String> = ["log", "insight", "--kind", "gotcha", "--title", "Много"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for i in 0..30 {
        std::fs::write(
            p.repo.join(format!("src/f{i}.rs")),
            b"pub fn f0() -> u32 {\n    0\n}\n",
        )
        .unwrap();
        args.push("--ref".into());
        args.push(format!("src/f{i}.rs#f0"));
    }
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    ok(&p.zam(&a, "Подробно.\n".as_bytes()));
    // очередь сессии: у каждого файла 1500 символов, тело `f0` другое
    let v = post_ok(
        &p,
        "bq1",
        "Write",
        json!({"file_path": p.repo.join("src/f0.rs")}),
    );
    let _ = p.hook_at(DEAD, "post-tool", "claude", v.to_string().as_bytes());
    let q = p.session_file("changed", "bq1", ".jsonl").expect("очередь");
    let mut text = String::new();
    for i in 0..30 {
        let mut syms: Vec<Value> = (0..1500)
            .map(|k| json!({"qual": format!("other_function_{k:05}"), "body_hash": format!("{k:016x}")}))
            .collect();
        syms.push(json!({"qual": "f0", "body_hash": "f".repeat(16)}));
        text.push_str(
            &json!({"path": format!("src/f{i}.rs"), "hash": "1".repeat(64), "symbols": syms})
                .to_string(),
        );
        text.push('\n');
    }
    assert!(text.len() > 2 * 1024 * 1024, "{}", text.len());
    std::fs::write(&q, text).unwrap();
    for i in 0..20 {
        if p.session_file("changed", "bq1", ".jsonl").is_none() {
            break;
        }
        let ev = p.ev(
            "SessionStart",
            &format!("bqs{i}"),
            json!({"source": "startup"}),
        );
        ok(&p.hook("session-start", &ev));
    }
    assert!(
        p.session_file("changed", "bq1", ".jsonl").is_none(),
        "очередь не ушла: {}",
        p.log()
    );
    assert!(!p.log().contains("отброшена"), "{}", p.log());
    let idx = file_refs_index(&p);
    for i in 0..30 {
        assert_eq!(
            ref_state(&idx, &format!("src/f{i}.rs")),
            ["stale"],
            "f{i}: {idx}"
        );
    }
}

/// Ревью задачи 6: частичный сбой отправки очереди пачками — постоянная ошибка на второй пачке
/// или тайм-аут посередине: первая пачка снята, остаток возвращён в очередь без потерь и
/// повторов.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn changed_flush_partial_failure_returns_rest() {
    let _g = serial();
    // бюджет хука — щедрый (содержимое): у постоянной ошибки — 10 с, у медленной второй пачки
    // (ответ через 30 с) — 2 с: первая пачка успевает и на занятой машине, вторая — нет
    for (name, code, delay, budget) in [
        ("flush-part-500", 500u16, Duration::ZERO, ROOMY_BUDGET_MS),
        ("flush-part-slow", 200, Duration::from_secs(30), "2000"),
    ] {
        let (url, seen) =
            common::stub_with(std::sync::Arc::new(move |_: &str, path: &str, n: usize| {
                if path == "/api/v1/files/changed" && n >= 1 {
                    (code, r#"{"status":500,"detail":"x"}"#, delay)
                } else {
                    (200, r#"{"stale":0}"#, Duration::ZERO)
                }
            }));
        let p = Proj::new(name, &url, "zam_x");
        std::fs::create_dir_all(p.cache()).unwrap();
        let all: Vec<String> = (0..8).map(|i| format!("src/f{i}.rs")).collect();
        let mut text = String::new();
        for path in &all {
            let syms: Vec<Value> = (0..1500)
                .map(|k| json!({"qual": format!("other_function_{k:05}"), "body_hash": format!("{k:016x}")}))
                .collect();
            text.push_str(
                &json!({"path": path, "hash": "1".repeat(64), "symbols": syms}).to_string(),
            );
            text.push('\n');
        }
        let part = format!("pq-{}", &blake(b"pq")[..8]);
        std::fs::write(p.cache().join(format!("changed-{part}.jsonl")), text).unwrap();
        let ss = p.ev("SessionStart", "pq-new", json!({"source": "startup"}));
        let _ = p.hook_env(
            &url,
            "session-start",
            "claude",
            ss.to_string().as_bytes(),
            &[("ZAM_TEST_HOOK_BUDGET_MS", budget)],
        );
        let posts: Vec<Value> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, path, _)| m == "POST" && path == "/api/v1/files/changed")
            .map(|(_, _, b)| b.clone())
            .collect();
        assert!(
            posts.len() >= 2,
            "{name}: пачек {}: {}",
            posts.len(),
            p.log()
        );
        let sent: Vec<String> = posts[0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap().to_string())
            .collect();
        let left: Vec<String> = queue(&p, "pq")
            .iter()
            .map(|f| f["path"].as_str().unwrap().to_string())
            .collect();
        assert!(
            !sent.is_empty() && !left.is_empty(),
            "{name}: {sent:?} / {left:?}"
        );
        let mut both: Vec<String> = sent.iter().chain(&left).cloned().collect();
        both.sort();
        assert_eq!(both, all, "{name}: первая пачка снята, остаток возвращён");
    }
}

/// Бюджет хука вышел **после** разбора очереди (замки, rename, чтение — на занятом диске десятки
/// мс; подмена `ZAM_TEST_FLUSH_STALL_MS`): запроса нет, очередь возвращена на место, причина —
/// строкой в `hooks.log` (раньше эта ветка молчала: «очередь не ушла» без единой строки);
/// следующий хук очередь отправляет.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn changed_flush_budget_spent_after_take_is_logged() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"stale":0,"text":""}"#, Duration::ZERO);
    let p = Proj::new("flush-stall", &url, "zam_x");
    let s = "fs-1";
    put_queue(&p, s, &[("src/a.rs".into(), 'a'), ("src/b.rs".into(), 'b')]);
    let pr = p.ev("UserPromptSubmit", s, json!({"prompt": ""}));
    let posts = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(m, path, _)| m == "POST" && path == "/api/v1/files/changed")
            .count()
    };
    // щедрый бюджет (3 с) — до очереди хук доходит при любой занятости машины; пауза дольше его
    let o = p
        .cmd(&url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "3000")
        .env("ZAM_TEST_FLUSH_STALL_MS", "3100")
        .args(["hook", "prompt", "--agent", "claude"])
        .write_stdin(pr.to_string().into_bytes())
        .output()
        .unwrap();
    empty(&o);
    let log = p.log();
    assert_eq!(posts(), 0, "{log}");
    assert_eq!(queue(&p, s).len(), 2, "очередь возвращена: {log}");
    assert_eq!(
        log.matches("files/changed: очередь не отправлена — остаток бюджета меньше 15 мс")
            .count(),
        1,
        "{log}"
    );
    assert!(
        log.contains("очередь разобрана, возвращено путей: 2)"),
        "{log}"
    );
    // без паузы — тот же хук очередь отправляет
    let o = p
        .cmd(&url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "3000")
        .args(["hook", "prompt", "--agent", "claude"])
        .write_stdin(pr.to_string().into_bytes())
        .output()
        .unwrap();
    empty(&o);
    assert_eq!(posts(), 1, "{}", p.log());
    assert!(queue(&p, s).is_empty(), "{}", p.log());
}

/// Файлы очередей изменённых файлов проекта (`changed-*.jsonl`) и забранные, но не возвращённые
/// (`.changed-*.tmp`).
fn changed_files(p: &Proj) -> (Vec<PathBuf>, usize) {
    let mut queues = Vec::new();
    let mut tmp = 0;
    for e in std::fs::read_dir(p.cache()).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("changed-") && n.ends_with(".jsonl") {
            queues.push(e.path());
        } else if n.starts_with(".changed-") && n.ends_with(".tmp") {
            tmp += 1;
        }
    }
    queues.sort();
    (queues, tmp)
}

/// Задача 17d (пункт d): сервер долго недоступен — очереди изменённых файлов копятся у каждой
/// сессии, а `session-start` отправляет очереди всех сессий проекта. Один хук забирает не больше
/// `FLUSH_QUEUES_MAX` (8) очередей, старые первыми: иначе разбор (замок, rename, чтение на
/// очередь) съедал бы бюджет до запроса — очереди не уходили бы и при ожившем сервере, а возврат
/// шёл бы после срока (замер: +8 мс на очередь, 540 мс при 32 очередях и бюджете 300).
/// Остальные уходят следующими хуками, ничего не теряется — в том числе у очередей старше часа
/// (содержимое читается до того, как очередь становится временным файлом).
#[test]
fn session_start_takes_bounded_number_of_changed_queues() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"stale":0,"text":""}"#, Duration::ZERO);
    let p = Proj::new("flush-cap", &url, "zam_x");
    for i in 0..20 {
        put_queue(
            &p,
            &format!("cap-{i:02}"),
            &[(format!("src/f{i:02}.rs"), 'a')],
        );
        // время файла — порядок «старые первыми» (шаг больше точности времени файловой системы).
        // Все очереди старше часа (`TMP_TTL`): забранный файл наследует время очереди, и уборка
        // кэша, идущая у `session-start` параллельно, удаляла его как брошенный временный до
        // чтения — строки терялись молча (найдено этим тестом: 7 путей из 8)
        let f = p
            .session_file("changed", &format!("cap-{i:02}"), ".jsonl")
            .unwrap();
        let t = std::time::SystemTime::now() - Duration::from_secs(3 * 3600 - i as u64 * 60);
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }
    let posted = || -> Vec<String> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(m, path, _)| m == "POST" && path == "/api/v1/files/changed")
            .flat_map(|(_, _, b)| {
                b["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f["path"].as_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let start = |n: usize| {
        let ev = p.ev(
            "SessionStart",
            &format!("cap-new-{n}"),
            json!({"source": "startup"}),
        );
        p.hook("session-start", &ev);
    };
    start(0);
    // первый хук: восемь самых старых очередей одним запросом
    let mut got = posted();
    got.sort();
    let want: Vec<String> = (0..8).map(|i| format!("src/f{i:02}.rs")).collect();
    assert_eq!(
        got,
        want,
        "{}
{:?}",
        p.log(),
        seen.lock().unwrap()
    );
    let (left, tmp) = changed_files(&p);
    assert_eq!((left.len(), tmp), (12, 0), "{}", p.log());
    // следующие хуки добирают остальное: всё отправлено ровно по разу
    start(1);
    start(2);
    let mut got = posted();
    got.sort();
    let want: Vec<String> = (0..20).map(|i| format!("src/f{i:02}.rs")).collect();
    assert_eq!(got, want, "{}", p.log());
    assert_eq!(changed_files(&p), (Vec::new(), 0), "{}", p.log());
}

/// Задача 17d (пункт d): запрос не состоялся (сервер молчит) — забранные очереди возвращаются на
/// место **как были**, без замка, чтения и переписывания (жёсткая ссылка): возврат идёт уже
/// после срока HTTP, и переписывание каждой очереди через временный файл выводило хук за бюджет.
/// Признак «не переписана» — байты очереди с нестандартной разметкой JSON те же (переписывание
/// сериализует строки заново). Строка, дописанная во время запроса в новую очередь, не теряется
/// (ссылка поверх неё не ставится — обычный возврат слиянием).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn unsent_changed_queue_returns_untouched() {
    let _g = serial();
    let (slow, _seen) = common::stub(200, r#"{"stale":0}"#, Duration::from_secs(3));
    let p = Proj::new("flush-link", &slow, "zam_x");
    std::fs::create_dir_all(p.cache()).unwrap();
    let raw = |i: usize| {
        format!(
            "{{ \"path\":   \"src/l{i}.rs\",\"hash\": \"{}\" }}\n",
            "c".repeat(64)
        )
    };
    let names: Vec<String> = (0..3).map(|i| format!("lk-{i}")).collect();
    for (i, s) in names.iter().enumerate() {
        put_queue(&p, s, &[("x".into(), 'a')]);
        let f = p.session_file("changed", s, ".jsonl").unwrap();
        std::fs::write(&f, raw(i)).unwrap();
        // очередь двухдневной давности
        std::fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(48 * 3600))
            .unwrap();
    }
    let ev = p.ev("SessionStart", "lk-new", json!({"source": "startup"}));
    // бюджет 1,5 с при ответе через 3 с: запрос заведомо начат и снят сроком
    let (o, _) = p.hook_env(
        &slow,
        "session-start",
        "claude",
        ev.to_string().as_bytes(),
        &[("ZAM_TEST_HOOK_BUDGET_MS", "1500")],
    );
    // `/recall` снят сроком — строка о сбое (аудит 3, A19)
    unavailable_only(&o);
    let log = p.log();
    assert!(
        log.contains("files/changed:") && !log.contains("очередь не отправлена"),
        "запрос очереди не начат: {log}"
    );
    let (left, tmp) = changed_files(&p);
    assert_eq!((left.len(), tmp), (3, 0), "{log}");
    for (i, s) in names.iter().enumerate() {
        let f = p.session_file("changed", s, ".jsonl").unwrap();
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            raw(i),
            "очередь {s} переписана: {log}"
        );
        // время изменения обновлено: очередь, которую пытаются отправить, уборка кэша не
        // считает брошенной (прежде её освежало переписывание)
        let age = std::fs::metadata(&f)
            .unwrap()
            .modified()
            .unwrap()
            .elapsed()
            .unwrap_or_default();
        assert!(
            age < Duration::from_secs(600),
            "очередь {s}: время изменения не обновлено ({age:?})"
        );
    }
    assert!(!log.contains("возврат очереди"), "{log}");
}

/// Время изменения очереди `changed-<сессия>.jsonl` — `secs` секунд назад.
fn age_queue(p: &Proj, session: &str, secs: u64) {
    let f = p.session_file("changed", session, ".jsonl").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&f)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

/// Пути всех принятых заглушкой `POST /files/changed`, по порядку.
fn changed_posted(seen: &common::Seen) -> Vec<String> {
    let mut out: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/files/changed")
        .flat_map(|(_, _, b)| {
            b["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["path"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    out.sort();
    out
}

/// Ревью 17d, Minor 1 (откат D3 — детерминированно): очередь старше часа забирается на отправку
/// rename, и забранный файл наследует её время — для уборки кэша это «брошенный временный
/// файл». Уборка идёт через 100 мс после записи `critical()` (`ZAM_TEST_GC_STALL_MS`), запрос —
/// через 1500 мс после разбора очередей (`ZAM_TEST_FLUSH_STALL_MS`): окно шире любой задержки
/// `critical()` на HDD, и уборка заведомо проходит по каталогу, пока очереди забраны (повторное
/// ревью 17d, Minor 4). Все пути отправлены: содержимое прочитано до rename, а время файла
/// освежено. До правки очередь читалась после паузы — уже удалённой, и строки терялись молча.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn old_changed_queue_survives_cache_gc_during_flush() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"stale":0,"text":""}"#, Duration::ZERO);
    let p = Proj::new("flush-gc", &url, "zam_x");
    for i in 0..3 {
        let s = format!("gc-{i}");
        put_queue(&p, &s, &[(format!("src/g{i}.rs"), 'a')]);
        age_queue(&p, &s, 3 * 3600);
    }
    let ev = p.ev("SessionStart", "gc-new", json!({"source": "startup"}));
    let (o, _) = p.hook_env(
        &url,
        "session-start",
        "claude",
        ev.to_string().as_bytes(),
        &[
            ("ZAM_TEST_HOOK_BUDGET_MS", "3000"),
            ("ZAM_TEST_GC_STALL_MS", "100"),
            ("ZAM_TEST_FLUSH_STALL_MS", "1500"),
        ],
    );
    ok(&o);
    assert_eq!(
        changed_posted(&seen),
        ["src/g0.rs", "src/g1.rs", "src/g2.rs"],
        "{}",
        p.log()
    );
    assert_eq!(changed_files(&p), (Vec::new(), 0), "{}", p.log());
}

/// Ревью 17d, Minor 3: время забранной очереди не удалось освежить (`ZAM_TEST_TOUCH_FAIL`) —
/// одна строка в `hooks.log` на хук, а не тишина; очереди при этом отправлены.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn changed_queue_touch_failure_is_logged_once() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"stale":0,"text":""}"#, Duration::ZERO);
    let p = Proj::new("flush-touch", &url, "zam_x");
    for i in 0..3 {
        put_queue(&p, &format!("tf-{i}"), &[(format!("src/t{i}.rs"), 'a')]);
    }
    let ev = p.ev("SessionStart", "tf-new", json!({"source": "startup"}));
    let (o, _) = p.hook_env(
        &url,
        "session-start",
        "claude",
        ev.to_string().as_bytes(),
        &[
            ("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS),
            ("ZAM_TEST_TOUCH_FAIL", "1"),
        ],
    );
    ok(&o);
    let log = p.log();
    assert_eq!(
        log.matches("files/changed: время очереди не обновлено")
            .count(),
        1,
        "{log:?}"
    );
    assert_eq!(
        changed_posted(&seen),
        ["src/t0.rs", "src/t1.rs", "src/t2.rs"],
        "{log}"
    );
}

// ---- эпохи `session_seen` (M6 §7.2, задача 7a) ----

/// Пометка `/read` о повторной выдаче (§7.3).
const REREAD: &str = "· уже выдавалось в этой сессии";

/// Причины, по которым запрос новой эпохи не дошёл, по строкам `hooks.log`: промах бюджета до
/// запроса (`HOOK_BUDGET_SPENT` — запроса не было), сеть или срок запроса (`sessions(new_epoch):
/// сеть` — сервер мог успеть начать эпоху), ответ с ошибкой (`sessions(new_epoch): HTTP` —
/// эпохи нет).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct EpochMisses {
    budget: usize,
    net: usize,
    http: usize,
}

impl EpochMisses {
    fn of(log: &str) -> EpochMisses {
        EpochMisses {
            budget: log.matches(zam_core::HOOK_BUDGET_SPENT).count(),
            net: log.matches("sessions(new_epoch): сеть").count(),
            http: log.matches("sessions(new_epoch): HTTP").count(),
        }
    }

    fn since(self, before: EpochMisses) -> EpochMisses {
        EpochMisses {
            budget: self.budget - before.budget,
            net: self.net - before.net,
            http: self.http - before.http,
        }
    }
}

/// `PreCompact` (`checkpoint`, M6 §7.2: «в бюджете хука 100 мс»): `POST /sessions {id,
/// new_epoch: true}` идёт с тайм-аутом по остатку бюджета (100 мс − резерв 30 мс = 70 мс на
/// HTTP) — медленный сервер хук не задерживает; и без `SessionStart` (сессии ещё нет), и после
/// него; вывод — тишина. Время — внутри процесса, по правилу файла.
///
/// «`Stop` эпоху не меняет» проверяется на сессии, чьи запросы эпохи шли со щедрым бюджетом
/// ([`Proj::hook`]) и потому все завершены. С бюджетом продукта проверка гонялась с сервером:
/// запрос, снятый клиентом по сроку, сервер дообрабатывает и после выхода хука (HTTP отмены не
/// несёт; строка `sessions(new_epoch): сеть` так и говорит — «сервер мог успеть её начать»), и
/// эпоха росла уже после замера (17b-http M6). Для сессий с бюджетом продукта остаётся проверка
/// без гонки — диапазон «дошло ..= дошло + снято по сроку».
#[test]
fn checkpoint_precompact_new_epoch_in_hook_budget() {
    let _g = serial();
    let pc = |p: &Proj, s: &str| {
        p.ev(
            "PreCompact",
            s,
            json!({"trigger": "auto", "custom_instructions": ""}),
        )
        .to_string()
    };
    // медленный сервер (ответ через 2 с): хук не ждёт его дольше своего бюджета HTTP
    let (slow, seen) = common::stub(201, r#"{"id":"ps-1","epoch":1}"#, Duration::from_secs(2));
    let q = Proj::new("precompact-slow", &slow, "zam_x");
    let warm = q.ev("Stop", "ps-warm", json!({"stop_hook_active": false}));
    let _ = q.hook_at(&slow, "checkpoint", "claude", warm.to_string().as_bytes());
    // лучший из трёх — полтора бюджета (срок запроса — абсолютный); худший не сверяется: одна
    // запись в файл на занятом диске изредка стоит секунду и больше
    let mut slow_times = Vec::new();
    for i in 0..3 {
        let ev = pc(&q, &format!("ps-{}", i + 1));
        let (o, d) = q.hook_at(&slow, "checkpoint", "claude", ev.as_bytes());
        compact_quiet(&o);
        slow_times.push(d);
    }
    let best = *slow_times.iter().min().unwrap();
    assert!(
        best <= max_inner("checkpoint"),
        "медленный сервер задержал хук: {slow_times:?}"
    );
    let m = EpochMisses::of(&q.log());
    let posts = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/sessions")
        .count();
    // каждый из трёх запросов ушёл и снят по сроку — или до него не дошло (промах бюджета старта
    // процесса); заглушка успевает увидеть не каждый снятый запрос (под нагрузкой — 2 из 3)
    assert!(
        m.net + m.budget >= 3 && posts <= m.net && posts <= 3,
        "запросов {posts}, {m:?}: {}",
        q.log()
    );

    let (url, tok) = start("precompact-epoch");
    let p = Proj::new("precompact-epoch", &url, &tok);
    // прогрев процесса `zam` (холодный запуск с HDD — не бюджет хука)
    let warm = p.ev("Stop", "pe-warm", json!({"stop_hook_active": false}));
    empty(&p.hook("checkpoint", &warm));
    // `n` вызовов `PreCompact` сессии `s`: эпоха растёт на число дошедших — от `ok` до
    // `ok + net` (срок запроса мог истечь после того, как сервер её начал); промах бюджета
    // отладочной сборки на занятом HDD (старт процесса дольше 70 мс) — поведение продукта
    // не меньше `n` вызовов, и пока ни один не дошёл без промаха — ещё, всего до 5: эпоха
    // обязана начаться хотя бы одним подтверждённым запросом (повторное ревью 7a, I-B)
    let run = |s: &str, n: usize| -> (usize, EpochMisses) {
        let before = EpochMisses::of(&p.log());
        let mut calls = 0;
        loop {
            let (o, d) = p.hook_at(&url, "checkpoint", "claude", pc(&p, s).as_bytes());
            compact_quiet(&o);
            assert!(d <= max_for("checkpoint"), "checkpoint {d:?}");
            calls += 1;
            let m = EpochMisses::of(&p.log()).since(before);
            assert_eq!(m.http, 0, "ответ сервера с ошибкой: {}", p.log());
            let ok = calls - m.budget - m.net;
            if (calls >= n && ok >= 1) || calls >= 5 {
                assert!(
                    ok >= 1,
                    "ни одного дошедшего запроса из {calls}: {}",
                    p.log()
                );
                return (ok, m);
            }
        }
    };
    let in_range = |s: &str, from: usize, m: EpochMisses| {
        let e = p.session(s)["seen_epoch"].as_u64().unwrap() as usize;
        assert!(
            (from..=from + m.net).contains(&e),
            "{s}: эпоха {e}, дошло {from}, {m:?}: {}",
            p.log()
        );
        e
    };
    // без `SessionStart`: сессия создаётся (каждый дошедший вызов — +1 от 0)
    let (ok, m) = run("pe-0", 3);
    assert!(in_range("pe-0", ok, m) >= ok);
    // сессия есть (регистрация, как у `session-start`): каждый `PreCompact` — +1
    let r = http()
        .post(&format!("{url}/api/v1/sessions"))
        .header("Authorization", format!("Bearer {tok}"))
        .content_type("application/json")
        .send(r#"{"id":"pe-1","agent":"claude"}"#)
        .unwrap();
    assert_eq!(r.status(), 201);
    assert_eq!(p.session("pe-1")["seen_epoch"], 0);
    let (ok, m) = run("pe-1", 3);
    let e = in_range("pe-1", ok, m);
    assert!(e >= ok && ok >= 1, "эпоха {e}, дошло {ok}");
    // содержимое — со щедрым бюджетом: каждый `PreCompact` — ровно +1, `Stop` эпоху не меняет
    let before = EpochMisses::of(&p.log());
    for n in 1..=2 {
        let ev: Value = serde_json::from_str(&pc(&p, "pe-2")).unwrap();
        compact_quiet(&p.hook("checkpoint", &ev));
        assert_eq!(p.session("pe-2")["seen_epoch"], n, "{}", p.log());
    }
    let st = p.ev("Stop", "pe-2", json!({"stop_hook_active": false}));
    empty(&p.hook("checkpoint", &st));
    assert_eq!(p.session("pe-2")["seen_epoch"], 2, "{}", p.log());
    assert_eq!(
        EpochMisses::of(&p.log()).since(before),
        EpochMisses::default(),
        "{}",
        p.log()
    );
}

/// Старый сервер (v0.0.10-m5.7) отвечает на `new_epoch` 400 (`deny_unknown_fields`, «unknown
/// field `new_epoch`»): хук молчит, код 0, в `hooks.log` — ничего; запрос — отдельный, только
/// `{id, new_epoch}` (§13). Другой 400 — строка `sessions(new_epoch): HTTP 400` в журнале.
#[test]
fn old_server_new_epoch_400_silent() {
    let _g = serial();
    let (url, seen) = common::stub(
        400,
        r#"{"type":"/problems/bad-request","status":400,"detail":"некорректное тело: unknown field `new_epoch`, expected one of `id`, `agent`"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("old-epoch", &url, "zam_x");
    let pc = p.ev(
        "PreCompact",
        "oe-1",
        json!({"trigger": "manual", "custom_instructions": ""}),
    );
    // содержимое (ответ 400 разобран молча) — со щедрым бюджетом: с бюджетом продукта занятая
    // машина давала вместо ответа срок запроса; заглушка отвечает сразу — время то же
    let (o, d) = p.hook_content(&url, "checkpoint", "claude", pc.to_string().as_bytes());
    compact_quiet(&o);
    assert!(d <= max_for("checkpoint"), "checkpoint {d:?}");
    let sent = seen.lock().unwrap().clone();
    let posts: Vec<&Value> = sent
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/sessions")
        .map(|(_, _, v)| v)
        .collect();
    let log = p.log();
    if log.contains(zam_core::HOOK_BUDGET_SPENT) {
        // промах бюджета старта процесса: запроса не было
        assert!(posts.is_empty(), "{sent:?}");
    } else {
        assert_eq!(
            posts,
            [&json!({"id": "oe-1", "new_epoch": true})],
            "{sent:?}"
        );
    }
    assert!(!log.contains("new_epoch"), "{log}");
    // 400 по другой причине — не «старый сервер»: в журнал с кодом
    let (url, _) = common::stub(
        400,
        r#"{"type":"/problems/bad-request","status":400,"detail":"id сессии «unattributed» зарезервирован"}"#,
        Duration::ZERO,
    );
    let p = Proj::new("other-400-epoch", &url, "zam_x");
    // событие — со своим `cwd`: журнал хука лежит в проекте события
    let pc = p.ev(
        "PreCompact",
        "oe-2",
        json!({"trigger": "manual", "custom_instructions": ""}),
    );
    let (o, _) = p.hook_content(&url, "checkpoint", "claude", pc.to_string().as_bytes());
    compact_quiet(&o);
    let log = p.log();
    assert!(
        log.contains("sessions(new_epoch): HTTP 400") || log.contains(zam_core::HOOK_BUDGET_SPENT),
        "{log}"
    );
}

/// M6 §7.2, ревью задачи 7a (I1): выключенный в клиенте `recovery` убирает `source` из тела
/// `/recall`, и сервер эпоху не начинает — тогда `session-start` с `source` `compact | resume |
/// clear` шлёт `POST /sessions {id, new_epoch: true}` сам; `startup` эпоху не меняет.
#[test]
fn session_start_recovery_off_new_epoch() {
    let _g = serial();
    let (url, tok) = start("ss-recovery-off");
    let p = Proj::new("ss-recovery-off", &url, &tok);
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        "[hooks]\nrecovery = false\n",
    )
    .unwrap();
    let ss = |s: &str, src: &str| {
        p.hook(
            "session-start",
            &p.ev("SessionStart", s, json!({"source": src})),
        )
    };
    // регистрация — прямым запросом: промах бюджета `startup` тест не касается
    let r = http()
        .post(&format!("{url}/api/v1/sessions"))
        .header("Authorization", format!("Bearer {tok}"))
        .content_type("application/json")
        .send(r#"{"id":"ro-1","agent":"claude"}"#)
        .unwrap();
    assert_eq!(r.status(), 201);
    assert_eq!(p.session("ro-1")["seen_epoch"], 0);
    let mut want = 0usize;
    for src in ["compact", "resume", "clear", "startup"] {
        let before = EpochMisses::of(&p.log());
        ss("ro-1", src);
        let m = EpochMisses::of(&p.log()).since(before);
        assert_eq!(m.http, 0, "{}", p.log());
        let e = p.session("ro-1")["seen_epoch"].as_u64().unwrap() as usize;
        if src == "startup" {
            assert_eq!(e, want, "startup эпоху не меняет");
        } else {
            // дошло — +1; промах бюджета — +0; срок запроса — +0 или +1
            let lo = want + usize::from(m.budget == 0 && m.net == 0);
            assert!(
                (lo..=want + 1).contains(&e),
                "{src}: эпоха {e}, было {want}, {m:?}: {}",
                p.log()
            );
        }
        want = e;
    }
    assert!(want >= 1, "ни одной эпохи: {}", p.log());
}

/// §17 п. 7 через хуки и `zam read --batch` (пачка — `POST /read`; побайтное чтение без пачки
/// идёт через `GET /nodes` и выданное не отмечает): чтение → повтор с пометкой → `PreCompact`
/// и `SessionStart compact` → чтение без пометки (новая эпоха), повтор — снова с пометкой.
#[test]
fn compact_resets_seen() {
    let _g = serial();
    let (url, tok) = start("compact-seen");
    let p = Proj::new("compact-seen", &url, &tok);
    let n = id_of(&ok(&p.zam(
        &["write", "knowledge:Астро"],
        "# Астро\n\nКвазар светит ярко.\n".as_bytes(),
    )));
    let s = "hc-1";
    p.hook(
        "session-start",
        &p.ev("SessionStart", s, json!({"source": "startup"})),
    );
    let read = || {
        let o = p
            .cmd(&p.url)
            .env("ZAM_SESSION", s)
            .args(["read", "--batch", &format!("n:{n}")])
            .output()
            .unwrap();
        ok(&o)
    };
    let first = read();
    assert!(
        first.contains("Квазар светит ярко.") && !first.contains(REREAD),
        "{first}"
    );
    let again = read();
    assert!(
        again.contains("Квазар светит ярко.") && again.contains(REREAD),
        "{again}"
    );
    let pc = p.ev(
        "PreCompact",
        s,
        json!({"trigger": "auto", "custom_instructions": ""}),
    );
    // промахи считаются только у двух вызовов ниже (не у `startup` до чтения)
    let log_before = p.log();
    compact_quiet(&p.hook("checkpoint", &pc));
    p.hook(
        "session-start",
        &p.ev("SessionStart", s, json!({"source": "compact"})),
    );
    // обе новые эпохи; без промахов — ровно 2. Промах бюджета (отладочная сборка на занятом
    // HDD) или сбой запроса этих двух вызовов допускает меньше, но не 0
    let after = p.log();
    let fresh = after.strip_prefix(log_before.as_str()).unwrap_or(&after);
    let missed = fresh.matches(zam_core::HOOK_BUDGET_SPENT).count()
        + fresh.matches("sessions(new_epoch)").count()
        + fresh.matches("recall(session_start)").count();
    let epoch = p.session(s)["seen_epoch"].as_u64().unwrap() as usize;
    if missed == 0 {
        assert_eq!(epoch, 2, "{fresh}");
    } else {
        assert!(
            (1..=2).contains(&epoch),
            "эпоха {epoch}, промахов {missed}: {fresh}"
        );
    }
    let after = read();
    assert!(
        after.contains("Квазар светит ярко.") && !after.contains(REREAD),
        "{after}"
    );
    assert!(read().contains(REREAD));
}

// ---- ревью задачи 8a M6 (C1): предел канала агента укладывает сервер ----

/// Пометка клиентской обрезки (`hook::output::CUT_MARK`).
const CUT_MARK: &str = "(подсказки ZeroAIMemory обрезаны)";

/// `POST <path>` токеном проекта; тело ответа.
fn api_post(p: &Proj, path: &str, body: Value) -> Value {
    let r = http()
        .post(&format!("{}/api/v1{path}", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .content_type("application/json")
        .send(body.to_string())
        .unwrap();
    let st = r.status().as_u16();
    let text = r.into_body().read_to_string().unwrap();
    assert!((200..300).contains(&st), "{path}: {st}: {text}");
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// Мир «20 правил × 200 токенов кириллицей»: решение, ловушки, карта кода; id правил.
fn heavy_rules(p: &Proj) -> Vec<String> {
    api_post(
        p,
        "/solutions",
        json!({"agent_solution_id": G, "name": "Хуки"}),
    );
    let mut ids = Vec::new();
    let dirs = ["security", "process", "backend", "frontend", "infra"];
    for i in 0..20 {
        let body: String = (0..12)
            .map(|k| {
                format!(
                    "## Пункт {k}\n\nПредложение {k} правила {i} требует проверки изменений \
                     и записи в журнал.\n\n"
                )
            })
            .collect();
        let v = api_post(
            p,
            "/nodes",
            json!({"space": "rules", "path": format!("{}/правило-{i:02}", dirs[i % 5]),
                   "kind": "note",
                   "content": format!("---\nl0: Кратко о правиле {i}\n---\n# Правило {i}\n\n{body}\n")}),
        );
        ids.push(format!("n:{}", v["id"].as_str().unwrap()));
    }
    for i in 0..3 {
        p.insight(&format!("Ловушка сборки {i}"), "gotcha", "solution", &[]);
    }
    let h = format!("{:064x}", 1);
    api_post(
        p,
        "/code/sync",
        json!({"solution": G, "commit": "abcdef1234", "branch": "main", "machine": "box",
               "manifest": [{"path": "src/a.rs", "hash": h}]}),
    );
    let r = http()
        .put(&format!("{}/api/v1/code/files", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .content_type("application/json")
        .send(
            json!({"solution": G, "commit": "abcdef1234", "branch": "main", "machine": "box",
                   "files": [{"path": "src/a.rs", "lang": "rust", "hash": h, "size": 10,
                              "parse_state": "ok", "refs": [],
                              "symbols": [{"name": "alpha", "qual": "alpha", "kind": "function",
                                           "line": 1, "end_line": 3, "sig": "fn alpha()",
                                           "body_hash": "0000000000000001", "exported": true}]}]})
            .to_string(),
        )
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    ids
}

/// `zam hook session-start --agent <agent>` со щедрым бюджетом (`ZAM_TEST_HOOK_BUDGET_MS`,
/// отладочная сборка): тест проверяет содержимое вывода, а не скорость (повторное ревью 8a).
fn hook_roomy(p: &Proj, agent: &str, ev: &Value) -> Output {
    p.cmd(&p.url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .args(["hook", "session-start", "--agent", agent])
        .write_stdin(ev.to_string().into_bytes())
        .output()
        .unwrap()
}

/// Ревью 8a M6, C1: `session-start` Claude Code и Codex на мире «20 правил × 200 токенов
/// кириллицей» — вывод агенту (`Output::render`) без клиентской обрезки: все правила (хвост
/// приоритета — L0), строка карты кода и «Ловушки» на месте; после `compact` — то же вместе со
/// сводкой журнала (`with_tail`); в `hooks.log` нет записи об обрезке.
#[test]
fn session_start_fits_channel_codex_and_claude() {
    let _g = serial();
    let (url, tok) = start_opt("fit-channel", true);
    let p = Proj::new("fit-channel", &url, &tok);
    let ids = heavy_rules(&p);
    for (agent, max) in [("codex", 7500usize), ("claude", 9000)] {
        let size = |t: &str| {
            if agent == "codex" {
                t.len()
            } else {
                t.chars().count()
            }
        };
        let sid = format!("fit-{agent}");
        let ss = |src: &str| p.ev("SessionStart", &sid, json!({"source": src}));
        let o = hook_roomy(&p, agent, &ss("startup"));
        let c = context(&o, "SessionStart");
        assert!(size(&c) <= max, "{agent}: {} > {max}", size(&c));
        assert!(!c.contains(CUT_MARK), "{agent}: обрезка клиентом: {c}");
        for r in &ids {
            assert!(c.contains(r.as_str()), "{agent}: нет {r}: {c}");
        }
        assert!(c.contains("ZeroAIMemory: карта кода:"), "{agent}: {c}");
        assert!(c.contains("### Ловушки и сбои"), "{agent}: {c}");
        // compact: пакет восстановления и сводка журнала — в общем пределе
        fix_pair(&p, &sid);
        let o = hook_roomy(&p, agent, &ss("compact"));
        let c = context(&o, "SessionStart");
        assert!(size(&c) <= max, "{agent} compact: {} > {max}", size(&c));
        assert!(
            !c.contains(CUT_MARK),
            "{agent} compact: обрезка клиентом: {c}"
        );
        assert!(c.contains("До сжатия в этой сессии"), "{agent}: {c}");
        for r in &ids {
            assert!(c.contains(r.as_str()), "{agent} compact: нет {r}: {c}");
        }
    }
    assert!(!p.log().contains("обрезан клиентом"), "{}", p.log());
}

// ---- M6 §12 (задача 12): влияние диффа в `checkpoint`, контрольная группа `holdout` ----

/// Строка влияния правки в напоминании `Stop` (§12).
const IMPACT_MARK: &str = "правка затрагивает";

/// Хук `kind` с щедрым бюджетом процесса и сроками `POST /code/impact` и метки контрольной
/// группы `POST /sessions {holdout}` (отладочная сборка под нагрузкой; проверка содержимого, а не
/// времени).
fn hook_slow(p: &Proj, url: &str, kind: &str, ev: &Value) -> Output {
    p.cmd(url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS)
        .env("ZAM_TEST_HOOK_IMPACT_MS", "10000")
        .env("ZAM_TEST_HOOK_HOLDOUT_MS", "10000")
        .args(["hook", kind, "--agent", "claude"])
        .write_stdin(ev.to_string().into_bytes())
        .output()
        .unwrap()
}

/// `[hooks]` проекта (`<repo>/.zeroaimemory/config.toml`).
fn project_hooks(p: &Proj, body: &str) {
    std::fs::write(
        p.repo.join(".zeroaimemory/config.toml"),
        format!("[hooks]\n{body}\n"),
    )
    .unwrap();
}

/// §12: `hooks.checkpoint_impact = true` — до 3 строк «правка затрагивает `<путь>` → i:<id> «…»»
/// **внутри** единственного напоминания `Stop` (одно `decision: block`, второго нет); сами строки
/// напоминания не вызывают (в память уже писали — тишина); ключ выключен — строк нет; сессия
/// контрольной группы (`holdout` в `GET /sessions/{id}`) — тишина целиком (маркер).
#[test]
fn checkpoint_impact_lines_inside_single_reminder() {
    let _g = serial();
    let (url, tok) = start("cp-impact");
    let p = Proj::new("cp-impact", &url, &tok);
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/pool.rs"), b"pub fn pool() {}\n").unwrap();
    let mut ids = Vec::new();
    for t in [
        "Пул течёт при панике",
        "Пул не закрывается",
        "Пул и таймауты",
        "Пул: четвёртое",
    ] {
        let o = p.zam(
            &[
                "log",
                "insight",
                "--kind",
                "gotcha",
                "--title",
                t,
                "--ref",
                "src/pool.rs",
            ],
            "Разобрано.\n".as_bytes(),
        );
        ids.push(format!("i:{}", id_of(&ok(&o))));
    }
    let edit = |s: &str| {
        std::fs::write(
            p.repo.join("src/pool.rs"),
            format!("pub fn pool() {{}} // {s}\n"),
        )
        .unwrap();
        let ev = post_ok(
            &p,
            s,
            "Edit",
            json!({"file_path": p.repo.join("src/pool.rs"), "old_string": "a", "new_string": "b"}),
        );
        ok(&hook_slow(&p, &url, "post-tool", &ev));
    };
    let stop = |s: &str| {
        let ev = p.ev("Stop", s, json!({"stop_hook_active": false}));
        hook_json(&hook_slow(&p, &url, "checkpoint", &ev))
    };
    let start_s = |s: &str| {
        let ev = p.ev("SessionStart", s, json!({"source": "startup"}));
        ok(&hook_slow(&p, &url, "session-start", &ev));
    };
    // ключ включён: строки — внутри единственного напоминания
    project_hooks(&p, "checkpoint_impact = true");
    start_s("ci-1");
    edit("ci-1");
    let v = stop("ci-1");
    assert_eq!(v["decision"], "block", "{v}\n{}", p.log());
    let reason = v["reason"].as_str().unwrap();
    assert!(reason.contains("zam log changelog"), "{reason}");
    let lines: Vec<&str> = reason.lines().filter(|l| l.contains(IMPACT_MARK)).collect();
    assert_eq!(lines.len(), 3, "до 3 строк: {reason}\n{}", p.log());
    for l in &lines {
        assert!(
            l.starts_with("ZeroAIMemory: правка затрагивает `src/pool.rs`"),
            "{l}"
        );
        assert!(ids.iter().any(|i| l.contains(&format!("→ {i} «"))), "{l}");
    }
    assert_eq!(stop("ci-1"), Value::Null, "второго напоминания нет");
    // в память уже писали: строки влияния напоминания не вызывают
    start_s("ci-2");
    edit("ci-2");
    let o = p
        .cmd(&p.url)
        .env("CLAUDECODE", "1")
        .args(["log", "changelog", "--kind", "fix", "--title", "Итог"])
        .write_stdin("Сделано.\n")
        .output()
        .unwrap();
    ok(&o);
    assert_eq!(stop("ci-2"), Value::Null, "{}", p.log());
    // контрольная группа (ревью задачи 12, I4): ответ `GET /sessions/{id}` с `holdout` ставит
    // маркер — ни строк влияния, ни самого напоминания
    let r = http()
        .post(&format!("{url}/api/v1/sessions"))
        .header("Authorization", format!("Bearer {tok}"))
        .content_type("application/json")
        .send(r#"{"id":"ci-3","holdout":true}"#)
        .unwrap();
    assert_eq!(r.status(), 201);
    edit("ci-3");
    assert_eq!(stop("ci-3"), Value::Null, "{}", p.log());
    assert!(p.session_file("holdout", "ci-3", "").is_some());
    // ключ выключен (по умолчанию): строк нет
    project_hooks(&p, "");
    edit("ci-4");
    let v = stop("ci-4");
    assert_eq!(v["decision"], "block", "{v}");
    assert!(!v["reason"].as_str().unwrap().contains(IMPACT_MARK), "{v}");
    let log = p.log();
    assert!(!log.contains("code/impact"), "{log}");
}

/// §12: `POST /code/impact` — со своим сроком (`IMPACT_MS`, 1000 мс) внутри бюджета `checkpoint`
/// и параллельно с `GET /sessions/{id}`: сервер влияния не ответил — напоминание без строк, хук
/// его не ждёт; причина — в `hooks.log`. Тело запроса — решение и путь правки без символов.
#[test]
fn checkpoint_impact_timeout_no_lines() {
    let _g = serial();
    let knowledge = r#"{"changed":[],"removed":[],"consumers":[],"paths_only":["src/pool.rs"],"knowledge_left":0,"knowledge":[{"path":"src/pool.rs","id":"i:01J0000000000000000000000","kind":"insight","title":"Пул течёт","state":"ok","space":null}],"warnings":[],"tokens":10}"#;
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        move |m: &str, path: &str, _: usize, _: &Value| {
            if path.starts_with("/api/v1/code/impact") {
                (200, knowledge.to_string(), Duration::from_millis(4000))
            } else if m == "GET" && path.starts_with("/api/v1/sessions/") {
                (
                    200,
                    r#"{"memory_writes":0,"claimed_tasks":[]}"#.to_string(),
                    Duration::ZERO,
                )
            } else {
                (200, "{}".to_string(), Duration::ZERO)
            }
        },
    ));
    let p = Proj::new("cp-impact-slow", &url, "zam_x");
    project_hooks(&p, "checkpoint_impact = true");
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/pool.rs"), b"pub fn pool() {}\n").unwrap();
    let ev = post_ok(
        &p,
        "cs-1",
        "Edit",
        json!({"file_path": p.repo.join("src/pool.rs"), "old_string": "a", "new_string": "b"}),
    );
    ok(&p
        .hook_at(DEAD, "post-tool", "claude", ev.to_string().as_bytes())
        .0);
    // щедрый бюджет процесса — но не срок влияния (1000 мс по умолчанию)
    let stop = p.ev("Stop", "cs-1", json!({"stop_hook_active": false}));
    let mut c = p.cmd(&url);
    c.env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .args(["hook", "checkpoint", "--agent", "claude"])
        .write_stdin(stop.to_string().into_bytes());
    let t = Instant::now();
    let o = c.output().unwrap();
    let d = t.elapsed();
    let v = hook_json(&o);
    assert_eq!(v["decision"], "block", "{v}\n{}", p.log());
    assert!(!v["reason"].as_str().unwrap().contains(IMPACT_MARK), "{v}");
    assert!(
        d < Duration::from_millis(3000),
        "хук ждал сервер влияния: {d:?}"
    );
    let sent = seen.lock().unwrap().clone();
    let imp: Vec<&Value> = sent
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/code/impact")
        .map(|(_, _, b)| b)
        .collect();
    assert_eq!(imp.len(), 1, "{sent:?}");
    assert_eq!(imp[0]["solution"], G);
    assert_eq!(
        imp[0]["files"],
        json!([{"path": "src/pool.rs"}]),
        "{sent:?}"
    );
    assert!(p.log().contains("code/impact"), "{}", p.log());
    // журнал выключен (ревью задачи 12, M5): путь — из очереди изменённых, прочитанной потоком
    // влияния до её отправки тем же `checkpoint`
    project_hooks(
        &p,
        "checkpoint_impact = true
session_journal = false",
    );
    let ev = post_ok(
        &p,
        "cs-2",
        "Edit",
        json!({"file_path": p.repo.join("src/pool.rs"), "old_string": "a", "new_string": "b"}),
    );
    ok(&p
        .hook_at(DEAD, "post-tool", "claude", ev.to_string().as_bytes())
        .0);
    assert_eq!(queue(&p, "cs-2").len(), 1);
    let stop = p.ev("Stop", "cs-2", json!({"stop_hook_active": false}));
    let mut c = p.cmd(&url);
    c.env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .args(["hook", "checkpoint", "--agent", "claude"])
        .write_stdin(stop.to_string().into_bytes());
    assert_eq!(hook_json(&c.output().unwrap())["decision"], "block");
    let sent = seen.lock().unwrap().clone();
    let imp: Vec<&Value> = sent
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/code/impact")
        .map(|(_, _, b)| b)
        .collect();
    assert_eq!(imp.len(), 2, "{sent:?}");
    assert_eq!(
        imp[1]["files"],
        json!([{"path": "src/pool.rs"}]),
        "{sent:?}"
    );
    assert!(
        sent.iter()
            .any(|(m, path, _)| m == "POST" && path == "/api/v1/files/changed"),
        "очередь отправлена: {sent:?}"
    );
}

/// §12: `hooks.holdout = p` — `session-start` ставит сессии «тихий» режим (решение по хэшу id,
/// вероятность p) отдельным `POST /sessions {id, holdout: true}` **до** `/recall`: дайджест
/// пустой с первого старта, после compact — тоже (метка на сервере); остальные сессии — как
/// обычно; `0` — ни одной; вне 0..=0,5 — строка в журнале и ни одной.
#[test]
fn session_start_holdout_quiet_group() {
    let _g = serial();
    let (url, tok) = start("ss-holdout");
    let p = Proj::new("ss-holdout", &url, &tok);
    ok(&p.zam(
        &[
            "log",
            "insight",
            "--kind",
            "gotcha",
            "--title",
            "LF в скриптах",
            "--scope",
            "global",
        ],
        "CRLF ломает shebang.\n".as_bytes(),
    ));
    let ss = |s: &str, src: &str| {
        let ev = p.ev("SessionStart", s, json!({"source": src}));
        hook_slow(&p, &url, "session-start", &ev)
    };
    project_hooks(&p, "holdout = 0.5");
    let (mut quiet, mut loud) = (Vec::new(), Vec::new());
    for i in 0..16 {
        let s = format!("hd-{i}");
        let o = ss(&s, "startup");
        let held = p.session(&s)["holdout"] == true;
        // группа — та, что даёт `holdout_pick` хука (ревью задачи 12, M7)
        assert_eq!(held, common::holdout_pick(&s, 0.5), "{s}");
        if held {
            empty(&o);
            quiet.push(s);
        } else {
            assert!(context(&o, "SessionStart").contains("LF в скриптах"), "{s}");
            loud.push(s);
        }
    }
    assert!(
        !quiet.is_empty() && !loud.is_empty(),
        "q={quiet:?} l={loud:?}"
    );
    // решение детерминировано: повторный старт той же сессии — та же группа
    empty(&ss(&quiet[0], "compact"));
    assert_eq!(p.session(&quiet[0])["holdout"], true);
    assert!(!out(&ss(&loud[0], "resume")).trim().is_empty());
    assert_eq!(p.session(&loud[0])["holdout"], false);
    // метка на сервере переживает выключение ключа (та же сессия после compact); новые
    // сессии — без неё
    project_hooks(&p, "");
    empty(&ss(&quiet[0], "compact"));
    for s in &quiet {
        let id = format!("{s}-new");
        assert!(!out(&ss(&id, "startup")).trim().is_empty());
        assert_eq!(p.session(&id)["holdout"], false);
    }
    // вне диапазона — строка в журнале, контрольной группы нет
    project_hooks(&p, "holdout = 0.9");
    for s in &quiet {
        let id = format!("{s}-bad");
        assert!(!out(&ss(&id, "startup")).trim().is_empty());
        assert_eq!(p.session(&id)["holdout"], false);
    }
    assert!(p.log().contains("hooks.holdout"), "{}", p.log());
}

/// §12, §13: старый сервер (v0.0.10-m5.7) отвечает на `POST /sessions {id, holdout}` 400
/// (`deny_unknown_fields`) — хук молча продолжает: дайджест выводится, в `hooks.log` о нём ничего;
/// запрос — отдельный, только `{id, holdout: true}`, и уходит до `/recall`.
#[test]
fn session_start_holdout_old_server_400_ignored() {
    let _g = serial();
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, _: usize, b: &Value| {
            let reply = |code: u16, body: &str| (code, body.to_string(), Duration::ZERO);
            if m == "POST" && path == "/api/v1/sessions" && b.get("holdout").is_some() {
                reply(
                    400,
                    r#"{"type":"/problems/bad-request","status":400,"detail":"некорректное тело: unknown field `holdout`, expected one of `id`, `agent`"}"#,
                )
            } else if path == "/api/v1/sessions" {
                reply(201, r#"{"id":"x"}"#)
            } else if path == "/api/v1/recall" {
                reply(
                    200,
                    r#"{"text":"дайджест старого сервера","items":[],"tokens":3,"warnings":[]}"#,
                )
            } else {
                reply(200, "{}")
            }
        },
    ));
    let p = Proj::new("ss-holdout-old", &url, "zam_x");
    project_hooks(&p, "holdout = 0.5");
    let mut asked = 0;
    for i in 0..12 {
        let s = format!("ho-{i}");
        let ev = p.ev("SessionStart", &s, json!({"source": "startup"}));
        let o = hook_slow(&p, &url, "session-start", &ev);
        assert!(
            context(&o, "SessionStart").contains("дайджест старого сервера"),
            "{s}"
        );
        let sent = seen.lock().unwrap().clone();
        let hold = sent.iter().position(|(m, path, b)| {
            m == "POST"
                && path == "/api/v1/sessions"
                && b["id"] == s.as_str()
                && b.get("holdout").is_some()
        });
        if let Some(h) = hold {
            asked += 1;
            assert_eq!(sent[h].2, json!({"id": s, "holdout": true}), "{sent:?}");
            let recall = sent
                .iter()
                .position(|(_, path, b)| path == "/api/v1/recall" && b["session_id"] == s.as_str())
                .expect("recall");
            assert!(h < recall, "holdout — до /recall: {sent:?}");
        }
    }
    assert!(asked > 0, "ни одной контрольной сессии из 12");
    let log = p.log();
    assert!(
        !log.contains("holdout"),
        "400 старого сервера — молча: {log}"
    );
}

/// Копия `holdout_pick` в `tests/common` совпадает с функцией хука: те же закреплённые значения,
/// что в юнит-тесте `holdout_pick_share_and_determinism` (ревью задачи 12, M7).
#[test]
fn holdout_pick_copy_pinned() {
    let pinned: Vec<bool> = (0..8)
        .map(|i| common::holdout_pick(&format!("pin-{i}"), 0.5))
        .collect();
    assert_eq!(pinned, PINNED_HOLDOUT, "{pinned:?}");
}

/// `holdout_pick("pin-0".."pin-7", 0.5)` — как `PINNED_HOLDOUT` юнит-теста `session_start`.
const PINNED_HOLDOUT: [bool; 8] = [false, true, true, true, false, true, true, false];

/// Ревью задачи 12, I1: в сессии контрольной группы сервер отдаёт `items: []`, и локальные
/// совпадения `error_regex` кэша триггеров не должны выйти агенту — ответ с `holdout: true`
/// гасит и их, и строку петли; маркер сессии ставится. Обычная сессия — локальная подсказка.
#[test]
fn post_tool_error_regex_silent_in_holdout() {
    let _g = serial();
    let (url, tok) = start("pt-holdout");
    let p = Proj::new("pt-holdout", &url, &tok);
    write_cache(&p, &url);
    let r = http()
        .post(&format!("{url}/api/v1/sessions"))
        .header("Authorization", format!("Bearer {tok}"))
        .content_type("application/json")
        .send(r#"{"id":"ph-1","holdout":true}"#)
        .unwrap();
    assert_eq!(r.status(), 201);
    let ev = |s: &str| {
        p.ev(
            "PostToolUseFailure",
            s,
            json!({"tool_name": "Bash", "tool_input": {"command": "./deploy.sh"},
                   "error": "/bin/bash^M: bad interpreter: No such file or directory"}),
        )
    };
    // обычная сессия: локальное совпадение `error_regex` из кэша
    let c = context(
        &hook_slow(&p, &url, "post-tool", &ev("ph-0")),
        "PostToolUseFailure",
    );
    assert!(c.contains("CRLF в shebang [gotcha·th] i:E3"), "{c}");
    // контрольная группа: тишина — и при третьем повторе (строка петли)
    assert!(p.session_file("holdout", "ph-1", "").is_none());
    for _ in 0..3 {
        empty(&hook_slow(&p, &url, "post-tool", &ev("ph-1")));
    }
    assert!(
        p.session_file("holdout", "ph-1", "").is_some(),
        "маркер контрольной группы"
    );
    assert_eq!(
        events(&p, "ph-1")
            .iter()
            .filter(|e| e["ev"] == "error")
            .count(),
        3,
        "журнал ведётся"
    );
}

/// Ревью задачи 12, I4: сессия контрольной группы (маркер `holdout-<сессия>` от `session-start`)
/// молчит во **всех** хуках, включая локальный вывод без сети: `pre-tool` (триггер `file_glob`),
/// `post-tool` `Read` (знание о файле), `checkpoint` (напоминание `Stop`); учёта локального
/// вывода нет (очереди `tokens-…` нет), журнал сессии ведётся. Сессия вне группы — всё как
/// обычно.
#[test]
fn holdout_marker_silences_all_hooks() {
    let _g = serial();
    let (url, tok) = start("holdout-marker");
    let p = Proj::new("holdout-marker", &url, &tok);
    project_hooks(&p, "holdout = 0.5");
    let quiet = common::holdout_session("hm", 0.5, true);
    let loud = common::holdout_session("hm", 0.5, false);
    for s in [&quiet, &loud] {
        let ev = p.ev("SessionStart", s, json!({"source": "startup"}));
        ok(&hook_slow(&p, &url, "session-start", &ev));
    }
    assert!(p.session_file("holdout", &quiet, "").is_some());
    assert!(p.session_file("holdout", &loud, "").is_none());
    // кэши — после старта (старт перезаписывает их ответом сервера)
    write_cache(&p, &url);
    write_file_refs(&p, &url);
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/pool.rs"), b"pub fn pool() {}\n").unwrap();
    let pre = |s: &str| hook_slow(&p, &url, "pre-tool", &write_ev(&p, s, "deploy.sh"));
    let read = |s: &str| {
        let ev = post_ok(
            &p,
            s,
            "Read",
            json!({"file_path": p.repo.join("src/pool.rs")}),
        );
        hook_slow(&p, &url, "post-tool", &ev)
    };
    let stop = |s: &str| {
        let ev = p.ev("Stop", s, json!({"stop_hook_active": false}));
        hook_slow(&p, &url, "checkpoint", &ev)
    };
    // вне группы — подсказки; в группе — тишина
    assert!(context(&pre(&loud), "PreToolUse").contains("Скрипты — только LF"));
    assert!(context(&read(&loud), "PostToolUse").contains("Пул соединений течёт"));
    empty(&pre(&quiet));
    empty(&read(&quiet));
    // учёт локального вывода — только у вывода, который был (до отправки очереди `checkpoint`)
    assert!(p.session_file("tokens", &loud, ".jsonl").is_some());
    assert!(
        p.session_file("tokens", &quiet, ".jsonl").is_none(),
        "локальный вывод не учитывается"
    );
    assert_eq!(hook_json(&stop(&loud))["decision"], "block");
    empty(&stop(&quiet));
    let ev = events(&p, &quiet);
    assert!(
        ev.iter().any(|e| e["ev"] == "read"),
        "журнал ведётся: {ev:?}"
    );
}

/// Ревью задачи 12, I2: метка `POST /sessions {holdout}` и `/recall` старта не складывают свои
/// сроки — у метки свой срок 100 мс, `/recall` — новым клиентом по остатку бюджета 300 мс.
/// Заглушка не отвечает ни на то, ни на другое: хук укладывается в бюджет с запасом на запуск
/// процесса, а не в сумму двух сроков (~540 мс).
#[test]
fn session_start_holdout_within_budget() {
    let _g = serial();
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, _: usize, b: &Value| {
            let slow = (m == "POST" && path == "/api/v1/sessions" && b.get("holdout").is_some())
                || path == "/api/v1/recall";
            let delay = if slow {
                Duration::from_millis(1500)
            } else {
                Duration::ZERO
            };
            (200, r#"{"id":"x"}"#.to_string(), delay)
        },
    ));
    let p = Proj::new("ss-holdout-budget", &url, "zam_x");
    project_hooks(&p, "holdout = 0.5");
    let s = common::holdout_session("hb", 0.5, true);
    let ev = p.ev("SessionStart", &s, json!({"source": "startup"}));
    // прогрев процесса (первый запуск отладочного бинарника — с диска)
    let _ = p.hook_at(&url, "session-start", "claude", ev.to_string().as_bytes());
    let mut times = Vec::new();
    for _ in 0..5 {
        let (o, d) = p.hook_at(&url, "session-start", "claude", ev.to_string().as_bytes());
        ok(&o);
        times.push(d);
    }
    let best = *times.iter().min().unwrap();
    assert!(
        best < Duration::from_millis(450),
        "session-start {times:?}: метка и /recall сложили сроки"
    );
    let sent = seen.lock().unwrap().clone();
    assert!(
        sent.iter()
            .any(|(_, path, b)| path == "/api/v1/sessions" && b.get("holdout").is_some()),
        "{sent:?}"
    );
}

/// Повторное ревью задачи 12, m1: метка контрольной группы — только на первом старте сессии.
/// Метка не успела (сервер не ответил в срок) — сессия вне группы: дайджест выводится, причина —
/// в `hooks.log`; повторный старт (compact) метку не шлёт и тихой сессию не делает.
#[test]
fn session_start_holdout_only_on_first_start() {
    let _g = serial();
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, _: usize, b: &Value| {
            if m == "POST" && path == "/api/v1/sessions" && b.get("holdout").is_some() {
                (
                    201,
                    r#"{"id":"x","holdout":true}"#.to_string(),
                    Duration::from_secs(30),
                )
            } else if path == "/api/v1/recall" {
                (
                    200,
                    r#"{"text":"дайджест","items":[],"tokens":1,"warnings":[]}"#.to_string(),
                    Duration::ZERO,
                )
            } else {
                (200, r#"{"id":"x"}"#.to_string(), Duration::ZERO)
            }
        },
    ));
    let p = Proj::new("ss-holdout-first", &url, "zam_x");
    project_hooks(&p, "holdout = 0.5");
    let s = common::holdout_session("hf", 0.5, true);
    let start = |src: &str| {
        let ev = p.ev("SessionStart", &s, json!({"source": src}));
        // щедрый бюджет процесса; у метки — свой срок, она его не дождётся (ответ — через
        // 30 с). Срок метки здесь — 2 с вместо 100 мс продукта: на занятой машине запрос метки за
        // 100 мс не успевал дойти до заглушки, и проверять было нечего
        p.hook_env(
            &url,
            "session-start",
            "claude",
            ev.to_string().as_bytes(),
            &[
                ("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS),
                ("ZAM_TEST_HOOK_HOLDOUT_MS", "2000"),
            ],
        )
        .0
    };
    let holds = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(m, path, b)| {
                m == "POST" && path == "/api/v1/sessions" && b.get("holdout").is_some()
            })
            .count()
    };
    assert!(context(&start("startup"), "SessionStart").contains("дайджест"));
    assert_eq!(holds(), 1);
    assert!(p.log().contains("sessions(holdout)"), "{}", p.log());
    for src in ["compact", "resume"] {
        assert!(
            context(&start(src), "SessionStart").contains("дайджест"),
            "{src}"
        );
        assert_eq!(holds(), 1, "{src}: метка повторно не шлётся");
        assert!(p.session_file("holdout", &s, "").is_none(), "{src}");
    }
}

/// Повторное ревью задачи 12, m2: метку на сервере сняли (`holdout: false`) — первый же успешный
/// ответ без неё (`post-tool`, `prompt`, `checkpoint`) снимает маркер, и хуки снова говорят.
#[test]
fn holdout_marker_cleared_by_server_response() {
    let _g = serial();
    let (url, tok) = start("holdout-clear");
    let p = Proj::new("holdout-clear", &url, &tok);
    // кэш свежий: старше 5 минут его сверил бы с сервером `prompt` (M7.5 §8.9 п. 3) и заменил
    // составом сервера, где этой ловушки нет
    write_cache_at(&p, &url, &now_rfc());
    let post = |body: &str| {
        let r = http()
            .post(&format!("{url}/api/v1/sessions"))
            .header("Authorization", format!("Bearer {tok}"))
            .content_type("application/json")
            .send(body)
            .unwrap();
        assert_eq!(r.status(), 201);
    };
    let fail = p.ev(
        "PostToolUseFailure",
        "hc-1",
        json!({"tool_name": "Bash", "tool_input": {"command": "./deploy.sh"},
               "error": "/bin/bash^M: bad interpreter: No such file or directory"}),
    );
    post(r#"{"id":"hc-1","holdout":true}"#);
    empty(&hook_slow(&p, &url, "post-tool", &fail));
    assert!(p.session_file("holdout", "hc-1", "").is_some());
    // метку сняли — ответ `prompt` без неё снимает маркер
    post(r#"{"id":"hc-1","holdout":false}"#);
    let pr = p.ev("UserPromptSubmit", "hc-1", json!({"prompt": "что-нибудь"}));
    ok(&hook_slow(&p, &url, "prompt", &pr));
    assert!(p.session_file("holdout", "hc-1", "").is_none());
    let c = context(
        &hook_slow(&p, &url, "post-tool", &fail),
        "PostToolUseFailure",
    );
    assert!(c.contains("CRLF в shebang"), "{c}");
    // и снова: метка — маркер (post-tool), снятие — по ответу `post-tool`
    post(r#"{"id":"hc-1","holdout":true}"#);
    empty(&hook_slow(&p, &url, "post-tool", &fail));
    assert!(p.session_file("holdout", "hc-1", "").is_some());
    post(r#"{"id":"hc-1","holdout":false}"#);
    assert!(
        !out(&hook_slow(&p, &url, "post-tool", &fail))
            .trim()
            .is_empty()
    );
    assert!(p.session_file("holdout", "hc-1", "").is_none());
}

// ---- M6 §8а (задача 17b): снимок сессии в хуках, очередь, старый сервер, выключатель ----

/// Запись журнала Claude Code: запрос человека сессии `s`.
fn cl_user(s: &str, text: &str) -> String {
    json!({"type": "user", "isSidechain": false, "sessionId": s,
           "message": {"role": "user", "content": text}})
    .to_string()
}

/// Запись журнала Claude Code: вызов `Bash` (`id` — id вызова).
fn cl_bash(s: &str, id: &str, command: &str) -> String {
    json!({"type": "assistant", "isSidechain": false, "sessionId": s,
           "message": {"role": "assistant", "content": [
               {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command}}]}})
    .to_string()
}

/// Запись журнала Claude Code: правка файла `path`.
fn cl_edit(s: &str, id: &str, path: &std::path::Path) -> String {
    json!({"type": "assistant", "isSidechain": false, "sessionId": s,
           "message": {"role": "assistant", "content": [
               {"type": "tool_use", "id": id, "name": "Edit",
                "input": {"file_path": path, "old_string": "a", "new_string": "b"}}]}})
    .to_string()
}

/// Строка журнала без признаков предфильтра (вывод агента): `n` байт.
fn cl_filler(n: usize) -> String {
    json!({"type": "progress", "data": "ж".repeat(n / 2)}).to_string()
}

/// Журнал агента сессии вне корня проекта (как `~/.claude/projects/…`).
fn transcript_path(p: &Proj, name: &str) -> PathBuf {
    let d = p.home.join(".claude/projects/proj");
    std::fs::create_dir_all(&d).unwrap();
    d.join(format!("{name}.jsonl"))
}

fn write_lines(path: &std::path::Path, lines: &[String]) {
    std::fs::write(
        path,
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )
    .unwrap();
}

fn append_lines(path: &std::path::Path, lines: &[String]) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
}

/// Событие хука с журналом агента `transcript`.
fn snap_ev(p: &Proj, event: &str, session: &str, t: &std::path::Path, extra: Value) -> Value {
    let mut v = p.ev(event, session, extra);
    v["transcript_path"] = json!(t);
    v
}

/// Хук со щедрым бюджетом и сроком снимка (проверка содержимого, а не скорости).
fn hook_snap(p: &Proj, kind: &str, ev: &Value) -> Output {
    p.cmd(&p.url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .env("ZAM_TEST_SNAPSHOT_MS", "5000")
        .env("ZAM_TEST_SNAPSHOT_PUT_MS", "10000")
        .args(["hook", kind, "--agent", "claude"])
        .write_stdin(ev.to_string().into_bytes())
        .output()
        .unwrap()
}

/// Подмена сна потока снимка (`stall-ms`, `decide-stall-ms`, `write-stall-ms`, `put-stall-ms`),
/// мс, в тестах «хук не ждёт поток»: на порядок больше порогов времени хука. Усыплённый поток
/// обрывается выходом процесса, поэтому длина сна ничего не стоит; короткий сон (2–3 с) под
/// нагрузкой кончался раньше, чем выходил задержавшийся процесс хука, — поток просыпался и
/// законно доделывал работу (удалял очередь после удавшегося `PUT`, дописывал `snapst-*`), а
/// тест падал на артефакте.
const STALL_MS: &str = "30000";

/// Время изменения файла — `secs` секунд назад (журнал «давно не менялся»).
fn age_file(path: &std::path::Path, secs: u64) {
    let t = std::time::SystemTime::now() - Duration::from_secs(secs);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

/// Заглушка сервера снимка: `PUT …/snapshot` — `put` (статус и тело); `GET /sessions/{id}` —
/// сессия без записей; `/recall` — дайджест «D»; прочее — 200 `{}`.
fn snap_stub(put: u16, put_body: &'static str) -> (String, common::Seen) {
    common::stub_body(std::sync::Arc::new(
        move |m: &str, path: &str, _: usize, _: &Value| {
            let ok = |b: &str| (200u16, b.to_string(), Duration::ZERO);
            if m == "PUT" && path.ends_with("/snapshot") {
                (put, put_body.to_string(), Duration::ZERO)
            } else if m == "GET" && path.starts_with("/api/v1/sessions/") {
                ok(r#"{"memory_writes":0,"claimed_tasks":[]}"#)
            } else if path == "/api/v1/recall" {
                ok(r#"{"text":"D"}"#)
            } else {
                ok("{}")
            }
        },
    ))
}

/// Принятые заглушкой `PUT …/snapshot`: путь и тело.
fn puts(seen: &common::Seen) -> Vec<(String, Value)> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "PUT" && p.ends_with("/snapshot"))
        .map(|(_, p, b)| (p.clone(), b.clone()))
        .collect()
}

/// Номер первого запроса `(метод, путь)` среди принятых заглушкой, начиная с `from`.
fn req_index(
    seen: &common::Seen,
    from: usize,
    m: &str,
    pred: impl Fn(&str) -> bool,
) -> Option<usize> {
    seen.lock()
        .unwrap()
        .iter()
        .skip(from)
        .position(|(x, p, _)| x == m && pred(p))
}

fn snap_file(p: &Proj, prefix: &str, session: &str) -> Option<Value> {
    let f = p.session_file(prefix, session, ".json")?;
    serde_json::from_slice(&std::fs::read(f).ok()?).ok()
}

/// Сдвиг `at` в `snapst-<сессия>.json` на `ms` назад (время «60 с назад»).
fn age_snapst(p: &Proj, session: &str, ms: u64) {
    let f = p.session_file("snapst", session, ".json").expect("snapst");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
    v["at"] = json!(v["at"].as_u64().unwrap() - ms);
    std::fs::write(&f, v.to_string()).unwrap();
}

fn prompts_of(body: &Value) -> Vec<String> {
    body["data"]["prompts"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// §8а: жёсткий срок снимка — `decision: block` у `Stop` не ждёт сборки дольше
/// `hooks.snapshot_ms` (поток сборки «засыпает» на 30 с через точку подмены `<журнал>.stall-ms`);
/// опоздавший снимок не кладётся ни в очередь, ни на сервер. Бюджет хука — щедрый (напоминание —
/// содержимое: с бюджетом продукта занятая машина превращала его в тишину), ожидание потока
/// ограничено своим пределом (срок снимка + срок `PUT` + запас, 135 мс). Порог «хук не ждал
/// поток» — 3 с: бюджет хука здесь 10 с ([`Proj::hook_content`]), и хук, ждущий поток до конца
/// бюджета, вышел бы как раз на 10 с — общий порог [`LATE_THREAD_MAX`] этого бы не отличил.
/// Бюджет `checkpoint` — у `hooks_with_server_within_margin`.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn snapshot_deadline_never_delays_stop() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-deadline", &url, "zam_x");
    let t = transcript_path(&p, "sd-1");
    write_lines(&t, &[cl_user("sd-1", "Запрос перед остановкой")]);
    std::fs::write(format!("{}.stall-ms", t.display()), STALL_MS).unwrap();
    // правки в сессии — напоминание `Stop` (GET /sessions → записей 0)
    empty(&p.hook("pre-tool", &write_ev(&p, "sd-1", "a.sh")));
    let warm = snap_ev(
        &p,
        "Stop",
        "sd-warm",
        &t,
        json!({"stop_hook_active": false}),
    );
    let _ = p.hook_at(&url, "checkpoint", "claude", warm.to_string().as_bytes());
    let ev = snap_ev(&p, "Stop", "sd-1", &t, json!({"stop_hook_active": false}));
    let (o, d) = p.hook_content(&url, "checkpoint", "claude", ev.to_string().as_bytes());
    let v = hook_json(&o);
    assert_eq!(v["decision"], "block", "{v}: {}", p.log());
    assert!(
        d <= Duration::from_secs(3),
        "снимок задержал Stop: {d:?}: {}",
        p.log()
    );
    assert!(puts(&seen).is_empty(), "{:?}", puts(&seen));
    assert!(snap_file(&p, "snapq", "sd-1").is_none());
    // попытка записана (`at`): следующий `Stop` — не раньше чем через 60 с
    let st = snap_file(&p, "snapst", "sd-1").expect("попытка в snapst");
    // повод и `ok_at` — только у удавшегося снимка (повторное ревью N2)
    assert_eq!(
        (&st["trigger"], &st["ok_at"]),
        (&json!(""), &json!(0)),
        "{st}"
    );
    assert!(st["at"].as_u64().unwrap() > 0);
    // через 60 с — снимок сразу: удавшегося ещё не было (размер в попытке 0, рост не нужен)
    std::fs::remove_file(format!("{}.stall-ms", t.display())).unwrap();
    age_snapst(&p, "sd-1", 61_000);
    let ev = snap_ev(&p, "Stop", "sd-1", &t, json!({"stop_hook_active": false}));
    let _ = hook_json(&hook_snap(&p, "checkpoint", &ev));
    assert_eq!(puts(&seen).len(), 1, "{}", p.log());
}

/// §8а: читается только хвост `hooks.snapshot_tail_kb` растущего журнала — старый запрос за
/// окном в снимок не попадает, новый (дописанный после прошлого снимка) — попадает.
#[test]
fn snapshot_tail_of_growing_file() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-tail", &url, "zam_x");
    project_hooks(&p, "snapshot_tail_kb = 64");
    let t = transcript_path(&p, "st-1");
    let s = "st-1";
    let mut lines = vec![cl_user(s, "старый-запрос за окном")];
    lines.extend((0..40).map(|_| cl_filler(4096)));
    lines.push(cl_user(s, "новый-1"));
    write_lines(&t, &lines);
    let stop = snap_ev(&p, "Stop", s, &t, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    let got = puts(&seen);
    assert_eq!(got.len(), 1, "{got:?}: {}", p.log());
    assert_eq!(got[0].0, format!("/api/v1/sessions/{s}/snapshot"));
    assert_eq!(prompts_of(&got[0].1), ["новый-1"], "{}", got[0].1);
    assert_eq!(got[0].1["trigger"], "stop");
    // журнал растёт: дописанный запрос — в следующем снимке
    let mut more: Vec<String> = (0..5).map(|_| cl_filler(4096)).collect();
    more.push(cl_user(s, "новый-2"));
    append_lines(&t, &more);
    age_snapst(&p, s, 61_000);
    empty(&hook_snap(&p, "checkpoint", &stop));
    let got = puts(&seen);
    assert_eq!(got.len(), 2, "{}", p.log());
    assert_eq!(
        prompts_of(&got[1].1),
        ["новый-1", "новый-2"],
        "{}",
        got[1].1
    );
    let st = snap_file(&p, "snapst", s).unwrap();
    assert_eq!(st["size"], std::fs::metadata(&t).unwrap().len());
}

/// §8а: журнала нет, путь — каталог или пустая строка — снимка нет, вывода нет, ошибок в
/// `hooks.log` нет, `snapst-*`/`snapq-*` не появляются.
#[test]
fn snapshot_bad_path_is_silent() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-bad-path", &url, "zam_x");
    let dir = p.home.join("not-a-file");
    std::fs::create_dir_all(&dir).unwrap();
    for (i, t) in [
        p.home.join("нет-такого.jsonl"),
        dir.clone(),
        PathBuf::from(""),
    ]
    .iter()
    .enumerate()
    {
        let s = format!("bp-{i}");
        for (event, extra) in [
            ("Stop", json!({"stop_hook_active": false})),
            ("PreCompact", json!({"trigger": "auto"})),
            ("SessionEnd", json!({"reason": "exit"})),
        ] {
            compact_quiet(&hook_snap(
                &p,
                "checkpoint",
                &snap_ev(&p, event, &s, t, extra),
            ));
        }
        assert!(snap_file(&p, "snapst", &s).is_none(), "{t:?}");
        assert!(snap_file(&p, "snapq", &s).is_none(), "{t:?}");
    }
    // файл без единой записи формата (мусор, вывод агента) — снимок пустой: ни `PUT`, ни
    // очереди, прежний снимок на сервере не затирается
    let junk = p.home.join("junk.jsonl");
    let mut bytes = vec![0xffu8, 0xfe, b'\n'];
    bytes.extend(cl_filler(2048).into_bytes());
    bytes.push(b'\n');
    std::fs::write(&junk, bytes).unwrap();
    let pc = snap_ev(
        &p,
        "PreCompact",
        "bp-junk",
        &junk,
        json!({"trigger": "auto"}),
    );
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    assert!(snap_file(&p, "snapq", "bp-junk").is_none());
    assert!(puts(&seen).is_empty());
    let log = p.log();
    assert!(
        !log.contains("снимок") && !log.contains("snapshot"),
        "{log}"
    );
}

/// §8а: `Stop` снимает при росте журнала ≥ 16 КиБ или новом запросе человека (`Ev::Prompt`
/// журнала сессии) и не чаще раза в 60 с («60 с назад» — правка `at` в `snapst-*`).
#[test]
fn stop_throttle_16kib_60s() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-throttle", &url, "zam_x");
    let s = "th-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос A")]);
    let stop = snap_ev(&p, "Stop", s, &t, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 1, "первый Stop: {}", p.log());
    // мало времени: новый запрос не снимается
    append_lines(&t, &[cl_user(s, "запрос B")]);
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 1, "чаще раза в 60 с");
    // 60 с прошло, но журнал вырос меньше 16 КиБ и запроса через хук не было
    age_snapst(&p, s, 61_000);
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 1, "рост < 16 КиБ без запроса");
    // запрос человека (хук `prompt` пишет `Ev::Prompt`) — снимок
    let pr = snap_ev(&p, "UserPromptSubmit", s, &t, json!({"prompt": "запрос B"}));
    ok(&hook_snap(&p, "prompt", &pr));
    empty(&hook_snap(&p, "checkpoint", &stop));
    let got = puts(&seen);
    assert_eq!(got.len(), 2, "новый запрос: {}", p.log());
    assert_eq!(prompts_of(&got[1].1), ["запрос A", "запрос B"]);
    // рост ≥ 16 КиБ без запроса — снимок (после 60 с)
    age_snapst(&p, s, 61_000);
    append_lines(&t, &(0..5).map(|_| cl_filler(4096)).collect::<Vec<_>>());
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 3, "рост ≥ 16 КиБ: {}", p.log());
    // и снова рано
    append_lines(&t, &(0..5).map(|_| cl_filler(4096)).collect::<Vec<_>>());
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 3);
    // сменился журнал (новый файл сессии) — снимок без роста и без запроса
    age_snapst(&p, s, 61_000);
    let t2 = transcript_path(&p, "th-1-b");
    write_lines(&t2, &[cl_user(s, "запрос C")]);
    let stop2 = snap_ev(&p, "Stop", s, &t2, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop2));
    let got = puts(&seen);
    assert_eq!(got.len(), 4, "смена журнала: {}", p.log());
    assert_eq!(prompts_of(&got[3].1), ["запрос C"]);
}

/// §8а: `PostCompact` и `SessionEnd` — события `checkpoint` без вывода в бюджете хука;
/// `PostCompact` — конспект из входа хука плюс запросы и команды журнала, `SessionEnd` — снимок
/// и `PATCH /sessions/{id} {ended: true}`.
#[test]
fn post_compact_and_session_end_accepted_within_100ms() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-pc-end", &url, "zam_x");
    let s = "pc-1";
    let t = transcript_path(&p, s);
    write_lines(
        &t,
        &[
            cl_user(s, "запрос до сжатия"),
            cl_bash(s, "b1", "cargo test -p demo"),
        ],
    );
    let warm = snap_ev(
        &p,
        "Stop",
        "pc-warm",
        &t,
        json!({"stop_hook_active": false}),
    );
    let _ = p.hook_at(&url, "checkpoint", "claude", warm.to_string().as_bytes());
    let before = puts(&seen).len();
    let pc = snap_ev(
        &p,
        "PostCompact",
        s,
        &t,
        json!({"trigger": "auto", "compact_summary": "8. Current Work:\nмодуль A\n9. Optional Next Step:\nтесты модуля A"}),
    );
    // бюджет — лучшим из повторов (повтор события снимок лишь заменяет): полтора бюджета
    let (o, d) = p.hook_best(&url, "checkpoint", "claude", pc.to_string().as_bytes());
    empty(&o);
    assert!(d <= max_inner("checkpoint"), "PostCompact: {d:?}");
    let end = snap_ev(&p, "SessionEnd", s, &t, json!({"reason": "exit"}));
    let (o, d) = p.hook_best(&url, "checkpoint", "claude", end.to_string().as_bytes());
    empty(&o);
    assert!(d <= max_inner("checkpoint"), "SessionEnd: {d:?}");
    let got: Vec<(String, Value)> = puts(&seen).into_iter().skip(before).collect();
    // срок по умолчанию (25 мс) на отладочной сборке под нагрузкой бывает мал — тогда снимок
    // пропускается (это и есть жёсткий срок); проверяется то, что дошло
    for (path, b) in &got {
        assert_eq!(path, &format!("/api/v1/sessions/{s}/snapshot"));
        match b["trigger"].as_str() {
            Some("post_compact") => {
                let sum = b["data"]["compact_summary"].as_str().unwrap();
                assert!(sum.contains("тесты модуля A"), "{b}");
                assert_eq!(prompts_of(b), ["запрос до сжатия"], "{b}");
                assert_eq!(b["data"]["commands"][0]["cmd"], "cargo test -p demo");
            }
            Some("session_end") => assert!(b["data"].get("compact_summary").is_none(), "{b}"),
            other => panic!("повод {other:?}: {b}"),
        }
    }
    // содержимое — со щедрым сроком: оба снимка дошли
    let before = puts(&seen).len();
    empty(&hook_snap(&p, "checkpoint", &pc));
    empty(&hook_snap(&p, "checkpoint", &end));
    let triggers: Vec<String> = puts(&seen)
        .into_iter()
        .skip(before)
        .map(|(_, b)| b["trigger"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(triggers, ["post_compact", "session_end"], "{}", p.log());
    assert_eq!(snap_file(&p, "snapst", s).unwrap()["ended"], true);
    let patched: Vec<Value> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, path, _)| m == "PATCH" && path == &format!("/api/v1/sessions/{s}"))
        .map(|(_, _, b)| b.clone())
        .collect();
    assert!(!patched.is_empty(), "{}", p.log());
    assert!(
        patched.iter().all(|b| b == &json!({"ended": true})),
        "{patched:?}"
    );
}

/// §8а: `SessionEnd` ставит сессии `ended_at` настоящего сервера — и при выключенном снимке
/// (`hooks.session_snapshot = false`); включённый снимок сервер (17c) принимает: очередь пуста,
/// `GET …/snapshot` отдаёт его. Сессии на сервере нет — 404 `session-not-found`: снимок остаётся
/// в очереди, счётчик попыток старого сервера не растёт, причина — в `hooks.log`; сессия
/// появилась — снимок уходит следующим хуком.
#[test]
fn session_end_patches_ended() {
    let _g = serial();
    let (url, tok) = start("snap-ended");
    let p = Proj::new("snap-ended", &url, &tok);
    let reg = |id: &str| {
        let r = http()
            .post(&format!("{url}/api/v1/sessions"))
            .header("Authorization", format!("Bearer {tok}"))
            .content_type("application/json")
            .send(format!(r#"{{"id":"{id}","agent":"claude-code"}}"#))
            .unwrap();
        assert_eq!(r.status(), 201);
    };
    for (s, on) in [("se-on", true), ("se-off", false)] {
        reg(s);
        project_hooks(&p, &format!("session_snapshot = {on}"));
        assert!(p.session(s)["ended_at"].is_null());
        let t = transcript_path(&p, s);
        write_lines(&t, &[cl_user(s, "последний запрос")]);
        let end = snap_ev(&p, "SessionEnd", s, &t, json!({"reason": "exit"}));
        empty(&hook_snap(&p, "checkpoint", &end));
        assert!(
            p.session(s)["ended_at"].is_string(),
            "{s}: {} / {}",
            p.session(s),
            p.log()
        );
        assert!(snap_file(&p, "snapq", s).is_none(), "{s}: {}", p.log());
        let mut r = http()
            .get(&format!("{url}/api/v1/sessions/{s}/snapshot"))
            .header("Authorization", format!("Bearer {tok}"))
            .call()
            .unwrap();
        assert_eq!(r.status() == 200, on, "{s}: {} / {}", r.status(), p.log());
        if on {
            let v: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap();
            assert_eq!(v["trigger"], "session_end", "{v}");
            assert_eq!(v["agent"], "claude", "{v}");
            assert_eq!(prompts_of(&v), ["последний запрос"], "{v}");
        }
    }
    // сессии нет на сервере — `PATCH ended` молча; без журнала снимка нет
    let t = transcript_path(&p, "se-none");
    let end = snap_ev(&p, "SessionEnd", "se-none", &t, json!({"reason": "exit"}));
    empty(&hook_snap(&p, "checkpoint", &end));
    assert!(!p.log().contains("sessions(ended)"), "{}", p.log());
    assert!(snap_file(&p, "snapq", "se-none").is_none(), "{}", p.log());
    // сессии нет, журнал есть — сервер отвечает 404 `session-not-found`: снимок в очереди
    project_hooks(&p, "session_snapshot = true");
    let s = "se-unknown";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос незарегистрированной сессии")]);
    let end = snap_ev(&p, "SessionEnd", s, &t, json!({"reason": "exit"}));
    empty(&hook_snap(&p, "checkpoint", &end));
    // больше попыток, чем даётся старому серверу: счётчик не растёт, снимок не бросается
    for _ in 0..4 {
        empty(&hook_snap(&p, "checkpoint", &end));
    }
    let q = snap_file(&p, "snapq", s).unwrap_or_else(|| panic!("нет очереди: {}", p.log()));
    assert_eq!(q["old_server"], 0, "{q}");
    let log = p.log();
    assert!(
        log.matches("HTTP 404 /problems/session-not-found").count() >= 4,
        "{log}"
    );
    assert!(!log.contains("старый сервер"), "{log}");
    // сессия появилась — очередь уходит следующим хуком
    reg(s);
    empty(&hook_snap(&p, "checkpoint", &end));
    assert!(snap_file(&p, "snapq", s).is_none(), "{}", p.log());
    let r = http()
        .get(&format!("{url}/api/v1/sessions/{s}/snapshot"))
        .header("Authorization", format!("Bearer {tok}"))
        .call()
        .unwrap();
    assert_eq!(r.status(), 200, "{}", p.log());
}

/// §8а: `SessionStart source=compact` без `PostCompact` — снимок из журнала, `PUT` **до**
/// `/recall`; `PostCompact` пришёл (свежий `snapst-*` с поводом `post_compact`) — журнал не
/// читается, нового снимка нет, неотправленная очередь сессии уходит до `/recall`.
#[test]
fn compact_put_before_recall() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-compact", &url, "zam_x");
    let s = "cp-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос перед сжатием")]);
    let ss = snap_ev(&p, "SessionStart", s, &t, json!({"source": "compact"}));
    let c = context(&hook_snap(&p, "session-start", &ss), "SessionStart");
    assert!(c.starts_with('D'), "{c}");
    let put = req_index(&seen, 0, "PUT", |x| {
        x == format!("/api/v1/sessions/{s}/snapshot")
    });
    let recall = req_index(&seen, 0, "POST", |x| x == "/api/v1/recall");
    assert!(
        put.is_some() && put < recall,
        "PUT {put:?}, recall {recall:?}"
    );
    assert_eq!(puts(&seen)[0].1["trigger"], "session_start_compact");

    // PostCompact уже снял (сервер не ответил — снимок в очереди), затем старт после сжатия
    let (url2, _seen2) = snap_stub(503, r#"{"status":503,"detail":"занят"}"#);
    let q = Proj::new("snap-compact-pc", &url2, "zam_x");
    let t2 = transcript_path(&q, s);
    write_lines(&t2, &[cl_user(s, "запрос перед сжатием")]);
    let pc = snap_ev(
        &q,
        "PostCompact",
        s,
        &t2,
        json!({"trigger": "auto", "compact_summary": "Конспект"}),
    );
    empty(&hook_snap(&q, "checkpoint", &pc));
    assert!(snap_file(&q, "snapq", s).is_some(), "{}", q.log());
    // и очередь другой сессии (её `SessionEnd` не дошёл) — уходит со стартом, параллельно
    let o2 = "cp-other";
    let t3 = transcript_path(&q, o2);
    write_lines(&t3, &[cl_user(o2, "запрос другой сессии")]);
    let end = snap_ev(&q, "SessionEnd", o2, &t3, json!({"reason": "exit"}));
    empty(&hook_snap(&q, "checkpoint", &end));
    assert!(snap_file(&q, "snapq", o2).is_some(), "{}", q.log());
    // сервер ожил: тот же адрес нельзя — новая заглушка, адрес — через ZAM_URL
    let (url3, seen3) = snap_stub(204, "");
    let ss = snap_ev(&q, "SessionStart", s, &t2, json!({"source": "compact"}));
    // содержимое: срок `PUT` (60 мс) — тоже щедрый, иначе занятая машина оставляет очереди
    let o = q
        .cmd(&url3)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .env("ZAM_TEST_SNAPSHOT_MS", "5000")
        .env("ZAM_TEST_SNAPSHOT_PUT_MS", "10000")
        .args(["hook", "session-start", "--agent", "claude"])
        .write_stdin(ss.to_string().into_bytes())
        .output()
        .unwrap();
    context(&o, "SessionStart");
    let got = puts(&seen3);
    assert_eq!(got.len(), 2, "{got:?}: {}", q.log());
    let own: Vec<&Value> = got
        .iter()
        .filter(|(x, _)| x == &format!("/api/v1/sessions/{s}/snapshot"))
        .map(|(_, b)| b)
        .collect();
    assert_eq!(own.len(), 1, "{got:?}");
    assert_eq!(own[0]["trigger"], "post_compact", "журнал прочитан заново");
    assert!(
        got.iter()
            .any(|(x, b)| x == &format!("/api/v1/sessions/{o2}/snapshot")
                && b["trigger"] == "session_end"),
        "{got:?}"
    );
    assert!(snap_file(&q, "snapq", o2).is_none());
    let put = req_index(&seen3, 0, "PUT", |x| {
        x == format!("/api/v1/sessions/{s}/snapshot")
    });
    let recall = req_index(&seen3, 0, "POST", |x| x == "/api/v1/recall");
    assert!(
        put.is_some() && put < recall,
        "PUT {put:?}, recall {recall:?}"
    );
    assert!(snap_file(&q, "snapq", s).is_none());
}

/// §8а: догоняющий снимок на `session-start source=startup` — у последней сессии проекта нет
/// `SessionEnd`, а её журнал вырос после снимка: снимок той сессии (повод `catch_up`) уходит
/// **до** `/recall`; сессия закончилась или журнал не вырос — догоняющего снимка нет.
#[test]
fn catch_up_before_recall_on_startup() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-catch-up", &url, "zam_x");
    let a = "cu-a";
    let t = transcript_path(&p, a);
    write_lines(&t, &[cl_user(a, "запрос 1")]);
    let stop = snap_ev(&p, "Stop", a, &t, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 1, "{}", p.log());
    // сессия оборвалась после ещё одного запроса и правки
    append_lines(
        &t,
        &[
            cl_user(a, "запрос 2 перед обрывом"),
            cl_edit(a, "e1", &p.repo.join("src/a.rs")),
        ],
    );
    let start_of = |s: &str| {
        let tb = transcript_path(&p, s);
        write_lines(&tb, &[]);
        snap_ev(&p, "SessionStart", s, &tb, json!({"source": "startup"}))
    };
    // быстрый перезапуск: журнал менялся только что — всё равно снимается (давность не нужна)
    let n0 = seen.lock().unwrap().len();
    context(
        &hook_snap(&p, "session-start", &start_of("cu-b")),
        "SessionStart",
    );
    let got = puts(&seen);
    assert_eq!(got.len(), 2, "{}", p.log());
    assert_eq!(got[1].0, format!("/api/v1/sessions/{a}/snapshot"));
    assert_eq!(got[1].1["trigger"], "catch_up");
    assert_eq!(
        prompts_of(&got[1].1),
        ["запрос 1", "запрос 2 перед обрывом"]
    );
    assert_eq!(got[1].1["data"]["files"], json!(["src/a.rs"]));
    let put = req_index(&seen, n0, "PUT", |x| x.contains(a));
    let recall = req_index(&seen, n0, "POST", |x| x == "/api/v1/recall");
    assert!(
        put.is_some() && put < recall,
        "PUT {put:?}, recall {recall:?}"
    );
    // журнал не вырос — второго догоняющего снимка нет
    context(
        &hook_snap(&p, "session-start", &start_of("cu-c")),
        "SessionStart",
    );
    assert_eq!(puts(&seen).len(), 2, "{}", p.log());
    // сессия закончилась (`SessionEnd`) — и после роста журнала догоняющего снимка нет
    let end = snap_ev(&p, "SessionEnd", a, &t, json!({"reason": "exit"}));
    empty(&hook_snap(&p, "checkpoint", &end));
    let n = puts(&seen).len();
    append_lines(&t, &[cl_user(a, "запись после конца")]);
    age_file(&t, 11 * 60);
    context(
        &hook_snap(&p, "session-start", &start_of("cu-d")),
        "SessionStart",
    );
    assert_eq!(puts(&seen).len(), n, "{}", p.log());
    // `resume` закрытой сессии снимает `ended`: её следующий обрыв снова догоняется
    let resume = snap_ev(&p, "SessionStart", a, &t, json!({"source": "resume"}));
    context(&hook_snap(&p, "session-start", &resume), "SessionStart");
    assert_eq!(snap_file(&p, "snapst", a).unwrap()["ended"], false);
    append_lines(&t, &[cl_user(a, "запрос после resume")]);
    age_file(&t, 11 * 60);
    context(
        &hook_snap(&p, "session-start", &start_of("cu-e")),
        "SessionStart",
    );
    let got = puts(&seen);
    assert_eq!(got.len(), n + 1, "{}", p.log());
    assert_eq!(got[n].1["trigger"], "catch_up");
}

/// §8а: старый сервер (404 на `PUT`) — не больше 3 попыток за сессию, затем снимок остаётся
/// в `snapq-*`; хук молчит, код 0; новые снимки заменяют старый в очереди.
#[test]
fn old_server_three_attempts_then_queue() {
    let _g = serial();
    let (url, seen) = snap_stub(
        404,
        r#"{"type":"about:blank","status":404,"title":"Not Found"}"#,
    );
    let p = Proj::new("snap-old-server", &url, "zam_x");
    let s = "os-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос 0")]);
    for i in 0..5 {
        append_lines(&t, &[cl_user(s, &format!("запрос {}", i + 1))]);
        let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
        compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    }
    assert_eq!(puts(&seen).len(), 3, "{}", p.log());
    let q = snap_file(&p, "snapq", s).expect("снимок в очереди");
    assert_eq!(q["old_server"], 3, "{q}");
    assert_eq!(q["session"], s);
    assert_eq!(prompts_of(&q["body"]).last().unwrap(), "запрос 5", "{q}");
    let log = p.log();
    assert!(log.contains("попытка 3 из 3"), "{log}");
    assert_eq!(log.matches("попытка").count(), 3, "{log}");
}

// ---- M7.6 §9.4 пп. 1–2: предел «сессии нет», отложенный конец сессии ----

/// M7.6 §9.4 п. 1: сервер с маршрутом, у которого сессии нет (404 `…/session-not-found`), — не
/// больше 10 попыток `PUT`, затем снимок ждёт в очереди без попыток («сессии нет на сервере —
/// снимок не отправлен» — один раз; M8.10 §7 п. 1: строка цельная — «попытка 10 из 10)» без
/// лишних пробелов); счётчик старого сервера не растёт; исчерпанную очередь не шлёт и
/// `session-start` другой сессии.
#[test]
fn snapshot_missing_session_attempts_limit() {
    let _g = serial();
    let (url, seen) = snap_stub(
        404,
        r#"{"type":"/problems/session-not-found","status":404,"title":"Not Found"}"#,
    );
    let p = Proj::new("snap-missing", &url, "zam_x");
    let s = "ms-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос 0")]);
    for i in 0..12 {
        append_lines(&t, &[cl_user(s, &format!("запрос {}", i + 1))]);
        let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
        compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    }
    assert_eq!(puts(&seen).len(), 10, "{}", p.log());
    let q = snap_file(&p, "snapq", s).expect("снимок в очереди");
    assert_eq!(q["missing"], 10, "{q}");
    assert_eq!(q["old_server"], 0, "{q}");
    assert_eq!(prompts_of(&q["body"]).last().unwrap(), "запрос 12", "{q}");
    let log = p.log();
    assert_eq!(
        log.matches("сессии нет на сервере — снимок не отправлен")
            .count(),
        1,
        "{log}"
    );
    assert!(log.contains("попытка 9 из 10"), "{log}");
    let line = log
        .lines()
        .find(|l| l.contains("сессии нет на сервере — снимок не отправлен"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(line.contains("попытка 10 из 10)"), "{line}");
    assert!(!line.contains("  "), "двойной пробел: {line}");
    assert!(!log.contains("старый сервер"), "{log}");
    let n = puts(&seen).len();
    let tb = transcript_path(&p, "ms-2");
    write_lines(&tb, &[]);
    let ss = snap_ev(
        &p,
        "SessionStart",
        "ms-2",
        &tb,
        json!({"source": "startup"}),
    );
    context(&hook_snap(&p, "session-start", &ss), "SessionStart");
    assert_eq!(puts(&seen).len(), n, "{}", p.log());
}

/// M7.6 §9.4 п. 1: счётчик старого сервера — прежний (3 попытки) и не смешивается со счётчиком
/// «сессии нет»; очередь клиента до 0.0.19 (без `missing`) читается и отправляется, новый снимок
/// сохраняет оба счётчика.
#[test]
fn snapshot_old_server_counter_kept() {
    let _g = serial();
    let (url, seen) = snap_stub(
        404,
        r#"{"type":"about:blank","status":404,"title":"Not Found"}"#,
    );
    let p = Proj::new("snap-old-kept", &url, "zam_x");
    let s = "ok-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос 0")]);
    // очередь прежнего клиента: без поля `missing`, две попытки старому серверу
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    let f = p.session_file("snapq", s, ".json").expect("очередь");
    let mut q: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
    q.as_object_mut().unwrap().remove("missing");
    q["old_server"] = json!(2);
    std::fs::write(&f, q.to_string()).unwrap();
    let before = puts(&seen).len();
    for i in 0..3 {
        append_lines(&t, &[cl_user(s, &format!("запрос {}", i + 1))]);
        let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
        compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    }
    assert_eq!(puts(&seen).len(), before + 1, "{}", p.log());
    let q = snap_file(&p, "snapq", s).expect("очередь");
    assert_eq!(q["old_server"], 3, "{q}");
    assert_eq!(q["missing"], 0, "{q}");
    assert_eq!(prompts_of(&q["body"]).last().unwrap(), "запрос 3", "{q}");
    assert!(p.log().contains("попытка 3 из 3"), "{}", p.log());
}

/// Заглушка для меток конца сессии: `PATCH /sessions/{id}` — `patch`; `/recall` — «D»; прочее —
/// 200 `{}`.
fn end_stub(patch: u16) -> (String, common::Seen) {
    common::stub_body(std::sync::Arc::new(
        move |m: &str, path: &str, _: usize, _: &Value| {
            if m == "PATCH" && path.starts_with("/api/v1/sessions/") {
                let body = format!(r#"{{"status":{patch},"title":"x"}}"#);
                (patch, body, Duration::ZERO)
            } else if path == "/api/v1/recall" {
                (200, r#"{"text":"D"}"#.to_string(), Duration::ZERO)
            } else {
                (200, "{}".to_string(), Duration::ZERO)
            }
        },
    ))
}

/// `PATCH /sessions/<id> {ended: true, at?}`, принятые заглушкой: id сессий по порядку.
fn ended_patches(seen: &common::Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, _, b)| m == "PATCH" && b["ended"] == true)
        .filter_map(|(_, p, _)| p.strip_prefix("/api/v1/sessions/").map(str::to_string))
        .collect()
}

/// Тела `PATCH /sessions/<session>`, принятые заглушкой, по порядку.
fn patch_bodies(seen: &common::Seen, session: &str) -> Vec<Value> {
    let path = format!("/api/v1/sessions/{session}");
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "PATCH" && *p == path)
        .map(|(_, _, b)| b.clone())
        .collect()
}

/// Хук `kind` с событием `ev` к серверу `url` (щедрый бюджет, как [`hook_snap`]).
fn hook_to(p: &Proj, url: &str, kind: &str, ev: &Value) -> Output {
    p.cmd(url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .env("ZAM_TEST_SNAPSHOT_MS", "5000")
        .env("ZAM_TEST_SNAPSHOT_PUT_MS", "10000")
        .args(["hook", kind, "--agent", "claude"])
        .write_stdin(ev.to_string().into_bytes())
        .output()
        .unwrap()
}

/// M7.6 §9.4 п. 2: `PATCH {ended: true}` у `SessionEnd` не удался (5xx, сеть) — метка
/// `endq-<сессия>.json` (id и момент) и строка журнала, и при выключенном снимке; удался или
/// сессии нет (404) — метки нет (прежняя снимается).
#[test]
fn session_end_failed_queues_ended_mark() {
    let _g = serial();
    let (busy, _) = end_stub(503);
    let p = Proj::new("end-mark", &busy, "zam_x");
    project_hooks(&p, "session_snapshot = false");
    let end_of = |s: &str| {
        let t = transcript_path(&p, s);
        write_lines(&t, &[cl_user(s, "запрос")]);
        snap_ev(&p, "SessionEnd", s, &t, json!({"reason": "exit"}))
    };
    empty(&hook_to(&p, &busy, "checkpoint", &end_of("em-5xx")));
    let m = snap_file(&p, "endq", "em-5xx").unwrap_or_else(|| panic!("нет метки: {}", p.log()));
    assert_eq!(m["session"], "em-5xx", "{m}");
    assert!(m["at"].as_u64().unwrap() > 0, "{m}");
    assert!(
        p.log()
            .contains("sessions(ended): HTTP 503 — конец сессии отправит следующий старт"),
        "{}",
        p.log()
    );
    empty(&hook_to(&p, DEAD, "checkpoint", &end_of("em-net")));
    assert!(snap_file(&p, "endq", "em-net").is_some(), "{}", p.log());
    // конец дошёл — прежняя метка снята; 404 — метки нет
    let (ok, seen) = end_stub(204);
    empty(&hook_to(&p, &ok, "checkpoint", &end_of("em-5xx")));
    assert_eq!(ended_patches(&seen), ["em-5xx"]);
    assert!(snap_file(&p, "endq", "em-5xx").is_none(), "{}", p.log());
    let (gone, _) = end_stub(404);
    empty(&hook_to(&p, &gone, "checkpoint", &end_of("em-404")));
    assert!(snap_file(&p, "endq", "em-404").is_none(), "{}", p.log());
}

/// Метка отложенного конца сессии `s` с временем файла `secs` секунд назад.
fn put_end_mark(p: &Proj, s: &str, secs: u64) {
    let (busy, _) = end_stub(503);
    let t = transcript_path(p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    let end = snap_ev(p, "SessionEnd", s, &t, json!({"reason": "exit"}));
    empty(&hook_to(p, &busy, "checkpoint", &end));
    let f = p.session_file("endq", s, ".json").expect("метка");
    age_file(&f, secs);
}

/// M7.6 §9.4 п. 2: `session-start` любой сессии проекта отправляет до трёх самых новых меток
/// других сессий (и при выключенном снимке) и удаляет принятые; своя метка (сессия снова идёт)
/// снимается без запроса; остальные ждут следующего старта.
#[test]
fn session_start_flushes_ended_marks() {
    let _g = serial();
    let (url, seen) = end_stub(204);
    let p = Proj::new("end-flush", &url, "zam_x");
    project_hooks(&p, "session_snapshot = false");
    for (i, s) in ["m-old", "m-3", "m-2", "m-1", "m-own"].iter().enumerate() {
        put_end_mark(&p, s, 600 - 100 * i as u64);
    }
    let ss = p.ev("SessionStart", "m-own", json!({"source": "resume"}));
    context(&hook_to(&p, &url, "session-start", &ss), "SessionStart");
    let mut got = ended_patches(&seen);
    got.sort();
    assert_eq!(got, ["m-1", "m-2", "m-3"], "{}", p.log());
    for s in ["m-1", "m-2", "m-3", "m-own"] {
        assert!(snap_file(&p, "endq", s).is_none(), "{s}: {}", p.log());
    }
    assert!(snap_file(&p, "endq", "m-old").is_some());
    // следующий старт — оставшаяся
    let ss = p.ev("SessionStart", "m-next", json!({"source": "startup"}));
    context(&hook_to(&p, &url, "session-start", &ss), "SessionStart");
    assert_eq!(ended_patches(&seen).len(), 4, "{}", p.log());
    assert!(snap_file(&p, "endq", "m-old").is_none());
}

/// M7.6 §9.4 п. 2: метка, которую сервер отверг 4xx (сессии нет, отказ), удаляется — повтор не
/// поможет; 5xx — метка остаётся до следующего старта.
#[test]
fn ended_mark_dropped_on_4xx() {
    let _g = serial();
    let (busy, seen5) = end_stub(503);
    let p = Proj::new("end-4xx", &busy, "zam_x");
    put_end_mark(&p, "m-a", 60);
    let ss = p.ev("SessionStart", "m-b", json!({"source": "startup"}));
    context(&hook_to(&p, &busy, "session-start", &ss), "SessionStart");
    assert!(ended_patches(&seen5).contains(&"m-a".to_string()));
    assert!(snap_file(&p, "endq", "m-a").is_some(), "5xx: {}", p.log());
    for code in [404u16, 403] {
        put_end_mark(&p, "m-a", 60);
        let (url, seen) = end_stub(code);
        context(&hook_to(&p, &url, "session-start", &ss), "SessionStart");
        assert_eq!(ended_patches(&seen), ["m-a"], "{code}");
        assert!(
            snap_file(&p, "endq", "m-a").is_none(),
            "{code}: {}",
            p.log()
        );
    }
}

/// M8.10 §7 п. 2: метка отложенного конца уходит с моментом конца `at` — RFC 3339 из метки
/// (`EndMark.at`), а не момент старта; старый сервер (`deny_unknown_fields`) отвечает на поле 400 —
/// тот же запрос повторяется без `at`, метка снимается. Сервер с полем — один запрос с `at`.
#[test]
fn flush_end_marks_sends_at_and_retries_without() {
    let _g = serial();
    // старый сервер: `at` — неизвестное поле, 400; без него — 204
    let (old, seen_old) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, _: usize, b: &Value| {
            if m == "PATCH" && path.starts_with("/api/v1/sessions/") {
                if b.get("at").is_some() {
                    let body = r#"{"status":400,"title":"Bad Request"}"#.to_string();
                    (400, body, Duration::ZERO)
                } else {
                    (204, String::new(), Duration::ZERO)
                }
            } else if path == "/api/v1/recall" {
                (200, r#"{"text":"D"}"#.to_string(), Duration::ZERO)
            } else {
                (200, "{}".to_string(), Duration::ZERO)
            }
        },
    ));
    let p = Proj::new("end-at", &old, "zam_x");
    project_hooks(&p, "session_snapshot = false");
    put_end_mark(&p, "m-at", 60);
    let mark = snap_file(&p, "endq", "m-at").unwrap_or_else(|| panic!("нет метки: {}", p.log()));
    let want = |m: &Value| {
        let secs = i64::try_from(m["at"].as_u64().unwrap() / 1000).unwrap();
        zam_core::time::rfc3339_from_secs(secs)
    };
    let at = want(&mark);
    let ss = p.ev("SessionStart", "m-next", json!({"source": "startup"}));
    context(&hook_to(&p, &old, "session-start", &ss), "SessionStart");
    assert_eq!(
        patch_bodies(&seen_old, "m-at"),
        [json!({"ended": true, "at": at}), json!({"ended": true})],
        "{}",
        p.log()
    );
    assert!(snap_file(&p, "endq", "m-at").is_none(), "{}", p.log());
    // сервер с полем: один запрос с моментом из метки
    let (new, seen_new) = end_stub(204);
    put_end_mark(&p, "m-at2", 60);
    let at2 = want(&snap_file(&p, "endq", "m-at2").expect("метка"));
    let ss = p.ev("SessionStart", "m-next2", json!({"source": "startup"}));
    context(&hook_to(&p, &new, "session-start", &ss), "SessionStart");
    assert_eq!(
        patch_bodies(&seen_new, "m-at2"),
        [json!({"ended": true, "at": at2})],
        "{}",
        p.log()
    );
    assert!(snap_file(&p, "endq", "m-at2").is_none(), "{}", p.log());
}

/// §8а: `hooks.session_snapshot = false` — журнал агента не открывается: нет `snapst-*`,
/// `snapq-*`, `PUT` и `Ev::Snapshot`, догоняющего снимка тоже нет (точка подмены
/// `<журнал>.stall-ms` задержала бы хук на 4 с при сроке 5 с); `SessionEnd` ставит `ended`.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn switch_off_never_opens_transcript() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-off", &url, "zam_x");
    let s = "off-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    // контроль: при включённом снимке подмена задерживает хук. Здесь поток ждут (срок снимка у
    // `hook_snap` — 5 с), поэтому сон не 30 с, а наибольший под этим сроком: порог «журнал не
    // открывался» ниже — 3,9 с, запуск процесса под нагрузкой в него укладывается
    std::fs::write(format!("{}.stall-ms", t.display()), "4000").unwrap();
    let pc = snap_ev(&p, "PreCompact", "off-on", &t, json!({"trigger": "auto"}));
    let t0 = Instant::now();
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    assert!(
        t0.elapsed() >= Duration::from_millis(3900),
        "подмена не сработала: {:?}",
        t0.elapsed()
    );
    // её журнал вырос — при включённом снимке старт сделал бы догоняющий снимок
    append_lines(&t, &[cl_user("off-on", "ещё запрос")]);
    age_file(&t, 11 * 60);
    project_hooks(&p, "session_snapshot = false");
    let n = puts(&seen).len();
    let quick = |o: Output, t0: Instant, what: &str| {
        assert!(
            t0.elapsed() < Duration::from_millis(3900),
            "{what}: журнал открывался ({:?})",
            t0.elapsed()
        );
        o
    };
    for (event, extra) in [
        ("Stop", json!({"stop_hook_active": false})),
        ("PreCompact", json!({"trigger": "auto"})),
        (
            "PostCompact",
            json!({"trigger": "auto", "compact_summary": "К"}),
        ),
        ("SessionEnd", json!({"reason": "exit"})),
    ] {
        let t0 = Instant::now();
        let o = hook_snap(&p, "checkpoint", &snap_ev(&p, event, s, &t, extra));
        compact_quiet(&quick(o, t0, event));
    }
    for src in ["compact", "startup"] {
        let ss = snap_ev(&p, "SessionStart", "off-2", &t, json!({"source": src}));
        let t0 = Instant::now();
        let o = hook_snap(&p, "session-start", &ss);
        context(&quick(o, t0, src), "SessionStart");
    }
    assert_eq!(puts(&seen).len(), n, "{}", p.log());
    for f in ["snapst", "snapq"] {
        assert!(snap_file(&p, f, s).is_none(), "{f}");
        assert!(snap_file(&p, f, "off-2").is_none(), "{f}");
    }
    assert!(!events(&p, s).iter().any(|e| e["ev"] == "snapshot"));
    let patched = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, path, _)| m == "PATCH" && path == &format!("/api/v1/sessions/{s}"))
        .count();
    assert_eq!(patched, 1);
}

/// §8а: очередь снимка (в ней текст) и состояние — с правами 0600.
#[cfg(unix)]
#[test]
fn queue_file_mode_0600() {
    use std::os::unix::fs::PermissionsExt;
    let _g = serial();
    let (url, _seen) = snap_stub(404, r#"{"status":404}"#);
    let p = Proj::new("snap-mode", &url, "zam_x");
    let s = "md-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    for prefix in ["snapq", "snapst"] {
        let f = p.session_file(prefix, s, ".json").expect(prefix);
        let mode = std::fs::metadata(&f).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{prefix}: {mode:o}");
    }
}

/// Приманки снимка: запрос с маркером и ключом, команда с паролем во флаге.
fn snap_baits() -> (String, String, String) {
    let gh = [concat!("gh", "p_"), "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"].concat();
    let pw = ["Zq7", "xW2", "pL9"].concat();
    (gh, pw, "ПРИМАНКА-ЗАПРОСА".to_string())
}

/// §8а: в `hooks.log` клиента — только событие, размер и статус снимка: ни текста запросов,
/// ни команд, ни конспекта, ни секретов; в очередь секреты уходят уже замаскированными.
#[test]
fn hooks_log_has_no_snapshot_text() {
    let _g = serial();
    let (gh, pw, marker) = snap_baits();
    // ответ сервера с куском снимка в `detail` — в `hooks.log` только код и `type`
    let detail: &'static str = Box::leak(
        format!(r#"{{"type":"/problems/invalid","status":422,"detail":"плохое поле: {marker}"}}"#)
            .into_boxed_str(),
    );
    for (put, body) in [(404u16, r#"{"status":404}"#), (204, ""), (422, detail)] {
        let (url, seen) = snap_stub(put, body);
        let p = Proj::new(&format!("snap-log-{put}"), &url, "zam_x");
        let s = "lg-1";
        let t = transcript_path(&p, s);
        write_lines(
            &t,
            &[
                cl_user(s, &format!("{marker}: ключ {gh}")),
                cl_bash(
                    s,
                    "b1",
                    &format!("mysql -uroot --password {pw} -e 'КОМАНДА-ПРИМАНКА'"),
                ),
            ],
        );
        let pc = snap_ev(
            &p,
            "PostCompact",
            s,
            &t,
            json!({"trigger": "auto", "compact_summary": "КОНСПЕКТ-ПРИМАНКА"}),
        );
        empty(&hook_snap(&p, "checkpoint", &pc));
        let log = p.log();
        assert!(log.contains("снимок post_compact: "), "{log}");
        for bad in [
            marker.as_str(),
            &gh,
            &pw,
            "КОМАНДА-ПРИМАНКА",
            "КОНСПЕКТ-ПРИМАНКА",
            "mysql",
        ] {
            assert!(!log.contains(bad), "{put}: {bad} в hooks.log: {log}");
        }
        // до сервера и в очередь — уже замаскированное
        let sent: Vec<Value> = puts(&seen).into_iter().map(|(_, b)| b).collect();
        let q = snap_file(&p, "snapq", s).map(|q| q["body"].clone());
        let bodies: Vec<Value> = sent.into_iter().chain(q).collect();
        assert!(!bodies.is_empty(), "{log}");
        for b in bodies {
            let text = b.to_string();
            assert!(text.contains(&marker), "{text}");
            assert!(!text.contains(&gh) && !text.contains(&pw), "секрет: {text}");
            assert!(text.contains("‹secret›"), "{text}");
        }
    }
}

/// §8а: событие `Ev::Snapshot` журнала сессии — только счётчики (повод, полнота, байты,
/// запросов, файлов, команд), без текста; сводка `recovery` получает строку «снимок сессии
/// <yyyy-MM-dd HH:mm:ss>, извлечено автоматически».
#[test]
fn ev_snapshot_metadata_only() {
    let _g = serial();
    let (_, _, marker) = snap_baits();
    let (url, _seen) = snap_stub(204, "");
    let p = Proj::new("snap-ev", &url, "zam_x");
    let s = "ev-1";
    let t = transcript_path(&p, s);
    write_lines(
        &t,
        &[
            cl_user(s, &marker),
            cl_edit(s, "e1", &p.repo.join("src/lib.rs")),
            cl_bash(s, "b1", "cargo build --release"),
        ],
    );
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    let evs: Vec<Value> = events(&p, s)
        .into_iter()
        .filter(|e| e["ev"] == "snapshot")
        .collect();
    assert_eq!(evs.len(), 1, "{}", p.log());
    let e = &evs[0];
    let mut keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "bytes", "cmds", "ev", "files", "prompts", "status", "trigger", "ts"
        ],
        "{e}"
    );
    assert_eq!(
        (
            &e["trigger"],
            &e["status"],
            &e["prompts"],
            &e["files"],
            &e["cmds"]
        ),
        (
            &json!("pre_compact"),
            &json!("complete"),
            &json!(1),
            &json!(1),
            &json!(1)
        )
    );
    assert!(e["bytes"].as_u64().unwrap() > 0);
    let raw = std::fs::read_to_string(p.session_file("events", s, ".jsonl").unwrap()).unwrap();
    for bad in [marker.as_str(), "cargo build", "src/lib.rs"] {
        assert!(!raw.contains(bad), "{bad}: {raw}");
    }
    // сводка восстановления после compact
    let ss = snap_ev(&p, "SessionStart", s, &t, json!({"source": "compact"}));
    let c = context(&hook_snap(&p, "session-start", &ss), "SessionStart");
    let re = regex::Regex::new(
        r"снимок сессии \d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}, извлечено автоматически",
    )
    .unwrap();
    assert!(re.is_match(&c), "{c}");
}

/// Ревью 17b, I1: `PUT` снимка до `/recall` — со своим сроком: медленный сервер (ответ на `PUT`
/// через 1 с) не съедает бюджет `/recall`, дайджест приходит, снимок остаётся в очереди.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn slow_snapshot_put_keeps_digest() {
    let _g = serial();
    // моменты приёма запросов заглушкой: путь и время
    let times: std::sync::Arc<std::sync::Mutex<Vec<(String, Instant)>>> = Default::default();
    let t2 = times.clone();
    let (url, _seen) = common::stub_body(std::sync::Arc::new(
        move |m: &str, path: &str, _: usize, _: &Value| {
            t2.lock()
                .unwrap()
                .push((format!("{m} {path}"), Instant::now()));
            if m == "PUT" && path.ends_with("/snapshot") {
                (503, r#"{"status":503}"#.to_string(), Duration::from_secs(1))
            } else if path == "/api/v1/recall" {
                (200, r#"{"text":"D"}"#.to_string(), Duration::ZERO)
            } else {
                (200, "{}".to_string(), Duration::ZERO)
            }
        },
    ));
    let p = Proj::new("snap-slow-put", &url, "zam_x");
    let s = "sp-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    // `PostCompact` снял (сервер ответил 503 — снимок в очереди)
    let pc = snap_ev(
        &p,
        "PostCompact",
        s,
        &t,
        json!({"trigger": "auto", "compact_summary": "Конспект"}),
    );
    empty(&hook_snap(&p, "checkpoint", &pc));
    assert!(snap_file(&p, "snapq", s).is_some(), "{}", p.log());
    // старт после сжатия — очередь уходит до `/recall`, но не дольше своего срока
    let ss = snap_ev(&p, "SessionStart", s, &t, json!({"source": "compact"}));
    let warm = snap_ev(
        &p,
        "SessionStart",
        "sp-warm",
        &t,
        json!({"source": "resume"}),
    );
    let _ = p.hook_at(&url, "session-start", "claude", warm.to_string().as_bytes());
    // бюджет по умолчанию: дайджест приходит в пределах хука — хотя бы в одном из трёх вызовов
    // (повтор очередь снимка не меняет: сервер отвечает 503; на занятой машине отладочная сборка
    // не всякий раз доходит до `/recall` за 270 мс)
    let mut tries = Vec::new();
    for _ in 0..3 {
        let (o, d) = p.hook_at(&url, "session-start", "claude", ss.to_string().as_bytes());
        let c = serde_json::from_str::<Value>(out(&o).trim())
            .ok()
            .and_then(|v| {
                v["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .map(str::to_string)
            })
            .unwrap_or_default();
        // замер со сроками агента — с первой строкой «сроки хуков старые» (M8.7 §2.2)
        let c = common::without_hooks_stale(&c).to_string();
        let good = c.starts_with('D') && d <= max_for("session-start");
        tries.push((c, d));
        if good {
            break;
        }
    }
    let (c, d) = tries.last().unwrap();
    assert!(
        c.starts_with('D') && *d <= max_for("session-start"),
        "{tries:?}: {}",
        p.log()
    );
    // щедрый бюджет хука (3 с): `PUT` держит `/recall` только свой срок (300 мс,
    // `SNAPSHOT_PUT_START_MS`; со старта — не больше пятой части бюджета), а не до ответа сервера
    // (1 с) — порог посередине, разрыв под нагрузкой широкий
    const PUT_CAP_MS: u64 = 300;
    const FAIL_GAP_MS: u64 = 1000;
    let n0 = times.lock().unwrap().len();
    let o = p
        .cmd(&url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "3000")
        .args(["hook", "session-start", "--agent", "claude"])
        .write_stdin(ss.to_string().into_bytes())
        .output()
        .unwrap();
    context(&o, "SessionStart");
    let tm = times.lock().unwrap()[n0..].to_vec();
    let at = |key: &str| tm.iter().find(|(k, _)| k == key).map(|(_, t)| *t);
    let put = at(&format!("PUT /api/v1/sessions/{s}/snapshot")).expect("PUT");
    let recall = at("POST /api/v1/recall").expect("recall");
    let gap = recall.saturating_duration_since(put);
    assert!(
        gap < Duration::from_millis((PUT_CAP_MS + FAIL_GAP_MS) / 2),
        "PUT держал /recall {gap:?}"
    );
    assert!(p.log().contains("срок PUT 300 мс"), "{}", p.log());
    assert!(
        snap_file(&p, "snapq", s).is_some(),
        "снимок остался в очереди"
    );
}

/// Ревью 17b, Minor 2: ответ 400/413/422 — снимок отброшен (очередь удалена, строка в
/// `hooks.log`), следующий снимок уходит.
#[test]
fn rejected_snapshot_dropped_next_sent() {
    let _g = serial();
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |m: &str, path: &str, n: usize, _: &Value| {
            if m == "PUT" && path.ends_with("/snapshot") {
                if n == 0 {
                    (413, r#"{"status":413}"#.to_string(), Duration::ZERO)
                } else {
                    (204, String::new(), Duration::ZERO)
                }
            } else {
                (200, "{}".to_string(), Duration::ZERO)
            }
        },
    ));
    let p = Proj::new("snap-rejected", &url, "zam_x");
    let s = "rj-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос 1")]);
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    assert!(snap_file(&p, "snapq", s).is_none(), "{}", p.log());
    assert!(p.log().contains("отброшен: HTTP 413"), "{}", p.log());
    append_lines(&t, &[cl_user(s, "запрос 2")]);
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    let got = puts(&seen);
    assert_eq!(got.len(), 2, "{}", p.log());
    assert_eq!(prompts_of(&got[1].1), ["запрос 1", "запрос 2"]);
    assert!(snap_file(&p, "snapq", s).is_none());
}

/// Ревью 17b, Minor 3: очередь уходит следующим хуком и без нового снимка (`Stop` раньше 60 с).
#[test]
fn queued_snapshot_sent_without_new_one() {
    let _g = serial();
    let (down, _) = snap_stub(503, r#"{"status":503}"#);
    let p = Proj::new("snap-pending", &down, "zam_x");
    let s = "pd-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    let stop = snap_ev(&p, "Stop", s, &t, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert!(snap_file(&p, "snapq", s).is_some(), "{}", p.log());
    let (up, seen) = snap_stub(204, "");
    let at = |url: &str, ev: &Value| {
        let o = p
            .cmd(url)
            .env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
            .env("ZAM_TEST_SNAPSHOT_MS", "5000")
            .env("ZAM_TEST_SNAPSHOT_PUT_MS", "10000")
            .args(["hook", "checkpoint", "--agent", "claude"])
            .write_stdin(ev.to_string().into_bytes())
            .output()
            .unwrap();
        compact_quiet(&o);
    };
    // `Stop` раньше 60 с — задания снимка нет, очередь уходит сама
    at(&up, &stop);
    let got = puts(&seen);
    assert_eq!(got.len(), 1, "{}", p.log());
    assert_eq!(got[0].1["trigger"], "stop");
    assert!(snap_file(&p, "snapq", s).is_none());
    // снова в очереди; `Stop` через 60 с без роста — снимок не нужен, очередь уходит
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    at(&down, &pc);
    assert!(snap_file(&p, "snapq", s).is_some(), "{}", p.log());
    age_snapst(&p, s, 61_000);
    at(&up, &stop);
    let got = puts(&seen);
    assert_eq!(got.len(), 2, "{}", p.log());
    assert_eq!(
        got[1].1["trigger"], "pre_compact",
        "новый снимок не снимался"
    );
    assert!(snap_file(&p, "snapq", s).is_none());
}

/// Ревью 17b, Minor 9: `PostCompact` без `transcript_path`, но с конспектом — снимок из одного
/// конспекта.
#[test]
fn post_compact_without_transcript_uses_summary() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-pc-no-t", &url, "zam_x");
    let mut pc = p.ev(
        "PostCompact",
        "pn-1",
        json!({"trigger": "auto", "compact_summary": "Следующий шаг: тесты"}),
    );
    pc.as_object_mut().unwrap().remove("transcript_path");
    empty(&hook_snap(&p, "checkpoint", &pc));
    let got = puts(&seen);
    assert_eq!(got.len(), 1, "{}", p.log());
    assert_eq!(got[0].1["data"]["compact_summary"], "Следующий шаг: тесты");
    assert_eq!(got[0].1["data"]["prompts"], json!([]));
}

/// Ревью 17b, Minor 10: правка очереди по ответу — только под замком (чужой замок — очередь не
/// трогается, снимок уйдёт ещё раз); очередь больше предела кэша не читается.
#[test]
fn queue_lock_and_size_limit() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-lock", &url, "zam_x");
    let s = "lk-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    let (down, _) = snap_stub(503, r#"{"status":503}"#);
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    let o = p
        .cmd(&down)
        .env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .env("ZAM_TEST_SNAPSHOT_MS", "5000")
        .args(["hook", "checkpoint", "--agent", "claude"])
        .write_stdin(pc.to_string().into_bytes())
        .output()
        .unwrap();
    compact_quiet(&o);
    let q = p.session_file("snapq", s, ".json").expect("очередь");
    let name = q.file_name().unwrap().to_str().unwrap().to_string();
    let lock = q.with_file_name(format!(".{name}.lock"));
    std::fs::write(&lock, "чужой").unwrap();
    let stop = snap_ev(&p, "Stop", s, &t, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 1, "{}", p.log());
    assert!(q.is_file(), "очередь удалена без замка");
    assert!(
        p.log()
            .contains("отправлен, очередь оставлена (замок занят)"),
        "{}",
        p.log()
    );
    std::fs::remove_file(&lock).unwrap();
    // очередь больше 16 МиБ — не читается, хук молчит
    let big = format!(
        r#"{{"session":"{s}","old_server":0,"body":{{"pad":"{}"}}}}"#,
        "x".repeat(17 * 1024 * 1024)
    );
    std::fs::write(&q, big).unwrap();
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 1, "{}", p.log());
}

/// M7 §4.4 (круг правок 1): адрес без токена, а в домашнем конфиге — токен другого сервера:
/// `session-start` на сервер не идёт, а пишет в `hooks.log` подсказку
/// `zam init --url <адрес> --token`; токен другого сервера в журнал не попадает. Подсказка видна и
/// в выводе хука одной строкой (финальное ревью M7.1, M-4), без токена другого сервера.
#[test]
fn missing_token_for_url_logged() {
    let p = Proj::new("hook-nokey", DEAD, "zam_x");
    let other = ["zam_", &"8".repeat(40)].concat();
    std::fs::write(
        p.home.join(".zeroaimemory/config.toml"),
        format!(
            "[code]\nauto = false\n\n[servers.\"http://192.0.2.1:7700\"]\ntoken = \"{other}\"\n"
        ),
    )
    .unwrap();
    let ev = p.ev("SessionStart", "nk-1", json!({"source": "startup"}));
    let o = p
        .cmd("http://192.0.2.2:7700")
        .env_remove("ZAM_TOKEN")
        .env("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS)
        .args(["hook", "session-start", "--agent", "claude"])
        .write_stdin(ev.to_string().into_bytes())
        .output()
        .unwrap();
    ok(&o);
    let log = p.log();
    assert!(
        log.contains("нет токена для http://192.0.2.2:7700")
            && log.contains("zam init --url http://192.0.2.2:7700 --token"),
        "{log}"
    );
    assert!(!log.contains("не заданы адрес сервера или токен"), "{log}");
    assert!(!log.contains(&other), "{log}");
    let c = context(&o, "SessionStart");
    let lines: Vec<&str> = c.lines().filter(|l| l.contains("нет токена")).collect();
    assert_eq!(lines.len(), 1, "{c}");
    assert!(
        lines[0].starts_with("ZeroAIMemory: ")
            && lines[0].contains("zam init --url http://192.0.2.2:7700 --token"),
        "{c}"
    );
    assert!(!c.contains(&other), "{c}");
}

/// Ревью 17b, Minor 11: без адреса сервера `session-start` пишет одну строку «не заданы адрес
/// сервера или токен» (снимок — только в очередь).
#[test]
fn no_server_single_log_line() {
    let _g = serial();
    let p = Proj::new("snap-no-server", DEAD, "zam_x");
    let s = "ns-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    let ss = snap_ev(&p, "SessionStart", s, &t, json!({"source": "compact"}));
    let o = p
        .cmd(DEAD)
        .env_remove("ZAM_URL")
        .env("ZAM_TEST_HOOK_BUDGET_MS", "10000")
        .env("ZAM_TEST_SNAPSHOT_MS", "5000")
        .args(["hook", "session-start", "--agent", "claude"])
        .write_stdin(ss.to_string().into_bytes())
        .output()
        .unwrap();
    ok(&o);
    let log = p.log();
    assert_eq!(
        log.matches("не заданы адрес сервера или токен").count(),
        1,
        "{log}"
    );
    assert!(snap_file(&p, "snapq", s).is_some(), "{log}");
}

/// Ревью 17b, Minor 12: опоздавший догоняющий снимок (подмена `stall-ms` на журнале другой
/// сессии) не задерживает старт.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn late_catch_up_does_not_delay_start() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-late-catch", &url, "zam_x");
    let a = "lc-a";
    let t = transcript_path(&p, a);
    write_lines(&t, &[cl_user(a, "запрос 1")]);
    let stop = snap_ev(&p, "Stop", a, &t, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert_eq!(puts(&seen).len(), 1, "{}", p.log());
    append_lines(&t, &[cl_user(a, "запрос 2")]);
    age_file(&t, 11 * 60);
    std::fs::write(format!("{}.stall-ms", t.display()), STALL_MS).unwrap();
    let tb = transcript_path(&p, "lc-b");
    write_lines(&tb, &[]);
    let warm = snap_ev(
        &p,
        "SessionStart",
        "lc-warm",
        &tb,
        json!({"source": "resume"}),
    );
    let _ = p.hook_at(&url, "session-start", "claude", warm.to_string().as_bytes());
    let ss = snap_ev(
        &p,
        "SessionStart",
        "lc-b",
        &tb,
        json!({"source": "startup"}),
    );
    let (o, d) = p.hook_at(&url, "session-start", "claude", ss.to_string().as_bytes());
    ok(&o);
    assert!(
        d <= max_for("session-start"),
        "догоняющий задержал старт: {d:?}"
    );
    assert_eq!(puts(&seen).len(), 1, "опоздавший снимок не уходит");
}

/// Повторное ревью 17b, N1: быстрый перезапуск — оборванная сессия A снимается сразу при старте
/// B; после снимка B (её `snapst-*` новее) старт C не теряет и не портит A (снимок A не повторяется,
/// её `snapst-*` прежний).
#[test]
fn catch_up_fast_restart_keeps_abandoned() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-fast-restart", &url, "zam_x");
    let (a, b) = ("fr-a", "fr-b");
    let ta = transcript_path(&p, a);
    write_lines(&ta, &[cl_user(a, "запрос A1")]);
    let stop_a = snap_ev(&p, "Stop", a, &ta, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop_a));
    // A оборвалась после ещё одного запроса, B стартует сразу
    append_lines(&ta, &[cl_user(a, "запрос A2 перед обрывом")]);
    let tb = transcript_path(&p, b);
    write_lines(&tb, &[cl_user(b, "запрос B1")]);
    let ss_b = snap_ev(&p, "SessionStart", b, &tb, json!({"source": "startup"}));
    context(&hook_snap(&p, "session-start", &ss_b), "SessionStart");
    let got = puts(&seen);
    assert_eq!(got.len(), 2, "{}", p.log());
    assert_eq!(got[1].0, format!("/api/v1/sessions/{a}/snapshot"));
    assert_eq!(got[1].1["trigger"], "catch_up");
    assert_eq!(
        prompts_of(&got[1].1),
        ["запрос A1", "запрос A2 перед обрывом"]
    );
    let st_a = snap_file(&p, "snapst", a).unwrap();
    // первый `Stop` B — её `snapst-*` становится самым новым
    let stop_b = snap_ev(&p, "Stop", b, &tb, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop_b));
    assert_eq!(puts(&seen).len(), 3, "{}", p.log());
    let tc = transcript_path(&p, "fr-c");
    write_lines(&tc, &[]);
    let ss_c = snap_ev(
        &p,
        "SessionStart",
        "fr-c",
        &tc,
        json!({"source": "startup"}),
    );
    context(&hook_snap(&p, "session-start", &ss_c), "SessionStart");
    let got = puts(&seen);
    assert_eq!(got.len(), 3, "лишний снимок: {got:?}");
    assert_eq!(
        snap_file(&p, "snapst", a).unwrap(),
        st_a,
        "snapst A испорчен"
    );
}

/// Повторное ревью 17b, N2: опоздавший `PostCompact` (подмена `stall-ms`) не считается
/// пришедшим — `SessionStart source=compact` снимает журнал сам (`session_start_compact`).
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn late_post_compact_not_counted() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-late-pc", &url, "zam_x");
    let s = "lp-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос перед сжатием")]);
    // удавшийся снимок до сжатия (`ok_at` свежий): опоздавшая попытка не должна менять повод
    let pre = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    compact_quiet(&hook_snap(&p, "checkpoint", &pre));
    assert_eq!(puts(&seen).len(), 1, "{}", p.log());
    let stall = format!("{}.stall-ms", t.display());
    std::fs::write(&stall, STALL_MS).unwrap();
    let pc = snap_ev(
        &p,
        "PostCompact",
        s,
        &t,
        json!({"trigger": "auto", "compact_summary": "Конспект"}),
    );
    let (o, _) = p.hook_at(&url, "checkpoint", "claude", pc.to_string().as_bytes());
    empty(&o);
    assert_eq!(puts(&seen).len(), 1, "опоздавший снимок ушёл");
    let st = snap_file(&p, "snapst", s).expect("попытка в snapst");
    assert_eq!(st["trigger"], "pre_compact", "{st}");
    std::fs::remove_file(&stall).unwrap();
    let ss = snap_ev(&p, "SessionStart", s, &t, json!({"source": "compact"}));
    context(&hook_snap(&p, "session-start", &ss), "SessionStart");
    let got = puts(&seen);
    assert_eq!(got.len(), 2, "{}", p.log());
    assert_eq!(got[1].1["trigger"], "session_start_compact");
}

/// `PreCompact` с бюджетом хука 1,5 с и своим сроком `PUT` 10 с против заглушки, отвечающей на
/// `PUT` кодом 204 через `put_delay`: при задержке больше бюджета фактический срок `PUT` —
/// остаток бюджета. `put_stall` — подмена `<кэш>/snapshot.put-stall-ms` ([`STALL_MS`]): поток
/// снимка засыпает между концом `PUT` и работой с очередью. Возвращает `hooks.log`, время хука и
/// наличие очереди снимка.
fn put_limit_case(name: &str, put_delay: Duration, put_stall: bool) -> (String, Duration, bool) {
    let (url, _seen) = common::stub_body(std::sync::Arc::new(
        move |m: &str, path: &str, _: usize, _: &Value| {
            if m == "PUT" && path.ends_with("/snapshot") {
                (204, String::new(), put_delay)
            } else {
                (200, "{}".to_string(), Duration::ZERO)
            }
        },
    ));
    let p = Proj::new(name, &url, "zam_x");
    let s = "pl-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    if put_stall {
        let cache = p.repo.join(".zeroaimemory/cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("snapshot.put-stall-ms"), STALL_MS).unwrap();
    }
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    // свой срок `PUT` больше остатка бюджета: фактический срок — остаток (< 1500 мс)
    let mut c = p.cmd(&url);
    c.env("ZAM_TEST_HOOK_BUDGET_MS", "1500")
        .env("ZAM_TEST_SNAPSHOT_MS", "5000")
        .env("ZAM_TEST_SNAPSHOT_PUT_MS", "10000")
        .args(["hook", "checkpoint", "--agent", "claude"])
        .write_stdin(pc.to_string().into_bytes());
    let t0 = Instant::now();
    let o = c.output().unwrap();
    let d = t0.elapsed();
    compact_quiet(&o);
    (p.log(), d, snap_file(&p, "snapq", s).is_some())
}

/// Срок из единственной строки «срок PUT N мс» журнала хуков: фактический — больше нуля и
/// меньше бюджета хука (1500 мс).
fn put_limit_logged(log: &str) -> u64 {
    assert_eq!(
        log.matches("срок PUT ").count(),
        1,
        "строка «срок PUT» — ровно одна: {log:?}"
    );
    let n: u64 = log
        .split("срок PUT ")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|x| x.parse().ok())
        .unwrap_or_else(|| panic!("срок PUT не число: {log}"));
    assert!(n > 0 && n < 1500, "срок {n} мс — не фактический: {log}");
    n
}

/// Предел времени хука в тестах «хук не ждёт усыплённый поток» (сон — [`STALL_MS`], 30 с): свой
/// предел ожидания у хука — доли секунды, остановки диска и запуск отладочного процесса под
/// нагрузкой добавляют до 3–4 с, а хук, ждущий поток, шёл бы не меньше 15 с (сроки снимка и
/// `PUT` в этих тестах) или до конца сна. Годится только там, где бюджет хука заметно меньше
/// порога (1–4 с) или заметно больше (30 с): при бюджете 10 с хук, досидевший бюджет, уложился
/// бы в порог — у такого теста порог свой (`snapshot_deadline_never_delays_stop`).
const LATE_THREAD_MAX: Duration = Duration::from_secs(10);

/// Третье ревью 17b, Minor 1: срок `PUT` — фактический срок клиента (меньшее из своего срока и
/// остатка бюджета хука); причина «срок PUT N мс» — с ним, а не с константой.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn put_timeout_reason_uses_actual_limit() {
    let _g = serial();
    let (log, _, queued) = put_limit_case("snap-put-limit", Duration::from_secs(3), false);
    put_limit_logged(&log);
    assert!(queued, "{log}");
}

/// Хук `checkpoint` (`PreCompact`, бюджет 1,5 с), у которого поток снимка, получив на `PUT` 500
/// сразу, пишет строку итога под замком и держит его до момента «старт процесса + `until_ms`»
/// (подмена `log-stall-until-ms`). Момент от старта, а не длительность от точки подмены: путь
/// потока до записи на занятом HDD длится по-разному, и прежняя схема («`PUT` отвечает через 1,3
/// с, запись — N мс») зависела от него (повторное ревью 17d, Minor 2). Возвращает `hooks.log`,
/// время хука внутри процесса и наличие очереди снимка (и сам проект — для следующих хуков).
fn slow_log_case(name: &str, until_ms: &str) -> (Proj, String, Duration, bool) {
    let (url, _seen) = snap_stub(500, "");
    let p = Proj::new(name, &url, "zam_x");
    let s = "sl-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    let cache = p.repo.join(".zeroaimemory/cache");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("snapshot.log-stall-until-ms"), until_ms).unwrap();
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    let (o, times) = p.hook_env(
        &url,
        "checkpoint",
        "claude",
        pc.to_string().as_bytes(),
        &[
            ("ZAM_TEST_HOOK_BUDGET_MS", "1500"),
            ("ZAM_TEST_SNAPSHOT_MS", "5000"),
            ("ZAM_TEST_SNAPSHOT_PUT_MS", "10000"),
        ],
    );
    compact_quiet(&o);
    let (log, queued) = (p.log(), snap_file(&p, "snapq", s).is_some());
    (p, log, times.inner, queued)
}

/// Предел времени хука в [`slow_log_case`]: бюджет 1,5 с + предел ожидания записи строки потоком
/// снимка (`log_wait_max`: 500 мс при известном сроке хука у агента — половина запаса на срок
/// агента, 250 мс при неизвестном; здесь — больший) + запас отладочной сборки на файлы.
const SLOW_LOG_MAX: Duration = Duration::from_millis(1500 + 500 + 250);

/// Задача 17d, пункт h (слияние 05f41fc: `put_timeout_reason_uses_actual_limit` упал с пустым
/// `hooks.log`): поток снимка пишет строку итога под замком, а запись идёт дольше хвоста ожидания
/// хука (на занятом HDD создание `hooks.log` стоит десятки мс при хвосте 10 мс). Поток держит
/// замок до 1,6 с от старта: хук (предел ожидания потока ≈ 1,49 с, хвост 10 мс) застаёт замок
/// занятым и ждёт конца записи в пределах `log_wait_max` (до ≈ 2 с). Раньше хук выходил,
/// процесс обрывал поток, и неотправленный снимок не оставлял ни одной строки причины. Строка —
/// ровно одна и именно потока («…, в очереди: HTTP 500»), снимок в очереди, хук вышел не позже
/// бюджета и предела ожидания записи.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn snapshot_outcome_survives_slow_log_write() {
    let _g = serial();
    let (_p, log, d, queued) = slow_log_case("snap-slow-log", "1600");
    assert_eq!(
        log.matches(", в очереди: HTTP 500").count(),
        1,
        "строка потока — ровно одна (хук шёл {d:?}): {log:?}"
    );
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(queued, "снимка нет в очереди: {log}");
    assert!(d <= SLOW_LOG_MAX, "хук шёл {d:?}: {log}");
}

/// Ревью 17d, I1: запись строки потоком снимка стоит (замок до 5 с от старта — остановка диска) —
/// хук ждёт её не дольше `log_wait_max` и выходит: вывод хука (`decision: block` у `Stop`) не
/// зависит от диска, агент не убивает хук по своему тайм-ауту (2 с). Строки итога в этом вызове
/// нет вовсе (своей хук не пишет — этап под замком, поток оборван выходом процесса), снимок в
/// очереди, и след оставляет следующий хук сессии: исход «в очереди», её отправка пишет строку.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn snapshot_log_wait_is_bounded() {
    let _g = serial();
    let (p, log, d, queued) = slow_log_case("snap-stuck-log", "5000");
    assert!(
        d <= SLOW_LOG_MAX,
        "хук ждал запись строки без предела: {d:?}: {log}"
    );
    assert!(queued, "снимка нет в очереди: {log}");
    assert!(log.is_empty(), "строк быть не должно: {log:?}");
    // следующий хук сессии (запись строки больше не стоит): очередь отправляется заново, и её
    // итог — строкой в журнале
    std::fs::remove_file(
        p.repo
            .join(".zeroaimemory/cache/snapshot.log-stall-until-ms"),
    )
    .unwrap();
    let t = transcript_path(&p, "sl-1");
    let stop = snap_ev(&p, "Stop", "sl-1", &t, json!({"stop_hook_active": true}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    let log = p.log();
    assert!(
        log.contains("снимок из очереди, в очереди: HTTP 500"),
        "следующий хук не оставил строки об очереди: {log:?}"
    );
}

/// Задача 17d, пункт h: журнал агента есть, но не читается (открыт другим процессом без
/// совместного доступа) — снимка нет, но в `hooks.log` строка причины, а не тишина.
#[cfg(windows)]
#[test]
fn snapshot_unreadable_transcript_is_logged() {
    use std::os::windows::fs::OpenOptionsExt;
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-unreadable", &url, "zam_x");
    let s = "ur-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&t)
        .unwrap();
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    compact_quiet(&hook_snap(&p, "checkpoint", &pc));
    drop(held);
    let log = p.log();
    assert_eq!(
        log.matches("снимок pre_compact: журнал агента не прочитан")
            .count(),
        1,
        "{log:?}"
    );
    assert!(puts(&seen).is_empty(), "{log}");
    assert!(snap_file(&p, "snapq", s).is_none());
}

/// CI ubuntu (77063ec): срок `PUT` истекает за `HTTP_RESERVE_MS` (30 мс) до конца бюджета, и
/// поток снимка может не успеть записать итог до выхода хука — строка терялась. Подмена
/// `put-stall-ms` держит поток 30 с после конца `PUT`: причина «срок PUT N мс» всё равно в
/// `hooks.log` (её пишет сам хук), ровно одна, снимок в очереди, хук не ждёт поток.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn put_outcome_logged_when_snapshot_thread_is_late() {
    let _g = serial();
    let slow = Duration::from_secs(3);
    // прогрев: первый запуск процесса после сборки не меряется
    let _ = put_limit_case("snap-put-late-warm", slow, true);
    let (log, d, queued) = put_limit_case("snap-put-late-log", slow, true);
    // время — первым: у задержавшегося хука прочие проверки ловили бы артефакты проснувшегося
    // потока, а не причину
    assert!(
        d <= LATE_THREAD_MAX,
        "хук ждал поток снимка: {d:?} при пределе {LATE_THREAD_MAX:?}: {log}"
    );
    put_limit_logged(&log);
    // строку пишет сам хук, на каком бы этапе он ни застал поток: отказ клиента по сроку уже
    // вернулся («…срок PUT N мс, очередь не обработана до выхода хука») или ещё нет («…срок PUT
    // N мс, итог отправки не записан до выхода хука» — CI windows-latest, 76458e3: отказ
    // вернулся позже предела ожидания). Оба исхода верны; своей строки («…, в очереди: срок PUT»)
    // усыплённый поток записать не может
    assert!(
        log.contains("до выхода хука") && !log.contains(", в очереди"),
        "строку итога написал не хук (хук шёл {d:?}): {log}"
    );
    assert!(queued, "снимка нет в очереди (хук шёл {d:?}): {log}");
}

/// Ревью 2c36319, I1: сервер ответил 204 сразу, а поток снимка застрял после `PUT` (подмена
/// `put-stall-ms` 30 с) — хук пишет «ответ получен (HTTP 204), очередь не обработана», а не
/// «срок PUT»: медленная локальная доработка не выдаётся за медленный сервер.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn late_snapshot_thread_after_response_is_not_put_timeout() {
    let _g = serial();
    // прогрев: первый запуск процесса после сборки не меряется
    let _ = put_limit_case("snap-put-done-warm", Duration::ZERO, true);
    let (log, d, queued) = put_limit_case("snap-put-done-late", Duration::ZERO, true);
    // время — первым: проснувшийся через 30 с поток законно удалил бы очередь после удавшегося
    // `PUT`, и проверка очереди упала бы на этом артефакте, а не на причине
    assert!(
        d <= LATE_THREAD_MAX,
        "хук ждал поток снимка: {d:?} при пределе {LATE_THREAD_MAX:?}: {log}"
    );
    assert!(
        !log.contains("срок PUT"),
        "ложная причина (хук шёл {d:?}): {log}"
    );
    assert_eq!(
        log.matches("ответ получен (HTTP 204), очередь не обработана до выхода хука")
            .count(),
        1,
        "хук шёл {d:?}: {log:?}"
    );
    // поток оборван до работы с очередью: снимок уйдёт ещё раз со следующим хуком
    assert!(queued, "снимка нет в очереди (хук шёл {d:?}): {log}");
}

/// Повторное ревью 17b (`prompt_flushes_changed_queue`): решение о снимке и снимок — вне пути
/// сетевой части `checkpoint`. Подмена `<журнал>.decide-stall-ms` усыпляет поток снимка до
/// решения на 30 с: очередь изменённых файлов всё равно уходит в бюджете хука, хук не ждёт поток.
///
/// Бюджет хука — 4 с (`ZAM_TEST_HOOK_BUDGET_MS`), пауза решения — 30 с: решение на главном пути
/// съело бы бюджет целиком (очередь не ушла бы, хук шёл бы 30 с), а занятая машина в него
/// укладывается. С бюджетом продукта (70 мс на HTTP) тест путал одно с другим: на занятом диске
/// одна операция с файлом очереди стоит до 1,5 с (замер под нагрузкой, журнал M6), и очередь не
/// уходила без всякого участия потока снимка. Бюджеты меряют тесты времени и `hook_budgets`.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn snapshot_decision_never_delays_changed_flush() {
    let _g = serial();
    let (url, seen) = snap_stub(204, "");
    let p = Proj::new("snap-decide-stall", &url, "zam_x");
    let s = "ds-1";
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::write(p.repo.join("src/pool.rs"), b"v1\n").unwrap();
    let edit = post_ok(
        &p,
        s,
        "Edit",
        json!({"file_path": p.repo.join("src/pool.rs")}),
    );
    let _ = p.hook_at(&url, "post-tool", "claude", edit.to_string().as_bytes());
    assert_eq!(queue(&p, s).len(), 1);
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    std::fs::write(format!("{}.decide-stall-ms", t.display()), STALL_MS).unwrap();
    let stop = snap_ev(&p, "Stop", s, &t, json!({"stop_hook_active": false}));
    let mut c = p.cmd(&url);
    c.env("ZAM_TEST_HOOK_BUDGET_MS", "4000")
        .args(["hook", "checkpoint", "--agent", "claude"])
        .write_stdin(stop.to_string().into_bytes());
    let t0 = Instant::now();
    let o = c.output().unwrap();
    let d = t0.elapsed();
    ok(&o);
    // хук не ждёт поток снимка: опоздавшему он отдаёт остаток бюджета (4 с) и выходит — задолго
    // до конца паузы решения (30 с); запас 4 с — запуск и выход процесса на занятой машине
    assert!(
        d <= Duration::from_millis(8000),
        "поток снимка задержал хук: {d:?}"
    );
    let sent = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/files/changed")
        .count();
    // что именно не успело — в журнале хука: «files/changed: очередь не отправлена — остаток
    // бюджета меньше 15 мс (прошло N мс)» (пропуск до запроса) или «files/changed: <ошибка сети>»
    assert!(
        sent >= 1,
        "очередь изменённых не ушла (хук шёл {d:?}): {}",
        p.log()
    );
    assert!(queue(&p, s).is_empty(), "{}", p.log());
}

/// Ревью правки `checkpoint`, Minor 1: ожидание потока снимка ограничено концом бюджета хука —
/// медленная сеть (2 с) и медленное решение (`decide-stall-ms` 30 с) не уводят выход `Stop` за
/// бюджет (1 с). Свой предел ожидания здесь — 20 с от запуска потока (срок `PUT`): хук, ждущий
/// поток по своему пределу или от конца сетевой части, шёл бы 20 с и дольше при пороге 10 с.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn snapshot_wait_bounded_by_hook_budget() {
    let _g = serial();
    let (url, _seen) = common::stub(
        200,
        r#"{"memory_writes":0,"claimed_tasks":[]}"#,
        Duration::from_secs(2),
    );
    let p = Proj::new("snap-wait-budget", &url, "zam_x");
    let s = "wb-1";
    empty(&p.hook("pre-tool", &write_ev(&p, s, "a.sh")));
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    std::fs::write(format!("{}.decide-stall-ms", t.display()), STALL_MS).unwrap();
    let stop = snap_ev(&p, "Stop", s, &t, json!({"stop_hook_active": false}));
    let run = || {
        let mut c = p.cmd(&url);
        c.env("ZAM_TEST_HOOK_BUDGET_MS", "1000")
            .env("ZAM_TEST_SNAPSHOT_PUT_MS", "20000")
            .args(["hook", "checkpoint", "--agent", "claude"])
            .write_stdin(stop.to_string().into_bytes());
        let t0 = Instant::now();
        let o = c.output().unwrap();
        (o, t0.elapsed())
    };
    let _ = run();
    let (o, d) = run();
    ok(&o);
    let log = p.log();
    assert!(
        d <= LATE_THREAD_MAX,
        "поток снимка увёл хук за бюджет: {d:?} при пределе {LATE_THREAD_MAX:?}: {log}"
    );
    // ревью 2c36319, M4: поток до `PUT` не дошёл — строка с событием и временем от старта
    assert!(
        log.contains("snapshot: не готов до выхода хука (Stop, прошло "),
        "{log}"
    );
}

/// Ревью правки `checkpoint`, Minor 3: сначала очередь, потом `snapst-*` — обрыв между записями
/// (подмена `write-stall-ms`, хук выходит по своему пределу) оставляет снимок в очереди без
/// отметки «снят», а не отметку без снимка.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn snapshot_queue_written_before_state() {
    let _g = serial();
    let (url, _seen) = snap_stub(204, "");
    let p = Proj::new("snap-write-order", &url, "zam_x");
    let s = "wo-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    std::fs::write(format!("{}.write-stall-ms", t.display()), STALL_MS).unwrap();
    let pc = snap_ev(&p, "PreCompact", s, &t, json!({"trigger": "auto"}));
    // прогрев: первый запуск процесса после сборки не меряется
    let warm = snap_ev(&p, "Stop", "wo-warm", &t, json!({"stop_hook_active": true}));
    let _ = p.hook_at(&url, "checkpoint", "claude", warm.to_string().as_bytes());
    let mut c = p.cmd(&url);
    c.env("ZAM_TEST_HOOK_BUDGET_MS", "30000")
        .env("ZAM_TEST_SNAPSHOT_MS", "500")
        .args(["hook", "checkpoint", "--agent", "claude"])
        .write_stdin(pc.to_string().into_bytes());
    let t0 = Instant::now();
    let o = c.output().unwrap();
    let d = t0.elapsed();
    compact_quiet(&o);
    // третье ревью 599c933: хук выходит по своему пределу (срок снимка 500 мс + срок `PUT` 60 мс
    // + запас 50 мс от запуска потока), а не досиживает бюджет 30 с вслед за потоком. Время —
    // первым: проснувшийся поток дописал бы `snapst-*`, и проверка ниже упала бы на артефакте
    assert!(
        d <= LATE_THREAD_MAX,
        "хук ждал поток до конца бюджета: {d:?} при пределе {LATE_THREAD_MAX:?}: {}",
        p.log()
    );
    assert!(
        snap_file(&p, "snapq", s).is_some(),
        "снимка нет в очереди (хук шёл {d:?}): {}",
        p.log()
    );
    let st = snap_file(&p, "snapst", s);
    assert!(
        st.as_ref().is_none_or(|v| v["ok_at"] == 0),
        "отметка «снят» без очереди (хук шёл {d:?}): {st:?}"
    );
}

/// Ревью правки `checkpoint`, Minor 4: паника потока снимка (тестовая точка `<журнал>.panic`) —
/// строка «snapshot: паника» в `hooks.log`, хук отвечает как обычно.
#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "release: подмены ZAM_TEST_* и точки сбоя читает только отладочная сборка (см. шапку файла)"
)]
fn snapshot_thread_panic_logged() {
    let _g = serial();
    let (url, _seen) = snap_stub(204, "");
    let p = Proj::new("snap-panic", &url, "zam_x");
    let s = "pn-1";
    let t = transcript_path(&p, s);
    write_lines(&t, &[cl_user(s, "запрос")]);
    std::fs::write(format!("{}.panic", t.display()), "").unwrap();
    let stop = snap_ev(&p, "Stop", s, &t, json!({"stop_hook_active": false}));
    empty(&hook_snap(&p, "checkpoint", &stop));
    assert!(p.log().contains("snapshot: паника"), "{}", p.log());
}

// ---- M6 §16 п. 19: пакет субагента без `agent_id` не гасит подсказки родителя ----

/// `GET /sessions` токеном проекта: сессии с `parent_id == parent`.
fn t19_children(p: &Proj, parent: &str) -> Vec<Value> {
    let r = http()
        .get(&format!("{}/api/v1/sessions?limit=500", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .call()
        .unwrap();
    let v: Value = serde_json::from_str(&r.into_body().read_to_string().unwrap()).unwrap();
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["parent_id"] == parent)
        .cloned()
        .collect()
}

/// Подсказки `prompt` сессии `session` к тексту `prompt` (REST, без бюджета хука): ссылки.
fn t19_prompt_refs(p: &Proj, session: &str, prompt: &str) -> Vec<String> {
    let v = api_post(
        p,
        "/recall",
        json!({"event": "prompt", "session_id": session, "prompt": prompt, "solution": G}),
    );
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["id"].as_str().map(str::to_string))
        .collect()
}

/// Приложение zero-agent: `SubagentStart` без `agent_id` — пакет `brief` идёт в своей сессии
/// субагента (с `parent_id` родителя), а не в сессии родителя: показ пакета не отмечается у
/// родителя, и его подсказка `prompt` к той же ловушке не гасится. Контроль — та же подсказка
/// в сессии без пакета.
#[test]
fn subagent_brief_does_not_mute_parent_hints() {
    let _g = serial();
    let (url, tok) = start("t19-brief-mute");
    let p = Proj::new("t19-brief-mute", &url, &tok);
    let pulsar = p.insight("Пульсар мигает по таймеру", "gotcha", "global", &[]);
    let want = format!("i:{pulsar}");
    let prompt = "почему пульсар мигает по таймеру";
    // контроль: подсказка к запросу в сессии без пакета
    assert!(
        t19_prompt_refs(&p, "t19-ctl", prompt).contains(&want),
        "контроль без подсказки"
    );
    // пакет субагенту без agent_id: ловушка в пакете
    let ev = p.ev("SubagentStart", "t19-par", json!({"agent_type": "Plan"}));
    let c = context(&p.hook("subagent-start", &ev), "SubagentStart");
    assert!(c.contains(&want), "{c}");
    // у родителя подсказка не погашена показом пакета
    assert!(
        t19_prompt_refs(&p, "t19-par", prompt).contains(&want),
        "пакет субагента погасил подсказку родителя"
    );
    // сессия субагента зарегистрирована с parent_id родителя
    let kids = t19_children(&p, "t19-par");
    assert_eq!(kids.len(), 1, "{kids:?}");
    assert_eq!(kids[0]["agent_type"], "Plan", "{kids:?}");
    assert_ne!(kids[0]["id"], "t19-par");
    // второй субагент без agent_id — своя сессия
    let c = context(&p.hook("subagent-start", &ev), "SubagentStart");
    assert!(c.contains(&want), "{c}");
    assert_eq!(t19_children(&p, "t19-par").len(), 2);
}

// ---------- M7.1 §4.6: подсказки к ошибкам команд ----------

/// Строки классов «не повторяй» (M7.1 §4.6 п. 2).
const AUTH_LINE: &str =
    "ZeroAIMemory: доступ отклонён (401/invalid_grant) — проверь ключ, не повторяй тот же запрос";
const NO_SPACE_LINE: &str = "ZeroAIMemory: нет места на диске — освободи место, повтор не поможет";

/// `post-tool` на ошибку Bash `command` с текстом `error` при выключенном сервере (`DEAD`), со
/// щедрым бюджетом: вывод хука.
fn fail_dead(p: &Proj, session: &str, command: &str, error: &str) -> Output {
    let ev = bash_fail(p, session, command, error);
    p.hook_content(DEAD, "post-tool", "claude", ev.to_string().as_bytes())
        .0
}

/// Сколько раз хук пытался спросить сервер: у `DEAD` каждая попытка — строка
/// `recall(post_tool): …` в `hooks.log` (отказ соединения или срок).
fn server_asks(p: &Proj) -> usize {
    p.log().matches("recall(post_tool)").count()
}

/// Событий `error` в журнале сессии.
fn journal_errors(p: &Proj, session: &str) -> usize {
    events(p, session)
        .iter()
        .filter(|e| e["ev"] == "error")
        .count()
}

/// M7.1 §4.6 п. 1: «Exit code 1» у простой `grep` без stderr — не ошибка: вывода нет (и строки
/// петли на третий раз), в журнале сессии нет `error` — значит, нет ни пары «ошибка →
/// исправление», ни петли; запроса `/recall(post_tool)` нет. Команда в журнале — как успешная.
#[test]
fn grep_exit_1_not_error() {
    let _g = serial();
    let p = Proj::new("exit1-grep", DEAD, "zam_x");
    for _ in 0..3 {
        empty(&fail_dead(&p, "ge", "grep -c x f", "Exit code 1"));
    }
    // `grep -c` печатает «0» в stdout — это не stderr
    empty(&fail_dead(&p, "ge", "grep -c x f", "Exit code 1\n0"));
    let ev = events(&p, "ge");
    assert_eq!(journal_errors(&p, "ge"), 0, "{ev:?}");
    assert_eq!(ev.len(), 4, "{ev:?}");
    assert!(
        ev.iter()
            .all(|e| e["ev"] == "cmd" && e["exe"] == "grep" && e["ok"] == true),
        "{ev:?}"
    );
    assert_eq!(server_asks(&p), 0, "{}", p.log());
}

/// M7.1 §4.6 п. 1: ожидаемый код — только у простой команды из списка, с кодом 1 и без stderr.
/// Конвейер `grep x f | wc -l` с кодом 1, `grep x nofile` с кодом 2 и `cmp` с кодом 1 и сообщением
/// `cmp:` — ошибки, как прежде (событие `error`, запрос к серверу); `diff a b` с кодом 1 и
/// разницей в stdout — не ошибка.
#[test]
fn expected_exit_code_only_simple_command() {
    let _g = serial();
    let p = Proj::new("exit1-simple", DEAD, "zam_x");
    for (session, command, error) in [
        ("pipe", "grep x f | wc -l", "Exit code 1"),
        (
            "code2",
            "grep x nofile",
            "Exit code 2\ngrep: nofile: No such file or directory",
        ),
        (
            "cmp",
            "cmp a b",
            "Exit code 1\ncmp: EOF on a after byte 3, line 1",
        ),
    ] {
        let asks = server_asks(&p);
        let _ = fail_dead(&p, session, command, error);
        assert_eq!(journal_errors(&p, session), 1, "{command}");
        assert_eq!(server_asks(&p), asks + 1, "{command}: {}", p.log());
    }
    let asks = server_asks(&p);
    empty(&fail_dead(
        &p,
        "diff",
        "diff a b",
        "Exit code 1\n1c1\n< a\n---\n> b",
    ));
    assert_eq!(journal_errors(&p, "diff"), 0, "{:?}", events(&p, "diff"));
    assert_eq!(server_asks(&p), asks, "diff: {}", p.log());
}

/// M7.1 §4.6 п. 2: сбой, который повтор не исправит, — строка класса «не повторяй», построенная
/// локально: сервер недоступен (`DEAD`), а строка есть. Запрос к серверу — как у любой ошибки
/// (решение координатора). Раз за сессию на класс и отпечаток: та же ошибка снова — тишина,
/// другой отпечаток того же класса и другая сессия — строка снова. Ошибка в журнале — как обычно.
#[test]
fn dont_repeat_line_once_per_class() {
    let _g = serial();
    let p = Proj::new("dont-repeat", DEAD, "zam_x");
    let line = |session: &str, error: &str| -> String {
        let o = fail_dead(&p, session, "gh api user", error);
        if ok(&o).trim().is_empty() {
            String::new()
        } else {
            context(&o, "PostToolUseFailure")
        }
    };
    let auth = "Exit code 1\nHTTP 401 invalid_grant";
    assert_eq!(line("dr", auth), AUTH_LINE);
    assert_eq!(line("dr", auth), "", "раз за сессию на класс и отпечаток");
    assert_eq!(journal_errors(&p, "dr"), 2);
    let disk = "Exit code 101\nerror: failed to write target/debug/deps/x.rlib: No space left on \
                device (os error 28)";
    assert_eq!(line("dr", disk), NO_SPACE_LINE);
    assert_eq!(
        line(
            "dr",
            "Exit code 22\ncurl: (22) The requested URL returned error: 401"
        ),
        AUTH_LINE,
        "другой отпечаток того же класса"
    );
    assert_eq!(line("dr-2", auth), AUTH_LINE, "другая сессия");
    assert_eq!(server_asks(&p), 5, "запрос — на каждую ошибку: {}", p.log());
    // тест-раннер (M-4 ревью): код HTTP в выводе тестов — текст проверки, строки класса нет
    empty(&fail_dead(
        &p,
        "dr",
        "cd api && cargo test -p orders",
        "Exit code 101\nthread 'create' panicked at tests/api.rs:9:5:\nassertion `left == right` \
         failed\n  left: \"400 Bad Request\"\n right: \"201 Created\"",
    ));
}

/// Решение координатора к M7.1 §4.6 п. 2: на «HTTP 401 invalid_grant» хук спрашивает сервер, как
/// на любую ошибку, — связанная ловушка из памяти приходит, а строка класса идёт за ней.
#[test]
fn dont_repeat_line_after_server_hint() {
    let _g = serial();
    let (url, tok) = start("dont-repeat-srv");
    let p = Proj::new("dont-repeat-srv", &url, &tok);
    let id = p.insight(
        "OAuth: invalid_grant — refresh-токен отозван",
        "failure",
        "global",
        &["error_regex:invalid_grant"],
    );
    let ev = bash_fail(
        &p,
        "ds",
        "gh api user",
        "Exit code 1\nHTTP 401 invalid_grant",
    );
    let c = context(&p.hook("post-tool", &ev), "PostToolUseFailure");
    let hint = format!(
        "ZeroAIMemory: эта ошибка уже разбиралась: OAuth: invalid_grant — refresh-токен отозван \
         [failure·hyp] i:{id}"
    );
    assert!(c.starts_with(&hint), "подсказка сервера — первой: {c}");
    assert!(
        c.ends_with(&format!("\n{AUTH_LINE}")),
        "строка класса — за ней: {c}"
    );
    assert_eq!(c.matches(AUTH_LINE).count(), 1, "{c}");
    // повтор: подсказка сервера — снова, строка класса — нет (раз на класс и отпечаток)
    let c = context(&p.hook("post-tool", &ev), "PostToolUseFailure");
    assert!(c.starts_with(&hint) && !c.contains(AUTH_LINE), "{c}");
}

/// M7.1 §4.6 п. 3: в запрос `/recall(post_tool)` — имена каталогов из команды `path_words`:
/// каталоги путей с разделителем (последний сегмент — только если это каталог: `web/e2e`, но не
/// `f.txt`) и существующие каталоги без разделителя (`src`), после маскировки секретов: значение
/// `--password=…` не уходит.
#[test]
fn post_tool_sends_path_words() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"text":"","items":[]}"#, Duration::ZERO);
    let p = Proj::new("path-words", &url, "zam_x");
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    std::fs::create_dir_all(p.repo.join("web").join("e2e")).unwrap();
    let pass = ["--password=Qwe", "/rty", "123"].concat();
    let ev = bash_fail(
        &p,
        "pw",
        &format!("ls web/ web/e2e src {pass} && cat out/dir/f.txt"),
        "Exit code 2\nls: cannot access 'web/e2e': No such file or directory",
    );
    let _ = p.hook_content(&url, "post-tool", "claude", ev.to_string().as_bytes());
    let seen = seen.lock().unwrap();
    let body = &seen
        .iter()
        .find(|(m, path, _)| m == "POST" && path.ends_with("/recall"))
        .unwrap_or_else(|| panic!("нет запроса /recall: {seen:?}"))
        .2;
    assert_eq!(
        body["path_words"],
        json!(["web", "e2e", "src", "out", "dir"]),
        "{body}"
    );
}

/// Цена `path_words` (финальное ревью M7.1, I-4): команда 400 КБ (heredoc, около 50 000 слов) —
/// хук `post-tool` укладывается в бюджет §10.3 (первые 16 КиБ команды, `is_dir` — не больше 64
/// раз); каталоги начала команды уходят как прежде.
#[test]
fn post_tool_long_command_within_budget() {
    let _g = serial();
    let (url, seen) = common::stub(200, r#"{"text":"","items":[]}"#, Duration::ZERO);
    let p = Proj::new("path-words-long", &url, "zam_x");
    std::fs::create_dir_all(p.repo.join("src")).unwrap();
    let mut cmd = String::from("ls src web/e2e/ && python3 - <<'EOF'\n");
    while cmd.len() < 400 * 1024 {
        cmd.push_str("alpha beta gamma delta epsilon zeta eta theta iota kappa\n");
    }
    cmd.push_str("EOF");
    let ev = bash_fail(
        &p,
        "long",
        &cmd,
        "Exit code 1\nNameError: name 'alpha' is not defined",
    );
    let stdin = ev.to_string();
    let (_, inner) = p.hook_best(&url, "post-tool", "claude", stdin.as_bytes());
    // 0.0.37-m9.1.1: тест-раннер, тривиальная ошибка и ожидаемый код выхода разбирали всю
    // команду — 307 мс в отладочной сборке, 404–421 мс на раннере CI Windows
    // (i:01M941RB12EZSR70YSW2M9B53N); теперь только начало, как `path_words`
    eprintln!(
        "ZAM_TIMING post-tool на команде {} байт: {inner:?}",
        cmd.len()
    );
    assert!(
        inner <= max_inner("post-tool"),
        "post-tool на команде {} байт: {inner:?}",
        cmd.len()
    );
    seen.lock().unwrap().clear();
    let _ = p.hook_content(&url, "post-tool", "claude", stdin.as_bytes());
    let seen = seen.lock().unwrap();
    let body = &seen
        .iter()
        .find(|(m, path, _)| m == "POST" && path.ends_with("/recall"))
        .unwrap_or_else(|| panic!("нет запроса /recall: {seen:?}"))
        .2;
    assert_eq!(body["path_words"], json!(["src", "web", "e2e"]), "{body}");
}

// ---------- M7.5 §8.9 п. 3: свежесть кэша триггеров ----------

/// `fetched_at` кэша триггеров проекта.
fn fetched_at(p: &Proj) -> String {
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(p.cache().join("triggers.json")).unwrap())
            .unwrap();
    v["fetched_at"].as_str().unwrap_or_default().to_string()
}

/// Кэш триггеров ([`write_cache`]) с `fetched_at` = `at`.
fn write_cache_at(p: &Proj, server: &str, at: &str) {
    write_cache(p, server);
    let path = p.cache().join("triggers.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["fetched_at"] = json!(at);
    std::fs::write(&path, v.to_string()).unwrap();
}

/// Сейчас, RFC 3339 UTC.
fn now_rfc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    zam_core::time::rfc3339_from_secs(secs as i64)
}

/// Заглушка сервера: `GET /triggers` — 304 через `delay` (кэш прежний), `/recall` — тишина.
fn triggers_stub(delay: Duration) -> (String, common::Seen) {
    common::stub_body(std::sync::Arc::new(
        move |_: &str, p: &str, _: usize, _: &Value| {
            if p.starts_with("/api/v1/triggers") {
                (304, String::new(), delay)
            } else if p == "/api/v1/recall" {
                (200, r#"{"text":"","items":[]}"#.to_string(), Duration::ZERO)
            } else {
                (200, "{}".to_string(), Duration::ZERO)
            }
        },
    ))
}

fn triggers_requests(seen: &common::Seen) -> usize {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "GET" && p.starts_with("/api/v1/triggers"))
        .count()
}

/// M7.5 §8.9 п. 3: кэш триггеров старше 5 минут (или помеченный устаревшим) хук `prompt` сверяет
/// условным `GET /triggers` параллельно своему запросу: 304 — состав прежний, `fetched_at`
/// свежий; сервер не успел — хук в своём бюджете, кэш прежний; `pre_tool` выключен — сверки нет.
#[test]
fn prompt_refreshes_stale_triggers() {
    let _g = serial();
    let (url, seen) = triggers_stub(Duration::ZERO);
    let p = Proj::new("prompt-stale", &url, "zam_x");
    write_cache(&p, &url);
    let pr = p.ev(
        "UserPromptSubmit",
        "ps-1",
        json!({"prompt": "почему квазар светит"}),
    );
    ok(&p
        .hook_content(&url, "prompt", "claude", pr.to_string().as_bytes())
        .0);
    assert_eq!(triggers_requests(&seen), 1, "{:?}", seen.lock().unwrap());
    let at = zam_core::time::unix_secs(&fetched_at(&p)).unwrap();
    assert!(
        zam_core::time::unix_secs(&now_rfc()).unwrap() - at < 120,
        "{}",
        fetched_at(&p)
    );
    // пометка после записи (`fetched_at` — начало эпохи) — тоже повод
    write_cache_at(&p, &url, "1970-01-01T00:00:00Z");
    ok(&p
        .hook_content(&url, "prompt", "claude", pr.to_string().as_bytes())
        .0);
    assert_eq!(triggers_requests(&seen), 2);
    let c: Value =
        serde_json::from_str(&std::fs::read_to_string(p.cache().join("triggers.json")).unwrap())
            .unwrap();
    assert_eq!(
        c["triggers"].as_array().unwrap().len(),
        3,
        "304 — состав прежний: {c}"
    );
    // медленный сервер: хук не дольше своего бюджета, кэш прежний
    let (slow, seen2) = triggers_stub(Duration::from_secs(2));
    let q = Proj::new("prompt-stale-slow", &slow, "zam_x");
    write_cache(&q, &slow);
    let qr = q.ev(
        "UserPromptSubmit",
        "ps-2",
        json!({"prompt": "почему квазар светит"}),
    );
    let (o, d) = q.hook_best(&slow, "prompt", "claude", qr.to_string().as_bytes());
    ok(&o);
    assert!(d <= max_inner("prompt"), "{d:?}");
    assert!(triggers_requests(&seen2) >= 1);
    assert_eq!(fetched_at(&q), "2026-10-27T00:00:00Z");
    // `pre_tool` выключен — кэш не нужен, сверки нет
    let (url3, seen3) = triggers_stub(Duration::ZERO);
    let r = Proj::new("prompt-stale-off", &url3, "zam_x");
    write_cache(&r, &url3);
    project_hooks(&r, "pre_tool = false");
    let rr = r.ev(
        "UserPromptSubmit",
        "ps-3",
        json!({"prompt": "почему квазар светит"}),
    );
    ok(&r
        .hook_content(&url3, "prompt", "claude", rr.to_string().as_bytes())
        .0);
    assert_eq!(triggers_requests(&seen3), 0);
    assert!(
        seen3
            .lock()
            .unwrap()
            .iter()
            .any(|(m, p, _)| m == "POST" && p == "/api/v1/recall")
    );
}

/// M7.5 §8.9 п. 3: свежий кэш (моложе 5 минут) — `prompt` без запроса `/triggers`, только свой
/// `/recall`; бюджет `prompt` прежний.
#[test]
fn prompt_fresh_triggers_no_request() {
    let _g = serial();
    let (url, seen) = triggers_stub(Duration::ZERO);
    let p = Proj::new("prompt-fresh", &url, "zam_x");
    write_cache_at(&p, &url, &now_rfc());
    let pr = p.ev(
        "UserPromptSubmit",
        "pf-1",
        json!({"prompt": "почему квазар светит"}),
    );
    let (o, d) = p.hook_best(&url, "prompt", "claude", pr.to_string().as_bytes());
    ok(&o);
    assert!(d <= max_inner("prompt"), "{d:?}");
    assert_eq!(triggers_requests(&seen), 0, "{:?}", seen.lock().unwrap());
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|(m, p, _)| m == "POST" && p == "/api/v1/recall")
    );
}

/// M7.5 §8.9 п. 3: `zam log insight` с триггерами, `zam insight triggers` и `zam insight supersede`
/// помечают кэш триггеров устаревшим (`fetched_at` — начало эпохи); без триггеров — нет; следующий
/// `prompt` приносит новый триггер в кэш, и `pre-tool` его видит без `session-start`.
#[test]
fn insight_with_triggers_marks_cache_stale() {
    let _g = serial();
    let (url, tok) = start("insight-stale");
    let p = Proj::new("insight-stale", &url, &tok);
    let ss = p.ev("SessionStart", "is-1", json!({"source": "startup"}));
    p.hook("session-start", &ss);
    let fresh = fetched_at(&p);
    assert_ne!(fresh, "1970-01-01T00:00:00Z");
    p.insight("Без триггеров", "gotcha", "solution", &[]);
    assert_eq!(fetched_at(&p), fresh, "без триггеров — без пометки");
    let id = p.insight(
        "Скрипты — только LF",
        "gotcha",
        "solution",
        &["file_glob:**/*.sh"],
    );
    assert_eq!(fetched_at(&p), "1970-01-01T00:00:00Z");
    // `prompt` сверяет кэш: новый триггер — в кэше, `pre-tool` подсказывает
    let pr = p.ev(
        "UserPromptSubmit",
        "is-1",
        json!({"prompt": "что дальше по плану"}),
    );
    p.hook("prompt", &pr);
    assert_ne!(fetched_at(&p), "1970-01-01T00:00:00Z");
    let c = context(
        &p.hook("pre-tool", &write_ev(&p, "is-1", "x/deploy.sh")),
        "PreToolUse",
    );
    assert!(c.contains(&format!("i:{id}")), "{c}");
    // `insight triggers` и `supersede` — тоже пометка
    write_cache_at(&p, &url, &now_rfc());
    ok(&p.zam(&["insight", "triggers", &id, "--clear"], b""));
    assert_eq!(fetched_at(&p), "1970-01-01T00:00:00Z");
    write_cache_at(&p, &url, &now_rfc());
    ok(&p.zam(
        &["insight", "supersede", &id, "--title", "LF в скриптах"],
        "Уточнено.\n".as_bytes(),
    ));
    assert_eq!(fetched_at(&p), "1970-01-01T00:00:00Z");
}

// ---- M8 (волна 1): Kimi Code (`--agent kimi`) ----

/// Хук Kimi Code со щедрым бюджетом и сроком снимка; `kimi_home` — `KIMI_CODE_HOME` (тестовый
/// каталог, не настоящий `~/.kimi-code`).
fn hook_kimi(p: &Proj, kind: &str, ev: &Value, kimi_home: &std::path::Path) -> Output {
    p.cmd(&p.url)
        .env("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS)
        .env("ZAM_TEST_SNAPSHOT_MS", "5000")
        .env("ZAM_TEST_SNAPSHOT_PUT_MS", "10000")
        .env(zam_core::KIMI_HOME_ENV, kimi_home)
        .args(["hook", kind, "--agent", "kimi"])
        .write_stdin(ev.to_string().into_bytes())
        .output()
        .unwrap()
}

/// Вход хука Kimi Code 2.7.3: общие поля (`session_title`, без `transcript_path`) и поля события.
fn kimi_ev(cwd: &std::path::Path, event: &str, session: &str, extra: Value) -> Value {
    let mut v = json!({
        "hook_event_name": event,
        "session_id": session,
        "cwd": cwd,
        "session_title": "Проба",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

/// Статус `GET /sessions/{id}`.
fn session_status(p: &Proj, id: &str) -> u16 {
    http()
        .get(&format!("{}/api/v1/sessions/{id}", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .call()
        .unwrap()
        .status()
        .as_u16()
}

/// M8: хуки Kimi общие для всех проектов пользователя — в проекте без памяти (нет
/// `.zeroaimemory/` и `solution.toml` вверх от `cwd`) каждый хук молчит с кодом 0, без сети
/// (сессии на сервере нет) и без файлов в проекте; тот же `session-start` в проекте с памятью
/// регистрирует сессию агента `kimi-code`.
#[test]
fn kimi_hooks_silent_in_project_without_memory() {
    let _g = serial();
    let (url, tok) = start("kimi-bare");
    let p = Proj::new("kimi-bare", &url, &tok);
    let base = p.repo.parent().unwrap().to_path_buf();
    let bare = base.join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::write(bare.join(".git"), "gitdir: ./none\n").unwrap();
    let kimi = base.join("kimi");
    let s = "session_bare";
    let ev = |e: &str, extra: Value| kimi_ev(&bare, e, s, extra);
    let cases = [
        (
            "session-start",
            ev("SessionStart", json!({"source": "startup", "model": "k3"})),
        ),
        (
            "prompt",
            ev(
                "UserPromptSubmit",
                json!({"prompt": [{"type": "text", "text": "Почини деплой"}], "is_steer": false}),
            ),
        ),
        (
            "pre-tool",
            ev(
                "PreToolUse",
                json!({"tool_name": "Write", "tool_input": {"path": "deploy.sh", "content": "x"},
                       "tool_call_id": "t1"}),
            ),
        ),
        (
            "post-tool",
            ev(
                "PostToolUse",
                json!({"tool_name": "Read", "tool_input": {"path": "deploy.sh"},
                       "tool_call_id": "t2", "tool_output": "x"}),
            ),
        ),
        (
            "post-tool",
            ev(
                "PostToolUseFailure",
                json!({"tool_name": "Bash", "tool_input": {"command": "./deploy.sh"},
                       "error": {"message": "bad interpreter"}}),
            ),
        ),
        (
            "subagent-start",
            ev(
                "SubagentStart",
                json!({"agent_id": "agent-1", "agent_type": "coder"}),
            ),
        ),
        (
            "checkpoint",
            ev(
                "Stop",
                json!({"turn_id": "0", "step": 1, "stop_hook_active": false}),
            ),
        ),
        ("checkpoint", ev("SessionEnd", json!({"reason": "exit"}))),
    ];
    for (kind, e) in &cases {
        let o = hook_kimi(&p, kind, e, &kimi);
        assert_eq!(o.status.code(), Some(0), "{kind}");
        assert!(o.stdout.is_empty(), "{kind}: {}", out(&o));
    }
    let names: Vec<String> = std::fs::read_dir(&bare)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [".git"], "в проекте без памяти хук ничего не пишет");
    assert_eq!(
        session_status(&p, s),
        404,
        "без сети: сессии на сервере нет"
    );
    assert!(!kimi.exists());
    // проект с памятью — сессия зарегистрирована агентом kimi-code
    let o = hook_kimi(
        &p,
        "session-start",
        &kimi_ev(&p.repo, "SessionStart", s, json!({"source": "startup"})),
        &kimi,
    );
    assert_eq!(
        ok(&o),
        "",
        "у Kimi ответ SessionStart не читается — вывод ушёл в очередь"
    );
    assert_eq!(p.session(s)["agent"], "kimi-code");
}

/// M8: у Kimi текст хука доходит до модели только на `UserPromptSubmit`: дайджест старта,
/// подсказка `pre-tool` (триггер `file_glob`, путь — `tool_input.path`) и подсказка к ошибке
/// (`PostToolUseFailure` с объектом ошибки Kimi) — не на stdout своих хуков, а первым текстом
/// следующего `prompt` (простой текст, не JSON; дайджест — первым), без повтора во втором;
/// учёт локального вывода `pre-tool` — при выдаче; напоминание `Stop` — блок Kimi
/// (`permissionDecision: deny`). M8.10 §4.1: строка `pre-tool` о записи, уже выданной дайджестом
/// (`i:` ловушки LF), не повторяется; §4.2: подсказка к ошибке просится с `defer`, её
/// подтверждение уходит с запросом `prompt` и снимается ответом сервера.
#[test]
fn kimi_deferred_output_comes_with_next_prompt() {
    let _g = serial();
    let (url, tok) = start("kimi-defer");
    let p = Proj::new("kimi-defer", &url, &tok);
    let kimi = p.repo.parent().unwrap().join("kimi");
    let lf = p.insight(
        "Скрипты — только LF",
        "gotcha",
        "solution",
        &["file_glob:**/*.sh"],
    );
    // не ловушки — не в дайджесте: их строки приходят из очереди
    let dep = p.insight(
        "deploy.sh — только через make",
        "discovery",
        "solution",
        &["file_glob:deploy.sh"],
    );
    let crlf = p.insight(
        "CRLF в shebang",
        "discovery",
        "global",
        &["error_regex:bad interpreter"],
    );
    let s = "session_kd";
    let ev = |e: &str, extra: Value| kimi_ev(&p.repo, e, s, extra);
    let defer = || p.session_file("defer", s, ".json");
    let start_ev = ev(
        "SessionStart",
        json!({"source": "startup", "model": "k3", "profile": "agent"}),
    );
    let o = until_hook_done(
        &p,
        "kimi: session-start",
        &[TRIGGERS_NET, TRIGGERS_DEADLINE],
        || hook_kimi(&p, "session-start", &start_ev, &kimi),
        || defer().is_some() && p.cache().join("triggers.json").is_file(),
    );
    assert_eq!(ok(&o), "", "вывод SessionStart — в очереди сессии");
    let o = hook_kimi(
        &p,
        "pre-tool",
        &ev(
            "PreToolUse",
            json!({"tool_name": "Write", "tool_call_id": "t1",
                   "tool_input": {"path": "deploy.sh", "content": "#!/bin/sh\n"}}),
        ),
        &kimi,
    );
    assert_eq!(ok(&o), "", "PreToolUse Kimi берёт только блок");
    assert!(
        p.session_file("tokens", s, ".jsonl").is_none(),
        "учёт pre-tool — при выдаче, не при записи в очередь"
    );
    let o = hook_kimi(
        &p,
        "post-tool",
        &ev(
            "PostToolUseFailure",
            json!({"tool_name": "Bash", "tool_call_id": "t2",
                   "tool_input": {"command": "./deploy.sh"},
                   "error": {"name": "ToolError", "message": "/bin/sh^M: bad interpreter"}}),
        ),
        &kimi,
    );
    assert_eq!(ok(&o), "", "PostToolUse* у Kimi — без ответа");
    let prompt = |text: &str| {
        ev(
            "UserPromptSubmit",
            json!({"prompt": [{"type": "text", "text": text}], "is_steer": false}),
        )
    };
    let o = hook_kimi(&p, "prompt", &prompt("Почини деплой"), &kimi);
    let text = ok(&o);
    assert!(
        serde_json::from_str::<Value>(text.trim()).is_err(),
        "простой текст: {text}"
    );
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("нет «{needle}»: {text}"))
    };
    let digest = at(&format!("Скрипты — только LF [gotcha·hyp] i:{lf}"));
    let pre = at(&format!(
        "для deploy.sh: deploy.sh — только через make [discovery·hyp] i:{dep}"
    ));
    let err = at(&format!(
        "эта ошибка уже разбиралась: CRLF в shebang [discovery·hyp] i:{crlf}"
    ));
    assert!(
        digest < pre && pre < err,
        "порядок: дайджест, pre-tool, ошибка: {text}"
    );
    // M8.10 §4.1: ловушка LF уже выдана дайджестом — строка триггера о ней не повторяется
    assert!(!text.contains("для **/*.sh:"), "{text}");
    assert_eq!(text.matches(&format!("i:{lf}")).count(), 1, "{text}");
    assert!(defer().is_none(), "выданное снято с очереди");
    // M8.10 §4.2: подтверждение показа ушло с этим же запросом и снято ответом сервера
    assert!(
        p.session_file("defer-ack", s, ".json").is_none(),
        "{}",
        p.log()
    );
    let t = p.session(s)["tokens"].clone();
    assert_eq!(t["pre_tool"]["calls"], 1, "учёт pre-tool — по выдаче: {t}");
    let o = hook_kimi(&p, "prompt", &prompt("Ещё раз"), &kimi);
    let again = ok(&o);
    assert!(
        !again.contains("для **/*.sh:") && !again.contains(&format!("[gotcha·hyp] i:{lf}")),
        "без повтора: {again}"
    );
    // Stop: правки были, в память не писали — блок Kimi с причиной
    let o = hook_kimi(
        &p,
        "checkpoint",
        &ev(
            "Stop",
            json!({"turn_id": "1", "step": 3, "first_step_of_turn": false,
                   "finish_reason": "end_turn", "usage": {}, "stop_hook_active": false}),
        ),
        &kimi,
    );
    let v: Value = serde_json::from_str(ok(&o).trim()).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{v}");
    assert!(
        v["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("в этой сессии были правки"),
        "{v}"
    );
}

/// M8: снимок сессии Kimi — `transcript_path` во входе нет: журнал по индексу
/// `session_index.jsonl` в `KIMI_CODE_HOME`; `SessionEnd` кладёт на сервер снимок `agent: kimi`
/// с запросом, файлом и командой пробной сессии.
#[test]
fn kimi_snapshot_from_wire_by_session_index() {
    let _g = serial();
    let (url, tok) = start("kimi-snap");
    let p = Proj::new("kimi-snap", &url, &tok);
    let kimi = p.repo.parent().unwrap().join("kimi");
    let s = "session_ks";
    let dir = kimi.join("sessions/wd_proj_000000000000").join(s);
    std::fs::create_dir_all(dir.join("agents/main")).unwrap();
    let root = serde_json::to_string(&p.repo.to_string_lossy()).unwrap();
    let fixture = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/transcripts/kimi-2.7.3-session.jsonl"),
    )
    .unwrap()
    .replace("@ROOT@", &root[1..root.len() - 1]);
    std::fs::write(dir.join("agents/main/wire.jsonl"), fixture).unwrap();
    let index = [
        json!({"sessionId": "session_other", "sessionDir": kimi.join("sessions/wd_x/session_other"),
               "workDir": "/x"}),
        json!({"sessionId": s, "sessionDir": dir, "workDir": p.repo}),
    ]
    .map(|v| format!("{v}\n"))
    .concat();
    std::fs::write(kimi.join("session_index.jsonl"), index).unwrap();
    let ev = |e: &str, extra: Value| kimi_ev(&p.repo, e, s, extra);
    until_hook_done(
        &p,
        "kimi: session-start",
        &[TRIGGERS_NET, TRIGGERS_DEADLINE],
        || {
            hook_kimi(
                &p,
                "session-start",
                &ev("SessionStart", json!({"source": "startup"})),
                &kimi,
            )
        },
        || session_status(&p, s) == 200,
    );
    let o = hook_kimi(
        &p,
        "checkpoint",
        &ev("SessionEnd", json!({"reason": "exit"})),
        &kimi,
    );
    assert_eq!(ok(&o), "");
    let r = http()
        .get(&format!("{}/api/v1/sessions/{s}/snapshot", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .call()
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "hooks.log: {}", p.log());
    let v: Value = serde_json::from_str(&r.into_body().read_to_string().unwrap()).unwrap();
    assert_eq!(v["agent"], "kimi", "{v}");
    assert_eq!(v["trigger"], "session_end", "{v}");
    assert!(
        v["data"]["prompts"][0]
            .as_str()
            .unwrap()
            .starts_with("Работай только в текущем каталоге."),
        "{v}"
    );
    assert_eq!(v["data"]["files"], json!(["hello.txt"]), "{v}");
    assert_eq!(v["data"]["commands"][0]["cmd"], "ls -la", "{v}");
}

// M8.4 §3: локальный препроцессинг запроса — `deep`, промпт до 16 КиБ, ожидание по `budget_ms`,
// срок хука запроса у агента.

/// Справка препроцессинга заглушки ([`preprocess_stub`]).
const BRIEF: &str =
    "ZeroAIMemory: к запросу — локальный препроцессинг (1 шаг, 1 источник, выбрано 1).";
/// Обычная подсказка заглушки к запросу без `deep`.
const HINT: &str = "ZeroAIMemory: подсказка.";
/// Начало строки дайджеста «срок хука запроса у агента старый» (`agent_timeout::STALE_LINE`).
const STALE: &str = "ZeroAIMemory: препроцессинг включён, но срок хука запроса у агента старый";

/// Заглушка сервера с препроцессингом: `/recall(session_start)` — дайджест «Дайджест.» и
/// `hooks.preprocess {on, budget_ms}`; `/recall(prompt)` через `delay` — справка [`BRIEF`] (с
/// `deep`) или обычная подсказка [`HINT`]; прочее — `{}`.
fn preprocess_stub(on: bool, budget_ms: u64, delay: Duration) -> (String, common::Seen) {
    preprocess_stub_digest(on, budget_ms, delay, "Дайджест.".into())
}

/// [`preprocess_stub`] с дайджестом старта `digest` (сервер его не укладывает в
/// `output_limit`).
fn preprocess_stub_digest(
    on: bool,
    budget_ms: u64,
    delay: Duration,
    digest: String,
) -> (String, common::Seen) {
    common::stub_body(std::sync::Arc::new(
        move |_: &str, p: &str, _: usize, b: &Value| {
            if p != "/api/v1/recall" {
                return (200, "{}".to_string(), Duration::ZERO);
            }
            if b["event"] == "session_start" {
                let v = json!({"text": digest, "items": [],
                    "hooks": {"preprocess": {"on": on, "budget_ms": budget_ms}}});
                return (200, v.to_string(), Duration::ZERO);
            }
            let v = if b["deep"] == true {
                json!({"text": BRIEF, "items": [], "preprocess": {"outcome": "ok", "steps": 1,
                    "sources": 1, "selected": 1, "model_ms": 10, "model_tokens": 100}})
            } else {
                json!({"text": HINT, "items": []})
            };
            (200, v.to_string(), delay)
        },
    ))
}

/// Хук запроса Claude Code в `.claude/settings.json` проекта со сроком `timeout` с (как пишет
/// `zam init`); `None` — без срока.
fn claude_prompt_timeout(p: &Proj, timeout: Option<u32>) {
    let mut h = json!({"type": "command", "command": "zam", "args": ["hook", "prompt"]});
    if let Some(t) = timeout {
        h["timeout"] = json!(t);
    }
    let s = json!({"hooks": {"UserPromptSubmit": [{"hooks": [h]}]}});
    std::fs::create_dir_all(p.repo.join(".claude")).unwrap();
    std::fs::write(p.repo.join(".claude/settings.json"), s.to_string()).unwrap();
}

/// `hooks.json` с `hooks.preprocess {on, budget_ms}`, как после `session-start`; `None` — без поля
/// (кэш старого сервера).
fn write_preprocess(p: &Proj, server: &str, pre: Option<(bool, u64)>) {
    let mut c = json!({"fetched_at": now_rfc(), "server": server, "hooks": {}});
    if let Some((on, budget_ms)) = pre {
        c["preprocess"] = json!({"on": on, "budget_ms": budget_ms});
    }
    std::fs::create_dir_all(p.cache()).unwrap();
    std::fs::write(p.cache().join("hooks.json"), c.to_string()).unwrap();
}

/// Тела `POST /recall {event: "prompt"}`, принятые заглушкой, по порядку.
fn prompt_bodies(seen: &common::Seen) -> Vec<Value> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|(m, p, b)| m == "POST" && p == "/api/v1/recall" && b["event"] == "prompt")
        .map(|(_, _, b)| b.clone())
        .collect()
}

/// Последнее тело `POST /recall {event: "prompt"}`.
fn last_prompt(seen: &common::Seen) -> Value {
    prompt_bodies(seen).pop().expect("нет /recall(prompt)")
}

/// M8.4 §3: `deep: true` и промпт до 16 КиБ — только при `hooks.preprocess.on` (кэш `hooks.json`)
/// и сроке хука запроса у агента 330 с; препроцессинг выключен или кэш старого сервера без поля —
/// прежний запрос (без `deep`, промпт до 2 КиБ); пересланное сообщение — без `/recall`.
#[test]
fn prompt_deep_only_with_preprocess_on() {
    let _g = serial();
    let (url, seen) = preprocess_stub(true, 5000, Duration::ZERO);
    let p = Proj::new("pre-deep", &url, "zam_x");
    claude_prompt_timeout(&p, Some(330));
    // ≈ 44 КиБ UTF-8
    let long = "почему квазар светит так ярко? ".repeat(800);
    let pr = p.ev("UserPromptSubmit", "pd-1", json!({"prompt": long}));
    let run = |ev: &Value| {
        p.hook_content(&url, "prompt", "claude", ev.to_string().as_bytes())
            .0
    };
    write_preprocess(&p, &url, Some((true, 5000)));
    assert_eq!(context(&run(&pr), "UserPromptSubmit"), BRIEF);
    let b = last_prompt(&seen);
    assert_eq!(b["deep"], true, "{b}");
    let sent = b["prompt"].as_str().unwrap();
    assert!(
        (16 * 1024 - 4..=16 * 1024).contains(&sent.len()),
        "{}",
        sent.len()
    );
    assert!(long.trim().starts_with(sent));
    // выключен; кэш старого сервера без `hooks.preprocess` — прежний запрос
    for pre in [Some((false, 5000)), None] {
        write_preprocess(&p, &url, pre);
        assert_eq!(context(&run(&pr), "UserPromptSubmit"), HINT, "{pre:?}");
        let b = last_prompt(&seen);
        assert!(b.get("deep").is_none(), "{pre:?}: {b}");
        assert!(b["prompt"].as_str().unwrap().len() <= 2048, "{pre:?}");
    }
    // пересланное сообщение (отчёт субагента) — без `/recall` и при включённом препроцессинге
    write_preprocess(&p, &url, Some((true, 5000)));
    let n = prompt_bodies(&seen).len();
    let relayed = p.ev(
        "UserPromptSubmit",
        "pd-1",
        json!({"prompt": "[Subagent hand-back] готово: квазар светит"}),
    );
    empty(&run(&relayed));
    assert_eq!(prompt_bodies(&seen).len(), n);
}

/// M8.4 §3: с препроцессингом хук ждёт ответ `budget_ms + 1500` мс от своего старта — справка
/// через 1,2 с приходит при бюджете хука 250 мс; сервер не уложился и в этот срок — тишина, хук
/// выходит по сроку; без препроцессинга ответ того же медленного сервера доходит в бюджете хука
/// (10 с).
#[test]
fn prompt_deep_waits_budget() {
    let _g = serial();
    let (url, _) = preprocess_stub(true, 1000, Duration::from_millis(1200));
    let p = Proj::new("pre-wait", &url, "zam_x");
    claude_prompt_timeout(&p, Some(330));
    write_preprocess(&p, &url, Some((true, 1000)));
    let pr = p.ev(
        "UserPromptSubmit",
        "pw-1",
        json!({"prompt": "почему квазар светит так ярко"}),
    );
    // бюджет продукта (без `ZAM_TEST_HOOK_BUDGET_MS`): ожидание справки — 2,5 с
    let (o, d) = p.hook_at(&url, "prompt", "claude", pr.to_string().as_bytes());
    assert_eq!(
        context(&o, "UserPromptSubmit"),
        BRIEF,
        "hooks.log: {}",
        p.log()
    );
    assert!(
        d >= Duration::from_millis(1200) && d < Duration::from_millis(3500),
        "{d:?}"
    );
    // ответ через 3,5 с — позже срока 2,5 с: тишина, выход по сроку
    let (slow, _) = preprocess_stub(true, 1000, Duration::from_millis(3500));
    let q = Proj::new("pre-wait-slow", &slow, "zam_x");
    claude_prompt_timeout(&q, Some(330));
    write_preprocess(&q, &slow, Some((true, 1000)));
    let qr = q.ev(
        "UserPromptSubmit",
        "pw-2",
        json!({"prompt": "почему квазар светит так ярко"}),
    );
    let (o, d) = q.hook_at(&slow, "prompt", "claude", qr.to_string().as_bytes());
    empty(&o);
    assert!(
        d >= Duration::from_millis(2400) && d < Duration::from_millis(3470),
        "{d:?}"
    );
    assert!(q.log().contains("recall(prompt):"), "{}", q.log());
    // без препроцессинга — бюджет хука по таблице (`PROMPT_HOOK_BUDGET_MS`, 10 000 мс: срок
    // агента 330 с его не ограничивает): тот же ответ через 3,5 с доходит
    write_preprocess(&q, &slow, Some((false, 1000)));
    let (o, d) = q.hook_at(&slow, "prompt", "claude", qr.to_string().as_bytes());
    assert_eq!(context(&o, "UserPromptSubmit"), HINT, "{}", q.log());
    assert!(
        d >= Duration::from_millis(3500) && d < Duration::from_millis(9000),
        "{d:?}"
    );
}

/// M8.4 §3: срок хука запроса у агента 2 с (хуки до `zam init` 0.0.25) при включённом
/// препроцессинге — `deep` не уходит (прежний запрос); `session-start` поднимает срок в файле
/// проекта (M8.9 T12), и дайджест старта начинается строкой «подняты» и строкой «старый в этой
/// сессии — действует со следующей»; хук без срока (умолчание Claude Code 30 с) — `deep`, хук
/// дописывает срок 330 (строка «подняты»); срок закреплён за сессией на её старте:
/// автоподъём и `zam init` посреди сессии не меняют её запросов, новая сессия — с `deep`, без
/// строки; сессия без закрепления — срок из файлов сейчас. Codex и Kimi Code — срок из своих
/// файлов (Kimi: строка — с первым запросом).
#[test]
fn prompt_old_agent_timeout_no_deep_and_digest_line() {
    let _g = serial();
    let (url, seen) = preprocess_stub(true, 5000, Duration::ZERO);
    let p = Proj::new("pre-old", &url, "zam_x");
    claude_prompt_timeout(&p, Some(2));
    let start = |agent: &str, q: &Proj, s: &str| {
        let ev = q.ev("SessionStart", s, json!({"source": "startup"}));
        q.hook_content(&url, "session-start", agent, ev.to_string().as_bytes())
            .0
    };
    let ask = |agent: &str, q: &Proj, s: &str| {
        let ev = q.ev(
            "UserPromptSubmit",
            s,
            json!({"prompt": "почему квазар светит так ярко"}),
        );
        let o = q
            .hook_content(&url, "prompt", agent, ev.to_string().as_bytes())
            .0;
        (context(&o, "UserPromptSubmit"), last_prompt(&seen))
    };
    // строка препроцессинга — после строки о сроках хуков (M8.9 T10: срок хука запроса 2 с ниже
    // «пола» клиента 330 с; T12: хук поднял его в файле проекта — со следующей сессии, без
    // совета `zam init`)
    let pre_stale = |c: &str| common::without_hooks_stale(c).starts_with(STALE);
    let c = context(&start("claude", &p, "po-1"), "SessionStart");
    let raised_first = |c: &str| {
        c.split_once('\n').is_some_and(|(l, _)| {
            common::is_raised_line(l, ".claude/settings.json", "claude-settings.json.")
        })
    };
    assert!(
        raised_first(&c)
            && pre_stale(&c)
            && c.contains("старый в этой сессии — новый срок уже в файлах агента")
            && !c.contains("`zam init`")
            && c.ends_with("\nДайджест."),
        "{c}"
    );
    let raised: Value = serde_json::from_str(
        &std::fs::read_to_string(p.repo.join(".claude/settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        raised["hooks"]["UserPromptSubmit"][0]["hooks"][0]["timeout"],
        330
    );
    let pin: Value = serde_json::from_str(
        &std::fs::read_to_string(p.session_file("hookto", "po-1", ".json").unwrap()).unwrap(),
    )
    .unwrap();
    // M8.7 §2.2: закреплены сроки всех хуков `zam` (здесь — только хук запроса), `timeout_ms` —
    // для прежнего клиента
    assert_eq!(
        pin,
        json!({"agent": "claude-code", "timeout_ms": 2000,
               "hooks": {"UserPromptSubmit:prompt": 2000}})
    );
    let (o, b) = ask("claude", &p, "po-1");
    assert_eq!(o, HINT);
    assert!(b.get("deep").is_none(), "{b}");
    assert!(b["prompt"].as_str().unwrap().len() <= 2048);
    assert!(
        p.log()
            .contains("препроцессинг: срок хука запроса у агента 2000 мс"),
        "{}",
        p.log()
    );
    // `zam init` посреди сессии: агент держит срок с её старта — запросы сессии без `deep`, и
    // после сжатия контекста (тот же процесс агента) тоже
    claude_prompt_timeout(&p, Some(330));
    assert!(ask("claude", &p, "po-1").1.get("deep").is_none());
    let ev = p.ev("SessionStart", "po-1", json!({"source": "compact"}));
    let o = p
        .hook_content(&url, "session-start", "claude", ev.to_string().as_bytes())
        .0;
    assert!(pre_stale(&context(&o, "SessionStart")));
    assert!(ask("claude", &p, "po-1").1.get("deep").is_none());
    // новая сессия — новый срок: без строки, с `deep`
    let c = context(&start("claude", &p, "po-2"), "SessionStart");
    assert_eq!(c, "Дайджест.");
    let (o, b) = ask("claude", &p, "po-2");
    assert_eq!(o, BRIEF);
    assert_eq!(b["deep"], true, "{b}");
    // сессия без закрепления (началась до обновления `zam`) — срок из файлов сейчас
    assert_eq!(ask("claude", &p, "po-3").1["deep"], true);
    // хук запроса без срока — умолчание Claude Code для `UserPromptSubmit` 30 с (M8.9 T12, раунд
    // правок 1, I3): ожидание справки вмещается — `deep` уходит, строки препроцессинга нет; 30 с
    // ниже «пола» 330 с — хук дописал срок 330 в файл проекта, строка «подняты», совета `zam
    // init` нет
    claude_prompt_timeout(&p, None);
    let c = context(&start("claude", &p, "po-4"), "SessionStart");
    assert!(
        raised_first(&c) && !c.contains(STALE) && !c.contains("`zam init`"),
        "{c}"
    );
    let raised: Value = serde_json::from_str(
        &std::fs::read_to_string(p.repo.join(".claude/settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        raised["hooks"]["UserPromptSubmit"][0]["hooks"][0]["timeout"],
        330
    );
    assert_eq!(ask("claude", &p, "po-4").1["deep"], true);
    // Codex: `.codex/hooks.json` корня проекта
    let q = Proj::new("pre-old-codex", &url, "zam_x");
    let codex = |t: u32| {
        let h = json!({"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command",
            "command": "zam hook prompt --agent codex", "timeout": t}]}]}});
        std::fs::create_dir_all(q.repo.join(".codex")).unwrap();
        std::fs::write(q.repo.join(".codex/hooks.json"), h.to_string()).unwrap();
    };
    codex(2);
    assert!(pre_stale(&context(
        &start("codex", &q, "pc-1"),
        "SessionStart"
    )));
    assert!(ask("codex", &q, "pc-1").1.get("deep").is_none());
    codex(330);
    assert_eq!(
        context(&start("codex", &q, "pc-2"), "SessionStart"),
        "Дайджест."
    );
    assert_eq!(ask("codex", &q, "pc-2").1["deep"], true);
    // Kimi Code: `[[hooks]]` пользовательского `config.toml`; дайджест — с первым запросом
    let k = Proj::new("pre-old-kimi", &url, "zam_x");
    let kimi = k.repo.parent().unwrap().join("kimi-home");
    std::fs::create_dir_all(&kimi).unwrap();
    let kimi_cfg = |t: u32| {
        let text = format!(
            "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"zam hook prompt --agent kimi\"\n\
             timeout = {t}\n"
        );
        std::fs::write(kimi.join("config.toml"), text).unwrap();
    };
    let kimi_round = |s: &str| {
        let ev = |e: &str, extra: Value| kimi_ev(&k.repo, e, s, extra);
        let st = ev("SessionStart", json!({"source": "startup"}));
        assert_eq!(ok(&hook_kimi(&k, "session-start", &st, &kimi)), "");
        let pr = ev(
            "UserPromptSubmit",
            json!({"prompt": [{"type": "text", "text": "почему квазар светит так ярко"}]}),
        );
        (ok(&hook_kimi(&k, "prompt", &pr, &kimi)), last_prompt(&seen))
    };
    kimi_cfg(2);
    let (o, b) = kimi_round("pk-1");
    assert!(
        pre_stale(&o) && o.contains("Дайджест.") && o.contains(HINT),
        "{o}"
    );
    assert!(b.get("deep").is_none(), "{b}");
    kimi_cfg(330);
    let (o, b) = kimi_round("pk-2");
    assert!(!o.contains(STALE) && o.contains(BRIEF), "{o}");
    assert_eq!(b["deep"], true, "{b}");
}

/// M8.4: место справки — `output_limit` запроса `deep` (сервер укладывает справку в него): у
/// Claude Code — весь канал (9000 символов); у Kimi Code — канал без отложенного вывода и
/// разделителя, отложенному (дайджест старта) — не больше 7500 − 4500 байт, а старт сессии с
/// препроцессингом в кэше просит сервер уложить дайджест ровно в 3000 байт: журнала изменений в
/// проекте нет — места строки буфера нет (M8.10 §17.3, §17.6в п. 3; рецензия T13а, Minor 1 —
/// равенство вместо диапазона).
#[test]
fn prompt_deep_room_in_output_limit() {
    let _g = serial();
    // дайджест, который сервер не уложил (≈ 5,3 КБ): у Kimi он больше места отложенного
    let digest: String = (1..=60)
        .map(|i| format!("- правило {i:02}: соблюдать порядок сборки и проверок\n"))
        .collect();
    assert!((3000..6000).contains(&digest.len()), "{}", digest.len());
    let (url, seen) = preprocess_stub_digest(true, 5000, Duration::ZERO, digest);
    let ask = json!({"prompt": "почему квазар светит так ярко"});
    // Claude Code: отложенного вывода нет — весь канал
    let p = Proj::new("pre-room", &url, "zam_x");
    claude_prompt_timeout(&p, Some(330));
    write_preprocess(&p, &url, Some((true, 5000)));
    let pr = p.ev("UserPromptSubmit", "pr-1", ask.clone());
    let o = p
        .hook_content(&url, "prompt", "claude", pr.to_string().as_bytes())
        .0;
    assert_eq!(context(&o, "UserPromptSubmit"), BRIEF);
    let b = last_prompt(&seen);
    assert_eq!(b["deep"], true, "{b}");
    assert_eq!(b["output_limit"], json!({"unit": "chars", "max": 9000}));
    // Kimi Code: препроцессинг в кэше прошлого старта, срок хука 330 с
    let k = Proj::new("pre-room-kimi", &url, "zam_x");
    let kimi = k.repo.parent().unwrap().join("kimi-home");
    std::fs::create_dir_all(&kimi).unwrap();
    std::fs::write(
        kimi.join("config.toml"),
        "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"zam hook prompt --agent kimi\"\n\
         timeout = 330\n",
    )
    .unwrap();
    write_preprocess(&k, &url, Some((true, 5000)));
    let ev = |e: &str, extra: Value| kimi_ev(&k.repo, e, "pr-k", extra);
    let st = ev("SessionStart", json!({"source": "startup"}));
    assert_eq!(ok(&hook_kimi(&k, "session-start", &st, &kimi)), "");
    let start = seen
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(m, p, b)| m == "POST" && p == "/api/v1/recall" && b["event"] == "session_start")
        .map(|(_, _, b)| b.clone())
        .unwrap();
    assert_eq!(start["output_limit"]["unit"], "bytes", "{start}");
    let note_room = 7500 - 4500 - start["output_limit"]["max"].as_u64().unwrap() as usize;
    assert_eq!(note_room, 0, "{start}");
    let text = json!([{"type": "text", "text": "почему квазар светит так ярко"}]);
    let pr = ev("UserPromptSubmit", json!({ "prompt": text }));
    let o = ok(&hook_kimi(&k, "prompt", &pr, &kimi));
    let b = last_prompt(&seen);
    assert_eq!(b["deep"], true, "{b}");
    let at = o
        .find(&format!("\n\n{BRIEF}"))
        .unwrap_or_else(|| panic!("{o}"));
    let pending = &o[..at];
    assert!(
        pending.starts_with("- правило 01") && pending.len() <= 3000,
        "{} байт: {pending}",
        pending.len()
    );
    assert_eq!(
        b["output_limit"],
        json!({"unit": "bytes", "max": 7500 - pending.len() - 2})
    );
}

// ---- M8.5: «Чистый контекст» ----

/// Запрос к API тестового сервера (`session` — `X-Zam-Session`): статус и тело.
fn api_call(
    p: &Proj,
    method: &str,
    path: &str,
    body: Value,
    session: Option<&str>,
) -> (u16, Value) {
    let url = format!("{}/api/v1{path}", p.url);
    let auth = format!("Bearer {}", p.token);
    let a = http();
    let rq = match method {
        "PUT" => a.put(&url),
        "PATCH" => a.patch(&url),
        _ => a.post(&url),
    };
    let mut rq = rq.header("Authorization", &auth);
    if let Some(s) = session {
        rq = rq.header("X-Zam-Session", s);
    }
    let r = rq
        .content_type("application/json")
        .send(body.to_string())
        .unwrap();
    let status = r.status().as_u16();
    let text = r.into_body().read_to_string().unwrap_or_default();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Решение `G` в реестре сервера (как после `zam init`).
fn register_solution(p: &Proj) {
    let (st, v) = api_call(
        p,
        "POST",
        "/solutions",
        json!({"agent_solution_id": G, "name": "Хуки"}),
        None,
    );
    assert!(st < 300, "{st}: {v}");
}

/// Прошлая сессия `old` решения: запись changelog её ревизией, снимок с запросом и файлом,
/// отметка конца (как после `/clear`); id записи.
fn past_session(p: &Proj) -> String {
    register_solution(p);
    let (st, v) = api_call(
        p,
        "POST",
        "/sessions",
        json!({"id": "old", "agent": "claude-code", "solution": G}),
        None,
    );
    assert!(st < 300, "{st}: {v}");
    let (st, v) = api_call(
        p,
        "POST",
        &format!("/spaces/{G}/entries"),
        json!({"kind": "changelog", "title": "Вход по токену", "data": {"kind": "feat"}}),
        Some("old"),
    );
    assert_eq!(st, 201, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let now = jiff::Timestamp::now().to_string();
    let (st, v) = api_call(
        p,
        "PUT",
        "/sessions/old/snapshot",
        json!({"taken_at": now, "trigger": "session_end", "agent": "claude",
               "status": "complete", "skipped": 0,
               "data": {"prompts": ["сделай вход по токену"], "files": ["src/auth.rs"]}}),
        Some("old"),
    );
    assert!(st < 300, "{st}: {v}");
    let (st, v) = api_call(p, "PATCH", "/sessions/old", json!({"ended": true}), None);
    assert!(st < 300, "{st}: {v}");
    id
}

/// M8.5 §3 п. 1: `SessionStart` новой сессии после `/clear` (Claude Code) и после сжатия
/// (`compact`, Codex) — раздел «Прошлая работа» в выводе хука: запрос прошлой сессии, её запись
/// и файл; после `resume` — без раздела.
#[test]
fn session_start_clear_and_compact_bring_past_work() {
    let _g = serial();
    let (url, tok) = start("fresh-start");
    let p = Proj::new("fresh-start", &url, &tok);
    let c = past_session(&p);
    for (agent, session, source) in [("claude", "new-c", "clear"), ("codex", "new-x", "compact")] {
        let (o, _) = p.hook_roomy(
            &p.url,
            "session-start",
            agent,
            &p.ev("SessionStart", session, json!({"source": source})),
        );
        let text = context(&o, "SessionStart");
        assert!(text.contains("### Прошлая работа"), "{agent}: {text}");
        assert!(
            text.contains("просили: «сделай вход по токену»"),
            "{agent}: {text}"
        );
        assert!(
            text.contains(&format!("c:{c} «Вход по токену»")),
            "{agent}: {text}"
        );
        assert!(text.contains("файлы: src/auth.rs"), "{agent}: {text}");
    }
    let (o, _) = p.hook_roomy(
        &p.url,
        "session-start",
        "claude",
        &p.ev("SessionStart", "new-c", json!({"source": "resume"})),
    );
    let out = ok(&o);
    assert!(!out.contains("Прошлая работа"), "{out}");
}

/// M8.5 §3 п. 1 (Kimi Code): `SessionStart` Kimi до модели не доходит — «Прошлая работа» приходит
/// первым текстом первого `prompt` новой сессии (отложенный вывод), а не на stdout старта.
#[test]
fn kimi_past_work_with_first_prompt() {
    let _g = serial();
    let (url, tok) = start("fresh-kimi");
    let p = Proj::new("fresh-kimi", &url, &tok);
    let c = past_session(&p);
    let kimi = p.repo.parent().unwrap().join("kimi");
    let s = "session_fresh";
    let defer = || p.session_file("defer", s, ".json");
    let start_ev = kimi_ev(&p.repo, "SessionStart", s, json!({"source": "startup"}));
    let o = until_hook_done(
        &p,
        "kimi: session-start",
        &[TRIGGERS_NET, TRIGGERS_DEADLINE],
        || hook_kimi(&p, "session-start", &start_ev, &kimi),
        || defer().is_some(),
    );
    assert_eq!(ok(&o), "", "вывод SessionStart — в очереди сессии");
    let o = hook_kimi(
        &p,
        "prompt",
        &kimi_ev(
            &p.repo,
            "UserPromptSubmit",
            s,
            json!({"prompt": [{"type": "text", "text": "Продолжай вход"}], "is_steer": false}),
        ),
        &kimi,
    );
    let text = ok(&o);
    assert!(text.contains("### Прошлая работа"), "{text}");
    assert!(text.contains(&format!("c:{c} «Вход по токену»")), "{text}");
    assert!(text.len() <= 7501, "{}", text.len());
}

/// M8.5 §3 п. 3: `PreCompact` Claude Code — простой текст (не JSON) — инструкция сводки:
/// основа и захваченная задача в работе с `next_step`; у Codex — пусто.
#[test]
fn precompact_instruction_for_claude_only() {
    let _g = serial();
    let (url, tok) = start("precompact");
    let p = Proj::new("precompact", &url, &tok);
    register_solution(&p);
    let s = "pc-1";
    let (st, v) = api_call(
        &p,
        "POST",
        "/sessions",
        json!({"id": s, "agent": "claude-code", "solution": G}),
        None,
    );
    assert!(st < 300, "{st}: {v}");
    let (st, v) = api_call(
        &p,
        "POST",
        &format!("/spaces/{G}/entries"),
        json!({"kind": "task", "title": "Сделать вход", "data": {"next_step": "дописать тест входа"}}),
        Some(s),
    );
    assert_eq!(st, 201, "{v}");
    let k = v["id"].as_str().unwrap().to_string();
    // в работу — правкой с `If-Match` ревизии 1
    let r = http()
        .patch(&format!("{}/api/v1/entries/{k}", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .header("X-Zam-Session", s)
        .header("If-Match", "1")
        .content_type("application/json")
        .send(json!({"status": "in_progress"}).to_string())
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let (st, v) = api_call(
        &p,
        "POST",
        &format!("/entries/{k}/claim"),
        json!({}),
        Some(s),
    );
    assert!(st < 300, "{st}: {v}");
    let ev = p.ev(
        "PreCompact",
        s,
        json!({"trigger": "auto", "custom_instructions": null}),
    );
    let (o, _) = p.hook_roomy(&p.url, "checkpoint", "claude", &ev);
    let text = ok(&o);
    assert!(
        serde_json::from_str::<Value>(text.trim()).is_err(),
        "простой текст: {text}"
    );
    assert!(
        text.starts_with("Сводка для продолжения работы — короткая"),
        "{text}"
    );
    // сервер до M8.7 — `next_step: «…»`, с `updated_at` (M8.7 §4.1) — свежий шаг с временем
    // `next_step (от HH:MM UTC): «…»`
    let task = text
        .lines()
        .find(|l| l.contains(&format!("k:{k} «Сделать вход», next_step")))
        .unwrap_or_else(|| panic!("нет строки задачи: {text}"));
    assert!(
        task.ends_with(", next_step: «дописать тест входа».")
            || (task.contains(", next_step (от ")
                && task.ends_with(" UTC): «дописать тест входа».")),
        "{task}"
    );
    let (o, _) = p.hook_roomy(&p.url, "checkpoint", "codex", &ev);
    assert_eq!(ok(&o), "", "Codex берёт инструкцию из compact_prompt");
}

/// Журнал Claude Code с последним `usage` ответа на `tokens` токенов контекста.
fn claude_transcript(p: &Proj, tokens: u64) {
    let line = json!({"type": "assistant", "message": {"usage": {
        "input_tokens": 10, "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": tokens - 10, "output_tokens": 0}}});
    std::fs::write(p.repo.join("t.jsonl"), format!("{line}\n")).unwrap();
}

/// M8.5 §3 п. 4: большой контекст (по `usage` журнала) — строка «контекст ~N тыс. токенов —
/// `/clear`» последней в выводе `prompt` и `systemMessage` человеку (Claude Code); не чаще раза в
/// `hooks.context_hint_every` запросов; ниже порога и у пересланного сообщения — нет; Codex —
/// `/new`, без `systemMessage`.
#[test]
fn prompt_context_hint_cadence() {
    let _g = serial();
    let (url, tok) = start("ctx-hint");
    let p = Proj::new("ctx-hint", &url, &tok);
    std::fs::write(
        p.home.join(".zeroaimemory/config.toml"),
        "[code]\nauto = false\n\n[hooks]\ncontext_hint_every = 2\n",
    )
    .unwrap();
    let prompt = |s: &str, text: &str| p.ev("UserPromptSubmit", s, json!({"prompt": text}));
    let hint = |o: &Output| -> Option<String> {
        let out = ok(o);
        if out.trim().is_empty() {
            return None;
        }
        hook_json(o)["systemMessage"].as_str().map(str::to_string)
    };
    claude_transcript(&p, 120_000);
    let (o, _) = p.hook_roomy(&p.url, "prompt", "claude", &prompt("c1", "добавь вход"));
    assert!(
        !ok(&o).contains("контекст сессии"),
        "ниже порога: {}",
        ok(&o)
    );
    claude_transcript(&p, 210_500);
    let (o, _) = p.hook_roomy(&p.url, "prompt", "claude", &prompt("c1", "добавь выход"));
    let note = hint(&o).unwrap_or_else(|| panic!("нет systemMessage: {}", ok(&o)));
    assert!(note.contains("контекст сессии ~210 тыс. токенов"), "{note}");
    assert!(note.contains("`/clear`"), "{note}");
    let text = context(&o, "UserPromptSubmit");
    assert!(
        text.trim_end().ends_with(note.as_str()),
        "строка — последней: {text}"
    );
    // следующий запрос — без строки (раз в 2 запроса), через один — снова
    let (o, _) = p.hook_roomy(&p.url, "prompt", "claude", &prompt("c1", "ещё"));
    assert!(!ok(&o).contains("контекст сессии"), "{}", ok(&o));
    let (o, _) = p.hook_roomy(&p.url, "prompt", "claude", &prompt("c1", "и ещё"));
    assert!(hint(&o).is_some(), "{}", ok(&o));
    // пересланное сообщение (уведомление фоновой задачи) — не запрос человека
    let relayed = "<task-notification>\n<task-id>x</task-id>\n</task-notification>";
    let (o, _) = p.hook_roomy(&p.url, "prompt", "claude", &prompt("c2", relayed));
    assert!(!ok(&o).contains("контекст сессии"), "{}", ok(&o));
    // Codex: журнал `token_count`, команда `/new`, без systemMessage
    let line = json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
        "last_token_usage": {"input_tokens": 300_000, "output_tokens": 1000,
                             "total_tokens": 301_000}}}});
    std::fs::write(p.repo.join("t.jsonl"), format!("{line}\n")).unwrap();
    let (o, _) = p.hook_roomy(&p.url, "prompt", "codex", &prompt("x1", "добавь вход"));
    let v = hook_json(&o);
    assert!(v.get("systemMessage").is_none(), "{v}");
    let text = context(&o, "UserPromptSubmit");
    assert!(
        text.contains("~301 тыс. токенов") && text.contains("`/new`"),
        "{text}"
    );
}

/// M8.5 (Kimi Code, сжатие посреди хода): `PostCompact` ставит метку сессии, следующий `prompt`
/// первым текстом несёт пакет восстановления — задачу сессии с `next_step` и «Прошлую работу»
/// этой сессии; метка снята, ещё один запрос пакета не несёт; отложенная подсказка, ждавшая в
/// очереди, приходит со следующим запросом. После восстановления повторный `Read`/`Grep`/`Glob`
/// блокируется до первого `Write`/`Edit`/`Bash`; новый запрос человека снимает защиту, а
/// пересланное уведомление — нет.
#[test]
fn kimi_recovery_after_compaction_with_next_prompt() {
    let _g = serial();
    let (url, tok) = start("kimi-compact");
    let p = Proj::new("kimi-compact", &url, &tok);
    register_solution(&p);
    let kimi = p.repo.parent().unwrap().join("kimi");
    let s = "session_kc";
    let ev = |e: &str, extra: Value| kimi_ev(&p.repo, e, s, extra);
    let start_ev = ev("SessionStart", json!({"source": "startup"}));
    until_hook_done(
        &p,
        "kimi: session-start",
        &[TRIGGERS_NET, TRIGGERS_DEADLINE],
        || hook_kimi(&p, "session-start", &start_ev, &kimi),
        || session_status(&p, s) == 200,
    );
    let prompt = |text: &str| {
        ev(
            "UserPromptSubmit",
            json!({"prompt": [{"type": "text", "text": text}], "is_steer": false}),
        )
    };
    ok(&hook_kimi(&p, "prompt", &prompt("Начни вход"), &kimi));
    // работа сессии: задача в работе с next_step, захвачена сессией; запись changelog
    let (st, v) = api_call(
        &p,
        "POST",
        &format!("/spaces/{G}/entries"),
        json!({"kind": "task", "title": "Вход по токену", "data": {"next_step": "тест входа"}}),
        Some(s),
    );
    assert_eq!(st, 201, "{v}");
    let k = v["id"].as_str().unwrap().to_string();
    let r = http()
        .patch(&format!("{}/api/v1/entries/{k}", p.url))
        .header("Authorization", format!("Bearer {}", p.token))
        .header("X-Zam-Session", s)
        .header("If-Match", "1")
        .content_type("application/json")
        .send(json!({"status": "in_progress"}).to_string())
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let (st, v) = api_call(
        &p,
        "POST",
        &format!("/entries/{k}/claim"),
        json!({}),
        Some(s),
    );
    assert!(st < 300, "{st}: {v}");
    let (st, v) = api_call(
        &p,
        "POST",
        &format!("/spaces/{G}/entries"),
        json!({"kind": "changelog", "title": "Форма входа", "data": {"kind": "feat"}}),
        Some(s),
    );
    assert_eq!(st, 201, "{v}");
    // сжатие посреди хода: вывода нет, метка сессии есть
    let o = hook_kimi(
        &p,
        "checkpoint",
        &ev("PostCompact", json!({"trigger": "auto"})),
        &kimi,
    );
    assert_eq!(ok(&o), "");
    assert!(
        p.session_file("kcompact", s, ".json").is_some(),
        "метки нет"
    );
    let text = ok(&hook_kimi(&p, "prompt", &prompt("Продолжай"), &kimi));
    assert!(
        text.contains(&format!("k:{k}")) && text.contains("тест входа"),
        "задача с next_step: {text}"
    );
    assert!(text.contains("### Прошлая работа"), "{text}");
    assert!(text.contains("(kimi-code, эта сессия):"), "{text}");
    assert!(text.contains("«Форма входа»"), "{text}");
    assert!(text.len() <= 7501, "{}", text.len());
    assert!(
        p.session_file("kcompact", s, ".json").is_none(),
        "метка снята"
    );
    let recovery_mark = || p.session_file("krecovery", s, ".json");
    assert!(recovery_mark().is_some(), "защита recovery не поставлена");
    let pre = |tool: &str| {
        hook_kimi(
            &p,
            "pre-tool",
            &ev(
                "PreToolUse",
                json!({"tool_name": tool, "tool_call_id": "recovery-tool",
                       "tool_input": {"path": "src/main.rs", "command": "cargo check"}}),
            ),
            &kimi,
        )
    };
    for tool in ["Read", "Grep", "Glob"] {
        let v = hook_json(&pre(tool));
        assert_eq!(
            v["hookSpecificOutput"]["permissionDecision"], "deny",
            "{tool}: {v}"
        );
        assert!(
            v["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .contains("next_step"),
            "{tool}: {v}"
        );
        assert!(recovery_mark().is_some(), "{tool}: защита снята");
    }
    assert_ne!(
        hook_json(&pre("Edit"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    assert!(recovery_mark().is_none(), "Edit не снял защиту");
    assert_ne!(
        hook_json(&pre("Read"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );

    let recover = || {
        empty(&hook_kimi(
            &p,
            "checkpoint",
            &ev("PostCompact", json!({"trigger": "auto"})),
            &kimi,
        ));
        let text = ok(&hook_kimi(&p, "prompt", &prompt("Продолжай"), &kimi));
        assert!(text.contains("тест входа"), "{text}");
        assert!(recovery_mark().is_some(), "защита recovery не поставлена");
    };
    recover();
    assert_ne!(
        hook_json(&pre("Bash"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    assert!(recovery_mark().is_none(), "Bash не снял защиту");

    let plain = |tool: &str| {
        hook_kimi(
            &p,
            "pre-tool",
            &kimi_ev(
                &p.repo,
                "PreToolUse",
                "session_without_recovery",
                json!({"tool_name": tool, "tool_input": {"path": "src/main.rs"}}),
            ),
            &kimi,
        )
    };
    assert_ne!(
        hook_json(&plain("Read"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );

    recover();
    let relayed = "<task-notification>\n<task-id>x</task-id>\n</task-notification>";
    ok(&hook_kimi(&p, "prompt", &prompt(relayed), &kimi));
    assert!(recovery_mark().is_some(), "уведомление сняло защиту");
    assert_eq!(
        hook_json(&pre("Read"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
    ok(&hook_kimi(&p, "prompt", &prompt("Новый запрос"), &kimi));
    assert!(recovery_mark().is_none(), "запрос человека не снял защиту");
    assert_ne!(
        hook_json(&pre("Read"))["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );

    let again = ok(&hook_kimi(&p, "prompt", &prompt("Ещё"), &kimi));
    assert!(!again.contains("### Прошлая работа"), "{again}");
}

/// Пустой пакет и контрольная группа снимают сетевую метку сжатия, но не запирают инструменты
/// чтения: защита нужна только после реально выданного текстового восстановления.
#[test]
fn kimi_recovery_empty_and_holdout_do_not_arm_guard() {
    let _g = serial();
    for (name, body) in [
        (
            "empty",
            r#"{"text":"","items":[],"warnings":[],"holdout":false}"#,
        ),
        (
            "holdout",
            r#"{"text":"скрытый пакет","items":[],"warnings":[],"holdout":true}"#,
        ),
    ] {
        let (url, _) = common::stub(200, body, Duration::ZERO);
        let p = Proj::new(&format!("kimi-recovery-{name}"), &url, "zam_x");
        let kimi = p.repo.parent().unwrap().join("kimi");
        let session = format!("session_{name}");
        let ev = |event: &str, extra: Value| kimi_ev(&p.repo, event, &session, extra);
        empty(&hook_kimi(
            &p,
            "checkpoint",
            &ev("PostCompact", json!({"trigger": "auto"})),
            &kimi,
        ));
        assert!(p.session_file("kcompact", &session, ".json").is_some());
        let prompt = ev(
            "UserPromptSubmit",
            json!({"prompt": [{"type": "text", "text": "Продолжай"}], "is_steer": false}),
        );
        let text = ok(&hook_kimi(&p, "prompt", &prompt, &kimi));
        assert!(!text.contains("скрытый пакет"), "{name}: {text}");
        assert!(p.session_file("kcompact", &session, ".json").is_none());
        assert!(
            p.session_file("krecovery", &session, ".json").is_none(),
            "{name}: защита не должна ставиться"
        );
        let read = hook_kimi(
            &p,
            "pre-tool",
            &ev(
                "PreToolUse",
                json!({"tool_name": "Read", "tool_input": {"path": "src/main.rs"}}),
            ),
            &kimi,
        );
        assert_ne!(
            hook_json(&read)["hookSpecificOutput"]["permissionDecision"],
            "deny",
            "{name}"
        );
    }
}

/// M8.5: пакет восстановления Kimi после сжатия — на месте отложенного вывода: при препроцессинге
/// справке запроса остаётся 4500 байт (`output_limit` запроса), пакету — 3000 без разделителя;
/// пакет — первым текстом, справка — за ним; отложенный вывод ждёт следующего запроса.
#[test]
fn kimi_recovery_room_next_to_deep_brief() {
    let _g = serial();
    let (url, seen) = preprocess_stub_digest(true, 5000, Duration::ZERO, "Дайджест.".into());
    let k = Proj::new("kimi-rec-room", &url, "zam_x");
    let kimi = k.repo.parent().unwrap().join("kimi-home");
    std::fs::create_dir_all(&kimi).unwrap();
    std::fs::write(
        kimi.join("config.toml"),
        "[[hooks]]\nevent = \"UserPromptSubmit\"\ncommand = \"zam hook prompt --agent kimi\"\n\
         timeout = 330\n",
    )
    .unwrap();
    write_preprocess(&k, &url, Some((true, 5000)));
    let ev = |e: &str, extra: Value| kimi_ev(&k.repo, e, "rr-k", extra);
    assert_eq!(
        ok(&hook_kimi(
            &k,
            "session-start",
            &ev("SessionStart", json!({"source": "startup"})),
            &kimi
        )),
        ""
    );
    assert_eq!(
        ok(&hook_kimi(
            &k,
            "checkpoint",
            &ev("PreCompact", json!({"trigger": "auto"})),
            &kimi
        )),
        ""
    );
    let text = json!([{"type": "text", "text": "почему квазар светит так ярко"}]);
    let o = ok(&hook_kimi(
        &k,
        "prompt",
        &ev("UserPromptSubmit", json!({ "prompt": text })),
        &kimi,
    ));
    let rec = seen
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(m, p, b)| m == "POST" && p == "/api/v1/recall" && b["event"] == "recovery")
        .map(|(_, _, b)| b.clone())
        .expect("нет /recall(recovery)");
    assert_eq!(rec["session_id"], "rr-k", "{rec}");
    let max = rec["output_limit"]["max"].as_u64().unwrap();
    assert!(max <= 3000 - 4, "{rec}");
    let b = last_prompt(&seen);
    assert_eq!(b["deep"], true, "{b}");
    assert_eq!(b["output_limit"], json!({"unit": "bytes", "max": 4500}));
    // пакет (заглушка отвечает подсказкой) — первым, справка — за ним; дайджест старта — в очереди
    let (first, brief) = (o.find(HINT).unwrap(), o.find(BRIEF).unwrap());
    assert!(first < brief, "{o}");
    assert!(!o.contains("Дайджест."), "{o}");
    let o = ok(&hook_kimi(
        &k,
        "prompt",
        &ev("UserPromptSubmit", json!({ "prompt": text })),
        &kimi,
    ));
    assert!(o.starts_with("Дайджест."), "{o}");
}

/// Адрес закрытого порта 127.0.0.1 (сервер остановлен, хост жив).
fn closed_port() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    url
}

/// Ревью T10, B-m5: связка «хук → повторы и метка недоступности» через бинарник (повторы
/// включены — `NET_RETRY_ON`). Служба остановлена (порт закрыт): круг отказов хука `prompt` не
/// короче 5 с ставит метку с причиной «служба не принимает соединения»; со свежей меткой
/// следующий `prompt` делает одну попытку с окном 1 с и укладывается примерно в 1,2 с; ответ
/// сервера под меткой снимает её.
#[test]
fn unreachable_mark_end_to_end() {
    let _g = serial();
    let dead = closed_port();
    let p = Proj::new("unreach-mark", &dead, "zam_x");
    let mark = p.cache().join("unreachable.json");
    let envs = [
        common::NET_RETRY_ON,
        ("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS),
    ];
    let pr = p.ev(
        "UserPromptSubmit",
        "um1",
        json!({"prompt": "проверка метки"}),
    );
    let (o, t) = p.hook_env(&dead, "prompt", "claude", pr.to_string().as_bytes(), &envs);
    assert!(o.status.success(), "{o:?}");
    assert!(mark.exists(), "круг {:?} — метка: {}", t.inner, p.log());
    assert!(t.inner >= Duration::from_secs(5), "{:?}", t.inner);
    assert!(
        p.log().contains("служба не принимает соединения"),
        "{}",
        p.log()
    );
    let at = std::fs::read_to_string(&mark).unwrap();
    // под меткой — одна попытка с окном 1 с, метка не продлевается
    let pr = p.ev("UserPromptSubmit", "um2", json!({"prompt": "ещё раз"}));
    let (o, t) = p.hook_env(&dead, "prompt", "claude", pr.to_string().as_bytes(), &envs);
    assert!(o.status.success(), "{o:?}");
    assert!(
        t.inner < Duration::from_millis(1_600),
        "под меткой ≈ 1,2 с: {:?}",
        t.inner
    );
    assert_eq!(
        std::fs::read_to_string(&mark).unwrap(),
        at,
        "TTL не продлён"
    );
    // ответ сервера под меткой снимает её
    let (url, seen) = common::stub(200, r#"{"stale":0,"text":""}"#, Duration::ZERO);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    std::fs::write(&mark, json!({"server": url, "at_ms": now_ms}).to_string()).unwrap();
    let pr = p.ev(
        "UserPromptSubmit",
        "um3",
        json!({"prompt": "сервер вернулся"}),
    );
    let (o, _) = p.hook_env(&url, "prompt", "claude", pr.to_string().as_bytes(), &envs);
    assert!(o.status.success(), "{o:?}");
    assert!(!seen.lock().unwrap().is_empty());
    assert!(!mark.exists(), "ответ сервера снимает метку: {}", p.log());
}

/// M8.9, волна правок стыков, W1: повтор `POST /recall` хука после ответа 503 (шлюз — служба
/// перезапускается) шлёт `timeout_ms` по остатку срока перед повтором — меньше, чем у первой
/// попытки, на время первой попытки и паузы, — и ответ повтора доходит до агента.
#[test]
fn recall_retry_sends_smaller_timeout() {
    let _g = serial();
    let (url, seen) = common::stub_body(std::sync::Arc::new(
        |_: &str, path: &str, n: usize, _: &Value| match (path, n) {
            ("/api/v1/recall", 0) => (
                503,
                r#"{"status":503}"#.to_string(),
                Duration::from_millis(300),
            ),
            ("/api/v1/recall", _) => (
                200,
                r#"{"text":"подсказка повтора","items":[],"tokens":1,"warnings":[]}"#.to_string(),
                Duration::ZERO,
            ),
            _ => (200, "{}".to_string(), Duration::ZERO),
        },
    ));
    let p = Proj::new("recall-retry-timeout", &url, "zam_x");
    let pr = p.ev(
        "UserPromptSubmit",
        "rt1",
        json!({"prompt": "как устроен повтор запроса подсказок"}),
    );
    let envs = [
        common::NET_RETRY_ON,
        ("ZAM_TEST_HOOK_BUDGET_MS", ROOMY_BUDGET_MS),
    ];
    let (o, _) = p.hook_env(&url, "prompt", "claude", pr.to_string().as_bytes(), &envs);
    ok(&o);
    let sent: Vec<u64> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, path, _)| m == "POST" && path == "/api/v1/recall")
        .map(|(_, _, b)| b["timeout_ms"].as_u64().unwrap())
        .collect();
    assert_eq!(sent.len(), 2, "{sent:?}: {}", p.log());
    assert!(sent[1] + 300 <= sent[0], "{sent:?}");
    assert!(
        context(&o, "UserPromptSubmit").contains("подсказка повтора"),
        "{}",
        p.log()
    );
}
