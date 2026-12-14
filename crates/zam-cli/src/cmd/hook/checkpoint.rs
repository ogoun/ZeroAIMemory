//! `zam hook checkpoint` (`Stop`, `PreCompact`, `PostCompact`, `SessionEnd`; бюджет — 10 000 мс
//! на `Stop`, 20 000 мс на `PreCompact`, `PostCompact`, `SessionEnd` ([`super::Kind::budget_ms`]),
//! не больше срока хука у агента минус 1000 мс; R1; M6 §8а).
//!
//! **Напоминания `Stop`** (R1, M4.5 §3, §9.3; M8.7 §4.2 — повторяемые, с охлаждением): вид
//! напоминания решается по локальным данным ([`plan`]: маркер правок, журнал сессии, `shown`), и
//! только если какой-то вид возможен, хук спрашивает `GET /sessions/{id}` (его ответ — и в кэш
//! задач сессии [`tasks::save`]). Виды:
//! 1. **Задача устарела** ([`R_TASK`]): задача сессии (`session_tasks`, у старого сервера —
//!    `claimed_tasks` с `updated_at`) в `in_progress`, шаг старше [`TASK_REMIND_MIN`] мин, и в
//!    журнале после `max(updated_at, прошлое напоминание)` не меньше [`TASK_REMIND_EVENTS`] событий
//!    работы (`Read`, `Edit`, `Cmd`, ошибка, субагент) — строка [`task_stale_line`], до двух задач.
//!    Охлаждение — [`REMIND_COOLDOWN_MIN`] мин от прошлого напоминания этого вида (ключ клиента
//!    `[hooks] remind_cooldown_min`, 1..=1440; время — в `Shown::remind`); правка задачи в журнале
//!    (`Ev::MemoryWrite {kind: task}`, MCP или `zam`) моложе [`TASK_REMIND_MIN`] мин — напоминания
//!    нет и запроса нет.
//! 2. **Работа без задачи** ([`R_NO_TASK`]): сервер прислал `session_tasks` (M8.7), задач сессии в
//!    работе нет, работа идёт не меньше [`NO_TASK_MIN`] мин и в журнале не меньше
//!    [`NO_TASK_EVENTS`] событий работы — [`NO_TASK_LINE`], один раз за сессию (старый сервер
//!    знает только захваченные задачи — без этого вида). Окно (M8.10 §17.6а) — от последней
//!    правки задачи в журнале (`Ev::MemoryWrite {kind: task}`), без правок — от первой работы:
//!    закрыла задачу и вскоре остановилась — ни строки, ни запроса.
//! 3. **Прежние**: [`REMINDER`] — в сессии были правки (маркер `edits-<сессия>`, пишет
//!    `pre-tool`), а `memory_writes == 0`, один раз за сессию (`Shown::reminded`); сервер без
//!    `updated_at` у задач (до M8.7) — и прежняя строка «обнови next_step задачи `k:<id>`»
//!    ([`task_line`], захваченная `in_progress`, тоже один раз); пара «ошибка → исправление» без
//!    записи insight после неё (M4.5 §9.3, ключ `session_journal`) — `fix_line`, один раз на пару;
//!    запись нужна только для новой повторно полезной ловушки, подходящие триггеры выбираются по пользе.
//!
//! Сервер недоступен (сеть, тайм-аут) — не напоминать (R1). Сессии на сервере нет (404), а
//! маркер правок есть — напоминать: ложное напоминание раз за сессию дешевле пропущенного (fix
//! round 2; отменяет m-4 round 1). Заголовки задач и знаний в напоминании — с маской секретов
//! `zam-secrets` до обрезки (задача 5 M7.1, [`shown_title`]). `stop_hook_active == true` —
//! ничего. Вывод — `{"decision": "block", "reason": …}`: все строки одним блоком.
//!
//! На `PreCompact` у Claude Code (M8.5 §3 п. 3, «сжатие с опорой на память») — простой текст
//! [`compact_instruction`]: Claude Code берёт stdout `PreCompact` как инструкцию для сводки
//! сжатия (сверено с документацией хуков Claude Code 2.1). Сводка короткая — цель, решения,
//! открытые вопросы; состояние работы передаст память; задачи сессии в работе — строками (из
//! `GET /sessions/{id}` параллельно очередям и эпохе; сервер не ответил — без них). M8.7 §4.1:
//! свежий шаг — с временем («next_step (от HH:MM UTC)»), устаревший (старше `task_stale_min`) —
//! просьба описать фактическое состояние работы, а не этот шаг, и первым делом после сжатия
//! обновить задачу; старый сервер без `updated_at` — прежний текст.
//! У Codex и Kimi Code на `PreCompact` — пусто (Codex берёт инструкцию из `compact_prompt`
//! проектного `.codex/config.toml`, его пишет `zam init --compact`; только при локальном
//! сжатии — у провайдера с удалённым сжатием, как OpenAI, сводку строит сервер).
//! M4.5: `PreCompact` пишет в журнал сессии `Ev::Compact {trigger}` (ключ `session_journal`);
//! на `Stop` и `PreCompact` очередь изменённых файлов сессии уходит `POST /files/changed`
//! параллельно с `GET /sessions/{id}` в том же бюджете ([`cache::flush_changed`]).
//! M6 §7.2: на `PreCompact` — новая эпоха `session_seen` отдельным `POST /sessions {id,
//! new_epoch: true}` параллельно с очередями, в том же бюджете ([`new_epoch`]): выданное до
//! сжатия контекста больше не считается выданным. Старый сервер отвечает 400 (неизвестное
//! поле) — хук молча продолжает без эпохи.
//! M6 §12: `hooks.checkpoint_impact = true` (клиент, по умолчанию выключен) — к напоминанию
//! `Stop` до [`IMPACT_LINES_MAX`] строк «правка затрагивает `<путь>[#<символ>]` → `i:<id>` «…»»
//! **внутри** того же единственного напоминания ([`impact_lines`]). Вход — пути правок сессии
//! из журнала (`Ev::Edit`, новые первыми) и из очереди изменённых файлов (с хэшами символов, если
//! они есть), до [`IMPACT_FILES_MAX`] файлов ([`impact_files`]); оба читает поток влияния,
//! очередь — до её отправки (`flush_changed` ждёт этого до [`IMPACT_READ_WAIT`]).
//! `POST /code/impact` идёт параллельно с `GET /sessions/{id}` со своим сроком [`IMPACT_MS`]
//! внутри бюджета хука; не ответил — без строк (причина — в `hooks.log`). Сами строки напоминания
//! не вызывают (`decision: block` — по прежним условиям); сессия контрольной группы A/B
//! (`holdout` в `GET /sessions/{id}`) их не получает.
//! M5.6 §5: были правки в сессии — после запросов хука запуск фоновой
//! `zam code sync --background`, если пора ([`crate::cmd::code::auto::maybe_spawn_sync`]).
//! M6 §8а: снимок сессии из журнала агента ([`snapshot_queue`]) — в своём потоке параллельно
//! остальным запросам хука, со сроком `hooks.snapshot_ms` на сборку и `PUT` в остатке бюджета:
//! `decision: block` у `Stop` его не ждёт дольше этого. `PostCompact` и `SessionEnd` — без вывода;
//! `SessionEnd` ставит сессии `ended_at` (`PATCH /sessions/{id} {ended: true}`) и при выключенном
//! снимке; не удалось (сеть, срок, 5xx) — метка `endq-*`, её отправит следующий `session-start`
//! (M7.6 §9.4 п. 2, [`snapshot_queue::end_session`]).
use std::time::Duration;

use serde_json::{Value, json};

