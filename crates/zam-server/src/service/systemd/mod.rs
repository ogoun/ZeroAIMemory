//! Юнит systemd (§13.3, §16.2): `zam-server service install` пишет
//! `/etc/systemd/system/<имя>.service` из шаблона `deploy/systemd/zam-server.service` с
//! таймаутом остановки по конфигу, `start|stop|status` — обёртки `systemctl`.
//!
//! M8.9 §5.1: тот же `service install` пишет юниты помощника обновления
//! ([`render_update_units`]: `<имя>-update.path` по файлу запроса `<data_dir>/update/request.json`
//! и oneshot `<имя>-update.service` — `zam-server update apply … --request` от root) и включает
//! путь-юнит; `service uninstall` удаляет и их. По наличию путь-юнита сервер решает, доступна ли
//! кнопка «Обновить» (`update::job::detect_mode`).
//!
//! M8.10 §9.1, §9.2.5: у помощника — песочница ([`sandbox_block`], `CAP_SYS_ADMIN` только при
//! systemd < 256) и `OnFailure=<имя>-update-rescue.service`; ещё два юнита доводки прерванного
//! обновления с тем же блоком — `<имя>-update-recover.service` (перед каждым запуском службы,
//! `RequiredBy=<имя>.service`) и `<имя>-update-rescue.service` (помощник погиб, `--restart`).
//! `service install` пишет только изменённые юниты и без изменений не зовёт `daemon-reload`
//! ([`plan_writes`]); `service uninstall` во время обновления ждёт итога помощника и доводки
//! ([`uninstall_steps`], §9.3). `[backup] dir` и каталог ключа вне данных — в `ReadWritePaths`
//! юнита службы с `-` (§9.4).
//!
//! Служба под systemd запускается обычным `serve` (`ExecStart`); остановка — `SIGTERM`
//! (`KillSignal=SIGTERM`), сервер понимает и SIGINT: оба ведут в общий сигнал остановки.
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ServiceError;

/// Шаблон юнита из комплекта (тот же файл, что `deploy/systemd/zam-server.service`).
pub const TEMPLATE: &str = include_str!("../../../../../deploy/systemd/zam-server.service");

/// Параметры юнита.
#[derive(Debug, Clone)]
pub struct UnitParams {
    /// `zam-server` (абсолютный путь); его каталог — `WorkingDirectory`.
    pub exe: PathBuf,
    /// Конфиг (абсолютный путь) для `ExecStart … serve --config`.
    pub config: PathBuf,
    /// `User=`; `None` — пользователь шаблона `zam` (и `Group=zam`).
    pub user: Option<String>,
    /// `ReadWritePaths=`: каталог данных.
    pub rw_paths: Vec<PathBuf>,
    /// `ReadWritePaths=` с `-` (пути может не быть): каталог мастер-ключа Vault и `[backup] dir`,
    /// если они вне каталога данных (M8.10 §9.4, F5).
    pub rw_optional: Vec<PathBuf>,
    /// `TimeoutStopSec=` — [`super::stop_timeout`].
    pub timeout: Duration,
}

/// Каталог юнитов systemd: `service install` пишет в него юниты, помощник обновления — тоже
/// (`service install` на шаге замены юнитов), поэтому он в `ReadWritePaths` песочницы.
pub const UNIT_DIR: &str = "/etc/systemd/system";

/// Путь юнита по имени службы.
pub fn unit_path(name: &str) -> PathBuf {
    PathBuf::from(format!("{UNIT_DIR}/{name}.service"))
}

/// Строковое представление пути юнита: перевод строки в пути недопустим (ломает юнит).
fn path_str(p: &Path) -> Result<String, ServiceError> {
    let s = p.display().to_string();
    if s.contains(['\n', '\r']) {
        return Err(ServiceError::usage(format!(
            "перевод строки в пути недопустим: {s:?}"
        )));
    }
    Ok(s)
}

/// Значение без разбора на слова (`WorkingDirectory=`): только `%` → `%%` (спецификаторы
/// systemd); кавычки здесь были бы частью пути.
fn spec(s: &str) -> String {
    s.replace('%', "%%")
}

/// Слово списка (`ReadWritePaths=`): `%` → `%%`, в кавычках при пробелах, кавычках и `\`.
fn quote(s: &str) -> String {
    let s = spec(s);
    if s.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '\\') {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s
    }
}

/// Необязательный путь списка `ReadWritePaths=`: `-` перед путём (systemd пропускает
/// несуществующий) — внутри того же слова [`quote`]: `"-/srv/zam keys"`.
fn optional_word(s: &str) -> String {
    quote(&format!("-{s}"))
}

/// Слово командной строки `ExecStart=`: как [`quote`] и `$` → `$$` (подстановка переменных).
fn exec_word(s: &str) -> String {
    quote(&s.replace('$', "$$"))
}

/// Слова `ExecStart=` юнита `unit` (обратное [`exec_word`]: кавычки, `\\`, `\"`, `$$`, `%%`);
/// строки нет — `None`.
fn exec_start_words(unit: &str) -> Option<Vec<String>> {
    let line = unit
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("ExecStart="))?;
    let mut words = Vec::new();
    let (mut w, mut quoted, mut any) = (String::new(), false, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => w.extend(chars.next()),
            '"' => {
                quoted = !quoted;
                any = true;
                continue;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !w.is_empty() {
                    words.push(std::mem::take(&mut w));
                }
                any = false;
                continue;
            }
            c => w.push(c),
        }
        any = true;
    }
    if any || !w.is_empty() {
        words.push(w);
    }
    Some(
        words
            .into_iter()
            .map(|w| w.replace("$$", "$").replace("%%", "%"))
            .collect(),
    )
}

/// Первое слово `ExecStart=` юнита `unit`, если команда — `serve`; иначе `None`.
pub fn exec_start_serve(unit: &str) -> Option<String> {
    let words = exec_start_words(unit)?;
    (words.get(1).map(String::as_str) == Some("serve")).then(|| words[0].clone())
}

/// Слово после `--config` в `ExecStart=` юнита `unit`.
fn exec_start_config(unit: &str) -> Option<PathBuf> {
    let words = exec_start_words(unit)?;
    let at = words.iter().position(|w| w == "--config")?;
    words.get(at + 1).map(PathBuf::from)
}

