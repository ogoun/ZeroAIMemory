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
//! - **Проверка** `/_zam/health` раз в [`HEALTH_EVERY`] (10 с) с ключом установки и случайным
//!   nonce, напрямую на `127.0.0.1`: только подписанный HMAC-SHA256 ответ 200 с
//!   `"zam":"proxy"` или подписанный 503 (все соединения заняты) — живой. Чужой процесс на порту
//!   (`Foreign`) не принимается и не завершается; свой дочерний `serve` при этом останавливается
//!   и возникает неудача. [`HEALTH_MISSES`] (3) промаха подряд — процесс убивается, неудача.
//! - **Неудачи:** перезапуск сразу, затем с паузами [`PAUSES`] (1, 2, 5, 10, 30 с); [`FAIL_LIMIT`]
//!   (5) неудач за [`FAIL_WINDOW`] (2 мин) — `failed.json {reason, at}`, автозапуск снимается,
//!   выход с кодом 1. Неустранимый конфликт с чужим процессом (`Exit::Fatal`) — сразу возврат,
//!   без пяти повторов. `serve`, проработавший [`FAIL_WINDOW`], обнуляет счёт и паузы. Причина —
//!   понятная человеку строка без секретов: код 1 `serve` различается по тексту stderr
//!   (`reason_of`: порт занят, ключ, блокировка, настройки), сам текст в `failed.json` не
//!   попадает. С `failed.json` надзиратель не запускается (код 1): цикл «запуск → неудачи →
//!   возврат» заново не идёт, пока человек не включит посредник снова ([`bring_up`] снимает
//!   отметку).
//! - **Аварийный возврат** ([`handle_failed`], §9.4) — под `agents.lock` (решение контроллера
//!   M9.1): `failed.json` перечитывается (возврат уже сделал другой процесс — ничего), агенты —
//!   на прямой путь (`agents::disable_locked`), итог — [`Fallback`]: кто возвращён и кого
//!   вернуть не удалось. Если реестр `agents.json` не читается, установленные агенты
//!   восстанавливаются из резервных копий настроек (`agents::disable_from_backups`), а
//!   повреждённый реестр не перезаписывается. Возвращены все — `failed.json` переименовывается в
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
//!   у одной стороны, имя или время не читаются — [`Owned::Unverified`]). Если метка загрузки
//!   неизвестна, но миллисекунды есть у обеих сторон, они — запасная сверка. Чужой или неопознанный
//!   процесс не трогается, пишется одна строка в журнал; ключ управления на порт из такого `run.json`
//!   не отправляется ([`wait_health`]; решение контроллера M9.1: порт мог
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
use super::control::{self, KEY_HEADER, NONCE_HEADER, PROOF_HEADER, RunInfo, read_run, write_run};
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
/// Общий срок запроса к `/_zam/*`: подключение, запись и чтение вместе. Три секунды оставляют
/// Windows время вернуть `ConnectionRefused` на закрытом порту петли.
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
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

mod identity;
pub use identity::{Owned, Role, live_run, own};
#[cfg(test)]
use identity::{Recorded, judge};
use identity::{UNKNOWN_PROC, untouched};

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

mod decision;
use decision::{Supervisor, clean_reason};
#[cfg(test)]
use decision::{adopted, reason_of};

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
    // включённых не было — возвращать некого, заметки нет (решение контроллера M9.1); `agents.json`
    // не читался — считается, что были
    let had = before.as_ref().is_none_or(|b| !b.is_empty());
    let (done, left, returned) = if before.is_some() {
        let done = agents::disable_locked(home, &agents::ALL, Some(&reason));
        // кто остался включённым — того вернуть не удалось
        let left = enabled_agents(&paths)
            .or_else(|| before.clone())
            .unwrap_or_else(|| agents::ALL.to_vec());
        let returned = before
            .unwrap_or_default()
            .into_iter()
            .filter(|a| !left.contains(a))
            .collect();
        (done.map(|_| ()), left, returned)
    } else {
        // Реестр повреждён: не выдумываем записи и не объявляем всех возвращёнными по одному Ok.
        let error = read_agents(&paths).err().map_or_else(
            || "неизвестная ошибка чтения".to_string(),
            |e| e.to_string(),
        );
        let fallback = agents::disable_from_backups(home, &agents::ALL, &error);
        let left = fallback.left.clone();
        let returned = fallback.returned.clone();
        (fallback.into_result().map(|_| ()), left, returned)
    };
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

mod stop;
pub use stop::{
    DrainError, STOPPED, STOPPED_DRAIN, after_update, drain_serve, stop_running, wind_down,
};

/// Итог проверки посредника: сетевой сбой отделён от ответа чужого HTTP-сервера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Health {
    Alive,
    Unavailable,
    Foreign,
}

fn foreign_health(port: u16) -> String {
    format!(
        "порт 127.0.0.1:{port} отвечает без действительной подписи посредника — процесс не \
         опознан и не завершён"
    )
}

/// `/_zam/health`: 200 с `"zam":"proxy"` или 503 считаются живыми только с действительной
/// подписью одноразового значения запроса.
pub fn health(port: u16, key: &str) -> bool {
    health_check(port, key) == Health::Alive
}

