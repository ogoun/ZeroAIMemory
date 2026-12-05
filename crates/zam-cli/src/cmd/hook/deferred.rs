//! Отложенный вывод хуков Kimi Code (M8, решение координатора 2).
//!
//! Kimi Code 2.7.3 доводит текст хука до модели только на `UserPromptSubmit`: ответ
//! `SessionStart` не читается, `PreToolUse` умеет только блок, `PostToolUse*` запускаются без
//! ожидания ответа. Поэтому вывод `session-start` (дайджест, пакет восстановления после `resume`),
//! `pre-tool` (триггеры, знание о файле) и `post-tool` (подсказки к ошибке, знание о файле после
//! чтения) у Kimi не печатается, а ложится в очередь сессии `cache/defer-<сессия>.json`
//! ([`push`]) и приходит со следующим `prompt` первым текстом вывода ([`take`]).
//!
//! - **Порядок**: дайджест старта — первым (новый старт сессии заменяет прежний дайджест), затем
//!   подсказки по времени.
//! - **Без повторов**: запись с тем же текстом той же команды не добавляется; строка, уже
//!   выданная в этой выдаче более ранней записью, не повторяется.
//! - **Бюджет**: канал `prompt` ([`super::output::channel_max`]); подсказкам самого запроса
//!   оставлено [`PROMPT_ROOM`] байт, если запрос будет, справке препроцессинга (M8.4, `deep`)
//!   — [`DEEP_ROOM`] ([`room`]); дайджест старта сервер укладывает в канал без этого места
//!   ([`kept`]). Остаток канала после выданного — место ответа запроса (`output_limit` запроса,
//!   его соблюдает и справка). Не влезшее ждёт следующего `prompt`; первая запись больше всего
//!   бюджета (старый сервер, препроцессинг включили после старта) — обрезается по целым строкам.
//! - **Срок**: записи старше [`DEFER_TTL`] (сутки) отбрасываются; файл без изменений дольше
//!   суток убирает уборка кэша.
//! - **Учёт выданного** (M4.5 §9.5) — по фактической выдаче: локальный вывод (`pre_tool`,
//!   `post_tool_local`) хук придерживает при записи в очередь ([`hold_tokens`]) и ставит в
//!   очередь учёта, только когда запись выдана `prompt`; выброшенное по сроку или повтор не
//!   учитывается. Текст сервера (`session_start`, `post_tool`) сервер учитывает сам, когда его
//!   отдаёт (`session_seen` нужен сразу: подсказки следующего `prompt` не повторяют дайджест).
//! - Правка очереди — под замком файла (как очередь запусков субагентов): `pre-tool` ждёт его не
//!   дольше [`PUSH_WAIT`], `prompt` — [`TAKE_WAIT`]; не взят — работа без замка (fail-open).
//! - **Сжатие посреди хода** (M8.5): `SessionStart compact` у Kimi нет — `checkpoint` на
//!   `PreCompact`/`PostCompact` ставит метку `cache/kcompact-<сессия>.json` ([`mark_compacted`]),
//!   и следующий `prompt` получает пакет восстановления (`/recall event=recovery`: задачи с
//!   `next_step`, «Прошлая работа», решения) первым текстом — на месте отложенного вывода
//!   ([`super::prompt`]); очередь ждёт следующего запроса. Метка снимается, когда сервер ответил.
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::cache::{self, TokenLine, file_lock, read_json_file, session_file_part};
use super::journal::Timestamp;
use super::output::{self, Output};
use super::{Agent, Env, Kind};

