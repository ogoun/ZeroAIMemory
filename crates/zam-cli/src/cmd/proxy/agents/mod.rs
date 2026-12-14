//! `zam proxy enable|disable` (M9.1 §4.1, §4.2): адрес посредника в настройках Claude Code
//! ([`claude`]), Codex ([`codex`]) и Kimi Code ([`kimi`]) и возврат прежних значений. Здесь —
//! порядок включения и выключения; ключи файлов и их отпечатки — [`keys`]; ввод-вывод и
//! блокировка — [`files`] (рецензия задачи 9, M9).
//!
//! - **Включение** ([`enable`]): файлы всех агентов сначала читаются, разбираются и проверяются
//!   (всё или ничего), потом пишутся. Первое включение — копия `<файл>.zam-proxy.bak`; прежние
//!   значения ключей — в `saved` записи агента `agents.json`, наши — в `ours`, sha256 файла после
//!   правки — в `sha_after`. Повтор идемпотентен ([`prior`]): ключ с нашим значением (или с
//!   адресом посредника на другом порту или с другим ключом) хранит прежний `saved`, изменённый
//!   пользователем — становится новым прежним значением. Файл, изменённый между включениями,
//!   побайтно уже не вернуть: копия забывается (`backup` пуст), возврат — по ключам **[решение
//!   исполнителя M9.1]**.
//! - **Смена порта или ключа [решение контроллера M9.1]** (рецензия задачи 9, M4): включение
//!   любого агента (и `zam init --proxy on`) переписывает адреса всех включённых агентов
//!   ([`stale`]): порт и отпечаток ключа в `agents.json` — те, что в адресах их настроек. Сбой
//!   записи — порт и отпечаток прежние: следующее включение переписывает снова. Сбой плана
//!   неназванного агента — предупреждение и пропуск, названные включаются, порт и отпечаток
//!   прежние.
//! - **Файл включённого агента [решение контроллера M9.1]** ([`target_path`]): записанный при
//!   включении (`file` в `agents.json`), а не по текущему окружению: смена `CLAUDE_CONFIG_DIR`,
//!   `CODEX_HOME`, `KIMI_CODE_HOME` не переносит включение; у названного агента с другим
//!   каталогом — предупреждение «сначала выключите» (рецензия задачи 9, раунд 2, B).
//! - **Прокси агента** (§4.3; решение контроллера M9.1 i:01M9B5DQ71EPKADBGVHSW6BCAN): сеть
//!   агента — тем же разбором, что у посредника (`net::unfit_proxy`: файл агента, окружение
//!   команды, `NO_PROXY` для вышестоящих адресов плана). SOCKS или неразбираемый адрес —
//!   предупреждение без значения прокси, агент не включается (файлы не трогаются), остальные
//!   включаются; уже включённый — только предупреждение **[решение исполнителя M9.1]**. Такие
//!   агенты — в [`Enabled::refused`]; код выхода — у вызывающего: `zam proxy enable` без агента —
//!   0, а включать нечего — 1 без записи файлов (как Kimi Code без подписки); с названным агентом
//!   — 1 после включения остальных; `zam init --proxy on` — 1 после итога, без флага —
//!   предупреждение. Проверка — раньше ошибок плана: прокси SOCKS в `.env` Codex без петли в
//!   `NO_PROXY` — отказ SOCKS, а не подсказка строки `NO_PROXY`.
//! - Вид входа Codex (`codex login status`, до 10 с) — до блокировки (рецензия задачи 9, M2).
//! - `zam proxy enable` без агента пропускает Kimi Code без провайдера подписки с
//!   предупреждением, остальные включаются; включать нечего — код 1; уже включённый пропущенный
//!   Kimi Code оставляет порт и отпечаток прежними; названный `kimi` — отказ (рецензия задачи 9,
//!   M3).
//! - Забытая копия (`backup` очищается) удаляется с диска: в копии Kimi Code бывает `api_key`
//!   **[решение контроллера M9.1]**.
//! - **Выключение** ([`disable`]): файл не менялся после включения (sha256 = `sha_after`) —
//!   побайтно из копии (файла до включения не было — удаляется, [`AgentEntry::created`]); иначе
//!   по ключам ([`keys::revert_keys`], Kimi Code — [`kimi::revert`]): текущее = наше — прежнее,
//!   иначе строка «ключ … изменён после включения — не трогаю». В записи агента остаются
//!   `upstream` и `kimi_hosts`: их ждут идущие сессии (`route` не смотрит `enabled`). Сбой одного
//!   агента не останавливает остальных.
//! - Правки — под блокировкой `agents.lock` (ожидание до 10 с): `zam proxy enable|disable`, `zam
//!   init --proxy` и аварийный возврат хуком (задача 10) не перетирают записи друг друга
//!   **[решение исполнителя M9.1]**. Включение под ней же, до первой записи, снимает аварийную
//!   отметку `failed.json` (решение контроллера M9.1): иначе хук с аварийным возвратом выключил
//!   бы только что включённых.
//! - Адрес посредника `http://127.0.0.1:<порт>/k/<32 hex>…` ([`is_loop_url`]) не бывает прежним
//!   значением и вышестоящим адресом: сбой между записью файла и `agents.json` не замыкает
//!   посредник сам на себя **[решение исполнителя M9.1]**.
//! - Строки отчёта с [`WARN`] вызывающий выводит в stderr, прочие — в stdout.
pub mod claude;
pub mod codex;
pub mod files;
pub mod keys;
pub mod kimi;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::agents_file::{AGENTS_V, AgentEntry, AgentsFile, read_agents, write_agents};
use super::net;
use super::paths::ProxyPaths;
use super::route::{self, UpstreamKind};
use crate::client::CliError;
use crate::cmd::hook::Agent;
use crate::cmd::hook::cache::now_rfc3339;
use keys::{TomlKeys, revert_keys, sha256_hex, toml_doc};

