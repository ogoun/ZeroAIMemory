//! Встроенная память агентов в `zam init` (M8.7 §7.2; без `--keep-agent-memory`):
//!
//! 1. [`Plan::new`] — до записи файлов: какие агенты используются в проекте ([`survey`]: их
//!    подключает этот запуск, есть их каталог настроек или их память проекта) и какие файлы
//!    проекта изменит выключение — они идут в общий вопрос о файлах агента.
//! 2. [`Plan::run`] — после записи хуков: перенос записей ([`import::run`]; возможные дубли не
//!    переносятся — человек видит кандидатов и переносит их `zam agent-memory import
//!    --include-similar`; это не ошибка переноса), затем выключение по
//!    проекту — только у агентов, чей перенос прошёл без ошибок, и только с согласием на файлы
//!    агента (`--yes` или ответ). При ошибке память агента остаётся включённой, итог говорит, что
//!    повторить. Глобальные файлы пользователя не меняются: где по проекту нельзя — совет с ключом.
//!
//! Код возврата `zam init` ошибки переноса не меняют: подключение проекта состоялось, перенос —
//! отдельный шаг с повтором **[решение исполнителя M8.7]**.
use std::path::Path;

use super::super::Ctx;
use super::super::agent_memory::{Disable, Env, Found, Setting, import, settings, survey};
use super::InitAgent;
use crate::cli_help::russian;
use crate::cmd::agent_memory::adapter_hint;