/// Служба systemd, чей юнит `/etc/systemd/system/<имя>.service` запускает `exe serve`
/// (M8.10 §10.2: `doctor perm:*` — только у установленной службы), с `--config` юнита; нет —
/// `None`.
pub fn unit_for_exe(exe: &Path) -> Option<super::Installed> {
    let want = exe.display().to_string();
    let mut names: Vec<(String, PathBuf)> = std::fs::read_dir(UNIT_DIR)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            Some((name.strip_suffix(".service")?.to_string(), e.path()))
        })
        .collect();
    names.sort();
    names.into_iter().find_map(|(name, path)| {
        let text = std::fs::read_to_string(path).ok()?;
        (exec_start_serve(&text)? == want).then(|| super::Installed {
            name,
            config: exec_start_config(&text),
        })
    })
}

/// Путь в `/home`, `/root` или `/run/user` — скрыт `ProtectHome=true`.
fn under_home(x: &str) -> bool {
    ["/home", "/root", "/run/user"]
        .iter()
        .any(|h| x == *h || x.starts_with(&format!("{h}/")))
}

/// Юнит из шаблона: подставляются `User`/`Group`, `WorkingDirectory`, `ExecStart`,
/// `TimeoutStopSec`, `ReadWritePaths` (необязательные каталоги — с `-`, M8.10 §9.4). Если exe,
/// конфиг, рабочий каталог или каталоги записи лежат в `/home`, `/root` или `/run/user` —
/// `ProtectHome=read-only`: при `true` они скрыты от службы (exe не запустится), а `read-only`
/// оставляет их читаемыми, запись — только в `ReadWritePaths` **[решение исполнителя, fix round
/// 1, M-1]**.
pub fn render_unit(p: &UnitParams) -> Result<String, ServiceError> {
    if let Some(u) = &p.user {
        let ok = !u.is_empty()
            && !u.starts_with('-')
            && u.len() <= 64
            && u.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
        if !ok {
            return Err(ServiceError::usage(format!(
                "недопустимое имя пользователя «{u}»"
            )));
        }
    }
    let exe = path_str(&p.exe)?;
    let workdir = path_str(p.exe.parent().unwrap_or(Path::new("/")))?;
    let config = path_str(&p.config)?;
    let rw: Vec<String> = p
        .rw_paths
        .iter()
        .map(|x| path_str(x))
        .collect::<Result<_, _>>()?;
    let optional: Vec<String> = p
        .rw_optional
        .iter()
        .map(|x| path_str(x))
        .collect::<Result<_, _>>()?;
    let home = [&exe, &workdir, &config]
        .into_iter()
        .chain(rw.iter())
        .chain(optional.iter())
        .any(|x| under_home(x));
    let rw_line = rw
        .iter()
        .map(|x| quote(x))
        .chain(optional.iter().map(|x| optional_word(x)))
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::from(
        "# Создан `zam-server service install` из шаблона deploy/systemd/zam-server.service;\n\
         # после смены qdrant.shutdown_flush_wait_ms выполните install повторно.\n",
    );
    // шапка шаблона (как им пользоваться) в готовый юнит не попадает
    for line in TEMPLATE.lines().skip_while(|l| l.starts_with('#')) {
        let key = line.split('=').next().unwrap_or("");
        let replaced = match key {
            "User" => Some(format!(
                "User={}",
                p.user.as_deref().unwrap_or(super::DEFAULT_USER)
            )),
            // свой пользователь — его основная группа (Group= не задаётся)
            "Group" if p.user.as_deref().is_some_and(|u| u != super::DEFAULT_USER) => {
                continue;
            }
            "WorkingDirectory" => Some(format!("WorkingDirectory={}", spec(&workdir))),
            "ExecStart" => Some(format!(
                "ExecStart={} serve --config {}",
                exec_word(&exe),
                exec_word(&config)
            )),
            "TimeoutStopSec" => Some(format!("TimeoutStopSec={}", p.timeout.as_secs())),
            "ReadWritePaths" => Some(format!("ReadWritePaths={rw_line}")),
            "ProtectHome" if home => Some("ProtectHome=read-only".to_string()),
            _ => None,
        };
        out.push_str(replaced.as_deref().unwrap_or(line));
        out.push('\n');
    }
    Ok(out)
}

/// Шаблон путь-юнита помощника обновления (`deploy/systemd/zam-server-update.path`, M8.9 §5.1).
pub const UPDATE_PATH_TEMPLATE: &str =
    include_str!("../../../../../deploy/systemd/zam-server-update.path");
/// Шаблон помощника обновления (`deploy/systemd/zam-server-update.service`, M8.9 §5.1; песочница —
/// M8.10 §9.1).
pub const UPDATE_SERVICE_TEMPLATE: &str =
    include_str!("../../../../../deploy/systemd/zam-server-update.service");
/// Шаблон доводки перед запуском службы (`deploy/systemd/zam-server-update-recover.service`,
/// M8.10 §9.2.5).
pub const UPDATE_RECOVER_TEMPLATE: &str =
    include_str!("../../../../../deploy/systemd/zam-server-update-recover.service");
/// Шаблон доводки после гибели помощника (`deploy/systemd/zam-server-update-rescue.service`,
/// M8.10 §9.2.5).
pub const UPDATE_RESCUE_TEMPLATE: &str =
    include_str!("../../../../../deploy/systemd/zam-server-update-rescue.service");

/// Имена юнитов помощника обновления службы `name` — одно место для путей, подстановок шаблонов,
/// `install` и `uninstall`: путь-юнит `<имя>-update.path`, помощник `<имя>-update.service`,
/// доводка `<имя>-update-recover.service` и `<имя>-update-rescue.service`.
pub fn update_unit_names(name: &str) -> [String; 4] {
    [
        "update.path",
        "update.service",
        "update-recover.service",
        "update-rescue.service",
    ]
    .map(|unit| format!("{name}-{unit}"))
}

/// Пути юнитов помощника обновления службы `name` ([`update_unit_names`] в [`UNIT_DIR`]).
/// Путь-юнит — тот, по которому сервер видит, что помощник установлен
/// (`update::job::helper_path_unit`).
pub fn update_unit_paths(name: &str) -> [PathBuf; 4] {
    update_unit_names(name).map(|unit| PathBuf::from(format!("{UNIT_DIR}/{unit}")))
}

/// Запас срока остановки помощника сверх ожидания `/health` и отката баз — на возврат файлов по
/// описи, запуск службы и запись итога.
pub const UPDATE_STOP_SPARE: Duration = Duration::from_secs(5 * 60);

