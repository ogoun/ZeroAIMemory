//! `zam update` — самообновление клиента с сервера (M8.9 §6.2).
//!
//! Ход ([`run`]):
//! 1. Адрес и токен — как у прочих команд (`locate`: флаги, `ZAM_URL`, блок в CLAUDE.md/AGENTS.md,
//!    `~/.zeroaimemory/config.toml`), прокси — как у прочих команд (`client::agent`). Токен не
//!    нужен (`/health` и `/downloads` открыты): найден — шлётся, нет — запрос без
//!    `Authorization`.
//! 2. Версия сервера — `GET /api/v1/health`. Ответ получен — отложенные копии прошлых обновлений
//!    (Windows, `zam.old*.exe`) и брошенные загрузки старше часа (все ОС, `zam.new.<pid>…`)
//!    удаляются молча при любом исходе дальше ([`replace::cleanup_old_locked`],
//!    [`replace::cleanup_downloads`]: §6.2 п. 6 — «при следующем `zam update`», а он чаще всего
//!    застаёт «актуален»); отложенные копии — под замком обновления (M8.10 §11, D49), замок занят
//!    — уборка ждёт следующего запуска. Не новее своей ([`client::client_version`],
//!    [`newer_version`]) — «zam X актуален (сервер Y)», код 0: клиент новее сервера не
//!    понижается. Платформа без выпусков ([`platform_released`]: macOS, arm64 — `PLATFORM =
//!    unknown`) — «для этой платформы сборки zam не выпускаются — обновите вручную», код 0.
//!    `--check` на этом заканчивается: есть новая — «доступна Y: zam update», код 0
//!    ([`early_outcome`]).
//! 3. Сборка разработчика ([`is_dev_build`]) — отказ, код 1; `--force` — обновить всё равно.
//! 4. Замок `~/.zeroaimemory/update.lock` ([`state::try_lock`]); занят — «обновление уже идёт», код
//!    0. `--background` ждёт замок до [`BG_LOCK_WAIT`] (10 с, M8.10 §11, D60: хук другой сессии
//!    держит его миллисекунды); не дождался — строка в `hooks.log` проекта и снятие отметки
//!    попытки на эту версию ([`state::forget_attempt`]): следующий старт сессии попробует снова,
//!    а не через час.
//! 5. `GET /downloads/zam/<платформа>` → `<каталог exe>/zam.new.<pid>[.exe]`
//!    ([`replace::new_path`]: своё имя у каждого процесса — замок обновления лежит в домашнем
//!    каталоге, и два процесса с разными домашними каталогами не пишут один файл; файл — только
//!    новый) не больше [`DOWNLOAD_MAX`] (64 МиБ; в отладочной сборке — 256 МиБ) — и по
//!    `Content-Length`, и по прочитанному; сверка SHA-256 с `X-Zam-Sha256`
//!    (нет заголовка — отказ); проба `zam.new.<pid> --version` (срок 120 с, без тестовой подмены
//!    версии вызывающего — `TEST_VERSION_ENV` снимается; в отладочной сборке подмену версии
//!    загрузки задаёт [`TEST_PROBE_VERSION_ENV`]): версия новее своей.
//! 6. Замена ([`replace::install_new`]: Linux — `rename` поверх, Windows — работающий exe в
//!    `zam.old.exe`; двойной сбой — загрузка не удаляется, причина называет, что переименовать).
//! 7. Итог — `update.json` ([`state::UpdateRecord`]) и строка «zam обновлён: X → Y».
//!
//! Любой отказ после взятия замка — загрузка удалена, старый `zam` на месте (кроме двойного сбоя
//! замены на Windows: тогда обе копии остаются, причина называет, что переименовать),
//! `update.json` `ok: false` с причиной простыми словами, код 1. Сбой до версии сервера (нет
//! адреса, сервер недоступен) — обычные коды `zam` (1, 2) без `update.json`: цели обновления ещё
//! нет.
//!
//! Режимы: `--json` — итог одним объектом `{status, client, server, to?, error?}` (`status`:
//! `up_to_date`, `available`, `unsupported`, `updated`, `busy`, `dev_build`, `failed`; код 1 —
//! только у `dev_build` и `failed`); `--background` —
//! служебный режим хука `session-start` (§6.3): без вывода, всегда код 0, итог — только в
//! `update.json` с `reported: false` (строку человеку покажет хук); у запуска человеком
//! `reported: true` — итог он видел сам **[решение исполнителя M8.9]**.
//!
//! Класс причины для строки хука «не удалось обновить zam до Y (<класс>)» — [`ErrorClass`]: его
//! знает место отказа ([`Failure`]), и он пишется полем `class` итога (M8.10 §11, D48); по началу
//! текста причины ([`error_class`]) — только у записей прежних версий. Коды ответа HTTP — класс
//! «сервер», не «сеть» (D53). Тексты причин строит этот модуль из констант `E_*`. Запуск фона из
//! хука `session-start` и строка итога человеку — [`auto`] (§6.3).
pub mod auto;
pub mod replace;
pub mod state;

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ureq::RequestBuilder;
use zam_core::probe::{self, ProbeError};
use zam_core::version::{self, PLATFORM, SHA256_HEADER, TEST_VERSION_ENV, Version};

use super::{NO_URL, emit, emit_json, home_dir, zam_env};
use crate::client::{self, CliError, EXIT_UNREACHABLE, Timeouts};
use crate::locate::{self, Flags};

/// Предел размера загружаемого `zam`, байт (§6.2 п. 5): 64 МиБ в выпуске; в сборке с
/// `debug_assertions` — 256 МиБ (решение контроллера, ревью T6 M8.9): тесты раздают
/// `target/debug/zam`, а отладочная сборка без оптимизаций на Linux может перерасти 64 МиБ, и
/// тесты обновления падали бы на пределе, а не на проверяемом. Тесты держат зеркало предела
/// (`tests/common` `DOWNLOAD_MAX`) и проверяют раздаваемый файл по нему.
pub const DOWNLOAD_MAX: u64 = if cfg!(debug_assertions) { 256 } else { 64 } * 1024 * 1024;

/// Срок пробы `zam.new.<pid> --version` (§6.2 п. 5): 120 с (M8.9 T11, решение владельца «результат
/// не терять из-за таймаута»): Защитник Windows проверяет только что загруженный exe при первом
/// запуске и на большом файле не укладывается в 10 с. Исправный exe отвечает сразу; зависший
/// обнаружится через 2 мин (замок обновления — замок ОС, его срок не ограничен).
const PROBE_TIMEOUT: Duration = Duration::from_secs(120);

