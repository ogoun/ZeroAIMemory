//! `zam hook session-start` (`SessionStart`; бюджет — 15 000 мс на `startup`/`clear`, 30 000 мс
//! на `compact`/`resume`, не больше срока хука у агента минус 1000 мс, M8.7 §2.2).
//!
//! Параллельно (бюджет общий): `POST /sessions {id, agent, solution}`, `/recall(session_start)`
//! с `source` из stdin и `agent_block_version` (R2), `GET /triggers` с `If-None-Match` (кэш
//! триггеров). Вывод — дайджест `text`; `hooks` ответа запоминаются (R5).
//!
//! Выключенный в клиенте `session_start` гасит только вывод: `/recall` вызывается всё равно —
//! ради `hooks` сервера (fix round 1, m-5) и с `record: false` (без `session_seen` и `usage`,
//! fix round 2), текст отбрасывается; регистрация сессии и кэш
//! триггеров нужны `checkpoint`, MCP (R13) и `pre-tool`. Выключенный на сервере — дайджест,
//! полученный в том же ответе, не выводится.
//! На `source` `compact` и `clear` (контекст агента потерян) показанное `pre-tool` в сессии
//! сбрасывается, факт правок остаётся.
//! M6 §7.2: новую эпоху `session_seen` на `source` `compact | resume | clear` начинает сам
//! сервер в этом же `/recall` (`source` уже в теле). Выключенный в клиенте `recovery` убирает
//! `source` из тела — тогда хук шлёт отдельный `POST /sessions {id, new_epoch: true}`
//! ([`super::checkpoint::new_epoch`]) параллельно с `/recall`, в том же бюджете. Клиент
//! v0.0.10-m5.7 с выключенным `recovery` эпохи на старте не начинает (матрица 13b/13c).
//! M4.5: в том же параллельном наборе — `GET /file-refs` с `If-None-Match` (кэш знания о файле
//! `file-refs.json`; ключ `file_context` выключен — не запрашивается) и отправка очередей
//! изменённых файлов всех сессий проекта (`POST /files/changed`, [`cache::flush_changed`]).
//! Очереди уходят **до** `GET /file-refs` (задача 9, замечание ревью задачи 8): индекс берётся
//! уже с устарелостью, которую выставил сервер по отправленным хэшам.
//! M4.5 §9.2: на `source` `compact` и `resume` сервер строит пакет восстановления, а хук
//! дописывает после его текста сводку журнала сессии ([`journal::render_summary`], ключи
//! `recovery` и `session_journal`); общий предел — прежний ([`output::with_tail`]). Сервер
//! недоступен — только сводка; журнала нет — только текст сервера.
//! M5.6 §5: после запросов хука (их бюджет — не делить с синхронизацией за тот же сервер) —
//! запуск фоновой `zam code sync --background`, если пора
//! ([`crate::cmd::code::auto::maybe_spawn_sync`]; сервер для запуска не нужен).
//! M6 §12: `hooks.holdout = p` (клиент, 0..=0,5) — контрольная группа агентного A/B: сессия
//! попадает в неё с вероятностью p по хэшу своего id ([`holdout_pick`]: решение одно и то же на
//! каждом старте сессии, в том числе после compact, и не требует состояния). Такой сессии хук
//! шлёт отдельный `POST /sessions {id, holdout: true}` **до** `/recall` того же потока — только на
//! первом старте (`source` `startup | clear`; повторные — compact, resume — берут флаг сервера
//! из `/recall`, неудача метки на первом старте — в `hooks.log`, сессия остаётся вне группы):
//! сервер отдаёт пустой `text` уже первому дайджесту. У метки свой срок [`HOLDOUT_MS`],
//! `/recall` после неё — с новым клиентом по остатку бюджета (ревью задачи 12, I2: общий бюджет
//! не превышается). Старый сервер отвечает 400 (неизвестное поле) — хук молча продолжает без
//! контрольной группы. Метка прошла или ответ `/recall` несёт `holdout: true` (метка на сервере —
//! в том числе поставленная раньше или унаследованная) — маркер кэша сессии
//! ([`cache::mark_holdout`]: тишина всех хуков сессии, и без сводки журнала); ответ без неё —
//! маркер снимается.
//! M6 §7.1: каждый старт с `session_id` (новая сессия, `/clear`, `resume`, `compact`) пишет
//! привязку `zam mcp` к сессии — `cache/agent-<pid>.json` ([`binding::write_binding`]) без сети.
//! M6, задача 5: локальная запись идёт в своём потоке параллельно запросам и не тратит их
//! бюджет. Сначала обязательное — `session.json`, привязка, сброс показанного ([`critical`]):
//! хук ждёт его после запросов до [`CRITICAL_WAIT_MAX`] (неверная сессия у `zam mcp` хуже
//! опоздания хука); затем уборка ([`best_effort`]: срок кэша, субагенты, уплотнение очередей) —
//! только в остатке бюджета.
//! M6 §8а: снимок сессии ([`snapshot_queue`]) — **до** `/recall`, в потоке `/recall`, со сроком
//! `hooks.snapshot_ms`: на `source=compact` — снимок этой сессии, если `PostCompact` не пришёл
//! (иначе — только отправка её очереди), на `startup` — догоняющий снимок оборванной сессии
//! проекта (не уложился — пропуск, старт как обычно). Очереди снимков других сессий уходят
//! параллельно с `/recall` ([`snapshot_queue::flush_others`]). Сервер недоступен — снимок
//! остаётся в очереди. M7.6 §9.4 п. 2: тем же проходом каталога кэша уходят метки отложенного
//! конца сессий (`endq-*`: `PATCH {ended: true}` у `SessionEnd` не удался) — до трёх за старт в
//! сроке `SNAPSHOT_PUT_START_MS`, и при выключенном снимке; своя метка (сессия снова идёт)
//! снимается.
//! M9.1 §5.1: после ответа `/recall` — регистрация сессии у посредника памяти
//! ([`super::proxy::register`]: режимы проекта `hooks.proxy.modes`, сервер ответа, признак
//! контрольной группы — как у маркера сессии; агент не включён в `agents.json` — ничего), до
//! проверки контрольной группы. У Kimi Code поле `model` вне `zam/…` — одна заметка человеку и
//! строка в журнал: сессия идёт напрямую, режим памяти посредника не действует.
//! M9.1 §9.3, §9.4: до работы хука `handle` проверяет надзирателя посредника
//! ([`super::proxy::ensure`]: без сети, надзиратель запускается отсоединённо); заметка после
//! аварийного возврата (`Env::proxy_note`) — человеку ([`super::proxy::with_note`]).
//! M8.4 §3: `hooks.preprocess {on, budget_ms}` ответа — в `hooks.json` рядом с `hooks`; при
//! включённом препроцессинге (и подсказках запроса) хук сверяет срок своего `UserPromptSubmit`
//! у агента, закреплённый за сессией, и, если срок не вмещает ожидание справки, ставит первой
//! строкой дайджеста [`agent_timeout::STALE_LINE`] («обновите хуки»); в файлах агента срок уже
//! новый (поднят на этом старте, M8.9 T12, или `zam init` посреди сессии) —
//! [`agent_timeout::STALE_NEXT_LINE`] («действует со следующей сессии»).
//! M8.7 §2.2: сроки всех хуков `zam` у агента читаются до запросов ([`agent_timeout::resolve`]:
//! бюджет старта) и закрепляются за сессией в потоке обязательной записи ([`critical`]); срок
//! хоть одного хука `zam` у агента ниже «пола» клиента (`zam_core::agent_hooks`; у Codex
//! `SessionEnd` — и выше его предела 3 с) — первой строкой дайджеста
//! [`agent_timeout::hooks_stale_line`] со списком событий и файлом каждой старой записи.
//! M8.9 T12: старые записи в файлах, которые правит `zam init`, хук поднимает сам до запросов
//! ([`agent_timeout::locate_stale`], [`super::raise`]) — строка дайджеста
//! [`agent_timeout::hooks_raised_line`] «подняты … действуют со следующей сессии агента», у Claude
//! Code человеку — `systemMessage` [`HOOKS_RAISED_NOTE`]; строка старых сроков остаётся только
//! для того, что поднять не удалось или что стоит в файлах уровня пользователя.
//! M8.7 §2.3–§2.4: `/recall` несёт `timeout_ms` по остатку срока ([`super::post_recall`]); не
//! уложился в срок или сервер недоступен — отсоединённый процесс `zam hook late` повторит запрос
//! ([`late`]), а строка агенту говорит, что дайджест придёт с опозданием. Новый старт убирает
//! недоставленный дайджест прошлого старта.
//! M8.7 §4.4: на `compact`/`resume` — `GET /sessions/{id}` параллельно `/recall`, ответ — в кэш
//! задач сессии ([`tasks::save`]; совет `/clear` хука `prompt`).
//! M8.7 §4.5: у Claude Code — `systemMessage` человеку «обновите подключение — zam init (блок vN
//! → vM, сроки хуков)», если ответ несёт `agent_block {current, outdated: true}` или старый срок
//! стоит в файле, который правит `zam init`, а хук его не поднял ([`human_note`]; старый срок
//! только в файле уровня пользователя — совет поправить его вручную, в строке дайджеста); у Codex и
//! Kimi — только строки дайджеста.
//! M8.9 §6.3: итог фонового обновления `zam` (`update.json` с `reported: false`) — человеку один
//! раз ([`with_update_note`]): у Claude Code — первой частью `systemMessage`, у Codex и Kimi —
//! первой строкой дайджеста. M8.10 §11: итог читается до тела `/recall`, и его место (у Codex и
//! Kimi) вместе с прочими строками клиента перед текстом сервера — сроки хуков, срок
//! препроцессинга, буфер изменений (M8.10 §17.3) — вычитается из `output_limit`
//! ([`start_reserve`], D55: хвост дайджеста не теряется; страховка обрезки называет части вывода
//! в `hooks.log`); отметка «показан» — после записи вывода
//! (`output::on_emitted`, D50). После дайджеста (и запуска синхронизации карты) — запуск
//! `zam update --background`, если сервер в ответах этого хука новее своей версии
//! ([`crate::cmd::update::auto::maybe_spawn`]; ≤ 10 мс, хук его не ждёт).
//! M8.10 §7 п. 6: тело `/recall` несёт `local_sessions {live, gone}` — живость сессий проекта по
//! процессам агента этой машины ([`binding::local_sessions`]: старты каждой сессии по
//! привязкам `agent-<pid>.json` и файлу сессии [`binding::session_binding_path`], процессы
//! агентов этой среды по pid, свой процесс агента — явным ключом
//! [`binding::own_agent_key`]; срок сбора [`binding::LOCAL_COLLECT`] — 50 мс, не успели или ОС
//! без метки среды — поля нет; своя сессия — не в списках); только с сессией и решением проекта.
//! Поле уходит и в отложенный `/recall` ([`late`]).
//! M8.10 §4.3: у Kimi Code до запросов — версия Kimi ([`super::kimi_version::decide`]: проба
//! `kimi --version` только при заданном пороге и смене бинарника, строка решения в `hooks.log`
//! раз за сессию);
//! Kimi ≥ порога — дайджест сразу полем `additionalContext` ([`Output::JsonContext`]), без очереди
//! и без места ответу первого `prompt` в `output_limit` ([`super::deferred::kept`] = 0); учёт
//! ссылок — как у дайджеста из очереди ([`super::deferred::start_delivered`]).
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::agent_timeout;
use super::binding;
use super::cache;
use super::input::Input;
use super::journal;
use super::late;
use super::output::{self, Output};
use super::snapshot_queue;
use super::tasks;
use super::{Agent, Env, Flag, HookFlags, Kind, Settings, encode_segment};
use crate::client::read_json;

