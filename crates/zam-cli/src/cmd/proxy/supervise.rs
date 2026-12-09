//! Надзор за посредником памяти (M9.1 §9.1, §9.3–§9.5): надзиратель `zam proxy run`
//! ([`run_supervisor`]), запуск надзирателя хуками и включением ([`start_detached`],
//! [`bring_up`]), остановка ([`stop_running`], [`wind_down`]), аварийный возврат агентов на прямой
//! путь ([`handle_failed`]) и передача после `zam update` ([`after_update`]).
//!
//! - **Единственный надзиратель** — исключительная блокировка `run.lock` на всё время работы.
//!   Занята — «надзиратель уже работает», код 0. Надзиратель, запущенный хуком или автозапуском
//!   (`--background`), ждёт её до [`RUN_LOCK_WAIT`] **[решение исполнителя M9.1]**: хук держит
//!   блокировку, пока запускает процесс, — второй хук в это время надзирателя не запускает.
//! - **`serve` — дочерний процесс** `<exe> proxy serve --supervisor-pid <pid>` с окружением
//!   надзирателя без изменений (решение контроллера M9.1, i:01M982E7M6EP4A0DJ6ZCFW1X45): у
//!   автозапуска — окружение входа в систему, у запуска хуком — окружение агента. Путь `exe`
//!   берётся при запуске надзирателя ([`procs::own_exe`]): после `zam update` новый `serve`
//!   запускается уже из нового файла (§9.5). stdout `serve` читается построчно: `ready <порт>` —
//!   запущен, `drained` — приём закрыт; stderr — построчно в `proxy.log` (строка `serve: …`) и
//!   для причины неудачи.
//! - **Исходы `serve`:** нет `ready` за [`READY_WAIT`] (5 с) — неудача, процесс убивается;
//!   `drained` — сразу новый `serve`, прежний дообслуживает соединения и выходит сам (его не
//!   убивают, решение контроллера M9.1); код 0 — посредник остановлен, надзиратель выходит с
//!   кодом 0; код 4 (`serve.lock` занят) — осиротевший `serve` прежнего надзирателя: живой по
//!   `run.json` принимается под надзор ([`Supervisor::adopt`]: pid и `serve.lock` раз в
//!   [`TICK`], `/_zam/health`, после выхода — новый `serve`; `run.json` — с pid нового
//!   надзирателя), иначе — неудача (решение контроллера M9.1); прочий выход — неудача.
//! - **Проверка** `/_zam/health` раз в [`HEALTH_EVERY`] (10 с) с ключом установки, напрямую на
//!   `127.0.0.1`: 200 с `"zam":"proxy"` и 503 (все соединения заняты) — живой (решение
//!   контроллера M9.1); [`HEALTH_MISSES`] (3) промаха подряд — процесс убивается, неудача.
//! - **Неудачи:** перезапуск сразу, затем с паузами [`PAUSES`] (1, 2, 5, 10, 30 с); [`FAIL_LIMIT`]
//!   (5) неудач за [`FAIL_WINDOW`] (2 мин) — `failed.json {reason, at}`, автозапуск снимается,
//!   выход с кодом 1. `serve`, проработавший [`FAIL_WINDOW`], обнуляет счёт и паузы. Причина —
//!   понятная человеку строка без секретов: код 1 `serve` различается по тексту stderr
//!   ([`reason_of`]: порт занят, ключ, блокировка, настройки), сам текст в `failed.json` не
//!   попадает. С `failed.json` надзиратель не запускается (код 1): цикл «запуск → неудачи →
//!   возврат» заново не идёт, пока человек не включит посредник снова ([`bring_up`] снимает
//!   отметку).
//! - **Аварийный возврат** ([`handle_failed`], §9.4) — под `agents.lock` (решение контроллера
//!   M9.1): `failed.json` перечитывается (возврат уже сделал другой процесс — ничего), агенты —
//!   на прямой путь (`agents::disable_locked`), итог — [`Fallback`]: кто возвращён и кого
//!   вернуть не удалось. Возвращены все — `failed.json` переименовывается в
//!   `failed.handled.json` с отметкой `noted` (заметка показана человеку); нет — `failed.json`
//!   остаётся, возврат повторит следующий хук или команда, заметка называет тех и других
//!   (решение контроллера M9.1). Автозапуск снимается. Хук ждёт `agents.lock` не дольше
//!   [`HOOK_LOCK_WAIT`] (200 мс), команда — до 10 с; не взят — `failed.json` не тронут.
//! - **Заметка о возврате** (решение контроллера M9.1): хук показывает её сразу (`noted: true`);
//!   команда человека — строкой в stderr, и `noted: true`, только если stderr — терминал. Иначе
//!   `noted: false`: заметку один раз покажет ближайший хук или команда в терминале
//!   ([`take_note`]). Хук контрольной группы Codex и Kimi Code пишет её только в журнал — отметка
//!   снова `noted: false` ([`unnote`]). Включённых агентов не было — возвращать некого, заметки
//!   нет.
//! - **Включение** (решение контроллера M9.1): `failed.json` снимает само включение агентов под
//!   `agents.lock`, до записи `agents.json` (`agents::enable`: хук с аварийным возвратом не
//!   выключит только что включённых); [`bring_up`] отмечает отложенную заметку показанной,
//!   ставит автозапуск ([`super::autostart`]) и запускает надзирателя отсоединённо
//!   ([`start_detached`]; служба systemd уже запущена `enable --now` — без второго
//!   **[решение исполнителя M9.1]**), до [`START_WAIT`] (2 с) ожидания `/_zam/health`; не
//!   поднялся — предупреждение, агенты остаются включёнными (поднимут хуки). Отсоединённый
//!   надзиратель на Windows выходит из job object агента (`CREATE_BREAKAWAY_FROM_JOB`; job не
//!   разрешает — запуск без флага, решение контроллера M9.1).
//! - **Остановка** ([`stop_running`], общая с `zam proxy stop`): надзиратель по pid из `run.json`
//!   завершается (иначе после `drained` он поднял бы новый `serve`), затем `serve` закрывает
//!   приём по `/_zam/drain` и выходит сам, дообслужив потоки. Процесс уже вышел (служба systemd
//!   остановлена `disable --now`) или pid точно у другого процесса ([`Owned::Foreign`]) —
//!   остановлен, без предупреждения (строка в журнал). Сверить нельзя ([`Owned::Unverified`]) —
//!   не трогается, человеку — предупреждение со ссылкой на журнал (решение контроллера M9.1,
//!   рецензия задачи 10). Без предупреждений — `run.json` снимается.
//! - **Свой процесс** ([`own`], решение контроллера M9.1): pid в `run.json` устаревает (надзиратель
//!   погиб с job агента, перезагрузка) и может достаться `zam mcp`, хуку или `zam update`. Процесс
//!   из `run.json` трогается (завершение, `/_zam/drain`, приём под надзор) только при совпадении:
//!   имя — имя этого `zam` или его отложенной копии `zam update` (`zam.old`, `zam.old-N`,
//!   [`crate::cmd::update::replace::old_copy_base`]: на Windows работающий `zam.exe`
//!   переименован), время создания — записанное в `run.json` ([`procs::StartMark::same`]): на
//!   Linux — тики от загрузки (`*_start_ticks`, точное равенство в той же загрузке — метка `host`;
//!   перевод часов сдвигает `btime` и мс, тики — нет), иначе мс (`*_created`, допуск
//!   [`CREATED_SLACK_MS`]). Без записи вовсе (прежний `run.json`, ОС без тиков) — по
//!   `started_at`: надзиратель создан не позже, `serve` — не раньше чем за [`READY_WAIT`] до него.
//!   Не совпало (другое имя, время, загрузка — [`Owned::Foreign`]) или сверить нельзя (тики только
//!   у одной стороны, имя или время не читаются, метка загрузки неизвестна —
//!   [`Owned::Unverified`]) — процесс не трогается, одна строка в журнал; ключ управления на порт
//!   из такого `run.json` не отправляется ([`wait_health`]; решение контроллера M9.1: порт мог
//!   занять чужой процесс). Приём под надзор пишет в `run.json` pid и время создания надзирателя
//!   с нынешней меткой загрузки (`host`).
//! - **Тесты** (отладочная сборка и фича `test-hooks`): `ZAM_TEST_PROXY_FAST=1` делит паузы и
//!   срок проверки на 20 ([`FAST_DIV`]); срок `ready` и окно неудач — нет (решение контроллера
//!   M9.1: пять неудач под нагрузкой не всегда укладываются в 6 с). `ZAM_TEST_PROXY_RUN=0` — хуки
//!   и включение надзирателя не запускают, а хуки и команды не делают аварийного возврата
//!   (`tests/common` ставит его всем тестам, кроме тестов надзора: тест без подмены домашнего
//!   каталога не тронет агентов владельца) **[решение исполнителя M9.1]**.
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::agents::{self, WARN};
use super::agents_file::read_agents;
use super::autostart::{self, Autostart};
use super::control::{self, KEY_HEADER, RunInfo, read_run, write_run};
use super::log::log;
use super::paths::{ProxyPaths, try_lock_file};
use crate::client::{CliError, EXIT_CONFIG, EXIT_CONFLICT};
use crate::cmd::hook::Agent;
use crate::cmd::hook::cache::{now_rfc3339, write_atomic};
use crate::cmd::hook::procs::{self, ProcInfo, StartMark};
use crate::cmd::update::replace::old_copy_base;