/// Отладочная сборка: подмена версии загрузки для тестов — значение передаётся пробе как
/// [`TEST_VERSION_ENV`] (имя загрузки содержит pid процесса, и файл-спутник версии рядом с ней
/// тест положить заранее не может). В выпускной сборке не читается.
#[cfg(debug_assertions)]
const TEST_PROBE_VERSION_ENV: &str = "ZAM_TEST_PROBE_VERSION";

/// Предел тела `/health`, байт.
const HEALTH_MAX: u64 = 1024 * 1024;

/// Код выхода сбоя обновления и отказа сборке разработчика (решение контроллера задачи 5 M8.9).
const EXIT_FAILED: u8 = 1;

/// Начала текстов причин отказа (класс записей прежних версий — по ним, [`error_class`]): сеть.
const E_NET: &str = "нет связи с сервером";
/// Сервер: ответ с кодом HTTP (M8.10 §11, D53).
const E_HTTP: &str = "сервер ответил HTTP";
const E_MISSING: &str = "на сервере нет zam для";
/// Контрольная сумма.
const E_NO_SUM: &str = "сервер не сообщил контрольную сумму";
const E_SUM: &str = "контрольная сумма загруженного zam не совпала с сообщённой сервером";
/// Версия: проба и сравнение.
const E_PROBE: &str = "новый zam";
const E_NOT_NEWER: &str = "версия нового zam";
/// Замена файла.
const E_WRITE: &str = "не удалось записать";
const E_REPLACE: &str = "не удалось заменить";

/// Срок ожидания замка обновления у `--background` (M8.10 §11, D60): хук другой сессии держит
/// его на время проверок и отметки попытки (миллисекунды), а без ожидания фон молча тратил
/// попытку на час.
pub const BG_LOCK_WAIT: Duration = Duration::from_secs(10);

/// Отладочная сборка: срок ожидания замка фоном, мс, вместо [`BG_LOCK_WAIT`] — тесты не ждут
/// 10 с. В выпускной сборке не читается.
#[cfg(debug_assertions)]
const TEST_LOCK_WAIT_ENV: &str = "ZAM_TEST_UPDATE_LOCK_WAIT_MS";

/// Источник строк фонового `zam update` в `hooks.log` проекта.
const LOG_SOURCE: &str = "zam-update";

/// Класс причины отказа обновления для строки человеку (хук `session-start`, §6.3): поле `class`
/// итога `update.json` — код [`ErrorClass::code`], в строке — [`ErrorClass::text`] (M8.10 §11,
/// D48: класс знает место отказа, а не начало текста; D53: коды ответа HTTP — «сервер»).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// Нет ответа: соединение, срок, обрыв загрузки.
    Net,
    /// Ответ с кодом HTTP (404 раздачи, 5xx после повторов, прочие).
    Server,
    /// Сумма не сообщена или не совпала.
    Sum,
    /// Проба `--version` загрузки и её версия.
    Version,
    /// Запись загрузки и замена файла.
    Replace,
    /// Прочее: размер больше предела, платформа без выпусков.
    Other,
}

impl ErrorClass {
    const ALL: [ErrorClass; 6] = [
        ErrorClass::Net,
        ErrorClass::Server,
        ErrorClass::Sum,
        ErrorClass::Version,
        ErrorClass::Replace,
        ErrorClass::Other,
    ];

    /// Код поля `class` в `update.json` **[решение исполнителя M8.10]**: код, а не текст строки —
    /// формулировка может измениться, а сравнение причин (D53) — нет.
    pub fn code(self) -> &'static str {
        match self {
            ErrorClass::Net => "net",
            ErrorClass::Server => "server",
            ErrorClass::Sum => "sum",
            ErrorClass::Version => "version",
            ErrorClass::Replace => "replace",
            ErrorClass::Other => "other",
        }
    }

    /// Класс в строке человеку: «сеть», «сервер», «контрольная сумма», «версия», «замена
    /// файла», «прочее».
    pub fn text(self) -> &'static str {
        match self {
            ErrorClass::Net => "сеть",
            ErrorClass::Server => "сервер",
            ErrorClass::Sum => "контрольная сумма",
            ErrorClass::Version => "версия",
            ErrorClass::Replace => "замена файла",
            ErrorClass::Other => "прочее",
        }
    }

    /// Класс по коду поля `class`; неизвестный код (запись новой версии) — `None`.
    pub fn from_code(code: &str) -> Option<ErrorClass> {
        ErrorClass::ALL.into_iter().find(|c| c.code() == code)
    }
}

/// Отказ обновления: класс причины и её текст простыми словами (полный текст — в
/// `update.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub class: ErrorClass,
    pub text: String,
}

impl Failure {
    fn new(class: ErrorClass, text: impl Into<String>) -> Failure {
        Failure {
            class,
            text: text.into(),
        }
    }
}

/// Флаги `zam update`.
#[derive(Debug, Clone)]
pub struct UpdateArgs {
    /// Только проверить (`--check`).
    pub check: bool,
    /// Итог JSON (`--json`).
    pub json: bool,
    /// Служебный режим хука (`--background`): без вывода, код 0, итог — в `update.json`.
    pub background: bool,
    /// Обновить и сборку разработчика (`--force`).
    pub force: bool,
    /// Адрес и токен из флагов `--url`, `--token`; нет — как у прочих команд.
    pub flags: Flags,
}

/// Итог `zam update`: версии своя (`client`) и сервера (`server`) — как их печатает
/// [`Version`].
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    UpToDate {
        client: String,
        server: String,
    },
    Available {
        client: String,
        server: String,
    },
    /// Сервер новее, но для этой платформы сборки `zam` не выпускаются (C1).
    Unsupported {
        client: String,
        server: String,
    },
    DevBuild {
        client: String,
        server: String,
    },
    Busy {
        client: String,
        server: String,
    },
    Updated {
        client: String,
        server: String,
        to: String,
    },
    Failed {
        client: String,
        server: String,
        error: String,
    },
}

/// `zam update` (см. модуль).
pub fn run(args: UpdateArgs) -> Result<(), CliError> {
    let res = outcome(&args);
    if args.background {
        return Ok(());
    }
    show(res?, args.json)
}

/// Отказ сборке разработчика: что не так и что делать.
fn dev_build_text() -> String {
    "zam запущен из каталога сборки (target/debug или target/release) — это сборка \
     разработчика, обновление пропущено; обновить всё равно: zam update --force"
        .to_string()
}