/// Предел файла инструкции при поиске маркера блока, байт.
const MD_MAX: u64 = 1024 * 1024;
/// Маркер начала блока ZeroAIMemory в CLAUDE.md/AGENTS.md.
const BEGIN: &str = "<!-- zeroaimemory:begin";

pub fn run(env: &Env, inp: &Input, s: &Settings) -> Output {
    // итог фонового обновления `zam` (M8.9 §6.3) — человеку один раз; читается до тела
    // `/recall`: его место вычитается из `output_limit` (M8.10 §11, D55)
    let update = crate::cmd::update::auto::pending_note(&env.home);
    let out = digest(env, inp, s, update.as_ref().map(|(note, _)| note.as_str()));
    let out = with_update_note(env, inp, s, out, update);
    // посредник памяти (M9.1 §9.4): заметка после аварийного возврата — человеку (проверка
    // надзирателя — в `handle`, до работы хука)
    let out = match &env.proxy_note {
        Some(note) => {
            env.log(note);
            super::proxy::with_note(env.agent, &inp.event, out, note)
        }
        None => out,
    };
    // Kimi Code (M8.10 §4.1): вывод старта — запись `digest` очереди (новая заменяет прежнюю);
    // Kimi ≥ порога (§4.3) — сразу полем `additionalContext`, без очереди
    if env.defers(env.kind)
        && let Some(text) = out.context_text()
    {
        super::deferred::hold_tag(super::deferred::Tag {
            class: super::deferred::Class::Digest,
            subject: None,
            text: text.to_string(),
            ack: None,
        });
    }
    let out = match out {
        Output::Context { event, text } | Output::ContextNote { event, text, .. }
            if env.agent == Agent::Kimi && env.inject =>
        {
            // учёт ссылок §4.1 — как у дайджеста из очереди (review T9 Important 1)
            if let Some(id) = inp.session_id.as_deref() {
                super::deferred::start_delivered(env, id, &text);
            }
            Output::json_context(&event, &text)
        }
        other => other,
    };
    // карта кода (M5.6 §5): фоновая синхронизация, если пора; хук её не ждёт (≤ 10 мс)
    crate::cmd::code::auto::maybe_spawn_sync(env, s);
    // обновление `zam` (M8.9 §6.3): версия сервера — из ответов запросов дайджеста выше; хук его
    // не ждёт (≤ 10 мс). Хук из `target/{debug,release}` (тесты процессом) не запускает никогда —
    // сборка разработчика
    crate::cmd::update::auto::maybe_spawn(env);
    out
}

/// Итог фонового обновления `zam` (`update`: M8.9 §6.3, прочитан до запросов —
/// [`crate::cmd::update::auto::pending_note`]) — в вывод старта ([`add_note`]; пустой
/// дайджест — строка одна, как у [`human_note`]) и отметка «показан» — после записи вывода
/// (M8.10 §11, D50: `output::on_emitted`; у Kimi Code — после записи в очередь): вывод не
/// записан — отметки нет, строка повторится (не больше трёх раз, D54). Старт выключен (клиент или
/// кэш флагов сервера, `s`) или сессия в контрольной группе A/B (её вывод гасит `handle`) —
/// строка ждёт следующего старта **[решение исполнителя M8.9]**. Отметка не записалась —
/// строка в `hooks.log`, итог повторится на следующем старте (решение контроллера задачи 6).
/// Вызывать из потока хука: `output::on_emitted` хранит действие в потоке, а вывод пишет тот же
/// поток (`hook::run`; рецензия A, T12 Minor 3).
fn with_update_note(
    env: &Env,
    inp: &Input,
    s: &Settings,
    out: Output,
    update: Option<(String, crate::cmd::update::state::UpdateRecord)>,
) -> Output {
    let Some((note, rec)) = update else {
        return out;
    };
    if !s.on(Kind::SessionStart)
        || inp
            .session_id
            .as_deref()
            .is_some_and(|id| cache::is_holdout(env, id))
    {
        return out;
    }
    let out = match add_note(env.agent, &inp.event, out, &note) {
        Ok(out) => out,
        Err(other) => return other,
    };
    let (home, log, kind) = (env.home.clone(), env.log_path(), env.kind);
    output::on_emitted(move || {
        if let Err(e) = crate::cmd::update::auto::mark_reported(&home, &rec) {
            super::log_line(
                &log,
                kind.as_str(),
                &format!(
                    "обновление zam: итог в {} не отмечен показанным: {e}",
                    crate::cmd::update::state::record_path(&home).display()
                ),
            );
        }
    });
    out
}

/// Строка человеку `note` в выводе хука `out` (итог обновления у старта, заметка посредника
/// памяти — [`super::proxy::with_note`]): у Claude Code — первой частью `systemMessage` (прежнее
/// сообщение человеку, [`human_note`], — следующей строкой), у Codex и Kimi Code — первой строкой
/// дайджеста (их `systemMessage` не подтверждён, [`with_note`]); дайджеста нет (`Output::Empty`)
/// — только она (`event` — событие из stdin). `Err` — вывод как был: вид вывода, которого у
/// старта нет.
pub(super) fn add_note(
    agent: Agent,
    event: &str,
    out: Output,
    note: &str,
) -> Result<Output, Output> {
    let join = |a: &str, b: &str| {
        if b.trim().is_empty() {
            a.to_string()
        } else {
            format!("{a}\n{}", b.trim_start())
        }
    };
    match out {
        Output::Empty => Ok(with_note(
            agent,
            event,
            if agent == Agent::Claude {
                String::new()
            } else {
                note.to_string()
            },
            Some(note.to_string()),
        )),
        Output::ContextNote {
            event,
            text,
            note: old,
        } if agent == Agent::Claude => Ok(Output::ContextNote {
            event,
            text,
            note: join(note, &old),
        }),
        Output::Context { event, text } if agent == Agent::Claude => Ok(Output::ContextNote {
            event,
            text,
            note: note.to_string(),
        }),
        Output::Context { event, text } => Ok(Output::Context {
            text: join(note, &text),
            event,
        }),
        Output::ContextNote {
            event,
            text,
            note: old,
        } => Ok(Output::ContextNote {
            text: join(note, &text),
            event,
            note: old,
        }),
        other => Err(other),
    }
}

