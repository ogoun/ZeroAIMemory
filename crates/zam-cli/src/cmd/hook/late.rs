//! Доставка с опозданием (M8.7 §2.4).
//!
//! Дайджест старта (`/recall(session_start)`, в том числе пакет восстановления на `source`
//! `compact`/`resume`) и пакет восстановления Kimi Code после сжатия (`/recall(recovery)` хука
//! `prompt`), не уложившиеся в срок хука или не полученные из-за недоступного сервера, не
//! теряются:
//!
//! 1. Хук запускает отсоединённый процесс `zam hook late --agent <агент>` ([`spawn`], как фоновую
//!    `zam code sync`) и передаёт ему на stdin запрос `{hook_event_name: "ZamLate", session_id,
//!    cwd, event, source, body}`, где `body` — тело того же `/recall`.
//! 2. Процесс ([`run`]) повторяет запрос со сроком до [`LATE_MS`] (300 с; сбой сети — повторы с
//!    паузами [`RETRY_PAUSES_MS`] в том же сроке по правилу клиента:
//!    [`crate::client::transient`], `/recall` идемпотентен) и пишет текст в
//!    `cache/late-<сессия>.json`: `{event, source, text, fetched_at}`. Пустой ответ и контрольная
//!    группа — файла нет; пакет восстановления Kimi, уже выданный самим `prompt` (метки сжатия
//!    нет), — тоже. Настройки сервера из ответа (`hooks`) запоминаются, как у `session-start`.
//! 3. Ближайший хук этой сессии ([`take`]) — `pre-tool`, `post-tool`, `prompt`, `Stop` — один раз
//!    выводит его перед своим текстом со строкой [`START_HEAD`] (у пакета восстановления —
//!    [`RECOVERY_HEAD`]) и удаляет файл. Запись старше [`LATE_TTL`] (2 ч) не выводится. У
//!    `pre-tool` и `post-tool` текст обрезается до предела канала, собственные строки хука
//!    остаются целыми ([`merge`]); на `Stop` — блоком (`decision: block`), если `stop_hook_active`
//!    не стоит **[решение исполнителя M8.7]**: иного канала к модели у `Stop` нет.
//! 4. Учёт показа ведёт сервер: ответ получил процесс `late`. Непустой пакет восстановления
//!    Kimi при выдаче также ставит защиту от повторного общего обзора
//!    ([`super::deferred::mark_recovery`]).
//!
//! Новый старт сессии убирает недоставленный файл прошлого старта ([`clear`]): его дайджест
//! новее. Выключается ключом клиента `[hooks] late_delivery = false`; процесс не запускается и
//! при выключенном дайджесте (`session_start`). Текущий каталог процесса — каталог исполняемого
//! файла **[решение исполнителя M8.7]**: каталог проекта (на Windows) не занят до 300 с, его можно
//! удалить и переименовать; проект процесс находит по `cwd` запроса.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::cache::{self, read_json_file, session_file_part, write_json_file};
use super::input::Input;
use super::output::{self, Output};
use super::{Env, Kind};
use crate::client::CliError;

/// Событие входа процесса доставки с опозданием (своё: агенты такого не шлют).
pub const EVENT: &str = "ZamLate";
/// Срок процесса доставки с опозданием на все попытки, мс.
pub const LATE_MS: u64 = 300_000;
/// Запись старше — не выводится.
pub const LATE_TTL: Duration = Duration::from_secs(2 * 3600);
/// Префикс файла записи в кэше проекта.
pub const PREFIX: &str = "late-";
/// Событие `/recall` дайджеста старта.
pub const EV_START: &str = "session_start";
/// Событие `/recall` пакета восстановления (Kimi Code после сжатия, хук `prompt`).
pub const EV_RECOVERY: &str = "recovery";
/// Строка перед дайджестом старта с опозданием.
pub const START_HEAD: &str =
    "ZeroAIMemory: дайджест с опозданием (сервер не успел к старту сессии):";
/// Строка перед пакетом восстановления с опозданием.
pub const RECOVERY_HEAD: &str =
    "ZeroAIMemory: пакет восстановления с опозданием (сервер не успел после сжатия):";
/// Паузы между попытками при сбое сети ([`crate::client::transient`]), мс — в сроке
/// [`LATE_MS`]. Свои: клиент процесса — без повторов слоя клиента и без метки недоступности.
pub const RETRY_PAUSES_MS: [u64; 6] = [2_000, 4_000, 8_000, 16_000, 32_000, 64_000];

