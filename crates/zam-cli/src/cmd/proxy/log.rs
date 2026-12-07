//! Журнал посредника `~/.zeroaimemory/logs/proxy.log` (M9.1 §10.3): строки
//! `<время> proxy <текст>` тем же [`hook::log_line`](crate::cmd::hook::log_line), что у
//! `hooks.log` — ротация 1 МиБ в `proxy.log.1`, сбой журнала молча игнорируется.
//!
//! В журнал — только формы: события, статусы, размеры. Тексты запросов и ответов, значения
//! заголовков (`Authorization`, `x-api-key`, `cookie`, …), прокси и ключ установки не пишутся.
use super::paths::ProxyPaths;

/// Источник строк посредника в журнале.
pub const SOURCE: &str = "proxy";

/// Строка `msg` в `proxy.log`.
pub fn log(p: &ProxyPaths, msg: &str) {
    crate::cmd::hook::log_line(&p.log(), SOURCE, msg);
}