/// Потолок ожидания записи привязки сессии и `session.json` после запросов хука (ревью задачи
/// 5 M6, I-1): опоздание хука лучше неверной сессии у `zam mcp` (§7.1).
pub const CRITICAL_WAIT_MAX: Duration = Duration::from_millis(1500);

/// Обязательная запись старта (без сети): текущая сессия (`session.json`), привязка `zam mcp`
/// (§7.1), сроки хуков агента за сессией (M8.7 §2.2, [`agent_timeout::pin_start`]) и сброс
/// показанного после `compact`/`clear`. Хук ждёт её до [`CRITICAL_WAIT_MAX`].
fn critical(env: &Env, session: Option<&str>, source: Option<&str>) {
    let Some(id) = session else {
        return;
    };
    cache::write_current_session(env, id);
    // привязка `zam mcp` к сессии (M6 §7.1): на предков до процесса агента
    if let Err(e) = binding::write_binding(&env.root, id) {
        env.log(&format!("привязка MCP к сессии: {e}"));
    }
    // сроки хуков у агента — за сессией (M8.7 §2.2): прочие хуки сессии берут их отсюда
    agent_timeout::pin_start(env, id, source);
    if matches!(source, Some("compact" | "clear")) {
        let mut sh = cache::read_shown(env, id);
        if !sh.shown.is_empty() || !sh.pre_at.is_empty() {
            sh.shown.clear();
            sh.pre_at.clear();
            cache::write_shown(env, id, &sh);
        }
    }
}

/// Уборка «по возможности»: срок кэша, очередь запусков субагентов, уплотнение очередей
/// изменённых файлов больше 4 МиБ. Хук ждёт её только в остатке бюджета; не успела — процесс
/// выходит без неё (файлы пишутся атомарно, брошенные `.tmp` убирает следующий `gc_cache`).
/// Уплотнение держит замок очереди, и `flush_changed` того же старта ждёт его не дольше 50 мс
/// (`CHANGED_LOCK_WAIT`), — бюджет запросов оно не съедает.
fn best_effort(env: &Env, session: Option<&str>) {
    cache::gc_cache(env);
    if let Some(id) = session {
        // просроченные запуски субагентов (§9.4) не ждут следующего `subagent-start`
        cache::prune_spawns(env, id);
    }
    cache::compact_changed_queues(env);
}

/// Регистрация сессии, дайджест, кэши и очереди (см. модуль); `update_note` — строка итога
/// обновления `zam`, которую старт поставит перед дайджестом (её место — [`start_reserve`]).
fn digest(env: &Env, inp: &Input, s: &Settings, update_note: Option<&str>) -> Output {
    let session = inp.session_id.as_deref();
    let source = inp.str("source");
    // недоставленный дайджест прошлого старта сессии — уже не нужен (M8.7 §2.4)
    if let Some(id) = session {
        late::clear(env, id);
    }
    // локальная запись — в своём потоке, параллельно запросам (M6, задача 5, A): снимок
    // процессов и запись файлов на занятом HDD съедали бюджет до запроса («бюджет исчерпан»,
    // пакет восстановления без сервера). Сначала — обязательное, затем уборка.
    let (crit_rx, rest_rx) = {
        let (crit_tx, crit_rx) = std::sync::mpsc::channel::<()>();
        let (rest_tx, rest_rx) = std::sync::mpsc::channel::<()>();
        let env2 = env.clone();
        let (sid, src) = (session.map(str::to_string), source.map(str::to_string));
        std::thread::spawn(move || {
            critical(&env2, sid.as_deref(), src.as_deref());
            let _ = crit_tx.send(());
            best_effort(&env2, sid.as_deref());
            let _ = rest_tx.send(());
        });
        (crit_rx, rest_rx)
    };
    let mut route_note = None;
    let out = digest_net(env, inp, s, session, source, update_note, &mut route_note);
    let out = match route_note {
        Some(note) => super::proxy::with_note(env.agent, &inp.event, out, &note),
        None => out,
    };
    // привязку и `session.json` — дождаться (потолок — [`CRITICAL_WAIT_MAX`]), уборку — только
    // в остатке бюджета
    if crit_rx.recv_timeout(CRITICAL_WAIT_MAX).is_err() {
        env.log("привязка MCP к сессии: запись не завершилась за 1,5 с");
    }
    if let Some(left) = env.http_left() {
        let _ = rest_rx.recv_timeout(left);
    }
    out
}