/// Срок остановки помощника обновления (`TimeoutStopSec` юнита `<имя>-update.service`, M8.9 T11,
/// раунд правок 1): `start_timeout_s` + предел отката баз (`ROLLBACK_DBS_LIMIT`, 60 мин) +
/// [`UPDATE_STOP_SPARE`] (5 мин); по умолчанию (`start_timeout_s` 900) — 80 мин. Остановленный
/// посреди замены помощник откатывает файлы и базы (дочерний `zam-server rollback` — до 60 мин) и
/// ждёт `/health` прежней версии до `[update] start_timeout_s` — итог должен успеть записаться до
/// SIGKILL: срок поднят под худший случай отката, а не урезан. Те же сроки запуска и остановки —
/// у доводки `-rescue` (M8.10 §9.2.5).
pub fn update_stop_timeout(start_timeout_s: u64) -> Duration {
    Duration::from_secs(start_timeout_s)
        .saturating_add(crate::update::apply::ROLLBACK_DBS_LIMIT)
        .saturating_add(UPDATE_STOP_SPARE)
}

/// Срок запуска доводки `<имя>-update-recover.service` (`TimeoutStartSec=70min`, M8.10 §9.2.5):
/// откат баз до `ROLLBACK_DBS_LIMIT` (60 мин) и возврат файлов.
pub const RECOVER_START_TIMEOUT: Duration = Duration::from_secs(70 * 60);

/// Первая версия systemd, где `systemctl` от root обходится без `CAP_SYS_ADMIN` (M8.10 §9.1): до
/// неё PID 1 пускает `StartUnit`/`Reload` от root только с действующим `CAP_SYS_ADMIN`, иначе
/// «Access denied» — и сбой проявился бы только на откате.
pub const SYSTEMD_UID_ONLY: u32 = 256;

/// Права песочницы помощника (M8.10 §9.1): `setgroups`/`setfsuid` и дочерний `zam-server rollback`
/// от владельца данных, `kill` его по сроку, нестандартные раскладки (`chown`, `DAC_*`, `FOWNER`).
/// При `fsuid ≠ 0` ядро снимает `CAP_DAC_*` само — граница каталога данных не слабеет.
const HELPER_CAPS: &str =
    "CAP_SETUID CAP_SETGID CAP_KILL CAP_CHOWN CAP_DAC_OVERRIDE CAP_DAC_READ_SEARCH CAP_FOWNER";

/// Параметры юнитов помощника обновления ([`render_update_units`]).
#[derive(Debug, Clone, Copy)]
pub struct HelperParams<'a> {
    /// Имя службы (`<имя>.service`).
    pub name: &'a str,
    /// `zam-server` каталога установки (абсолютный путь); его каталог — `WorkingDirectory`.
    pub exe: &'a Path,
    /// Конфигурация службы (`--config`).
    pub config: &'a Path,
    /// Каталог установки: запись о намерении `<установка>/.update/pending.json`, запись песочницы.
    pub install_dir: &'a Path,
    /// Каталог данных (абсолютный): файл запроса обновления, запись песочницы.
    pub data_dir: &'a Path,
    /// Каталог мастер-ключа Vault вне каталога данных (запись с `-`); внутри данных — `None`.
    pub key_dir: Option<&'a Path>,
    /// `[update] start_timeout_s` — сроки помощника и `-rescue` ([`update_stop_timeout`]).
    pub start_timeout_s: u64,
    /// Версия systemd (первая строка `systemctl --version`, [`parse_systemd_version`]); `None` —
    /// не разобрана.
    pub systemd: Option<u32>,
}

/// Готовые юниты помощника обновления ([`render_update_units`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperUnits {
    /// `<имя>-update.path` — следит за файлом запроса.
    pub path: String,
    /// `<имя>-update.service` — помощник.
    pub service: String,
    /// `<имя>-update-recover.service` — доводка перед каждым запуском службы.
    pub recover: String,
    /// `<имя>-update-rescue.service` — доводка после гибели помощника (`OnFailure`).
    pub rescue: String,
}

