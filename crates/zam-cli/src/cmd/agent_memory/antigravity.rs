//! Google Antigravity (M8.7 §7.1): Knowledge Items (`~/.gemini/antigravity/knowledge/` — по
//! стороннему описанию); ключ выключения и формат записей не подтверждены — заглушка без
//! действий.
use super::{Adapter, Disable, Env, Read, Store};

pub struct Antigravity;

impl Adapter for Antigravity {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn title(&self) -> &'static str {
        "Antigravity"
    }

    fn detect(&self, _env: &Env) -> Option<Store> {
        None
    }

    fn read(&self, _env: &Env, _store: &Store) -> Read {
        Read::default()
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Nothing(
            "Knowledge Items: ключ выключения и формат не подтверждены — не переносятся",
        )
    }
}
