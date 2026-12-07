//! Конфигурация, пути и журнал помощника обновления (M8.9 §5.2–§5.3; раскладка — M8.10 §11,
//! M4): [`Env`] — доверие путей (Linux от root) и конфигурация, [`Log`] — `update.log`;
//! имя exe сервера, рабочий каталог, доверенные адреса и проверка `/health`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use zam_core::version::{self, Version};
use zam_store::time::{fmt_ts, now};

use super::{ApplyArgs, LOG_MAX};
use crate::config::{CliOverrides, ServerConfig};
use crate::update::fsowner::{self, Owner};
use crate::update::job;

/// Имя исполняемого файла сервера.
pub fn exe_name() -> &'static str {
    if cfg!(windows) {
        "zam-server.exe"
    } else {
        "zam-server"
    }
}

/// Имя рабочего каталога помощника в каталоге установки (Linux, [`work_dir`]); по нему же юниты
/// доводки `-recover`/`-rescue` проверяют запись о намерении (M8.10 §9.2.5).
pub const WORK_DIR: &str = ".update";

/// Рабочий каталог помощника: Linux — `<install_dir>/.update` (root, службе недоступен), прочие —
/// `<update_dir>` (`<data_dir>/update`).
pub fn work_dir(install_dir: &Path, update_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        update_dir.to_path_buf()
    } else {
        install_dir.join(WORK_DIR)
    }
}

/// `https://`, или (только отладочная сборка) `http://` на петле (`zam_fetch::is_loopback`) —
/// адрес, которому помощник доверяет (§5.2).
pub fn trusted_url(url: &str) -> bool {
    let has = |p: &str| {
        url.get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
    };
    // http:// на петле — только отладочная сборка (тесты с поддельным API); выпускная — только
    // https:// (ревью T4, Important 2)
    has("https://") || (cfg!(debug_assertions) && has("http://") && zam_fetch::is_loopback(url))
}

/// Адрес `/health` сервера по конфигурации: `0.0.0.0`/`[::]` — петля того же семейства.
pub fn health_url(cfg: &ServerConfig) -> String {
    let bind = cfg.server.bind;
    let ip = match bind.ip() {
        std::net::IpAddr::V4(a) if a.is_unspecified() => {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        }
        std::net::IpAddr::V6(a) if a.is_unspecified() => {
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
        }
        ip => ip,
    };
    let addr = std::net::SocketAddr::new(ip, bind.port());
    format!("http://{addr}{}/api/v1/health", cfg.server.base_path)
}

/// Проверка `/health` по адресу `url`: версия ответа равна ожидаемой (срок запроса 5 с, без
/// прокси).
pub fn health_check(url: &str) -> impl Fn(&Version) -> bool + use<> {
    let url = url.to_string();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .proxy(None)
        .build()
        .into();
    move |want: &Version| {
        let Ok(resp) = agent.get(&url).call() else {
            return false;
        };
        let Ok(body) = resp.into_body().with_config().limit(1 << 20).read_to_vec() else {
            return false;
        };
        serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["version"].as_str().and_then(version::parse))
            .is_some_and(|got| got == *want)
    }
}

/// Конфигурация и пути помощника.
#[derive(Clone)]
pub(super) struct Env {
    pub(super) cfg: ServerConfig,
    pub(super) config: PathBuf,
    pub(super) install_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) update_dir: PathBuf,
    pub(super) work: PathBuf,
    /// Linux от root: владелец каталога данных — с его правами файловой системы помощник трогает
    /// `<data_dir>/update/` и метки каталога данных, от его имени — откат баз (`update::fsowner`).
    pub(super) owner: Option<Owner>,
    /// Слой `ZAM_*`, переданный вместо окружения процесса (тесты, `execute_with_env`); `None` —
    /// окружение процесса. Дочерний `zam-server rollback` получает тот же слой (волна
    /// исправлений M8.10, рецензия A Minor 1).
    pub(super) layer: Option<Vec<(String, String)>>,
}

