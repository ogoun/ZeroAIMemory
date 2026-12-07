//! Сигналы остановки помощника обновления (M8.9 §5.3; раскладка — M8.10 §11, M4): флаг
//! [`SIGNAL`], обработчики SIGTERM, SIGINT, SIGHUP (Unix) и причина итога прерванной задачи.

use std::sync::atomic::AtomicI32;
#[cfg(unix)]
use std::sync::atomic::Ordering;

/// Номер сигнала, прервавшего помощника (Unix: SIGTERM, SIGINT, SIGHUP — обработчики ставит
/// [`cli`](super::cli)); 0 — не было. Тесты подставляют свой флаг
/// ([`ApplyArgs::interrupt`](super::ApplyArgs::interrupt)).
pub(super) static SIGNAL: AtomicI32 = AtomicI32::new(0);

/// Имя сигнала по номеру (Linux): 15 — SIGTERM, 2 — SIGINT, 1 — SIGHUP.
pub fn signal_name(n: i32) -> String {
    match n {
        15 => "SIGTERM".into(),
        2 => "SIGINT".into(),
        1 => "SIGHUP".into(),
        n => format!("сигнал {n}"),
    }
}

/// Причина итога задачи, прерванной сигналом `n`.
pub(super) fn signal_reason(n: i32) -> String {
    format!(
        "прервано сигналом {} (остановка помощника или выключение системы)",
        signal_name(n)
    )
}

/// Обработчики SIGTERM, SIGINT, SIGHUP помощника (Unix): номер сигнала — в [`SIGNAL`], задачу до
/// итога доводит сам помощник. `SA_RESTART`: ожидание дочерних процессов (`systemctl`,
/// `zam-server rollback`), чтение и запись не обрываются ошибкой `EINTR`. Повторный сигнал
/// процесс не завершает; дочерние процессы — в своей группе (сигналы терминала их не задевают):
/// откат сигналом не прерывается — его обрывает только SIGKILL (под systemd — по
/// `TimeoutStopSec` юнита помощника).
#[cfg(unix)]
pub(super) fn install_signal_handlers() -> std::io::Result<()> {
    extern "C" fn on_signal(sig: libc::c_int) {
        // в обработчике — только атомарная запись (безопасна для сигналов)
        SIGNAL.store(sig, Ordering::SeqCst);
    }
    let handler: extern "C" fn(libc::c_int) = on_signal;
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: sigaction — структура C, нули допустимы; маска пустая; обработчик только
        // пишет атомарную переменную
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handler as *const () as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);
            if libc::sigaction(sig, &sa, std::ptr::null_mut()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::update::apply::rollback_manifest;

    /// Имена сигналов в причине итога; путь описи отката — в рабочем каталоге помощника.
    #[test]
    fn signal_names_and_manifest_path() {
        assert_eq!(signal_name(15), "SIGTERM");
        assert_eq!(signal_name(2), "SIGINT");
        assert_eq!(signal_name(1), "SIGHUP");
        assert_eq!(signal_name(9), "сигнал 9");
        assert!(signal_reason(15).starts_with("прервано сигналом SIGTERM"));
        let w = Path::new("work");
        assert_eq!(
            rollback_manifest(w, "0.0.33"),
            w.join("rollback-0.0.33").join("rollback.json")
        );
    }
}