fn health_check(port: u16, key: &str) -> Health {
    let Ok(reply) = control_request_raw(port, key, "GET", "/_zam/health") else {
        return Health::Unavailable;
    };
    if reply.proof != ProofState::Valid {
        return Health::Foreign;
    }
    match reply.status {
        200 => {
            if serde_json::from_slice::<serde_json::Value>(&reply.body)
                .is_ok_and(|v| v["zam"] == "proxy")
            {
                Health::Alive
            } else {
                Health::Foreign
            }
        }
        503 => Health::Alive,
        _ => Health::Foreign,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProofState {
    Valid,
    Missing,
    Invalid,
}

#[derive(Debug)]
struct ControlReply {
    status: u16,
    body: Vec<u8>,
    proof: ProofState,
}

/// Запрос `method path` к управляющим путям посредника на `127.0.0.1:port` с ключом `key`, без
/// прокси, с общим сроком [`CONTROL_TIMEOUT`] на подключение, запись и чтение: статус и тело (до
/// [`REPLY_MAX`] байт). Ответ без действительной подписи не принимается.
pub fn control_request(
    port: u16,
    key: &str,
    method: &str,
    path: &str,
) -> std::io::Result<(u16, Vec<u8>)> {
    let reply = control_request_raw(port, key, method, path)?;
    if reply.proof != ProofState::Valid {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "ответ без действительной подписи посредника",
        ));
    }
    Ok((reply.status, reply.body))
}

fn control_request_raw(
    port: u16,
    key: &str,
    method: &str,
    path: &str,
) -> std::io::Result<ControlReply> {
    control_request_within(port, key, method, path, CONTROL_TIMEOUT)
}

fn control_request_within(
    port: u16,
    key: &str,
    method: &str,
    path: &str,
    timeout: Duration,
) -> std::io::Result<ControlReply> {
    let nonce = zam_core::token::random_hex(16);
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let deadline = Instant::now() + timeout;
    let left = || {
        let left = deadline.saturating_duration_since(Instant::now());
        (left > Duration::ZERO)
            .then_some(left)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::TimedOut))
    };
    let mut s = TcpStream::connect_timeout(&addr, left()?)?;
    s.set_read_timeout(Some(left()?))?;
    s.set_write_timeout(Some(left()?))?;
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{KEY_HEADER}: {key}\r\n\
         {NONCE_HEADER}: {nonce}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    s.flush()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head_end, len) = loop {
        s.set_read_timeout(Some(left()?))?;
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
    let head = String::from_utf8_lossy(&buf[..head_end]);
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::other("ответ не HTTP"))?;
    let sent = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case(PROOF_HEADER)
            .then(|| v.trim().as_bytes().to_vec())
    });
    let proof = if sent.is_none() {
        ProofState::Missing
    } else if control::proof_matches(sent.as_deref(), key, &nonce) {
        ProofState::Valid
    } else {
        ProofState::Invalid
    };
    while buf.len() < head_end + len {
        s.set_read_timeout(Some(left()?))?;
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let end = buf.len().min(head_end + len);
    Ok(ControlReply {
        status,
        body: buf[head_end..end].to_vec(),
        proof,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = "0123456789abcdef0123456789abcdef";

    fn health_server(status: u16, state: ProofState) -> (u16, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let request = String::from_utf8_lossy(&request);
            let nonce = request
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{NONCE_HEADER}: ")))
                .map(str::trim)
                .unwrap();
            let proof = match state {
                ProofState::Valid => Some(control::proof(TEST_KEY, nonce)),
                ProofState::Missing => None,
                ProofState::Invalid => Some("00".repeat(32)),
            };
            let body = br#"{"zam":"proxy"}"#;
            let proof = proof
                .map(|p| format!("{PROOF_HEADER}: {p}\r\n"))
                .unwrap_or_default();
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n{proof}Connection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        });
        (port, thread)
    }

    /// Только подписанный ответ на новое одноразовое значение подтверждает посредник; ответ без
    /// подписи и с чужой подписью — чужой HTTP, а не сетевой промах.
    #[test]
    fn health_requires_response_proof() {
        for (status, state, expected) in [
            (200, ProofState::Valid, Health::Alive),
            (503, ProofState::Valid, Health::Alive),
            (200, ProofState::Missing, Health::Foreign),
            (503, ProofState::Missing, Health::Foreign),
            (200, ProofState::Invalid, Health::Foreign),
            (404, ProofState::Valid, Health::Foreign),
        ] {
            let (port, thread) = health_server(status, state);
            assert_eq!(health_check(port, TEST_KEY), expected, "{status} {state:?}");
            thread.join().unwrap();
        }
    }

    /// Общий клиент управляющих путей не выдаёт неаутентичный ответ вызывающему.
    #[test]
    fn control_request_rejects_unproven_reply() {
        let (port, thread) = health_server(200, ProofState::Valid);
        assert_eq!(
            control_request(port, TEST_KEY, "GET", "/_zam/health")
                .unwrap()
                .0,
            200
        );
        thread.join().unwrap();
        for state in [ProofState::Missing, ProofState::Invalid] {
            let (port, thread) = health_server(200, state);
            let e = control_request(port, TEST_KEY, "GET", "/_zam/health").unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
            thread.join().unwrap();
        }
    }

    #[test]
    fn control_request_has_one_total_deadline() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    return;
                }
                request.extend_from_slice(&buf[..n]);
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\n").unwrap();
            std::thread::sleep(Duration::from_millis(150));
            let _ = stream.write_all(b"Content-Length: 0\r\n\r\n");
        });
        let e = control_request_within(
            port,
            TEST_KEY,
            "GET",
            "/_zam/health",
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert!(
            matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ),
            "{e}"
        );
        server.join().unwrap();
    }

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
        // метка загрузки неизвестна: пригодные миллисекунды — запасная сверка, тики без общей
        // загрузки не используются; без миллисекунд остаётся «не опознан»
        assert_eq!(
            judge_as(&p(t0, Some(500)), &rec(Some(999), None)),
            [Owned::Own, Owned::Own]
        );
        assert!(foreign(judge_as(
            &p(t0 + 60_000, Some(500)),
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