/// Вывод итога: текст — строки §6.2 в stdout, отказы — в stderr с кодом 1; `--json` — объект в
/// stdout, у отказа — тот же код 1.
fn show(o: Outcome, as_json: bool) -> Result<(), CliError> {
    let (status, client, server) = match &o {
        Outcome::UpToDate { client, server } => ("up_to_date", client, server),
        Outcome::Available { client, server } => ("available", client, server),
        Outcome::Unsupported { client, server } => ("unsupported", client, server),
        Outcome::DevBuild { client, server } => ("dev_build", client, server),
        Outcome::Busy { client, server } => ("busy", client, server),
        Outcome::Updated { client, server, .. } => ("updated", client, server),
        Outcome::Failed { client, server, .. } => ("failed", client, server),
    };
    if as_json {
        let mut v = json!({ "status": status, "client": client, "server": server });
        match &o {
            Outcome::Updated { to, .. } => v["to"] = Value::from(to.as_str()),
            Outcome::Failed { error, .. } => v["error"] = Value::from(error.as_str()),
            Outcome::DevBuild { .. } => v["error"] = Value::from(dev_build_text()),
            _ => {}
        }
        emit_json(&v)?;
        return match o {
            Outcome::Failed { .. } | Outcome::DevBuild { .. } => {
                Err(CliError::new(EXIT_FAILED, ""))
            }
            _ => Ok(()),
        };
    }
    match o {
        Outcome::UpToDate { client, server } => {
            emit(format!("zam {client} актуален (сервер {server})\n").as_bytes())
        }
        Outcome::Available { server, .. } => {
            emit(format!("доступна {server}: zam update\n").as_bytes())
        }
        Outcome::Unsupported { server, .. } => emit(
            format!(
                "доступна {server}, но для этой платформы сборки zam не выпускаются — обновите \
                 вручную\n"
            )
            .as_bytes(),
        ),
        Outcome::Busy { .. } => emit("обновление уже идёт\n".as_bytes()),
        Outcome::Updated { client, to, .. } => {
            emit(format!("zam обновлён: {client} → {to}\n").as_bytes())
        }
        Outcome::DevBuild { .. } => Err(CliError::new(EXIT_FAILED, dev_build_text())),
        Outcome::Failed { server, error, .. } => Err(CliError::new(
            EXIT_FAILED,
            format!("не удалось обновить zam до {server}: {error}"),
        )),
    }
}

/// Ход §6.2 до итога; ошибка — сбой до версии сервера (нет адреса, сервер недоступен, замок не
/// открывается).
fn outcome(a: &UpdateArgs) -> Result<Outcome, CliError> {
    let home = home_dir();
    let mut net = Net::resolve(&a.flags, &home)?;
    net.notice = !a.background;
    let own_text = client::client_version();
    let own = version::parse(own_text).ok_or_else(|| {
        CliError::config(format!("версия этого zam не разбирается: «{own_text}»"))
    })?;
    let server = net.server_version()?;
    // §6.2 п. 6: отложенные копии — при каждом `zam update`, дошедшем до сервера (решение
    // контроллера, ревью задачи 5), под замком обновления (M8.10 §11, D49); путь exe неизвестен —
    // уборки нет, обновление ниже откажет
    let exe = std::env::current_exe();
    if let Ok(exe) = &exe {
        replace::cleanup_old_locked(&home, exe);
        replace::cleanup_downloads(exe, std::process::id(), SystemTime::now());
    }
    let (client_s, server_s) = (own.to_string(), server.to_string());
    if let Some(o) = early_outcome(&client_s, &server_s, PLATFORM, a.check) {
        return Ok(o);
    }
    let exe = exe.map_err(|e| CliError::config(format!("путь к этому zam неизвестен: {e}")))?;
    if is_dev_build(&exe) && !a.force {
        return Ok(Outcome::DevBuild {
            client: client_s,
            server: server_s,
        });
    }
    // фон ждёт замок (D60): хук другой сессии держит его миллисекунды
    let lock = if a.background {
        state::lock_within(&home, bg_lock_wait())
    } else {
        state::try_lock(&home)
    };
    let lock = lock.map_err(|e| {
        CliError::config(format!(
            "замок обновления {} не открывается: {e}",
            state::lock_path(&home).display()
        ))
    })?;
    let Some(_lock) = lock else {
        if a.background {
            background_busy(&home, &server_s);
        }
        return Ok(Outcome::Busy {
            client: client_s,
            server: server_s,
        });
    };
    let res = net.install(&exe, &own);
    // класс причины — полем при записи (D48); прежний итог — для времени показа той же причины
    // (D53, [`state::UpdateRecord::finished`])
    let rec = state::UpdateRecord::finished(
        client_s.clone(),
        res.as_ref()
            .map_or_else(|_| server_s.clone(), Version::to_string),
        crate::cmd::hook::tasks::now_secs(),
        res.as_ref().err(),
        a.background,
        state::read(&home).as_ref(),
    );
    if let Err(e) = state::write(&home, &rec)
        && !a.background
    {
        eprintln!(
            "примечание: итог не записан в {}: {e}",
            state::record_path(&home).display()
        );
    }
    // посредник памяти (M9.1 §9.5): файл заменён — работающий `serve` закрывает приём,
    // надзиратель запускает новый из нового файла; сбои — только в журнал посредника
    if res.is_ok() {
        crate::cmd::proxy::after_update(&home);
    }
    Ok(match res {
        Ok(to) => Outcome::Updated {
            client: client_s,
            server: server_s,
            to: to.to_string(),
        },
        Err(f) => Outcome::Failed {
            client: client_s,
            server: server_s,
            error: f.text,
        },
    })
}

/// Срок ожидания замка фоном: [`BG_LOCK_WAIT`]; отладочная сборка — [`TEST_LOCK_WAIT_ENV`], мс.
fn bg_lock_wait() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var(TEST_LOCK_WAIT_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    BG_LOCK_WAIT
}

