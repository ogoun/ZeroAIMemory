//! CLI сервера: разбор аргументов и вызов `zam_server`.
use std::io::{IsTerminal, Read};
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use zam_server::config::{self, CliOverrides, ServerConfig};

// `--version` — версия работающей программы (`zam_core::version::running`: в отладочной сборке —
// подмена тестов обновления, M8.9 решение R1) и git-хэш сборки: задаётся при запуске ([`cli`]).
#[derive(Parser)]
#[command(name = "zam-server", about = "Сервер ZeroAIMemory")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Запустить сервер
    Serve(Opts),
    /// Прочитать пароль (stdin) и напечатать argon2id-хэш
    HashPassword,
    /// Открыть все базы (с миграциями) и выйти
    Migrate(Opts),
    /// Пересобрать векторный индекс на остановленном сервере: из кэша эмбеддингов без
    /// инференса (по умолчанию) или полностью (--full)
    Reindex {
        #[command(flatten)]
        opts: Opts,
        /// Только этот пользователь (id); по умолчанию — все
        #[arg(long)]
        user: Option<String>,
        /// Только это пространство пользователя: rules | knowledge | GUID решения | id
        #[arg(long, requires = "user")]
        space: Option<String>,
        /// Перечанковать и поставить задания (инференс для заметок без кэша) вместо
        /// пересборки из кэша
        #[arg(long)]
        full: bool,
    },
    /// Копия сервера без остановки: базы (VACUUM INTO), блобы (жёсткие ссылки на предыдущую
    /// копию), опись manifest.json. Мастер-ключ Vault в копию не входит
    Backup {
        #[command(flatten)]
        opts: Opts,
        /// Каталог копий вместо backup.dir (по умолчанию <data_dir>/backups)
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Один архив zip64 вместо каталога
        #[arg(long, conflicts_with = "dir")]
        zip: Option<PathBuf>,
        /// Итог в JSON в stdout
        #[arg(long)]
        json: bool,
    },
    /// Восстановить копию (каталог или архив .zip) на остановленном сервере в пустой
    /// каталог данных
    Restore {
        /// Каталог копии или архив .zip
        src: PathBuf,
        #[command(flatten)]
        opts: Opts,
        /// Каталог данных не пуст: прежние данные перенести в backups/pre-restore-…
        #[arg(long)]
        replace: bool,
        /// Не ставить отметки пересборки векторного индекса
        #[arg(long)]
        no_reindex: bool,
    },
    /// Откатить базы на остановленном сервере к копиям перед миграцией (bak-v<N>): базы
    /// пользователей — к схеме N, system.db — только с --system; прежние базы переносятся в
    /// backups/pre-rollback-… (ничего не удаляется)
    Rollback {
        #[command(flatten)]
        opts: Opts,
        /// Схема баз пользователей: v<N> (копии users/<id>.db.bak-v<N>)
        #[arg(long, value_name = "vN", value_parser = parse_schema)]
        to: u32,
        /// Схема system.db: v<M> (копия system.db.bak-v<M>); без флага system.db не меняется
        #[arg(long, value_name = "vM", value_parser = parse_schema)]
        system: Option<u32>,
        /// Только план: что откатится и что потеряется; ничего не меняет
        #[arg(long)]
        dry_run: bool,
        /// Подтверждение: без него — план и код 1
        #[arg(long)]
        yes: bool,
        /// Итог в JSON в stdout
        #[arg(long)]
        json: bool,
    },
    /// Проверить каталог данных: базы (суммы миграций, схема, FTS5), блобы, связи, Vault,
    /// Qdrant, модели, копии. Без --fix только читает (и при запущенном сервере); коды выхода:
    /// 0 — без ошибок, 1 — есть ошибки, 2 — конфигурация не прочитана
    Doctor {
        #[command(flatten)]
        opts: Opts,
        /// integrity_check вместо quick_check и SHA-256 моделей (долго на больших базах)
        #[arg(long)]
        full: bool,
        /// Безопасные исправления на остановленном сервере: остатки .restore-staging,
        /// брошенный признак копии, .incoming/*.part старше суток, FTS5 rebuild, файлы .gc/,
        /// проход сборщика мусора блобов
        #[arg(long)]
        fix: bool,
        /// Итог в JSON в stdout
        #[arg(long)]
        json: bool,
    },
    /// Управляемый Qdrant: загрузка бинарника, состояние, сброс хранилища
    Qdrant {
        #[command(subcommand)]
        cmd: QdrantCmd,
    },
    /// Модели эмбеддингов и реранкера: загрузка по манифесту (SHA-256), состояние
    Models {
        #[command(subcommand)]
        cmd: ModelsCmd,
    },
    /// Библиотеки NVIDIA (CUDA 13, cuDNN 9) для GPU-комплекта
    Cuda {
        #[command(subcommand)]
        cmd: CudaCmd,
    },
    /// Режим службы: служба Windows (SCM) или юнит systemd
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Обновление сервера: проверка выпусков на GitHub ([update] repo, api_url)
    Update {
        #[command(subcommand)]
        cmd: UpdateCmd,
    },
    /// Рабочий процесс разбора документов (запускает сервер; вручную не вызывается)
    #[command(hide = true)]
    DocWorker {
        /// Библиотека pdfium
        #[arg(long)]
        pdfium: PathBuf,
        /// Предел кадра запроса, байт
        #[arg(long)]
        max_frame: usize,
        /// Настройки OCR в JSON (запускает сервер)
        #[arg(long)]
        ocr: Option<String>,
    },
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Зарегистрировать службу (Windows) или записать юнит systemd (Linux) с таймаутом
    /// остановки по конфигу; повторный вызов обновляет параметры
    Install {
        /// Имя службы
        #[arg(long, default_value = zam_server::service::DEFAULT_NAME)]
        name: String,
        /// Конфиг (по умолчанию: <каталог exe>\config.toml на Windows,
        /// /etc/zeroaimemory/config.toml на Linux)
        #[arg(long)]
        config: Option<PathBuf>,
        /// Пользователь службы (Linux; по умолчанию zam)
        #[arg(long)]
        user: Option<String>,
        /// Вывести юнит (Linux) или параметры службы (Windows), ничего не устанавливая
        #[arg(long)]
        print: bool,
    },
    /// Остановить и удалить службу
    Uninstall {
        #[arg(long, default_value = zam_server::service::DEFAULT_NAME)]
        name: String,
    },
    /// Запустить службу
    Start {
        #[arg(long, default_value = zam_server::service::DEFAULT_NAME)]
        name: String,
    },
    /// Остановить службу (дожидается штатного выхода сервера)
    Stop {
        #[arg(long, default_value = zam_server::service::DEFAULT_NAME)]
        name: String,
    },
    /// Состояние службы
    Status {
        #[arg(long, default_value = zam_server::service::DEFAULT_NAME)]
        name: String,
    },
    /// Точка входа менеджера служб Windows (вручную не вызывается)
    #[command(hide = true)]
    Run(Opts),
}