/// Префикс файла очереди в кэше проекта.
pub const PREFIX: &str = "defer-";
/// Срок записи очереди.
pub const DEFER_TTL: Duration = Duration::from_secs(24 * 3600);
/// Место подсказок самого запроса в выводе `prompt`, байт (0–3 подсказки по 1–2 строки).
pub const PROMPT_ROOM: usize = 1500;
/// Место справки препроцессинга в выводе `prompt` (M8.4), байт **[решение исполнителя M8.4]**:
/// канал Kimi — 7500 байт, справка по умолчанию — 1200 токенов (по-русски 7–9 КБ: целиком не
/// войдёт ни при каком делении). 4500 байт — около 2500 символов кириллицы, 600–700 токенов:
/// первая строка, связка (до 400 символов), 3–4 выдержки по 1–2 предложения и строка ссылок —
/// ядро справки к этому запросу, остальное агент читает по id. Дайджесту старта остаётся
/// 3000 байт: сервер укладывает его в них сам (Rules — первыми, хвост — строками L0), если
/// старт сессии уже знал о препроцессинге ([`kept`]). В `kimi -p` (одна задача — один запрос)
/// дайджест и справка приходят одним выводом — справка о самой задаче важнее хвоста дайджеста.
pub const DEEP_ROOM: usize = 4500;
/// Записей в очереди: больше — отбрасываются старейшие подсказки (дайджест старта остаётся).
pub const DEFER_MAX: usize = 32;
/// Ожидание замка очереди при записи (бюджет `pre-tool` — 50 мс): замок не взят — запись без
/// него, и параллельная запись может затереть подсказку.
const PUSH_WAIT: Duration = Duration::from_millis(20);
/// Ожидание замка очереди у `prompt` (до запросов к серверу).
const TAKE_WAIT: Duration = Duration::from_millis(20);

/// Запись очереди: команда, момент, текст и придержанный учёт локального вывода.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub at: Timestamp,
    /// Команда хука (`session-start`, `pre-tool`, `post-tool`).
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<TokenLine>,
}

/// Учёт локального вывода, придержанный до записи в очередь (процесс хука — одна команда).
static HELD: Mutex<Vec<TokenLine>> = Mutex::new(Vec::new());

/// Придерживает строку учёта локального вывода (вызывает [`cache::note_tokens`]).
pub fn hold_tokens(line: TokenLine) {
    HELD.lock().unwrap_or_else(|e| e.into_inner()).push(line);
}

fn take_held() -> Vec<TokenLine> {
    std::mem::take(&mut *HELD.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Место, оставленное в канале ответу первого `prompt` (дайджест старта Kimi Code): справке
/// препроцессинга (`deep`, M8.4) — [`DEEP_ROOM`], подсказкам — [`PROMPT_ROOM`].
pub fn kept(agent: Agent, deep: bool) -> usize {
    if agent.defers(Kind::SessionStart) {
        room(true, deep)
    } else {
        0
    }
}

/// Место ответа самого запроса в выводе `prompt`: справка препроцессинга (`deep`, M8.4) —
/// [`DEEP_ROOM`], подсказки — [`PROMPT_ROOM`], запроса не будет — 0.
pub fn room(prompt: bool, deep: bool) -> usize {
    match (prompt, deep) {
        (false, _) => 0,
        (true, true) => DEEP_ROOM,
        (true, false) => PROMPT_ROOM,
    }
}

/// Файл очереди сессии.
pub fn path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir()
        .join(format!("{PREFIX}{}.json", session_file_part(session)))
}

/// Очередь под замком: живые записи (моложе [`DEFER_TTL`], по времени) передаются `f`, итог
/// пишется обратно (пусто — файл удаляется).
fn with_queue<T>(
    env: &Env,
    session: &str,
    wait: Duration,
    f: impl FnOnce(&mut Vec<Item>) -> T,
) -> T {
    let path = path(env, session);
    let _ = std::fs::create_dir_all(env.cache_dir());
    let lock = file_lock(&path, wait);
    let mut q: Vec<Item> = match read_json_file::<Vec<Item>>(&path) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => {
            env.log(&format!(
                "очередь отложенного вывода битая, начата заново: {e}"
            ));
            Vec::new()
        }
    };
    let before = q.clone();
    let now = Timestamp::now().0;
    let ttl = DEFER_TTL.as_millis() as u64;
    let n = q.len();
    q.retain(|i| now.saturating_sub(i.at.0) <= ttl);
    if q.len() < n {
        env.log(&format!(
            "отложенный вывод: записей старше суток отброшено: {}",
            n - q.len()
        ));
    }
    q.sort_by_key(|i| i.at);
    let out = f(&mut q);
    if q != before || (q.is_empty() && path.exists()) {
        let r = if q.is_empty() {
            std::fs::remove_file(&path).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            })
        } else {
            cache::write_json_file(&path, &q)
        };
        if let Err(e) = r {
            env.log(&format!("запись очереди отложенного вывода: {e}"));
        }
    }
    drop(lock);
    out
}