/// Фон не дождался замка (D60): отметка попытки на версию `server` снимается (следующий старт
/// сессии попробует снова, а не через час), строка — в `hooks.log` проекта текущего каталога (фон
/// от хука запускается в каталоге проекта хука); каталог без памяти (ручной `zam update
/// --background` вне проекта) — в `~/.zeroaimemory/logs/hooks.log`, а не новый `.zeroaimemory/`
/// в случайном каталоге (рецензия A, T12 Minor 8).
fn background_busy(home: &Path, server: &str) {
    let mark = match state::forget_attempt(home, server) {
        Ok(()) => "отметка попытки снята".to_string(),
        Err(e) => format!("отметку попытки не снять: {e}"),
    };
    let wait = bg_lock_wait();
    let wait = if wait.subsec_millis() == 0 {
        format!("{} с", wait.as_secs())
    } else {
        format!("{} мс", wait.as_millis())
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = if crate::cmd::hook::has_memory(&cwd, home) {
        crate::cmd::hook::project_root(&cwd, home)
    } else {
        home.to_path_buf()
    };
    crate::cmd::hook::log_line(
        &root.join(".zeroaimemory").join("logs").join("hooks.log"),
        LOG_SOURCE,
        &format!(
            "обновление zam: замок {} занят дольше {wait} — фоновое обновление до {server} не \
             выполнено, {mark}",
            state::lock_path(home).display()
        ),
    );
}

/// Итог до загрузки (§6.2 п. 2): сервер `server` не новее своей `client` — «актуален»;
/// платформа `platform` без выпусков ([`platform_released`]) — «обновите вручную» (раньше
/// `--check`: «доступна … zam update» на ней обманула бы); `check` — «доступна». `None` —
/// обновлять.
fn early_outcome(client: &str, server: &str, platform: &str, check: bool) -> Option<Outcome> {
    let (client, server) = (client.to_string(), server.to_string());
    if newer_version(&server, &client).is_none() {
        return Some(Outcome::UpToDate { client, server });
    }
    if !platform_released(platform) {
        return Some(Outcome::Unsupported { client, server });
    }
    check.then_some(Outcome::Available { client, server })
}

/// Версия сервера `server` новее своей `own` — она; не новее или любая не разбирается — `None`
/// (`zam_core::version::parse`). Одно сравнение «сервер новее» на `zam update`, автообновление
/// хука ([`auto`]) и `zam status`.
pub fn newer_version(server: &str, own: &str) -> Option<Version> {
    let s = version::parse(server)?;
    (s > version::parse(own)?).then_some(s)
}

/// Для платформы сборки `platform` (`zam_core::version::PLATFORM`) выпускаются сборки `zam` —
/// раздача `/downloads/zam/<платформа>` (`windows-x64`, `linux-x64`); `unknown` (macOS, arm64 и
/// прочие) — нет: самообновлению и автообновлению нечего ставить.
pub fn platform_released(platform: &str) -> bool {
    platform != "unknown"
}

/// Сборка разработчика (§6.2 п. 3): `exe` лежит в `target/debug/` или `target/release/` (или в
/// их `deps/` — тестовые бинарники cargo). Только эта форма: выше `target` не ищется, каталоги
/// сборки под другим именем (`target/<триплет>/release`) не считаются. Имена — без учёта
/// регистра ASCII (пути Windows).
pub fn is_dev_build(exe: &Path) -> bool {
    let is = |p: Option<&Path>, names: &[&str]| {
        p.and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .is_some_and(|n| names.iter().any(|w| n.eq_ignore_ascii_case(w)))
    };
    let mut dir = exe.parent();
    if is(dir, &["deps"]) {
        dir = dir.and_then(Path::parent);
    }
    is(dir, &["debug", "release"]) && is(dir.and_then(Path::parent), &["target"])
}

/// Класс причины отказа записи `update.json` прежней версии (без поля `class`, M8.10 §11, D48) —
/// по началу текста `error`; коды ответа HTTP и 404 раздачи — «сервер» (D53). Новые записи
/// несут класс полем ([`state::UpdateRecord::class`]).
pub fn error_class(error: &str) -> ErrorClass {
    const CLASSES: [(&str, ErrorClass); 9] = [
        (E_NET, ErrorClass::Net),
        (E_HTTP, ErrorClass::Server),
        (E_MISSING, ErrorClass::Server),
        (E_NO_SUM, ErrorClass::Sum),
        (E_SUM, ErrorClass::Sum),
        (E_NOT_NEWER, ErrorClass::Version),
        (E_PROBE, ErrorClass::Version),
        (E_WRITE, ErrorClass::Replace),
        (E_REPLACE, ErrorClass::Replace),
    ];
    CLASSES
        .iter()
        .find(|(p, _)| error.starts_with(p))
        .map_or(ErrorClass::Other, |(_, c)| *c)
}

/// Сервер обновления: адрес без `/` в конце, токен (если найден) и имя машины.
struct Net {
    url: String,
    token: Option<String>,
    machine: Option<String>,
    /// Строка в stderr при повторе загрузки: запуск человеком — да, `--background` — нет.
    notice: bool,
}

impl Net {
    /// Адрес и токен — как у прочих команд (`locate`); токена может не быть.
    fn resolve(flags: &Flags, home: &Path) -> Result<Net, CliError> {
        let cwd = std::env::current_dir().unwrap_or_default();
        let r = locate::resolve(flags, &zam_env(), &cwd, home).map_err(CliError::config)?;
        let url = r
            .url
            .ok_or_else(|| CliError::config(super::copy(super::NO_URL_EN, NO_URL)))?;
        locate::check_url(&url.value).map_err(CliError::config)?;
        Ok(Net {
            url: url.value.trim_end_matches('/').to_string(),
            token: r.token.map(|t| t.value).filter(|t| !t.is_empty()),
            machine: client::machine_from(|k| std::env::var(k).ok()),
            notice: false,
        })
    }

    /// Заголовки запроса: клиента ([`client::attribute`]) и токен, если он есть.
    fn request<B>(&self, rb: RequestBuilder<B>) -> RequestBuilder<B> {
        let rb = client::attribute(rb, self.machine.as_deref());
        match &self.token {
            Some(t) => rb.header("Authorization", format!("Bearer {t}")),
            None => rb,
        }
    }

    /// Версия сервера из `GET /api/v1/health` (`version`).
    fn server_version(&self) -> Result<Version, CliError> {
        let unreachable = |what: String| CliError::new(EXIT_UNREACHABLE, what);
        let agent = client::agent(Timeouts::Probe);
        let mut resp = self
            .request(agent.get(&format!("{}/api/v1/health", self.url)))
            .call()
            .map_err(|e| unreachable(format!("сервер {} недоступен: {e}", self.url)))?;
        client::note_server_version(&resp);
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(unreachable(format!(
                "сервер {} ответил HTTP {status} на /health",
                self.url
            )));
        }
        let body = resp
            .body_mut()
            .with_config()
            .limit(HEALTH_MAX)
            .read_to_string()
            .map_err(|e| unreachable(format!("сервер {} недоступен: {e}", self.url)))?;
        serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v["version"].as_str().and_then(version::parse))
            .ok_or_else(|| {
                unreachable(format!(
                    "сервер {} не сообщил свою версию в /health",
                    self.url
                ))
            })
    }

    /// Загрузка, сверка и замена (§6.2 пп. 5–6): версия поставленного `zam`; отказ — класс и
    /// причина простыми словами ([`Failure`]), загрузка удалена, `exe` не тронут.
    fn install(&self, exe: &Path, own: &Version) -> Result<Version, Failure> {
        let new = replace::new_path(exe, std::process::id());
        // двойной сбой замены (Windows): клиента на месте нет — загрузку не удалять
        let mut lost = false;
        let res = self.fetch(&new).and_then(|()| {
            let version = |t: String| Failure::new(ErrorClass::Version, t);
            let got = probe_version(&new).map_err(version)?;
            if got <= *own {
                return Err(version(format!(
                    "{E_NOT_NEWER} ({got}) не новее этой ({own})"
                )));
            }
            replace::install_new(exe, &new).map_err(|e| {
                lost = e.lost.is_some();
                Failure::new(
                    ErrorClass::Replace,
                    format!("{E_REPLACE} {}: {e}", exe.display()),
                )
            })?;
            Ok(got)
        });
        if res.is_err() && !lost {
            remove_quietly(&new);
        }
        res
    }

    /// `GET /downloads/zam/<платформа>` в файл `dest` с пределом [`DOWNLOAD_MAX`] и сверкой
    /// SHA-256 с `X-Zam-Sha256`; на unix файл — `0755`. Сбой сети (нет ответа: отказ или обрыв
    /// соединения, срок соединения, ответа или чтения тела), ответ 5xx или оборванное тело — до
    /// [`FETCH_RETRY_PAUSES`] повторов загрузки с начала (M8.9 T10; GET загрузки повторяется при
    /// любом сбое сети — запрос идемпотентен, а срок здесь не общий, как у хуков); 404, иные
    /// ответы, расхождение суммы, предел размера и запись файла — без повтора. Перед повтором
    /// частичная загрузка удаляется, сумма считается заново; у запуска человеком — строка в stderr
    /// ([`client::retry::notice`]). Отладочная сборка: `ZAM_TEST_NET_RETRY=0` — без повторов.
    fn fetch(&self, dest: &Path) -> Result<(), Failure> {
        if !platform_released(PLATFORM) {
            return Err(Failure::new(
                ErrorClass::Other,
                "для этой платформы zam не выпускается",
            ));
        }
        self.fetch_with(dest, &FETCH_RETRY_PAUSES)
    }

    /// [`Net::fetch`] с паузами повторов `pauses` (тесты — короткие).
    fn fetch_with(&self, dest: &Path, pauses: &[Duration]) -> Result<(), Failure> {
        let mut pauses = pauses.iter();
        loop {
            match self.fetch_once(dest) {
                Err(Fetch::Again(e)) if !client::test_retry_off() => match pauses.next() {
                    Some(p) => {
                        remove_quietly(dest);
                        if self.notice {
                            eprintln!("{}", client::retry::notice(&e.cause, *p));
                        }
                        std::thread::sleep(*p);
                    }
                    None => return Err(e.fail),
                },
                Err(Fetch::Again(Again { fail, .. }) | Fetch::Fail(fail)) => return Err(fail),
                Ok(()) => return Ok(()),
            }
        }
    }

    /// Одна попытка [`Net::fetch`]: сбой, после которого загрузку стоит повторить, —
    /// [`Fetch::Again`]. Класс причины — по месту сбоя: нет ответа — «сеть», ответ с кодом HTTP
    /// (и 5xx после повторов) — «сервер» (M8.10 §11, D53).
    fn fetch_once(&self, dest: &Path) -> Result<(), Fetch> {
        let agent = client::agent(Timeouts::Transfer);
        let resp = self
            .request(agent.get(&format!("{}/downloads/zam/{PLATFORM}", self.url)))
            .call()
            .map_err(|e| {
                let fail = Failure::new(ErrorClass::Net, format!("{E_NET} {}: {e}", self.url));
                if net_again(&e) {
                    let err = client::net_error(&self.url, e);
                    Fetch::again(client::retry::cause(&err), fail)
                } else {
                    Fetch::Fail(fail)
                }
            })?;
        client::note_server_version(&resp);
        let server = |t: String| Failure::new(ErrorClass::Server, t);
        match resp.status().as_u16() {
            200 => {}
            404 => {
                return Err(Fetch::Fail(server(format!("{E_MISSING} {PLATFORM}"))));
            }
            s => {
                let fail = server(format!("{E_HTTP} {s} на загрузку zam"));
                return Err(if (500..600).contains(&s) {
                    Fetch::again(format!("HTTP {s}"), fail)
                } else {
                    Fetch::Fail(fail)
                });
            }
        }
        let too_big = || {
            Fetch::Fail(Failure::new(
                ErrorClass::Other,
                format!("файл zam на сервере больше {} МиБ", DOWNLOAD_MAX >> 20),
            ))
        };
        let len = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if len.is_some_and(|n| n > DOWNLOAD_MAX) {
            return Err(too_big());
        }
        let want = resp
            .headers()
            .get(SHA256_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| Fetch::Fail(Failure::new(ErrorClass::Sum, E_NO_SUM)))?;
        remove_quietly(dest);
        let write_err = |e: std::io::Error| {
            Fetch::Fail(Failure::new(
                ErrorClass::Replace,
                format!("{E_WRITE} {}: {e}", dest.display()),
            ))
        };
        let mut file = new_file(dest).map_err(write_err)?;
        let mut hash = Sha256::new();
        let mut body = resp.into_body().into_reader();
        match copy_limited(&mut body, &mut file, &mut hash, DOWNLOAD_MAX) {
            Ok(_) => {}
            Err(CopyFail::TooBig) => return Err(too_big()),
            Err(CopyFail::Read(e)) => {
                return Err(Fetch::again(
                    "загрузка оборвалась".into(),
                    Failure::new(
                        ErrorClass::Net,
                        format!("{E_NET} {}: загрузка оборвалась: {e}", self.url),
                    ),
                ));
            }
            Err(CopyFail::Write(e)) => return Err(write_err(e)),
        }
        file.sync_all().map_err(write_err)?;
        drop(file);
        executable(dest).map_err(write_err)?;
        let got = format!("{:x}", hash.finalize());
        if got != want {
            return Err(Fetch::Fail(Failure::new(
                ErrorClass::Sum,
                format!("{E_SUM} (получено {got}, сервер — {want})"),
            )));
        }
        Ok(())
    }
}

