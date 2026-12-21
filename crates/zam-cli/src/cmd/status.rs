//! `zam status`: сервер, токен, пользователь, решение (имя и GUID из solution.toml, имя реестра
//! при переименовании — M6.6 §9, замечание 23), роль в решении, число ожидающих запросов доступа
//! к решениям пользователя (M0, холодный старт ≤ 20 мс) и версия блока инструкции против версии
//! сервера (`GET /agent-setup`, §15.5) — у каждого агента проекта, у которого `zam init` пишет
//! блок (Claude Code — CLAUDE.local.md/CLAUDE.md, Codex и Kimi Code — AGENTS.md; агент
//! используется — как у строки «Встроенная память»; ни одного — Claude Code), строкой с именем
//! файла ([`AgentBlock`], M8.10: проект только с Codex или Kimi Code раньше сверялся как Claude
//! Code); устарел — одно напоминание на агента. M8.7 §2.6: строка «Хуки за 24 ч: вызовов N, срывов
//! по сроку M (x %)» с самыми частыми видами срывов — по счётчику хуков проекта
//! (`cache/hookstat-<YYYYMMDD>.jsonl`, [`crate::cmd::hook::stat`]; без сети, счётчика нет — строки
//! нет). M8.7 §7.1: строка «Встроенная память <агент>: …» у каждого используемого в проекте агента
//! — выключена (файл), включена (ключ выключения), по проекту не выключается (совет); без сети
//! ([`super::agent_memory::cli::project_agents`]). M8.9 §6.3: строка «Клиент: zam X» рядом с
//! версией сервера, сервер новее — «— доступна Y: zam update» (как `zam update --check`; в JSON —
//! `client {version, update_available}`), на платформе без выпусков — «— доступна Y: обновите
//! вручную» (как итог `zam update` там); сервер не ответил на `/health` — только версия клиента
//! (текстом, перед причиной в stderr). M8.10 §11, D48: имя машины для `X-Zam-Machine` — один раз за
//! команду ([`Http`]). M9.1 (задача 11): строка «Посредник памяти: работает (агенты: …) | не
//! запущен | выключен» (и «работает, но не ответил», «не опознан») и строки аварийного состояния
//! посредника — общая с `zam proxy status` функция состояния
//! [`crate::cmd::proxy::manage::observe`] (решение контроллера M9.1): файлы
//! `~/.zeroaimemory/proxy/` и запрос `/_zam/status` своему `serve` на 127.0.0.1 (не опознан — без
//! сети); в JSON — объект `proxy`. Аварийный возврат `zam status` не делает — только показывает
//! (решение контроллера M9.1); строки печатаются и когда сервер не ответил.
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::proxy::manage::{Observed, observe};
use super::{home_dir, missing_token, unbound_token_note, zam_env};
use crate::cli_help::russian;
use crate::client::{EXIT_CONFIG, EXIT_TOKEN, EXIT_UNREACHABLE, Timeouts, agent};
use crate::locate::{self, Flags, Found};
use crate::target::Solution;

fn source(src: &locate::Source, ru: bool) -> String {
    if !ru && let locate::Source::File(path) = src {
        return format!("file {}", path.display());
    }
    src.describe()
}

/// Запросы `zam status`: агент и имя машины для `X-Zam-Machine`, прочитанное один раз за команду
/// (M8.10 §11, D48; раньше — на каждый из до пяти запросов: окружение и `/etc/hostname`).
struct Http<'a> {
    agent: &'a ureq::Agent,
    machine: Option<String>,
}