use super::cache;
use super::input::Input;
use super::journal::{self, Ev, Timestamp};
use super::output::Output;
use super::snapshot_queue;
use super::tasks::{self, Task};
use super::{Env, Flag, Kind, Settings, encode_segment, shown_title};
use crate::client::{Client, EXIT_NOT_FOUND, read_json};

/// Срок `POST /code/impact` внутри бюджета `checkpoint`, мс (M6 §12; повторы при сбое сети — в
/// нём).
pub const IMPACT_MS: u64 = 1000;
/// Охлаждение повторяемого напоминания `Stop` одного вида, мин (M8.7 §4.2,
/// `remind_cooldown_min`).
pub const REMIND_COOLDOWN_MIN: u64 = 60;
/// Шаг задачи старше — повод напомнить на `Stop`, мин (M8.7 §4.2).
pub const TASK_REMIND_MIN: u64 = 60;
/// Событий работы в журнале после шага задачи и прошлого напоминания — не меньше (M8.7 §4.2).
pub const TASK_REMIND_EVENTS: usize = 20;
/// Работа без задачи: не меньше минут (M8.7 §4.2).
pub const NO_TASK_MIN: u64 = 60;
/// Работа без задачи: не меньше событий работы в журнале (M8.7 §4.2).
pub const NO_TASK_EVENTS: usize = 50;
/// Задач в напоминании о застое.
const TASK_REMIND_MAX: usize = 2;
/// Ключ вида «задача устарела» в `Shown::remind`.
pub const R_TASK: &str = "task_stale";
/// Ключ вида «работа без задачи» в `Shown::remind`.
pub const R_NO_TASK: &str = "no_task";
/// Ключ напоминания о паре «ошибка → исправление» в `Shown::remind` (момент пары).
pub const R_FIX: &str = "fix";
/// Строка вида «работа без задачи» (M8.7 §4.2).
/// M8.10 §17.6а: форма для CLI, как у [`REMINDER`] — у Codex без MCP подсказка не ведёт к
/// инструменту, которого нет.
pub const NO_TASK_LINE: &str = "ZeroAIMemory: долгая многошаговая работа без задачи памяти — заведи \
задачу (`zam task new`; MCP: `memory_log kind=task`) с next_step и веди статус на вехах.";
/// Файлов во входе влияния.
pub const IMPACT_FILES_MAX: usize = 20;
/// Строк влияния в напоминании.
pub const IMPACT_LINES_MAX: usize = 3;
/// Предел тела запроса влияния, байт: больше — у самых старых файлов снимаются символы.
const IMPACT_BODY_MAX: usize = 64 * 1024;
/// Предел заголовка записи в строке влияния, символов.
const IMPACT_TITLE_MAX: usize = 60;
/// Ожидание отправки очереди изменённых, пока поток влияния её прочтёт (обычно — микросекунды).
const IMPACT_READ_WAIT: Duration = Duration::from_millis(50);

/// Текст напоминания.
pub const REMINDER: &str = "ZeroAIMemory: в этой сессии были правки файлов, а в память ничего не \
записано. Если сделано что-то значимое, запиши итоги: изменение — `zam log changelog` \
(MCP: memory_log), открытие, ловушку или провал — `zam log insight`. Если записывать нечего — \
просто заверши работу.";

/// Инструкция сводки сжатия (M8.5 §3 п. 3) — только `PreCompact` Claude Code (его простой
/// stdout — инструкция для сводки; Codex берёт свою из `compact_prompt`, `zam init --compact`;
/// Kimi Code вывода `PreCompact` не читает) при включённом `checkpoint`.
fn compact_instruction_wanted(env: &Env, inp: &Input, s: &Settings) -> bool {
    inp.event == "PreCompact" && env.agent == super::Agent::Claude && s.on(Kind::Checkpoint)
}

/// Основа инструкции сводки сжатия (M8.5 §3 п. 3; текст v2 — M9.2): состояние работы отделено
/// от новых поручений, решения сохраняются с причинами, а ссылки и точные детали — дословно.
pub const COMPACT_INSTRUCTION: &str = "Сводка для продолжения работы — короткая (до 2500 знаков), по убыванию важности: 1) цель пользователя и ограничения; 2) «Задача на момент ЧЧ:ММ UTC»: что сделано, что идёт, следующий шаг — это состояние на момент сжатия, а не новое поручение; 3) решения — каждое с причиной («потому что …»); 4) дословно: пути файлов со строкой, команды, точный текст ошибок, числа вместе с тем, что они значат; 5) открытые вопросы человеку. Слова человека в кавычках — только дословно и с указанием сообщения, иначе пометь «(пересказ)». Ход рассуждений, вывод инструментов и отвергнутые гипотезы отбрось, но одной строкой «Отброшено: …» назови, что именно. Ссылки на записи памяти (k:…, i:…, c:…, n:…) сохрани дословно: подробности работы память ZeroAIMemory передаст после сжатия сама. Не подражай стилю прежних сводок.";

/// Задач в инструкции сводки.
const COMPACT_TASKS_MAX: usize = 2;