/// Паузы повторов загрузки `zam update` ([`Net::fetch`], M8.9 T10): сбой сети, 5xx, оборванное
/// тело.
pub const FETCH_RETRY_PAUSES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];

/// Сбой сети при запросе загрузки, после которого её стоит повторить: нет ответа — ввод-вывод
/// соединения, срок любого этапа, имя не найдено, соединение не создано. Ошибки TLS, адреса,
/// прокси и протокола — нет: повтор их не исправит.
fn net_again(e: &ureq::Error) -> bool {
    matches!(
        e,
        ureq::Error::Io(_)
            | ureq::Error::Timeout(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
    )
}

/// Сбой попытки загрузки, после которого её стоит повторить: причина для строки повтора
/// (`cause`) и отказ, если повторов больше нет (`fail`).
#[derive(Debug)]
struct Again {
    cause: String,
    fail: Failure,
}

/// Неудача попытки загрузки ([`Net::fetch`]): повторить или нет; отказ — класс и причина
/// простыми словами.
#[derive(Debug)]
enum Fetch {
    Again(Again),
    Fail(Failure),
}

impl Fetch {
    fn again(cause: String, fail: Failure) -> Fetch {
        Fetch::Again(Again { cause, fail })
    }
}

/// Новый файл загрузки — только новый (`create_new`: прежний вызывающий уже удалил; файл,
/// появившийся между удалением и созданием, — ошибка, а не запись в чужой); на unix — сразу
/// `0755` (umask может урезать — [`executable`]).
fn new_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o755);
    }
    o.open(path)
}