/// `late-<сессия>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Late {
    /// Событие `/recall`: [`EV_START`] или [`EV_RECOVERY`].
    pub event: String,
    #[serde(default)]
    pub source: Option<String>,
    pub text: String,
    /// RFC 3339 UTC.
    pub fetched_at: String,
}

/// Файл записи сессии.
pub fn path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PREFIX}{}.json", session_file_part(session)))
}

/// Сбой, после которого ответ стоит получить с опозданием: срок (сервер не ответил, запрос не
/// начат), сеть (сервер недоступен) или 5xx (сервер или прокси не готовы).
pub fn retriable(e: &CliError) -> bool {
    e.is_timeout() || e.is_unsent() || e.is_network() || e.http_status().is_some_and(|s| s >= 500)
}

/// Убирает недоставленную запись сессии (новый старт: его дайджест новее).
pub fn clear(env: &Env, session: &str) {
    let _ = std::fs::remove_file(path(env, session));
}

/// Запускает процесс доставки с опозданием (см. модуль) для `/recall` с телом `body`; `true` —
/// запущен (строка в журнал хуков), сбой запуска — строка в журнал.
pub fn spawn(env: &Env, session: &str, event: &str, source: Option<&str>, body: &Value) -> bool {
    let req = json!({
        "hook_event_name": EVENT,
        "session_id": session,
        "cwd": env.cwd,
        "event": event,
        "source": source,
        "body": body,
    });
    let r = (|| -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        let dir = exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| env.root.clone());
        let mut c = Command::new(&exe);
        c.args(["hook", "late", "--agent", env.agent.arg()])
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // тестовый канал времени — только у самого хука (строка процесса `late` в том же
            // файле подменила бы время хука)
            .env_remove("ZAM_TEST_HOOK_TIMING");
        super::procs::detach(&mut c);
        let mut child = c.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(req.to_string().as_bytes())?;
        }
        // процесс не ждётся: `Child` без `wait` (unix — после выхода хука его подберёт init)
        Ok(())
    })();
    match r {
        Ok(()) => {
            env.log(&format!(
                "доставка с опозданием: запущена для recall({event})"
            ));
            true
        }
        Err(e) => {
            env.log(&format!("доставка с опозданием: не запущена: {e}"));
            false
        }
    }
}

/// Процесс доставки с опозданием (`zam hook late`, см. модуль): запрос, запись файла, без вывода.
pub fn run(env: &Env, inp: &Input) -> Output {
    let (Some(session), Some(event)) = (inp.session_id.as_deref(), inp.str("event")) else {
        return Output::Empty;
    };
    let body = &inp.v["body"];
    if !matches!(event, EV_START | EV_RECOVERY) || !body.is_object() {
        return Output::Empty;
    }
    let t0 = Instant::now();
    let Some(mut client) = env.client() else {
        return Output::Empty;
    };
    // паузы — свои (длиннее пауз хуков), метка недоступности — дело хуков
    client.set_retry(crate::client::Retry::Off);
    client.set_reach(None);
    let mut pauses = RETRY_PAUSES_MS.iter();
    let v = loop {
        match super::post_recall(env, &client, body) {
            Ok(v) => break v,
            // сбой сети (до отправки; 502–504 и обрыв — `/recall` идемпотентен) — пауза и повтор
            Err(e) if crate::client::transient(&e, true) => match pauses.next() {
                Some(ms)
                    if env
                        .http_left()
                        .is_some_and(|l| l.as_millis() > u128::from(*ms)) =>
                {
                    std::thread::sleep(Duration::from_millis(*ms));
                }
                _ => {
                    env.log(&format!(
                        "доставка с опозданием: recall({event}) не получен: {e}"
                    ));
                    return Output::Empty;
                }
            },
            Err(e) => {
                env.log(&format!(
                    "доставка с опозданием: recall({event}) не получен: {e}"
                ));
                return Output::Empty;
            }
        }
    };
    for w in cache::strings(&v["warnings"]) {
        env.log(&format!(
            "доставка с опозданием: предупреждение сервера: {w}"
        ));
    }
    cache::note_holdout(env, Some(session), &v);
    if event == EV_START {
        super::session_start::remember_server_hooks(env, client.base(), &v);
    }
    let text = v["text"].as_str().unwrap_or_default().trim();
    if text.is_empty() || v["holdout"].as_bool() == Some(true) {
        return Output::Empty;
    }
    // пакет восстановления Kimi уже выдал сам `prompt` — метки сжатия нет
    if event == EV_RECOVERY && !super::deferred::compacted(env, Some(session)) {
        return Output::Empty;
    }
    let late = Late {
        event: event.to_string(),
        source: inp.str("source").map(str::to_string),
        text: text.to_string(),
        fetched_at: cache::now_rfc3339(),
    };
    let _ = super::cache::create_cache_dir(&env.cache_dir());
    match write_json_file(&path(env, session), &late) {
        Ok(()) => env.log(&format!(
            "доставка с опозданием: recall({event}) получен за {} мс",
            t0.elapsed().as_millis()
        )),
        Err(e) => env.log(&format!("доставка с опозданием: запись: {e}")),
    }
    Output::Empty
}