impl Env {
    /// Linux от root — сначала доверие (ревью T4, Important 2; финальный обзор): файл
    /// конфигурации, каталог установки, `zam-server` в нём (root его запускает: проба версии,
    /// `service install`, откат баз) и все каталоги их путей — root и закрыты на запись группе и
    /// прочим (`fsowner::check_root_owned`); каталог данных — не root (`fsowner::data_owner`).
    /// Windows при службе в SCM — установка, exe, данные и конфигурация без чужой записи
    /// (`check_windows_trust`, M8.10 §10.2). Иначе — отказ до любого действия (ничего не
    /// пишется).
    ///
    /// `env` — окружение слоя `ZAM_*` конфигурации; `None` — окружение процесса (тесты передают
    /// своё через `execute_with_env`: `ZAM_*` окружения теста, например `ZAM_REQUIRE_ML` в CI, —
    /// не ключи конфигурации).
    pub(super) fn load(args: &ApplyArgs, env: Option<&[(String, String)]>) -> Result<Env, String> {
        let config = std::path::absolute(&args.config)
            .map_err(|e| format!("путь конфигурации {}: {e}", args.config.display()))?;
        let install_dir = match &args.install_dir {
            Some(d) => d.clone(),
            None => std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .ok_or("каталог zam-server не найден: укажите --install-dir")?,
        };
        let install_dir = std::path::absolute(&install_dir)
            .map_err(|e| format!("каталог установки {}: {e}", install_dir.display()))?;
        #[cfg(unix)]
        if fsowner::is_root() {
            fsowner::check_root_owned(&config)?;
            fsowner::check_root_owned(&install_dir)?;
            fsowner::check_root_owned(&install_dir.join(exe_name()))?;
        }
        let layer = env.map(<[(String, String)]>::to_vec);
        let env: Vec<(String, String)> = match env {
            Some(e) => e.to_vec(),
            // `vars()` паникует на не-Unicode значении: такие переменные пропускаются
            None => std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
        };
        let cfg = crate::config::load(Some(&config), &env, &CliOverrides::default())
            .map_err(|e| format!("конфигурация {}: {e}", config.display()))?;
        // относительный `data_dir` — от каталога установки, как у службы (её рабочий каталог)
        let data_dir = crate::service::absolute_in(&install_dir, &cfg.data_dir);
        // M8.10 §10.2: Windows — установка, `zam-server.exe`, данные, конфигурация и их предки
        // без чужой записи и с доверенным владельцем (аналог `check_root_owned`), если служба
        // зарегистрирована в SCM **[решение исполнителя M8.10]**: стенды тестов и `--no-service`
        // службы не имеют. Иначе — отказ с командой до любого действия
        #[cfg(windows)]
        if let Some(name) = trust_service(args, crate::service::windows::installed) {
            check_windows_trust(&install_dir, &config, &data_dir, name)?;
        }
        let update_dir = crate::update::update_dir(&data_dir);
        let work = work_dir(&install_dir, &update_dir);
        // пользователь службы — для подсказки отказа «каталог данных root» (M8.10 §11, D39)
        let owner = fsowner::data_owner(&data_dir, || service_user(args))?;
        Ok(Env {
            cfg,
            config,
            install_dir,
            data_dir,
            update_dir,
            work,
            owner,
            layer,
        })
    }

    pub(super) fn exe(&self) -> PathBuf {
        self.install_dir.join(exe_name())
    }

    /// Операция с файлами каталога данных — с правами его владельца (`fsowner::run_as`).
    pub(super) fn fs<T>(&self, f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
        fsowner::run_as(self.owner, f)
    }
}

/// Служба, чьи права проверяет помощник на Windows (M8.10 §10.2): не `--no-service` и служба
/// (`--service`, по умолчанию `zam-server`) зарегистрирована в SCM (`installed`); иначе `None`.
#[cfg(windows)]
fn trust_service(args: &ApplyArgs, installed: impl Fn(&str) -> bool) -> Option<&str> {
    if args.no_service {
        return None;
    }
    let name = args
        .service
        .as_deref()
        .unwrap_or(crate::service::DEFAULT_NAME);
    installed(name).then_some(name)
}

/// Доверие помощника на Windows (M8.10 §10.2–§10.3): первое замечание о каталоге установки,
/// `zam-server.exe`, данных, конфигурации или их предках — отказ «помощник обновления не
/// запущен: <объект> доступен на запись <учётная запись> — выполните <команда service install>».
/// Доверены SYSTEM, администраторы, TrustedInstaller и учётная запись процесса.
#[cfg(windows)]
fn check_windows_trust(
    install_dir: &Path,
    config: &Path,
    data_dir: &Path,
    name: &str,
) -> Result<(), String> {
    let command = job::Setup {
        exe: Some(install_dir.join(exe_name())),
        config: Some(config.to_path_buf()),
        user: None,
    }
    .install_command(job::ModeKind::Windows, name);
    match crate::service::lockdown::helper_refusal(install_dir, config, data_dir, &command) {
        Some(refusal) => Err(refusal),
        None => Ok(()),
    }
}

