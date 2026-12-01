//! `zam hook prompt` (`UserPromptSubmit`, бюджет 250 мс; §10.3): `/recall(prompt)` — 0–3
//! подсказки или тишина. Серверу уходят первые [`PROMPT_SEND_MAX`] байт промпта (сервер ищет
//! по первым 512 символам). Каждый промпт освежает `session.json` (текущая сессия для CLI).
//!
//! M4.5: в журнал сессии (ключ `session_journal`) — `Ev::Prompt {len}` (только длина, §9.1);
//! очередь изменённых файлов сессии уходит `POST /files/changed` параллельно с `/recall` в
//! том же бюджете ([`cache::flush_changed`]), очередь учёта выданных токенов — так же
//! ([`cache::flush_tokens`], §9.5).
//!
//! M6.6 §3.3 (замечание 22): пересланное сообщение — отчёт субагента, сообщение агента,
//! уведомление фоновой задачи ([`zam_core::text::is_relayed_message`]) — не слова человека: без
//! `/recall` и без `Ev::Prompt` в журнале сессии; очереди файлов и токенов уходят как прежде
//! **[решение координатора; журнал — решение исполнителя, задача 2]**. Сервер отвечает на такие
//! сообщения тишиной и сам — для клиентов 0.0.12.
//!
//! M7.5 §8.9 п. 3: кэш триггеров `triggers.json` старше [`cache::TRIGGERS_FRESH`] (5 мин; или
//! помеченный устаревшим записью insight через `zam`, другого сервера или решения) хук сверяет с
//! сервером условным `GET /triggers` (`If-None-Match`; обычно 304) — параллельно `/recall` и
//! очередям, в том же сроке хука; не успел или сбой — кэш прежний, строка в журнал. Только при
//! включённом `pre_tool` (кэш нужен ему); сверка идёт и у пересланного сообщения, как очереди.
//!
//! M8 (Kimi Code): вывод прочих хуков сессии, который Kimi до модели не доводит, — первым
//! текстом вывода ([`deferred::take`]: дайджест старта, подсказки `pre-tool` и `post-tool`), без
//! сети и при выключенных подсказках запроса; `/recall(prompt)` получает остаток канала.
//!
//! M8.4 §3 (локальный препроцессинг запроса): `hooks.preprocess.on` в кэше `hooks.json`
//! ([`super::Settings::preprocess`]) — `/recall` с `deep: true`, промпт до [`PROMPT_DEEP_MAX`]
//! байт, ответ ждётся `budget_ms + 1500` мс от старта хука своим клиентом
//! ([`super::Env::client_until`]); очереди, сверка кэша триггеров и отложенный вывод Kimi —
//! прежние, в бюджете хука. Место справки — `output_limit` (канал агента минус отложенный
//! вывод; у Kimi справке не меньше [`deferred::DEEP_ROOM`]): сервер укладывает справку в
//! него. Только если срок хука запроса у агента вмещает это ожидание
//! ([`agent_timeout`]): старый срок (2 с, хуки до `zam init` 0.0.25) или неизвестный — `deep` не
//! уходит, запрос прежний (250 мс) и строка в журнал: справку препроцессинга за 1,5 с сервер не
//! соберёт (срок у него — не меньше 5 с), а ожидание её до срока агента оставило бы агента и без
//! обычных подсказок **[решение исполнителя M8.4]**; агенту об этом говорит дайджест старта.
//! Пересланное сообщение — без `/recall` вовсе; старый сервер `hooks.preprocess` не шлёт.
//!
//! M8.5 §3 п. 4 («Чистый контекст»): большой контекст сессии — строка «контекст ~N тыс. токенов —
//! новую задачу начните с `/clear`» последней в выводе, не чаще раза в N запросов
//! ([`context_hint`]; оценка — без сети, своим сроком, до запросов); её место вычитается из
//! `output_limit` вместе с отложенным выводом Kimi.
//!
//! M8.5 (Kimi Code, сжатие посреди хода): метка сжатия сессии ([`deferred::compacted`], её ставит
//! `checkpoint` на `PreCompact`/`PostCompact`) — `/recall {event: recovery}` параллельно
//! `/recall(prompt)` в том же бюджете ([`recovery`]); пакет восстановления — первым текстом, на
//! месте отложенного вывода (канал минус место ответа запроса: при `deep` справке остаётся
//! `DEEP_ROOM`), очередь отложенного ждёт следующего запроса. Ключ `recovery` выключен — пакета
//! нет. Сервер не ответил — метка остаётся до следующего запроса.
use std::time::Duration;