/// Права `0755` загрузки до пробы и `rename` (unix); на Windows — ничего.
fn executable(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Удалить файл, если он есть; на Windows — с повторами до ~1 с (только что запущенный или
/// записанный exe ненадолго держат антивирус и загрузчик); не вышло — оставить: следующий
/// `zam update` перезапишет.
fn remove_quietly(path: &Path) {
    for i in 0..20 {
        match std::fs::remove_file(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if cfg!(windows) && i < 19 => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return,
        }
    }
}

/// Сбой копирования загрузки ([`copy_limited`]).
#[derive(Debug)]
enum CopyFail {
    /// Прочитано больше предела.
    TooBig,
    /// Чтение тела ответа (сеть).
    Read(std::io::Error),
    /// Запись файла.
    Write(std::io::Error),
}

/// Копия `src` в `dst` с суммой `hash`, не больше `max` байт: больше — [`CopyFail::TooBig`] сразу,
/// как только прочитанное превысило предел (не дочитывая тело). Число байт.
fn copy_limited(
    src: &mut impl Read,
    dst: &mut impl Write,
    hash: &mut Sha256,
    max: u64,
) -> Result<u64, CopyFail> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CopyFail::Read(e)),
        };
        total += n as u64;
        if total > max {
            return Err(CopyFail::TooBig);
        }
        hash.update(&buf[..n]);
        dst.write_all(&buf[..n]).map_err(CopyFail::Write)?;
    }
}

/// Версия загруженного `zam`: `exe --version` («zam X (sha)»: первое слово — имя программы, оно
/// должно быть `zam`) без тестовой подмены версии вызывающего ([`TEST_VERSION_ENV`]), срок
/// [`PROBE_TIMEOUT`]. Проба — общая с помощником обновления сервера (`zam_core::probe`, M8.10 §11,
/// M8): на Windows — без окна консоли (фоновый запуск хука консоли не имеет); срок или сбой
/// ожидания выхода — процесс убит (D44). Тексты отказа — [`probe_text`].
fn probe_version(exe: &Path) -> Result<Version, String> {
    #[cfg(debug_assertions)]
    let sub = std::env::var_os(TEST_PROBE_VERSION_ENV);
    #[cfg(not(debug_assertions))]
    let sub: Option<std::ffi::OsString> = None;
    let envs: Vec<(&str, &OsStr)> = sub
        .iter()
        .map(|v| (TEST_VERSION_ENV, v.as_os_str()))
        .collect();
    let line = probe::version_until(exe, &envs, Instant::now() + PROBE_TIMEOUT, &|| false)
        .map_err(probe_text)?;
    parse_version_line(&line).ok_or_else(|| {
        let line: String = line.chars().take(80).collect();
        format!("{E_PROBE} сообщил не версию: «{line}»")
    })
}

/// Текст отказа пробы для человека (класс причины — «версия»; у записей прежних версий —
/// [`error_class`] по началу [`E_PROBE`]): «не запускается», «не ответил на --version за 120 с»,
/// «завершился с ошибкой (…)». Флага остановки у пробы клиента нет (`&|| false`): `Stopped` не
/// возникает и отдельного текста не имеет.
fn probe_text(e: ProbeError) -> String {
    match e {
        ProbeError::Spawn(e) | ProbeError::Wait(e) => format!("{E_PROBE} не запускается: {e}"),
        ProbeError::Timeout(_) | ProbeError::Stopped => format!(
            "{E_PROBE} не ответил на --version за {} с",
            PROBE_TIMEOUT.as_secs()
        ),
        ProbeError::Exit(st) => format!("{E_PROBE} завершился с ошибкой ({st})"),
    }
}

