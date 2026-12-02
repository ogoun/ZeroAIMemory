//! Cursor (M8.7 §7.1): память в IDE убрана (2.1.x, ноябрь 2025), инструмент Memories остался в
//! облачных Automations — выключать и переносить на диске нечего; заглушка без действий.
use super::{Adapter, Disable, Env, Read, Store};

pub struct Cursor;

impl Adapter for Cursor {
    fn id(&self) -> &'static str {
        "cursor"
    }

    fn title(&self) -> &'static str {
        "Cursor"
    }

    fn markers(&self) -> &'static [&'static str] {
        &[".cursor"]
    }

    fn detect(&self, _env: &Env) -> Option<Store> {
        None
    }

    fn read(&self, _env: &Env, _store: &Store) -> Read {
        Read::default()
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Nothing("встроенной памяти в IDE нет (Memories убраны в Cursor 2.1)")
    }
}