impl<'a> Http<'a> {
    /// Имя машины — из окружения `env` ([`crate::client::machine_from`]), один раз.
    fn new(agent: &'a ureq::Agent, env: impl Fn(&str) -> Option<String>) -> Http<'a> {
        Http {
            agent,
            machine: crate::client::machine_from(env),
        }
    }

    /// GET; Ok((код, тело)) или текст сетевой ошибки (токен в нём не встречается). Заголовки
    /// клиента (`X-Zam-Client`, `X-Zam-Machine`, M8.9 §6.1) — как у прочих запросов `zam`.
    fn get(&self, url: &str, token: Option<&str>) -> Result<(u16, String), String> {
        let mut req = crate::client::attribute(self.agent.get(url), self.machine.as_deref());
        if let Some(t) = token {
            req = req.header("Authorization", format!("Bearer {t}"));
        }
        let mut resp = req.call().map_err(|e| e.to_string())?;
        let code = resp.status().as_u16();
        let body = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        Ok((code, body))
    }
}

pub fn run(flags: Flags, as_json: bool) -> u8 {
    let ru = russian();
    let cwd = std::env::current_dir().unwrap_or_default();
    let r = match locate::resolve(&flags, &zam_env(), &cwd, &home_dir()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return EXIT_CONFIG;
        }
    };
    let Some(url) = r.url else {
        eprintln!("{}", if ru { super::NO_URL } else { super::NO_URL_EN });
        return EXIT_CONFIG;
    };
    if let Err(e) = locate::check_url(&url.value) {
        eprintln!("{e}");
        return EXIT_CONFIG;
    }
    // ключ без адреса в домашнем конфиге — примечание с командой привязки (M7 §4.4)
    if let Some(u) = &r.unbound_token {
        let used = u.used.then_some(url.value.as_str());
        err_line!(
            ru,
            "note: {}",
            "примечание: {}",
            unbound_token_note(&u.mask, used)
        );
    }
    let solution = locate::find_solution(&cwd);
    // файл читается сразу: имя и GUID печатаются и без ответа /spaces
    let sol = solution.as_deref().map(|p| {
        crate::target::load_solution(p).map_err(|e| {
            let lead = format!("{}: ", p.display());
            e.msg.strip_prefix(&lead).unwrap_or(&e.msg).to_string()
        })
    });
    // в домашнем конфиге токены только других адресов — ошибка настройки до сети (M7 §4.4); у
    // `--json` — отчёт с полем `error` (сервер не спрашивался: версия «?»)
    if r.token.is_none() && r.other_server_keys {
        let e = missing_token(&url.value, true);
        if as_json {
            Report::new(url, None, solution, sol, "?".into(), "?".into()).print(true, Some(&e.msg));
        } else {
            if ru {
                eprintln!("{}", e.msg);
            } else {
                eprintln!(
                    "No token for {}. Credentials for other servers will not be sent. Use zam init to configure access.",
                    url.value
                );
            }
        }
        return e.code;
    }
    let agent = agent(Timeouts::Probe);
    let http = Http::new(&agent, |k| std::env::var(k).ok());

    // 1. сервер: /health без аутентификации
    let health = match http.get(&format!("{}/api/v1/health", url.value), None) {
        Ok((200, body)) => serde_json::from_str::<Value>(&body).ok(),
        Ok((code, _)) => {
            offline_client_line(as_json);
            err_line!(
                ru,
                "server {} returned HTTP {code} for /health",
                "сервер {} ответил HTTP {code} на /health",
                url.value
            );
            return EXIT_UNREACHABLE;
        }
        Err(e) => {
            offline_client_line(as_json);
            err_line!(
                ru,
                "server {} is unreachable: {e}",
                "сервер {} недоступен: {e}",
                url.value
            );
            return EXIT_UNREACHABLE;
        }
    };
    let field = |k: &str| {
        health
            .as_ref()
            .and_then(|h| h.get(k))
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string()
    };
    let mut rep = Report::new(
        url,
        r.token.clone(),
        solution,
        sol,
        field("version"),
        field("git"),
    );
    rep.hooks = hook_stat(&cwd);
    // агенты проекта — один обход: строка встроенной памяти и блоки инструкции
    let (agent_ids, states) =
        super::agent_memory::cli::project_agents(&super::agent_memory::cli::env_here());
    rep.agent_memory = states;