/// Срок строки `ready` нового `serve`.
pub const READY_WAIT: Duration = Duration::from_secs(5);
/// Проверка `/_zam/health`.
pub const HEALTH_EVERY: Duration = Duration::from_secs(10);
/// Промахов проверки подряд до перезапуска.
pub const HEALTH_MISSES: u32 = 3;
/// Паузы перед перезапуском после неудач подряд: сразу, затем 1, 2, 5, 10, 30 с.
pub const PAUSES: [Duration; 6] = [
    Duration::ZERO,
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// Неудач в окне [`FAIL_WINDOW`] до аварийного возврата.
pub const FAIL_LIMIT: usize = 5;
/// Окно неудач.
pub const FAIL_WINDOW: Duration = Duration::from_secs(120);
/// Ожидание `/_zam/health` после включения.
pub const START_WAIT: Duration = Duration::from_secs(2);
/// Ожидание `run.lock` надзирателем, запущенным хуком или автозапуском.
pub const RUN_LOCK_WAIT: Duration = Duration::from_secs(2);
/// Ожидание `agents.lock` аварийным возвратом в хуке (решение контроллера M9.1: хук быстрый).
pub const HOOK_LOCK_WAIT: Duration = Duration::from_millis(200);
/// Шаг надзора: строки stdout, выход процесса, `serve.lock` принятого `serve`.
pub const TICK: Duration = Duration::from_millis(100);
/// Срок одного запроса к `/_zam/*` (подключение, запись, чтение).
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
/// Причина: ключ управления не читается (без пути к секрету — только имя файла).
pub const KEY_UNREADABLE: &str = "ключ ~/.zeroaimemory/proxy/key не читается";
/// Делитель сроков `ZAM_TEST_PROXY_FAST=1`: только там, где подмена действует ([`fast`]).
#[cfg(any(feature = "test-hooks", debug_assertions))]
const FAST_DIV: u32 = 20;
/// Строк stderr `serve` для причины неудачи.
const STDERR_TAIL: usize = 20;
/// Предел строки stderr `serve` в журнале, символов.
const STDERR_LINE_MAX: usize = 300;
/// Предел читаемого `failed.json`, байт.
const FAILED_MAX: u64 = 64 * 1024;
/// Предел причины, символов.
const REASON_MAX: usize = 300;
/// Предел читаемого ответа `/_zam/*`, байт.
const REPLY_MAX: usize = 64 * 1024;
/// Допуск сверки времени создания процесса с `run.json` в мс — там, где нет тиков (Windows:
/// время создания сохранено при создании процесса).
pub const CREATED_SLACK_MS: u64 = 1_500;

/// Текст заметки человеку после аварийного возврата (§9.4).
pub fn failed_note(reason: &str) -> String {
    format!(
        "Посредник памяти не запустился ({reason}); агенты переключены на прямой путь. Включить \
         снова: zam proxy enable"
    )
}

/// `failed.json`: причина и время (RFC 3339 UTC); `failed.handled.json` — они же и отметка
/// заметки.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub reason: String,
    pub at: String,
    /// Только `failed.handled.json` (решение контроллера M9.1): заметка о возврате показана
    /// человеку; `false` — возврат сделала команда без терминала, заметку покажет ближайший хук.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noted: Option<bool>,
    /// Только `failed.handled.json` (0.0.37-m9.1.1, Д7 живой проверки): сессия, в вывод хука
    /// которой ушла заметка. Показанной (`noted: true`) её отмечает следующий хук той же сессии —
    /// сессия жива, вывод дошёл; сессия упала — заметку снова берёт хук другой сессии.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_in: Option<String>,
}

/// Кому идёт заметка о возврате ([`handle_failed`], [`take_note`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteTo<'a> {
    /// Никому (команда без терминала): заметка остаётся отложенной.
    Nobody,
    /// Терминал человека: показана сразу.
    Terminal,
    /// Вывод хука сессии `id`: показанной её отметит следующий хук той же сессии.
    Session(&'a str),
}

/// Итог аварийного возврата ([`handle_failed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// Причина из `failed.json` (без управляющих символов).
    pub reason: String,
    /// Агенты, возвращённые на прямой путь этим вызовом.
    pub returned: Vec<Agent>,
    /// Агенты, которых вернуть не удалось: `failed.json` остаётся, возврат повторят следующий хук
    /// или команда.
    pub left: Vec<Agent>,
    /// Включённые агенты до возврата были (решение контроллера M9.1): не было — заметки нет.
    pub had: bool,
    /// Возврат довершён этим вызовом и заметка отмечена показанной (`noted: true` в
    /// `failed.handled.json`): не дошла до человека — отметку снимает [`unnote`].
    pub noted: bool,
}

impl Fallback {
    /// Заметка человеку (§9.4): возвращены все — [`failed_note`]; иначе — кто возвращён и кого
    /// вернуть не удалось (решение контроллера M9.1). Включённых агентов не было — `None`.
    pub fn note(&self) -> Option<String> {
        if !self.had && self.left.is_empty() {
            return None;
        }
        if self.left.is_empty() {
            return Some(failed_note(&self.reason));
        }
        let names = |v: &[Agent]| {
            v.iter()
                .map(|a| agents::title(*a))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let back = if self.returned.is_empty() {
            String::new()
        } else {
            format!("на прямой путь переключены: {}; ", names(&self.returned))
        };
        Some(format!(
            "Посредник памяти не запустился ({}); {back}не переключены: {} — повтор при \
             следующем запуске zam; журнал: ~/.zeroaimemory/logs/proxy.log",
            self.reason,
            names(&self.left)
        ))
    }
}

/// Тестовая подмена: `ZAM_TEST_PROXY_FAST=1` (отладочная сборка и фича `test-hooks`).
fn fast() -> u32 {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if std::env::var("ZAM_TEST_PROXY_FAST").as_deref() == Ok("1") {
        return FAST_DIV;
    }
    1
}

/// Срок `d` с тестовым делителем ([`fast`]).
fn scaled(d: Duration) -> Duration {
    d / fast()
}

/// Хуки и включение запускают надзирателя, хуки и команды делают аварийный возврат: в отладочной
/// сборке и с фичей `test-hooks` `ZAM_TEST_PROXY_RUN=0` запрещает (модуль).
pub fn run_allowed() -> bool {
    #[cfg(any(feature = "test-hooks", debug_assertions))]
    if std::env::var("ZAM_TEST_PROXY_RUN").as_deref() == Ok("0") {
        return false;
    }
    true
}

/// Хотя бы один агент включён в `agents.json` (сбой чтения — нет).
pub fn any_enabled(paths: &ProxyPaths) -> bool {
    read_agents(paths).is_ok_and(|f| f.agents.values().any(|a| a.enabled))
}

/// Процесс из `run.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Надзиратель (`supervisor_pid`, `supervisor_created`).
    Supervisor,
    /// `serve` (`serve_pid`, `serve_created`).
    Serve,
}

/// Итог сверки процесса из `run.json` ([`own`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owned {
    /// Свой живой процесс.
    Own,
    /// Живого процесса с этим pid нет.
    Gone,
    /// pid точно у другого процесса — другое имя, другое время создания, запись другой загрузки:
    /// свой процесс вышел, как при [`Owned::Gone`]. Не трогать; причина — для журнала.
    Foreign(String),
    /// Сверить нельзя — тики запуска только у одной стороны, имя или время создания не
    /// читаются: процесс может быть своим. Не трогать; причина — для журнала, человеку —
    /// предупреждение (решение контроллера M9.1, рецензия задачи 10).
    Unverified(String),
}

/// Запись `run.json` о процессе для сверки ([`judge`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Recorded {
    /// Время создания процесса.
    mark: StartMark,
    /// Метка среды и загрузки записи ([`procs::host_id`]) совпала с нынешней: тики — от той же
    /// загрузки; `None` — сравнить нельзя (метки нет в `run.json` или её не дала система).
    same_boot: Option<bool>,
    /// Время записи `run.json` (`started_at`), секунды Unix.
    started: Option<i64>,
}