/// Версия systemd из первой строки `systemctl --version` (`systemd 257 (257.4-1)`); не разобрана —
/// `None` (M8.10 §9.1: тогда `CAP_SYS_ADMIN` остаётся).
pub fn parse_systemd_version(first_line: &str) -> Option<u32> {
    let rest = first_line.trim().strip_prefix("systemd ")?.trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// `CAP_SYS_ADMIN` нужен помощнику: systemd < 256 или версия не разобрана (M8.10 §9.1).
fn needs_sys_admin(systemd: Option<u32>) -> bool {
    systemd.is_none_or(|v| v < SYSTEMD_UID_ONLY)
}

/// Путь помощника (exe, рабочий каталог, конфигурация, каталоги записи) в `/home`, `/root` или
/// `/run/user` — `ProtectHome=read-only`, как у юнита службы.
fn helper_under_home(p: &HelperParams) -> bool {
    let workdir = p.exe.parent().unwrap_or(Path::new("/"));
    [p.exe, workdir, p.config, p.install_dir, p.data_dir]
        .into_iter()
        .chain(p.key_dir)
        .any(|x| under_home(&x.display().to_string()))
}

/// Блок песочницы юнитов помощника, `-recover` и `-rescue` (M8.10 §9.1) — строки в порядке
/// спецификации: `UMask=0022` (иначе новые каталоги `lib/…` станут недоступны службе), запись —
/// только каталоги установки и данных, каталог ключа вне данных (с `-`: пути может не быть) и
/// [`UNIT_DIR`] (`ProtectSystem=strict`), `ProtectHome=yes` (`read-only`, если путь помощника в
/// `/home`, `/root`, `/run/user`), запрет ядра, пространств имён и прочего, `SystemCallErrorNumber=
/// EPERM` (запрещённый вызов — ошибка и откат, а не SIGSYS посреди замены), права
/// `CapabilityBoundingSet` и `CAP_SYS_ADMIN` при systemd < 256 или неразобранной версии. Не
/// ставятся `PrivateUsers`, `ProcSubset=pid`, `~@privileged`/`~@setuid`, `PrivateNetwork`/
/// `IPAddressDeny`, `ProtectSystem=full`. Пути проверяет [`render_update_units`].
pub fn sandbox_block(p: &HelperParams) -> Vec<String> {
    let mut rw = vec![
        quote(&p.install_dir.display().to_string()),
        quote(&p.data_dir.display().to_string()),
    ];
    if let Some(k) = p.key_dir {
        rw.push(optional_word(&k.display().to_string()));
    }
    rw.push(UNIT_DIR.to_string());
    let caps = if needs_sys_admin(p.systemd) {
        format!("{HELPER_CAPS} CAP_SYS_ADMIN")
    } else {
        HELPER_CAPS.to_string()
    };
    let home = if helper_under_home(p) {
        "read-only"
    } else {
        "yes"
    };
    let mut out: Vec<String> = ["UMask=0022", "NoNewPrivileges=yes", "ProtectSystem=strict"]
        .map(String::from)
        .to_vec();
    out.push(format!("ReadWritePaths={}", rw.join(" ")));
    out.push(format!("ProtectHome={home}"));
    out.extend(
        [
            "PrivateTmp=yes",
            "PrivateDevices=yes",
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectKernelLogs=yes",
            "ProtectControlGroups=yes",
            "ProtectClock=yes",
            "ProtectHostname=yes",
            "RestrictNamespaces=yes",
            "RestrictRealtime=yes",
            "RestrictSUIDSGID=yes",
            "LockPersonality=yes",
            "MemoryDenyWriteExecute=yes",
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK",
            "SystemCallArchitectures=native",
            "SystemCallFilter=@system-service",
            "SystemCallErrorNumber=EPERM",
        ]
        .map(String::from),
    );
    out.push(format!("CapabilityBoundingSet={caps}"));
    out
}

/// Юнит помощника из шаблона `template` (файл комплекта `file`): шапка шаблона отбрасывается,
/// строки с ключом из `sub` заменяются, блок песочницы `block` встаёт целиком на место первой
/// строки блока в шаблоне, прочие его строки пропускаются — блок один у всех юнитов и берётся из
/// кода, шаблоны комплекта с ним сверяет тест `templates_match_render`.
fn render_template(
    template: &str,
    file: &str,
    block: &[String],
    sub: &dyn Fn(&str) -> Option<String>,
) -> String {
    let keys: Vec<&str> = block.iter().filter_map(|l| l.split('=').next()).collect();
    let mut out =
        format!("# Создан `zam-server service install` из шаблона deploy/systemd/{file}.\n");
    let mut placed = false;
    for line in template.lines().skip_while(|l| l.starts_with('#')) {
        let key = line.split('=').next().unwrap_or("");
        if keys.contains(&key) {
            if !placed {
                for l in block {
                    out.push_str(l);
                    out.push('\n');
                }
                placed = true;
            }
            continue;
        }
        out.push_str(sub(key).as_deref().unwrap_or(line));
        out.push('\n');
    }
    out
}

/// Юниты помощника обновления из шаблонов комплекта (M8.9 §5.1, **[решение исполнителя M8.9]**;
/// M8.10 §9.1, §9.2.5):
/// - путь-юнит `<имя>-update.path` (`PathExists=<data_dir>/update/request.json`,
///   `Unit=<имя>-update.service`);
/// - помощник `<имя>-update.service` (`ExecStart=<exe> update apply --config <конфиг> --service
///   <имя> --request`, `TimeoutStartSec=3h`, `TimeoutStopSec` — [`update_stop_timeout`] по
///   `start_timeout_s`, `KillMode=mixed` — сигнал остановки посреди замены даёт помощнику время на
///   откат), `OnFailure=<имя>-update-rescue.service`, `RequiresMountsFor=<установка> <данные>`;
/// - `<имя>-update-recover.service` — перед каждым запуском службы, только при записи о намерении
///   (`ConditionPathExists=<установка>/.update/pending.json`, `Before=<имя>.service
///   <имя>-update.service`, `Type=oneshot` без `RemainAfterExit`, `--recover`,
///   `TimeoutStartSec=70min`, `[Install] RequiredBy=<имя>.service`);
/// - `<имя>-update-rescue.service` — помощник погиб (`OnFailure`): то же условие, `--recover
///   --restart`, сроки запуска и остановки — как `TimeoutStopSec` помощника, `KillMode=mixed`.
///   Без `Before=<имя>.service`: доводка с `--restart` сама запускает службу, порядок запуска
///   после неё ждал бы её конца — взаимная блокировка **[решение исполнителя M8.10]**. С
///   `RequiresMountsFor=<установка> <данные>`, как у помощника и `-recover`: условие и доводка
///   читают те же каталоги (спецификация его у `-rescue` не называет) **[решение исполнителя
///   M8.10]**.
///
/// У помощника, `-recover` и `-rescue` — один блок песочницы [`sandbox_block`]. `WorkingDirectory`
/// — каталог exe, как у службы: относительный `data_dir` конфигурации помощник разрешает так же.
/// Экранирование — как у [`render_unit`]; перевод строки в пути, недопустимое имя — отказ.
pub fn render_update_units(p: &HelperParams) -> Result<HelperUnits, ServiceError> {
    let name = p.name;
    super::validate_name(name)?;
    let exe = path_str(p.exe)?;
    let workdir = path_str(p.exe.parent().unwrap_or(Path::new("/")))?;
    let config = path_str(p.config)?;
    let inst = path_str(p.install_dir)?;
    let data = path_str(p.data_dir)?;
    if let Some(k) = p.key_dir {
        path_str(k)?;
    }
    let request = format!(
        "{}/update/{}",
        data.trim_end_matches('/'),
        crate::update::job::REQUEST_FILE
    );
    let pending = format!(
        "{}/{}/{}",
        inst.trim_end_matches('/'),
        crate::update::apply::WORK_DIR,
        crate::update::apply::pending::PENDING_FILE
    );
    let block = sandbox_block(p);
    let stop = update_stop_timeout(p.start_timeout_s).as_secs();
    let [_, helper_unit, _, rescue_unit] = update_unit_names(name);
    // файлы шаблонов комплекта названы по службе по умолчанию
    let [path_file, service_file, recover_file, rescue_file] =
        update_unit_names(super::DEFAULT_NAME);
    let exec = |tail: &str| {
        format!(
            "ExecStart={} update apply --config {} --service {name} {tail}",
            exec_word(&exe),
            exec_word(&config)
        )
    };
    // строки, общие для помощника и доводки (в шаблоне нет ключа — не подставляется)
    let common = |key: &str| match key {
        "WorkingDirectory" => Some(format!("WorkingDirectory={}", spec(&workdir))),
        "RequiresMountsFor" => Some(format!(
            "RequiresMountsFor={} {}",
            quote(&inst),
            quote(&data)
        )),
        "ConditionPathExists" => Some(format!("ConditionPathExists={}", spec(&pending))),
        _ => None,
    };
    let path = render_template(UPDATE_PATH_TEMPLATE, &path_file, &[], &|key| match key {
        "PathExists" => Some(format!("PathExists={}", spec(&request))),
        "Unit" => Some(format!("Unit={helper_unit}")),
        _ => None,
    });
    let service = render_template(
        UPDATE_SERVICE_TEMPLATE,
        &service_file,
        &block,
        &|key| match key {
            "OnFailure" => Some(format!("OnFailure={rescue_unit}")),
            "ExecStart" => Some(exec("--request")),
            "TimeoutStopSec" => Some(format!("TimeoutStopSec={stop}")),
            _ => common(key),
        },
    );
    let recover = render_template(
        UPDATE_RECOVER_TEMPLATE,
        &recover_file,
        &block,
        &|key| match key {
            "Before" => Some(format!("Before={name}.service {helper_unit}")),
            "ExecStart" => Some(exec("--recover")),
            "TimeoutStartSec" => Some(format!(
                "TimeoutStartSec={}min",
                RECOVER_START_TIMEOUT.as_secs() / 60
            )),
            "RequiredBy" => Some(format!("RequiredBy={name}.service")),
            _ => common(key),
        },
    );
    let rescue = render_template(
        UPDATE_RESCUE_TEMPLATE,
        &rescue_file,
        &block,
        &|key| match key {
            "ExecStart" => Some(exec("--recover --restart")),
            "TimeoutStartSec" => Some(format!("TimeoutStartSec={stop}")),
            "TimeoutStopSec" => Some(format!("TimeoutStopSec={stop}")),
            _ => common(key),
        },
    );
    Ok(HelperUnits {
        path,
        service,
        recover,
        rescue,
    })
}

/// Юниты `service install` (M8.10 §9.2.5) в порядке записи: `-rescue`, помощник, `-recover`,
/// путь-юнит и последним — юнит службы (помощник и `-rescue` — до юнита службы).
pub fn install_files(name: &str, unit: &str, helper: &HelperUnits) -> Vec<(PathBuf, String)> {
    let [path, service, recover, rescue] = update_unit_paths(name);
    vec![
        (rescue, helper.rescue.clone()),
        (service, helper.service.clone()),
        (recover, helper.recover.clone()),
        (path, helper.path.clone()),
        (unit_path(name), unit.to_string()),
    ]
}

/// Вывод `service install --print` (M8.10 §9.2.5): все пять юнитов — службы, путь-юнит,
/// помощник, `-recover`, `-rescue` — каждый под строкой `# --- <путь> ---`. Печатается без root и
/// без проверки пользователя (проверка юнитов на стенде, §14.3).
pub fn print_units(name: &str, unit: &str, helper: &HelperUnits) -> String {
    let [path, service, recover, rescue] = update_unit_paths(name);
    let mut out = String::new();
    for (p, text) in [
        (unit_path(name), unit),
        (path, helper.path.as_str()),
        (service, helper.service.as_str()),
        (recover, helper.recover.as_str()),
        (rescue, helper.rescue.as_str()),
    ] {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("# --- {} ---\n{text}", p.display()));
    }
    out
}

