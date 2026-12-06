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
pub const TEMPLATE: &str = include_str!("../../../../deploy/systemd/zam-server.service");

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
    include_str!("../../../../deploy/systemd/zam-server-update.path");
/// Шаблон помощника обновления (`deploy/systemd/zam-server-update.service`, M8.9 §5.1; песочница —
/// M8.10 §9.1).
pub const UPDATE_SERVICE_TEMPLATE: &str =
    include_str!("../../../../deploy/systemd/zam-server-update.service");
/// Шаблон доводки перед запуском службы (`deploy/systemd/zam-server-update-recover.service`,
/// M8.10 §9.2.5).
pub const UPDATE_RECOVER_TEMPLATE: &str =
    include_str!("../../../../deploy/systemd/zam-server-update-recover.service");
/// Шаблон доводки после гибели помощника (`deploy/systemd/zam-server-update-rescue.service`,
/// M8.10 §9.2.5).
pub const UPDATE_RESCUE_TEMPLATE: &str =
    include_str!("../../../../deploy/systemd/zam-server-update-rescue.service");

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
    /// Ждать, пока юнит не освободится ([`unit_busy`]: идёт или поставлен запуск), до
    /// [`rescue_wait_limit`], с печатью «идёт доводка обновления — жду её итога, до N мин» — без
    /// `stop`: остановка отменила бы поставленное `OnFailure` задание доводки, а идущую доводку
    /// прервала бы (Ruling F12). Состояние не узнать сразу — отказ; посреди ожидания — опрос
    /// продолжается.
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
/// `stop`]** → ещё раз `disable --now` путь-юнита → `disable` `-recover` → `disable --now`
/// службы → удалить пять файлов юнитов (служба и четыре юнита помощника) → `daemon-reload`.
///
/// Повтор выключения путь-юнита (Ruling контроллера, рецензия T6, Important 1): откат помощника
/// и доводка `-rescue` возвращают прежние юниты (`service install` прежним бинарником) — тот
/// снова включает и запускает путь-юнит, а заодно `-recover` и службу; всё, что включает
/// `install`, выключается после ожидания — после `uninstall` не остаётся ни одного юнита.
/// Чистая функция — тест без systemd.
pub fn uninstall_steps(name: &str) -> Vec<UninstallStep> {
    let [path_unit, helper_unit, recover_unit, rescue_unit] = update_unit_names(name);
    let [path, service, recover, rescue] = update_unit_paths(name);
    vec![
        UninstallStep::DisableNow(path_unit.clone()),
        UninstallStep::StopIfActive(helper_unit),
        UninstallStep::WaitInactive(rescue_unit),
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

/// Предел ожидания доводки `-rescue` в `service uninstall` по выводу `systemctl show -p
/// TimeoutStartUSec -p TimeoutStopUSec` её юнита: запуск снимается по сроку запуска сигналом и
/// длится ещё до срока остановки, плюс минута; срок не разобран — как у юнита при наибольшем
/// `start_timeout_s`.
pub fn rescue_wait_limit(show: &str) -> Duration {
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

    /// Период опроса доводки `-rescue` в `service uninstall`.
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
    /// работает — остановка с ожиданием его итога; доводка `-rescue` идёт или поставлена —
    /// ожидание её итога (без `stop`); путь-юнит ещё раз; `-recover`; служба; пять файлов
    /// юнитов; `daemon-reload`.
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

    /// Ждать, пока доводка `unit` не освободится ([`unit_busy`]), до [`rescue_wait_limit`] (Ruling
    /// F12: без `stop`). Состояние не узнать сразу — отказ; посреди ожидания — «неизвестно», опрос
    /// продолжается. Не дождались — отказ: юниты не удаляются, пока доводка идёт.
    fn wait_inactive(unit: &str) -> Result<(), ServiceError> {
        let props = ["ActiveState", "Job", "TimeoutStartUSec", "TimeoutStopUSec"];
        let state = show(&[unit], &props);
        match unit_busy(&state) {
            None => return Err(state_unknown(unit)),
            Some(false) => return Ok(()),
            Some(true) => {}
        }
        let limit = rescue_wait_limit(&state);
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
mod tests {
    use super::*;

    fn params(user: Option<&str>, rw: &str) -> UnitParams {
        UnitParams {
            exe: PathBuf::from("/opt/zeroaimemory/zam-server"),
            config: PathBuf::from("/etc/zeroaimemory/config.toml"),
            user: user.map(String::from),
            rw_paths: vec![PathBuf::from(rw)],
            rw_optional: Vec::new(),
            timeout: Duration::from_secs(94),
        }
    }

    /// M8.10 §10.2: exe юнита службы читается из `ExecStart=… serve` обратно (кавычки, `$$`,
    /// `%%`); юнит помощника (`update apply`) — не служба.
    #[test]
    fn exec_start_serve_round_trip() {
        for exe in [
            "/opt/zeroaimemory/zam-server",
            "/opt/zam 1$/100%/zam-server",
        ] {
            let mut p = params(None, "/var/lib/zeroaimemory");
            p.exe = PathBuf::from(exe);
            p.config = PathBuf::from(format!("{exe} \"конфиг\".toml"));
            let unit = render_unit(&p).unwrap();
            assert_eq!(exec_start_serve(&unit).as_deref(), Some(exe), "{unit}");
            // рецензия T4, Minor 10: `doctor` берёт `--config` службы
            assert_eq!(exec_start_config(&unit), Some(p.config.clone()), "{unit}");
        }
        let helper = "[Service]\nExecStart=/opt/z/zam-server update apply --config /c\n";
        assert_eq!(exec_start_serve(helper), None);
        assert_eq!(exec_start_serve("[Unit]\n"), None);
    }

    /// Шаблон комплекта согласован с формулой R4 и остановкой по SIGTERM.
    #[test]
    fn template_matches_formula() {
        let def = crate::config::ServerConfig::default();
        let t = super::super::stop_timeout(def.qdrant.shutdown_flush_wait_ms).as_secs();
        assert!(
            TEMPLATE.lines().any(|l| l == format!("TimeoutStopSec={t}")),
            "{TEMPLATE}"
        );
        assert!(TEMPLATE.lines().any(|l| l == "KillSignal=SIGTERM"));
        assert!(TEMPLATE.lines().any(|l| l == "Restart=on-failure"));
    }

    #[test]
    fn render_substitutes_fields() {
        let u = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
        for want in [
            "User=zam",
            "Group=zam",
            "WorkingDirectory=/opt/zeroaimemory",
            "ExecStart=/opt/zeroaimemory/zam-server serve --config /etc/zeroaimemory/config.toml",
            "TimeoutStopSec=94",
            "KillSignal=SIGTERM",
            "ReadWritePaths=/var/lib/zeroaimemory",
            "ProtectHome=true",
        ] {
            assert!(u.lines().any(|l| l == want), "{want}\n{u}");
        }
        // свой пользователь — без Group (основная группа), данные в /home — read-only
        let u = render_unit(&params(Some("alice"), "/home/alice/zam")).unwrap();
        assert!(u.lines().any(|l| l == "User=alice"), "{u}");
        assert!(!u.lines().any(|l| l.starts_with("Group=")), "{u}");
        assert!(u.lines().any(|l| l == "ProtectHome=read-only"), "{u}");
        assert!(render_unit(&params(Some("a b"), "/x")).is_err());
        assert!(render_unit(&params(Some("a\nExecStartPre=/bin/x"), "/x")).is_err());
    }

    #[test]
    fn render_quotes_paths() {
        let mut p = params(None, "/srv/zam data");
        p.config = PathBuf::from("/etc/zam 100%/config.toml");
        let u = render_unit(&p).unwrap();
        assert!(
            u.lines().any(|l| l
                == "ExecStart=/opt/zeroaimemory/zam-server serve --config \"/etc/zam 100%%/config.toml\""),
            "{u}"
        );
        assert!(
            u.lines().any(|l| l == "ReadWritePaths=\"/srv/zam data\""),
            "{u}"
        );
        p.config = PathBuf::from("/etc/x\n/config.toml");
        assert!(render_unit(&p).is_err());
    }

    /// I-4: `WorkingDirectory` без кавычек (`%` → `%%`), `ExecStart` — `$` → `$$`, пути с
    /// пробелом — в кавычках; exe в `/home` — `ProtectHome=read-only` (M-1).
    #[test]
    fn render_escapes_specifiers_and_dollar() {
        let mut p = params(None, "/var/lib/zam 50%");
        p.exe = PathBuf::from("/opt/zam $x 10%/zam-server");
        p.config = PathBuf::from("/etc/zam/$HOME.toml");
        let u = render_unit(&p).unwrap();
        assert!(
            u.lines().any(|l| l == "WorkingDirectory=/opt/zam $x 10%%"),
            "{u}"
        );
        assert!(
            u.lines().any(|l| l
                == "ExecStart=\"/opt/zam $$x 10%%/zam-server\" serve --config /etc/zam/$$HOME.toml"),
            "{u}"
        );
        assert!(
            u.lines()
                .any(|l| l == "ReadWritePaths=\"/var/lib/zam 50%%\""),
            "{u}"
        );
        assert!(u.lines().any(|l| l == "ProtectHome=true"), "{u}");
        // exe, конфиг или рабочий каталог в /home — read-only
        for (exe, cfg) in [
            ("/home/a/zam/zam-server", "/etc/zam.toml"),
            ("/opt/zam/zam-server", "/root/zam.toml"),
        ] {
            let mut p = params(None, "/var/lib/zeroaimemory");
            p.exe = PathBuf::from(exe);
            p.config = PathBuf::from(cfg);
            let u = render_unit(&p).unwrap();
            assert!(u.lines().any(|l| l == "ProtectHome=read-only"), "{u}");
        }
        // M-5: пользователь не может начинаться с «-»
        assert!(render_unit(&params(Some("-x"), "/x")).is_err());
    }

    /// Параметры помощника по умолчанию комплекта, служба `zam-x`.
    fn helper(systemd: Option<u32>) -> HelperParams<'static> {
        HelperParams {
            name: "zam-x",
            exe: Path::new("/opt/zeroaimemory/zam-server"),
            config: Path::new("/etc/zeroaimemory/config.toml"),
            install_dir: Path::new("/opt/zeroaimemory"),
            data_dir: Path::new("/var/lib/zeroaimemory"),
            key_dir: None,
            start_timeout_s: 900,
            systemd,
        }
    }

    /// Блок песочницы M8.10 §9.1 при путях по умолчанию и systemd 257 — дословно, по порядку.
    const SANDBOX_257: &[&str] = &[
        "UMask=0022",
        "NoNewPrivileges=yes",
        "ProtectSystem=strict",
        "ReadWritePaths=/opt/zeroaimemory /var/lib/zeroaimemory /etc/systemd/system",
        "ProtectHome=yes",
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
        "CapabilityBoundingSet=CAP_SETUID CAP_SETGID CAP_KILL CAP_CHOWN CAP_DAC_OVERRIDE \
         CAP_DAC_READ_SEARCH CAP_FOWNER",
    ];

    /// Строка юнита `unit` с ключом `key` (первая).
    fn line_of<'a>(unit: &'a str, key: &str) -> Option<&'a str> {
        unit.lines().find(|l| l.split('=').next() == Some(key))
    }

    /// M8.9 §5.1: юниты помощника обновления — имена от имени службы, запрос в каталоге данных,
    /// `update apply … --request`, oneshot на 3 ч, на откат при остановке — `start_timeout_s` +
    /// откат баз 60 мин + 5 мин (M8.9 T11, раунд правок 1; SIGTERM — только помощнику);
    /// экранирование — как у юнита службы.
    #[test]
    fn update_units_render() {
        let u = render_update_units(&helper(Some(257))).unwrap();
        for want in [
            "PathExists=/var/lib/zeroaimemory/update/request.json",
            "Unit=zam-x-update.service",
            "WantedBy=paths.target",
        ] {
            assert!(u.path.lines().any(|l| l == want), "{want}\n{}", u.path);
        }
        for want in [
            "Type=oneshot",
            "WorkingDirectory=/opt/zeroaimemory",
            "ExecStart=/opt/zeroaimemory/zam-server update apply --config \
             /etc/zeroaimemory/config.toml --service zam-x --request",
            "TimeoutStartSec=3h",
            // сигнал посреди замены: время на откат (ожидание /health прежней версии до
            // start_timeout_s, откат баз до 60 мин и 5 мин запаса), SIGTERM — только помощнику
            "TimeoutStopSec=4800",
            "KillMode=mixed",
        ] {
            assert!(
                u.service.lines().any(|l| l == want),
                "{want}\n{}",
                u.service
            );
        }
        // шапка шаблона в готовый юнит не попадает
        assert!(
            u.path.starts_with("# Создан `zam-server service install`"),
            "{}",
            u.path
        );
        assert!(!u.service.contains("Шаблон помощника"), "{}", u.service);
        // одно место имён (рецензия T6, Minor 5): пути, подстановки, install и uninstall
        assert_eq!(
            update_unit_names("zam-x"),
            [
                "zam-x-update.path",
                "zam-x-update.service",
                "zam-x-update-recover.service",
                "zam-x-update-rescue.service",
            ]
        );
        assert_eq!(
            line_of(&u.service, "OnFailure"),
            Some("OnFailure=zam-x-update-rescue.service")
        );
        assert_eq!(
            update_unit_paths("zam-x"),
            [
                PathBuf::from("/etc/systemd/system/zam-x-update.path"),
                PathBuf::from("/etc/systemd/system/zam-x-update.service"),
                PathBuf::from("/etc/systemd/system/zam-x-update-recover.service"),
                PathBuf::from("/etc/systemd/system/zam-x-update-rescue.service"),
            ]
        );
        // имя путь-юнита — то, что проверяет режим запуска сервера (кнопка «Обновить»)
        assert_eq!(
            update_unit_paths("zam-x")[0],
            crate::update::job::helper_path_unit("zam-x")
        );
        // пробелы, `%` и `$` — как в юните службы
        let p = HelperParams {
            name: "zam",
            exe: Path::new("/opt/zam $x/zam-server"),
            config: Path::new("/etc/zam 100%/config.toml"),
            install_dir: Path::new("/opt/zam $x"),
            data_dir: Path::new("/srv/zam 50%"),
            ..helper(Some(257))
        };
        let u = render_update_units(&p).unwrap();
        assert!(
            u.path
                .lines()
                .any(|l| l == "PathExists=/srv/zam 50%%/update/request.json"),
            "{}",
            u.path
        );
        assert!(
            u.service.lines().any(|l| l
                == "ExecStart=\"/opt/zam $$x/zam-server\" update apply --config \
                    \"/etc/zam 100%%/config.toml\" --service zam --request"),
            "{}",
            u.service
        );
        assert!(
            u.service
                .lines()
                .any(|l| l == "WorkingDirectory=/opt/zam $x"),
            "{}",
            u.service
        );
        // перевод строки в пути и недопустимое имя службы — отказ
        for bad in [
            HelperParams {
                data_dir: Path::new("/var/lib/x\nExecStartPre=/bin/sh"),
                ..helper(None)
            },
            HelperParams {
                install_dir: Path::new("/opt/x\nExecStartPre=/bin/sh"),
                ..helper(None)
            },
            HelperParams {
                key_dir: Some(Path::new("/etc/k\nExecStartPre=/bin/sh")),
                ..helper(None)
            },
            HelperParams {
                name: "zam x",
                ..helper(None)
            },
        ] {
            assert!(render_update_units(&bad).is_err(), "{bad:?}");
        }
        // срок остановки — по `start_timeout_s`: долгий запуск — дольше ждать при откате
        let long = render_update_units(&HelperParams {
            start_timeout_s: 7200,
            ..helper(None)
        })
        .unwrap();
        assert!(
            long.service.lines().any(|l| l == "TimeoutStopSec=11100"),
            "{}",
            long.service
        );
        assert_eq!(update_stop_timeout(60), Duration::from_secs(3960));
        // умолчание `start_timeout_s` (15 мин) — 80 мин
        let def = crate::config::ServerConfig::default()
            .update
            .start_timeout_s;
        assert_eq!(def, 900);
        assert_eq!(update_stop_timeout(def), Duration::from_secs(80 * 60));
        assert_eq!(update_stop_timeout(901), Duration::from_secs(4801));
        // шаблоны комплекта — с тем же сроком и видом, что в спецификации (ручная установка без
        // `service install` — 80 мин = 4800 с при умолчании `start_timeout_s`)
        assert!(
            UPDATE_SERVICE_TEMPLATE
                .lines()
                .any(|l| l == "TimeoutStartSec=3h")
        );
        assert!(
            UPDATE_SERVICE_TEMPLATE
                .lines()
                .any(|l| l == "TimeoutStopSec=4800")
        );
        assert!(
            UPDATE_PATH_TEMPLATE
                .lines()
                .any(|l| l == "WantedBy=paths.target")
        );
    }

    /// M8.10 §9.1: блок песочницы — каждая строка спецификации, по порядку и один раз, у
    /// помощника, `-recover` и `-rescue` одинаковый; запрещённого (`PrivateUsers`, `ProcSubset`,
    /// `~@privileged`, `PrivateNetwork`, `ProtectSystem=full`) нет; у помощника ещё `OnFailure` и
    /// `RequiresMountsFor`; каталог ключа вне данных — с `-`; путь-юнит без песочницы.
    #[test]
    fn update_units_sandbox_block() {
        let p = helper(Some(257));
        assert_eq!(sandbox_block(&p), SANDBOX_257);
        let u = render_update_units(&p).unwrap();
        for (what, text) in [
            ("помощник", &u.service),
            ("-recover", &u.recover),
            ("-rescue", &u.rescue),
        ] {
            let lines: Vec<&str> = text.lines().collect();
            let at = lines
                .iter()
                .position(|l| *l == SANDBOX_257[0])
                .unwrap_or_else(|| panic!("{what}: нет блока\n{text}"));
            assert_eq!(
                lines.get(at..at + SANDBOX_257.len()),
                Some(SANDBOX_257),
                "{what}\n{text}"
            );
            for l in SANDBOX_257 {
                assert_eq!(
                    lines.iter().filter(|x| *x == l).count(),
                    1,
                    "{what}: {l}\n{text}"
                );
            }
            for bad in [
                "PrivateUsers",
                "ProcSubset",
                "~@privileged",
                "~@setuid",
                "PrivateNetwork",
                "IPAddressDeny",
                "ProtectSystem=full",
            ] {
                assert!(!text.contains(bad), "{what}: {bad}\n{text}");
            }
        }
        assert!(
            u.service
                .lines()
                .any(|l| l == "OnFailure=zam-x-update-rescue.service"),
            "{}",
            u.service
        );
        assert!(
            u.service
                .lines()
                .any(|l| l == "RequiresMountsFor=/opt/zeroaimemory /var/lib/zeroaimemory"),
            "{}",
            u.service
        );
        assert!(!u.recover.contains("OnFailure=") && !u.rescue.contains("OnFailure="));
        assert!(!u.path.contains("ProtectSystem"), "{}", u.path);
        let p = HelperParams {
            key_dir: Some(Path::new("/etc/zeroaimemory/keys")),
            ..helper(Some(257))
        };
        assert_eq!(
            sandbox_block(&p)[3],
            "ReadWritePaths=/opt/zeroaimemory /var/lib/zeroaimemory -/etc/zeroaimemory/keys \
             /etc/systemd/system"
        );
    }

    /// M8.10 §9.1: пути записи и монтирования помощника — через `quote` (пробелы — в кавычках,
    /// `%` → `%%`), необязательный каталог ключа — `-` внутри слова; условие доводки и
    /// `ExecStart` — тем же экранированием, что у юнита службы.
    #[test]
    fn update_units_rw_paths_quoted() {
        let p = HelperParams {
            name: "zam",
            exe: Path::new("/opt/zam 10%/zam-server"),
            config: Path::new("/etc/zam/config.toml"),
            install_dir: Path::new("/opt/zam 10%"),
            data_dir: Path::new("/srv/zam data"),
            key_dir: Some(Path::new("/etc/zam keys")),
            ..helper(Some(257))
        };
        let want = "ReadWritePaths=\"/opt/zam 10%%\" \"/srv/zam data\" \"-/etc/zam keys\" \
                    /etc/systemd/system";
        assert!(sandbox_block(&p).iter().any(|l| l == want));
        let u = render_update_units(&p).unwrap();
        for (what, text) in [
            ("помощник", &u.service),
            ("-recover", &u.recover),
            ("-rescue", &u.rescue),
        ] {
            assert!(text.lines().any(|l| l == want), "{what}\n{text}");
            assert!(
                text.lines()
                    .any(|l| l == "RequiresMountsFor=\"/opt/zam 10%%\" \"/srv/zam data\""),
                "{what}\n{text}"
            );
        }
        for text in [&u.recover, &u.rescue] {
            assert_eq!(
                line_of(text, "ConditionPathExists"),
                Some("ConditionPathExists=/opt/zam 10%%/.update/pending.json"),
                "{text}"
            );
        }
        assert_eq!(
            line_of(&u.recover, "ExecStart"),
            Some(
                "ExecStart=\"/opt/zam 10%%/zam-server\" update apply --config \
                 /etc/zam/config.toml --service zam --recover"
            )
        );
        assert_eq!(
            line_of(&u.recover, "WorkingDirectory"),
            Some("WorkingDirectory=/opt/zam 10%%")
        );
    }

    /// M8.10 §9.1: любой путь помощника в `/home`, `/root` или `/run/user` — `ProtectHome=
    /// read-only` (иначе он скрыт и помощник не запустится), у всех трёх юнитов; иначе — `yes`.
    #[test]
    fn update_units_protect_home_read_only() {
        let cases: [(&str, &str, &str, Option<&str>); 5] = [
            ("/home/a/zam", "/etc/zam.toml", "/var/lib/zam", None),
            ("/opt/zam", "/root/zam.toml", "/var/lib/zam", None),
            ("/opt/zam", "/etc/zam.toml", "/home/zam/data", None),
            (
                "/opt/zam",
                "/etc/zam.toml",
                "/var/lib/zam",
                Some("/run/user/0/keys"),
            ),
            ("/root", "/etc/zam.toml", "/var/lib/zam", None),
        ];
        for (inst, config, data, key) in cases {
            let exe = PathBuf::from(format!("{inst}/zam-server"));
            let p = HelperParams {
                exe: &exe,
                config: Path::new(config),
                install_dir: Path::new(inst),
                data_dir: Path::new(data),
                key_dir: key.map(Path::new),
                ..helper(Some(257))
            };
            let u = render_update_units(&p).unwrap();
            for text in [&u.service, &u.recover, &u.rescue] {
                assert_eq!(
                    line_of(text, "ProtectHome"),
                    Some("ProtectHome=read-only"),
                    "{inst} {config} {data} {key:?}\n{text}"
                );
            }
        }
        // `/homework` — не `/home`
        let p = HelperParams {
            data_dir: Path::new("/homework/zam"),
            ..helper(Some(257))
        };
        assert!(sandbox_block(&p).iter().any(|l| l == "ProtectHome=yes"));
    }

    /// M8.10 §9.1: `CAP_SYS_ADMIN` — только при systemd < 256 и при неразобранной версии; прочие
    /// права — всегда.
    #[test]
    fn cap_sys_admin_by_systemd_version() {
        for (version, admin) in [
            (Some(219), true),
            (Some(255), true),
            (None, true),
            (Some(256), false),
            (Some(257), false),
        ] {
            let block = sandbox_block(&helper(version));
            let caps = block
                .iter()
                .find_map(|l| l.strip_prefix("CapabilityBoundingSet="))
                .expect("CapabilityBoundingSet");
            let caps: Vec<&str> = caps.split_whitespace().collect();
            assert_eq!(
                caps.contains(&"CAP_SYS_ADMIN"),
                admin,
                "{version:?}: {caps:?}"
            );
            for c in [
                "CAP_SETUID",
                "CAP_SETGID",
                "CAP_KILL",
                "CAP_CHOWN",
                "CAP_DAC_OVERRIDE",
                "CAP_DAC_READ_SEARCH",
                "CAP_FOWNER",
            ] {
                assert!(caps.contains(&c), "{version:?}: {c}");
            }
            // у всех трёх юнитов — тот же набор
            let u = render_update_units(&helper(version)).unwrap();
            for text in [&u.service, &u.recover, &u.rescue] {
                assert_eq!(text.contains("CAP_SYS_ADMIN"), admin, "{version:?}\n{text}");
            }
        }
    }

    /// M8.10 §9.1: версия systemd — из первой строки `systemctl --version`; не разобрана — `None`.
    #[test]
    fn parse_systemd_version_first_line() {
        for (line, want) in [
            ("systemd 257 (257.4-1)", Some(257)),
            ("systemd 255 (255.4-1ubuntu8.6)", Some(255)),
            ("systemd 252 (252.33-1~deb12u1)", Some(252)),
            ("systemd 239 (239-58.el8)", Some(239)),
            ("  systemd 256\n", Some(256)),
            ("systemd 258~rc1", Some(258)),
            ("", None),
            ("systemd", None),
            ("systemd x (y)", None),
            ("libsystemd 257", None),
            (
                "System has not been booted with systemd as init system",
                None,
            ),
        ] {
            assert_eq!(parse_systemd_version(line), want, "{line:?}");
        }
    }

    /// Тело юнита без шапки комментариев.
    fn body(text: &str) -> Vec<&str> {
        text.lines().skip_while(|l| l.starts_with('#')).collect()
    }

    /// M8.10 §9.2.5: файлы комплекта `deploy/systemd/*` — рендер путей по умолчанию (служба
    /// `zam-server`, `/opt/zeroaimemory`, `/etc/zeroaimemory/config.toml`,
    /// `/var/lib/zeroaimemory`, `start_timeout_s` 900; версия systemd не известна — с
    /// `CAP_SYS_ADMIN`, годится любой systemd) **[решение исполнителя M8.10]**; каждый юнит
    /// каталога сверён с рендером, других юнитов в нём нет. Сверяются только файлы юнитов (по
    /// типу systemd в расширении): посторонние файлы рабочей копии (`.orig`, резервные копии
    /// редактора) тест не роняют (рецензия T6, Minor 4).
    #[test]
    fn templates_match_render() {
        let u = render_update_units(&HelperParams {
            name: "zam-server",
            ..helper(None)
        })
        .unwrap();
        let [path_file, service_file, recover_file, rescue_file] =
            update_unit_names(super::super::DEFAULT_NAME);
        let unit = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
        let checked = [
            (path_file, UPDATE_PATH_TEMPLATE, &u.path),
            (service_file, UPDATE_SERVICE_TEMPLATE, &u.service),
            (recover_file, UPDATE_RECOVER_TEMPLATE, &u.recover),
            (rescue_file, UPDATE_RESCUE_TEMPLATE, &u.rescue),
            ("zam-server.service".to_string(), TEMPLATE, &unit),
        ];
        for (file, template, text) in &checked {
            assert_eq!(body(template), body(text), "{file}");
        }
        const UNIT_TYPES: [&str; 11] = [
            "service",
            "socket",
            "device",
            "mount",
            "automount",
            "swap",
            "target",
            "path",
            "timer",
            "slice",
            "scope",
        ];
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/systemd");
        let mut units: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| UNIT_TYPES.contains(&e))
            })
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        units.sort();
        let mut want: Vec<String> = checked.iter().map(|(f, _, _)| f.clone()).collect();
        want.sort();
        assert_eq!(
            units, want,
            "юниты deploy/systemd без сверки с рендером или без файла"
        );
    }

    /// M8.10 §9.2.5: `-recover` — перед каждым запуском службы и помощника, только при записи о
    /// намерении, oneshot без `RemainAfterExit` (иначе следующий запуск службы его не повторит),
    /// `--recover` без `--restart`, 70 мин, `RequiredBy` службы; `-rescue` — то же условие,
    /// `--recover --restart`, сроки — как `TimeoutStopSec` помощника, `KillMode=mixed`, без
    /// `[Install]` и без `Before=` службы (сам её запускает).
    #[test]
    fn recover_and_rescue_units() {
        let u = render_update_units(&helper(Some(257))).unwrap();
        for want in [
            "ConditionPathExists=/opt/zeroaimemory/.update/pending.json",
            "Before=zam-x.service zam-x-update.service",
            "RequiresMountsFor=/opt/zeroaimemory /var/lib/zeroaimemory",
            "Type=oneshot",
            "WorkingDirectory=/opt/zeroaimemory",
            "ExecStart=/opt/zeroaimemory/zam-server update apply --config \
             /etc/zeroaimemory/config.toml --service zam-x --recover",
            "TimeoutStartSec=70min",
            "UMask=0022",
            "[Install]",
            "RequiredBy=zam-x.service",
        ] {
            assert!(
                u.recover.lines().any(|l| l == want),
                "{want}\n{}",
                u.recover
            );
        }
        for bad in ["RemainAfterExit", "--restart", "OnFailure=", "WantedBy="] {
            assert!(!u.recover.contains(bad), "{bad}\n{}", u.recover);
        }
        for want in [
            "ConditionPathExists=/opt/zeroaimemory/.update/pending.json",
            "RequiresMountsFor=/opt/zeroaimemory /var/lib/zeroaimemory",
            "Type=oneshot",
            "WorkingDirectory=/opt/zeroaimemory",
            "ExecStart=/opt/zeroaimemory/zam-server update apply --config \
             /etc/zeroaimemory/config.toml --service zam-x --recover --restart",
            "TimeoutStartSec=4800",
            "TimeoutStopSec=4800",
            "KillMode=mixed",
            "UMask=0022",
        ] {
            assert!(u.rescue.lines().any(|l| l == want), "{want}\n{}", u.rescue);
        }
        for bad in ["RemainAfterExit", "[Install]", "Before=", "OnFailure="] {
            assert!(!u.rescue.contains(bad), "{bad}\n{}", u.rescue);
        }
        // сроки `-rescue` — как `TimeoutStopSec` помощника и при другом `start_timeout_s`
        let long = render_update_units(&HelperParams {
            start_timeout_s: 7200,
            ..helper(Some(257))
        })
        .unwrap();
        for (text, key) in [
            (&long.service, "TimeoutStopSec"),
            (&long.rescue, "TimeoutStartSec"),
            (&long.rescue, "TimeoutStopSec"),
        ] {
            assert_eq!(
                line_of(text, key),
                Some(format!("{key}=11100").as_str()),
                "{text}"
            );
        }
        // 70 мин покрывают предел отката баз
        assert!(crate::update::apply::ROLLBACK_DBS_LIMIT < RECOVER_START_TIMEOUT);
        // условие — тот же файл, что пишет помощник (Linux: `<установка>/.update/pending.json`)
        #[cfg(unix)]
        assert_eq!(
            crate::update::apply::work_dir(Path::new("/opt/zeroaimemory"), Path::new("/x"))
                .join(crate::update::apply::pending::PENDING_FILE),
            PathBuf::from("/opt/zeroaimemory/.update/pending.json")
        );
    }

    /// M8.10 §9.3 (D30): порядок `service uninstall` — путь-юнит, помощник, доводка `-rescue`,
    /// ещё раз путь-юнит (рецензия T6, Important 1), `-recover`, служба, пять файлов юнитов,
    /// `daemon-reload`.
    #[test]
    fn uninstall_steps_order() {
        use UninstallStep::*;
        let [path, service, recover, rescue] = update_unit_paths("zam-x");
        assert_eq!(
            uninstall_steps("zam-x"),
            vec![
                DisableNow("zam-x-update.path".into()),
                StopIfActive("zam-x-update.service".into()),
                WaitInactive("zam-x-update-rescue.service".into()),
                DisableNow("zam-x-update.path".into()),
                Disable("zam-x-update-recover.service".into()),
                DisableNow("zam-x.service".into()),
                Remove(vec![unit_path("zam-x"), path, service, recover, rescue]),
                DaemonReload,
            ]
        );
    }

    /// Review Focus 3, Ruling F12: помощник убит по `TimeoutStopSec`, `OnFailure` поставил
    /// `-rescue` — uninstall ждёт доводку (не `stop`: остановка отменила бы её задание) после
    /// остановки помощника и до `disable --now` службы; потом удаляются все юниты. Откат
    /// помощника и доводка возвращают прежние юниты (`service install` снова включает путь-юнит,
    /// `-recover` и службу) — каждый из них выключается шагом после ожидания и до удаления
    /// файлов: после uninstall не остаётся ни одного юнита (рецензия T6, Important 1). Доводка
    /// занята и тогда, когда её запуск только поставлен (`Job=`); состояние не узнать — `None`.
    #[test]
    fn uninstall_steps_wait_rescue() {
        use UninstallStep::*;
        let steps = uninstall_steps("zam");
        let at = |s: UninstallStep| steps.iter().position(|x| *x == s).expect("шаг");
        let helper = at(StopIfActive("zam-update.service".into()));
        let rescue = at(WaitInactive("zam-update-rescue.service".into()));
        let service = at(DisableNow("zam.service".into()));
        let remove = steps
            .iter()
            .position(|s| matches!(s, Remove(_)))
            .expect("Remove");
        assert!(
            helper < rescue && rescue < service && service < remove,
            "{steps:?}"
        );
        // путь-юнит: первый `disable --now` — до остановки помощника (D30), последний — после
        // ожидания доводки
        let path_unit = DisableNow("zam-update.path".into());
        assert!(at(path_unit.clone()) < helper, "{steps:?}");
        let last_path = steps
            .iter()
            .rposition(|x| *x == path_unit)
            .expect("путь-юнит");
        assert!(rescue < last_path && last_path < remove, "{steps:?}");
        // всё, что включает `service install`, выключается после ожидания доводки
        for unit in [
            "zam-update.path",
            "zam-update-recover.service",
            "zam.service",
        ] {
            let off = steps
                .iter()
                .rposition(|s| matches!(s, DisableNow(u) | Disable(u) if u.as_str() == unit));
            assert!(
                off.is_some_and(|i| rescue < i && i < remove),
                "{unit}: {steps:?}"
            );
        }
        for s in &steps {
            if let StopIfActive(u) | DisableNow(u) | Disable(u) = s {
                assert!(!u.contains("rescue"), "{s:?}");
            }
        }
        let Remove(files) = &steps[remove] else {
            unreachable!()
        };
        let mut want: Vec<PathBuf> = update_unit_paths("zam").to_vec();
        want.push(unit_path("zam"));
        for f in &want {
            assert!(files.contains(f), "{f:?}: {files:?}");
        }
        assert_eq!(files.len(), 5);
        assert_eq!(steps.last(), Some(&DaemonReload));
        // занята: идёт (oneshot — activating), поставлен запуск, останавливается; без
        // `ActiveState` (systemctl show не ответил) — не известно, а не «свободна»
        for (show, busy) in [
            ("ActiveState=activating\nJob=\n", Some(true)),
            ("ActiveState=inactive\nJob=42\n", Some(true)),
            ("Job=7\nActiveState=inactive", Some(true)),
            ("ActiveState=deactivating\n", Some(true)),
            ("ActiveState=active\n", Some(true)),
            ("ActiveState=inactive\nJob=\n", Some(false)),
            ("ActiveState=failed\nJob=\n", Some(false)),
            ("ActiveState=inactive\n", Some(false)),
            ("", None),
            ("Job=7\n", None),
            ("TimeoutStopUSec=1h 20min\n", None),
        ] {
            assert_eq!(unit_busy(show), busy, "{show:?}");
        }
        // предел ожидания — срок запуска, срок остановки и минута; не разобраны — наибольшие
        assert_eq!(
            rescue_wait_limit("TimeoutStartUSec=1h 20min\nTimeoutStopUSec=1h 20min\n"),
            Duration::from_secs(4800 * 2 + 60)
        );
        assert_eq!(
            rescue_wait_limit(""),
            update_stop_timeout(7200) * 2 + Duration::from_secs(60)
        );
    }

    /// M8.10 §9.2.5: повторный `service install` пишет только изменённые юниты; ни один не
    /// изменился — без записи и без `daemon-reload`.
    #[test]
    fn plan_writes_skips_unchanged_and_reload() {
        let units = vec![
            (PathBuf::from("/u/a.service"), "A".to_string()),
            (PathBuf::from("/u/b.service"), "B".to_string()),
        ];
        let (w, reload) = plan_writes(&units, &|_| None);
        assert_eq!(w, units);
        assert!(reload);
        let same = |p: &Path| units.iter().find(|(q, _)| q == p).map(|(_, t)| t.clone());
        let (w, reload) = plan_writes(&units, &same);
        assert!(w.is_empty());
        assert!(!reload);
        let one = |p: &Path| {
            if p == Path::new("/u/b.service") {
                Some("старый".to_string())
            } else {
                same(p)
            }
        };
        let (w, reload) = plan_writes(&units, &one);
        assert_eq!(w, vec![units[1].clone()]);
        assert!(reload);
        // рендер детерминирован: те же параметры — те же файлы, записи нет
        let unit = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
        let first = install_files(
            "zam-x",
            &unit,
            &render_update_units(&helper(Some(257))).unwrap(),
        );
        let again = install_files(
            "zam-x",
            &unit,
            &render_update_units(&helper(Some(257))).unwrap(),
        );
        let disk = |p: &Path| first.iter().find(|(q, _)| q == p).map(|(_, t)| t.clone());
        assert_eq!(plan_writes(&again, &disk), (Vec::new(), false));
        // сменилась версия systemd (257 → 255) — переписываются три юнита с песочницей
        let older = install_files(
            "zam-x",
            &unit,
            &render_update_units(&helper(Some(255))).unwrap(),
        );
        let (w, reload) = plan_writes(&older, &disk);
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(reload);
    }

    /// Рецензия T6, Minor 1: файлы на диске не изменились, но прошлый `install` прервался до
    /// `daemon-reload` — PID 1 держит старые юниты (`NeedDaemonReload=yes` хоть у одного из
    /// пяти), перезагрузка нужна; у всех `no`, пустой вывод — не нужна (решают записи и `enable`).
    #[test]
    fn need_daemon_reload_from_show() {
        let all_no = "NeedDaemonReload=no\n\nNeedDaemonReload=no\n\nNeedDaemonReload=no\n";
        assert!(!need_daemon_reload(all_no));
        assert!(!need_daemon_reload(""));
        assert!(need_daemon_reload(
            "NeedDaemonReload=no\n\nNeedDaemonReload=yes\n\nNeedDaemonReload=no\n"
        ));
        assert!(need_daemon_reload("  NeedDaemonReload=yes  \n"));
        assert!(!need_daemon_reload("NeedDaemonReload=yesterday\n"));
    }

    /// M8.10 §9.2.5: `--print` — все пять юнитов под строками с путями (служба, путь-юнит,
    /// помощник, `-recover`, `-rescue`); `install` пишет юниты помощника и доводки раньше юнита
    /// службы.
    #[test]
    fn install_print_shows_all_units() {
        let u = render_update_units(&helper(Some(257))).unwrap();
        let unit = render_unit(&params(None, "/var/lib/zeroaimemory")).unwrap();
        let out = print_units("zam-x", &unit, &u);
        let mut last = 0;
        for (file, text) in [
            ("zam-x.service", &unit),
            ("zam-x-update.path", &u.path),
            ("zam-x-update.service", &u.service),
            ("zam-x-update-recover.service", &u.recover),
            ("zam-x-update-rescue.service", &u.rescue),
        ] {
            let block = format!("# --- /etc/systemd/system/{file} ---\n{text}");
            let at = out.find(&block).unwrap_or_else(|| panic!("{file}\n{out}"));
            assert!(at >= last, "{file}: порядок\n{out}");
            last = at;
        }
        assert_eq!(out.matches("# --- /etc/systemd/system/").count(), 5);
        let files = install_files("zam-x", &unit, &u);
        assert_eq!(files.len(), 5);
        assert_eq!(files.last(), Some(&(unit_path("zam-x"), unit.clone())));
        let [_, service, _, rescue] = update_unit_paths("zam-x");
        let pos = |p: &PathBuf| files.iter().position(|(q, _)| q == p).unwrap();
        assert!(pos(&rescue) < pos(&unit_path("zam-x")));
        assert!(pos(&service) < pos(&unit_path("zam-x")));
    }

    /// M8.10 §9.4 (F5): необязательные каталоги юнита службы (ключ и `[backup] dir` вне данных) —
    /// в `ReadWritePaths` с `-`, через `quote`; в `/home` — `ProtectHome=read-only`.
    #[test]
    fn service_unit_optional_rw_paths() {
        let mut p = params(None, "/var/lib/zeroaimemory");
        p.rw_optional = vec![
            PathBuf::from("/etc/zeroaimemory/keys"),
            PathBuf::from("/srv/zam backups"),
        ];
        let u = render_unit(&p).unwrap();
        assert_eq!(
            line_of(&u, "ReadWritePaths"),
            Some(
                "ReadWritePaths=/var/lib/zeroaimemory -/etc/zeroaimemory/keys \
                 \"-/srv/zam backups\""
            ),
            "{u}"
        );
        assert_eq!(line_of(&u, "ProtectHome"), Some("ProtectHome=true"));
        p.rw_optional = vec![PathBuf::from("/home/zam/backups")];
        let u = render_unit(&p).unwrap();
        assert_eq!(line_of(&u, "ProtectHome"), Some("ProtectHome=read-only"));
        p.rw_optional = vec![PathBuf::from("/srv/x\nExecStartPre=/bin/sh")];
        assert!(render_unit(&p).is_err());
    }

    /// Состояние службы для раннего отката (§5.3 п. 6): упала, перезапускается после сбоя или
    /// вышла — «упала»; работает или запускается — нет.
    #[test]
    fn unit_failed_from_show() {
        for (out, want) in [
            ("ActiveState=active\nSubState=running\n", false),
            ("ActiveState=activating\nSubState=start\n", false),
            ("ActiveState=failed\nSubState=failed\n", true),
            ("ActiveState=activating\nSubState=auto-restart\n", true),
            ("ActiveState=inactive\nSubState=dead\n", true),
            ("SubState=running\nActiveState=active", false),
            ("", false),
        ] {
            assert_eq!(unit_failed(out), want, "{out:?}");
        }
    }

    /// Пользователь службы для повторного `service install` помощником: `User=` из
    /// `systemctl show`; пусто — пользователь по умолчанию.
    #[test]
    fn unit_user_from_show() {
        assert_eq!(unit_user("zam\n").as_deref(), Some("zam"));
        assert_eq!(unit_user(" alice ").as_deref(), Some("alice"));
        assert_eq!(unit_user("\n"), None);
        assert_eq!(unit_user("a b"), None);
    }

    /// M-4: коды `systemctl` сопоставляются явно; `3` — не «нет прав».
    #[test]
    fn systemctl_codes_mapped() {
        use super::super::{EXIT_DENIED, EXIT_FAILED};
        assert!(map_systemctl(&["status", "zam"], Some(0)).is_ok());
        assert!(map_systemctl(&["status", "zam"], Some(3)).is_ok());
        let e = map_systemctl(&["status", "zam"], Some(4)).unwrap_err();
        assert_eq!(e.code, EXIT_FAILED);
        assert!(e.message.contains("не установлена"), "{}", e.message);
        assert_eq!(
            map_systemctl(&["start", "zam"], Some(4)).unwrap_err().code,
            EXIT_DENIED
        );
        assert_eq!(
            map_systemctl(&["start", "zam"], Some(3)).unwrap_err().code,
            EXIT_FAILED
        );
        assert_eq!(
            map_systemctl(&["stop", "zam"], Some(5)).unwrap_err().code,
            EXIT_FAILED
        );
        assert_eq!(
            map_systemctl(&["stop", "zam"], None).unwrap_err().code,
            EXIT_FAILED
        );
    }

    #[test]
    fn timespan_parsed() {
        assert_eq!(parse_timespan("1min 34s"), Some(Duration::from_secs(94)));
        assert_eq!(parse_timespan("90s\n"), Some(Duration::from_secs(90)));
        assert_eq!(parse_timespan("2min 20s"), Some(Duration::from_secs(140)));
        assert_eq!(parse_timespan("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_timespan("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_timespan("infinity"), Some(Duration::MAX));
        assert_eq!(parse_timespan(""), None);
        assert_eq!(parse_timespan("abc"), None);
    }

    #[test]
    fn unit_name_from_cgroup() {
        assert_eq!(
            unit_from_cgroup("0::/system.slice/zam-server.service\n").as_deref(),
            Some("zam-server.service")
        );
        assert_eq!(
            unit_from_cgroup(
                "12:pids:/system.slice/zam2.service\n1:name=systemd:/system.slice/zam2.service"
            )
            .as_deref(),
            Some("zam2.service")
        );
        assert_eq!(
            unit_from_cgroup("0::/user.slice/user-1000.slice/session-3.scope"),
            None
        );
    }

    /// M8.10 §11, D18 (г): процесс под менеджером пользователя (`user@N.service`) — не служба
    /// системы: ни сам менеджер, ни юниты пользователя под ним (`systemctl --user`) службой
    /// `zam-server` не считаются.
    #[test]
    fn unit_from_cgroup_skips_user_manager() {
        for cg in [
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/zam-server.service\n",
            "0::/user.slice/user-1000.slice/user@1000.service\n",
            "1:name=systemd:/user.slice/user-0.slice/user@0.service/zam.service",
        ] {
            assert_eq!(unit_from_cgroup(cg), None, "{cg}");
        }
        // служба системы с «user@» не в пути — по-прежнему служба
        assert_eq!(
            unit_from_cgroup("0::/system.slice/zam-user.service").as_deref(),
            Some("zam-user.service")
        );
    }
}