/// Инструкция сводки сжатия: [`COMPACT_INSTRUCTION`] и строки задач сессии `in_progress`/`blocked`
/// из ответа `GET /sessions/{id}` ([`tasks::parse`]: `session_tasks`, у старого сервера —
/// `claimed_tasks`) на момент `now` (секунды Unix): свежий шаг — с временем, устаревший — просьба
/// описать фактическое состояние (M8.7 §4.1, [`compact_task_line`]); заголовки и шаги — с маской
/// секретов.
pub fn compact_instruction(v: &Value, now: u64) -> String {
    let info = tasks::parse(v);
    let lines = info
        .tasks
        .iter()
        .filter(|t| t.active())
        .map(|t| compact_task_line(t, now, info.stale_min))
        .take(COMPACT_TASKS_MAX);
    std::iter::once(COMPACT_INSTRUCTION.to_string())
        .chain(lines)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Строка задачи в инструкции сводки (M8.7 §4.1): шаг старше `stale_min` минут
/// ([`Task::stale`]) — «её next_step от `<YYYY-MM-DD HH:MM>` UTC устарел — … опиши фактическое
/// состояние работы … после сжатия первым делом обнови задачу»; свежий — «next_step (от HH:MM
/// UTC): «…»»; без `updated_at` (старый сервер) — прежний текст; без шага — просьба назвать его.
pub fn compact_task_line(t: &Task, now: u64, stale_min: u64) -> String {
    let (id, title) = (&t.id, shown_title(&t.title, 60));
    if let Some(at) = t.updated_at.filter(|_| t.stale(now, stale_min)) {
        let (what, not_it) = match t.next_step {
            Some(_) => ("её next_step", ", а не этот next_step,"),
            None => ("её шаг", ""),
        };
        return format!(
            "Задача в работе — k:{id} «{title}»: {what} от {} UTC устарел — сессия работала \
             после. В сводке опиши фактическое состояние работы (что сделано, что идёт сейчас, что \
             дальше){not_it} и отметь: после сжатия первым делом обнови задачу.",
            tasks::ymd_hm(at)
        );
    }
    match (&t.next_step, t.updated_at) {
        (Some(n), Some(at)) => format!(
            "Задача в работе — k:{id} «{title}», next_step (от {} UTC): «{}».",
            tasks::hh_mm(at),
            shown_title(n, 160)
        ),
        (Some(n), None) => format!(
            "Задача в работе — k:{id} «{title}», next_step: «{}».",
            shown_title(n, 160)
        ),
        (None, _) => {
            format!("Задача в работе — k:{id} «{title}»: в сводке назови её следующий шаг.")
        }
    }
}

/// Строка напоминания «задача устарела» (M8.7 §4.2): шаг от `at` (секунды Unix), `n` событий
/// работы после.
pub fn task_stale_line(id: &str, at: u64, n: usize) -> String {
    format!(
        "ZeroAIMemory: задача k:{id} — шаг не обновлялся с {} UTC ({n} событий работы после) — \
         обнови status и next_step; веха (этап сделан, прогон запущен или завершён) — повод \
         записать итог (insight experiment).",
        tasks::hh_mm(at)
    )
}

/// Прежняя строка про next_step захваченных задач `in_progress` (до 3) — сервер без
/// `updated_at` у задач (до M8.7); пусто — таких нет.
pub fn task_line(info: &tasks::Info) -> Option<String> {
    let items: Vec<String> = info
        .tasks
        .iter()
        .filter(|t| t.claimed && t.status == "in_progress" && t.updated_at.is_none())
        .map(|t| format!("k:{} («{}»)", t.id, shown_title(&t.title, 60)))
        .take(3)
        .collect();
    (!items.is_empty()).then(|| {
        format!(
            "ZeroAIMemory: обнови next_step задачи {} — `zam task status <k:id> in_progress --next \"…\"` (MCP: memory_update_entry action=status); закончена — status done.",
            items.join(", ")
        )
    })
}

pub fn run(env: &Env, inp: &Input, s: &Settings) -> Output {
    let out = checkpoint(env, inp, s);
    // карта кода (M5.6 §5): после правок сессии — фоновая синхронизация, если пора
    if inp
        .session_id
        .as_deref()
        .is_some_and(|id| cache::had_edits(env, id))
    {
        crate::cmd::code::auto::maybe_spawn_sync(env, s);
    }
    out
}

/// Журнал, очереди и напоминание (см. модуль).
fn checkpoint(env: &Env, inp: &Input, s: &Settings) -> Output {
    let session = inp.session_id.as_deref();
    // Kimi Code (M8.5): сжатие посреди хода — пакет восстановления со следующим `prompt`
    if matches!(inp.event.as_str(), "PreCompact" | "PostCompact")
        && let Some(id) = session
    {
        super::deferred::mark_compacted(env, id);
    }
    if inp.event == "PreCompact"
        && let Some(id) = session
        && s.flag_on(Flag::SessionJournal)
    {
        let trigger = inp
            .str("trigger")
            .unwrap_or("auto")
            .chars()
            .take(32)
            .collect();
        journal::note(env, id, &Ev::Compact { trigger });
    }
    let queued =
        env.solution.is_some() && session.is_some_and(|id| cache::changed_path(env, id).is_file());
    let tokens = cache::tokens_queued(env, session);
    let remind = plan(env, inp, s);
    // влияние диффа (M6 §12): только к напоминанию и не в контрольной группе (её вывод пуст)
    let impact_in = match (remind.as_ref(), env.solution.as_ref()) {
        (Some(p), Some(sol)) if s.checkpoint_impact() && !cache::is_holdout(env, p.session) => {
            Some((sol.id.clone(), p.session))
        }
        _ => None,
    };
    // новая эпоха `session_seen` на сжатии контекста (M6 §7.2)
    let epoch = session.filter(|_| inp.event == "PreCompact");
    // снимок сессии и конец сессии (M6 §8а). Решение о снимке (`snapst-*`, журнал сессии), сам
    // снимок и отправка его очереди — целиком в отдельном потоке, **не** на пути сетевой части:
    // очередь изменённых файлов, напоминание и эпоха не ждут ни одного файла снимка
    let end = session.filter(|_| inp.event == "SessionEnd");
    let snap = session
        .filter(|_| s.session_snapshot())
        .map(|_| snapshot_queue::spawn_checkpoint(env, inp, s));
    if snap.is_none() && end.is_none() {
        return checkpoint_net(env, inp, s, remind, impact_in, queued, tokens, epoch);
    }
    let out = std::thread::scope(|sc| {
        let ended = end.map(|id| sc.spawn(move || snapshot_queue::end_session(env, id)));
        let out = checkpoint_net(env, inp, s, remind, impact_in, queued, tokens, epoch);
        if let Some(h) = ended
            && h.join().is_err()
        {
            env.log("sessions(ended): паника");
        }
        out
    });
    if let Some(done) = snap {
        snapshot_queue::wait_snapshot(env, s, &done);
    }
    out
}

/// Сетевая часть `checkpoint`: очереди, эпоха, напоминание (см. модуль).
#[allow(clippy::too_many_arguments)]
fn checkpoint_net(
    env: &Env,
    inp: &Input,
    s: &Settings,
    remind: Option<Plan<'_>>,
    impact_in: Option<(String, &str)>,
    queued: bool,
    tokens: bool,
    epoch: Option<&str>,
) -> Output {
    let session = inp.session_id.as_deref();
    // инструкция сводки сжатия (M8.5 §3 п. 3): `PreCompact` Claude Code
    let precompact = compact_instruction_wanted(env, inp, s);
    if remind.is_none() && !queued && !tokens && epoch.is_none() && !precompact {
        return Output::Empty;
    }
    let Some(client) = env.client() else {
        return if precompact {
            Output::plain(&compact_instruction(&Value::Null, tasks::now_secs()))
        } else {
            Output::Empty
        };
    };
    std::thread::scope(|sc| {
        // влияние диффа — в своём потоке параллельно с `GET /sessions/{id}`, со своим сроком;
        // очередь изменённых он читает до её отправки (отправка забирает файл очереди)
        let (read_tx, read_rx) = std::sync::mpsc::channel::<()>();
        let impact = impact_in.map(|(sol, id)| {
            let journal_on = s.flag_on(Flag::SessionJournal);
            sc.spawn(move || {
                let queued = cache::peek_changed(env, id);
                let _ = read_tx.send(());
                let events = if journal_on {
                    journal::read(&env.root, id)
                } else {
                    Vec::new()
                };
                let files = impact_files(&events, &queued);
                if files.is_empty() {
                    return Vec::new();
                }
                impact(env, &sol, files)
            })
        });
        let wait_read = impact.is_some();
        let c = &client;
        let flush = queued.then(|| {
            sc.spawn(move || {
                if !wait_read {
                    return cache::flush_changed(env, c, session);
                }
                let _ = read_rx.recv_timeout(IMPACT_READ_WAIT);
                // после ожидания — тем же клиентом: его срок абсолютный, остаток бюджета хука
                cache::flush_changed(env, c, session);
            })
        });
        // очередь учёта локального вывода (M4.5 §9.5)
        let flush_tokens = session
            .filter(|_| tokens)
            .map(|id| sc.spawn(|| cache::flush_tokens(env, &client, id)));
        let bump = epoch.map(|id| sc.spawn(|| new_epoch(env, &client, id)));
        let out = match remind {
            Some(p) => {
                let lines = || match impact {
                    Some(h) => h.join().unwrap_or_else(|_| {
                        env.log("code/impact: паника");
                        Vec::new()
                    }),
                    None => Vec::new(),
                };
                reminder(env, &client, p, lines)
            }
            // `GET /sessions/{id}` — параллельно очередям и эпохе, в том же бюджете; сервер не
            // ответил — инструкция без строки задачи и без строки в `hooks.log`: запрос
            // необязательный, а сбой сети и эпохи журнал уже называет **[решение исполнителя
            // M8.5]**
            None if precompact => {
                let v = session
                    .and_then(|id| {
                        client
                            .get(&format!("/sessions/{}", encode_segment(id)), &[])
                            .and_then(read_json)
                            .ok()
                    })
                    .unwrap_or(Value::Null);
                // контрольная группа A/B (M6 §12): маркер — только по ответу сервера; задачи
                // сессии — в кэш (совет `/clear`, M8.7 §4.4)
                if v.is_object() {
                    cache::note_holdout(env, session, &v);
                    if let Some(id) = session {
                        tasks::save(env, id, &v);
                    }
                }
                Output::plain(&compact_instruction(&v, tasks::now_secs()))
            }
            None => Output::Empty,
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
        if let Some(h) = bump
            && h.join().is_err()
        {
            env.log("sessions(new_epoch): паника");
        }
        out
    })
}

/// Новая эпоха `session_seen` сессии (M6 §7.2; `PreCompact`, а также `session-start` при
/// выключенном в клиенте `recovery`): отдельный запрос, чтобы старый сервер
/// (`deny_unknown_fields` тела) не потерял ничего другого. Молча — только 400 старого сервера
/// про неизвестное поле `new_epoch` ([`old_server_epoch`]); прочее — в `hooks.log` с причиной:
/// `sessions(new_epoch): HTTP <код>: …` (сервер ответил — эпохи нет), `sessions(new_epoch):
/// сеть: …` (сеть, срок запроса — сервер мог успеть её начать: снятый клиентом запрос он
/// дообрабатывает и после выхода хука) или `sessions(new_epoch): бюджет исчерпан до запроса к
/// серверу` (срок хука вышел до отправки — запроса не было, эпохи нет).
pub fn new_epoch(env: &Env, client: &Client, session: &str) {
    let body = serde_json::json!({"id": session, "new_epoch": true});
    match client.post_json("/sessions", &body) {
        Ok(_) => {}
        Err(e) if old_server_epoch(&e) => {}
        Err(e) if e.is_unsent() => env.log(&format!("sessions(new_epoch): {e}")),
        Err(e) => match e.http_status() {
            Some(code) => env.log(&format!("sessions(new_epoch): HTTP {code}: {e}")),
            None => env.log(&format!("sessions(new_epoch): сеть: {e}")),
        },
    }
}

/// 400 старого сервера (v0.0.10-m5.7) на неизвестное поле `new_epoch` тела `POST /sessions`.
fn old_server_epoch(e: &crate::client::CliError) -> bool {
    e.http_status() == Some(400)
        && e.problem
            .as_ref()
            .and_then(|p| p["detail"].as_str())
            .is_some_and(|d| d.contains("new_epoch"))
}

/// Возможные напоминания `Stop` по локальным данным (см. модуль): решение о запросе
/// `GET /sessions/{id}` без сети.
pub struct Plan<'a> {
    pub session: &'a str,
    /// `shown`-файл сессии (охлаждение и однократность видов).
    pub sh: cache::Shown,
    /// Журнал сессии (пустой при выключенном `session_journal`).
    pub events: Vec<(Timestamp, Ev)>,
    /// Были правки, а [`REMINDER`] ещё не было (вид 3).
    pub edits: bool,
    /// Пара «ошибка → исправление» без записи insight после неё, ещё не напоминали: момент пары
    /// (мс Unix) и строка (вид 3).
    pub fix: Option<(u64, String)>,
    /// Вид 1 возможен: охлаждение прошло, событий работы хватает, свежей правки задачи нет.
    pub task: bool,
    /// Вид 2 возможен: работа долгая, событий много, ещё не напоминали.
    pub no_task: bool,
}

/// Событие работы для напоминаний `Stop` (M8.7 §4.2): чтение, правка, команда, ошибка
/// инструмента, субагент.
fn is_work(e: &Ev) -> bool {
    matches!(
        e,
        Ev::Read { .. } | Ev::Edit { .. } | Ev::Cmd { .. } | Ev::Error { .. } | Ev::Subagent { .. }
    )
}

/// Событий работы в журнале позже момента `after` (мс Unix).
fn work_after(events: &[(Timestamp, Ev)], after: u64) -> usize {
    events
        .iter()
        .filter(|(t, e)| t.0 > after && is_work(e))
        .count()
}

/// Минуты → миллисекунды.
fn min_ms(m: u64) -> u64 {
    m.saturating_mul(60_000)
}

/// Напоминания `Stop` по локальным данным (см. модуль; `Stop`, `checkpoint` включён, нет
/// `stop_hook_active`, есть сессия); ни одного возможного — `None` (и запроса нет).
pub fn plan<'a>(env: &Env, inp: &'a Input, s: &Settings) -> Option<Plan<'a>> {
    if inp.event != "Stop"
        || !s.on(Kind::Checkpoint)
        || inp.v["stop_hook_active"].as_bool() == Some(true)
    {
        return None;
    }
    let session = inp.session_id.as_deref()?;
    let sh = cache::read_shown(env, session);
    let events = if s.flag_on(Flag::SessionJournal) {
        journal::read(&env.root, session)
    } else {
        Vec::new()
    };
    plan_at(
        session,
        sh,
        events,
        cache::had_edits(env, session),
        Timestamp::now().0,
        s.remind_cooldown_min(),
    )
}