/// Вывод команды хука — в очередь сессии (см. модуль); пустой вывод или нет сессии — ничего
/// (придержанный учёт отбрасывается: выдачи не будет).
pub fn push(env: &Env, session: Option<&str>, out: &Output) {
    let tokens = take_held();
    let (Some(id), Output::Context { text, .. }) = (session, out) else {
        return;
    };
    let kind = env.kind.as_str();
    with_queue(env, id, PUSH_WAIT, |q| {
        // новый дайджест старта заменяет прежний (resume той же сессии)
        if env.kind == Kind::SessionStart {
            q.retain(|i| i.kind != kind);
        }
        if q.iter().any(|i| i.kind == kind && i.text == *text) {
            return;
        }
        q.push(Item {
            at: Timestamp::now(),
            kind: kind.to_string(),
            text: text.clone(),
            tokens,
        });
        while q.len() > DEFER_MAX {
            let start = Kind::SessionStart.as_str();
            let i = q.iter().position(|i| i.kind != start).unwrap_or(0);
            q.remove(i);
        }
    });
}

/// Бюджет отложенного вывода в `prompt`: канал агента без места ответа запроса `room`
/// ([`room`]).
pub fn budget(agent: Agent, room: usize) -> usize {
    output::channel_max(agent).saturating_sub(room)
}

/// Выдача очереди сессии для `prompt` в `budget` единиц агента (см. модуль): текст выданных
/// записей через пустую строку; их придержанный учёт — в очередь учёта. Агент без отложенного
/// вывода, нет сессии или очереди — пусто без чтения файлов.
pub fn take(env: &Env, session: Option<&str>, budget: usize) -> String {
    let Some(id) = session.filter(|_| env.agent == Agent::Kimi) else {
        return String::new();
    };
    if !path(env, id).is_file() {
        return String::new();
    }
    let agent = env.agent;
    let (text, tokens) = with_queue(env, id, TAKE_WAIT, |q| {
        let start = Kind::SessionStart.as_str();
        let mut order: Vec<usize> = (0..q.len()).collect();
        order.sort_by_key(|&i| (q[i].kind != start, q[i].at));
        let mut seen: Vec<String> = Vec::new();
        let mut parts: Vec<String> = Vec::new();
        let mut used = 0usize;
        let mut taken: Vec<usize> = Vec::new();
        let mut tokens: Vec<TokenLine> = Vec::new();
        for i in order {
            let lines: Vec<&str> = q[i]
                .text
                .lines()
                .filter(|l| l.trim().is_empty() || !seen.iter().any(|s| s == l.trim()))
                .collect();
            let text = lines.join("\n").trim().to_string();
            let sep = if parts.is_empty() { 0 } else { 2 };
            let size = output::size_in(&text, agent);
            if !text.is_empty() && used + sep + size > budget {
                // запись больше всего бюджета (старый сервер не уложил) — её начало, иначе она
                // не вышла бы никогда; прочие ждут следующего `prompt`
                if parts.is_empty() {
                    let cut = output::limit_within(&text, budget, agent);
                    if !cut.is_empty() {
                        parts.push(cut);
                        taken.push(i);
                        tokens.extend(q[i].tokens.iter().cloned());
                    }
                }
                break;
            }
            taken.push(i);
            if text.is_empty() {
                // всё уже выдано более ранней записью — учёта нет
                continue;
            }
            seen.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string),
            );
            used += sep + size;
            parts.push(text);
            tokens.extend(q[i].tokens.iter().cloned());
        }
        taken.sort_unstable();
        for i in taken.into_iter().rev() {
            q.remove(i);
        }
        (parts.join("\n\n"), tokens)
    });
    // учёт по фактической выдаче (M4.5 §9.5)
    if !text.is_empty() && !cache::is_holdout(env, id) {
        cache::queue_token_lines(env, id, &tokens);
    }
    text
}