/// Пользователь службы помощника — `User=` юнита systemd `--service` (имя по умолчанию —
/// `zam-server`); не служба (`--no-service`), не Linux или юнит без `User=` — `None`.
pub(super) fn service_user(args: &ApplyArgs) -> Option<String> {
    if args.no_service {
        return None;
    }
    #[cfg(unix)]
    {
        let name = args
            .service
            .as_deref()
            .unwrap_or(crate::service::DEFAULT_NAME);
        crate::service::systemd::service_user(name)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Журнал помощника `<data_dir>/update/update.log` (дописывается с правами владельца каталога
/// данных, ссылка на месте журнала не разыменуется; строки — и в stderr).
#[derive(Clone)]
pub(super) struct Log {
    dir: PathBuf,
    owner: Option<Owner>,
}

impl Log {
    pub(super) fn new(env: &Env) -> Log {
        let log = Log {
            dir: env.update_dir.clone(),
            owner: env.owner,
        };
        let _ = fsowner::run_as(log.owner, || {
            job::rotate_log(&log.dir, LOG_MAX);
            Ok(())
        });
        log
    }

    /// Журнал в каталоге `dir` от своего имени — модульным тестам без конфигурации помощника.
    #[cfg(test)]
    pub(super) fn in_dir(dir: PathBuf) -> Log {
        Log { dir, owner: None }
    }

    /// Строка хода: в stderr и в журнал. Запись в stderr — без паники (`eprint!` паникует на
    /// ошибке записи): терминал оборван (SSH, закрытое окно) — строка только в журнале, задача
    /// доводится до итога.
    pub(super) fn line(&self, msg: &str) {
        use std::io::Write as _;
        let text = format!("{} {msg}\n", fmt_ts(now()));
        let _ = std::io::stderr().write_all(text.as_bytes());
        if let Err(e) = fsowner::run_as(self.owner, || job::append_log(&self.dir, &text)) {
            let _ = writeln!(
                std::io::stderr(),
                "журнал помощника {} не дописан: {e}",
                self.dir.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// §5.2: доверенные адреса — https://; http:// на петле — только в отладочной сборке
    /// (выпускная его не принимает, ревью T4 Important 2).
    #[test]
    fn trusted_url_https_or_loopback() {
        for ok in ["https://api.github.com", "HTTPS://example.com/x"] {
            assert!(trusted_url(ok), "{ok}");
        }
        for lo in [
            "http://127.0.0.1:9000/api",
            "http://localhost/x",
            "http://[::1]:80/",
        ] {
            assert_eq!(trusted_url(lo), cfg!(debug_assertions), "{lo}");
        }
        for bad in [
            "http://api.github.com",
            "http://127.0.0.1.evil.com/",
            "ftp://127.0.0.1/",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!trusted_url(bad), "{bad}");
        }
    }

    /// Адрес `/health`: `0.0.0.0` и `[::]` — петля своего семейства, `base_path` — перед `/api`.
    #[test]
    fn health_url_from_bind_and_base_path() {
        let mut c = ServerConfig::default();
        c.server.bind = "0.0.0.0:7700".parse().unwrap();
        assert_eq!(health_url(&c), "http://127.0.0.1:7700/api/v1/health");
        c.server.bind = "[::]:7701".parse().unwrap();
        c.server.base_path = "/zam".into();
        assert_eq!(health_url(&c), "http://[::1]:7701/zam/api/v1/health");
        c.server.bind = "192.168.0.5:80".parse().unwrap();
        assert_eq!(health_url(&c), "http://192.168.0.5:80/zam/api/v1/health");
    }

    /// M8.10 §10.2–§10.3: конфигурация доступна на запись «Прошедшим проверку» — отказ
    /// помощника дословно: «помощник обновления не запущен: <объект> доступен на запись
    /// <учётная запись> — выполните <команда service install>»; первым — сам объект, а не предок.
    #[cfg(windows)]
    #[test]
    fn helper_refuses_foreign_writer() {
        use crate::vault::acl;
        let inst = std::path::absolute(crate::test_util::dir_in_target("env-helper-acl")).unwrap();
        acl::protect(
            &inst,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)",
            false,
        )
        .unwrap();
        let data = inst.join("data");
        std::fs::create_dir(&data).unwrap();
        let config = inst.join("config.toml");
        std::fs::write(&config, b"").unwrap();
        let me = acl::process_sid().unwrap();
        acl::protect(
            &config,
            &format!("D:P(A;;FA;;;{me})(A;;0x1301bf;;;AU)"),
            false,
        )
        .unwrap();
        // рецензия T4, Minor 9: ворота — служба зарегистрирована в SCM и не `--no-service`
        let mut args = ApplyArgs {
            config: config.clone(),
            service: None,
            install_dir: Some(inst.clone()),
            source: super::super::Source::Request,
            no_service: false,
            start_timeout: None,
            interrupt: None,
        };
        let asked = std::cell::RefCell::new(Vec::new());
        let yes = |n: &str| {
            asked.borrow_mut().push(n.to_string());
            true
        };
        assert_eq!(
            trust_service(&args, yes),
            Some(crate::service::DEFAULT_NAME)
        );
        assert_eq!(trust_service(&args, |_| false), None);
        args.service = Some("zam-test".into());
        assert_eq!(trust_service(&args, yes), Some("zam-test"));
        assert_eq!(*asked.borrow(), [crate::service::DEFAULT_NAME, "zam-test"]);
        args.no_service = true;
        assert_eq!(trust_service(&args, yes), None);
        // стенд без службы в SCM: загрузка не отказывает из-за прав
        args.no_service = false;
        args.service = Some("zam-test-not-registered".into());
        let env: &[(String, String)] = &[];
        if let Err(e) = Env::load(&args, Some(env)) {
            assert!(!e.contains("помощник обновления не запущен"), "{e}");
        }
        let err = check_windows_trust(&inst, &config, &data, "zam-test").unwrap_err();
        let au = acl::account_name("S-1-5-11");
        let head = format!(
            "помощник обновления не запущен: {} доступен на запись {au} — выполните ",
            config.display()
        );
        assert!(err.starts_with(&head), "{err}");
        assert!(
            err.contains(&format!(
                "{} service install --name zam-test --config",
                job::quote_arg(&inst.join("zam-server.exe").display().to_string(), true)
            )),
            "{err}"
        );
    }
}