    // 2. токен: /spaces
    let Some(token) = r.token else {
        let e = missing_token(&rep.url.value, false);
        rep.print(
            as_json,
            Some(if as_json || ru {
                &e.msg
            } else {
                "No access token. Use zam init to connect to this server."
            }),
        );
        return e.code;
    };
    match http.get(
        &format!("{}/api/v1/spaces", rep.url.value),
        Some(&token.value),
    ) {
        Ok((200, body)) => {
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            rep.user = Some((str_of(&v["user"]["name"]), str_of(&v["user"]["id"])));
            rep.access = Some(str_of(&v["access"]));
            rep.pending = v["access_requests_pending"].as_u64();
            if let Some(Ok(s)) = &rep.sol {
                rep.role = Some(solution_role(
                    &http,
                    &rep.url.value,
                    &token.value,
                    &v,
                    &s.id,
                    as_json || ru,
                ));
                rep.registry_name = registry_name(&v, s);
            }
            rep.block = block_versions(&http, &rep.url.value, &token.value, &cwd, &agent_ids);
            rep.print(as_json, None);
            0
        }
        Ok((401 | 403, _)) => {
            rep.print(
                as_json,
                Some(if as_json || ru {
                    "токен отклонён сервером"
                } else {
                    "the server rejected the token"
                }),
            );
            EXIT_TOKEN
        }
        Ok((code, _)) => {
            err_line!(
                ru,
                "server returned HTTP {code} for /spaces",
                "сервер ответил HTTP {code} на /spaces"
            );
            EXIT_UNREACHABLE
        }
        Err(e) => {
            err_line!(
                ru,
                "server {} is unreachable: {e}",
                "сервер {} недоступен: {e}",
                rep.url.value
            );
            EXIT_UNREACHABLE
        }
    }
}

/// Роль пользователя в решении `guid`: из `/spaces`, иначе по ответу `/solutions/{guid}`.
fn solution_role(
    http: &Http<'_>,
    url: &str,
    token: &str,
    spaces: &Value,
    guid: &str,
    ru: bool,
) -> String {
    let found = spaces["spaces"]
        .as_array()
        .and_then(|l| l.iter().find(|s| s["agent_solution_id"] == guid));
    if let Some(s) = found {
        return match s["role"].as_str() {
            Some("member") => localized!(ru, "member ({})", "участник ({})", str_of(&s["access"])),
            Some("owner") => (if ru { "владелец" } else { "owner" }).into(),
            other => other.unwrap_or("?").to_string(),
        };
    }
    match http.get(&format!("{url}/api/v1/solutions/{guid}"), Some(token)) {
        Ok((200, body)) => serde_json::from_str::<Value>(&body)
            .map(|v| str_of(&v["role"]))
            .unwrap_or_else(|_| "?".into()),
        Ok((403, body)) => {
            let state = serde_json::from_str::<Value>(&body)
                .map(|v| str_of(&v["state"]))
                .unwrap_or_else(|_| "?".into());
            localized!(
                ru,
                "access denied (request: {state})",
                "нет доступа (запрос: {state})"
            )
        }
        Ok((404, _)) => (if ru {
            "не зарегистрировано (zam write зарегистрирует)"
        } else {
            "unregistered (zam write will register it)"
        })
        .into(),
        Ok((code, _)) => localized!(ru, "unknown (HTTP {code})", "неизвестна (HTTP {code})"),
        Err(e) => localized!(ru, "unknown ({e})", "неизвестна ({e})"),
    }
}

/// Имя решения в реестре сервера (`spaces[].name` с этим GUID), если оно отличается от имени в
/// `solution.toml` (переименовано `zam solution rename` или в WebUI).
fn registry_name(spaces: &Value, s: &Solution) -> Option<String> {
    spaces["spaces"]
        .as_array()?
        .iter()
        .find(|x| x["agent_solution_id"] == s.id.as_str())?["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != s.name)
        .map(String::from)
}

/// Блок инструкции агента проекта: агент, файл с маркером (от корня проекта) и версия; маркера
/// нет — `found: None`.
struct AgentBlock {
    agent: super::hook::Agent,
    found: Option<(String, u32)>,
}

impl AgentBlock {
    /// Название агента для строки.
    fn title(&self) -> &'static str {
        match self.agent {
            super::hook::Agent::Claude => "Claude Code",
            super::hook::Agent::Codex => "Codex",
            super::hook::Agent::Kimi => "Kimi Code",
        }
    }

    /// Файл блока, если его нет: что ищется.
    fn wanted(&self) -> &'static str {
        match self.agent {
            super::hook::Agent::Claude => "CLAUDE.md",
            _ => "AGENTS.md",
        }
    }

    /// Строка `zam status` при версии сервера `server`.
    fn line(&self, server: u32, ru: bool) -> String {
        let (title, arg) = (self.title(), self.agent.arg());
        match &self.found {
            Some((file, v)) if *v < server => localized!(
                ru,
                "{title} instructions are out of date ({file}: v{v} → v{server}). Run `zam init --agent {arg}` or use the web UI.",
                "Блок ZeroAIMemory устарел у {title} ({file}: v{v} → v{server}): обнови через \
                 `zam init --agent {arg}` или WebUI"
            ),
            Some((file, v)) => localized!(
                ru,
                "{title} instructions: v{v} in {file} (current)",
                "Блок инструкции {title}: v{v} в {file} (актуален)"
            ),
            None => localized!(
                ru,
                "{title} instructions: missing from {} (zam init --agent {arg})",
                "Блок инструкции {title}: не найден в {} (zam init --agent {arg})",
                self.wanted()
            ),
        }
    }

    /// Поле `agent_blocks[]` JSON.
    fn json(&self, server: u32) -> Value {
        let version = self.found.as_ref().map(|(_, v)| *v);
        json!({
            "agent": self.agent.arg(),
            "file": self.found.as_ref().map(|(f, _)| f),
            "version": version,
            "current": server,
            "outdated": version.is_some_and(|v| v < server),
        })
    }
}