/// Запросы к серверу старта и дайджест (см. модуль).
fn digest_net(
    env: &Env,
    inp: &Input,
    s: &Settings,
    session: Option<&str>,
    source: Option<&str>,
    update_note: Option<&str>,
    route_note: &mut Option<String>,
) -> Output {
    // сводка журнала до сжатия (§9.2): только после `compact`/`resume`
    let summary = |st: &Settings| -> String {
        match session {
            Some(id)
                if matches!(source, Some("compact" | "resume"))
                    && st.flag_on(Flag::Recovery)
                    && st.flag_on(Flag::SessionJournal) =>
            {
                journal::render_summary(&journal::summarize(&journal::read(&env.root, id)))
            }
            _ => String::new(),
        }
    };
    // сервер недоступен — только сводка
    let local = |st: &Settings| -> Output {
        if !st.on(Kind::SessionStart) {
            return Output::Empty;
        }
        Output::context(&inp.event, &summary(st))
    };
    // хук поднял сроки в файлах агента (M8.9 T12) — первой строкой «подняты … со следующей
    // сессии», человеку — «сроки хуков обновлены»; что осталось старым (не поднялось или стоит в
    // файле уровня пользователя) — следующей строкой со списком событий и файлов; сообщение
    // человеку «zam init» — если старая запись в файле, который он правит
    let raised_line = agent_timeout::hooks_raised_line(&env.raised);
    let compact_prompt_line = agent_timeout::compact_prompt_line(env.compact_prompt.as_ref());
    let stale_line = agent_timeout::hooks_stale_line(&env.stale);
    let hooks_old = env.stale.iter().any(|h| h.by_init);
    let hooks_raised = !env.raised.is_empty();
    let hook_lines: Vec<&str> = raised_line
        .as_deref()
        .into_iter()
        .chain(compact_prompt_line.as_deref())
        .chain(stale_line.as_deref())
        .collect();
    // `/recall` не удался — строка агенту перед сводкой (аудит 3, A19): иначе тишина хука не
    // отличается от «памяти нечего сказать», а дайджеста и Rules у сессии нет; `late` — дайджест
    // придёт с опозданием (M8.7 §2.4)
    let failed = |st: &Settings, e: &crate::client::CliError, late: bool| -> Output {
        if !st.on(Kind::SessionStart) {
            return Output::Empty;
        }
        let note = unavailable_note(e, late);
        let tail = summary(st);
        let mut text = if tail.trim().is_empty() {
            note
        } else {
            format!("{note}\n\n{}", tail.trim())
        };
        if !hook_lines.is_empty() {
            text = format!("{}\n{text}", hook_lines.join("\n"));
        }
        with_note(
            env.agent,
            &inp.event,
            text,
            human_note(None, hooks_old, hooks_raised),
        )
    };
    // снимок сессии (M6 §8а): до `/recall`; без сервера — только в очередь
    let job = snapshot_queue::job_for_session_start(env, inp, s);
    let compact = source == Some("compact") && s.session_snapshot();
    let Some(client) = env.client() else {
        // клиента нет (причина уже в журнале) — снимок только в очередь
        if let Some(j) = job {
            snapshot_queue::run(env, s, j, false);
        }
        // нет токена для адреса — одна строка и агенту, иначе сбой не виден (M-4)
        return match env.missing_token_note() {
            Some(note) if s.on(Kind::SessionStart) => {
                let tail = summary(s);
                let text = if tail.trim().is_empty() {
                    note
                } else {
                    format!("{note}\n\n{}", tail.trim())
                };
                Output::context(&inp.event, &text)
            }
            _ => local(s),
        };
    };
    // очереди снимков, которые уходят до `/recall` (сессия снимка; после `compact` — своя)
    let first_ids: Vec<String> = job
        .as_ref()
        .map(|j| j.session.clone())
        .into_iter()
        .chain(session.filter(|_| compact).map(str::to_string))
        .collect();
    // сводка журнала — заранее: её место вычитается из предела канала (ревью 8a M6, C1)
    let tail_pre = summary(s);
    // Kimi Code: дайджест приходит с первым запросом — справке препроцессинга того запроса
    // место `DEEP_ROOM` (M8.4), если препроцессинг включён (кэш прошлого старта) и срок хука
    // запроса у агента его вмещает
    let deep_next = env.defers(Kind::SessionStart)
        && s.preprocess.is_some_and(|p| {
            p.on && s.on(Kind::Prompt)
                && agent_timeout::fits(
                    agent_timeout::start_prompt(env, session, source),
                    agent_timeout::deep_wait_ms(p.budget_ms),
                )
        });
    let solution = env.solution.as_ref().map(|x| x.id.clone());
    // напоминание о буфере изменений у ключевой точки (M8.5 §3 п. 6) — свой поток
    let changes_note = crate::cmd::changes::note::spawn(env, source);
    // `recovery` выключен в клиенте: `source` к серверу не уходит — эпоху начинает хук сам
    let epoch_source = matches!(source, Some("compact" | "resume" | "clear"))
        && s.client.get(Flag::Recovery) == Some(false);
    // версия блока инструкции в файле агента (R2; M8.7 §4.5 — и для сообщения человеку)
    let local_block = block_version(&env.cwd, &env.root, env.agent);
    // живость сессий проекта по процессам агента этой машины (M8.10 §7 п. 6): срок сбора — 50 мс
    // вместе с ключом своего процесса и сверкой процессов, не успели — поля нет; свой процесс
    // агента — явно, а не по своей привязке (её пишет поток `critical`)
    let local_live = session.filter(|_| solution.is_some()).and_then(|id| {
        let until = std::time::Instant::now() + binding::local_collect();
        let host = super::procs::host_id()?;
        let own = binding::own_agent_key(&host);
        let probe = super::procs::probe;
        binding::local_sessions(&env.root, id, own.as_ref(), &host, probe, until)
    });
    // тело `/recall` — и для доставки с опозданием (M8.7 §2.4)
    let recall_body = {
        let mut body = json!({
            "event": "session_start",
            "session_id": session,
            "solution": solution,
            "source": source,
            // строка карты кода — по `[hooks] code_map` клиента (M5.6 §10)
            "code_map": s.client.get(Flag::CodeMap) != Some(false),
            // предел канала минус сводка журнала: весь текст укладывает сервер
            // у Kimi Code дайджест приходит с первым `prompt`: место его подсказкам (M8);
            // свои строки клиента перед текстом сервера — тоже (M8.10 §17.3, D55)
            "output_limit": output::output_limit_kept(
                env.agent,
                &tail_pre,
                super::deferred::kept(env, deep_next)
                    + start_reserve(env, s, &hook_lines, session, source, update_note),
            ),
        });
        // `recovery` выключен в клиенте — сервер не строит пакет (по `source` он его и
        // выбирает; иначе `source` только в журнал DEBUG)
        if s.client.get(Flag::Recovery) == Some(false) {
            body["source"] = Value::Null;
        }
        if !s.client_on(Kind::SessionStart) {
            body["record"] = json!(false);
        }
        if let Some(v) = local_block {
            body["agent_block_version"] = json!(v);
        }
        if let Some(l) = &local_live {
            body["local_sessions"] = json!(l);
        }
        body
    };
    let (reg, recall, trig) = std::thread::scope(|sc| {
        // задачи сессии после сжатия и `resume` — в кэш (совет `/clear`, M8.7 §4.4)
        let sessinfo = session
            .filter(|_| matches!(source, Some("compact" | "resume")))
            .map(|id| {
                let c = &client;
                sc.spawn(move || {
                    if let Ok(v) = c
                        .get(&format!("/sessions/{}", encode_segment(id)), &[])
                        .and_then(read_json)
                    {
                        tasks::save(env, id, &v);
                    }
                })
            });
        let bump = session
            .filter(|_| epoch_source)
            .map(|id| sc.spawn(|| super::checkpoint::new_epoch(env, &client, id)));
        let reg = session.map(|id| {
            let body = json!({"id": id, "agent": env.agent.name(), "solution": solution});
            let c = &client;
            sc.spawn(move || c.post_json("/sessions", &body).map(|_| ()))
        });
        // контрольная группа A/B (M6 §12): метка — до `/recall`, в том же потоке, и только на
        // первом старте сессии (`startup`; `clear` у Claude Code — новая сессия): на повторных
        // стартах — флаг сервера из `/recall` (повторное ревью задачи 12, m1: иначе метка,
        // не успевшая на первом старте, поставила бы сессию в группу с середины)
        let first = matches!(source, Some("startup" | "clear"));
        let hold = session.filter(|id| first && holdout_pick(id, s.holdout()));
        let recall = {
            let body = &recall_body;
            let c = &client;
            sc.spawn(move || {
                // снимок сессии — до `/recall` (`recovery` и дайджест видят свежий снимок)
                match job {
                    Some(j) => snapshot_queue::run(env, s, j, true),
                    None => {
                        if let Some(id) = session.filter(|_| compact) {
                            snapshot_queue::flush_logged(env, id);
                        }
                    }
                }
                let Some(id) = hold else {
                    return (super::post_recall(env, c, body), false);
                };
                // метка — со своим сроком; `/recall` — общим клиентом: его срок абсолютный
                // (остаток бюджета хука), вышел — запрос не начнётся
                let held = env
                    .client_within(Duration::from_millis(holdout_ms()))
                    .is_some_and(|h| set_holdout(env, &h, id));
                (super::post_recall(env, c, body), held)
            })
        };
        let trig = sc.spawn(|| cache::refresh_triggers(env, &client, false));
        // очереди снимков других сессий (M6 §8а) и метки отложенного конца сессий (M7.6 §9.4
        // п. 2; они — и при выключенном снимке): параллельно `/recall`
        let snapq = {
            let except: Vec<&str> = first_ids.iter().map(String::as_str).collect();
            let snapshots = s.session_snapshot();
            sc.spawn(move || snapshot_queue::flush_others(env, &except, snapshots, session))
        };
        // очередь учёта локального вывода прошлой сессии хуков (M4.5 §9.5)
        let tokens = session
            .filter(|_| cache::tokens_queued(env, session))
            .map(|id| sc.spawn(|| cache::flush_tokens(env, &client, id)));
        // сначала очереди изменённых файлов, затем индекс ссылок в остатке бюджета: иначе
        // индекс может прийти без устарелости, которую выставит эта же отправка
        let want_refs = s.flag_on(Flag::FileContext) && env.solution.is_some();
        let c = &client;
        let refs = sc.spawn(move || {
            cache::flush_changed(env, c, None);
            want_refs.then(|| cache::refresh_file_refs(env, c))
        });
        match refs.join() {
            Ok(Some(Err(e))) => env.log(&format!("кэш file-refs не обновлён ({})", e.reason())),
            Err(_) => env.log("files/changed, file-refs: паника"),
            _ => {}
        }
        if let Some(h) = tokens
            && h.join().is_err()
        {
            env.log("sessions(tokens): паника");
        }
        if let Some(h) = bump
            && h.join().is_err()
        {
            env.log("sessions(new_epoch): паника");
        }
        if snapq.join().is_err() {
            env.log("snapshot(очереди): паника");
        }
        if let Some(h) = sessinfo
            && h.join().is_err()
        {
            env.log("sessions(задачи): паника");
        }
        (reg.map(|h| h.join()), recall.join(), trig.join())
    });
    match reg {
        Some(Ok(Err(e))) => env.log(&format!("регистрация сессии: {e}")),
        Some(Err(_)) => env.log("регистрация сессии: паника"),
        _ => {}
    }
    match trig {
        Ok(Ok((_, warnings))) => {
            for w in warnings {
                env.log(&format!("триггеры: предупреждение сервера: {w}"));
            }
        }
        Ok(Err(e)) => env.log(&format!("кэш триггеров не обновлён ({})", e.reason())),
        Err(_) => env.log("кэш триггеров: паника"),
    }
    let (v, holdout): (Value, bool) = match recall {
        Ok((Ok(v), held)) => {
            // маркер контрольной группы (M6 §12): по метке и по ответу сервера
            let holdout = held || v["holdout"].as_bool() == Some(true);
            if let Some(id) = session {
                cache::mark_holdout(env, id, holdout);
            }
            (v, holdout)
        }
        Ok((Err(e), held)) => {
            if let (Some(id), true) = (session, held) {
                cache::mark_holdout(env, id, true);
            }
            env.log(&format!("recall(session_start): {e}"));
            // контрольная группа — тишина и без строки о сбое
            if held {
                return local(s);
            }
            // не успел к сроку или сервер недоступен — доставка с опозданием (M8.7 §2.4)
            let late = s.on(Kind::SessionStart)
                && s.late_delivery()
                && late::retriable(&e)
                && session
                    .is_some_and(|id| late::spawn(env, id, late::EV_START, source, &recall_body));
            return failed(s, &e, late);
        }
        Err(_) => {
            env.log("recall(session_start): паника");
            return local(s);
        }
    };
    for w in cache::strings(&v["warnings"]) {
        env.log(&format!(
            "recall(session_start): предупреждение сервера: {w}"
        ));
    }
    let (mut server, mut preprocess) = (s.server, s.preprocess);
    if let Some((h, pre)) = remember_server_hooks(env, client.base(), &v) {
        server = h;
        preprocess = pre;
    }
    // регистрация сессии у посредника памяти (M9.1 §5.1): агент не включён — ничего; признак
    // контрольной группы — тот же, что у маркера сессии [решение контроллера M9.1]
    if let Some(id) = session {
        let note = super::proxy::register(
            env,
            env.agent,
            id,
            super::proxy::Extra {
                modes: cache::proxy_modes(&v),
                server: Some(client.base().to_string()),
                holdout,
            },
            inp.str("model"),
        );
        if !holdout {
            *route_note = note;
        }
    }
    let now = Settings {
        client: s.client,
        server,
        keys: s.keys,
        preprocess,
    };
    // срок хука запроса у агента (закреплён за сессией до запросов, M8.4 §3, M8.7 §2.2)
    let stale = stale_prompt_hook(env, session, source, &now);
    // контрольная группа A/B (M6 §12): ни дайджеста, ни сводки журнала
    if !now.on(Kind::SessionStart) || v["holdout"].as_bool() == Some(true) {
        return Output::Empty;
    }
    // блок инструкции устарел (ответ сервера M8.7 `agent_block {current, outdated}`; старый
    // сервер поля не шлёт — сообщение человеку только по сроку хуков, M8.7 §4.5)
    let block = v["agent_block"]["outdated"]
        .as_bool()
        .filter(|o| *o)
        .and_then(|_| v["agent_block"]["current"].as_u64())
        .map(|cur| (local_block, cur as u32));
    // сводка — та же, если флаги сервера её не изменили (журнал читается один раз)
    let same = |f: Flag| now.flag_on(f) == s.flag_on(f);
    let tail = if same(Flag::Recovery) && same(Flag::SessionJournal) {
        tail_pre
    } else {
        summary(&now)
    };
    let text = v["text"].as_str().unwrap_or_default();
    let server_size = output::size_in(text.trim(), env.agent);
    // M8.5 §3 п. 6: строка о буфере изменений — перед дайджестом сервера
    let text = crate::cmd::changes::note::with_note(changes_note, env, text);
    let text = text.as_str();
    // строки о старых и поднятых сроках хуков (M8.7 §2.2, M8.9 T12; препроцессинг — M8.4 §3) —
    // первыми: обрезка канала их не снимет
    let lines: Vec<&str> = hook_lines.iter().copied().chain(stale).collect();
    let head = match lines.join("\n") {
        l if l.is_empty() => text.to_string(),
        l if text.trim().is_empty() => l,
        l => format!("{l}\n{text}"),
    };
    let head = head.as_str();
    // итог обновления `zam` у Codex и Kimi Code ставит первой строкой [`with_update_note`] —
    // его место остаётся вне текста (M8.10 §17.3): иначе предел канала превысила бы она, и
    // обрезка при выводе сняла бы сводку журнала без строки в `hooks.log`
    let update = update_note.filter(|_| env.agent != Agent::Claude);
    let joined = [update.unwrap_or_default(), head.trim_end()]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let tail_size = match tail.trim() {
        "" => 0,
        t => output::size_in(t, env.agent) + 2,
    };
    let joined = match tail.trim() {
        "" => joined,
        t => format!("{joined}\n\n{t}"),
    };
    let parts = output::Parts {
        server: server_size,
        client: output::size_in(&joined, env.agent).saturating_sub(server_size + tail_size),
        tail: tail_size,
    };
    if let Some(m) = output::overflow(&joined, env.agent, parts) {
        env.log(&format!("session-start: {m}"));
    }
    let max = output::channel_max(env.agent).saturating_sub(lines_size(env.agent, update));
    let text = output::with_tail_within(head, &tail, max, env.agent);
    with_note(
        env.agent,
        &inp.event,
        text,
        human_note(block, hooks_old, hooks_raised),
    )
}

