//! Команды `zam agent-memory` (M8.7 §7.2):
//! - `import [--agent <a>] [--dry-run] [--json]` — перенос записей встроенной памяти агентов
//!   проекта в решение (тип `user` — в Knowledge) с проверкой дублей ([`super::import`]); память
//!   агентов не выключается (это делает `zam init`). Ошибки записи — в итоге с причиной и код
//!   выхода первой из них (как у `zam log insight`); `--dry-run` — план без записи.
//! - `status [--agent <a>] [--json]` — без сервера: у каждого используемого в проекте агента
//!   каталог памяти, число записей и перенесённых (по реестру), состояние (выключена, включена с
//!   ключом выключения, нельзя выключить по проекту — совет).
use serde_json::{Value, json};

use super::super::{Ctx, emit_json, home_dir, hook, solution_guid};
use super::import::{self, Registry};
use super::{Env, State, survey};
use crate::client::CliError;
use crate::target::Loc;

/// Окружение адаптеров для текущего каталога: корень проекта — как у хуков.
pub fn env_here() -> Env {
    let cwd = std::env::current_dir().unwrap_or_default();
    let home = home_dir();
    let root = hook::project_root(&cwd, &home);
    Env::from_process(root, home)
}

/// `zam agent-memory import`.
pub fn import(ctx: &Ctx, agent: Option<&str>, dry_run: bool) -> Result<(), CliError> {
    let guid = solution_guid(ctx, None)?;
    let env = env_here();
    let found = survey(&env, &[], agent);
    let any = found.iter().any(|f| f.store.is_some());
    if any && !dry_run {
        let own = ctx.solution.as_ref().is_some_and(|s| s.id == guid);
        ctx.ensure_solution(&Loc::Path {
            space: guid.clone(),
            path: String::new(),
            own_solution: own,
        })?;
    }
    let res = import::run(&env, &found, ctx, &guid, dry_run).map_err(CliError::config)?;
    if ctx.json {
        emit_json(&json!({
            "dry_run": dry_run,
            "agents": res.iter().map(import::json_of).collect::<Vec<_>>(),
        }))?;
    } else if res.is_empty() {
        let who = agent
            .and_then(super::by_id)
            .map_or("агентов".to_string(), |a| a.title().to_string());
        println!("Встроенная память {who} для этого проекта не найдена.");
    } else {
        for r in &res {
            for l in import::lines(r, dry_run) {
                println!("{l}");
            }
        }
    }
    let errors: Vec<&(String, String, u8)> = res.iter().flat_map(|r| &r.errors).collect();
    match errors.first() {
        Some((_, _, code)) => Err(CliError::new(
            *code,
            format!(
                "перенос не завершён: ошибок {} — исправьте причину и повторите zam agent-memory \
                 import (перенесённое не повторится)",
                errors.len()
            ),
        )),
        None => Ok(()),
    }
}

/// Строка о памяти агента для `zam agent-memory status`.
fn status_line(env: &Env, reg: Option<&Registry>, f: &super::Found) -> (String, Value) {
    let a = f.adapter;
    let state = a.status(env);
    let mut mem = json!(null);
    let memory = match &f.store {
        Some(s) => {
            let read = a.read(env, s);
            let done = reg.map_or(0, |r| {
                read.items
                    .iter()
                    .filter(|i| r.get(&import::hash(&i.raw)).is_some())
                    .count()
            });
            mem = json!({
                "dir": env.show(&s.dir),
                "items": read.items.len(),
                "transferred": done,
                "skipped": read.skipped.len(),
            });
            format!(
                "память {} — записей {}, перенесено {}; ",
                env.show(&s.dir),
                read.items.len(),
                done
            )
        }
        None => String::new(),
    };
    let v = json!({
        "agent": a.id(),
        "state": state.code(),
        "text": state.line(),
        "memory": mem,
    });
    (format!("{}: {memory}{}", a.title(), state.line()), v)
}

/// `zam agent-memory status`.
pub fn status(agent: Option<&str>, as_json: bool) -> Result<(), CliError> {
    let env = env_here();
    let reg = Registry::load(&env.root);
    if let Err(e) = &reg {
        eprintln!("предупреждение: {e}");
    }
    let rows: Vec<(String, Value)> = survey(&env, &[], agent)
        .iter()
        .filter(|f| f.used)
        .map(|f| status_line(&env, reg.as_ref().ok(), f))
        .collect();
    if as_json {
        return emit_json(&json!({
            "agents": rows.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>(),
        }));
    }
    if rows.is_empty() {
        println!("Агентов со встроенной памятью в этом проекте не найдено.");
    }
    for (l, _) in rows {
        println!("{l}");
    }
    Ok(())
}

/// Состояния встроенной памяти используемых в проекте агентов для `zam status` (без заглушек).
pub fn project_states(env: &Env) -> Vec<(&'static str, State)> {
    survey(env, &[], None)
        .into_iter()
        .filter(|f| f.used)
        .map(|f| (f.adapter.title(), f.adapter.status(env)))
        .filter(|(_, s)| !matches!(s, State::Absent(_)))
        .collect()
}
