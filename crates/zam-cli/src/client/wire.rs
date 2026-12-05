//! Этап запроса на проводе (M8.9 T10): дошёл ли запрос до передачи. ureq отдаёт сбой соединения и
//! сбой уже открытого соединения одними видами ошибок (`Io`, `Timeout`), а повтор неидемпотентного
//! запроса безопасен только до передачи ([`super::retry::transient`]). Поэтому агент клиента
//! ([`agent`]) собран из частей ureq с обёртками: распознаватель имени отмечает разрешённое имя,
//! соединитель — начатое и установленное соединение, транспорт — первую передачу байтов запроса
//! (в новое соединение или в соединение из пула). Отметки — в переменной потока на время одной
//! попытки ([`traced`]): ureq ведёт запрос в потоке вызывающего (разрешение имени со сроком идёт в
//! своём потоке, но отметку ставит обёртка уже в потоке запроса). Вне [`traced`] отметки не
//! ставятся — запрос мимо [`super::Client`] (`zam update`, `zam status`) этапа не знает.
//!
//! Части ureq — из `ureq::unversioned` (без гарантий semver): при смене версии ureq сверить
//! `Agent::with_parts`, `Connector`, `Resolver`, `Transport`.
use std::cell::Cell;

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
};

/// Этап попытки запроса, до которого она дошла (по возрастанию).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Попытка начата; имя не разрешено (разрешается или не разрешилось).
    Start,
    /// Имя разрешено.
    Resolved,
    /// Идёт соединение: TCP, прокси, TLS.
    Connecting,
    /// Соединение установлено, байты запроса ещё не передавались.
    Connected,
    /// Байты запроса переданы в соединение: сервер мог получить запрос.
    Sent,
}

thread_local! {
    /// Этап текущей попытки потока ([`traced`]); вне попытки — `None`.
    static STAGE: Cell<Option<Stage>> = const { Cell::new(None) };
}

/// Отметка этапа `s` текущей попытки: только вперёд (переадресация не возвращает этап назад).
fn mark(s: Stage) {
    STAGE.with(|c| {
        if let Some(cur) = c.get()
            && s > cur
        {
            c.set(Some(s));
        }
    });
}

/// Попытка запроса `f` с отметками этапов: результат и этап, до которого она дошла.
pub fn traced<T>(f: impl FnOnce() -> T) -> (T, Stage) {
    let prev = STAGE.replace(Some(Stage::Start));
    let r = f();
    let stage = STAGE.replace(prev).unwrap_or(Stage::Start);
    (r, stage)
}

/// Агент ureq с конфигурацией `config` и обёртками отметок этапов (см. модуль).
pub fn agent(config: Config) -> ureq::Agent {
    ureq::Agent::with_parts(
        config,
        MarkConnector(DefaultConnector::new()),
        MarkResolver(DefaultResolver::default()),
    )
}

/// Агент для тестов: свои соединитель `connector` (молчащий хост) и распознаватель имени
/// `resolver` (медленный, с ошибкой) — с теми же отметками этапов.
#[cfg(test)]
pub fn agent_with(
    config: Config,
    connector: impl Connector<Out = Box<dyn Transport>>,
    resolver: impl Resolver,
) -> ureq::Agent {
    ureq::Agent::with_parts(config, MarkConnector(connector), MarkResolver(resolver))
}

/// Распознаватель имени с отметкой [`Stage::Resolved`].
#[derive(Debug)]
struct MarkResolver<R>(R);

impl<R: Resolver> Resolver for MarkResolver<R> {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let r = self.0.resolve(uri, config, timeout);
        if r.is_ok() {
            mark(Stage::Resolved);
        }
        r
    }
}

/// Соединитель с отметками [`Stage::Connecting`], [`Stage::Connected`]; транспорт —
/// [`MarkTransport`].
#[derive(Debug)]
struct MarkConnector<C>(C);

impl<C: Connector<Out = Box<dyn Transport>>> Connector for MarkConnector<C> {
    type Out = MarkTransport;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<MarkTransport>, ureq::Error> {
        mark(Stage::Connecting);
        let t = self.0.connect(details, chained)?;
        if t.is_some() {
            mark(Stage::Connected);
        }
        Ok(t.map(MarkTransport))
    }
}

/// Транспорт с отметкой [`Stage::Sent`] перед первой передачей байтов. Соединение из пула — тот же
/// транспорт: передача в него тоже отмечается.
#[derive(Debug)]
struct MarkTransport(Box<dyn Transport>);

impl Transport for MarkTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        mark(Stage::Sent);
        self.0.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.0.await_input(timeout)
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Этапы: только вперёд; вне [`traced`] — не ставятся; вложенная попытка не портит внешнюю.
    #[test]
    fn stage_marks_forward_only_inside_traced() {
        mark(Stage::Sent);
        assert_eq!(STAGE.get(), None, "вне попытки — не ставится");
        let ((), s) = traced(|| {
            mark(Stage::Connecting);
            mark(Stage::Resolved);
        });
        assert_eq!(s, Stage::Connecting);
        let ((), outer) = traced(|| {
            mark(Stage::Resolved);
            let ((), inner) = traced(|| mark(Stage::Sent));
            assert_eq!(inner, Stage::Sent);
        });
        assert_eq!(outer, Stage::Resolved);
        assert_eq!(STAGE.get(), None);
    }
}