/// Место своих строк старта перед текстом сервера в единицах канала агента (M8.10 §17.3; D55 —
/// §11), каждая — с разделителем `\n`; итог — в `output_limit` `/recall` у всех агентов:
/// - строки сроков хуков `hook_lines` ([`agent_timeout::hooks_raised_line`],
///   [`agent_timeout::hooks_stale_line`]) — известны до запроса; те же строки, что выводит
///   [`digest_net`] (правка рецензии T13а, Minor 5: один источник);
/// - строка срока препроцессинга — по кэшу настроек `s` ([`stale_prompt_line`]); появилась только
///   по ответу сервера (смена настроек между стартами) — срабатывает страховка клиента;
/// - итог обновления `zam` `update_note` — у Codex и Kimi Code (у Claude Code он уходит в
///   `systemMessage` и места в контексте не занимает);
/// - строка буфера изменений — если она возможна ([`crate::cmd::changes::note::possible`]: старт
///   новой сессии проекта с решением — то же условие запускает её подсчёт): место её наибольшей
///   формы ([`crate::cmd::changes::note::reserve`]), строку считает свой поток параллельно
///   `/recall`; строки не оказалось — место пустует.
///
/// Сервер укладывает текст в остаток — хвост дайджеста (сводка журнала, последние разделы) не
/// режет страховочная обрезка клиента. Подпись шире брифа (`session`, `update_note`) **[решение
/// исполнителя M8.10]**: срок хука запроса — закреплённый за сессией, итог обновления прочитан до
/// запросов ([`run`]).
pub(super) fn start_reserve(
    env: &Env,
    s: &Settings,
    hook_lines: &[&str],
    session: Option<&str>,
    source: Option<&str>,
    update_note: Option<&str>,
) -> usize {
    let prompt = stale_prompt_line(env, session, source, s).map(|(line, _)| line);
    let update = update_note.filter(|_| env.agent != Agent::Claude);
    let lines = hook_lines.iter().copied().chain(prompt).chain(update);
    let note = crate::cmd::changes::note::possible(env, source)
        .then(|| crate::cmd::changes::note::reserve(env.agent) + 1);
    lines_size(env.agent, lines) + note.unwrap_or_default()
}

/// Место строк `lines` в единицах канала `agent`, каждая — с разделителем `\n`.
fn lines_size<'a>(agent: Agent, lines: impl IntoIterator<Item = &'a str>) -> usize {
    lines
        .into_iter()
        .map(|line| output::size_in(line, agent) + 1)
        .sum()
}

/// Запоминает настройки сервера из ответа `/recall(session_start)` (R5; M8.4 §3 —
/// `hooks.preprocess`, старый сервер поля не шлёт — препроцессинга нет; M9.1 §6.2 —
/// `hooks.proxy.modes`, [`cache::proxy_modes`]): кэш `hooks.json`. Нет объекта `hooks` — `None`.
/// Пишут `session-start` и процесс доставки с опозданием (M8.7 §2.4).
pub(super) fn remember_server_hooks(
    env: &Env,
    base: &str,
    v: &Value,
) -> Option<(HookFlags, Option<cache::PreprocessHook>)> {
    if !v["hooks"].is_object() {
        return None;
    }
    let h = serde_json::from_value::<HookFlags>(v["hooks"].clone()).ok()?;
    let pre =
        serde_json::from_value::<cache::PreprocessHook>(v["hooks"]["preprocess"].clone()).ok();
    cache::write_server_hooks(env, base, h, pre, cache::proxy_modes(v));
    Some((h, pre))
}

/// Сообщение человеку о поднятых сроках хуков (M8.9 T12).
pub const HOOKS_RAISED_NOTE: &str =
    "ZeroAIMemory: сроки хуков обновлены — действуют со следующей сессии";