/// Агенты с блоком инструкции из используемых в проекте (`ids` адаптеров встроенной памяти,
/// [`super::agent_memory::cli::project_agents`]): Claude Code, Codex, Kimi Code — в этом
/// порядке; ни одного — Claude Code (как до M8.10).
fn block_agents(ids: &[&str]) -> Vec<super::hook::Agent> {
    use super::hook::Agent;
    let all = [Agent::Claude, Agent::Codex, Agent::Kimi];
    let used: Vec<Agent> = all.into_iter().filter(|a| ids.contains(&a.arg())).collect();
    if used.is_empty() {
        vec![Agent::Claude]
    } else {
        used
    }
}

/// Блоки инструкции агентов проекта (`ids` — используемые, [`block_agents`]; поиск — как у хука
/// `session-start`) и версия сервера; сервер без `/agent-setup` (старый) — `None`.
fn block_versions(
    http: &Http<'_>,
    url: &str,
    token: &str,
    cwd: &Path,
    ids: &[&str],
) -> Option<(Vec<AgentBlock>, u32)> {
    let (200, body) = http
        .get(&format!("{url}/api/v1/agent-setup"), Some(token))
        .ok()?
    else {
        return None;
    };
    let server = serde_json::from_str::<Value>(&body).ok()?["version"].as_u64()? as u32;
    let root = super::hook::project_root(cwd, &home_dir());
    let blocks = block_agents(ids)
        .into_iter()
        .map(|agent| {
            let found = super::hook::session_start::block_file(cwd, &root, agent).map(|(p, v)| {
                let rel = p.strip_prefix(&root).unwrap_or(&p);
                (rel.display().to_string().replace('\\', "/"), v)
            });
            AgentBlock { agent, found }
        })
        .collect();
    Some((blocks, server))
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or("?").to_string()
}

/// Версия сервера `server` новее своей `client` (M8.9 §6.3) — она (как её печатает
/// `zam update --check`, [`super::update::newer_version`]); не новее или не разбирается — `None`.
fn update_available(server: &str, client: &str) -> Option<String> {
    super::update::newer_version(server, client).map(|v| v.to_string())
}

/// Строка версии клиента (M8.9 §6.3): «Клиент:   zam X», сервер новее — «… — доступна Y: zam
/// update»; для платформы `platform` сборки не выпускаются — «… — доступна Y: обновите вручную»
/// (совет — как итог `zam update` на ней).
fn client_line(client: &str, update: Option<&str>, platform: &str, ru: bool) -> String {
    match update {
        Some(y) if super::update::platform_released(platform) => {
            localized!(
                ru,
                "Client:   zam {client} — {y} available, run zam update",
                "Клиент:   zam {client} — доступна {y}: zam update"
            )
        }
        Some(y) => localized!(
            ru,
            "Client:   zam {client} — {y} available. No package for this platform. Update manually.",
            "Клиент:   zam {client} — доступна {y}: для этой платформы сборки zam не выпускаются \
             — обновите вручную"
        ),
        None => localized!(ru, "Client:   zam {client}", "Клиент:   zam {client}"),
    }
}