/// Префикс метки сжатия контекста сессии Kimi Code (M8.5): `cache/kcompact-<сессия>.json`.
pub const COMPACT_PREFIX: &str = "kcompact-";

/// Файл метки сжатия сессии.
pub fn compact_mark_path(env: &Env, session: &str) -> PathBuf {
    env.cache_dir().join(format!(
        "{COMPACT_PREFIX}{}.json",
        session_file_part(session)
    ))
}

/// Метка «контекст Kimi Code сжат» (M8.5, `PreCompact`/`PostCompact` хука `checkpoint`): у Kimi
/// нет `SessionStart compact`, пакет восстановления приходит со следующим `prompt`
/// ([`compacted`]). Не Kimi — ничего; сбой записи — строка в журнал.
pub fn mark_compacted(env: &Env, session: &str) {
    if env.agent != Agent::Kimi {
        return;
    }
    let _ = std::fs::create_dir_all(env.cache_dir());
    let body = format!("{{\"at\":{}}}", Timestamp::now().0);
    if let Err(e) = cache::write_atomic(&compact_mark_path(env, session), body.as_bytes()) {
        env.log(&format!("метка сжатия Kimi: {e}"));
    }
}

/// Сессия Kimi Code сжата и пакет восстановления ещё не выдан.
pub fn compacted(env: &Env, session: Option<&str>) -> bool {
    env.agent == Agent::Kimi && session.is_some_and(|id| compact_mark_path(env, id).is_file())
}

/// Пакет восстановления выдан — метка снимается.
pub fn clear_compacted(env: &Env, session: &str) {
    let _ = std::fs::remove_file(compact_mark_path(env, session));
}