/// Агенты посредника.
pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Kimi];
/// Начало строки-предупреждения отчёта (вызывающий выводит её в stderr).
pub const WARN: &str = "предупреждение: ";

/// Имя агента для строк отчёта.
pub fn title(a: Agent) -> &'static str {
    match a {
        Agent::Claude => "Claude Code",
        Agent::Codex => "Codex",
        Agent::Kimi => "Kimi Code",
    }
}

/// Файл настроек агента, который правит `enable`: `settings.json` Claude Code, `config.toml`
/// Codex и Kimi Code в каталоге агента (`net::agent_dir`: `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
/// `KIMI_CODE_HOME` из `env`, иначе под `home`).
pub fn settings_path(agent: Agent, home: &Path, env: &[(String, String)]) -> PathBuf {
    let name = match agent {
        Agent::Claude => "settings.json",
        Agent::Codex | Agent::Kimi => "config.toml",
    };
    net::agent_dir(agent, home, env).join(name)
}

/// Агент установлен: есть его каталог (Kimi Code — `config.toml`: провайдер подписки только в
/// нём) **[решение исполнителя M9.1]**.
pub fn installed(agent: Agent, home: &Path, env: &[(String, String)]) -> bool {
    match agent {
        Agent::Kimi => settings_path(agent, home, env).is_file(),
        Agent::Claude | Agent::Codex => net::agent_dir(agent, home, env).is_dir(),
    }
}

/// Данные включения.
pub struct Ctx<'a> {
    /// Домашний каталог пользователя.
    pub home: &'a Path,
    /// Переменные прокси и каталогов агентов процесса (`net::process_env`).
    pub env: Vec<(String, String)>,
    /// Порт посредника.
    pub port: u16,
    /// Ключ установки.
    pub key: &'a str,
}

impl Ctx<'_> {
    /// Начало адресов посредника: `http://127.0.0.1:<порт>/k/<ключ>`.
    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}/k/{}", self.port, self.key)
    }
}

/// План правки файла настроек одного агента.
pub struct Change {
    /// Новый текст файла.
    pub text: String,
    /// Прежние значения ключей (`None` — ключа не было).
    pub saved: BTreeMap<String, Option<String>>,
    /// Значения тех же ключей в файле до правки: при первом включении расходятся с `saved` —
    /// в файле уже наши значения (сбой между записью файла и `agents.json`), и копия файла не
    /// годится для побайтного возврата.
    pub before: BTreeMap<String, Option<String>>,
    /// Наши значения ключей (у таблиц — отпечаток [`keys::table_sha`]).
    pub ours: BTreeMap<String, String>,
    /// Вышестоящий адрес пользователя (Claude Code, Codex; `None` — умолчание маршрута).
    pub upstream: Option<String>,
    /// Kimi Code: хост → базовый адрес.
    pub kimi_hosts: BTreeMap<String, String>,
    /// Строки отчёта (предупреждения — с [`WARN`]).
    pub notes: Vec<String>,
}

/// Адрес посредника на петле: `http://<localhost или loopback IP>:<порт>/k/<32 hex>`, дальше
/// конец или `/`. Схема и хост — без учёта регистра.
pub fn is_loop_url(v: &str) -> bool {
    let Ok(uri) = v.trim().parse::<ureq::http::Uri>() else {
        return false;
    };
    if !uri
        .scheme_str()
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http"))
        || uri.port_u16().is_none()
    {
        return false;
    }
    let host = uri
        .host()
        .unwrap_or("")
        .trim_start_matches('[')
        .trim_end_matches(']');
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !loopback {
        return false;
    }
    let path = uri.path();
    let Some(rest) = path.strip_prefix("/k/") else {
        return false;
    };
    let hex = rest.bytes().take_while(u8::is_ascii_hexdigit).count();
    hex == 32 && (rest.len() == 32 || rest[32..].starts_with('/'))
}

/// Текущее значение адреса как прежнее: адрес посредника — `None` (см. модуль).
pub fn clean_url(v: &str) -> Option<String> {
    (!is_loop_url(v)).then(|| v.to_string())
}

/// Прежнее значение ключа `key` при текущем `cur`: ключ наш у включённого агента `prev`, а
/// текущее — наше или похоже на наше (`clean` его меняет: адрес посредника с другим портом) —
/// прежний `saved`; иначе текущее через `clean`. Пустое значение — тоже значение.
pub fn prior(
    prev: Option<&AgentEntry>,
    key: &str,
    cur: Option<&str>,
    clean: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let cleaned = cur.and_then(&clean);
    if let Some(e) = prev.filter(|e| e.enabled)
        && let Some(ours) = e.ours.get(key)
        && let Some(c) = cur
        && (c == ours || cleaned.as_deref() != Some(c))
    {
        return e.saved.get(key).cloned().flatten();
    }
    cleaned
}