/// [`plan`] на момент `now` (мс Unix) по `shown`-файлу, журналу и маркеру правок с охлаждением
/// вида 1 `cooldown_min` минут (`[hooks] remind_cooldown_min`, по умолчанию
/// [`REMIND_COOLDOWN_MIN`]); тесты задают своё время.
pub fn plan_at(
    session: &str,
    sh: cache::Shown,
    events: Vec<(Timestamp, Ev)>,
    had_edits: bool,
    now: u64,
    cooldown_min: u64,
) -> Option<Plan<'_>> {
    let edits = had_edits && !sh.reminded;
    let fix = fix_pair(&events).filter(|(at, _)| sh.remind.get(R_FIX).is_none_or(|l| at > l));
    // правка задачи в журнале (MCP `memory_update_entry action=status|claim`, `zam task status`)
    let task_write = events
        .iter()
        .filter(|(_, e)| matches!(e, Ev::MemoryWrite { kind } if kind == "task"))
        .map(|(t, _)| t.0)
        .max();
    let last = sh.remind.get(R_TASK).copied();
    let cooled = last.is_none_or(|t| now.saturating_sub(t) >= min_ms(cooldown_min));
    let fresh_write = task_write.is_some_and(|t| now.saturating_sub(t) < min_ms(TASK_REMIND_MIN));
    let since = last.max(task_write).unwrap_or(0);
    let task = cooled && !fresh_write && work_after(&events, since) >= TASK_REMIND_EVENTS;
    // вид 2 (M8.10 §17.6а): окно — от последней правки задачи в журнале (закрыла задачу и вскоре
    // остановилась — не «работа без задачи»), без правок — от начала журнала
    let from = task_write.unwrap_or(0);
    let first = events
        .iter()
        .find(|(t, e)| t.0 > from && is_work(e))
        .map(|(t, _)| t.0);
    let no_task = !sh.remind.contains_key(R_NO_TASK)
        && first.is_some_and(|f| now.saturating_sub(f) >= min_ms(NO_TASK_MIN))
        && work_after(&events, from) >= NO_TASK_EVENTS;
    (edits || fix.is_some() || task || no_task).then_some(Plan {
        session,
        sh,
        events,
        edits,
        fix,
        task,
        no_task,
    })
}

/// Последняя пара «ошибка → исправление» (§9.3), если после неё в сессии не было записи insight
/// (`Ev::MemoryWrite {kind: insight}`): момент пары (мс Unix) и строка `fix_line`.
fn fix_pair(events: &[(Timestamp, Ev)]) -> Option<(u64, String)> {
    let last_write = events
        .iter()
        .filter(|(_, e)| matches!(e, Ev::MemoryWrite { kind } if kind == "insight"))
        .map(|(t, _)| *t)
        .max();
    let (at, fix) = journal::fixes_at(events).pop()?;
    if last_write.is_some_and(|w| w >= at) {
        return None;
    }
    Some((at.0, fix_text(&fix)))
}