use serde_json::json;

use super::agent_timeout;
use super::cache;
use super::context_hint;
use super::deferred;
use super::input::Input;
use super::journal::{self, Ev};
use super::output::Output;
use super::{Env, Flag, HTTP_RESERVE_MS, Kind, Settings, head_bytes};
use crate::client::{Client, read_json};

/// Предел промпта в запросе, байт (512 символов — не больше 2 КиБ UTF-8).
pub const PROMPT_SEND_MAX: usize = 2048;
/// Предел промпта в запросе с препроцессингом, байт (M8.4 §3: модель видит запрос целиком).
pub const PROMPT_DEEP_MAX: usize = 16 * 1024;

pub fn run(env: &Env, inp: &Input, s: &Settings) -> Output {
    let session = inp.session_id.as_deref();
    let raw = inp.str("prompt").unwrap_or_default();
    // отчёт субагента и уведомление фоновой задачи — не промпт человека (M6.6 §3.3)
    let relayed = zam_core::text::is_relayed_message(raw);
    if let Some(id) = session {
        cache::write_current_session(env, id);
        if s.flag_on(Flag::SessionJournal) && !relayed {
            let len = raw.chars().count();
            journal::note(env, id, &Ev::Prompt { len });
        }
    }
    let prompt = Some(raw.trim()).filter(|p| !p.is_empty() && !relayed && s.on(Kind::Prompt));
    // препроцессинг (M8.4 §3): ожидание справки, если срок хука у агента его вмещает
    let deep = prompt.and_then(|_| deep_wait(env, session, s));
    // подсказка о большом контексте (M8.5 §3 п. 4): без сети, своим сроком — до запросов
    let hint = context_hint::line(env, inp, s, relayed || raw.trim().is_empty());
    // Kimi Code (M8): отложенный вывод сессии (дайджест старта, подсказки инструментов) — первым
    // текстом, без сети; подсказкам запроса — остаток канала, не меньше `PROMPT_ROOM`, справке
    // препроцессинга — не меньше `DEEP_ROOM` (M8.4). До проверки очереди учёта: учёт
    // выданного уходит этим же вызовом
    let room = deferred::room(prompt.is_some(), deep.is_some());
    let budget = deferred::budget(env.agent, room);
    // Kimi Code (M8.5): контекст сжат посреди хода — пакет восстановления на месте отложенного
    // вывода (очередь ждёт следующего запроса)
    let recover = (deferred::compacted(env, session) && s.flag_on(Flag::Recovery))
        .then(|| budget.saturating_sub(RECOVERY_SEP));
    let pending = if recover.is_some() {
        String::new()
    } else {
        deferred::take(env, session, budget)
    };
    // место строки о контексте — тоже вне ответа сервера
    let kept = match &hint {
        Some(h) => format!("{pending}\n\n{h}"),
        None => pending.clone(),
    };
    let (out, recovered) = fetch(env, inp, s, prompt, deep, &kept, recover);
    let first = recovered.unwrap_or(pending);
    with_hint(&inp.event, deferred::join(&inp.event, &first, out), hint)
}

/// Запас на разделитель между пакетом восстановления и подсказками запроса, байт.
const RECOVERY_SEP: usize = 4;

/// Вывод `prompt` со строкой о контексте последней (M8.5 §3 п. 4): у Claude Code — ещё и
/// человеку ([`Output::ContextNote`]).
fn with_hint(event: &str, out: Output, hint: Option<String>) -> Output {
    let Some(h) = hint else {
        return out;
    };
    let text = match out.context_text() {
        Some(t) if !t.trim().is_empty() => format!("{}\n\n{h}", t.trim_end()),
        _ => h.clone(),
    };
    Output::ContextNote {
        event: event.to_string(),
        text,
        note: h,
    }
}

/// Ожидание справки препроцессинга от старта хука, мс (M8.4 §3): препроцессинг включён (кэш
/// `hooks.json`) и срок хука запроса у агента вмещает `budget_ms + 1500` мс с запасом; иначе
/// `None` — прежний запрос в бюджете хука и строка в журнал.
fn deep_wait(env: &Env, session: Option<&str>, s: &Settings) -> Option<u64> {
    let p = s.preprocess.filter(|p| p.on)?;
    let wait = agent_timeout::deep_wait_ms(p.budget_ms);
    let agent = agent_timeout::for_session(env, session);
    if agent_timeout::fits(agent, wait) {
        return Some(wait);
    }
    let have = agent.map_or_else(|| "неизвестен".to_string(), |ms| format!("{ms} мс"));
    env.log(&format!(
        "препроцессинг: срок хука запроса у агента {have}, нужно не меньше {} мс — обычные \
         подсказки (zam init, новая сессия агента)",
        wait + agent_timeout::AGENT_RESERVE_MS
    ));
    None
}