/// Версия из вывода `zam --version`: первая строка «zam X (sha)»; имя программы — `zam`.
fn parse_version_line(text: &str) -> Option<Version> {
    let (name, rest) = text.lines().next()?.trim().split_once(' ')?;
    (name == "zam").then(|| version::parse(rest)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §6.2 п. 3: только `target/{debug,release}/` и их `deps/`.
    #[test]
    fn dev_build_is_target_debug_or_release() {
        let p = |s: &str| Path::new(s).to_path_buf();
        for yes in [
            "/src/zam/target/debug/zam",
            "/src/zam/target/release/zam",
            "/src/zam/target/debug/deps/update-0123abcd",
            r"H:\src\ZeroAIMemory\target\debug\zam.exe",
            r"H:\src\ZeroAIMemory\Target\Release\zam.exe",
            "target/debug/zam",
        ] {
            let path = p(&yes.replace('\\', std::path::MAIN_SEPARATOR_STR));
            assert!(is_dev_build(&path), "{yes}");
        }
        for no in [
            "/usr/local/bin/zam",
            "/opt/zam/debug/zam",
            "/src/target/x86_64-unknown-linux-gnu/release/zam",
            "/src/zam/target/tmp/upd-x/w/inst/zam",
            "/src/zam/target/debug/sub/zam",
            "/src/zam/target/deps/zam",
            "zam",
        ] {
            assert!(!is_dev_build(&p(no)), "{no}");
        }
    }

    /// Предел загрузки — по прочитанному: больше `max` — отказ, не дочитывая; ровно `max` —
    /// годно, сумма — по всем байтам.
    #[test]
    fn copy_limited_counts_bytes() {
        let max = 200_000;
        let mut out = Vec::new();
        let mut h = Sha256::new();
        let mut src = std::io::repeat(7).take(max);
        assert_eq!(copy_limited(&mut src, &mut out, &mut h, max).unwrap(), max);
        assert_eq!(out.len() as u64, max);
        assert_eq!(
            format!("{:x}", h.finalize()),
            format!("{:x}", Sha256::digest(vec![7u8; max as usize]))
        );
        // бесконечный поток — отказ на первом же превышении
        let mut out = Vec::new();
        let r = copy_limited(&mut std::io::repeat(1), &mut out, &mut Sha256::new(), max);
        assert!(matches!(r, Err(CopyFail::TooBig)), "{r:?}");
        assert!(out.len() as u64 <= max);
    }

    /// Вывод `zam --version`: «zam X (sha)»; чужая программа или не версия — нет.
    #[test]
    fn version_line_of_zam_only() {
        assert_eq!(
            parse_version_line("zam 0.0.33-m8.9 (abc1234)\n").map(|v| v.to_string()),
            Some("0.0.33-m8.9".into())
        );
        assert_eq!(
            parse_version_line("zam 0.0.1\r\n").map(|v| v.to_string()),
            Some("0.0.1".into())
        );
        for bad in ["zam-server 0.0.33 (x)", "zam", "zam latest", ""] {
            assert!(parse_version_line(bad).is_none(), "{bad}");
        }
    }

    /// M8.10 §11 (M8, D44): проба общая (`zam_core::probe`), тексты отказа и их класс «версия»
    /// — прежние; сбой ожидания выхода — как сбой запуска (процесс при этом убит).
    #[test]
    fn probe_texts_keep_wording() {
        let io = || std::io::Error::other("нет");
        for (e, text) in [
            (ProbeError::Spawn(io()), "новый zam не запускается: нет"),
            (ProbeError::Wait(io()), "новый zam не запускается: нет"),
            (
                ProbeError::Timeout(Duration::from_millis(119_990)),
                "новый zam не ответил на --version за 120 с",
            ),
        ] {
            let got = probe_text(e);
            assert_eq!(got, text);
            assert_eq!(error_class(&got), ErrorClass::Version, "{got}");
        }
        let missing = std::env::current_exe()
            .unwrap()
            .with_file_name("no-such-zam");
        let e = probe_version(&missing).unwrap_err();
        assert!(e.starts_with("новый zam не запускается: "), "{e}");
        // программа без `--version` (сам тестовый бинарник) — код выхода, а не версия
        let e = probe_version(&std::env::current_exe().unwrap()).unwrap_err();
        assert!(e.starts_with("новый zam завершился с ошибкой ("), "{e}");
        assert_eq!(error_class(&e), ErrorClass::Version);
    }

    /// C5: «сервер новее» — одно сравнение разобранных версий; не разбирается — нет.
    #[test]
    fn newer_version_compares_parsed() {
        assert_eq!(
            newer_version("0.0.34-m9", "0.0.33").map(|v| v.to_string()),
            Some("0.0.34-m9".into())
        );
        assert_eq!(
            newer_version("v0.0.34", "0.0.33").map(|v| v.to_string()),
            Some("0.0.34".into())
        );
        for (s, o) in [
            ("0.0.33", "0.0.33"),
            ("0.0.32", "0.0.33"),
            ("мусор", "0.0.33"),
            ("0.0.34", "мусор"),
        ] {
            assert!(newer_version(s, o).is_none(), "{s} {o}");
        }
    }

    /// C1: итог до загрузки — «актуален» раньше всего; платформа без выпусков — «обновите
    /// вручную» и с `--check`; выпускаемая — `--check` «доступна», без него — обновлять.
    #[test]
    fn early_outcome_by_platform() {
        let up = |c: &str, s: &str| Outcome::UpToDate {
            client: c.into(),
            server: s.into(),
        };
        assert_eq!(
            early_outcome("0.0.34", "0.0.34", "unknown", false),
            Some(up("0.0.34", "0.0.34"))
        );
        for check in [false, true] {
            assert_eq!(
                early_outcome("0.0.33", "0.0.34", "unknown", check),
                Some(Outcome::Unsupported {
                    client: "0.0.33".into(),
                    server: "0.0.34".into()
                }),
                "{check}"
            );
        }
        assert_eq!(
            early_outcome("0.0.33", "0.0.34", "linux-x64", true),
            Some(Outcome::Available {
                client: "0.0.33".into(),
                server: "0.0.34".into()
            })
        );
        assert_eq!(
            early_outcome("0.0.33", "0.0.34", "windows-x64", false),
            None
        );
        assert!(platform_released(PLATFORM) == (PLATFORM != "unknown"));
        assert!(!platform_released("unknown"));
    }

    /// Классы причин записей прежних версий (без поля `class`) — по текстам, которые строит
    /// модуль; коды ответа HTTP и 404 раздачи — «сервер» (M8.10 §11, D53). Код поля и текст
    /// строки — пары одного класса; неизвестный код — нет класса.
    #[test]
    fn error_classes_follow_messages() {
        for (msg, class) in [
            (format!("{E_NET} http://x:7700: обрыв"), "сеть"),
            (format!("{E_HTTP} 502 на загрузку zam"), "сервер"),
            ("на сервере нет zam для linux-x64".to_string(), "сервер"),
            (E_NO_SUM.to_string(), "контрольная сумма"),
            (
                format!("{E_SUM} (получено a, сервер — b)"),
                "контрольная сумма",
            ),
            (
                format!("{E_PROBE} не ответил на --version за 120 с"),
                "версия",
            ),
            (
                format!("{E_NOT_NEWER} (0.0.1) не новее этой (0.0.1)"),
                "версия",
            ),
            (format!("{E_WRITE} /x/zam.new: нет места"), "замена файла"),
            (
                format!("{E_REPLACE} /x/zam: отказано в доступе"),
                "замена файла",
            ),
            ("файл zam на сервере больше 64 МиБ".to_string(), "прочее"),
        ] {
            assert_eq!(error_class(&msg).text(), class, "{msg}");
        }
        for c in ErrorClass::ALL {
            assert_eq!(ErrorClass::from_code(c.code()), Some(c));
        }
        assert_eq!(
            ErrorClass::ALL.map(ErrorClass::code),
            ["net", "server", "sum", "version", "replace", "other"]
        );
        assert_eq!(ErrorClass::from_code("disk"), None);
    }

    /// M8.10 §11, D53: ответ с кодом HTTP — класс «сервер» (404 раздачи и 403 — сразу, 502 —
    /// после повторов), нет ответа (соединение закрыто без ответа) — «сеть»; текст — прежний.
    #[test]
    fn http_codes_class_server() {
        let body = b"zam".to_vec();
        let sum = format!("{:x}", Sha256::digest(&body));
        for (status, text) in [
            (404, format!("на сервере нет zam для {PLATFORM}")),
            (403, format!("{E_HTTP} 403 на загрузку zam")),
            (502, format!("{E_HTTP} 502 на загрузку zam")),
        ] {
            let path = dest(&format!("http-{status}"));
            let (url, _) = stub(vec![reply(status, b"", 0, &sum)], path.clone());
            let f = net(&url).fetch_with(&path, &PAUSES).unwrap_err();
            assert_eq!(f, Failure::new(ErrorClass::Server, text), "{status}");
            assert_eq!(error_class(&f.text), ErrorClass::Server, "{status}");
        }
        // соединение закрыто без ответа — сеть (повторы — те же 20 мс)
        let path = dest("http-none");
        let (url, _) = stub(vec![Vec::new()], path.clone());
        let f = net(&url).fetch_with(&path, &PAUSES).unwrap_err();
        assert_eq!(f.class, ErrorClass::Net, "{f:?}");
        assert!(f.text.starts_with(E_NET), "{f:?}");
        assert_eq!(error_class(&f.text), ErrorClass::Net);
    }

    /// M8.10 §11, D60: фон ждёт замок [`BG_LOCK_WAIT`] — 10 с (тестовая подмена — только
    /// отладочной сборке).
    #[test]
    fn background_lock_wait_is_10s() {
        assert_eq!(BG_LOCK_WAIT, Duration::from_secs(10));
        #[cfg(debug_assertions)]
        let sub = std::env::var_os(TEST_LOCK_WAIT_ENV).is_some();
        #[cfg(not(debug_assertions))]
        let sub = false;
        if !sub {
            assert_eq!(bg_lock_wait(), BG_LOCK_WAIT);
        }
    }

    /// Заглушка `/downloads`: на запрос номер `i` — сырой ответ `replies[i]` (дальше — последний),
    /// после него соединение закрывается. Число запросов и было ли `dest` на момент каждого.
    fn stub(
        replies: Vec<Vec<u8>>,
        dest: std::path::PathBuf,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<bool>>>) {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let i = {
                    let mut s = seen2.lock().unwrap();
                    s.push(dest.exists());
                    s.len() - 1
                };
                let mut r = BufReader::new(conn.try_clone().unwrap());
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                }
                let mut c = conn;
                let _ = c.write_all(&replies[i.min(replies.len() - 1)]);
                let _ = c.flush();
            }
        });
        (url, seen)
    }

    /// Ответ загрузки: статус, тело `body` (отдаётся `sent` байт из него) и сумма `sum`.
    fn reply(status: u16, body: &[u8], sent: usize, sum: &str) -> Vec<u8> {
        let mut v = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n{SHA256_HEADER}: {sum}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        v.extend_from_slice(&body[..sent]);
        v
    }

    fn net(url: &str) -> Net {
        Net {
            url: url.to_string(),
            token: None,
            machine: None,
            notice: false,
        }
    }

    fn dest(name: &str) -> std::path::PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp/zam-cli-update-fetch")
            .join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("zam.new")
    }

    const PAUSES: [Duration; 3] = [Duration::from_millis(20); 3];

    /// Ревью T10, A-I3: 503, затем 200 — успех с одной повторной загрузкой; оборванное тело —
    /// повтор: частичная загрузка удалена до повтора, сумма считается заново (файл — целиком).
    #[test]
    fn fetch_retries_gateway_and_cut_body() {
        if client::test_retry_off() {
            return;
        }
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let sum = format!("{:x}", Sha256::digest(&body));
        let path = dest("gateway");
        let (url, seen) = stub(
            vec![
                reply(503, b"", 0, &sum),
                reply(200, &body, body.len(), &sum),
            ],
            path.clone(),
        );
        net(&url).fetch_with(&path, &PAUSES).unwrap();
        assert_eq!(seen.lock().unwrap().len(), 2, "одна повторная загрузка");
        assert_eq!(std::fs::read(&path).unwrap(), body);
        let path = dest("cut");
        let (url, seen) = stub(
            vec![
                reply(200, &body, body.len() / 2, &sum),
                reply(200, &body, body.len(), &sum),
            ],
            path.clone(),
        );
        net(&url).fetch_with(&path, &PAUSES).unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [false, false],
            "частичная загрузка удалена до повтора"
        );
        assert_eq!(std::fs::read(&path).unwrap(), body, "сумма — заново");
    }

    /// Ревью T10, A-I3: 404 и расхождение суммы — без повтора.
    #[test]
    fn fetch_does_not_retry_missing_or_bad_sum() {
        let body = b"zam".to_vec();
        let sum = format!("{:x}", Sha256::digest(&body));
        let path = dest("missing");
        let (url, seen) = stub(vec![reply(404, b"", 0, &sum)], path.clone());
        let e = net(&url).fetch_with(&path, &PAUSES).unwrap_err();
        assert!(e.text.starts_with("на сервере нет zam"), "{e:?}");
        assert_eq!(seen.lock().unwrap().len(), 1);
        let path = dest("sum");
        let (url, seen) = stub(vec![reply(200, &body, 3, &"0".repeat(64))], path.clone());
        let e = net(&url).fetch_with(&path, &PAUSES).unwrap_err();
        assert!(e.text.starts_with(E_SUM), "{e:?}");
        assert_eq!(e.class, ErrorClass::Sum);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    /// Ревью T10, A-m1: GET загрузки повторяется и по сроку (ответа нет за срок) — одним
    /// правилом с отказом и обрывом; ошибка адреса — нет.
    #[test]
    fn fetch_retries_timeouts() {
        let to = |t| ureq::Error::Timeout(t);
        for t in [
            ureq::Timeout::Connect,
            ureq::Timeout::RecvResponse,
            ureq::Timeout::RecvBody,
            ureq::Timeout::Global,
        ] {
            assert!(net_again(&to(t)), "{t:?}");
        }
        assert!(net_again(&ureq::Error::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused
        ))));
        assert!(net_again(&ureq::Error::HostNotFound));
        assert!(!net_again(&ureq::Error::BadUri("x".into())));
    }
}