/// Строка о последней паре «ошибка → исправление» (§9.3), если после неё в сессии не было
/// записи insight; пусто — пар нет или уже записано.
#[cfg(test)]
fn fix_line(events: &[(Timestamp, Ev)]) -> Option<String> {
    fix_pair(events).map(|(_, l)| l)
}

/// Текст напоминания о паре: запись нужна только для новой повторно полезной ловушки;
/// подходящие триггеры выбираются по пользе. Шаблон `command_regex` — программа вместе с
/// подкомандой, скриптом или ключом, не голое имя (M8.10 §17.6в п. 4: триггер на голый
/// `python` срабатывал на любой команде python).
fn fix_text(fix: &journal::Fix) -> String {
    format!(
        "ZeroAIMemory: если это новая повторно полезная ловушка — запиши gotcha/failure и \
         выбери подходящие триггеры: error_regex — после ошибки «{}», command_regex на `{}` \
         вместе с подкомандой, скриптом или ключом (`python\\s+build_docx\\.py`, не голое \
         имя) — предупредит до команды; разовый сбой записи не требует (правки: {}) — \
         `zam log insight` (MCP: memory_log).",
        journal::fix_error(fix),
        fix.exe,
        fix.files.join(", ")
    )
}

/// `GET /sessions/{id}` и решение о напоминании (R1, M4.5 §3, §9.3; M8.7 §4.2, см. модуль);
/// `impact` — строки влияния диффа (M6 §12, ожидание параллельного запроса): идут только внутрь
/// напоминания, которое и без них состоялось, и не в контрольной группе (`holdout`).
fn reminder(
    env: &Env,
    client: &Client,
    p: Plan<'_>,
    impact: impl FnOnce() -> Vec<String>,
) -> Output {
    let session = p.session;
    let got = client
        .get(&format!("/sessions/{}", encode_segment(session)), &[])
        .and_then(read_json);
    // запрос влияния — дождаться всегда (свой срок; строки нужны не всегда)
    let impact = impact();
    let v = match got {
        Ok(v) => {
            // контрольная группа A/B (M6 §12): маркер сессии — тишина всех хуков
            cache::note_holdout(env, Some(session), &v);
            // задачи сессии — в кэш (совет `/clear`, M8.7 §4.4)
            tasks::save(env, session, &v);
            v
        }
        Err(e) if e.code == EXIT_NOT_FOUND => json!({"memory_writes": 0}),
        Err(e) => {
            env.log(&format!("сессия: {e}"));
            return Output::Empty;
        }
    };
    let holdout = v["holdout"].as_bool() == Some(true);
    let before = p.sh.clone();
    let (lines, sh) = reminder_lines(&v, p, Timestamp::now().0);
    if sh != before {
        cache::write_shown(env, session, &sh);
    }
    if lines.is_empty() {
        return Output::Empty;
    }
    let mut lines = lines;
    if !holdout {
        lines.extend(impact);
    }
    Output::Block {
        reason: lines.join("\n"),
    }
}

/// Строки напоминания `Stop` по ответу `GET /sessions/{id}` `v` и плану `p` на момент `now` (мс
/// Unix) и `shown` с отметками показа (см. модуль).
pub fn reminder_lines(v: &Value, p: Plan<'_>, now: u64) -> (Vec<String>, cache::Shown) {
    let Plan {
        mut sh,
        events,
        edits,
        fix,
        task,
        no_task,
        ..
    } = p;
    let info = tasks::parse(v);
    let mut lines: Vec<String> = Vec::new();
    // вид 3: «в память ничего не записано» и прежняя строка задачи — раз за сессию
    if edits {
        let old = [
            (v["memory_writes"].as_i64() == Some(0)).then(|| REMINDER.to_string()),
            task_line(&info),
        ];
        for l in old.into_iter().flatten() {
            lines.push(l);
            sh.reminded = true;
        }
    }
    // вид 1: задача устарела — с охлаждением
    if task {
        let last = sh.remind.get(R_TASK).copied().unwrap_or(0);
        let stale: Vec<String> = info
            .tasks
            .iter()
            .filter(|t| t.status == "in_progress")
            .filter_map(|t| {
                let at = t.updated_at?;
                if (now / 1000).saturating_sub(at) < TASK_REMIND_MIN * 60 {
                    return None;
                }
                let n = work_after(&events, at.saturating_mul(1000).max(last));
                (n >= TASK_REMIND_EVENTS).then(|| task_stale_line(&t.id, at, n))
            })
            .take(TASK_REMIND_MAX)
            .collect();
        if !stale.is_empty() {
            sh.remind.insert(R_TASK.to_string(), now);
            lines.extend(stale);
        }
    }
    // вид 2: работа без задачи — сервер знает задачи сессии (M8.7), раз за сессию
    if no_task && info.session_tasks && !info.tasks.iter().any(Task::active) {
        sh.remind.insert(R_NO_TASK.to_string(), now);
        lines.push(NO_TASK_LINE.to_string());
    }
    // вид 3: пара «ошибка → исправление» — раз на пару
    if let Some((at, line)) = fix {
        sh.remind.insert(R_FIX.to_string(), at);
        lines.push(line);
    }
    (lines, sh)
}

/// Вход `POST /code/impact` (M6 §12): пути правок сессии — из журнала (`Ev::Edit`, новые
/// первыми), затем из очереди изменённых файлов (новые первыми), без повторов, до
/// [`IMPACT_FILES_MAX`]; хэши символов — из последней строки очереди пути (нет — путь без
/// символов: сервер отдаёт все знания о файле). Тело больше [`IMPACT_BODY_MAX`] — у самых старых
/// путей символы снимаются.
pub fn impact_files(events: &[(journal::Timestamp, Ev)], queued: &[cache::Changed]) -> Vec<Value> {
    let mut paths: Vec<&str> = Vec::new();
    let edits = events.iter().rev().filter_map(|(_, e)| match e {
        Ev::Edit { path } => Some(path.as_str()),
        _ => None,
    });
    for p in edits.chain(queued.iter().rev().map(|c| c.path.as_str())) {
        if paths.len() >= IMPACT_FILES_MAX {
            break;
        }
        if !paths.iter().any(|x| crate::cmd::refs::same_path(x, p)) {
            paths.push(p);
        }
    }
    let mut files: Vec<Value> = paths
        .iter()
        .map(|p| {
            let symbols = queued
                .iter()
                .rev()
                .find(|c| crate::cmd::refs::same_path(&c.path, p))
                .and_then(|c| c.symbols.as_ref());
            match symbols {
                Some(s) => json!({"path": p, "symbols": s}),
                None => json!({"path": p}),
            }
        })
        .collect();
    let size = |f: &[Value]| serde_json::to_vec(f).map_or(0, |v| v.len());
    for i in (0..files.len()).rev() {
        if size(&files) <= IMPACT_BODY_MAX {
            break;
        }
        if let Some(o) = files[i].as_object_mut() {
            o.remove("symbols");
        }
    }
    files
}

/// Срок запроса влияния, мс: [`IMPACT_MS`]; отладочная сборка или фича `test-hooks` —
/// `ZAM_TEST_HOOK_IMPACT_MS` (тесты содержимого под нагрузкой).
fn impact_ms() -> u64 {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_HOOK_IMPACT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return ms;
    }
    IMPACT_MS
}