/// Выключение используемого агента: имя адаптера, настройка, итог [`settings::plan`]
/// (`Ok(Some(создан))` — файл изменится, `Ok(None)` — уже выключено, `Err` — нельзя).
type DisablePlan = (&'static str, Setting, Result<Option<bool>, String>);

/// План встроенной памяти агентов для `zam init`.
pub struct Plan {
    env: Env,
    found: Vec<Found>,
    disable: Vec<DisablePlan>,
}

/// Итог: строки отчёта о файлах (`создан  <файл>`) и раздел вывода.
pub struct Outcome {
    pub files: Vec<String>,
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
}

impl Plan {
    pub fn new(root: &Path, home: &Path, agent: InitAgent) -> Plan {
        let env = Env::from_process(root.to_path_buf(), home.to_path_buf());
        let found = survey(&env, agent.memory_ids(), None);
        let disable = found
            .iter()
            .filter(|f| f.used)
            .filter_map(|f| match f.adapter.disable(&env) {
                Disable::Set(s) => {
                    let p = settings::plan(&env, &s);
                    Some((f.adapter.id(), s, p))
                }
                _ => None,
            })
            .collect();
        Plan {
            env,
            found,
            disable,
        }
    }

    /// Файлы проекта, которые изменит выключение.
    pub fn files(&self) -> Vec<&'static str> {
        self.disable
            .iter()
            .filter(|(_, _, p)| matches!(p, Ok(Some(_))))
            .map(|(_, s, _)| s.file)
            .collect()
    }

    /// Личные файлы (вне git) из [`Plan::files`] — для `--exclude-local`.
    pub fn personal_files(&self) -> Vec<&'static str> {
        self.disable
            .iter()
            .filter(|(_, s, p)| s.personal && matches!(p, Ok(Some(_))))
            .map(|(_, s, _)| s.file)
            .collect()
    }

    /// Строки вопроса о файлах агента.
    pub fn ask_lines(&self) -> Vec<String> {
        self.disable
            .iter()
            .filter(|(_, _, p)| matches!(p, Ok(Some(_))))
            .map(|(id, s, _)| {
                let title = self
                    .found
                    .iter()
                    .find(|f| f.adapter.id() == *id)
                    .map_or(*id, |f| f.adapter.title());
                localized!(
                    russian(),
                    "{} (disable built-in {title} memory after importing it)",
                    "{} (выключение встроенной памяти {title} — после переноса её записей)",
                    s.file
                )
            })
            .collect()
    }

    /// Перенос и выключение (см. модуль): `ctx` и `guid` — для записи, `agent_ok` — согласие на
    /// файлы агента.
    pub fn run(self, ctx: &Ctx, guid: &str, agent_ok: bool) -> Outcome {
        let mut out = Outcome {
            files: Vec::new(),
            lines: Vec::new(),
            warnings: Vec::new(),
        };
        let used: Vec<Found> = self.found.into_iter().filter(|f| f.used).collect();
        let mut check = import::Check::None;
        let imported =
            import::run(&self.env, &used, ctx, guid, import::Options::default()).map(|r| {
                check = r.check;
                r.agents
            });
        let results = match &imported {
            Ok(r) => r.as_slice(),
            Err(e) => {
                out.warnings.push(localized!(russian(), "Could not import built-in agent memory. {e}. Memory stays enabled. Fix the issue and run zam init again.", "встроенная память агентов не перенесена: {e}; память не выключена — \
                     исправьте и повторите zam init"
                ));
                &[]
            }
        };
        for r in results {
            out.lines.extend(import::lines(r, false));
        }
        out.lines.extend(check.line().map(str::to_string));
        for f in &used {
            let a = f.adapter;
            let failed = match &imported {
                Ok(r) => r.iter().find(|r| r.id == a.id()).map(|r| r.errors.len()),
                Err(_) => f.store.as_ref().map(|_| 1),
            }
            .filter(|n| *n > 0);
            match a.disable(&self.env) {
                Disable::Nothing(_) => {}
                Disable::Advice(text) => out.lines.push(localized!(
                    russian(),
                    "{}: cannot turn off memory for an individual project. {}.",
                    "{}: по проекту не выключается — {}.",
                    a.title(),
                    adapter_hint(russian(), text)
                )),
                Disable::Set(s) => {
                    let note = s
                        .note
                        .map(|n| format!(" ({})", adapter_hint(russian(), n)))
                        .unwrap_or_default();
                    if let Some(n) = failed {
                        out.lines.push(localized!(russian(), "{}: built-in memory stays enabled after {n} import errors. Fix them and run zam init again. Items already imported will be skipped.", "{}: встроенная память не выключена — при переносе ошибок {n}; \
                             исправьте причину и повторите zam init (перенесённое не повторится).",
                            a.title()
                        ));
                        continue;
                    }
                    let planned = self
                        .disable
                        .iter()
                        .find(|(id, _, _)| *id == a.id())
                        .map(|(_, _, p)| p);
                    if !agent_ok && matches!(planned, Some(Ok(Some(_)))) {
                        out.lines.push(localized!(russian(), "{}: built-in memory stays enabled ({} in {}). Run zam init again with --yes.", "{}: встроенная память не выключена ({} в {}) — повторите zam init с \
                             --yes.",
                            a.title(),
                            s.keys_text(),
                            s.file
                        ));
                        continue;
                    }
                    match settings::apply(&self.env, &s) {
                        Ok(settings::Applied::Already(file)) => out.lines.push(localized!(
                            russian(),
                            "{}: built-in memory is off ({file}){note}.",
                            "{}: встроенная память выключена ({file}){note}.",
                            a.title()
                        )),
                        Ok(settings::Applied::Written { created }) => {
                            out.files.push(format!(
                                "{} {}",
                                if created {
                                    if russian() {
                                        "создан  "
                                    } else {
                                        "created"
                                    }
                                } else {
                                    if russian() {
                                        "обновлён"
                                    } else {
                                        "updated"
                                    }
                                },
                                s.file
                            ));
                            out.lines.push(localized!(
                                russian(),
                                "{}: built-in memory is off. Set {} in {}{note}.",
                                "{}: встроенная память выключена — {} в {}{note}.",
                                a.title(),
                                s.keys_text(),
                                s.file
                            ));
                            if s.personal
                                && super::url::git_ignored(&self.env.root, s.file) == Some(false)
                            {
                                out.warnings.push(localized!(russian(), "{} contains personal settings and is visible to Git. Add it to .gitignore or run zam init --exclude-local again.", "{} не исключён из git — это личная настройка: внесите его в \
                                     .gitignore или повторите zam init --exclude-local",
                                    s.file
                                ));
                            }
                        }
                        Err(e) => out.warnings.push(localized!(
                            russian(),
                            "{}: unable to turn off built-in memory. {e}. Set {} in {} manually.",
                            "{}: встроенная память не выключена — {e}; впишите сами {} в {}",
                            a.title(),
                            s.keys_text(),
                            s.file
                        )),
                    }
                }
            }
        }
        out
    }
}