/// Запись сессии для вывода (см. модуль): строка-заголовок и текст; файл удаляется. Нет файла —
/// `None` без чтения; запись старше [`LATE_TTL`] или битая — `None` и строка в журнал. Пакет
/// восстановления снимает метку сжатия Kimi (`prompt` не запросит его второй раз).
pub fn take(env: &Env, session: Option<&str>) -> Option<String> {
    let id = session?;
    let p = path(env, id);
    if !p.is_file() {
        return None;
    }
    let got = read_json_file::<Late>(&p);
    let _ = std::fs::remove_file(&p);
    let late = match got {
        Ok(Some(l)) => l,
        Ok(None) => return None,
        Err(e) => {
            env.log(&format!("доставка с опозданием: запись битая: {e}"));
            return None;
        }
    };
    let at = zam_core::time::unix_secs(late.fetched_at.trim())
        .and_then(|s| u64::try_from(s).ok())
        .unwrap_or(0);
    if super::tasks::now_secs().saturating_sub(at) > LATE_TTL.as_secs() {
        env.log("доставка с опозданием: запись старше 2 ч не выведена");
        return None;
    }
    let head = if late.event == EV_RECOVERY {
        super::deferred::clear_compacted(env, id);
        if !late.text.trim().is_empty() {
            super::deferred::mark_recovery(env, id);
        }
        RECOVERY_HEAD
    } else {
        START_HEAD
    };
    Some(format!("{head}\n{}", late.text.trim()))
}