/// Идемпотентная запись юнитов (M8.10 §9.2.5): из `units` — только те, чей текст отличается от
/// нынешнего файла (`current` — его содержимое, файла нет — `None`); `bool` — нужен ли
/// `daemon-reload`: ни один не изменился — нет (доводка при загрузке не перезагружает systemd
/// внутри задания запуска службы).
pub fn plan_writes(
    units: &[(PathBuf, String)],
    current: &dyn Fn(&Path) -> Option<String>,
) -> (Vec<(PathBuf, String)>, bool) {
    let changed: Vec<(PathBuf, String)> = units
        .iter()
        .filter(|(p, text)| current(p).as_deref() != Some(text.as_str()))
        .cloned()
        .collect();
    let reload = !changed.is_empty();
    (changed, reload)
}

/// Шаг `service uninstall` (M8.10 §9.3, D30); выполняет `ops::uninstall`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UninstallStep {
    /// `systemctl disable --now <юнит>`, если файл юнита есть.
    DisableNow(String),
    /// Юнит занят ([`unit_busy`]: oneshot идёт — `activating`) — `systemctl stop` с печатью «идёт
    /// обновление сервера — жду его итога, до N мин» (N — его `TimeoutStopSec`): помощник по
    /// SIGTERM доводит задачу до итога. Состояние не узнать — отказ (юниты не удаляются).
    StopIfActive(String),
    /// Ждать, пока доводка не освободится ([`unit_busy`]: идёт или поставлен запуск), до
    /// [`recovery_wait_limit`], с печатью «идёт доводка обновления — жду её итога, до N мин» —
    /// без `stop`: остановка отменила бы поставленное задание доводки (`OnFailure` у `-rescue`,
    /// запуск службы у `-recover`), а идущую доводку прервала бы (Ruling F12). Состояние не узнать
    /// сразу — отказ; посреди ожидания — опрос продолжается.
    WaitInactive(String),
    /// `systemctl disable <юнит>`, если файл юнита есть: связь `RequiredBy` снимается до
    /// удаления файла.
    Disable(String),
    /// Удалить файлы юнитов (файла нет — не ошибка).
    Remove(Vec<PathBuf>),
    /// `systemctl daemon-reload`.
    DaemonReload,
}

/// Порядок `service uninstall` (M8.10 §9.3, D30): `disable --now <имя>-update.path` (запрос
/// больше не запустит помощника) → помощник работает — `stop` (ждёт его итога за
/// `TimeoutStopSec`) → ждать доводку `<имя>-update-rescue.service`: помощник, убитый по сроку,
/// запускает её через `OnFailure` **[решение исполнителя M8.10, Ruling F12: ожидание, не
/// `stop`]** → ждать доводку `<имя>-update-recover.service`: её запускает старт службы, если
/// осталась запись о намерении → ещё раз `disable --now` путь-юнита → `disable` `-recover` →
/// `disable --now` службы → удалить пять файлов юнитов (служба и четыре юнита помощника) →
/// `daemon-reload`.
///
/// Повтор выключения путь-юнита и ожидание `-recover` (Ruling контроллера, рецензия T6,
/// Important 1 и повторная рецензия, наблюдение 1): откат помощника и обе доводки (`-rescue`
/// и `-recover`) возвращают прежние юниты (`service install` прежним бинарником) — тот снова
/// включает и запускает путь-юнит, а заодно `-recover` и службу. Поэтому всё, что включает
/// `install`, выключается после всех ожиданий, последними шагами перед удалением файлов, —
/// после `uninstall` не остаётся ни одного юнита. Чистая функция — тест без systemd.
pub fn uninstall_steps(name: &str) -> Vec<UninstallStep> {
    let [path_unit, helper_unit, recover_unit, rescue_unit] = update_unit_names(name);
    let [path, service, recover, rescue] = update_unit_paths(name);
    vec![
        UninstallStep::DisableNow(path_unit.clone()),
        UninstallStep::StopIfActive(helper_unit),
        UninstallStep::WaitInactive(rescue_unit),
        UninstallStep::WaitInactive(recover_unit.clone()),
        UninstallStep::DisableNow(path_unit),
        UninstallStep::Disable(recover_unit),
        UninstallStep::DisableNow(format!("{name}.service")),
        UninstallStep::Remove(vec![unit_path(name), path, service, recover, rescue]),
        UninstallStep::DaemonReload,
    ]
}