/// Вывод `prompt` с отложенным текстом `pending` первым (через пустую строку); предел канала
/// применит вывод ([`Output::render`]).
pub fn join(event: &str, pending: &str, out: Output) -> Output {
    if pending.trim().is_empty() {
        return out;
    }
    match out {
        Output::Context { text, .. } => {
            Output::context(event, &format!("{}\n\n{}", pending.trim_end(), text.trim()))
        }
        _ => Output::context(event, pending),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тесты модуля — по одному: придержанный учёт ([`HELD`]) общий на процесс.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn env(name: &str, kind: Kind) -> Env {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-deferred")
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        Env {
            kind,
            agent: Agent::Kimi,
            started: std::time::Instant::now(),
            cwd: root.clone(),
            root: root.clone(),
            solution: None,
            home: root.join("home"),
            budget: kind.default_budget_ms(),
            agent_ms: None,
            stale: Vec::new(),
            raised: Vec::new(),
            start_hooks: None,
        }
    }

    fn ctx(t: &str) -> Output {
        Output::context("X", t)
    }

    fn at(e: &Env, kind: Kind) -> Env {
        Env { kind, ..e.clone() }
    }

    /// Дайджест старта — первым и заменяет прежний; повтор той же подсказки не добавляется;
    /// строка, выданная раньше, не повторяется; выданное снимается с очереди.
    #[test]
    fn order_replace_and_dedupe() {
        let _g = serial();
        let e = env("order", Kind::PreTool);
        push(&e, Some("s1"), &ctx("ZeroAIMemory: для *.sh: LF"));
        push(
            &at(&e, Kind::SessionStart),
            Some("s1"),
            &ctx("## Дайджест 1"),
        );
        push(
            &at(&e, Kind::SessionStart),
            Some("s1"),
            &ctx("## Дайджест 2"),
        );
        push(&e, Some("s1"), &ctx("ZeroAIMemory: для *.sh: LF"));
        push(
            &at(&e, Kind::PostTool),
            Some("s1"),
            &ctx("ZeroAIMemory: для *.sh: LF\nZeroAIMemory: ошибка разбиралась"),
        );
        // нет сессии и пустой вывод — ничего
        push(&e, None, &ctx("без сессии"));
        push(&e, Some("s1"), &Output::Empty);
        let t = take(&at(&e, Kind::Prompt), Some("s1"), 7000);
        assert_eq!(
            t,
            "## Дайджест 2\n\nZeroAIMemory: для *.sh: LF\n\nZeroAIMemory: ошибка разбиралась"
        );
        assert!(!path(&e, "s1").exists(), "выданное снято с очереди");
        assert_eq!(take(&at(&e, Kind::Prompt), Some("s1"), 7000), "");
    }

    /// Не влезшее ждёт следующего `prompt`; первая запись больше бюджета — обрезается.
    #[test]
    fn budget_keeps_rest_and_cuts_oversized_first() {
        let _g = serial();
        let e = env("budget", Kind::PostTool);
        push(&e, Some("s"), &ctx(&"a".repeat(60)));
        push(&e, Some("s"), &ctx(&"b".repeat(60)));
        let p = at(&e, Kind::Prompt);
        assert_eq!(take(&p, Some("s"), 100), "a".repeat(60));
        assert_eq!(take(&p, Some("s"), 100), "b".repeat(60));
        let long = "строка подсказки\n".repeat(40);
        push(&at(&e, Kind::SessionStart), Some("s"), &ctx(&long));
        let t = take(&p, Some("s"), 200);
        assert!(output::size_in(&t, Agent::Kimi) <= 200, "{t}");
        assert!(
            t.starts_with("строка подсказки\n") && t.contains("обрезаны"),
            "{t}"
        );
        assert!(!path(&e, "s").exists());
    }

    /// Старше суток — отбрасывается без выдачи и учёта; учёт выданного — при выдаче.
    #[test]
    fn ttl_and_tokens_on_delivery() {
        let _g = serial();
        let e = env("ttl", Kind::PreTool);
        let old = Item {
            at: Timestamp(Timestamp::now().0 - DEFER_TTL.as_millis() as u64 - 1000),
            kind: "pre-tool".into(),
            text: "старое".into(),
            tokens: vec![TokenLine {
                e: cache::TOKENS_PRE_TOOL.into(),
                t: 3,
            }],
        };
        cache::write_json_file(&path(&e, "s"), &vec![old]).unwrap();
        hold_tokens(TokenLine {
            e: cache::TOKENS_PRE_TOOL.into(),
            t: 7,
        });
        push(&e, Some("s"), &ctx("свежее"));
        let p = at(&e, Kind::Prompt);
        assert!(
            !cache::tokens_path(&p, "s").exists(),
            "учёт — не при записи"
        );
        assert_eq!(take(&p, Some("s"), 7000), "свежее");
        let q = std::fs::read_to_string(cache::tokens_path(&p, "s")).unwrap();
        assert_eq!(q.trim(), r#"{"e":"pre_tool","t":7}"#);
        // не Kimi — очередь не читается
        let claude = Env {
            agent: Agent::Claude,
            ..p.clone()
        };
        push(&e, Some("s2"), &ctx("x"));
        assert_eq!(take(&claude, Some("s2"), 7000), "");
        assert!(path(&e, "s2").exists());
    }

    #[test]
    fn join_puts_pending_first() {
        let o = join("UserPromptSubmit", "отложенное", ctx("подсказка"));
        assert_eq!(
            o,
            Output::context("UserPromptSubmit", "отложенное\n\nподсказка")
        );
        let o = join("UserPromptSubmit", "отложенное", Output::Empty);
        assert_eq!(o, Output::context("UserPromptSubmit", "отложенное"));
        assert_eq!(join("E", " ", Output::Empty), Output::Empty);
        assert_eq!(
            budget(Agent::Kimi, room(true, false)),
            output::KIMI_MAX_BYTES - PROMPT_ROOM
        );
        assert_eq!(
            budget(Agent::Kimi, room(false, true)),
            output::KIMI_MAX_BYTES
        );
        // M8.4: справке препроцессинга — 4500 байт, отложенному — 3000
        assert_eq!(budget(Agent::Kimi, room(true, true)), 3000);
        assert_eq!(kept(Agent::Claude, true), 0);
        assert_eq!(kept(Agent::Kimi, false), PROMPT_ROOM);
        assert_eq!(kept(Agent::Kimi, true), DEEP_ROOM);
    }
}