/// Вывод хука с записью с опозданием первой (см. модуль): `pre-tool`, `post-tool` и `Stop`; у
/// прочих — как есть (`prompt` берёт запись сам: её место вычитается из канала ответа сервера).
pub fn merge(env: &Env, inp: &Input, out: Output) -> Output {
    let stop = env.kind == Kind::Checkpoint && inp.event == "Stop";
    if !(stop || matches!(env.kind, Kind::PreTool | Kind::PostTool)) {
        return out;
    }
    // вставка в результат инструмента (Kimi ≥ порога, M8.10 §4.3) — без записи с опозданием:
    // она ждёт следующего хука (иначе снятая запись пропала бы мимо вывода)
    if (stop && inp.v["stop_hook_active"].as_bool() == Some(true))
        || matches!(out, Output::ToolResult { .. })
    {
        return out;
    }
    let Some(late) = take(env, inp.session_id.as_deref()) else {
        return out;
    };
    let agent = env.agent;
    match out {
        Output::Block { reason } => Output::Block {
            reason: output::with_tail(&late, &reason, agent),
        },
        Output::Context { event, text } => {
            Output::context(&event, &output::with_tail(&late, &text, agent))
        }
        Output::ContextNote { event, text, note } => Output::ContextNote {
            text: output::with_tail(&late, &text, agent),
            event,
            note,
        },
        Output::Empty if stop => Output::Block {
            reason: output::limit(&late, agent),
        },
        Output::Empty => Output::context(&inp.event, &output::limit(&late, agent)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str, kind: Kind) -> Env {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-late")
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        Env::new(
            kind,
            super::super::Agent::Claude,
            Instant::now(),
            root.clone(),
            root.join("home"),
        )
    }

    fn input(event: &str, session: &str, extra: Value) -> Input {
        let mut v = json!({"hook_event_name": event, "session_id": session});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        Input::parse(&super::super::input::from_bytes(v.to_string().into_bytes())).unwrap()
    }

    fn put(env: &Env, session: &str, event: &str, text: &str, at: &str) {
        let l = Late {
            event: event.into(),
            source: Some("startup".into()),
            text: text.into(),
            fetched_at: at.into(),
        };
        std::fs::create_dir_all(env.cache_dir()).unwrap();
        write_json_file(&path(env, session), &l).unwrap();
    }

    /// Однократный вывод: заголовок и текст, файл удалён, второй раз — ничего; старше 2 ч — не
    /// выводится (и удаляется).
    #[test]
    fn take_once_and_ttl() {
        let e = env("take", Kind::PreTool);
        assert_eq!(take(&e, Some("s1")), None);
        put(&e, "s1", EV_START, "## Дайджест\n", &cache::now_rfc3339());
        assert_eq!(
            take(&e, Some("s1")).as_deref(),
            Some(format!("{START_HEAD}\n## Дайджест").as_str())
        );
        assert!(!path(&e, "s1").exists());
        assert_eq!(take(&e, Some("s1")), None);
        let old = zam_core::time::rfc3339_from_secs(
            super::super::tasks::now_secs() as i64 - 2 * 3600 - 60,
        );
        put(&e, "s1", EV_START, "старое", &old);
        assert_eq!(take(&e, Some("s1")), None);
        assert!(!path(&e, "s1").exists());
        assert_eq!(take(&e, None), None);
    }

    /// `pre-tool`: запись — перед своими строками, они целы; `Stop` — блок (и без своего
    /// напоминания), но не при `stop_hook_active`; `prompt` и `PreCompact` — не трогаются.
    #[test]
    fn merge_per_hook() {
        let e = env("merge", Kind::PreTool);
        let now = cache::now_rfc3339();
        put(&e, "s", EV_START, "Дайджест.", &now);
        let inp = input("PreToolUse", "s", json!({}));
        let out = merge(
            &e,
            &inp,
            Output::context("PreToolUse", "ZeroAIMemory: своё"),
        );
        assert_eq!(
            out,
            Output::context(
                "PreToolUse",
                &format!("{START_HEAD}\nДайджест.\n\nZeroAIMemory: своё")
            )
        );
        // длинная запись обрезается, своё — целое
        put(&e, "s", EV_START, &"строка дайджеста\n".repeat(2000), &now);
        let out = merge(
            &e,
            &inp,
            Output::context("PreToolUse", "ZeroAIMemory: своё"),
        );
        let t = out.context_text().unwrap();
        assert!(
            t.ends_with("\n\nZeroAIMemory: своё") && t.contains("обрезаны"),
            "{t}"
        );
        assert!(t.chars().count() <= output::CLAUDE_MAX_CHARS);
        // Stop
        let stop = Env {
            kind: Kind::Checkpoint,
            ..e.clone()
        };
        put(&e, "s", EV_START, "Дайджест.", &now);
        let active = input("Stop", "s", json!({"stop_hook_active": true}));
        assert_eq!(merge(&stop, &active, Output::Empty), Output::Empty);
        assert!(path(&e, "s").exists(), "при stop_hook_active запись ждёт");
        let st = input("Stop", "s", json!({}));
        assert_eq!(
            merge(&stop, &st, Output::Empty),
            Output::Block {
                reason: format!("{START_HEAD}\nДайджест.")
            }
        );
        put(&e, "s", EV_START, "Дайджест.", &now);
        assert_eq!(
            merge(
                &stop,
                &st,
                Output::Block {
                    reason: "напоминание".into()
                }
            ),
            Output::Block {
                reason: format!("{START_HEAD}\nДайджест.\n\nнапоминание")
            }
        );
        // PreCompact и prompt — без записи
        put(&e, "s", EV_START, "Дайджест.", &now);
        let pc = input("PreCompact", "s", json!({}));
        assert_eq!(
            merge(&stop, &pc, Output::plain("Сводка")),
            Output::plain("Сводка")
        );
        let pr = Env {
            kind: Kind::Prompt,
            ..e.clone()
        };
        let up = input("UserPromptSubmit", "s", json!({}));
        assert_eq!(merge(&pr, &up, Output::Empty), Output::Empty);
        assert!(path(&e, "s").exists());
    }

    /// Повод для доставки с опозданием: срок и сеть — да, ответ сервера 4xx — нет.
    #[test]
    fn retriable_errors() {
        let p = |s: u16| CliError::with_problem(2, "x", Some(json!({"status": s})));
        assert!(retriable(&p(503)));
        assert!(!retriable(&p(401)));
        assert!(!retriable(&p(400)));
        assert!(!retriable(&CliError::new(2, "не JSON")));
    }
}