/// Значение `key` в выводе `systemctl show` (строки `Ключ=значение`).
fn show_value<'a>(show: &'a str, key: &str) -> Option<&'a str> {
    show.lines()
        .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
}

/// Юнит занят по выводу `systemctl show -p ActiveState -p Job`: работает, запускается (oneshot
/// идёт — `activating`), останавливается или перезагружается, или у него стоит задание
/// (`Job=<номер>`: запуск по `OnFailure` поставлен, но ещё не начат) — `Some(true)`; `inactive` и
/// `failed` без задания — `Some(false)`. Нет `ActiveState` — `None`, состояние не известно:
/// `systemctl show` и для несуществующего юнита печатает `ActiveState=inactive`, так что пустой
/// вывод — сбой самого `systemctl`, а не «свободен».
pub fn unit_busy(show: &str) -> Option<bool> {
    let state = show_value(show, "ActiveState")?;
    Some(
        matches!(
            state,
            "active" | "activating" | "deactivating" | "reloading" | "refreshing"
        ) || show_value(show, "Job").is_some_and(|j| !j.is_empty() && j != "0"),
    )
}

/// Нужен `daemon-reload` по выводу `systemctl show -p NeedDaemonReload <юниты…>`: хоть у одного
/// `NeedDaemonReload=yes` — файл на диске новее загруженного в PID 1 (прошлый `install` записал
/// юниты и прервался до `daemon-reload`).
pub fn need_daemon_reload(show: &str) -> bool {
    show.lines().any(|l| l.trim() == "NeedDaemonReload=yes")
}

/// Предел ожидания доводки (`-rescue`, `-recover`) в `service uninstall` по выводу `systemctl
/// show -p TimeoutStartUSec -p TimeoutStopUSec` её юнита: запуск снимается по сроку запуска
/// сигналом и длится ещё до срока остановки, плюс минута; срок не разобран — как у `-rescue`
/// при наибольшем `start_timeout_s` (дольше `-recover` с его 70 мин).
pub fn recovery_wait_limit(show: &str) -> Duration {
    let fallback = update_stop_timeout(*crate::config::UpdateSection::START_TIMEOUT_S.end());
    let get = |key: &str| {
        show_value(show, key)
            .and_then(parse_timespan)
            .unwrap_or(fallback)
    };
    get("TimeoutStartUSec")
        .saturating_add(get("TimeoutStopUSec"))
        .saturating_add(Duration::from_secs(60))
}

/// Служба упала (§5.3 п. 6: сразу откат) по выводу `systemctl show -p ActiveState -p SubState`:
/// `failed`, перезапуск после сбоя (`auto-restart`, `Restart=on-failure`) или вышла
/// (`inactive`). Пустой вывод — не известно, не «упала».
pub fn unit_failed(show: &str) -> bool {
    matches!(show_value(show, "ActiveState"), Some("failed" | "inactive"))
        || show_value(show, "SubState") == Some("auto-restart")
}

/// Пользователь службы из `systemctl show -p User --value`: пусто или не имя — `None`
/// (повторный `service install` возьмёт пользователя по умолчанию).
pub fn unit_user(show: &str) -> Option<String> {
    let u = show.trim();
    let ok = !u.is_empty()
        && !u.starts_with('-')
        && u.len() <= 64
        && u.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    ok.then(|| u.to_string())
}

/// Значение `TimeoutStopUSec` (`systemctl show`): `1min 34s`, `90s`, `500ms`, `infinity`.
pub fn parse_timespan(s: &str) -> Option<Duration> {
    let s = s.trim();
    if s == "infinity" {
        return Some(Duration::MAX);
    }
    let mut total = Duration::ZERO;
    let mut any = false;
    for tok in s.split_whitespace() {
        let split = tok.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let (num, unit) = tok.split_at(split);
        let n: f64 = num.parse().ok()?;
        let mult = match unit {
            "us" | "usec" | "µs" => 1e-6,
            "ms" | "msec" => 1e-3,
            "s" | "sec" => 1.0,
            "m" | "min" => 60.0,
            "h" | "hr" => 3600.0,
            "d" => 86_400.0,
            "w" => 604_800.0,
            _ => return None,
        };
        total += Duration::from_secs_f64(n * mult);
        any = true;
    }
    any.then_some(total)
}

/// Код выхода `systemctl` → результат команды `service` **[решение исполнителя, fix round 1,
/// M-4]**. `systemctl` следует LSB: у `status` 3 — «служба не работает» (не ошибка: состояние
/// уже напечатано), 4 — нет такого юнита; у остальных действий 4 — недостаточно прав
/// (код 3 «нет прав»), 5 — юнит не установлен. Прочее — код 1 с кодом `systemctl` в тексте.
pub fn map_systemctl(args: &[&str], code: Option<i32>) -> Result<(), ServiceError> {
    let cmd = args.join(" ");
    let status = args.first() == Some(&"status");
    match code {
        Some(0) => Ok(()),
        Some(3) if status => Ok(()),
        Some(4) if status => Err(ServiceError::failed(format!(
            "служба не установлена (systemctl {cmd}: код 4)"
        ))),
        Some(4) => Err(ServiceError::denied(format!(
            "systemctl {cmd}: недостаточно прав — запустите через sudo"
        ))),
        Some(5) => Err(ServiceError::failed(format!(
            "служба не установлена (systemctl {cmd}: код 5)"
        ))),
        Some(c) => Err(ServiceError::failed(format!(
            "systemctl {cmd} завершился с кодом {c}"
        ))),
        None => Err(ServiceError::failed(format!(
            "systemctl {cmd} прерван сигналом"
        ))),
    }
}