/// Сетевая часть: `/recall(prompt)`, очереди и сверка кэша триггеров (см. модуль); `deep` —
/// ожидание справки препроцессинга, мс; `pending` — отложенный текст, который пойдёт в вывод
/// перед подсказками (его место вычитается из канала); `recover` — пакет восстановления Kimi
/// Code после сжатия (M8.5) в пределе стольких байт: его место тоже вычитается из канала
/// подсказок, а сам пакет — второй частью ответа (`None` — сервер не ответил, метка остаётся).
fn fetch(
    env: &Env,
    inp: &Input,
    s: &Settings,
    prompt: Option<&str>,
    deep: Option<u64>,
    pending: &str,
    recover: Option<usize>,
) -> (Output, Option<String>) {
    let session = inp.session_id.as_deref();
    let queued =
        env.solution.is_some() && session.is_some_and(|id| cache::changed_path(env, id).is_file());
    let tokens = cache::tokens_queued(env, session);
    // кэш триггеров нужен только `pre-tool` (M7.5 §8.9 п. 3)
    let pre_on = s.on(Kind::PreTool);
    if prompt.is_none()
        && recover.is_none()
        && !queued
        && !tokens
        && !(pre_on && cache::triggers_stale(env, None))
    {
        return (Output::Empty, None);
    }
    // справка препроцессинга (M8.4 §3) — своим сроком от старта хука; без адреса или токена
    // клиента не будет и в бюджете хука
    let deep_client = match deep.filter(|_| prompt.is_some()) {
        Some(ms) => {
            let at = env.started + Duration::from_millis(ms.saturating_sub(HTTP_RESERVE_MS));
            let Some(c) = env.client_until(at) else {
                return (Output::Empty, None);
            };
            Some(c)
        }
        None => None,
    };
    // очереди, сверка триггеров и обычный `/recall` — в бюджете хука
    let client = env.client();
    let Some(base) = client.as_ref().or(deep_client.as_ref()).map(Client::base) else {
        return (Output::Empty, None);
    };
    // место пакета восстановления — вне ответа запроса
    let kept = recover.map_or(0, |m| m + RECOVERY_SEP);
    let refresh = pre_on && cache::triggers_stale(env, Some(base));
    std::thread::scope(|sc| {
        let c = client.as_ref();
        // сверка кэша триггеров — параллельно `/recall`, в общем сроке хука
        let trig = c
            .filter(|_| refresh)
            .map(|c| sc.spawn(move || cache::refresh_triggers(env, c, false)));
        let flush = c
            .filter(|_| queued)
            .map(|c| sc.spawn(move || cache::flush_changed(env, c, session)));
        // очередь учёта локального вывода (M4.5 §9.5) — тем же сетевым вызовом хука
        let flush_tokens = c
            .zip(session)
            .filter(|_| tokens)
            .map(|(c, id)| sc.spawn(move || cache::flush_tokens(env, c, id)));
        // пакет восстановления Kimi после сжатия (M8.5) — параллельно `/recall(prompt)`
        let rec = c
            .zip(session)
            .zip(recover)
            .map(|((c, id), max)| sc.spawn(move || recovery(env, c, s, id, max)));
        let out = match (prompt, &deep_client, c) {
            (Some(p), Some(dc), _) => recall(env, inp, dc, p, true, pending, kept),
            (Some(p), None, Some(c)) => recall(env, inp, c, p, false, pending, kept),
            _ => Output::Empty,
        };
        let recovered = match rec.map(|h| h.join()) {
            None => None,
            Some(Ok(v)) => v,
            Some(Err(_)) => {
                env.log("recall(recovery): паника");
                None
            }
        };
        if let Some(h) = flush
            && h.join().is_err()
        {
            env.log("files/changed: паника");
        }
        if let Some(h) = flush_tokens
            && h.join().is_err()
        {
            env.log("sessions(tokens): паника");
        }
        match trig.map(|h| h.join()) {
            None => {}
            Some(Ok(Ok((_, warnings)))) => {
                for w in warnings {
                    env.log(&format!("триггеры: предупреждение сервера: {w}"));
                }
            }
            Some(Ok(Err(e))) => env.log(&format!("кэш триггеров не обновлён ({})", e.reason())),
            Some(Err(_)) => env.log("кэш триггеров: паника"),
        }
        (out, recovered)
    })
}