/// Сообщение человеку (M8.7 §4.5): «ZeroAIMemory: обновите подключение — zam init (блок vN →
/// vM, сроки хуков)» — блок инструкции устарел (`block`: версия в файле и действующая) и/или
/// срок хуков у агента старый, а хук его не поднял (`hooks_old`); хук поднял сроки в файлах
/// агента (`hooks_raised`, M8.9 T12) — следующей строкой [`HOOKS_RAISED_NOTE`]. Ничего — `None`.
pub fn human_note(
    block: Option<(Option<u32>, u32)>,
    hooks_old: bool,
    hooks_raised: bool,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some((local, current)) = block {
        parts.push(match local {
            Some(l) => format!("блок v{l} → v{current}"),
            None => format!("блок → v{current}"),
        });
    }
    if hooks_old {
        parts.push("сроки хуков".to_string());
    }
    let mut lines: Vec<String> = Vec::new();
    if !parts.is_empty() {
        lines.push(format!(
            "ZeroAIMemory: обновите подключение — zam init ({})",
            parts.join(", ")
        ));
    }
    if hooks_raised {
        lines.push(HOOKS_RAISED_NOTE.to_string());
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Вывод старта с сообщением человеку `note`: у Claude Code — `systemMessage` рядом с
/// контекстом ([`Output::ContextNote`]; контекст может быть пуст), у Codex и Kimi Code — только
/// контекст (поддержка `systemMessage` у них не подтверждена; строка — в дайджесте).
fn with_note(agent: Agent, event: &str, text: String, note: Option<String>) -> Output {
    match note {
        Some(note) if agent == Agent::Claude => Output::ContextNote {
            event: event.to_string(),
            text: text.trim_end().to_string(),
            note,
        },
        _ => Output::context(event, &text),
    }
}

/// Препроцессинг запроса включён (M8.4 §3) и подсказки запроса тоже: срок хука запроса у агента
/// на этом старте сессии (тот, что закрепляется за ней, [`agent_timeout::start_prompt`]) не
/// вмещает ожидание справки (старый — 2 с — или неизвестен) — строка дайджеста
/// [`agent_timeout::STALE_LINE`].
fn stale_prompt_hook(
    env: &Env,
    session: Option<&str>,
    source: Option<&str>,
    st: &Settings,
) -> Option<&'static str> {
    let (line, ms) = stale_prompt_line(env, session, source, st)?;
    env.log(&format!(
        "препроцессинг: срок хука запроса у агента {} мс не вмещает ожидание справки — строка \
         «{}» в дайджесте",
        ms.map_or("неизвестен".to_string(), |m| m.to_string()),
        if line == agent_timeout::STALE_NEXT_LINE {
            "со следующей сессии"
        } else {
            "обновите хуки"
        }
    ));
    Some(line)
}

/// Строка срока препроцессинга [`stale_prompt_hook`] без журнала и срок хука запроса у агента
/// (мс, `None` — неизвестен): место строки до `/recall` — по кэшу настроек ([`start_reserve`]).
fn stale_prompt_line(
    env: &Env,
    session: Option<&str>,
    source: Option<&str>,
    st: &Settings,
) -> Option<(&'static str, Option<u64>)> {
    let p = st.preprocess.filter(|p| p.on && st.on(Kind::Prompt))?;
    let ms = agent_timeout::start_prompt(env, session, source);
    if agent_timeout::fits(ms, agent_timeout::deep_wait_ms(p.budget_ms)) {
        return None;
    }
    // срок этой сессии известен, а в файлах агента запрос уже не старый (поднят автоподъёмом,
    // M8.9 T12, или `zam init` посреди сессии) — со следующей сессии, без совета `zam init`
    let fixed = ms.is_some()
        && !env
            .stale
            .iter()
            .any(|h| h.event == agent_timeout::PROMPT_EVENT && h.kind == Kind::Prompt.as_str());
    let line = if fixed {
        agent_timeout::STALE_NEXT_LINE
    } else {
        agent_timeout::STALE_LINE
    };
    Some((line, ms))
}

/// Срок `POST /sessions {id, holdout: true}` внутри бюджета `session-start`, мс (повторы при сбое
/// сети — в нём).
pub const HOLDOUT_MS: u64 = 1000;

/// Строка агенту о несостоявшемся дайджесте (аудит 3, A19): причина — классом (срок, сеть, код
/// ответа), без текста ответа сервера (§10.7); что сделать — запросить память позже, а при
/// отклонённом токене (401: отозван, неверный, пользователь отключён) — заменить токен: повтор
/// с тем же токеном не поможет (решение владельца 2026-11-30). Токен без этого проекта в
/// области (403 `/problems/token-scope`, M8.2 §1.4) — своя строка: нужен токен с проектом.
/// `late` — запущена доставка с опозданием (M8.7 §2.4): дайджест придёт со следующим хуком.
fn unavailable_note(e: &crate::client::CliError, late: bool) -> String {
    // токен не даёт доступа к проекту (M8.2 §1.4, 403 `/problems/token-scope`): повтор не
    // поможет — нужен токен с этим проектом
    if e.is_token_scope() {
        return "ZeroAIMemory: токен не даёт доступа к этому проекту — дайджест и Rules не \
                получены; нужен токен с этим проектом (`zam init --token <токен>`). Выпуск — \
                WebUI, «Аккаунт» → «Мои токены»."
            .to_string();
    }
    if e.http_status() == Some(401) {
        return "ZeroAIMemory: сервер памяти отклонил токен (отозван или неверный) — дайджест и \
                Rules этой сессии не получены, запросы к памяти не пройдут; нужен действующий \
                токен: `zam init --token <токен>` (выпуск — WebUI, «Аккаунт» → «Мои токены»)."
            .to_string();
    }
    let why = if e.is_unsent() || e.is_timeout() {
        "не ответил за срок хука".to_string()
    } else if e.is_network() {
        "недоступен".to_string()
    } else {
        match e.http_status() {
            Some(code) => format!("ответил ошибкой HTTP {code}"),
            None => "ответил неразборчиво".to_string(),
        }
    };
    if late {
        return format!(
            "ZeroAIMemory: сервер памяти {why} — дайджест и Rules этой сессии придут с опозданием, \
             со следующей подсказкой хука; нужны раньше — `memory_recall` (без MCP — `zam search`)."
        );
    }
    format!(
        "ZeroAIMemory: сервер памяти {why} — дайджест и Rules этой сессии не получены; \
         запросите память позже (`memory_recall`, без MCP — `zam search`)."
    )
}

/// Срок метки контрольной группы, мс: [`HOLDOUT_MS`]; отладочная сборка или фича `test-hooks` —
/// `ZAM_TEST_HOOK_HOLDOUT_MS` (тесты содержимого под нагрузкой, как `ZAM_TEST_HOOK_IMPACT_MS`).
fn holdout_ms() -> u64 {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if let Some(ms) = std::env::var("ZAM_TEST_HOOK_HOLDOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return ms;
    }
    HOLDOUT_MS
}

/// Соль хэша контрольной группы A/B (смена — новое разбиение сессий).
const HOLDOUT_SALT: &[u8] = b"zam-holdout-v1\0";

/// Сессия `id` — в контрольной группе A/B при доле `p` (M6 §12): первые 8 байт
/// blake3(соль ‖ id) как доля от 2^64 меньше `p`. Детерминировано: повторный старт той же сессии
/// (compact, resume) даёт то же решение; `p = 0` — никогда.
pub fn holdout_pick(id: &str, p: f64) -> bool {
    if p <= 0.0 {
        return false;
    }
    let mut h = blake3::Hasher::new();
    h.update(HOLDOUT_SALT);
    h.update(id.as_bytes());
    let b = h.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&b.as_bytes()[..8]);
    (u64::from_le_bytes(first) as f64 / 18_446_744_073_709_551_616.0) < p
}

/// `POST /sessions {id, holdout: true}` (M6 §12) — отдельный запрос: старый сервер
/// (`deny_unknown_fields`) отвечает 400 про неизвестное поле `holdout` — молча; прочее — в
/// `hooks.log` (`sessions(holdout): …`). `true` — метка поставлена.
fn set_holdout(env: &Env, client: &crate::client::Client, id: &str) -> bool {
    let body = json!({"id": id, "holdout": true});
    match client.post_json("/sessions", &body) {
        Ok(_) => true,
        Err(e)
            if e.http_status() == Some(400)
                && e.problem
                    .as_ref()
                    .and_then(|p| p["detail"].as_str())
                    .is_some_and(|d| d.contains("holdout")) =>
        {
            false
        }
        Err(e) => {
            env.log(&format!("sessions(holdout): {e}"));
            false
        }
    }
}

/// Версия блока инструкции (R2): маркер `<!-- zeroaimemory:begin vN -->` ближайшего
/// CLAUDE.local.md/CLAUDE.md/AGENTS.md вверх от `cwd` до корня проекта включительно (Codex —
/// сначала AGENTS.md, CLAUDE.local.md — нет; Kimi Code — только AGENTS.md). Нет маркера или
/// версии — `None`.
pub fn block_version(cwd: &Path, root: &Path, agent: super::Agent) -> Option<u32> {
    block_file(cwd, root, agent).map(|(_, v)| v)
}