/// Имя юнита своего процесса из `/proc/self/cgroup` (`0::/system.slice/<имя>.service`). Путь под
/// менеджером пользователя (`…/user@<uid>.service/…`) — не служба системы: ни сам менеджер, ни
/// юнит `systemctl --user` под ним (M8.10 §11, D18 г) — `None`.
pub fn unit_from_cgroup(cgroup: &str) -> Option<String> {
    cgroup.lines().find_map(|l| {
        let path = l.rsplit(':').next()?;
        if path
            .split('/')
            .any(|c| c.starts_with("user@") && c.ends_with(".service"))
        {
            return None;
        }
        let last = path.rsplit('/').next()?;
        last.ends_with(".service").then(|| last.to_string())
    })
}

/// `TimeoutStopUSec` собственного юнита; `None` — не юнит `.service`.
#[cfg(unix)]
pub(super) fn probe_own_timeout() -> Option<Result<Duration, String>> {
    let cg = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let unit = unit_from_cgroup(&cg)?;
    Some(probe_unit_timeout(&unit))
}

#[cfg(not(unix))]
pub(super) fn probe_own_timeout() -> Option<Result<Duration, String>> {
    None
}

/// `TimeoutStopUSec` юнита `unit` по `systemctl show` (с учётом drop-in).
#[cfg(unix)]
pub(super) fn probe_unit_timeout(unit: &str) -> Result<Duration, String> {
    let out = std::process::Command::new("systemctl")
        .args(["show", "-p", "TimeoutStopUSec", "--value", unit])
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    let v = String::from_utf8_lossy(&out.stdout);
    parse_timespan(&v).ok_or_else(|| format!("TimeoutStopUSec {unit}: «{}»", v.trim()))
}

#[cfg(not(unix))]
pub(super) fn probe_unit_timeout(unit: &str) -> Result<Duration, String> {
    Err(format!("{unit}: systemd — только Linux"))
}

#[cfg(unix)]
pub use ops::*;

/// Команды `service` на Linux.
#[cfg(unix)]
mod ops {
    use std::process::Command;

    use super::super::{ServiceError, validate_name};
    use super::*;

    /// Эффективный uid из `/proc/self/status`.
    fn euid() -> Option<u32> {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = s.lines().find(|l| l.starts_with("Uid:"))?;
        line.split_whitespace().nth(2)?.parse().ok()
    }

    fn require_root(what: &str) -> Result<(), ServiceError> {
        if euid() == Some(0) {
            Ok(())
        } else {
            Err(ServiceError::denied(format!(
                "{what} требует прав root: запустите через sudo"
            )))
        }
    }

    /// `systemctl <args>`; код выхода — по [`map_systemctl`]. У помощника обновления — в своей
    /// группе процессов ([`super::super::prepare_child`]).
    pub fn systemctl(args: &[&str]) -> Result<(), ServiceError> {
        let mut cmd = Command::new("systemctl");
        cmd.args(args);
        super::super::prepare_child(&mut cmd);
        let st = cmd
            .status()
            .map_err(|e| ServiceError::failed(format!("systemctl: {e}")))?;
        map_systemctl(args, st.code())
    }