/// Пакет восстановления Kimi Code после сжатия посреди хода (M8.5): `/recall {event:
/// recovery}` сессии (задачи с `next_step`, «Прошлая работа», ответы, решения; новая эпоха
/// `session_seen`) в пределе `max` байт, за ним — сводка журнала сессии (как у `SessionStart
/// compact` Claude Code и Codex, ключ `session_journal`). Сервер ответил — метка сжатия снимается
/// (и при пустом тексте: контрольная группа, нечего сказать); не ответил — `None`, метка остаётся
/// до следующего запроса.
fn recovery(env: &Env, client: &Client, s: &Settings, session: &str, max: usize) -> Option<String> {
    let tail = if s.flag_on(Flag::SessionJournal) {
        journal::render_summary(&journal::summarize(&journal::read(&env.root, session)))
    } else {
        String::new()
    };
    let body = json!({
        "event": "recovery",
        "session_id": session,
        "solution": env.solution.as_ref().map(|x| x.id.clone()),
        // хук (не явный вызов): срок сервера — бюджет хуков, карта кода — по `[hooks] code_map`
        "code_map": s.client.get(Flag::CodeMap) != Some(false),
        "output_limit": super::output::output_limit_kept(
            env.agent,
            &tail,
            super::output::channel_max(env.agent).saturating_sub(max),
        ),
    });
    match client.post_json("/recall", &body).and_then(read_json) {
        Ok(v) => {
            for w in cache::strings(&v["warnings"]) {
                env.log(&format!("recall(recovery): предупреждение сервера: {w}"));
            }
            cache::note_holdout(env, Some(session), &v);
            super::deferred::clear_compacted(env, session);
            let text = v["text"].as_str().unwrap_or_default().trim_end();
            Some(match (text.is_empty(), tail.trim().is_empty()) {
                (_, true) => text.to_string(),
                (true, false) => tail.trim().to_string(),
                (false, false) => format!("{text}\n\n{}", tail.trim()),
            })
        }
        Err(e) => {
            env.log(&format!("recall(recovery): {e}"));
            None
        }
    }
}

/// `/recall(prompt)`; `deep` — с препроцессингом (M8.4 §3): `deep: true` и промпт до
/// [`PROMPT_DEEP_MAX`] байт; `kept` — единицы канала, оставленные пакету восстановления (M8.5).
fn recall(
    env: &Env,
    inp: &Input,
    client: &Client,
    prompt: &str,
    deep: bool,
    pending: &str,
    kept: usize,
) -> Output {
    let max = if deep {
        PROMPT_DEEP_MAX
    } else {
        PROMPT_SEND_MAX
    };
    let mut body = json!({
        "event": "prompt",
        "session_id": inp.session_id,
        "solution": env.solution.as_ref().map(|x| x.id.clone()),
        "prompt": head_bytes(prompt, max),
        // предел канала агента (ревью 8a M6, C1) без отложенного текста Kimi Code (M8) и без
        // места пакета восстановления после сжатия (M8.5)
        "output_limit": super::output::output_limit_kept(env.agent, pending, kept),
    });
    if deep {
        body["deep"] = json!(true);
    }
    match client.post_json("/recall", &body).and_then(read_json) {
        Ok(v) => {
            for w in cache::strings(&v["warnings"]) {
                env.log(&format!("recall(prompt): предупреждение сервера: {w}"));
            }
            // итог препроцессинга, кроме справки и тишины, — в журнал (без текста запроса)
            if let Some(o) = v["preprocess"]["outcome"]
                .as_str()
                .filter(|o| !matches!(*o, "ok" | "empty" | "skipped"))
            {
                env.log(&format!("препроцессинг: итог {o}"));
            }
            // контрольная группа A/B (M6 §12): маркер сессии
            cache::note_holdout(env, inp.session_id.as_deref(), &v);
            Output::context(&inp.event, v["text"].as_str().unwrap_or_default())
        }
        Err(e) => {
            env.log(&format!("recall(prompt): {e}"));
            Output::Empty
        }
    }
}