/// Включённые агенты, чьи адреса посредника в настройках — с другим портом или ключом установки,
/// чем `port` и `key` (`None` — ключа ещё нет, будет новый): `agents.json` хранит порт и
/// отпечаток ключа этих адресов (см. модуль) **[решение контроллера M9.1]**.
pub fn stale(af: &AgentsFile, port: u16, key: Option<&str>) -> Vec<Agent> {
    let same = af.port == port && key.is_some_and(|k| af.key_sha == sha256_hex(k.as_bytes()));
    if same {
        return Vec::new();
    }
    ALL.into_iter()
        .filter(|a| af.agents.get(a.name()).is_some_and(|e| e.enabled))
        .collect()
}

/// Агенты `agents` без повторов, в порядке списка.
fn unique(agents: &[Agent]) -> Vec<Agent> {
    let mut out: Vec<Agent> = Vec::new();
    for &a in agents {
        if !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// Аргумент `zam proxy enable|disable` агента (для подсказок).
pub fn arg(a: Agent) -> &'static str {
    match a {
        Agent::Claude => "claude",
        Agent::Codex => "codex",
        Agent::Kimi => "kimi",
    }
}

/// Файл настроек агента для `enable`: у включённого — записанный в `agents.json` (`e.file`), а
/// не по текущему окружению (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `KIMI_CODE_HOME` могли смениться),
/// иначе — [`settings_path`] (рецензия задачи 9, раунд 2, B) **[решение контроллера M9.1]**.
pub fn target_path(
    agent: Agent,
    af: &AgentsFile,
    home: &Path,
    env: &[(String, String)],
) -> PathBuf {
    match af
        .agents
        .get(agent.name())
        .filter(|e| e.enabled && !e.file.is_empty())
    {
        Some(e) => PathBuf::from(&e.file),
        None => settings_path(agent, home, env),
    }
}

/// Вид входа Codex до блокировки (см. модуль): `agents.json` и `config.toml` Codex — без
/// блокировки, только чтобы понять, нужен ли `codex login status`; сбой их чтения — `None` (его
/// покажет план под блокировкой).
fn codex_login(ctx: &Ctx, paths: &ProxyPaths) -> Result<Option<codex::Login>, CliError> {
    let af = read_agents(paths).unwrap_or_default();
    let path = target_path(Agent::Codex, &af, ctx.home, &ctx.env);
    match files::read_text(&path) {
        Ok(old) => codex::login_for(af.agents.get(Agent::Codex.name()), old.as_deref()),
        Err(_) => Ok(None),
    }
}

/// Итог включения ([`enable`]).
#[derive(Debug, Default)]
pub struct Enabled {
    /// Строки отчёта (предупреждения — с [`WARN`]).
    pub lines: Vec<String>,
    /// Названные агенты, которых включение не взяло: прокси агента SOCKS или его адрес не
    /// разбирается (§4.3). Код выхода решает вызывающий (см. модуль).
    pub refused: Vec<Agent>,
}

/// Вышестоящие адреса агента `agent` после включения — как их возьмёт посредник
/// (`route::upstream_base`): по плану `ch` (свой адрес пользователя, вид входа Codex, хосты Kimi
/// Code); без плана (план не удался) — умолчания маршрутов агента.
fn upstream_urls(agent: Agent, ch: Option<&Change>) -> Vec<String> {
    let entry = AgentEntry {
        upstream: ch.and_then(|c| c.upstream.clone()),
        kimi_hosts: ch.map(|c| c.kimi_hosts.clone()).unwrap_or_default(),
        ..AgentEntry::default()
    };
    let kinds = match (agent, ch) {
        (Agent::Claude, _) => vec![UpstreamKind::Claude],
        (Agent::Codex, Some(c)) => vec![codex::route_kind(c)],
        (Agent::Codex, None) => vec![UpstreamKind::CodexBackend, UpstreamKind::CodexV1],
        (Agent::Kimi, _) => entry
            .kimi_hosts
            .keys()
            .map(|h| UpstreamKind::Kimi { host: h.clone() })
            .collect(),
    };
    let af = AgentsFile {
        agents: BTreeMap::from([(agent.name().to_string(), entry)]),
        ..AgentsFile::default()
    };
    kinds
        .iter()
        .filter_map(|k| route::upstream_base(&af, k).ok())
        .collect()
}

/// Прокси агента `agent` (файл настроек `path`, `agents.json` до включения `af`, план `ch`) не
/// годится посреднику ([`net::unfit_proxy`]): строка отчёта без значения прокси; годится — `None`.
/// `was_on` — агент уже включён: его запросы через посредник получат ответ 502, если посредник
/// видит тот же прокси (вывод мог взяться из окружения команды, а у `serve` оно своё; решение
/// контроллера M9.1 i:01M9BM7MK4EZHS44K8J039758T).
fn unfit_line(
    ctx: &Ctx,
    agent: Agent,
    path: &Path,
    af: &AgentsFile,
    ch: Option<&Change>,
    was_on: bool,
) -> Option<String> {
    let dir = path.parent()?;
    let (unfit, src) = net::unfit_proxy(agent, dir, &ctx.env, af, &upstream_urls(agent, ch))?;
    let what = match unfit {
        net::Unfit::Socks => "прокси агента SOCKS",
        net::Unfit::Unparsed => "адрес прокси агента не разбирается",
    };
    let tail = if was_on {
        format!(
            "его запросы через посредник получат ответ 502, если посредник видит тот же прокси; \
             вернуть агента на прямой путь: zam proxy disable {}",
            arg(agent)
        )
    } else {
        "агент остаётся на прямом пути".to_string()
    };
    Some(format!(
        "{}: {what} ({} или окружение) — посредник поддерживает только HTTP(S)-прокси; {tail}",
        title(agent),
        src.display()
    ))
}

/// План одного агента.
enum Planned {
    /// Прежний текст файла и план правки.
    Ready(Option<String>, Change),
    /// Пропущен (Kimi Code без провайдера подписки при `zam proxy enable` без агента): строка
    /// отчёта.
    Skip(String),
}

/// План агента `agent` с файлом `path` (запись агента `prev`, вид входа Codex `login`); `soft` —
/// Kimi Code без провайдера подписки пропускается.
fn plan_one(
    ctx: &Ctx,
    agent: Agent,
    prev: Option<&AgentEntry>,
    path: &Path,
    login: Option<codex::Login>,
    soft: bool,
) -> Result<Planned, CliError> {
    let old = files::read_text(path).map_err(CliError::config)?;
    if soft
        && agent == Agent::Kimi
        && let Some(why) = kimi::unfit(path, old.as_deref())
    {
        return Ok(Planned::Skip(why));
    }
    let change = match agent {
        Agent::Claude => claude::plan(ctx, prev, path, old.as_deref())?,
        Agent::Codex => codex::plan(ctx, prev, path, old.as_deref(), login)?,
        Agent::Kimi => kimi::plan(ctx, prev, path, old.as_deref())?,
    };
    Ok(Planned::Ready(old, change))
}

/// Направить агентов `agents` через посредник на порту `port` с ключом установки `key` (см.
/// модуль): строки отчёта и названные агенты с прокси SOCKS, которых включение не взяло; файл
/// названного агента, который не читается или не проходит проверку, — ошибка без записи файлов
/// агентов. `soft_kimi` — `zam proxy enable` без агента: Kimi Code без провайдера подписки
/// пропускается с предупреждением, а не включён ни один названный — код 1.
pub fn enable(
    home: &Path,
    agents: &[Agent],
    port: u16,
    key: &str,
    soft_kimi: bool,
) -> Result<Enabled, CliError> {
    let paths = ProxyPaths::new(home);
    let ctx = Ctx {
        home,
        env: net::process_env(),
        port,
        key,
    };
    let named = unique(agents);
    let login = if named.contains(&Agent::Codex) {
        codex_login(&ctx, &paths)?
    } else {
        None
    };
    let _lock = files::lock(&paths)?;
    let mut af = read_agents(&paths).map_err(|e| CliError::config(e.to_string()))?;
    // Kimi Code после аварийного возврата: сначала файл — как до включения, затем включение с
    // новой копией (поправка 0.0.37-m9.1.1); не вернулся — отказ без записи. Запись агента — сразу:
    // сбой плана дальше не оставит её «переведённой» при возвращённом файле
    let mut lines = Vec::new();
    let mut undone = false;
    for agent in &named {
        let Some(e) = af.agents.get_mut(agent.name()).filter(|e| e.retargeted) else {
            continue;
        };
        let (mut l, keep_backup) = revert(*agent, e)
            .map_err(|why| CliError::config(format!("{}: {why}", title(*agent))))?;
        lines.append(&mut l);
        clear_entry(e, keep_backup);
        undone = true;
    }
    if undone {
        write_agents(&paths, &af)
            .map_err(|e| CliError::config(format!("{}: {e}", paths.agents().display())))?;
    }
    let before = af.clone();
    // названные и включённые с прежним портом или ключом
    let mut list: Vec<(Agent, bool)> = named.iter().map(|a| (*a, true)).collect();
    for a in stale(&af, port, Some(key)) {
        if !named.contains(&a) {
            list.push((a, false));
        }
    }
    // 1. план: всё читается и проверяется до первой записи
    let mut plans = Vec::new();
    // порт и отпечаток ключа можно записать: адреса всех включённых будут с ними
    let mut all_current = true;
    let mut named_ready = 0;
    let mut skipped = Vec::new();
    let mut refused = Vec::new();
    for (agent, is_named) in list {
        let prev = af.agents.get(agent.name());
        let was_on = prev.is_some_and(|e| e.enabled);
        let path = target_path(agent, &af, home, &ctx.env);
        let here = settings_path(agent, home, &ctx.env);
        // каталога файла включённого агента нет (агент удалён, каталог перенесён): каталоги не
        // создаются; названный — отказ, неназванный — пропуск, порт и отпечаток ключа прежние
        // (решение контроллера M9.1, рецензия задачи 9, раунд 2, b)
        if was_on && !path.parent().is_some_and(Path::is_dir) {
            let dir = path.parent().unwrap_or(&path).display().to_string();
            if is_named {
                return Err(CliError::config(format!(
                    "{}: каталог {dir} не найден (включён для {}) — выключите: zam proxy disable {}",
                    title(agent),
                    path.display(),
                    arg(agent)
                )));
            }
            lines.push(format!(
                "{WARN}{}: каталог {dir} не найден — адреса посредника не обновлены; выключите: \
                 zam proxy disable {}",
                title(agent),
                arg(agent)
            ));
            all_current = false;
            continue;
        }
        if is_named && path != here {
            lines.push(format!(
                "{WARN}{}: включён для {}; сначала выключите (zam proxy disable {}), чтобы \
                 перенести на {}",
                title(agent),
                path.display(),
                arg(agent),
                here.display()
            ));
        }
        let login = if is_named { login } else { None };
        let planned = plan_one(&ctx, agent, prev, &path, login, soft_kimi && is_named);
        // прокси агента SOCKS или не разбирается (§4.3; решение контроллера M9.1
        // i:01M9B5DQ71EPKADBGVHSW6BCAN) — раньше ошибок плана (прокси Codex без петли в
        // `NO_PROXY`): такой агент не включается, остальные включаются; уже включённый остаётся
        // включённым с предупреждением **[решение исполнителя M9.1]**
        let ch = match &planned {
            Ok(Planned::Ready(_, ch)) => Some(ch),
            _ => None,
        };
        if let Some(why) = unfit_line(&ctx, agent, &path, &af, ch, was_on) {
            lines.push(format!("{WARN}{why}"));
            if !was_on {
                skipped.push(why);
                refused.push(agent);
                continue;
            }
        }
        match planned {
            Ok(Planned::Ready(old, change)) => {
                named_ready += usize::from(is_named);
                plans.push((agent, path, old, change));
            }
            Ok(Planned::Skip(why)) => {
                lines.push(format!("{WARN}{why}"));
                skipped.push(why);
                // уже включённый: его адреса — с прежним портом и ключом
                // **[решение контроллера M9.1]**
                all_current &= !was_on;
            }
            // включённый с прежним портом или ключом, не названный: его сбой не роняет
            // названных, порт и отпечаток ключа — прежние (следующее включение повторит)
            // **[решение контроллера M9.1]**
            Err(e) if !is_named => {
                let prefix = format!("{}: ", title(agent));
                let detail = e.msg.strip_prefix(&prefix).unwrap_or(&e.msg);
                lines.push(format!(
                    "{WARN}{}: адреса посредника с прежним портом или ключом не обновлены — {}; \
                     исправьте и повторите zam proxy enable",
                    title(agent),
                    detail
                ));
                all_current = false;
            }
            Err(e) => return Err(e),
        }
    }
    // `zam proxy enable` без агента, а включать нечего — код 1, файлы не трогаются
    // **[решение контроллера M9.1]**
    if soft_kimi && named_ready == 0 {
        return Err(CliError::config(format!(
            "не включён ни один агент: {}",
            skipped.join("; ")
        )));
    }
    // названные не включены (прокси SOCKS), переписывать нечего — без записи и без снятия
    // аварийной отметки: включать нечего
    if plans.is_empty() && !refused.is_empty() {
        return Ok(Enabled { lines, refused });
    }
    // аварийная отметка `failed.json` снимается под той же блокировкой, до записи: хук с
    // аварийным возвратом, ждущий `agents.lock`, после неё не выключит только что включённых
    // (решение контроллера M9.1); не снялась — отказ без записи (иначе следующий хук выключил бы)
    super::supervise::clear_failed_locked(&paths).map_err(|e| {
        CliError::config(format!(
            "аварийная отметка {} не снята: {e}",
            paths.failed().display()
        ))
    })?;
    // 2. запись; сбой — записанное до него остаётся в agents.json
    let mut failed = None;
    let mut applied = 0;
    for (agent, path, old, change) in plans {
        match apply(&mut af, agent, &path, old.as_deref(), change, port) {
            Ok(mut l) => {
                lines.append(&mut l);
                applied += 1;
            }
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
    }
    // порт и отпечаток ключа — те, что в адресах всех включённых: только без сбоя и пропуска
    if applied > 0 && failed.is_none() && all_current {
        af.v = AGENTS_V;
        af.port = port;
        af.key_sha = sha256_hex(key.as_bytes());
    }
    if af != before {
        write_agents(&paths, &af)
            .map_err(|e| CliError::config(format!("{}: {e}", paths.agents().display())))?;
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(Enabled { lines, refused }),
    }
}

/// Забыть копию файла настроек до включения: файл копии удаляется (в копии Kimi Code бывает
/// `api_key`), поле очищается (рецензия задачи 9, раунд 2) **[решение контроллера M9.1]**.
/// Удаляется только файл с суффиксом [`files::BACKUP_SUFFIX`]: путь — из `agents.json`.
fn forget_backup(e: &mut AgentEntry) {
    if e.backup.ends_with(files::BACKUP_SUFFIX) {
        let _ = std::fs::remove_file(&e.backup);
    }
    e.backup.clear();
}

/// Записать план `ch` агента `agent` (файл `path`, прежний текст `old`) и его запись в `af`.
fn apply(
    af: &mut AgentsFile,
    agent: Agent,
    path: &Path,
    old: Option<&str>,
    ch: Change,
    port: u16,
) -> Result<Vec<String>, CliError> {
    let io = |e: std::io::Error| CliError::config(format!("{}: {e}", path.display()));
    let prev = af.agents.get(agent.name()).cloned();
    let was_on = prev.as_ref().is_some_and(|e| e.enabled);
    let mut e = prev.unwrap_or_default();
    if !was_on {
        forget_backup(&mut e);
        e.created = old.is_none();
        // в файле уже наши значения — копии нет, возврат по ключам **[решение исполнителя M9.1]**
        let faithful = ch.saved.iter().all(|(k, v)| ch.before.get(k) == Some(v));
        if let Some(t) = old.filter(|_| faithful) {
            e.backup = files::write_backup(path, t.as_bytes())
                .map_err(io)?
                .display()
                .to_string();
        }
        e.enabled_at = now_rfc3339();
    } else if old.map(|t| sha256_hex(t.as_bytes())).as_deref() != Some(e.sha_after.as_str()) {
        // файл менялся после прошлого включения: копия — уже не он без наших ключей
        forget_backup(&mut e);
        e.created = old.is_none();
    }
    let changed = old != Some(ch.text.as_str());
    if changed {
        files::write_settings(path, ch.text.as_bytes()).map_err(io)?;
    }
    e.enabled = true;
    e.auto_disabled = None;
    e.file = path.display().to_string();
    e.saved = ch.saved;
    let default_model = ch.ours.get("default_model").cloned();
    e.ours = ch.ours;
    e.sha_after = sha256_hex(ch.text.as_bytes());
    e.upstream = ch.upstream;
    e.kimi_hosts.extend(ch.kimi_hosts);
    af.agents.insert(agent.name().to_string(), e);
    let mut lines = ch.notes;
    lines.push(if changed {
        format!(
            "{}: {} — новые сессии агента идут к API модели через посредник (127.0.0.1:{port})",
            title(agent),
            path.display()
        )
    } else {
        format!(
            "{}: уже через посредник ({} не изменён)",
            title(agent),
            path.display()
        )
    });
    if agent == Agent::Kimi
        && let Some(model) = default_model
    {
        lines.push(format!(
            "Kimi Code: новая сессия — kimi -m {model}; уже запущенный процесс не переключается"
        ));
        lines.push(format!(
            "Kimi Code: существующая сессия — kimi --session <id> -m {model}"
        ));
    }
    Ok(lines)
}

/// Итог аварийного возврата из копий при нечитаемом `agents.json`.
pub(crate) struct BackupFallback {
    /// Строки отчёта по каждому установленному агенту.
    pub(crate) lines: Vec<String>,
    /// Агенты, файл которых восстановлен, а копия удалена.
    pub(crate) returned: Vec<Agent>,
    /// Агенты, которых восстановить не удалось.
    pub(crate) left: Vec<Agent>,
}

impl BackupFallback {
    /// Обычный отчёт выключения: хотя бы один невозвращённый агент — ошибка со всеми строками.
    pub(crate) fn into_result(self) -> Result<Vec<String>, CliError> {
        if self.left.is_empty() {
            Ok(self.lines)
        } else {
            Err(CliError::config(self.lines.join("\n")))
        }
    }
}

/// Аварийный возврат без записей `agents.json`: восстановить файлы установленных агентов из
/// `<файл>.zam-proxy.bak`. Повреждённый реестр не перезаписывается: без него нельзя достоверно
/// отличить включённого агента от оставленной пользователем копии.
pub(crate) fn disable_from_backups(
    home: &Path,
    agents: &[Agent],
    read_error: &str,
) -> BackupFallback {
    let env = net::process_env();
    let mut out = BackupFallback {
        lines: vec![format!(
            "{WARN}agents.json не читается ({read_error}) — возвращаю файлы настроек из копий"
        )],
        returned: Vec::new(),
        left: Vec::new(),
    };
    for agent in unique(agents) {
        if !installed(agent, home, &env) {
            continue;
        }
        let settings = settings_path(agent, home, &env);
        let backup = files::backup_path(&settings);
        let restored = match files::read_bytes(&backup) {
            Ok(Some(bytes)) => files::write_settings(&settings, &bytes)
                .map_err(|e| e.to_string())
                .and_then(|()| std::fs::remove_file(&backup).map_err(|e| e.to_string())),
            Ok(None) => Err(format!("копии {} нет", backup.display())),
            Err(e) => Err(e),
        };
        match restored {
            Ok(()) => {
                out.lines.push(format!(
                    "{}: {} — прежний файл из копии {}, запросы к API модели напрямую",
                    title(agent),
                    settings.display(),
                    backup.display()
                ));
                out.returned.push(agent);
            }
            Err(e) => {
                out.lines.push(format!(
                    "ошибка: {}: {} не восстановлен из {}: {e}",
                    title(agent),
                    settings.display(),
                    backup.display()
                ));
                out.left.push(agent);
            }
        }
    }
    out
}

/// Вернуть агентов `agents` на прямой путь к API модели (см. модуль); `auto_reason` —
/// аварийный возврат (§9.4, причина — в `auto_disabled`). Сбой агента — ошибка со всеми строками
/// отчёта, остальные агенты возвращены. При нечитаемом `agents.json` аварийный возврат использует
/// только копии файлов и сохраняет повреждённый реестр для разбора человеком.
pub fn disable(
    home: &Path,
    agents: &[Agent],
    auto_reason: Option<&str>,
) -> Result<Vec<String>, CliError> {
    let _lock = files::lock(&ProxyPaths::new(home))?;
    disable_locked(home, agents, auto_reason)
}

/// [`disable`] под уже взятой блокировкой `agents.lock` (аварийный возврат хуком берёт её с
/// коротким ожиданием сам, решение контроллера M9.1).
pub fn disable_locked(
    home: &Path,
    agents: &[Agent],
    auto_reason: Option<&str>,
) -> Result<Vec<String>, CliError> {
    let paths = ProxyPaths::new(home);
    let mut af = match read_agents(&paths) {
        Ok(af) => af,
        Err(e) if auto_reason.is_some() => {
            return disable_from_backups(home, agents, &e.to_string()).into_result();
        }
        Err(e) => return Err(CliError::config(e.to_string())),
    };
    let before = af.clone();
    let mut lines = Vec::new();
    let mut failed = false;
    for agent in unique(agents) {
        let Some(e) = af.agents.get_mut(agent.name()) else {
            lines.push(format!("{}: не включён", title(agent)));
            continue;
        };
        // аварийный возврат уже сделан: повторный — ничего; явное выключение — полный возврат
        // переведённого Kimi Code и снятие отметки (поправка 0.0.37-m9.1.1)
        if !e.enabled && (auto_reason.is_some() || !e.retargeted) {
            let cleared = auto_reason.is_none() && e.auto_disabled.take().is_some();
            lines.push(if cleared {
                format!(
                    "{}: не включён; отметка аварийного возврата снята",
                    title(agent)
                )
            } else {
                format!("{}: не включён", title(agent))
            });
            continue;
        }
        // аварийный возврат Kimi Code — провайдер посредника на прямой адрес: Kimi перечитывает
        // config.toml, и открытые сессии с моделью zam/… иначе перестали бы отвечать (Д7 живой
        // проверки 2026-12-09); не вышло — полный возврат
        if let Some(why) = auto_reason.filter(|_| agent == Agent::Kimi) {
            match retarget_kimi(e) {
                Ok(line) => {
                    lines.push(line);
                    e.enabled = false;
                    e.auto_disabled = Some(why.to_string());
                    e.retargeted = true;
                    continue;
                }
                Err(not) => lines.push(format!(
                    "{WARN}{}: провайдер посредника не переведён на прямой адрес ({not}) — \
                     полный возврат файла",
                    title(agent)
                )),
            }
        }
        match revert(agent, e) {
            Ok((mut l, keep_backup)) => {
                lines.append(&mut l);
                clear_entry(e, keep_backup);
                e.auto_disabled = auto_reason.map(str::to_string);
            }
            Err(why) => {
                failed = true;
                lines.push(format!("ошибка: {}: {why}", title(agent)));
            }
        }
    }
    if af != before {
        write_agents(&paths, &af)
            .map_err(|e| CliError::config(format!("{}: {e}", paths.agents().display())))?;
    }
    if failed {
        return Err(CliError::config(lines.join("\n")));
    }
    Ok(lines)
}

/// Запись агента после возврата файла: на прямом пути, без наших ключей и отпечатков. Файла
/// настроек нет (`keep_backup`) — копия до включения остаётся на диске (единственная), её путь — в
/// строке отчёта (решение контроллера M9.1, рецензия задачи 9, раунд 2, a).
fn clear_entry(e: &mut AgentEntry, keep_backup: bool) {
    e.enabled = false;
    e.saved.clear();
    e.ours.clear();
    e.sha_after.clear();
    if keep_backup {
        e.backup.clear();
    } else {
        forget_backup(e);
    }
    e.created = false;
    e.retargeted = false;
}

/// Аварийный возврат Kimi Code ([`kimi::retarget`]): провайдер посредника — на прямой адрес, файл
/// записан, в записи — отпечаток нового провайдера. Файл не менялся после включения — отпечаток
/// файла новый (полный возврат потом — побайтно из копии); менялся — прежний (возврат по ключам).
/// Строка отчёта или что не так.
fn retarget_kimi(e: &mut AgentEntry) -> Result<String, String> {
    let path = PathBuf::from(&e.file);
    let bytes = files::read_bytes(&path)?.ok_or_else(|| format!("{} нет", path.display()))?;
    let unchanged = sha256_hex(&bytes) == e.sha_after;
    let text = String::from_utf8(bytes).map_err(|_| "не UTF-8".to_string())?;
    let (new, provider_sha) = kimi::retarget(&path, &text)?;
    files::write_settings(&path, new.as_bytes()).map_err(|err| err.to_string())?;
    e.ours
        .insert(keys::toml_key(&["providers", "zam-kimi"]), provider_sha);
    if unchanged {
        e.sha_after = sha256_hex(new.as_bytes());
    }
    Ok(format!(
        "{}: {} — провайдер zam-kimi направлен прямо к API модели: открытые сессии с моделями \
         zam/… продолжают работу мимо посредника; вернуть файл как был — zam proxy disable kimi",
        title(Agent::Kimi),
        path.display()
    ))
}

/// Вернуть файл настроек включённого агента `agent` по его записи `e` (см. модуль): строки
/// отчёта и признак «копию до включения не удалять» (файла настроек нет, копия — единственное,
/// что от него осталось).
fn revert(agent: Agent, e: &AgentEntry) -> Result<(Vec<String>, bool), String> {
    let path = PathBuf::from(&e.file);
    let shown = path.display();
    let io = |e: std::io::Error| format!("{shown}: {e}");
    let direct = "запросы к API модели напрямую (новые сессии агента)";
    let cur = files::read_bytes(&path)?;
    if let Some(bytes) = &cur
        && sha256_hex(bytes) == e.sha_after
    {
        if e.created {
            std::fs::remove_file(&path).map_err(io)?;
            return Ok((
                vec![format!(
                    "{}: {shown} удалён (его создал zam proxy enable) — {direct}",
                    title(agent)
                )],
                false,
            ));
        }
        let bak = PathBuf::from(&e.backup);
        if !e.backup.is_empty()
            && let Some(old) = files::read_bytes(&bak)?
        {
            files::write_settings(&path, &old).map_err(io)?;
            let _ = std::fs::remove_file(&bak);
            return Ok((
                vec![format!(
                    "{}: {shown} — прежний файл из копии, {direct}",
                    title(agent)
                )],
                false,
            ));
        }
    }
    let mut notes = Vec::new();
    let Some(bytes) = cur else {
        let bak = Path::new(&e.backup);
        let kept = !e.backup.is_empty() && bak.is_file();
        notes.push(if kept {
            format!(
                "{WARN}{}: {shown} нет — возвращать нечего; копия файла до включения сохранена: \
                 {}",
                title(agent),
                bak.display()
            )
        } else {
            format!("{WARN}{}: {shown} нет — возвращать нечего", title(agent))
        });
        return Ok((notes, kept));
    };
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown}: не UTF-8"))?;
    let new = match agent {
        Agent::Claude => claude::revert(&text, &e.ours, &e.saved, &mut notes)
            .map_err(|why| format!("{shown}: {why}"))?,
        Agent::Codex | Agent::Kimi => {
            let (bom, body, crlf) = crate::cmd::init::merge::toml_split(&text);
            let mut doc = toml_doc(&path, body).map_err(|e| e.msg)?;
            let changed = match agent {
                Agent::Kimi => kimi::revert(&mut doc, &e.ours, &e.saved, &mut notes),
                _ => revert_keys(
                    agent,
                    &mut TomlKeys(&mut doc),
                    &e.ours,
                    &e.saved,
                    &mut notes,
                ),
            };
            changed.then(|| crate::cmd::init::merge::toml_join(bom, &doc, crlf))
        }
    };
    if let Some(new) = new.filter(|n| *n != text) {
        files::write_settings(&path, new.as_bytes()).map_err(io)?;
    }
    notes.push(format!(
        "{}: {shown} — прежние значения ключей, {direct}",
        title(agent)
    ));
    Ok((notes, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Адрес посредника — HTTP на любом loopback с явным портом и ключом из 32 hex.
    #[test]
    fn loop_url_shape() {
        let k = "0123456789abcdef0123456789abcdef";
        assert!(is_loop_url(&format!("http://127.0.0.1:7811/k/{k}/claude")));
        assert!(is_loop_url(&format!("http://127.0.0.1:1/k/{k}")));
        for host in ["localhost", "LOCALHOST", "127.0.0.2", "[::1]"] {
            let url = format!("HTTP://{host}:7811/k/{k}/claude");
            assert!(is_loop_url(&url), "{url}");
            assert_eq!(clean_url(&url), None, "{url}");
        }
        for v in [
            format!("http://127.0.0.1:7811/k/{}/claude", &k[1..]),
            format!("http://127.0.0.1:/k/{k}/claude"),
            format!("https://127.0.0.1:7811/k/{k}/claude"),
            format!("http://127.0.0.1:7811/k/{k}x/claude"),
            "https://gw.example/anthropic".to_string(),
        ] {
            assert!(!is_loop_url(&v), "{v}");
        }
    }

    /// Прежнее значение: наш ключ (или адрес посредника) у включённого агента — прежний `saved`;
    /// правка пользователя — новое прежнее; выключенный — текущее, адрес посредника — `None`.
    #[test]
    fn prior_rules() {
        let k = "0123456789abcdef0123456789abcdef";
        let ours = format!("http://127.0.0.1:7811/k/{k}/claude");
        let other_port = format!("http://127.0.0.1:7812/k/{k}/claude");
        let mut e = AgentEntry {
            enabled: true,
            ..Default::default()
        };
        e.ours.insert("u".into(), ours.clone());
        e.saved
            .insert("u".into(), Some("https://gw.example".into()));
        let p = |e: &AgentEntry, cur: Option<&str>| prior(Some(e), "u", cur, clean_url);
        assert_eq!(p(&e, Some(&ours)).as_deref(), Some("https://gw.example"));
        assert_eq!(
            p(&e, Some(&other_port)).as_deref(),
            Some("https://gw.example")
        );
        assert_eq!(p(&e, Some("https://mine")).as_deref(), Some("https://mine"));
        assert_eq!(p(&e, None), None);
        e.enabled = false;
        assert_eq!(p(&e, Some(&ours)), None);
        assert_eq!(p(&e, Some("")).as_deref(), Some(""));
    }

    /// Рецензия задачи 9, M4: порт и отпечаток ключа те же — переписывать нечего; другой порт,
    /// другой ключ или ключа ещё нет — все включённые агенты (выключенные — нет).
    #[test]
    fn stale_by_port_and_key() {
        let k = "0123456789abcdef0123456789abcdef";
        let mut af = AgentsFile {
            port: 7811,
            key_sha: sha256_hex(k.as_bytes()),
            ..AgentsFile::default()
        };
        let on = AgentEntry {
            enabled: true,
            ..Default::default()
        };
        af.agents.insert("claude-code".into(), on.clone());
        af.agents.insert("kimi-code".into(), on);
        af.agents.insert("codex".into(), AgentEntry::default());
        assert!(stale(&af, 7811, Some(k)).is_empty());
        let all = vec![Agent::Claude, Agent::Kimi];
        assert_eq!(stale(&af, 7822, Some(k)), all);
        assert_eq!(stale(&af, 7811, Some(&k.replace('0', "f"))), all);
        assert_eq!(stale(&af, 7811, None), all);
    }
}