    /// Пишет юнит `path` атомарно (временный файл рядом и `rename`).
    fn write_unit(path: &Path, text: &str) -> Result<(), ServiceError> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text)
            .and_then(|()| std::fs::rename(&tmp, path))
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    ServiceError::denied(format!("{}: {e}; запустите через sudo", path.display()))
                } else {
                    ServiceError::failed(format!("{}: {e}", path.display()))
                }
            })
    }

    /// Вывод `systemctl show -p <свойства> <юниты…>`; `systemctl` не ответил — пусто.
    fn show(units: &[&str], props: &[&str]) -> String {
        let mut cmd = Command::new("systemctl");
        cmd.arg("show");
        for p in props {
            cmd.args(["-p", p]);
        }
        cmd.args(units);
        super::super::prepare_child(&mut cmd);
        cmd.output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }

    /// Юнит включён (`systemctl is-enabled` печатает `enabled`).
    fn is_enabled(unit: &str) -> bool {
        let mut cmd = Command::new("systemctl");
        cmd.args(["is-enabled", unit]);
        super::super::prepare_child(&mut cmd);
        cmd.output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "enabled")
    }

    /// Файл юнита `unit` есть в [`UNIT_DIR`].
    fn unit_file(unit: &str) -> bool {
        Path::new(UNIT_DIR).join(unit).is_file()
    }

    /// Минуты срока `d` с округлением вверх (печать «до N мин»).
    fn minutes(d: Duration) -> u64 {
        d.as_secs().div_ceil(60)
    }

    /// Период опроса доводки `-rescue` и `-recover` (`UninstallStep::WaitInactive`) в
    /// `service uninstall`.
    const WAIT_POLL: Duration = Duration::from_secs(2);

    /// Записать юниты `files` ([`install_files`]: помощник и `-rescue` — до юнита службы) — только
    /// изменённые ([`plan_writes`]); включить службу, `-recover` (`RequiredBy=<имя>.service`) и
    /// путь-юнит — `enable --no-reload` только тех, что ещё не включены; `daemon-reload` — только
    /// если что-то записано или включено либо PID 1 держит устаревшие юниты
    /// ([`need_daemon_reload`]: прошлый `install` прервался до `daemon-reload`); затем запустить
    /// путь-юнит (вместе с `enable` — то же, что `enable --now`). Повторный `install` без
    /// изменений systemd не перезагружает (M8.10 §9.2.5: доводка при загрузке идёт внутри задания
    /// запуска службы) **[решение исполнителя M8.10: `systemctl enable` без `--no-reload` сам
    /// делает `daemon-reload`]**. Пользователь должен существовать.
    pub fn install(
        name: &str,
        files: &[(PathBuf, String)],
        user: &str,
    ) -> Result<(), ServiceError> {
        validate_name(name)?;
        require_root("установка службы")?;
        let known = Command::new("id")
            .args(["-u", user])
            .output()
            .is_ok_and(|o| o.status.success());
        if !known {
            return Err(ServiceError::usage(format!(
                "пользователь «{user}» не найден: создайте его (useradd --system …) или укажите --user"
            )));
        }
        let (writes, mut reload) = plan_writes(files, &|p| std::fs::read_to_string(p).ok());
        for (path, text) in &writes {
            write_unit(path, text)?;
        }
        let service_unit = format!("{name}.service");
        let [path_unit, helper_unit, recover_unit, rescue_unit] = update_unit_names(name);
        for unit in [&service_unit, &recover_unit, &path_unit] {
            if !is_enabled(unit) {
                systemctl(&["enable", "--no-reload", unit])?;
                reload = true;
            }
        }
        let all = [
            service_unit.as_str(),
            &path_unit,
            &helper_unit,
            &recover_unit,
            &rescue_unit,
        ];
        // записали или включили — перезагрузка и так нужна, спрашивать PID 1 незачем
        reload = reload || need_daemon_reload(&show(&all, &["NeedDaemonReload"]));
        if reload {
            systemctl(&["daemon-reload"])?;
        }
        systemctl(&["start", &path_unit])?;
        for (path, _) in &writes {
            println!("юнит записан: {}", path.display());
        }
        if !reload {
            println!("юниты не изменились — daemon-reload не нужен");
        }
        let helper: Vec<String> = update_unit_paths(name)
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        println!("помощник обновления: {}", helper.join(", "));
        println!(
            "служба включена; запуск: sudo systemctl start {name} (или zam-server service start)"
        );
        Ok(())
    }

    /// `service uninstall` по шагам [`uninstall_steps`] (M8.10 §9.3): путь-юнит; помощник
    /// работает — остановка с ожиданием его итога; доводки `-rescue` и `-recover` идут или
    /// поставлены — ожидание их итога (без `stop`); путь-юнит ещё раз; `-recover`; служба; пять
    /// файлов юнитов; `daemon-reload`.
    pub fn uninstall(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        require_root("удаление службы")?;
        let path = unit_path(name);
        if !path.is_file() {
            return Err(ServiceError::failed(format!(
                "служба не установлена: нет {}",
                path.display()
            )));
        }
        for step in uninstall_steps(name) {
            match step {
                UninstallStep::DisableNow(unit) => {
                    if unit_file(&unit) {
                        systemctl(&["disable", "--now", &unit])?;
                    }
                }
                UninstallStep::StopIfActive(unit) => {
                    let state = show(&[&unit], &["ActiveState", "Job", "TimeoutStopUSec"]);
                    match unit_busy(&state) {
                        None => return Err(state_unknown(&unit)),
                        Some(false) => {}
                        Some(true) => {
                            let bound = show_value(&state, "TimeoutStopUSec")
                                .and_then(parse_timespan)
                                .map(|d| format!(", до {} мин", minutes(d)))
                                .unwrap_or_default();
                            println!("идёт обновление сервера — жду его итога{bound}");
                            systemctl(&["stop", &unit])?;
                        }
                    }
                }
                UninstallStep::WaitInactive(unit) => wait_inactive(&unit)?,
                UninstallStep::Disable(unit) => {
                    if unit_file(&unit) {
                        systemctl(&["disable", &unit])?;
                    }
                }
                UninstallStep::Remove(paths) => {
                    for p in &paths {
                        match std::fs::remove_file(p) {
                            Ok(()) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                            Err(e) => {
                                return Err(ServiceError::failed(format!("{}: {e}", p.display())));
                            }
                        }
                    }
                }
                UninstallStep::DaemonReload => systemctl(&["daemon-reload"])?,
            }
        }
        println!("служба удалена: {}", path.display());
        Ok(())
    }

    /// Состояние юнита `unit` не узнать (`systemctl show` не ответил): `uninstall` прерывается,
    /// юниты не удаляются.
    fn state_unknown(unit: &str) -> ServiceError {
        ServiceError::failed(format!(
            "состояние {unit} не определено (systemctl show не ответил): юниты не удалены — \
             повторите service uninstall"
        ))
    }

    /// Ждать, пока доводка `unit` не освободится ([`unit_busy`]), до [`recovery_wait_limit`]
    /// (Ruling F12: без `stop`). Состояние не узнать сразу — отказ; посреди ожидания —
    /// «неизвестно», опрос продолжается. Не дождались — отказ: юниты не удаляются, пока доводка
    /// идёт.
    fn wait_inactive(unit: &str) -> Result<(), ServiceError> {
        let props = ["ActiveState", "Job", "TimeoutStartUSec", "TimeoutStopUSec"];
        let state = show(&[unit], &props);
        match unit_busy(&state) {
            None => return Err(state_unknown(unit)),
            Some(false) => return Ok(()),
            Some(true) => {}
        }
        let limit = recovery_wait_limit(&state);
        println!(
            "идёт доводка обновления — жду её итога, до {} мин",
            minutes(limit)
        );
        let started = std::time::Instant::now();
        while started.elapsed() < limit {
            std::thread::sleep(WAIT_POLL);
            if unit_busy(&show(&[unit], &props[..2])) == Some(false) {
                return Ok(());
            }
        }
        Err(ServiceError::failed(format!(
            "доводка обновления {unit} не завершилась за {} мин: юниты не удалены; ход — \
             journalctl -u {unit}",
            minutes(limit)
        )))
    }

    /// Пользователь службы `name` (`systemctl show -p User --value`); нет — `None`.
    pub fn service_user(name: &str) -> Option<String> {
        let mut cmd = Command::new("systemctl");
        cmd.args(["show", "-p", "User", "--value", &format!("{name}.service")]);
        super::super::prepare_child(&mut cmd);
        let out = cmd.output().ok()?;
        unit_user(&String::from_utf8_lossy(&out.stdout))
    }

    /// Служба `name` упала ([`unit_failed`]); `systemctl` не ответил — нет.
    pub fn service_failed(name: &str) -> bool {
        let mut cmd = Command::new("systemctl");
        cmd.args([
            "show",
            "-p",
            "ActiveState",
            "-p",
            "SubState",
            &format!("{name}.service"),
        ]);
        super::super::prepare_child(&mut cmd);
        cmd.output()
            .is_ok_and(|o| unit_failed(&String::from_utf8_lossy(&o.stdout)))
    }

    pub fn start(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        systemctl(&["start", &format!("{name}.service")])
    }

    pub fn stop(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        systemctl(&["stop", &format!("{name}.service")])
    }

    pub fn status(name: &str) -> Result<(), ServiceError> {
        validate_name(name)?;
        systemctl(&["status", "--no-pager", &format!("{name}.service")])
    }
}

#[cfg(test)]
mod tests;