/// [`block_version`] вместе с файлом, где найден маркер (`zam status`: строка блока у каждого
/// агента проекта — с именем файла).
pub fn block_file(cwd: &Path, root: &Path, agent: super::Agent) -> Option<(PathBuf, u32)> {
    // блок Claude Code бывает в CLAUDE.local.md (`zam init --block-to local`, M7.6 §9.5 п. 1) —
    // в порядке поиска адреса (§11.4 п. 3); Codex его не читает
    // Kimi Code читает AGENTS.md (CLAUDE.md — не подтверждено, M8)
    let names: &[&str] = match agent {
        super::Agent::Claude => &["CLAUDE.local.md", "CLAUDE.md", "AGENTS.md"],
        super::Agent::Codex => &["AGENTS.md", "CLAUDE.md"],
        super::Agent::Kimi => &["AGENTS.md"],
    };
    let stop = if cwd.starts_with(root) {
        Some(root)
    } else {
        None
    };
    for dir in crate::locate::ancestors(cwd) {
        for n in names {
            let p = dir.join(n);
            if let Some(v) = marker_version(&p) {
                return Some((p, v));
            }
        }
        if stop == Some(dir) {
            break;
        }
    }
    None
}

/// Версия из маркера файла: `<!-- zeroaimemory:begin v2 -->` → 2.
fn marker_version(path: &Path) -> Option<u32> {
    let m = std::fs::metadata(path).ok()?;
    if !m.is_file() || m.len() > MD_MAX {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    // BOM в начале файла (fix round 1, I-1)
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    text.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(BEGIN)?;
        let rest = rest.trim_start().strip_prefix('v')?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/zam-cli-hook")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Доля контрольной группы по хэшу близка к p, решение детерминировано, `p = 0` — никого.
    #[test]
    fn holdout_pick_share_and_determinism() {
        let ids: Vec<String> = (0..4000).map(|i| format!("s-{i}")).collect();
        for p in [0.1, 0.25, 0.5] {
            let n = ids.iter().filter(|id| holdout_pick(id, p)).count() as f64;
            let share = n / ids.len() as f64;
            assert!((share - p).abs() < 0.03, "p={p}: {share}");
        }
        assert!(ids.iter().all(|id| !holdout_pick(id, 0.0)));
        // меньшая доля — подмножество большей (одна и та же сессия не «перескакивает»)
        assert!(
            ids.iter()
                .filter(|id| holdout_pick(id, 0.1))
                .all(|id| holdout_pick(id, 0.5))
        );
        assert_eq!(holdout_pick("s-7", 0.5), holdout_pick("s-7", 0.5));
        // закреплённые значения: та же функция повторена в тестах `zam-cli`
        // (`tests/common::holdout_pick`) — смена соли или формулы должна сломать оба
        let pinned: Vec<bool> = (0..8)
            .map(|i| holdout_pick(&format!("pin-{i}"), 0.5))
            .collect();
        assert_eq!(pinned, PINNED_HOLDOUT, "{pinned:?}");
    }

    /// M8.7 §4.5: сообщение человеку — блок устарел и/или сроки хуков старые; у Claude Code —
    /// `systemMessage`, у Codex и Kimi — только контекст.
    #[test]
    fn human_note_and_render() {
        assert_eq!(human_note(None, false, false), None);
        assert_eq!(
            human_note(Some((Some(8), 11)), true, false).as_deref(),
            Some("ZeroAIMemory: обновите подключение — zam init (блок v8 → v11, сроки хуков)")
        );
        assert_eq!(
            human_note(Some((None, 11)), false, false).as_deref(),
            Some("ZeroAIMemory: обновите подключение — zam init (блок → v11)")
        );
        assert_eq!(
            human_note(None, true, false).as_deref(),
            Some("ZeroAIMemory: обновите подключение — zam init (сроки хуков)")
        );
        // M8.9 T12: сроки подняты хуком — вместо «zam init (сроки хуков)»; блок — по-прежнему
        assert_eq!(
            human_note(None, false, true).as_deref(),
            Some("ZeroAIMemory: сроки хуков обновлены — действуют со следующей сессии")
        );
        assert_eq!(
            human_note(Some((Some(8), 11)), false, true).as_deref(),
            Some(
                "ZeroAIMemory: обновите подключение — zam init (блок v8 → v11)\nZeroAIMemory: \
                 сроки хуков обновлены — действуют со следующей сессии"
            )
        );
        let note = human_note(None, true, false);
        let c = with_note(
            Agent::Claude,
            "SessionStart",
            "Дайджест.".into(),
            note.clone(),
        );
        let v: Value = serde_json::from_str(&c.render(Agent::Claude)).unwrap();
        assert_eq!(
            v["systemMessage"],
            "ZeroAIMemory: обновите подключение — zam init (сроки хуков)"
        );
        assert_eq!(v["hookSpecificOutput"]["additionalContext"], "Дайджест.");
        let x = with_note(
            Agent::Codex,
            "SessionStart",
            "Дайджест.".into(),
            note.clone(),
        );
        assert_eq!(x, Output::context("SessionStart", "Дайджест."));
        // пустой дайджест — у Claude Code сообщение всё равно уходит человеку
        let e = with_note(Agent::Claude, "SessionStart", String::new(), note);
        let v: Value = serde_json::from_str(&e.render(Agent::Claude)).unwrap();
        assert!(v["systemMessage"].is_string(), "{v}");
        assert_eq!(
            with_note(Agent::Kimi, "SessionStart", String::new(), None),
            Output::Empty
        );
    }

    /// M8.9 §6.3: итог обновления — у Claude Code первой частью `systemMessage` (вместе с прежним
    /// сообщением человеку), у Codex и Kimi — первой строкой дайджеста; пустой дайджест — только
    /// итог.
    #[test]
    fn update_note_joins_human_message() {
        const N: &str = "ZeroAIMemory: zam обновлён до 0.0.34";
        const E: &str = "SessionStart";
        let ctx = || Output::context(E, "Дайджест.");
        assert_eq!(
            add_note(Agent::Claude, E, ctx(), N),
            Ok(Output::ContextNote {
                event: "SessionStart".into(),
                text: "Дайджест.".into(),
                note: N.into(),
            })
        );
        let old = with_note(
            Agent::Claude,
            "SessionStart",
            String::new(),
            human_note(None, true, false),
        );
        let v: Value = serde_json::from_str(
            &add_note(Agent::Claude, E, old, N)
                .unwrap()
                .render(Agent::Claude),
        )
        .unwrap();
        assert_eq!(
            v["systemMessage"],
            format!("{N}\nZeroAIMemory: обновите подключение — zam init (сроки хуков)")
        );
        assert_eq!(v["hookSpecificOutput"]["additionalContext"], "");
        for agent in [Agent::Codex, Agent::Kimi] {
            assert_eq!(
                add_note(agent, E, ctx(), N),
                Ok(Output::context(E, &format!("{N}\nДайджест.")))
            );
            assert_eq!(
                add_note(agent, E, Output::Empty, N),
                Ok(Output::context(E, N))
            );
        }
        assert_eq!(
            add_note(Agent::Claude, E, Output::Empty, N),
            Ok(Output::ContextNote {
                event: E.into(),
                text: String::new(),
                note: N.into(),
            })
        );
        let plain = Output::plain("x");
        assert_eq!(add_note(Agent::Claude, E, plain.clone(), N), Err(plain));
    }

    /// M8.10 §11, D50: итог обновления отмечается показанным только после записи вывода: запись
    /// не удалась — отметки нет (строка повторится); записан — отметка и счётчик показа; вывода
    /// нет (тишина) — действие отброшено и не выполняется со следующим выводом.
    #[test]
    fn mark_reported_after_emit() {
        use crate::cmd::update::{auto, state};
        struct Broken;
        impl std::io::Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("канал закрыт"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let d = tmp("update-emit");
        let (repo, home) = (d.join("repo"), d.join("home"));
        std::fs::create_dir_all(repo.join(".zeroaimemory")).unwrap();
        let env = Env::new(
            Kind::SessionStart,
            Agent::Codex,
            std::time::Instant::now(),
            repo,
            home.clone(),
        );
        let rec = state::UpdateRecord::finished(
            "0.0.33".into(),
            "0.0.35".into(),
            1_800_000_000,
            None,
            true,
            None,
        );
        state::write(&home, &rec).unwrap();
        let raw = br#"{"hook_event_name":"SessionStart","session_id":"s1"}"#.to_vec();
        let inp = Input::parse(&super::super::input::from_bytes(raw)).unwrap();
        let s = Settings::default();
        let with = || {
            let out = with_update_note(
                &env,
                &inp,
                &s,
                Output::context("SessionStart", "Дайджест."),
                auto::pending_note(&home),
            );
            assert_eq!(
                out.context_text(),
                Some("ZeroAIMemory: zam обновлён до 0.0.35\nДайджест.")
            );
            out.render(env.agent)
        };
        let reported = || state::read(&home).unwrap().reported;
        // запись вывода не удалась — отметки нет
        let text = with();
        assert!(!reported(), "до записи вывода — не отмечен");
        assert!(!output::emit_to(&mut Broken, &text, |_| {}));
        assert!(!reported());
        // вывод записан — отмечен
        let text = with();
        let mut buf = Vec::new();
        assert!(output::emit_to(&mut buf, &text, |_| {}));
        assert_eq!(String::from_utf8(buf).unwrap(), text);
        let marked = state::read(&home).unwrap();
        assert_eq!((marked.reported, marked.shown), (true, 1), "{marked:?}");
        // отброшенное действие не выполняется со следующим выводом
        state::write(&home, &rec).unwrap();
        with();
        assert!(!output::emit_to(&mut Vec::new(), "", |_| {}), "вывода нет");
        assert!(output::emit_to(&mut Vec::new(), "другой вывод\n", |_| {}));
        assert!(!reported());
    }

    /// M8.10 §11, D55: место своих строк старта в `output_limit` — каждая с разделителем, в
    /// единицах канала агента (символы у Claude Code, байты у прочих).
    #[test]
    fn lines_size_units() {
        let raised = "ZeroAIMemory: сроки подняты";
        let note = "ZeroAIMemory: zam обновлён до 0.0.35";
        assert_eq!(lines_size(Agent::Claude, []), 0);
        assert_eq!(
            lines_size(Agent::Claude, [raised]),
            raised.chars().count() + 1
        );
        for agent in [Agent::Codex, Agent::Kimi] {
            assert_eq!(
                lines_size(agent, [raised, note]),
                raised.len() + 1 + note.len() + 1
            );
        }
        // в теле `/recall` — вычтено вместе с прочим
        let max =
            output::output_limit_kept(Agent::Codex, "", lines_size(Agent::Codex, [raised, note]));
        assert_eq!(
            max["max"],
            output::CODEX_MAX_BYTES - (raised.len() + note.len() + 2)
        );
    }

    /// Окружение старта в каталоге `root` для [`start_reserve`].
    fn start_env(root: &Path, agent: Agent) -> Env {
        Env {
            kind: Kind::SessionStart,
            agent,
            started: std::time::Instant::now(),
            cwd: root.to_path_buf(),
            root: root.to_path_buf(),
            solution: None,
            home: root.join("home"),
            budget: Kind::SessionStart.default_budget_ms(),
            agent_ms: None,
            stale: Vec::new(),
            raised: Vec::new(),
            compact_prompt: None,
            start_hooks: None,
            inject: false,
            proxy_note: None,
        }
    }

    /// M8.10 §17.3: место строк клиента до `/recall` — строки сроков хуков (те, что выведет
    /// старт), итог обновления `zam` (не у Claude Code: там он в `systemMessage`); строка буфера
    /// изменений — только если возможна: решение проекта, старт новой сессии (`startup`, `clear`
    /// или без `source`) и журнал изменений — `CHANGELOG.md` корня или запомненный `[changes]
    /// file` (M8.10 §17.6в п. 3: без журнала строки нет — и места нет).
    #[test]
    fn start_reserve_lines_and_note() {
        let root = tmp("start-reserve");
        let s = Settings::default();
        let note = "ZeroAIMemory: zam обновлён до 0.0.35";
        let raised = "ZeroAIMemory: сроки хуков подняты";
        let mut env = start_env(&root, Agent::Codex);
        assert_eq!(start_reserve(&env, &s, &[], None, Some("startup"), None), 0);
        assert_eq!(
            start_reserve(&env, &s, &[], None, Some("startup"), Some(note)),
            note.len() + 1
        );
        assert_eq!(
            start_reserve(&env, &s, &[raised], None, Some("startup"), Some(note)),
            raised.len() + 1 + note.len() + 1
        );
        // нет решения — строки буфера нет и с `CHANGELOG.md`
        std::fs::write(root.join("CHANGELOG.md"), "# Журнал изменений\n").unwrap();
        assert_eq!(start_reserve(&env, &s, &[], None, Some("startup"), None), 0);
        env.solution = Some(crate::target::Solution {
            id: "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e77".into(),
            name: "Проект".into(),
        });
        let r = crate::cmd::changes::note::reserve(Agent::Codex) + 1;
        for src in [Some("startup"), Some("clear"), None] {
            assert_eq!(start_reserve(&env, &s, &[], None, src, None), r, "{src:?}");
        }
        assert_eq!(
            start_reserve(&env, &s, &[], None, Some("startup"), Some(note)),
            r + note.len() + 1
        );
        for src in ["compact", "resume"] {
            assert_eq!(
                start_reserve(&env, &s, &[], None, Some(src), None),
                0,
                "{src}"
            );
        }
        // Claude Code: итог обновления места не занимает, строка буфера — в символах
        let claude = start_env(&root, Agent::Claude);
        let claude = Env {
            solution: env.solution.clone(),
            ..claude
        };
        assert_eq!(
            start_reserve(&claude, &s, &[], None, Some("startup"), Some(note)),
            crate::cmd::changes::note::reserve(Agent::Claude) + 1
        );
        // без журнала изменений строки нет (M8.10 §17.6в п. 3) — и места нет
        std::fs::remove_file(root.join("CHANGELOG.md")).unwrap();
        assert_eq!(start_reserve(&env, &s, &[], None, Some("startup"), None), 0);
        // журнал по запомненному пути `[changes] file` — место снова есть
        std::fs::create_dir_all(root.join(".zeroaimemory")).unwrap();
        std::fs::write(
            root.join(".zeroaimemory/config.toml"),
            "[changes]\nfile = \"docs/CHANGELOG.md\"\n",
        )
        .unwrap();
        assert_eq!(start_reserve(&env, &s, &[], None, Some("startup"), None), r);
    }

    #[test]
    fn digest_note_ignores_changelog_link_outside_root() {
        let root = tmp("digest-note-link-outside");
        let outside = root.with_extension("outside.md");
        let _ = std::fs::remove_file(&outside);
        std::fs::write(&outside, "# Внешний журнал\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("CHANGELOG.md")).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_file(&outside, root.join("CHANGELOG.md")) {
            eprintln!("пропуск: нет права на файловую ссылку: {e}");
            return;
        }
        let mut env = start_env(&root, Agent::Codex);
        env.solution = Some(crate::target::Solution {
            id: "0192f1c4-7a1e-7c3b-9a55-2b1f6f0d9e77".into(),
            name: "Проект".into(),
        });
        assert!(!crate::cmd::changes::note::possible(&env, Some("startup")));
        assert_eq!(
            start_reserve(&env, &Settings::default(), &[], None, Some("startup"), None),
            0
        );
    }

    /// `holdout_pick("pin-0".."pin-7", 0.5)`.
    const PINNED_HOLDOUT: [bool; 8] = [false, true, true, true, false, true, true, false];

    #[test]
    fn block_version_nearest_file() {
        let root = tmp("block-version");
        let sub = root.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            root.join("CLAUDE.md"),
            "# x\n<!-- zeroaimemory:begin v2 -->\nZeroAIMemoryUrl=http://h\n<!-- zeroaimemory:end -->\n",
        )
        .unwrap();
        assert_eq!(
            block_version(&sub, &root, super::super::Agent::Claude),
            Some(2)
        );
        std::fs::write(root.join("a/AGENTS.md"), "<!-- zeroaimemory:begin v1 -->\n").unwrap();
        assert_eq!(
            block_version(&sub, &root, super::super::Agent::Codex),
            Some(1)
        );
        assert_eq!(
            block_version(&sub, &root, super::super::Agent::Claude),
            Some(1)
        );
        // выше корня проекта не ищем
        assert_eq!(
            block_version(&sub, &root.join("a/b"), super::super::Agent::Claude),
            None
        );
        std::fs::write(root.join("a/b/CLAUDE.md"), "<!-- zeroaimemory:begin -->\n").unwrap();
        assert_eq!(
            block_version(&sub, &root.join("a/b"), super::super::Agent::Claude),
            None
        );
    }

    /// M7.6 §9.5 п. 1: блок `zam init --block-to local` — в CLAUDE.local.md: его версию находит
    /// Claude Code (раньше CLAUDE.md того же каталога), Codex — нет; файл только со строкой адреса
    /// (`--url-to local`) версию не задаёт.
    #[test]
    fn block_version_read_from_claude_local() {
        let root = tmp("block-version-local");
        let claude = super::super::Agent::Claude;
        std::fs::write(
            root.join("CLAUDE.local.md"),
            "# заметки\n\n<!-- zeroaimemory:begin v8 -->\nZeroAIMemoryUrl=http://h\n<!-- zeroaimemory:end -->\n",
        )
        .unwrap();
        assert_eq!(block_version(&root, &root, claude), Some(8));
        std::fs::write(root.join("CLAUDE.md"), "<!-- zeroaimemory:begin v7 -->\n").unwrap();
        assert_eq!(block_version(&root, &root, claude), Some(8));
        assert_eq!(
            block_version(&root, &root, super::super::Agent::Codex),
            Some(7)
        );
        std::fs::write(root.join("CLAUDE.local.md"), "ZeroAIMemoryUrl=http://h\n").unwrap();
        assert_eq!(block_version(&root, &root, claude), Some(7));
    }
}
