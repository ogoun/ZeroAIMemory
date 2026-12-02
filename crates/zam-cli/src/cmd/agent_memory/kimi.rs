//! Kimi Code (M8.7 §7.1): встроенной памяти нет (в документации и changelog 2.8.1 не найдена) —
//! заглушка без действий. Появится память — здесь же `detect`, `read`, `disable`.
use super::{Adapter, Disable, Env, Read, Store};

pub struct Kimi;

impl Adapter for Kimi {
    fn id(&self) -> &'static str {
        "kimi"
    }

    fn title(&self) -> &'static str {
        "Kimi Code"
    }

    fn markers(&self) -> &'static [&'static str] {
        &[".kimi-code"]
    }

    fn detect(&self, _env: &Env) -> Option<Store> {
        None
    }

    fn read(&self, _env: &Env, _store: &Store) -> Read {
        Read::default()
    }

    fn disable(&self, _env: &Env) -> Disable {
        Disable::Nothing("встроенной памяти нет")
    }
}