/// Сервер не ответил на `/health`: текстом — только версия клиента (версия сервера неизвестна)
/// и посредник памяти (он локальный); у `--json` вывода нет, как раньше.
fn offline_client_line(as_json: bool) {
    let ru = russian();
    if !as_json {
        println!(
            "{}",
            client_line(
                crate::client::client_version(),
                None,
                zam_core::version::PLATFORM,
                ru
            )
        );
        print_proxy(&observe(&home_dir()));
    }
}

/// Строка посредника памяти и строки его аварийного состояния (M9.1, задача 11).
fn print_proxy(p: &Observed) {
    println!("{}", p.status_line(russian()));
    for a in p.alarms() {
        println!("{a}");
    }
}

/// Счётчик хуков проекта за последние 24 ч (M8.7 §2.6): кэш корня проекта, как у хуков; нет
/// файлов — `None`.
fn hook_stat(cwd: &Path) -> Option<super::hook::stat::Summary> {
    let root = super::hook::project_root(cwd, &home_dir());
    let cache = root.join(".zeroaimemory").join("cache");
    super::hook::stat::last_24h(&cache, super::hook::tasks::now_secs())
}

struct Report {
    url: Found,
    version: String,
    git: String,
    /// Версия этого `zam` (M8.9 §6.3).
    client: String,
    /// Версия сервера, если она новее клиента (M8.9 §6.3).
    update: Option<String>,
    token: Option<Found>,
    user: Option<(String, String)>,
    access: Option<String>,
    solution: Option<PathBuf>,
    /// Содержимое `solution.toml`; не читается — причина.
    sol: Option<Result<Solution, String>>,
    /// Имя решения в реестре сервера, если отличается от имени файла.
    registry_name: Option<String>,
    /// Роль в решении из `solution.toml`.
    role: Option<String>,
    /// Ожидающие запросы доступа к решениям пользователя.
    pending: Option<u64>,
    /// Блоки инструкции агентов проекта и версия сервера.
    block: Option<(Vec<AgentBlock>, u32)>,
    /// Хуки за последние 24 ч (M8.7 §2.6).
    hooks: Option<super::hook::stat::Summary>,
    /// Встроенная память используемых в проекте агентов (M8.7 §7.1): название и состояние.
    agent_memory: Vec<(&'static str, super::agent_memory::State)>,
    /// Посредник памяти (M9.1, задача 11).
    proxy: Observed,
}

impl Report {
    /// Отчёт до ответа `/spaces`: сервер, токен и решение.
    fn new(
        url: Found,
        token: Option<Found>,
        solution: Option<PathBuf>,
        sol: Option<Result<Solution, String>>,
        version: String,
        git: String,
    ) -> Report {
        let client = crate::client::client_version().to_string();
        Report {
            url,
            update: update_available(&version, &client),
            client,
            version,
            git,
            token,
            user: None,
            access: None,
            solution,
            sol,
            registry_name: None,
            role: None,
            pending: None,
            block: None,
            hooks: None,
            agent_memory: Vec::new(),
            proxy: observe(&home_dir()),
        }
    }