#[derive(Subcommand)]
enum UpdateCmd {
    /// Проверить выпуски на GitHub: текущая версия, доступная новая и ошибка; коды выхода:
    /// 0 — проверено, 1 — ошибка проверки или проверка выключена ([update] check = false)
    Check {
        #[command(flatten)]
        opts: Opts,
        /// Итог в JSON в stdout (`enabled`, `checked_at`, `next_at`, `error`, `available`,
        /// `newer_without_asset`)
        #[arg(long)]
        json: bool,
    },
    /// Помощник обновления (§5.3): скачать и проверить комплект выпуска, остановить службу,
    /// заменить файлы, запустить и дождаться /health; сбой — откат. Обычно его запускает сервер
    /// (кнопка «Обновить»: Linux — systemd по файлу запроса, Windows — копия exe); вручную —
    /// с --to <версия>; доводка прерванного обновления — --recover. Коды выхода: 0 — обновлено
    /// (или запроса нет; доводка — файлы установки согласованы), 1 — прочее
    #[command(group(
        clap::ArgGroup::new("source")
            .required(true)
            .args(["request", "to", "recover"])
    ))]
    Apply {
        /// Конфигурация сервера (та же, что у службы)
        #[arg(long)]
        config: PathBuf,
        /// Имя службы
        #[arg(long)]
        service: Option<String>,
        /// Каталог установки zam-server (по умолчанию — каталог этого exe)
        #[arg(long)]
        install_dir: Option<PathBuf>,
        /// Взять запрос сервера <data_dir>/update/request.json (кнопка «Обновить»)
        #[arg(long)]
        request: bool,
        /// Обновить до версии (из консоли)
        #[arg(long, value_name = "ВЕРСИЯ")]
        to: Option<String>,
        /// Сервер запущен не службой: он должен быть остановлен, помощник его не запускает
        #[arg(long)]
        no_service: bool,
        /// Довести прерванное обновление по записи о намерении pending.json (код 1 — только
        /// если файлы установки не приведены в согласованное состояние)
        #[arg(long)]
        recover: bool,
        /// С --recover: остановить службу, довести и запустить её с ожиданием /health
        #[arg(long, requires = "recover")]
        restart: bool,
        /// С --recover: откатить и задачу, после которой новая версия уже работала (базы
        /// вернутся к копиям миграции — данные после обновления потеряются)
        #[arg(long, requires = "recover")]
        force_rollback: bool,
    },
    /// Ход последней задачи обновления (<data_dir>/update/status.json); коды выхода: 0 — есть
    /// задача или задач не было, 1 — ошибка
    Status {
        #[command(flatten)]
        opts: Opts,
        /// status.json как есть (нет задачи — null)
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ModelsCmd {
    /// Скачать модели устройства в ml.models_dir (по умолчанию <data_dir>/models)
    Fetch {
        #[command(flatten)]
        opts: Opts,
        /// cpu | gpu; по умолчанию — по ml.device и комплекту (CUDA EP рядом с ORT — gpu)
        #[arg(long, value_enum)]
        device: Option<zam_server::models::FetchDevice>,
        /// Также реранкер устройства (ml.rerank_model_cpu | ml.rerank_model_gpu)
        #[arg(long)]
        reranker: bool,
        /// Модель по id вместо набора устройства (можно повторять)
        #[arg(long = "id", value_name = "ID")]
        ids: Vec<String>,
        /// Согласие с лицензией CC-BY-NC-4.0 (только некоммерческое использование) для
        /// реранкера jina-reranker-v2
        #[arg(long)]
        accept_nc_license: bool,
        /// Манифест вместо встроенного при сборке (формат deploy/models.toml)
        #[arg(long)]
        manifest: Option<PathBuf>,
    },
    /// Показать модели манифеста и что установлено (ничего не скачивает)
    Status {
        #[command(flatten)]
        opts: Opts,
        /// Сверить SHA-256 файлов (долго для гигабайтных весов)
        #[arg(long)]
        verify: bool,
        /// Манифест вместо встроенного при сборке
        #[arg(long)]
        manifest: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CudaCmd {
    /// Скачать библиотеки NVIDIA по манифесту (размер и SHA-256) в <каталог ORT>/cuda/
    Fetch {
        #[command(flatten)]
        opts: Opts,
        /// Манифест вместо встроенного при сборке (формат deploy/cuda.toml)
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Итог в JSON в stdout (`dir`, `files`, `downloaded`, `installed`), прогресс — в stderr
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum QdrantCmd {
    /// Скачать бинарник Qdrant по манифесту (SHA-256), если его нет
    Fetch {
        #[command(flatten)]
        opts: Opts,
        /// Манифест вместо встроенного при сборке (формат deploy/qdrant.toml)
        #[arg(long)]
        manifest: Option<PathBuf>,
    },
    /// Показать состояние: режим, версия, порты, pid, хранилище (ничего не запускает)
    Status {
        #[command(flatten)]
        opts: Opts,
        /// Вывод в JSON (для скриптов)
        #[arg(long)]
        json: bool,
    },
    /// Стереть хранилище Qdrant (сервер остановлен); при старте — пересборка индекса
    Reset {
        #[command(flatten)]
        opts: Opts,
        /// Подтверждение
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
struct Opts {
    /// Путь к файлу конфигурации (TOML)
    #[arg(long)]
    config: Option<PathBuf>,
    /// Адрес прослушивания
    #[arg(long)]
    bind: Option<SocketAddr>,
    /// Каталог данных
    #[arg(long)]
    data_dir: Option<PathBuf>,
}

/// Конфигурация команды, которой нужен каталог данных: на Windows слишком длинный путь —
/// ошибка сразу, а не после долгой загрузки моделей или открытия баз.
fn load(o: Opts) -> anyhow::Result<ServerConfig> {
    let cfg = load_config(o)?;
    zam_store::check_data_dir_len(&cfg.data_dir)?;
    Ok(cfg)
}

/// Конфигурация без проверки длины каталога данных: для команд, которые его не трогают
/// (`cuda fetch`, `qdrant fetch`, `models` при заданном `ml.models_dir`).
fn load_config(o: Opts) -> anyhow::Result<ServerConfig> {
    // `vars()` паникует на не-Unicode значении: такие переменные пропускаются
    let env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let cli = CliOverrides {
        bind: o.bind,
        data_dir: o.data_dir,
    };
    Ok(config::load(o.config.as_deref(), &env, &cli)?)
}

/// Конфигурация команд `models`: модели лежат в `<data_dir>/models`, если `ml.models_dir`
/// не задан, — тогда длина каталога данных проверяется.
fn load_for_models(o: Opts) -> anyhow::Result<ServerConfig> {
    let cfg = load_config(o)?;
    if cfg.ml.models_dir.is_none() {
        zam_store::check_data_dir_len(&cfg.data_dir)?;
    }
    Ok(cfg)
}

/// Номер схемы `v<N>` или `N` (`rollback --to`, `--system`).
fn parse_schema(s: &str) -> Result<u32, String> {
    zam_server::backup::rollback::parse_version(s)
}

fn read_password() -> anyhow::Result<String> {
    if std::io::stdin().is_terminal() {
        // Приглашение в stderr: в stdout только хэш.
        eprint!("Пароль: ");
        return Ok(rpassword::read_password()?);
    }
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    Ok(s.lines().next().unwrap_or("").to_string())
}

/// Версия работающей программы `X.Y.Z[-pre]` (`zam_core::version::running`).
fn version() -> &'static str {
    zam_core::version::running(env!("CARGO_PKG_VERSION"))
}

/// Разбор аргументов с `--version` вида `zam-server <версия> (<git-хэш>)`; строка версии —
/// одна на процесс.
fn cli() -> Cli {
    let long: &'static str =
        Box::leak(format!("{} ({})", version(), zam_server::app::GIT_SHA).into_boxed_str());
    let m = cli_help::localized(Cli::command().version(long)).get_matches();
    Cli::from_arg_matches(&m).unwrap_or_else(|e| e.exit())
}

#[path = "../../cli_help.rs"]
mod cli_help;

fn main() -> anyhow::Result<()> {
    let cmd = cli().cmd;
    // служба — без runtime: диспетчер SCM занимает главный поток, systemctl — синхронно
    if let Cmd::Service { cmd } = cmd {
        if let Err(e) = service_cmd(cmd) {
            eprintln!("ошибка: {e}");
            std::process::exit(i32::from(e.code));
        }
        return Ok(());
    }
    // помощник обновления — без runtime: блокирующие загрузки, systemctl и ожидание /health
    if let Cmd::Update {
        cmd:
            UpdateCmd::Apply {
                config,
                service,
                install_dir,
                request,
                to,
                no_service,
                recover,
                restart,
                force_rollback,
            },
    } = cmd
    {
        use zam_server::update::apply;
        let source = match to {
            _ if recover => apply::Source::Recover {
                restart,
                force_rollback,
            },
            Some(t) if !request => {
                let bare = t.strip_prefix('v').unwrap_or(&t);
                match zam_core::version::parse(bare) {
                    Some(v) => apply::Source::To(v),
                    None => {
                        eprintln!("ошибка: --to {t} — не версия (пример: --to 0.0.34)");
                        std::process::exit(1);
                    }
                }
            }
            _ => apply::Source::Request,
        };
        std::process::exit(apply::cli(&apply::ApplyArgs {
            config,
            service,
            install_dir,
            source,
            no_service,
            start_timeout: None,
            interrupt: None,
        }));
    }
    // рабочий процесс документов — тоже без runtime: свой журнал в stderr, кадры stdin/stdout
    if let Cmd::DocWorker {
        pdfium,
        max_frame,
        ocr,
    } = cmd
    {
        let ocr = ocr.map(|json| serde_json::from_str(&json)).transpose()?;
        std::process::exit(zam_server::docs::worker::run(pdfium, max_frame, ocr));
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let res = rt.block_on(async_main(cmd));
    // как у службы Windows (`service/windows.rs`): фоновые задачи после штатной остановки уже
    // завершены, а зависшая блокирующая задача выход процесса не держит (M7.3, ревью r1 задачи 2)
    rt.shutdown_timeout(std::time::Duration::from_secs(5));
    res
}

fn service_cmd(cmd: ServiceCmd) -> Result<(), zam_server::service::ServiceError> {
    use zam_server::service::{self, Control};
    match cmd {
        ServiceCmd::Install {
            name,
            config,
            user,
            print,
        } => service::install(service::InstallArgs {
            name,
            config,
            user,
            print,
        }),
        ServiceCmd::Uninstall { name } => service::control(Control::Uninstall, &name),
        ServiceCmd::Start { name } => service::control(Control::Start, &name),
        ServiceCmd::Stop { name } => service::control(Control::Stop, &name),
        ServiceCmd::Status { name } => service::control(Control::Status, &name),
        ServiceCmd::Run(o) => service::run(
            o.config,
            CliOverrides {
                bind: o.bind,
                data_dir: o.data_dir,
            },
        ),
    }
}

async fn async_main(cmd: Cmd) -> anyhow::Result<()> {
    match cmd {
        Cmd::Serve(o) => {
            // файл конфигурации — подсказкам страницы «Обновление» (`service install --config`)
            let config = o
                .config
                .as_deref()
                .and_then(|p| std::path::absolute(p).ok());
            let cfg = load(o)?;
            // M8.10 §9.2.6: прерванное обновление не доведено — консольный сервер не стартует
            // (под systemd доводку делает юнит `-recover` до старта службы)
            if std::env::var_os("INVOCATION_ID").is_none() {
                use zam_server::update::apply::{ServeGate, serve_block};
                match serve_block(&cfg, config.as_deref()) {
                    ServeGate::Start => {}
                    ServeGate::Warn(w) => eprintln!("предупреждение: {w}"),
                    ServeGate::Block(why) => anyhow::bail!(why),
                }
            }
            let pw = std::env::var("ZAM_ADMIN_PASSWORD").ok();
            let opts = zam_server::RunOptions {
                config,
                ..Default::default()
            };
            zam_server::run_with(cfg, pw, opts).await
        }
        Cmd::HashPassword => {
            let pw = read_password()?;
            anyhow::ensure!(!pw.is_empty(), "пустой пароль");
            println!("{}", config::hash_password(&pw)?);
            Ok(())
        }
        Cmd::Migrate(o) => {
            let n = zam_server::migrate(load(o)?).await?;
            eprintln!("миграции применены: system.db и баз пользователей: {n}");
            Ok(())
        }
        Cmd::Reindex {
            opts,
            user,
            space,
            full,
        } => {
            let args = zam_server::reindex::ReindexArgs { user, space, full };
            println!("{}", zam_server::reindex::run(load(opts)?, args).await?);
            Ok(())
        }
        Cmd::Backup {
            opts,
            dir,
            zip,
            json,
        } => {
            let cfg = load(opts)?;
            let bo = zam_server::backup::BackupOpts {
                dir,
                zip,
                by: Some(zam_server::backup::CopyBy::Console),
            };
            let c = cfg.clone();
            let res =
                tokio::task::spawn_blocking(move || zam_server::backup::backup(&c, &bo)).await?;
            let rep = match res {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("ошибка: {e}");
                    std::process::exit(1);
                }
            };
            eprintln!("{}", zam_server::backup::master_key_warning(&cfg));
            if json {
                println!("{}", serde_json::to_string(&rep)?);
            } else {
                println!("{}", rep.line());
            }
            Ok(())
        }
        Cmd::Restore {
            src,
            opts,
            replace,
            no_reindex,
        } => {
            let cfg = load(opts)?;
            let ro = zam_server::backup::RestoreOpts {
                replace,
                reindex: !no_reindex,
                model_id: None,
            };
            match zam_server::backup::restore(&cfg, &src, &ro).await {
                Ok(rep) => {
                    println!("{}", rep.text());
                    if let Some(w) = &rep.vault_warning {
                        eprintln!("{w}");
                    }
                    Ok(())
                }
                Err(e) => {
                    eprintln!("ошибка: {e}");
                    std::process::exit(1);
                }
            }
        }
        Cmd::Rollback {
            opts,
            to,
            system,
            dry_run,
            yes,
            json,
        } => {
            let cfg = load(opts)?;
            let ro = zam_server::backup::rollback::RollbackOpts {
                to,
                system,
                dry_run,
                yes,
            };
            let res = tokio::task::spawn_blocking(move || {
                zam_server::backup::rollback::rollback(&cfg, &ro)
            })
            .await?;
            match res {
                Ok(rep) => {
                    if json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("{}", rep.text());
                    }
                    if rep.needs_yes() {
                        eprintln!("ничего не изменено: проверьте план и повторите команду с --yes");
                        std::process::exit(1);
                    }
                    Ok(())
                }
                Err(e) => {
                    eprintln!("ошибка: {e}");
                    std::process::exit(1);
                }
            }
        }
        Cmd::Doctor {
            opts,
            full,
            fix,
            json,
        } => {
            // M8.10 §10.2: права установки — у службы этого exe (SCM или юнит systemd); без
            // `--config` — конфигурация службы из её командной строки, настройки — из неё же
            // (рецензия T4, Minor 10 и N2)
            let exe = std::env::current_exe().ok();
            let install_dir = exe.as_deref().and_then(|e| e.parent()).map(PathBuf::from);
            let installed = exe.as_deref().and_then(zam_server::service::installed_for);
            let config = zam_server::doctor::service_config(
                opts.config.as_deref(),
                installed.as_ref().and_then(|i| i.config.as_deref()),
                install_dir.as_deref(),
            );
            // конфигурация службы: относительные пути в ней — от каталога установки, как у
            // службы (её рабочий каталог — каталог exe) **[решение исполнителя M8.10]**
            if opts.config.is_none()
                && config.is_some()
                && let Some(d) = &install_dir
            {
                let _ = std::env::set_current_dir(d);
            }
            let service = installed.map(|i| i.name);
            // конфигурация не прочитана — код 2 (M7.4 §7.5 п. 4)
            let cfg = match load(Opts {
                config: config.clone(),
                ..opts
            }) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("ошибка: конфигурация не прочитана: {e:#}");
                    // рецензия T4, раунд 2, M2: конфигурация службы закрыта её правами
                    let hint = config
                        .as_deref()
                        .and_then(|p| std::fs::File::open(p).err())
                        .and_then(|io| {
                            zam_server::doctor::config_denied_hint(
                                io.kind(),
                                zam_server::doctor::elevated(),
                            )
                        });
                    if let Some(h) = hint {
                        eprintln!("{h}");
                    }
                    std::process::exit(2);
                }
            };
            let env = std::env::var(zam_server::vault::keys::MASTER_KEY_ENV)
                .ok()
                .map(zeroize::Zeroizing::new);
            let opts = zam_server::doctor::DoctorOpts {
                full,
                fix,
                config,
                install_dir,
                service,
            };
            let env = env.as_deref().map(String::as_str);
            match zam_server::doctor::run(&cfg, opts, env).await {
                Ok(rep) => {
                    if json {
                        println!("{}", serde_json::to_string(&rep)?);
                    } else {
                        println!("{}", rep.text());
                    }
                    std::process::exit(rep.exit_code());
                }
                Err(e) => {
                    eprintln!("ошибка: {e}");
                    std::process::exit(1);
                }
            }
        }
        Cmd::Qdrant { cmd } => qdrant_cmd(cmd).await,
        Cmd::Models { cmd } => models_cmd(cmd).await,
        Cmd::Cuda { cmd } => cuda_cmd(cmd).await,
        Cmd::Update { cmd } => update_cmd(cmd).await,
        Cmd::Service { .. } => unreachable!("служба обрабатывается до runtime"),
        Cmd::DocWorker { .. } => unreachable!("рабочий процесс обрабатывается до runtime"),
    }
}

async fn update_cmd(cmd: UpdateCmd) -> anyhow::Result<()> {
    use zam_server::update::{self, checker::UpdateChecker};
    match cmd {
        UpdateCmd::Check { opts, json } => {
            // каталог данных не нужен: только `[update]`
            let cfg = load_config(opts)?;
            let platform = zam_core::version::PLATFORM;
            let checker = UpdateChecker::for_running(
                &cfg.update,
                version(),
                platform,
                update::running_flavor(),
            );
            let flavor = checker.flavor().to_string();
            let view = match checker.check_now().await {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("ошибка: {e}");
                    std::process::exit(1);
                }
            };
            if json {
                println!("{}", serde_json::to_string(&view)?);
            } else {
                println!("{}", view.text(version(), platform, &flavor));
            }
            if view.error.is_some() {
                std::process::exit(1);
            }
            Ok(())
        }
        UpdateCmd::Status { opts, json } => {
            let cfg = load_config(opts)?;
            let dir = update::update_dir(&cfg.data_dir);
            let status = update::job::read_status(&dir);
            if json {
                println!("{}", serde_json::to_string(&status)?);
            } else {
                let log = dir.join(update::job::LOG_FILE);
                println!("{}", update::apply::status_text(status.as_ref(), &log));
            }
            Ok(())
        }
        UpdateCmd::Apply { .. } => unreachable!("помощник обновления обрабатывается до runtime"),
    }
}

async fn models_cmd(cmd: ModelsCmd) -> anyhow::Result<()> {
    use zam_server::models;
    match cmd {
        ModelsCmd::Fetch {
            opts,
            device,
            reranker,
            ids,
            accept_nc_license,
            manifest,
        } => {
            let cfg = load_for_models(opts)?;
            let m = models::load_manifest(manifest.as_deref())?;
            let device = device.unwrap_or_else(|| models::default_device(&cfg));
            let dir = cfg.ml.models_dir(&cfg.data_dir);
            // ureq блокирующий: загрузка вне потоков runtime
            tokio::task::spawn_blocking(move || {
                let list = models::plan(&m, &cfg, device, reranker, &ids)?;
                models::fetch(&m, &list, &dir, accept_nc_license, &mut |l| println!("{l}"))?;
                if ids.is_empty() && device == models::FetchDevice::Gpu {
                    println!(
                        "без CUDA сервер работает на CPU с {}: zam-server models fetch --device cpu",
                        zam_server::ml::MODEL_CPU
                    );
                }
                println!("перезапустите zam-server, чтобы подключить модели");
                anyhow::Ok(())
            })
            .await?
        }
        ModelsCmd::Status {
            opts,
            verify,
            manifest,
        } => {
            let cfg = load_for_models(opts)?;
            let m = models::load_manifest(manifest.as_deref())?;
            let out = tokio::task::spawn_blocking(move || models::status(&m, &cfg, verify)).await?;
            println!("{out}");
            Ok(())
        }
    }
}

async fn cuda_cmd(cmd: CudaCmd) -> anyhow::Result<()> {
    match cmd {
        CudaCmd::Fetch {
            opts,
            manifest,
            json,
        } => {
            let cfg = load_config(opts)?;
            let m = zam_server::cuda::load_manifest(manifest.as_deref())?;
            let report = tokio::task::spawn_blocking(move || {
                // с --json прогресс идёт в stderr: в stdout — только итог
                zam_server::cuda::fetch(&cfg, &m, &mut |l| {
                    if json {
                        eprintln!("{l}")
                    } else {
                        println!("{l}")
                    }
                })
            })
            .await??;
            if json {
                println!("{}", serde_json::to_string(&report)?);
            } else {
                println!("{}", report.message());
            }
            Ok(())
        }
    }
}

async fn qdrant_cmd(cmd: QdrantCmd) -> anyhow::Result<()> {
    use zam_server::qdrant;
    let exe_dir = qdrant::exe_dir()?;
    match cmd {
        QdrantCmd::Fetch { opts, manifest } => {
            let cfg = load_config(opts)?;
            let m = qdrant::load_manifest(manifest.as_deref())?;
            let binary = cfg.qdrant.binary_path(&exe_dir);
            // ureq блокирующий: загрузка вне потоков runtime.
            let report = tokio::task::spawn_blocking(move || qdrant::fetch(&m, &binary)).await??;
            println!("{report}");
            Ok(())
        }
        QdrantCmd::Status { opts, json } => {
            let cfg = load(opts)?;
            if json {
                println!("{}", qdrant::status_json(&cfg, &exe_dir).await?);
            } else {
                println!("{}", qdrant::status(&cfg, &exe_dir).await?);
            }
            Ok(())
        }
        QdrantCmd::Reset { opts, yes } => {
            println!("{}", qdrant::reset(&load(opts)?, &exe_dir, yes)?);
            Ok(())
        }
    }
}
