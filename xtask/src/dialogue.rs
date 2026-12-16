//! Offline replay. Labels deliberately live outside this process.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
    time::Instant,
};
use zam_core::dialogue::{self, Block, Kind, TurnState};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    at: u64,
    scope: String,
    allowed: bool,
    block: Block,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    scope: String,
    cutoff: u64,
    query: String,
    cap: usize,
    events: Vec<Event>,
}
fn replay(c: Case) -> Value {
    let mut latest = BTreeMap::new();
    for e in c
        .events
        .into_iter()
        .filter(|e| e.at <= c.cutoff && e.scope == c.scope)
    {
        let k = e.block.source.clone();
        if latest
            .get(&k)
            .is_none_or(|old: &Event| (old.block.rev, old.at) <= (e.block.rev, e.at))
        {
            latest.insert(k, e);
        }
    }
    let mut all: Vec<_> = latest
        .into_values()
        .filter(|e| e.allowed && !e.block.stale)
        .collect();
    all.sort_by_key(|e| e.at);
    let all: Vec<_> = all.into_iter().map(|e| e.block).collect();
    let describe = |blocks: &[Block]| {
        json!({
            "ids":blocks.iter().map(|b|&b.source).collect::<Vec<_>>(),
            "bytes":dialogue::render(blocks).len()
        })
    };
    let full = describe(&all);
    let tail = describe(&dialogue::select(all.clone(), c.cap).0);
    let started = Instant::now();
    let mut state = TurnState::default();
    let (mut steps, mut tasks, mut evidence) = (vec![], vec![], vec![]);
    for b in all {
        match b.kind {
            Kind::Step => {
                if let Some(seq) = b.seq {
                    state.observe(
                        seq,
                        Some(&b.text),
                        matches!(b.status.as_deref(), Some("pending" | "partial")),
                        b.status.as_deref() == Some("failed"),
                    );
                }
                steps.push(b);
            }
            Kind::Task => tasks.push(b),
            _ => evidence.push(b),
        }
    }
    let route = state.route(&c.query, &tasks);
    let (chosen, cost) = state.assemble(&c.query, tasks, steps, evidence, c.cap);
    let coverage = dialogue::Coverage::new(
        state.last.unwrap_or_default(),
        chosen.iter().filter_map(|b| b.seq),
    );
    let nanos = started.elapsed().as_nanos() as u64;
    json!({"id":c.id,"full":full,"tail":tail,"bounded":describe(&chosen),"route":route,
        "cost":cost,"coverage":coverage,"ns":nanos})
}
pub fn run() -> anyhow::Result<()> {
    let mut output = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let case: Case = serde_json::from_str(&line?)?;
        serde_json::to_writer(&mut output, &replay(case))?;
        writeln!(output)?;
    }
    Ok(())
}