/// Сверка процесса `p` (`None` — его нет) с записью `run.json` `rec` (модуль, решение контроллера
/// M9.1): имя — имя этого `zam` `me` с точностью до отложенной копии ([`old_copy_base`]); время
/// создания — записанное ([`StartMark::same`]: тики — точное равенство, только в той же загрузке;
/// без тиков — мс с допуском [`CREATED_SLACK_MS`]). Записи времени нет вовсе (прежний `run.json`),
/// а тиков у процесса нет — по времени записи `started` (доли секунды отброшены): надзиратель
/// создан не позже, `serve` — не раньше чем за [`READY_WAIT`] до неё. Другое имя, несовпавшее
/// время, запись другой загрузки — точно чужой ([`Owned::Foreign`]); тики только у одной
/// стороны, имя или время не прочитались, метка загрузки неизвестна (нет в `run.json` или её не
/// дала система) — сверить нельзя ([`Owned::Unverified`]; решение контроллера M9.1, рецензия
/// задачи 11).
fn judge(p: Option<&ProcInfo>, me: &str, rec: &Recorded, role: Role) -> Owned {
    let Some(p) = p else {
        return Owned::Gone;
    };
    let Some(name) = p.name.as_deref() else {
        return Owned::Unverified("имя процесса не читается".to_string());
    };
    fn base(n: &str) -> &str {
        old_copy_base(n).unwrap_or(n)
    }
    if base(name) != base(me) {
        return Owned::Foreign(format!("это процесс {name}"));
    }
    let probed = StartMark::of(p);
    if rec.mark.ticks.is_some() && probed.ticks.is_some() {
        // тики сравнимы только в одной загрузке; метка неизвестна — не «другая загрузка»
        // **[решение контроллера M9.1]**
        match rec.same_boot {
            Some(true) => {}
            Some(false) => return Owned::Foreign("run.json другой загрузки системы".to_string()),
            None => {
                return Owned::Unverified(
                    "метка загрузки системы неизвестна (run.json или система)".to_string(),
                );
            }
        }
    }
    let ok = if rec.mark == StartMark::default() && probed.ticks.is_none() {
        let Some(at) = probed.ms else {
            return Owned::Unverified("время создания процесса не читается".to_string());
        };
        let Some(s) = rec.started.and_then(|s| u64::try_from(s).ok()) else {
            return Owned::Unverified("в run.json нет времени создания и записи".to_string());
        };
        let at_ms = s.saturating_mul(1000);
        let latest = at_ms + 1000 + CREATED_SLACK_MS;
        let earliest = at_ms.saturating_sub(READY_WAIT.as_millis() as u64 + CREATED_SLACK_MS);
        match role {
            Role::Supervisor => at <= latest,
            Role::Serve => (earliest..=latest).contains(&at),
        }
    } else {
        match rec.mark.same(&probed, CREATED_SLACK_MS) {
            Some(same) => same,
            None if rec.mark.ticks.is_some() != probed.ticks.is_some() => {
                return Owned::Unverified(
                    "тики запуска есть только у одной стороны (run.json или процесс)".to_string(),
                );
            }
            None => return Owned::Unverified("время создания процесса не читается".to_string()),
        }
    };
    if ok {
        Owned::Own
    } else {
        Owned::Foreign("время создания не совпадает с run.json".to_string())
    }
}

/// Процесс `role` из `run.json` `run` — свой (модуль; [`judge`] с именем этого `zam` и нынешней
/// меткой загрузки).
pub fn own(run: &RunInfo, role: Role) -> Owned {
    let (pid, mark) = match role {
        Role::Supervisor => match run.supervisor_pid {
            Some(p) => (p, run.supervisor_mark()),
            None => return Owned::Gone,
        },
        Role::Serve => (run.serve_pid, run.serve_mark()),
    };
    let Some(me) = procs::own_exe().ok().as_deref().and_then(procs::exe_name) else {
        return Owned::Unverified("путь к этому zam неизвестен".to_string());
    };
    let rec = Recorded {
        mark,
        same_boot: run
            .host
            .as_ref()
            .zip(procs::host_id())
            .map(|(rec, now)| *rec == now),
        started: zam_core::time::unix_secs(&run.started_at),
    };
    judge(procs::probe(pid).as_ref(), &me, &rec, role)
}

/// Причина в предупреждении человеку о процессе из `run.json`, который не тронут.
const UNKNOWN_PROC: &str = "процесс не опознан — см. ~/.zeroaimemory/logs/proxy.log";

/// Строка журнала о процессе из `run.json`, который не тронут ([`Owned::Foreign`],
/// [`Owned::Unverified`]).
fn untouched(paths: &ProxyPaths, what: &str, pid: u32, why: &str) {
    log(
        paths,
        &format!("{what} pid {pid} из run.json не тронут: {why}"),
    );
}

/// `run.json`, у которого `serve` — свой живой процесс ([`own`]).
pub fn live_run(paths: &ProxyPaths) -> Option<RunInfo> {
    read_run(paths).filter(|r| own(r, Role::Serve) == Owned::Own)
}

/// Включённые агенты в `agents.json`; не читается — `None`.
fn enabled_agents(paths: &ProxyPaths) -> Option<Vec<Agent>> {
    let f = read_agents(paths).ok()?;
    Some(
        agents::ALL
            .into_iter()
            .filter(|a| f.agents.get(a.name()).is_some_and(|e| e.enabled))
            .collect(),
    )
}

/// Блокировка `path` с ожиданием до `wait` (`ZERO` — без ожидания).
fn lock_within(path: &Path, wait: Duration) -> std::io::Result<Option<File>> {
    let until = Instant::now() + wait;
    loop {
        match try_lock_file(path)? {
            Some(f) => return Ok(Some(f)),
            None if Instant::now() < until => std::thread::sleep(TICK),
            None => return Ok(None),
        }
    }
}

/// Строка человеку в интерактивном запуске (не `--background`).
fn say(background: bool, line: &str) {
    if !background {
        println!("{line}");
    }
}

/// `zam proxy run` (см. модуль): надзиратель до остановки `serve` (код 0) или аварийного возврата
/// (код 1).
pub fn run_supervisor(home: &Path, background: bool) -> Result<(), CliError> {
    let paths = ProxyPaths::new(home);
    let wait = if background {
        RUN_LOCK_WAIT
    } else {
        Duration::ZERO
    };
    let lock = lock_within(&paths.run_lock(), wait)
        .map_err(|e| CliError::config(format!("блокировка {}: {e}", paths.run_lock().display())))?;
    let Some(_lock) = lock else {
        say(background, "надзиратель посредника памяти уже работает");
        return Ok(());
    };
    if let Some(f) = read_failed(&paths) {
        log(
            &paths,
            &format!(
                "надзиратель не запущен: посредник выключен аварийно ({})",
                f.reason
            ),
        );
        return Err(CliError::config(format!(
            "посредник памяти выключен аварийно ({}): агенты возвращаются на прямой путь; \
             включить снова: zam proxy enable",
            f.reason
        )));
    }
    if background && !any_enabled(&paths) {
        log(&paths, "надзиратель не запущен: включённых агентов нет");
        return Ok(());
    }
    let exe = procs::own_exe()
        .map_err(|e| CliError::config(format!("путь к этому zam неизвестен: {e}")))?;
    let me = std::process::id();
    log(&paths, &format!("надзиратель запущен: pid {me}"));
    let mut s = Supervisor {
        paths,
        home: home.to_path_buf(),
        exe,
        me,
        mark: StartMark::of_pid(std::process::id()),
        background,
        fails: VecDeque::new(),
        streak: 0,
        retired: Vec::new(),
    };
    let out = s.run();
    log(
        &s.paths,
        &match &out {
            Ok(()) => "надзиратель остановлен".to_string(),
            Err(e) => format!("надзиратель остановлен: {}", e.msg),
        },
    );
    out
}

/// Исход одного запуска `serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Exit {
    /// Код 0: посредник остановлен — надзиратель выходит.
    Stopped,
    /// `drained` (или принятый `serve` отпустил `serve.lock`): сразу новый `serve`.
    Drained,
    /// Код 4: `serve.lock` занят.
    Busy,
    /// Неудача с причиной для человека.
    Failed(String),
}

/// Запущенный `serve`.
struct Serve {
    child: Child,
    /// Строки stdout.
    lines: Receiver<String>,
    /// Последние строки stderr и поток их чтения.
    stderr: Arc<Mutex<VecDeque<String>>>,
    stderr_reader: Option<std::thread::JoinHandle<()>>,
    started: Instant,
    port: u16,
}

/// Состояние надзирателя.
struct Supervisor {
    paths: ProxyPaths,
    home: PathBuf,
    exe: PathBuf,
    me: u32,
    /// Время создания надзирателя (`run.json` после приёма `serve` под надзор).
    mark: StartMark,
    background: bool,
    /// Время неудач в окне [`FAIL_WINDOW`].
    fails: VecDeque<Instant>,
    /// Неудач подряд (номер паузы).
    streak: usize,
    /// Прежние `serve` после `drained`: дообслуживают соединения, их только подбирают.
    retired: Vec<Child>,
}