    /// Печать результата; токен — только маска. `problem` идёт в stderr (и в поле `error` JSON).
    fn print(&self, as_json: bool, problem: Option<&str>) {
        let ru = russian();
        let mask = self.token.as_ref().map(|t| zam_core::mask_token(&t.value));
        let sol = self.solution.as_deref().map(Path::display);
        let file = self.sol.as_ref().and_then(|r| r.as_ref().ok());
        let name = self
            .registry_name
            .as_deref()
            .or(file.map(|s| s.name.as_str()));
        if as_json {
            let v = json!({
                "url": self.url.value,
                "url_source": self.url.source.describe(),
                "server": { "version": self.version, "git": self.git },
                "client": { "version": self.client, "update_available": self.update },
                "token": mask,
                "token_source": self.token.as_ref().map(|t| t.source.describe()),
                "access": self.access,
                "user": self.user.as_ref().map(|(n, i)| json!({ "name": n, "id": i })),
                "solution": sol.map(|d| d.to_string()),
                "solution_id": file.map(|s| s.id.as_str()),
                "solution_name": name,
                "solution_file_name": file.map(|s| s.name.as_str()),
                "solution_error": self.sol.as_ref().and_then(|r| r.as_ref().err()),
                "solution_role": self.role,
                "access_requests_pending": self.pending,
                // прежнее поле — первый блок (у Claude Code, если он в проекте)
                "agent_block": self.block.as_ref().and_then(|(b, server)| {
                    let v = b.first()?.json(*server);
                    Some(json!({
                        "version": v["version"],
                        "current": v["current"],
                        "outdated": v["outdated"],
                    }))
                }),
                "agent_blocks": self.block.as_ref().map(|(b, server)| {
                    b.iter().map(|x| x.json(*server)).collect::<Vec<_>>()
                }),
                "hooks_24h": self.hooks.as_ref().map(|h| json!({
                    "calls": h.calls,
                    "timeouts": h.timeouts,
                    "timeout_share": h.share(),
                    "top": h.top.iter().map(|(k, n)| json!({"kind": k, "count": n})).collect::<Vec<_>>(),
                })),
                "agent_memory": self.agent_memory.iter().map(|(a, s)| json!({
                    "agent": a,
                    "state": s.code(),
                    "text": s.line(),
                })).collect::<Vec<_>>(),
                "proxy": self.proxy.json(),
                "error": problem,
            });
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            return;
        }
        out_line!(
            ru,
            "Server:   {}  (version {}, git {})",
            "Сервер:   {}  (версия {}, git {})",
            self.url.value,
            self.version,
            self.git
        );
        out_line!(
            ru,
            "Source:   {}",
            "Источник: {}",
            source(&self.url.source, ru)
        );
        println!(
            "{}",
            client_line(
                &self.client,
                self.update.as_deref(),
                zam_core::version::PLATFORM,
                ru
            )
        );
        match (&self.token, &mask) {
            (Some(t), Some(m)) => {
                let access = self.access.as_deref().map_or(String::new(), |a| {
                    localized!(ru, "  (access {a})", "  (доступ {a})")
                });
                out_line!(ru, "Token:    {m}{access}", "Токен:    {m}{access}");
                out_line!(
                    ru,
                    "Token source: {}",
                    "Источник токена: {}",
                    source(&t.source, ru)
                );
            }
            _ => out_line!(ru, "Token:    not set", "Токен:    не задан"),
        }
        match &self.user {
            Some((n, i)) => out_line!(ru, "User:     {n} ({i})", "Пользователь: {n} ({i})"),
            None => out_line!(ru, "User:     unknown", "Пользователь: неизвестен"),
        }
        match (sol, &self.sol) {
            (Some(d), Some(Ok(s))) => {
                let note = match &self.registry_name {
                    Some(_) => localized!(
                        ru,
                        " (solution.toml has “{}”)",
                        " (в solution.toml — «{}»)",
                        s.name
                    ),
                    None => String::new(),
                };
                out_line!(
                    ru,
                    "Solution: “{}” ({}) — {d}{note}",
                    "Решение:  «{}» ({}) — {d}{note}",
                    name.unwrap_or(&s.name),
                    s.id
                );
            }
            (Some(d), Some(Err(e))) => out_line!(
                ru,
                "Solution: {d} — cannot read: {e}",
                "Решение:  {d} — не читается: {e}"
            ),
            _ => out_line!(ru, "Solution: not found", "Решение:  не найдено"),
        }
        if let Some(r) = &self.role {
            out_line!(ru, "Solution role: {r}", "Роль в решении: {r}");
        }
        if let Some(n) = self.pending.filter(|n| *n > 0) {
            out_line!(
                ru,
                "Pending access requests: {n} (zam solution access requests)",
                "Ожидают подтверждения доступа: {n} (zam solution access requests)"
            );
        }
        if let Some((blocks, server)) = &self.block {
            for b in blocks {
                println!("{}", b.line(*server, ru));
            }
        }
        if let Some(h) = &self.hooks {
            println!("{}", h.status_line(ru));
        }
        for (a, s) in &self.agent_memory {
            out_line!(
                ru,
                "{a} built-in memory: {}",
                "Встроенная память {a}: {}",
                s.status_line(ru)
            );
        }
        print_proxy(&self.proxy);
        if let Some(p) = problem {
            eprintln!("{p}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M8.10 §11, D48: имя машины читается один раз за команду — при создании [`Http`]; оба
    /// запроса несут его в `X-Zam-Machine`, а окружение после создания не читается.
    #[test]
    fn status_machine_name_once() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut machines = Vec::new();
            for _ in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut machine = None;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    let l = line.trim_end();
                    if l.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = l.split_once(':')
                        && k.eq_ignore_ascii_case("x-zam-machine")
                    {
                        machine = Some(v.trim().to_string());
                    }
                }
                machines.push(machine);
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                    .unwrap();
            }
            machines
        });
        let reads = std::cell::Cell::new(0usize);
        let agent = agent(Timeouts::Probe);
        let http = Http::new(&agent, |k| {
            reads.set(reads.get() + 1);
            (k == "ZAM_MACHINE").then(|| "stand-1".to_string())
        });
        let once = reads.get();
        assert!(once >= 1, "имя прочитано при создании");
        assert_eq!(
            http.get(&format!("{url}/api/v1/health"), None),
            Ok((200, "{}".to_string()))
        );
        assert_eq!(
            http.get(&format!("{url}/api/v1/spaces"), Some("t")),
            Ok((200, "{}".to_string()))
        );
        assert_eq!(reads.get(), once, "после создания окружение не читается");
        let stand = Some("stand-1".to_string());
        assert_eq!(server.join().unwrap(), [stand.clone(), stand]);
    }

    /// Совет строки клиента: платформа с выпусками — `zam update`, без выпусков — «обновите
    /// вручную», как итог `zam update` на ней (M8.9, повторная проверка волны правок).
    #[test]
    fn client_line_advice_by_platform() {
        assert_eq!(
            client_line("0.0.33", Some("0.0.34"), "windows-x64", true),
            "Клиент:   zam 0.0.33 — доступна 0.0.34: zam update"
        );
        // совет — как итог `zam update` на платформе без выпусков (`Outcome::Unsupported`)
        assert_eq!(
            client_line("0.0.33", Some("0.0.34"), "unknown", true),
            "Клиент:   zam 0.0.33 — доступна 0.0.34: для этой платформы сборки zam не \
             выпускаются — обновите вручную"
        );
        assert_eq!(
            client_line("0.0.33", None, "unknown", true),
            "Клиент:   zam 0.0.33"
        );
    }

    /// M8.10 (наблюдение владельца 2026-12-06): блок сверяется у каждого агента проекта с блоком
    /// (порядок — Claude Code, Codex, Kimi Code; прочие агенты блока не имеют), ни одного —
    /// Claude Code, как раньше; строка называет агента и файл.
    #[test]
    fn agent_blocks_per_agent() {
        use crate::cmd::hook::Agent;
        assert_eq!(block_agents(&[]), [Agent::Claude]);
        assert_eq!(block_agents(&["qwen", "gemini"]), [Agent::Claude]);
        assert_eq!(
            block_agents(&["kimi", "codex"]),
            [Agent::Codex, Agent::Kimi]
        );
        assert_eq!(
            block_agents(&["codex", "claude", "qwen"]),
            [Agent::Claude, Agent::Codex]
        );
        let b = |agent, found: Option<(&str, u32)>| AgentBlock {
            agent,
            found: found.map(|(f, v)| (f.to_string(), v)),
        };
        assert_eq!(
            b(Agent::Codex, Some(("AGENTS.md", 9))).line(11, true),
            "Блок ZeroAIMemory устарел у Codex (AGENTS.md: v9 → v11): обнови через `zam init \
             --agent codex` или WebUI"
        );
        assert_eq!(
            b(Agent::Claude, Some(("CLAUDE.local.md", 11))).line(11, true),
            "Блок инструкции Claude Code: v11 в CLAUDE.local.md (актуален)"
        );
        assert_eq!(
            b(Agent::Kimi, None).line(11, true),
            "Блок инструкции Kimi Code: не найден в AGENTS.md (zam init --agent kimi)"
        );
        assert_eq!(
            b(Agent::Kimi, None).json(11),
            json!({"agent": "kimi", "file": null, "version": null, "current": 11,
                   "outdated": false})
        );
    }
}