/// `POST /code/impact {solution, files}` со сроком [`impact_ms`] и строки влияния; сбой и срок —
/// без строк (`code/impact: …` в `hooks.log`).
fn impact(env: &Env, solution: &str, files: Vec<Value>) -> Vec<String> {
    let Some(client) = env.client_within(Duration::from_millis(impact_ms())) else {
        return Vec::new();
    };
    let body = json!({"solution": solution, "files": files});
    match client.post_json("/code/impact", &body).and_then(read_json) {
        Ok(v) => impact_lines(&v),
        Err(e) => {
            env.log(&format!("code/impact: {e}"));
            Vec::new()
        }
    }
}

/// Строки влияния по ответу `POST /code/impact` (порядок сервера: знания о символах первыми):
/// «ZeroAIMemory: правка затрагивает `<путь>[#<символ>]` → <ссылка> «<заголовок>»», без
/// повторов, до [`IMPACT_LINES_MAX`].
pub fn impact_lines(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in v["knowledge"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        if out.len() >= IMPACT_LINES_MAX {
            break;
        }
        let (Some(path), Some(id)) = (k["path"].as_str(), k["id"].as_str()) else {
            continue;
        };
        let target = match k["symbol"].as_str() {
            Some(sym) => format!("{path}#{sym}"),
            None => path.to_string(),
        };
        let one_line = k["title"]
            .as_str()
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let title = shown_title(&one_line, IMPACT_TITLE_MAX);
        let line = format!("ZeroAIMemory: правка затрагивает `{target}` → {id} «{title}»");
        if !out.contains(&line) {
            out.push(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Задача 17b-http, ревью: запрос новой эпохи, не начатый по сроку хука (срок клиента уже
    /// вышел), — строка `sessions(new_epoch): бюджет исчерпан до запроса к серверу` без слова
    /// «сеть»: запроса не было, сервер эпоху не начинал (учёт промахов в тестах и разбор журнала
    /// различают это и срок запроса).
    #[test]
    fn new_epoch_unsent_is_logged_without_net() {
        use crate::client::Timeouts;
        use std::time::Instant;
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-cli-new-epoch-unsent");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".zeroaimemory")).unwrap();
        let env = Env::new(
            Kind::Checkpoint,
            super::super::Agent::Claude,
            Instant::now(),
            dir.clone(),
            dir.join("home"),
        );
        let past = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        let client =
            Client::with_timeouts("http://127.0.0.1:9", "t", None, Timeouts::Deadline(past));
        new_epoch(&env, &client, "s-1");
        let log = std::fs::read_to_string(env.log_path()).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 1, "{log}");
        assert!(
            lines[0].ends_with(&format!(
                " checkpoint sessions(new_epoch): {}",
                zam_core::HOOK_BUDGET_SPENT
            )),
            "{log}"
        );
        assert!(!log.contains("сеть"), "{log}");
    }

    fn edit(p: &str) -> (journal::Timestamp, Ev) {
        (journal::Timestamp(0), Ev::Edit { path: p.into() })
    }

    /// Вход влияния: журнал (новые первыми), затем очередь; повтор пути — один раз; до 20
    /// файлов; символы — из последней строки очереди пути.
    #[test]
    fn impact_files_from_journal_and_queue() {
        let sym = |q: &str| zam_code::SymbolHash {
            qual: q.into(),
            body_hash: "h".repeat(16),
        };
        let q = |p: &str, s: Option<Vec<zam_code::SymbolHash>>| cache::Changed {
            path: p.into(),
            hash: "x".into(),
            symbols: s,
        };
        let events = [edit("a.rs"), edit("b.rs"), edit("a.rs")];
        let queued = [
            q("b.rs", Some(vec![sym("old")])),
            q("b.rs", Some(vec![sym("B::f")])),
            q("c.rs", None),
        ];
        let f = impact_files(&events, &queued);
        assert_eq!(
            f,
            [
                json!({"path": "a.rs"}),
                json!({"path": "b.rs", "symbols": [{"qual": "B::f", "body_hash": "h".repeat(16)}]}),
                json!({"path": "c.rs"}),
            ]
        );
        let many: Vec<_> = (0..30).map(|i| edit(&format!("f{i}.rs"))).collect();
        let f = impact_files(&many, &[]);
        assert_eq!(f.len(), IMPACT_FILES_MAX);
        assert_eq!(f[0]["path"], "f29.rs");
        assert!(impact_files(&[], &[]).is_empty());
    }

    /// M8.5: инструкция сводки — основа и до двух задач в работе (с `next_step` или просьбой его
    /// назвать); открытые и закрытые — мимо; сервер не ответил — только основа.
    #[test]
    fn compact_instruction_lines() {
        assert_eq!(compact_instruction(&Value::Null, 0), COMPACT_INSTRUCTION);
        let v = json!({"claimed_tasks": [
            {"id": "01A", "title": "Вход\nпо токену", "status": "in_progress",
             "next_step": "дописать  тест"},
            {"id": "01B", "title": "Открытая", "status": "open"},
            {"id": "01C", "title": "Блокер", "status": "blocked"},
            {"id": "01D", "title": "Третья", "status": "in_progress"},
        ]});
        let t = compact_instruction(&v, tasks::now_secs());
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines.len(), 3, "{t}");
        assert_eq!(lines[0], COMPACT_INSTRUCTION);
        assert!(t.chars().count() <= 2500, "{} знаков", t.chars().count());
        assert!(
            lines[1].contains("k:01A") && lines[1].contains("next_step: «дописать тест»"),
            "{t}"
        );
        assert!(
            lines[2].contains("k:01C") && lines[2].contains("следующий шаг"),
            "{t}"
        );
        assert!(!t.contains("01B") && !t.contains("01D"), "{t}");
    }

    /// M8.7 §4.1: свежий шаг — с временем HH:MM, устаревший (старше `task_stale_min`) — просьба
    /// описать фактическое состояние; без `updated_at` — прежний текст; `session_tasks` важнее
    /// `claimed_tasks`; порог — из ответа, по умолчанию 30 мин.
    #[test]
    fn compact_instruction_fresh_and_stale_step() {
        let t0 = zam_core::time::unix_secs("2026-12-01T08:00:00Z").unwrap() as u64;
        let v = json!({
            "session_tasks": [
                {"id": "01A", "title": "Прогон L7", "status": "in_progress",
                 "next_step": "ждать команды", "updated_at": "2026-12-01T08:00:00Z", "claimed": false},
                {"id": "01B", "title": "Без шага", "status": "in_progress",
                 "updated_at": "2026-12-01T08:00:00Z", "claimed": true},
            ],
            "claimed_tasks": [],
        });
        // 20 мин спустя — свежий (порог 30)
        let t = compact_instruction(&v, t0 + 20 * 60);
        assert!(
            t.contains("k:01A «Прогон L7», next_step (от 08:00 UTC): «ждать команды».")
                && t.contains("k:01B «Без шага»: в сводке назови её следующий шаг."),
            "{t}"
        );
        // 10,5 ч спустя — устарел
        let t = compact_instruction(&v, t0 + 630 * 60);
        assert!(
            t.contains(
                "Задача в работе — k:01A «Прогон L7»: её next_step от 2026-12-01 08:00 UTC устарел \
                 — сессия работала после. В сводке опиши фактическое состояние работы (что сделано, \
                 что идёт сейчас, что дальше), а не этот next_step, и отметь: после сжатия первым \
                 делом обнови задачу."
            ),
            "{t}"
        );
        let b = t.lines().find(|l| l.contains("k:01B")).unwrap();
        assert!(
            b.contains("k:01B «Без шага»: её шаг от 2026-12-01 08:00 UTC устарел")
                && b.contains("(что сделано, что идёт сейчас, что дальше) и отметь")
                && !b.contains("а не этот next_step"),
            "{b}"
        );
        // порог из ответа: 15 мин — уже устарел через 20
        let mut v15 = v.clone();
        v15["task_stale_min"] = json!(15);
        assert!(compact_instruction(&v15, t0 + 20 * 60).contains("устарел"));
        // старый сервер: `claimed_tasks` без `updated_at` — прежний текст
        let old = json!({"claimed_tasks": [{"id": "01C", "title": "Старый", "status": "in_progress",
                                            "next_step": "шаг"}]});
        assert!(
            compact_instruction(&old, t0 + 10_000 * 60)
                .contains("k:01C «Старый», next_step: «шаг»."),
        );
    }

    fn work(n: usize, from: u64, step: u64) -> Vec<(Timestamp, Ev)> {
        (0..n)
            .map(|i| {
                (
                    Timestamp(from + i as u64 * step),
                    Ev::Cmd {
                        exe: "cargo".into(),
                        ok: true,
                        err_fp: None,
                        trivial: false,
                    },
                )
            })
            .collect()
    }

    /// [`plan_at`] с охлаждением по умолчанию (60 мин).
    fn plan_t(
        session: &str,
        sh: cache::Shown,
        events: Vec<(Timestamp, Ev)>,
        had_edits: bool,
        now: u64,
    ) -> Option<Plan<'_>> {
        plan_at(session, sh, events, had_edits, now, REMIND_COOLDOWN_MIN)
    }

    /// `[hooks] remind_cooldown_min`: короче — повтор раньше (10 мин вместо 60).
    #[test]
    fn stop_cooldown_from_client_key() {
        let t0 = 1_790_000_000_000u64;
        let mut sh = cache::Shown::default();
        sh.remind.insert(R_TASK.into(), t0);
        let events = work(25, t0 + 1000, 1000);
        let at = t0 + 15 * 60_000;
        assert!(plan_at("s", sh.clone(), events.clone(), false, at, 60).is_none());
        assert!(plan_at("s", sh, events, false, at, 10).is_some_and(|p| p.task));
    }

    /// M8.7 §4.2, вид 1: задача устарела — строка с числом событий после шага; охлаждение 60 мин;
    /// меньше 20 событий после шага — нет; свежая правка задачи в журнале — нет и без запроса.
    #[test]
    fn stop_task_stale_cooldown_and_events() {
        let h = 3_600_000u64;
        let t0 = 1_790_000_000_000u64; // мс
        let step = t0 / 1000; // шаг задачи — в момент t0
        let v = json!({"memory_writes": 3, "session_tasks": [
            {"id": "01A", "title": "Т", "status": "in_progress", "updated_at": step, "claimed": false}]});
        // 25 событий через 2 ч после шага
        let events = work(25, t0 + 1000, 60_000);
        let now = t0 + 2 * h;
        let p = plan_t("s", cache::Shown::default(), events.clone(), false, now).unwrap();
        assert!(p.task && !p.edits && !p.no_task);
        let (lines, sh) = reminder_lines(&v, p, now);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0], task_stale_line("01A", step, 25),);
        assert!(lines[0].starts_with("ZeroAIMemory: задача k:01A — шаг не обновлялся с "));
        assert!(lines[0].contains("(25 событий работы после) — обнови status и next_step"));
        assert_eq!(sh.remind[R_TASK], now);
        // охлаждение: через 30 мин — нет; через 61 мин и 20 новых событий — снова
        let more = [events.clone(), work(20, now + 1000, 60_000)].concat();
        assert!(plan_t("s", sh.clone(), more.clone(), false, now + h / 2).is_none());
        let later = now + h + 60_000;
        let p = plan_t("s", sh.clone(), more.clone(), false, later).unwrap();
        let (lines, _) = reminder_lines(&v, p, later);
        assert!(lines[0].contains("(20 событий работы после)"), "{lines:?}");
        // мало событий после прошлого напоминания — нет
        let few = [events.clone(), work(5, now + 1000, 60_000)].concat();
        assert!(plan_t("s", sh.clone(), few, false, later).is_none());
        // шаг моложе часа — без строки (запрос мог быть по другим видам)
        let fresh = json!({"session_tasks": [{"id": "01A", "title": "Т", "status": "in_progress",
                           "updated_at": (now / 1000) - 600}]});
        let p = plan_t("s", cache::Shown::default(), events.clone(), false, now).unwrap();
        assert!(reminder_lines(&fresh, p, now).0.is_empty());
        // свежая правка задачи в журнале (MCP или `zam task status`) — ни строки, ни запроса
        let mut written = events.clone();
        written.push((
            Timestamp(now - 60_000),
            Ev::MemoryWrite {
                kind: "task".into(),
            },
        ));
        assert!(plan_t("s", cache::Shown::default(), written, false, now).is_none());
        // меньше 20 событий вообще — нет
        assert!(plan_t("s", cache::Shown::default(), work(19, t0, 1000), false, now).is_none());
    }

    /// M8.7 §4.2, вид 2: работа без задачи — час и 50 событий, один раз за сессию; старый сервер
    /// (без `session_tasks`) — без этого вида; задача в работе — нет.
    #[test]
    fn stop_work_without_task_once() {
        let h = 3_600_000u64;
        let t0 = 1_790_000_000_000u64;
        let events = work(50, t0, 60_000);
        let now = t0 + h + 1;
        let none = json!({"memory_writes": 2, "session_tasks": []});
        let p = plan_t("s", cache::Shown::default(), events.clone(), false, now).unwrap();
        assert!(p.no_task);
        let (lines, sh) = reminder_lines(&none, p, now);
        assert_eq!(lines, [NO_TASK_LINE]);
        // M8.10 §17.6а: форма для CLI и MCP
        assert_eq!(
            lines[0],
            "ZeroAIMemory: долгая многошаговая работа без задачи памяти — заведи задачу \
             (`zam task new`; MCP: `memory_log kind=task`) с next_step и веди статус на вехах."
        );
        assert!(sh.remind.contains_key(R_NO_TASK));
        // один раз за сессию
        let p = plan_t("s", sh, events.clone(), false, now + 5 * h);
        assert!(p.is_none_or(|p| !p.no_task));
        // старый сервер — без вида 2
        let old = json!({"memory_writes": 2, "claimed_tasks": []});
        let p = plan_t("s", cache::Shown::default(), events.clone(), false, now).unwrap();
        assert!(reminder_lines(&old, p, now).0.is_empty());
        // задача в работе есть — нет
        let busy = json!({"session_tasks": [{"id": "01A", "title": "Т", "status": "blocked",
                          "updated_at": now / 1000}]});
        let p = plan_t("s", cache::Shown::default(), events.clone(), false, now).unwrap();
        assert!(reminder_lines(&busy, p, now).0.is_empty());
        // меньше часа или меньше 50 событий — без вида 2
        assert!(
            plan_t(
                "s",
                cache::Shown::default(),
                work(50, t0, 1000),
                false,
                t0 + h / 2
            )
            .is_none_or(|p| !p.no_task)
        );
        assert!(
            plan_t("s", cache::Shown::default(), work(49, t0, 1000), false, now)
                .is_none_or(|p| !p.no_task)
        );
    }

    /// Правка задачи в журнале (`zam task status`, MCP) в момент `at`.
    fn task_write(at: u64) -> (Timestamp, Ev) {
        (
            Timestamp(at),
            Ev::MemoryWrite {
                kind: "task".into(),
            },
        )
    }

    /// M8.10 §17.6а: сессия 66 мин и 304 события вела задачи и закрыла последнюю за 60 с до
    /// `Stop` (`session_tasks: []`) — вида 2 нет, ни строки, ни запроса.
    #[test]
    fn stop_no_task_silent_after_task_closed() {
        let t0 = 1_790_000_000_000u64;
        let now = t0 + 66 * 60_000;
        let mut events = work(304, t0, 13_000);
        for i in 0..16 {
            events.push(task_write(t0 + i * 240_000));
        }
        events.push(task_write(now - 60_000));
        events.sort_by_key(|(t, _)| t.0);
        let p = plan_t("s", cache::Shown::default(), events.clone(), false, now);
        assert!(p.is_none(), "без запроса");
        // запрос по другому виду (правки без записи) — строки вида 2 всё равно нет
        let none = json!({"memory_writes": 0, "session_tasks": []});
        let p = plan_t("s", cache::Shown::default(), events, true, now).unwrap();
        assert!(!p.no_task);
        let (lines, _) = reminder_lines(&none, p, now);
        assert!(!lines.iter().any(|l| l == NO_TASK_LINE), "{lines:?}");
    }

    /// M8.10 §17.6а: окно вида 2 — от последней правки задачи: после неё 50 событий за 61 мин —
    /// строка; 49 событий или 59 мин — нет (работа до правки не считается).
    #[test]
    fn stop_no_task_counts_from_last_task_write() {
        let t0 = 1_790_000_000_000u64;
        let before = work(100, t0 - 2 * 3_600_000, 60_000);
        let with = |n: usize| {
            let mut e = before.clone();
            e.push(task_write(t0));
            e.extend(work(n, t0 + 1000, 60_000));
            e
        };
        let none = json!({"memory_writes": 2, "session_tasks": []});
        let now = t0 + 61 * 60_000;
        let p = plan_t("s", cache::Shown::default(), with(50), false, now).unwrap();
        assert!(p.no_task);
        let (lines, sh) = reminder_lines(&none, p, now);
        assert_eq!(lines, [NO_TASK_LINE]);
        assert!(sh.remind.contains_key(R_NO_TASK));
        // 49 событий после правки — нет (до правки их 100)
        assert!(
            plan_t("s", cache::Shown::default(), with(49), false, now).is_none_or(|p| !p.no_task)
        );
        // 59 мин от первой работы после правки — нет
        assert!(
            plan_t(
                "s",
                cache::Shown::default(),
                with(50),
                false,
                t0 + 59 * 60_000
            )
            .is_none_or(|p| !p.no_task)
        );
        // без правок задачи — от первой работы, как раньше
        let p = plan_t("s", cache::Shown::default(), before.clone(), false, t0).unwrap();
        assert!(p.no_task);
    }

    /// M8.10 §17.6в п. 4: совет `command_regex` — программа вместе с подкомандой, скриптом или
    /// ключом с примером `python\s+build_docx\.py`, а не голое имя программы.
    #[test]
    fn fix_text_suggests_program_with_subcommand() {
        let fix = journal::Fix {
            error: "ModuleNotFoundError: No module named 'docx'".into(),
            files: vec!["build_docx.py".into()],
            exe: "python".into(),
        };
        let t = fix_text(&fix);
        assert!(
            t.contains(
                "command_regex на `python` вместе с подкомандой, скриптом или ключом \
                 (`python\\s+build_docx\\.py`, не голое имя) — предупредит до команды"
            ),
            "{t}"
        );
        assert!(
            !t.contains("command_regex на `python` — предупредит"),
            "{t}"
        );
        assert!(t.contains("(правки: build_docx.py)"), "{t}");
    }

    /// Вид 3: `REMINDER` — один раз за сессию при правках и `memory_writes == 0`; старый сервер
    /// (задача без `updated_at`) — прежняя строка задачи; пара «ошибка → исправление» — один раз
    /// на пару, запись только для повторно полезной ловушки и триггеры по пользе.
    #[test]
    fn stop_old_reminders_once() {
        let now = 1_790_000_000_000u64;
        let v = json!({"memory_writes": 0, "claimed_tasks": [
            {"id": "01C", "title": "Старая", "status": "in_progress"}]});
        let p = plan_t("s", cache::Shown::default(), Vec::new(), true, now).unwrap();
        let (lines, sh) = reminder_lines(&v, p, now);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0], REMINDER);
        assert!(lines[1].contains("обнови next_step задачи k:01C («Старая»)"));
        assert!(sh.reminded);
        assert!(plan_t("s", sh, Vec::new(), true, now).is_none());
        // пара «ошибка → исправление»
        let mut ev = vec![
            (
                Timestamp(1),
                Ev::Error {
                    tool: "Bash".into(),
                    err_fp: "f".into(),
                    text: "bad interpreter".into(),
                },
            ),
            (
                Timestamp(2),
                Ev::Cmd {
                    exe: "python".into(),
                    ok: false,
                    err_fp: Some("f".into()),
                    trivial: false,
                },
            ),
            (
                Timestamp(3),
                Ev::Edit {
                    path: "a.sh".into(),
                },
            ),
            (
                Timestamp(4),
                Ev::Cmd {
                    exe: "python".into(),
                    ok: true,
                    err_fp: None,
                    trivial: false,
                },
            ),
        ];
        let line = fix_line(&ev).unwrap();
        assert_eq!(
            line,
            "ZeroAIMemory: если это новая повторно полезная ловушка — запиши gotcha/failure и выбери \
             подходящие триггеры: error_regex — после ошибки «bad interpreter», command_regex на \
             `python` вместе с подкомандой, скриптом или ключом (`python\\s+build_docx\\.py`, не \
             голое имя) — предупредит до команды; разовый сбой записи не требует (правки: a.sh) \
             — `zam log insight` (MCP: memory_log)."
        );
        let p = plan_t("s", cache::Shown::default(), ev.clone(), false, now).unwrap();
        let (lines, sh) = reminder_lines(&json!({"memory_writes": 5}), p, now);
        assert_eq!(lines, [line]);
        assert_eq!(sh.remind[R_FIX], 4);
        assert!(
            plan_t("s", sh, ev.clone(), false, now).is_none(),
            "раз на пару"
        );
        // запись insight после пары — без строки
        ev.push((
            Timestamp(5),
            Ev::MemoryWrite {
                kind: "insight".into(),
            },
        ));
        assert!(fix_line(&ev).is_none());
    }

    /// Строки влияния: символ — `путь#символ`, заголовок — до 60 символов в одну строку, не
    /// больше трёх, без повторов.
    #[test]
    fn impact_lines_format_and_cap() {
        let k = |p: &str, s: Option<&str>, id: &str, t: &str| {
            let mut v = json!({"path": p, "id": id, "kind": "insight", "title": t, "state": "ok"});
            if let Some(s) = s {
                v["symbol"] = json!(s);
            }
            v
        };
        let v = json!({"knowledge": [
            k("src/a.rs", Some("Pool::get"), "i:1", "Пул\nтечёт"),
            k("src/a.rs", Some("Pool::get"), "i:1", "Пул\nтечёт"),
            k("src/a.rs", None, "n:2", &"д".repeat(80)),
            k("src/b.rs", None, "c:3", "Итог"),
            k("src/c.rs", None, "i:4", "Лишняя"),
        ]});
        let l = impact_lines(&v);
        assert_eq!(l.len(), 3, "{l:?}");
        assert_eq!(
            l[0],
            "ZeroAIMemory: правка затрагивает `src/a.rs#Pool::get` → i:1 «Пул течёт»"
        );
        assert_eq!(
            l[1],
            format!(
                "ZeroAIMemory: правка затрагивает `src/a.rs` → n:2 «{}»",
                "д".repeat(60)
            )
        );
        assert!(l[2].contains("`src/b.rs` → c:3 «Итог»"));
        assert!(impact_lines(&json!({"knowledge": []})).is_empty());
        assert!(impact_lines(&json!({})).is_empty());
    }
}