impl Supervisor {
    /// Цикл запусков (см. модуль).
    fn run(&mut self) -> Result<(), CliError> {
        loop {
            let exit = match self.start() {
                Ok(serve) => self.watch(serve),
                Err(exit) => exit,
            };
            let exit = if exit == Exit::Busy {
                self.adopt()
            } else {
                exit
            };
            match exit {
                Exit::Stopped => return Ok(()),
                Exit::Drained | Exit::Busy => {}
                Exit::Failed(reason) => {
                    log(&self.paths, &format!("посредник: неудача — {reason}"));
                    say(self.background, &format!("посредник памяти: {reason}"));
                    if let Some(e) = self.note_failure(&reason) {
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Неудача `reason`: счёт в окне; предел — `failed.json`, автозапуск снят, ошибка с кодом 1;
    /// иначе — пауза по ряду [`PAUSES`].
    fn note_failure(&mut self, reason: &str) -> Option<CliError> {
        let now = Instant::now();
        // окно — без тестового делителя (решение контроллера M9.1, модуль)
        let window = FAIL_WINDOW;
        while self
            .fails
            .front()
            .is_some_and(|t| now.duration_since(*t) > window)
        {
            self.fails.pop_front();
        }
        self.fails.push_back(now);
        self.streak += 1;
        if self.fails.len() >= FAIL_LIMIT {
            let f = Failed {
                reason: clean_reason(reason),
                at: now_rfc3339(),
                noted: None,
                shown_in: None,
            };
            if let Err(e) = write_state(&self.paths.failed(), &f) {
                log(&self.paths, &format!("failed.json не записан: {e}"));
            }
            if let Err(e) = autostart::uninstall() {
                log(&self.paths, &format!("автозапуск не снят: {}", e.msg));
            }
            return Some(CliError::config(format!(
                "посредник памяти не поднимается ({}): {FAIL_LIMIT} неудач за 2 мин — агенты \
                 будут переключены на прямой путь (failed.json)",
                f.reason
            )));
        }
        let pause = PAUSES[(self.streak - 1).min(PAUSES.len() - 1)];
        self.sleep(scaled(pause));
        None
    }

    /// Пауза с подбором прежних `serve`.
    fn sleep(&mut self, d: Duration) {
        let until = Instant::now() + d;
        while Instant::now() < until {
            self.reap();
            std::thread::sleep(TICK.min(until.saturating_duration_since(Instant::now())));
        }
    }

    /// Подобрать вышедшие прежние `serve`.
    fn reap(&mut self) {
        self.retired
            .retain_mut(|c| matches!(c.try_wait(), Ok(None)));
    }

    /// Ключ установки (его создаёт `serve`); нет — `None`.
    fn key(&self) -> Option<String> {
        control::read_key(&self.paths).ok().flatten()
    }

    /// Запустить `serve` и дождаться `ready`; иначе — исход.
    fn start(&mut self) -> Result<Serve, Exit> {
        if let Err(e) = crate::locate::home_proxy_port(&self.home) {
            log(&self.paths, &format!("настройки посредника: {e}"));
            return Err(Exit::Failed(
                "настройки ~/.zeroaimemory/config.toml не читаются ([proxy] port)".to_string(),
            ));
        }
        let mut c = Command::new(&self.exe);
        c.args(["proxy", "serve", "--supervisor-pid"])
            .arg(self.me.to_string())
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| {
            log(
                &self.paths,
                &format!("serve не запускается ({}): {e}", self.exe.display()),
            );
            Exit::Failed(format!("zam не запускается ({})", self.exe.display()))
        })?;
        let (tx, lines) = channel();
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for l in BufReader::new(out).lines() {
                    let Ok(l) = l else { break };
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
        }
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_reader = child.stderr.take().map(|err| {
            let (tail, paths) = (Arc::clone(&stderr), self.paths.clone());
            std::thread::spawn(move || read_stderr(err, &tail, &paths))
        });
        let mut s = Serve {
            child,
            lines,
            stderr,
            stderr_reader,
            started: Instant::now(),
            port: 0,
        };
        let until = Instant::now() + READY_WAIT;
        loop {
            match s.lines.recv_timeout(TICK) {
                Ok(l) => {
                    if let Some(port) = l.strip_prefix("ready ").and_then(|p| p.trim().parse().ok())
                    {
                        s.port = port;
                        s.started = Instant::now();
                        log(
                            &self.paths,
                            &format!("serve запущен: pid {}, порт {port}", s.child.id()),
                        );
                        say(
                            self.background,
                            &format!(
                                "посредник памяти работает: 127.0.0.1:{port} (pid {})",
                                s.child.id()
                            ),
                        );
                        return Ok(s);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
            }
            if let Ok(Some(st)) = s.child.try_wait() {
                return Err(exit_of(&mut s, st, &self.home));
            }
            if Instant::now() >= until {
                let _ = s.child.kill();
                let _ = s.child.wait();
                return Err(Exit::Failed(
                    "посредник не ответил «ready» за 5 с".to_string(),
                ));
            }
        }
    }

    /// Надзор за запущенным `serve` до его исхода.
    fn watch(&mut self, mut s: Serve) -> Exit {
        let every = scaled(HEALTH_EVERY);
        let mut next = Instant::now() + every;
        let mut misses = 0;
        loop {
            self.reap();
            match s.lines.recv_timeout(TICK) {
                Ok(l) if l.trim() == "drained" => {
                    log(
                        &self.paths,
                        &format!(
                            "serve pid {} закрыл приём (drained): новый serve, прежний \
                             дообслуживает соединения",
                            s.child.id()
                        ),
                    );
                    self.retired.push(s.child);
                    self.streak = 0;
                    return Exit::Drained;
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
            }
            if let Ok(Some(st)) = s.child.try_wait() {
                return exit_of(&mut s, st, &self.home);
            }
            // проработал окно — счёт неудач и паузы с начала
            if s.started.elapsed() >= FAIL_WINDOW && (self.streak > 0 || !self.fails.is_empty()) {
                self.streak = 0;
                self.fails.clear();
            }
            if Instant::now() >= next {
                next = Instant::now() + every;
                if self.healthy(s.port) {
                    misses = 0;
                } else {
                    misses += 1;
                    log(
                        &self.paths,
                        &format!(
                            "serve pid {}: /_zam/health не ответил ({misses})",
                            s.child.id()
                        ),
                    );
                }
                if misses >= HEALTH_MISSES {
                    let _ = s.child.kill();
                    let _ = s.child.wait();
                    return Exit::Failed(
                        "посредник перестал отвечать на проверку /_zam/health".to_string(),
                    );
                }
            }
        }
    }

    /// Проверка `/_zam/health` на порту `port`; ключа нет — не живой.
    fn healthy(&self, port: u16) -> bool {
        self.key().is_some_and(|k| health(port, &k))
    }

    /// Код 4: `serve.lock` занят. Живой свой `serve` из `run.json` ([`own`]) принимается под
    /// надзор до выхода или закрытия приёма (`serve.lock` свободен); нет такого — неудача (см.
    /// модуль).
    fn adopt(&mut self) -> Exit {
        let foreign = || Exit::Failed("serve.lock занят процессом, которого нет в run.json".into());
        let Some(mut run) = read_run(&self.paths) else {
            return foreign();
        };
        let pid = run.serve_pid;
        match own(&run, Role::Serve) {
            Owned::Own => {}
            Owned::Gone => return foreign(),
            Owned::Foreign(why) | Owned::Unverified(why) => {
                untouched(&self.paths, "serve", pid, &why);
                return foreign();
            }
        }
        log(
            &self.paths,
            &format!(
                "serve pid {pid} уже работает (порт {}): под надзором",
                run.port
            ),
        );
        run = adopted(run, self.me, self.mark, procs::host_id());
        if let Err(e) = write_run(&self.paths, &run) {
            log(&self.paths, &format!("run.json не записан: {e}"));
        }
        let every = scaled(HEALTH_EVERY);
        let mut next = Instant::now() + every;
        let mut misses = 0;
        loop {
            self.sleep(TICK);
            // приём закрыт (drain) или процесс вышел — `serve.lock` свободен
            match try_lock_file(&self.paths.serve_lock()) {
                Ok(Some(lock)) => {
                    drop(lock);
                    log(&self.paths, &format!("serve pid {pid} отпустил serve.lock"));
                    return Exit::Drained;
                }
                Ok(None) => {}
                Err(e) => {
                    return Exit::Failed(format!(
                        "блокировка ~/.zeroaimemory/proxy/serve.lock не открывается ({})",
                        e.kind()
                    ));
                }
            }
            // процесс вышел (pid мог достаться другому) — новый `serve`
            if own(&run, Role::Serve) != Owned::Own {
                return Exit::Drained;
            }
            if Instant::now() >= next {
                next = Instant::now() + every;
                misses = if self.healthy(run.port) {
                    0
                } else {
                    misses + 1
                };
                if misses >= HEALTH_MISSES {
                    // сверка — прямо перед завершением (решение контроллера M9.1)
                    match own(&run, Role::Serve) {
                        Owned::Own => {
                            if let Err(e) = procs::terminate(pid) {
                                log(&self.paths, &format!("serve pid {pid} не завершён: {e}"));
                            }
                        }
                        Owned::Gone => {}
                        Owned::Foreign(why) | Owned::Unverified(why) => {
                            untouched(&self.paths, "serve", pid, &why);
                        }
                    }
                    return Exit::Failed(
                        "посредник перестал отвечать на проверку /_zam/health".to_string(),
                    );
                }
            }
        }
    }
}

/// `run.json` `run` после приёма `serve` под надзор ([`Supervisor::adopt`]): pid надзирателя
/// `me`, время его создания `mark` и метка среды и загрузки `host` ([`procs::host_id`]) — тики
/// надзирателя от нынешней загрузки сверяются только при совпавшей метке (решение контроллера
/// M9.1, рецензия задачи 10).
fn adopted(mut run: RunInfo, me: u32, mark: StartMark, host: Option<String>) -> RunInfo {
    run.supervisor_pid = Some(me);
    run.set_supervisor_mark(mark);
    run.host = host;
    run
}

/// Строки stderr `serve`: в журнал (`serve: …`, обрезаны) и в хвост для причины неудачи.
fn read_stderr(err: impl Read, tail: &Mutex<VecDeque<String>>, paths: &ProxyPaths) {
    for l in BufReader::new(err).lines() {
        let Ok(l) = l else { break };
        let l: String = l.chars().take(STDERR_LINE_MAX).collect();
        if l.trim().is_empty() {
            continue;
        }
        log(paths, &format!("serve: {l}"));
        let mut t = tail.lock().unwrap_or_else(PoisonError::into_inner);
        if t.len() >= STDERR_TAIL {
            t.pop_front();
        }
        t.push_back(l);
    }
}

/// Исход вышедшего `serve` по коду и stderr.
fn exit_of(s: &mut Serve, st: ExitStatus, home: &Path) -> Exit {
    if let Some(h) = s.stderr_reader.take() {
        let _ = h.join();
    }
    match st.code() {
        Some(0) => Exit::Stopped,
        Some(c) if c == i32::from(EXIT_CONFLICT) => Exit::Busy,
        code => {
            let text = s
                .stderr
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let port = crate::locate::home_proxy_port(home).ok();
            Exit::Failed(reason_of(code, &text, port))
        }
    }
}

/// Причина неудачи `serve` для человека (решение контроллера M9.1): код 1 различается по тексту
/// stderr `text`, сам текст в причину не попадает (без секретов); `port` — `[proxy] port`.
pub fn reason_of(code: Option<i32>, text: &str, port: Option<u16>) -> String {
    let port = port.map_or_else(|| "посредника".to_string(), |p| format!("127.0.0.1:{p}"));
    if code == Some(i32::from(EXIT_CONFIG)) {
        if text.contains("не занял порт") {
            return format!(
                "порт {port} занят другой программой — смените [proxy] port в \
                 ~/.zeroaimemory/config.toml"
            );
        }
        if text.contains("ключ установки посредника") || text.contains("proxy/key")
        {
            return "ключ посредника ~/.zeroaimemory/proxy/key не читается".to_string();
        }
        if text.contains("блокировка") {
            return "блокировка ~/.zeroaimemory/proxy/serve.lock не открывается".to_string();
        }
        if text.contains("[proxy] port") || text.contains("config.toml") {
            return "настройки ~/.zeroaimemory/config.toml не читаются ([proxy] port)".to_string();
        }
        if text.contains("поток приёма") {
            return "поток приёма посредника упал".to_string();
        }
    }
    match code {
        Some(c) => format!("посредник завершился с кодом {c}"),
        None => "посредник завершился аварийно".to_string(),
    }
}

/// Причина для `failed.json`: без управляющих символов, не длиннее [`REASON_MAX`] символов.
fn clean_reason(r: &str) -> String {
    let r: String = r
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(REASON_MAX)
        .collect();
    if r.trim().is_empty() {
        "причина не записана".to_string()
    } else {
        r.trim().to_string()
    }
}

/// `failed.json` или `failed.handled.json` по пути `path`; нет файла — `None`; не разбирается —
/// причина «не записана», отметки заметки нет.
fn read_state(path: &Path) -> Option<Failed> {
    if !path.exists() {
        return None;
    }
    let text = zam_core::fsx::read_small_text(path, FAILED_MAX).unwrap_or_default();
    Some(
        serde_json::from_str::<Failed>(&text).unwrap_or_else(|_| Failed {
            reason: String::new(),
            at: String::new(),
            noted: None,
            shown_in: None,
        }),
    )
}

/// Записать `failed.json` или `failed.handled.json` атомарно.
fn write_state(path: &Path, f: &Failed) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(f).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    write_atomic(path, &bytes)
}

/// `failed.json`; нет файла — `None`; не разбирается — причина «не записана».
pub fn read_failed(paths: &ProxyPaths) -> Option<Failed> {
    read_state(&paths.failed())
}

/// Аварийный возврат (§9.4, модуль): есть `failed.json` — под `agents.lock` он перечитывается,
/// агенты возвращаются на прямой путь (`agents::disable_locked` с причиной). Возвращены все —
/// `failed.json` переименовывается в `failed.handled.json` с отметкой `noted` (заметка показана
/// человеку; `false` — её покажет [`take_note`]); нет — `failed.json` остаётся (решение
/// контроллера M9.1). Включённых агентов не было — заметки нет, отметка `noted: true`.
/// Автозапуск снимается, когда кто-то возвращён или возврат довершён (не на
/// каждой попытке хука). Итог — [`Fallback`]. Файла нет или возврат уже довершил другой процесс
/// — `None`. `agents.lock` не взят за `wait` (хук — [`HOOK_LOCK_WAIT`], команда —
/// `agents::files::LOCK_WAIT`) — `None`, `failed.json` не тронут: возврат повторит следующий хук
/// или команда (решение контроллера M9.1). Сбои — в журнал посредника.
pub fn handle_failed(home: &Path, wait: Duration, to: NoteTo<'_>) -> Option<Fallback> {
    let paths = ProxyPaths::new(home);
    read_failed(&paths)?;
    let lock = match agents::files::lock_within(&paths, wait) {
        Ok(Some(l)) => l,
        Ok(None) => {
            log(
                &paths,
                &format!(
                    "аварийный возврат отложен: {} занят дольше {} мс",
                    paths.agents_lock().display(),
                    wait.as_millis()
                ),
            );
            return None;
        }
        Err(e) => {
            log(
                &paths,
                &format!(
                    "аварийный возврат отложен: {}: {e}",
                    paths.agents_lock().display()
                ),
            );
            return None;
        }
    };
    // под блокировкой — заново: возврат мог довершить другой процесс (два хука сразу не сообщат
    // дважды)
    let f = read_failed(&paths)?;
    let reason = clean_reason(&f.reason);
    let before = enabled_agents(&paths);
    let done = agents::disable_locked(home, &agents::ALL, Some(&reason));
    // кто остался включённым — того вернуть не удалось; `agents.json` не читается — никто
    let left = enabled_agents(&paths)
        .or_else(|| before.clone())
        .unwrap_or_else(|| agents::ALL.to_vec());
    // включённых не было — возвращать некого, заметки нет (решение контроллера M9.1); `agents.json`
    // не читался — считается, что были
    let had = before.as_ref().is_none_or(|b| !b.is_empty());
    let returned: Vec<Agent> = before
        .unwrap_or_default()
        .into_iter()
        .filter(|a| !left.contains(a))
        .collect();
    let mut fb = Fallback {
        reason,
        returned,
        left,
        had,
        noted: false,
    };
    if let Err(e) = &done {
        log(
            &paths,
            &format!(
                "аварийный возврат ({}): не все агенты возвращены — {}",
                fb.reason,
                e.msg.replace('\n', "; ")
            ),
        );
    }
    if fb.left.is_empty() {
        // возвращены все — отметка «возврат сделан» с отметкой заметки
        match zam_core::fsx::rename_over(&paths.failed(), &paths.failed_handled()) {
            Ok(()) => {
                // заметки нет — показывать нечего; в вывод хука — показанной её отметит
                // следующий хук той же сессии
                let handled = Failed {
                    noted: Some(to == NoteTo::Terminal || !fb.had),
                    shown_in: match to {
                        NoteTo::Session(id) if fb.had => Some(id.to_string()),
                        _ => None,
                    },
                    ..f
                };
                match write_state(&paths.failed_handled(), &handled) {
                    Ok(()) => fb.noted = to != NoteTo::Nobody && fb.had,
                    Err(e) => log(&paths, &format!("failed.handled.json не записан: {e}")),
                }
                log(
                    &paths,
                    &format!("аварийный возврат: агенты на прямом пути ({})", fb.reason),
                );
            }
            Err(e) => log(&paths, &format!("failed.json не переименован: {e}")),
        }
    } else {
        log(
            &paths,
            &format!(
                "аварийный возврат ({}): не переключены — {}; failed.json оставлен, возврат \
                 повторит следующий хук или команда",
                fb.reason,
                fb.left
                    .iter()
                    .map(|a| agents::title(*a))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    drop(lock);
    if (fb.left.is_empty() || !fb.returned.is_empty())
        && let Err(e) = autostart::uninstall()
    {
        log(&paths, &format!("автозапуск не снят: {}", e.msg));
    }
    Some(fb)
}

/// Отложенная заметка о возврате (модуль, решение контроллера M9.1): `failed.handled.json` с
/// `noted: false` — возврат сделала команда без терминала или заметка ушла в вывод хука, но ещё
/// не подтверждена. Под `agents.lock` (ожидание до `wait`):
/// - [`NoteTo::Terminal`] — отметка `noted: true`, итог — текст заметки: её показывают один раз;
/// - [`NoteTo::Session`] — заметка уже в выводе хука этой сессии (`shown_in`): сессия жива,
///   отметка `noted: true`, итог — `None` (без повтора); иначе — `shown_in` этой сессии, итог —
///   текст (поправка 0.0.37-m9.1.1: хук упавшей сессии больше не теряет заметку);
/// - [`NoteTo::Nobody`] — `None`, файл не трогается.
///
/// Заметки нет или блокировка не взята — `None` (покажет следующий). Отметка не записалась —
/// строка в журнал, заметка всё равно показывается.
pub fn take_note(home: &Path, wait: Duration, to: NoteTo<'_>) -> Option<String> {
    if to == NoteTo::Nobody {
        return None;
    }
    let paths = ProxyPaths::new(home);
    let pending = || read_state(&paths.failed_handled()).filter(|f| f.noted == Some(false));
    pending()?;
    let lock = agents::files::lock_within(&paths, wait).ok().flatten()?;
    let mut f = pending()?;
    let text = match to {
        NoteTo::Session(id) if f.shown_in.as_deref() == Some(id) => {
            f.noted = Some(true);
            f.shown_in = None;
            None
        }
        NoteTo::Session(id) => {
            f.shown_in = Some(id.to_string());
            Some(failed_note(&clean_reason(&f.reason)))
        }
        NoteTo::Terminal | NoteTo::Nobody => {
            f.noted = Some(true);
            f.shown_in = None;
            Some(failed_note(&clean_reason(&f.reason)))
        }
    };
    if let Err(e) = write_state(&paths.failed_handled(), &f) {
        log(&paths, &format!("failed.handled.json не записан: {e}"));
    }
    drop(lock);
    text
}

/// Заметка о возврате не дошла до человека (решение контроллера M9.1: хук контрольной группы
/// Codex и Kimi Code пишет её только в журнал): `failed.handled.json` снова с `noted: false` —
/// её покажет команда человека в терминале или хук вне контрольной группы ([`take_note`]). Под
/// `agents.lock` (ожидание до `wait`); не взята или не записалось — строка в журнал.
pub fn unnote(home: &Path, wait: Duration) {
    let paths = ProxyPaths::new(home);
    let Ok(Some(lock)) = agents::files::lock_within(&paths, wait) else {
        log(
            &paths,
            "заметка о возврате не дошла до человека, а agents.lock занят: отметка не снята",
        );
        return;
    };
    if let Some(mut f) = read_state(&paths.failed_handled())
        .filter(|f| f.noted == Some(true) || f.shown_in.is_some())
    {
        f.noted = Some(false);
        f.shown_in = None;
        if let Err(e) = write_state(&paths.failed_handled(), &f) {
            log(&paths, &format!("failed.handled.json не записан: {e}"));
        }
    }
    drop(lock);
}

/// Включение снимает аварийную отметку `failed.json` (решение контроллера M9.1): иначе
/// надзиратель не поднимется, а следующий хук снова вернул бы агентов. Зовёт `agents::enable`
/// под уже взятым `agents.lock`, до записи `agents.json`: хук с аварийным возвратом, ждущий
/// блокировку, после неё `failed.json` уже не найдёт. Файла нет — `Ok`.
pub fn clear_failed_locked(paths: &ProxyPaths) -> std::io::Result<()> {
    match std::fs::remove_file(paths.failed()) {
        Ok(()) => {
            log(paths, "включение: аварийная отметка failed.json снята");
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Запустить надзирателя отсоединённо, если его нет (§9.3): `run.lock` свободен — держится, пока
/// запускается процесс, и отпускается; `Ok(true)` — запущен. Запрещено подменой
/// ([`run_allowed`]) — `Ok(false)`.
pub fn start_detached(home: &Path) -> std::io::Result<bool> {
    if !run_allowed() {
        return Ok(false);
    }
    let paths = ProxyPaths::new(home);
    let Some(lock) = try_lock_file(&paths.run_lock())? else {
        return Ok(false);
    };
    let exe = procs::own_exe()?;
    spawn_supervisor(&exe, home)?;
    drop(lock);
    Ok(true)
}

/// `<exe> proxy run --background` отсоединённо ([`procs::spawn_detached_with`]). Windows: сначала
/// с выходом из job object агента ([`procs::CREATE_BREAKAWAY_FROM_JOB`]) — иначе надзиратель,
/// поднятый хуком, погиб бы вместе с агентом, если тот закрывает свой job; job, не разрешающий
/// выход, отвечает отказом «доступ запрещён» — повтор без флага (решение контроллера M9.1). Unix
/// — флаг не используется.
fn spawn_supervisor(exe: &Path, home: &Path) -> std::io::Result<()> {
    let args = ["proxy", "run", "--background"].map(std::ffi::OsStr::new);
    match procs::spawn_detached_with(exe, &args, home, &[], procs::CREATE_BREAKAWAY_FROM_JOB) {
        // ERROR_ACCESS_DENIED: job без JOB_OBJECT_LIMIT_BREAKAWAY_OK
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(5) => {
            procs::spawn_detached(exe, &args, home, &[])
        }
        other => other,
    }
}

/// Ждать ответа `/_zam/health` своего живого `serve` из `run.json` до `wait`: порт или `None`.
/// Ключ управления уходит только своему `serve` ([`live_run`]): `run.json` с чужим или не
/// опознанным pid — порт мог занять чужой процесс (решение контроллера M9.1, рецензия задачи 11).
pub fn wait_health(home: &Path, wait: Duration) -> Option<u16> {
    let paths = ProxyPaths::new(home);
    let until = Instant::now() + wait;
    loop {
        if let (Some(run), Ok(Some(key))) = (live_run(&paths), control::read_key(&paths))
            && health(run.port, &key)
        {
            return Some(run.port);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(TICK);
    }
}

/// После включения агентов (решение контроллера M9.1; `failed.json` уже снят включением —
/// [`clear_failed_locked`]): отложенная заметка о прежнем возврате — показанной (человек уже
/// включает снова), автозапуск, надзиратель и ожидание `/_zam/health` до [`START_WAIT`]; строки
/// отчёта (предупреждения — с [`WARN`]).
pub fn bring_up(home: &Path) -> Vec<String> {
    let _ = take_note(home, agents::files::LOCK_WAIT, NoteTo::Terminal);
    let mut lines = Vec::new();
    let auto = match procs::own_exe() {
        Ok(exe) => match autostart::install(&exe) {
            Ok(a) => {
                lines.push(a.line());
                a
            }
            Err(e) => {
                lines.push(format!("{WARN}{}", e.msg));
                Autostart::None
            }
        },
        Err(e) => {
            lines.push(format!(
                "{WARN}автозапуск посредника не поставлен: путь zam: {e}"
            ));
            Autostart::None
        }
    };
    if !run_allowed() {
        return lines;
    }
    // служба systemd уже запустила надзирателя (`enable --now`)
    if !autostart::starts_now(auto)
        && let Err(e) = start_detached(home)
    {
        lines.push(format!("{WARN}надзиратель посредника не запущен: {e}"));
    }
    match wait_health(home, START_WAIT) {
        Some(port) => lines.push(format!("Посредник памяти работает: 127.0.0.1:{port}")),
        None => lines.push(format!(
            "{WARN}посредник памяти не ответил за 2 с — его поднимут хуки агентов; журнал: \
             ~/.zeroaimemory/logs/proxy.log"
        )),
    }
    lines
}

/// После выключения агентов (решение контроллера M9.1): включённых не осталось — автозапуск
/// снимается, надзиратель и `serve` останавливаются ([`stop_running`]); строки отчёта.
pub fn wind_down(home: &Path) -> Vec<String> {
    let paths = ProxyPaths::new(home);
    if any_enabled(&paths) {
        return Vec::new();
    }
    let mut lines = Vec::new();
    if let Err(e) = autostart::uninstall() {
        lines.push(format!("{WARN}{}", e.msg));
    }
    lines.extend(stop_running(home));
    lines
}

/// Строка отчёта: посредник остановлен (`serve` закрыл приём по `/_zam/drain`).
pub const STOPPED_DRAIN: &str =
    "Посредник памяти остановлен: идущие ответы агентам дообслуживаются";
/// Строка отчёта: остановлен только надзиратель (`serve` уже не работал).
pub const STOPPED: &str = "Посредник памяти остановлен";

/// Остановить надзирателя и `serve` по `run.json` (см. модуль; общая с `zam proxy stop` —
/// решение контроллера M9.1): строки отчёта; своего ничего не работает — пусто. Точно чужой
/// процесс ([`Owned::Foreign`]: свой вышел, pid достался другому) — только строка в журнал, как
/// у вышедшего; сверить нельзя ([`Owned::Unverified`]) — ещё и предупреждение человеку
/// (решение контроллера M9.1, рецензия задачи 10). Остановка без предупреждений — `run.json`
/// снимается ([`forget_run`]): иначе следующая остановка сверяла бы pid, доставшийся другому.
pub fn stop_running(home: &Path) -> Vec<String> {
    let paths = ProxyPaths::new(home);
    let Some(run) = read_run(&paths) else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    // предупреждений нет — `run.json` снимается; свой процесс остановлен этим вызовом
    let (mut clean, mut stopped) = (true, false);
    // надзиратель — первым: иначе после `drained` он поднял бы новый `serve`; завершается только
    // свой процесс (решение контроллера M9.1)
    if let Some(pid) = run.supervisor_pid.filter(|p| *p != std::process::id()) {
        match own(&run, Role::Supervisor) {
            Owned::Own => match procs::terminate(pid) {
                Ok(()) => {
                    log(&paths, &format!("надзиратель pid {pid} остановлен"));
                    stopped = true;
                }
                // уже вышел сам (служба systemd остановлена `disable --now`) — остановлен
                Err(_) if procs::probe(pid).is_none() => {
                    log(&paths, &format!("надзиратель pid {pid} уже остановлен"));
                }
                Err(e) => {
                    clean = false;
                    lines.push(format!(
                        "{WARN}надзиратель посредника (pid {pid}) не остановлен: {e}"
                    ));
                }
            },
            Owned::Gone => {}
            // свой вышел, pid у другого процесса — как вышедший, только журнал
            Owned::Foreign(why) => untouched(&paths, "надзиратель", pid, &why),
            // сверить нельзя — не трогается, но человек узнаёт (решение контроллера M9.1)
            Owned::Unverified(why) => {
                untouched(&paths, "надзиратель", pid, &why);
                clean = false;
                lines.push(format!(
                    "{WARN}надзиратель посредника (pid {pid}) не остановлен: {UNKNOWN_PROC}"
                ));
            }
        }
    }
    let pid = run.serve_pid;
    match own(&run, Role::Serve) {
        Owned::Own => match drain_serve(&paths, &run) {
            Ok(()) => {
                log(&paths, &format!("serve pid {pid}: остановка (drain)"));
                lines.push(STOPPED_DRAIN.to_string());
            }
            Err(e) => {
                clean = false;
                lines.push(format!(
                    "{WARN}посредник памяти не остановлен: {}",
                    e.reason()
                ));
            }
        },
        Owned::Gone => {
            if stopped {
                lines.push(STOPPED.to_string());
            }
        }
        // свой вышел, pid у другого процесса — как вышедший, только журнал
        Owned::Foreign(why) => {
            untouched(&paths, "serve", pid, &why);
            if stopped {
                lines.push(STOPPED.to_string());
            }
        }
        Owned::Unverified(why) => {
            untouched(&paths, "serve", pid, &why);
            clean = false;
            lines.push(format!(
                "{WARN}посредник памяти (pid {pid}) не остановлен: {UNKNOWN_PROC}"
            ));
        }
    }
    if clean {
        forget_run(&paths, &run);
    }
    lines
}

/// Почему `/_zam/drain` не прошёл ([`drain_serve`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrainError {
    /// Ключ управления не читается.
    Key,
    /// `serve` не принял запрос (статус не 202) или не ответил: причина.
    Request(String),
}

impl DrainError {
    /// Причина для человека, без секретов.
    pub fn reason(&self) -> String {
        match self {
            DrainError::Key => KEY_UNREADABLE.to_string(),
            DrainError::Request(why) => why.clone(),
        }
    }
}

/// `POST /_zam/drain` своему `serve` из `run.json` `run` (общий у `zam proxy stop` и `zam proxy
/// restart` — решение контроллера M9.1): 202 — `Ok`. Вызывающий сам проверяет, что `serve` свой.
pub fn drain_serve(paths: &ProxyPaths, run: &RunInfo) -> Result<(), DrainError> {
    let key = match control::read_key(paths) {
        Ok(Some(key)) => key,
        _ => return Err(DrainError::Key),
    };
    match control_request(run.port, &key, "POST", "/_zam/drain") {
        Ok((202, _)) => Ok(()),
        Ok((status, _)) => Err(DrainError::Request(format!("/_zam/drain ответил {status}"))),
        Err(e) => Err(DrainError::Request(e.to_string())),
    }
}

/// Снять `run.json` после остановки ([`stop_running`]): только если в нём всё ещё `run` — новый
/// `serve` (поднятый хуком сразу после остановки) свою запись не теряет. Сбой — строка в журнал.
///
/// Окно гонки (рецензия задачи 11, решение контроллера M9.1 — описать, не закрывать): между
/// сверкой и `remove_file` новый `serve`, поднятый хуком, может успеть записать свой `run.json`
/// — тогда снимется уже его запись. Окно — микросекунды, а новый `serve` появляется не раньше
/// старта нового надзирателя (сотни мс после остановки). Последствие не опасно: посредник
/// работает, но до следующей записи `run.json` (перезапуск `serve` надзирателем) `zam proxy
/// status` и `zam status` покажут «не запущен», а `zam proxy stop` его не найдёт; ключ чужому
/// процессу не уходит — без `run.json` команды по сети не ходят.
fn forget_run(paths: &ProxyPaths, run: &RunInfo) {
    if read_run(paths).as_ref() != Some(run) {
        return;
    }
    match std::fs::remove_file(paths.run_json()) {
        Ok(()) => log(paths, "run.json снят: посредник остановлен"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => log(paths, &format!("run.json не снят: {e}")),
    }
}

/// После замены файла `zam update` (§9.5): работающий `serve` закрывает приём (`/_zam/drain`),
/// надзиратель запускает новый `serve` из нового файла. Сбои — только в журнал посредника.
pub fn after_update(home: &Path) {
    let paths = ProxyPaths::new(home);
    let Some(run) = live_run(&paths) else {
        return;
    };
    let res = match control::read_key(&paths) {
        Ok(Some(key)) => control_request(run.port, &key, "POST", "/_zam/drain")
            .map(|(status, _)| status)
            .map_err(|e| e.to_string()),
        Ok(None) => Err("ключа нет".to_string()),
        Err(e) => Err(e.to_string()),
    };
    log(
        &paths,
        &match res {
            Ok(202) => format!("zam обновлён: serve pid {} закрывает приём", run.serve_pid),
            Ok(s) => format!("zam обновлён: /_zam/drain ответил {s}"),
            Err(e) => format!("zam обновлён: /_zam/drain не отправлен ({e})"),
        },
    );
}

/// `/_zam/health` на `127.0.0.1:port` с ключом `key` (см. модуль): 200 с `"zam":"proxy"` или 503
/// — живой.
pub fn health(port: u16, key: &str) -> bool {
    match control_request(port, key, "GET", "/_zam/health") {
        Ok((200, body)) => {
            serde_json::from_slice::<serde_json::Value>(&body).is_ok_and(|v| v["zam"] == "proxy")
        }
        Ok((503, _)) => true,
        _ => false,
    }
}

/// Запрос `method path` к управляющим путям посредника на `127.0.0.1:port` с ключом `key`, без
/// прокси, каждый шаг — не дольше [`CONTROL_TIMEOUT`]: статус и тело (до [`REPLY_MAX`] байт).
pub fn control_request(
    port: u16,
    key: &str,
    method: &str,
    path: &str,
) -> std::io::Result<(u16, Vec<u8>)> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = TcpStream::connect_timeout(&addr, CONTROL_TIMEOUT)?;
    s.set_read_timeout(Some(CONTROL_TIMEOUT))?;
    s.set_write_timeout(Some(CONTROL_TIMEOUT))?;
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{KEY_HEADER}: {key}\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    s.flush()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head_end, len) = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            break (i + 4, len.min(REPLY_MAX));
        }
        if buf.len() > REPLY_MAX {
            return Err(std::io::Error::other("заголовки ответа больше 64 КиБ"));
        }
    };
    let status = String::from_utf8_lossy(&buf[..head_end])
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::other("ответ не HTTP"))?;
    while buf.len() < head_end + len {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let end = buf.len().min(head_end + len);
    Ok((status, buf[head_end..end].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Решение контроллера M9.1: причина неудачи — по тексту stderr `serve`, сам текст (с путями
    /// и значениями) в причину не попадает.
    #[test]
    fn reason_from_stderr_without_text() {
        let busy = "посредник памяти не занял порт 127.0.0.1:7811 (os error 10048): порт занят \
                    другой программой или закрыт системой";
        let r = reason_of(Some(1), busy, Some(7811));
        assert!(r.contains("порт 127.0.0.1:7811 занят"), "{r}");
        assert!(!r.contains("10048"), "{r}");
        let secret = ["to", "k-", "s3cr3t"].concat();
        let r = reason_of(Some(1), &format!("что-то иное: {secret}"), Some(7811));
        assert_eq!(r, "посредник завершился с кодом 1");
        assert!(reason_of(Some(1), "ключ установки посредника: x", None).contains("proxy/key"));
        assert_eq!(reason_of(None, "", None), "посредник завершился аварийно");
        assert_eq!(
            reason_of(Some(101), busy, None),
            "посредник завершился с кодом 101"
        );
    }

    /// Причина в `failed.json` — без управляющих символов и не длиннее 300 символов.
    #[test]
    fn reason_cleaned() {
        assert_eq!(clean_reason("a\nb\tc"), "a b c");
        assert_eq!(clean_reason("  "), "причина не записана");
        assert_eq!(clean_reason(&"я".repeat(500)).chars().count(), REASON_MAX);
    }

    /// Решение контроллера M9.1: процесс из `run.json` — свой только при совпадении имени (с
    /// точностью до `zam.old`) и времени создания; без записи — по времени записи `run.json`;
    /// другое имя или время — точно чужой, сверить нельзя (имя или время не читаются) — не свой,
    /// но и не «точно чужой» (рецензия задачи 10).
    #[test]
    fn judge_by_name_and_creation_time() {
        let t0: u64 = 1_796_515_200_000;
        let p = |name: Option<&str>, at: Option<u64>| ProcInfo {
            pid: 42,
            name: name.map(str::to_string),
            started_at: at,
            start_ticks: None,
        };
        let rec = |ms: Option<u64>, started: Option<i64>| Recorded {
            mark: StartMark { ms, ticks: None },
            same_boot: Some(false),
            started,
        };
        let own = |pi: &ProcInfo, created: Option<u64>, started: Option<i64>, role: Role| {
            judge(Some(pi), "zam", &rec(created, started), role)
        };
        let sec = |ms: u64| Some((ms / 1000) as i64);
        assert_eq!(
            judge(None, "zam", &rec(Some(t0), None), Role::Serve),
            Owned::Gone
        );
        let zam = p(Some("zam"), Some(t0));
        assert_eq!(own(&zam, Some(t0), None, Role::Serve), Owned::Own);
        assert_eq!(own(&zam, Some(t0 + 1_000), None, Role::Serve), Owned::Own);
        assert!(matches!(
            own(&zam, Some(t0 - 60_000), sec(t0), Role::Serve),
            Owned::Foreign(_)
        ));
        // после `zam update` на Windows — `zam.old.exe` (и `zam.old-N.exe`)
        let old = p(Some("zam.old"), Some(t0));
        assert_eq!(own(&old, Some(t0), None, Role::Supervisor), Owned::Own);
        let old_n = p(Some("zam.old-2"), Some(t0));
        assert_eq!(own(&old_n, Some(t0), None, Role::Supervisor), Owned::Own);
        // чужое имя — точно чужой; нечитаемое имя или время — сверить нельзя; не трогать оба
        for (other, sure) in [
            (p(Some("node"), Some(t0)), true),
            (p(Some("zam.older"), Some(t0)), true),
            (p(None, Some(t0)), false),
            (p(Some("zam"), None), false),
        ] {
            let got = own(&other, Some(t0), sec(t0), Role::Serve);
            if sure {
                assert!(matches!(got, Owned::Foreign(_)), "{other:?}: {got:?}");
            } else {
                assert!(matches!(got, Owned::Unverified(_)), "{other:?}: {got:?}");
            }
        }
        // без записи времени создания — по `started_at`
        let started = sec(t0 + 3_000);
        assert_eq!(own(&zam, None, started, Role::Supervisor), Owned::Own);
        assert_eq!(own(&zam, None, started, Role::Serve), Owned::Own);
        let young = p(Some("zam"), Some(t0 + 60_000));
        assert!(matches!(
            own(&young, None, started, Role::Supervisor),
            Owned::Foreign(_)
        ));
        let ancient = p(Some("zam"), Some(t0 - 3_600_000));
        assert_eq!(own(&ancient, None, started, Role::Supervisor), Owned::Own);
        assert!(matches!(
            own(&ancient, None, started, Role::Serve),
            Owned::Foreign(_)
        ));
        // ни времени создания, ни времени записи — сверить нельзя
        assert!(matches!(
            own(&zam, None, None, Role::Supervisor),
            Owned::Unverified(_)
        ));
    }

    /// Решение контроллера M9.1 (повторная рецензия задачи 10, Important 1): на Linux время
    /// создания сверяется по тикам от загрузки — перевод часов (шаг NTP, пробуждение WSL2)
    /// сдвигает `btime` и мс процесса, но свой `serve` и надзиратель остаются своими; другие тики
    /// — другой процесс; тики только у одной стороны или запись другой загрузки — не свой.
    #[test]
    fn judge_ticks_beat_btime_shift() {
        let t0: u64 = 1_796_515_200_000;
        let p = |at: u64, ticks: Option<u64>| ProcInfo {
            pid: 42,
            name: Some("zam".to_string()),
            started_at: Some(at),
            start_ticks: ticks,
        };
        let rec = |ticks: Option<u64>, same_boot: Option<bool>| Recorded {
            mark: StartMark {
                ms: Some(t0),
                ticks,
            },
            same_boot,
            started: Some((t0 / 1000) as i64),
        };
        let judge_as = |pi: &ProcInfo, r: &Recorded| {
            [Role::Serve, Role::Supervisor].map(|role| judge(Some(pi), "zam", r, role))
        };
        let foreign = |v: [Owned; 2]| v.iter().all(|o| matches!(o, Owned::Foreign(_)));
        let unverified = |v: [Owned; 2]| v.iter().all(|o| matches!(o, Owned::Unverified(_)));
        // часы переведены на 5 с и на час: мс другие, тики те же — свой
        for shift in [5_000, 3_600_000] {
            let shifted = p(t0 + shift, Some(500));
            assert_eq!(
                judge_as(&shifted, &rec(Some(500), Some(true))),
                [Owned::Own, Owned::Own]
            );
            let back = p(t0 - shift, Some(500));
            assert_eq!(
                judge_as(&back, &rec(Some(500), Some(true))),
                [Owned::Own, Owned::Own]
            );
        }
        // те же мс, другие тики — pid у другого процесса
        assert!(foreign(judge_as(
            &p(t0, Some(501)),
            &rec(Some(500), Some(true))
        )));
        // тики только у одной стороны — не решить (рецензия задачи 10: не «точно чужой»)
        assert!(unverified(judge_as(
            &p(t0, None),
            &rec(Some(500), Some(true))
        )));
        assert!(unverified(judge_as(
            &p(t0, Some(500)),
            &rec(None, Some(true))
        )));
        // запись другой загрузки (или среды): тики от другой загрузки — свой процесс той
        // загрузки уже не живёт
        assert!(foreign(judge_as(
            &p(t0, Some(500)),
            &rec(Some(500), Some(false))
        )));
        // метка загрузки неизвестна (нет в run.json или у системы) — не «другая загрузка», а
        // сверить нельзя (решение контроллера M9.1, рецензия задачи 11, M5)
        assert!(unverified(judge_as(
            &p(t0, Some(500)),
            &rec(Some(500), None)
        )));
        // прежний `run.json` без времени создания на Linux — тики только у процесса
        let legacy = Recorded {
            mark: StartMark::default(),
            same_boot: Some(true),
            started: Some((t0 / 1000) as i64),
        };
        assert!(unverified(judge_as(&p(t0, Some(500)), &legacy)));
    }

    /// Решение контроллера M9.1 (рецензия задачи 10, c): приём `serve` под надзор пишет в
    /// `run.json` pid и время создания надзирателя вместе с нынешней меткой загрузки — прежняя
    /// (или пустая) метка `serve` заменяется; запись `serve` не меняется.
    #[test]
    fn adopt_writes_host_with_supervisor_mark() {
        let run = RunInfo {
            serve_pid: 42,
            supervisor_pid: Some(7),
            port: 7811,
            version: "0.0.36".to_string(),
            started_at: "2026-12-08T10:00:00Z".to_string(),
            serve_created: Some(1_000),
            supervisor_created: Some(900),
            serve_start_ticks: Some(10),
            supervisor_start_ticks: Some(9),
            host: None,
        };
        let mark = StartMark {
            ms: Some(2_000),
            ticks: Some(20),
        };
        let host = Some("linux:boot:ns".to_string());
        let got = adopted(run.clone(), 99, mark, host.clone());
        assert_eq!(got.supervisor_pid, Some(99));
        assert_eq!(got.supervisor_mark(), mark);
        assert_eq!(got.host, host);
        assert_eq!(got.serve_mark(), run.serve_mark());
        assert_eq!(
            (got.serve_pid, got.port, &got.started_at),
            (42, 7811, &run.started_at)
        );
        let stale = RunInfo {
            host: Some("linux:old-boot:ns".to_string()),
            ..run
        };
        assert_eq!(adopted(stale, 99, mark, host.clone()).host, host);
    }

    /// Решение контроллера M9.1: частичный возврат — заметка называет возвращённых и тех, кого
    /// вернуть не удалось; полный — прежняя заметка с `zam proxy enable`; включённых агентов не
    /// было — заметки нет.
    #[test]
    fn fallback_note_names_agents() {
        let full = Fallback {
            reason: "порт занят".to_string(),
            returned: vec![Agent::Claude, Agent::Codex],
            left: Vec::new(),
            had: true,
            noted: true,
        };
        assert_eq!(full.note(), Some(failed_note("порт занят")));
        let part = Fallback {
            left: vec![Agent::Codex],
            returned: vec![Agent::Claude],
            ..full.clone()
        };
        let n = part.note().unwrap();
        assert!(n.contains("переключены: Claude Code;"), "{n}");
        assert!(n.contains("не переключены: Codex"), "{n}");
        assert!(
            n.starts_with("Посредник памяти не запустился (порт занят)"),
            "{n}"
        );
        let none = Fallback {
            returned: Vec::new(),
            ..part
        };
        let n = none.note().unwrap();
        assert!(!n.contains("на прямой путь переключены"), "{n}");
        let nobody = Fallback {
            returned: Vec::new(),
            left: Vec::new(),
            had: false,
            ..full
        };
        assert_eq!(nobody.note(), None);
    }
}
