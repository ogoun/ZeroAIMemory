//! Поток Server-Sent Events (M9.1 §7.4): разбор копии ответа по кускам, как они приходят от API.
//!
//! Правила — WHATWG HTML «Server-sent events», разбор потока:
//! - конец строки — `CRLF`, `LF` или `CR`; `CRLF` на стыке кусков считается одним концом строки;
//! - строка `:…` — комментарий; поле без двоеточия — имя с пустым значением; один пробел после
//!   двоеточия срезается;
//! - `data` копится, строки склеиваются через `\n`; `event` — тип события; `id`, `retry` и
//!   незнакомые поля пропускаются;
//! - пустая строка завершает событие; событие без `data` не отдаётся;
//! - один `U+FEFF` в начале потока пропускается.
//!
//! Незавершённое событие в конце потока по правилам отбрасывается: [`SseParser::pending`]
//! сообщает о нём, вызывающий считает это обрывом.

/// Событие SSE: тип (`event:`) и данные (`data:`, строки через `\n`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Разбор потока SSE по кускам: байты незавершённой строки ждут следующего куска.
#[derive(Debug, Default)]
pub struct SseParser {
    /// Байты незавершённой строки.
    line: Vec<u8>,
    /// Прошлый кусок кончился на `CR`: `LF` в начале следующего — тот же конец строки.
    skip_lf: bool,
    /// Первая строка потока уже разобрана (`U+FEFF` срезается только у неё).
    started: bool,
    /// Тип текущего события.
    event: Option<String>,
    /// Данные текущего события.
    data: String,
    /// В текущем событии было поле `data`.
    has_data: bool,
}

impl SseParser {
    pub fn new() -> SseParser {
        SseParser::default()
    }

    /// Следующий кусок потока; результат — события, завершённые этим куском.
    pub fn push(&mut self, mut b: &[u8]) -> Vec<SseEvent> {
        let mut out = Vec::new();
        if self.skip_lf && !b.is_empty() {
            self.skip_lf = false;
            if b[0] == b'\n' {
                b = &b[1..];
            }
        }
        while let Some(i) = b.iter().position(|&c| c == b'\n' || c == b'\r') {
            self.line.extend_from_slice(&b[..i]);
            let line = std::mem::take(&mut self.line);
            self.take_line(&line, &mut out);
            let cr = b[i] == b'\r';
            b = &b[i + 1..];
            if cr {
                match b.first() {
                    Some(b'\n') => b = &b[1..],
                    Some(_) => {}
                    None => self.skip_lf = true,
                }
            }
        }
        self.line.extend_from_slice(b);
        out
    }

    /// В разборе осталось незавершённое событие: строка без конца или поля без пустой строки.
    pub fn pending(&self) -> bool {
        !self.line.is_empty() || self.has_data || self.event.is_some()
    }

    /// Одна полная строка потока (без конца строки).
    fn take_line(&mut self, mut line: &[u8], out: &mut Vec<SseEvent>) {
        if !self.started {
            self.started = true;
            line = line.strip_prefix("\u{feff}".as_bytes()).unwrap_or(line);
        }
        if line.is_empty() {
            if self.has_data {
                out.push(SseEvent {
                    event: self.event.take(),
                    data: std::mem::take(&mut self.data),
                });
            }
            self.event = None;
            self.data.clear();
            self.has_data = false;
            return;
        }
        if line[0] == b':' {
            return;
        }
        let (name, value) = match line.iter().position(|&c| c == b':') {
            Some(i) => {
                let v = &line[i + 1..];
                (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
            }
            None => (line, &b""[..]),
        };
        match name {
            b"event" => self.event = Some(String::from_utf8_lossy(value).into_owned()),
            b"data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(&String::from_utf8_lossy(value));
                self.has_data = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(event: Option<&str>, data: &str) -> SseEvent {
        SseEvent {
            event: event.map(str::to_string),
            data: data.to_string(),
        }
    }

    /// Все концы строк, стык `CRLF` между кусками, комментарии, многострочные `data`, пустое
    /// `data`, поле без двоеточия, `U+FEFF` в начале; событие без `data` не отдаётся. Поток,
    /// поданный по одному байту, даёт те же события, что целиком.
    #[test]
    fn sse_parser_line_rules() {
        let stream = "\u{feff}: ping\r\nevent: a\r\ndata: {\"x\":1}\r\n\r\n\
                      data:один\rdata: два\r\rdata\n\nevent: пусто\n\nid: 7\ndata: [DONE]\n\n";
        let want = vec![
            ev(Some("a"), "{\"x\":1}"),
            ev(None, "один\nдва"),
            ev(None, ""),
            ev(None, "[DONE]"),
        ];
        let mut p = SseParser::new();
        assert_eq!(p.push(stream.as_bytes()), want);
        assert!(!p.pending());
        let mut p = SseParser::new();
        let mut got = Vec::new();
        for b in stream.as_bytes() {
            got.extend(p.push(std::slice::from_ref(b)));
        }
        assert_eq!(got, want);
        assert!(!p.pending());
        // кусок кончился на CR, следующий начался с LF — одна строка, не две
        let mut p = SseParser::new();
        assert!(p.push(b"data: x\r").is_empty());
        assert_eq!(p.push(b"\n\r\n"), vec![ev(None, "x")]);
    }

    /// Обрыв посреди строки или события — [`SseParser::pending`].
    #[test]
    fn sse_parser_pending_on_cut() {
        let mut p = SseParser::new();
        assert!(p.push(b"data: {\"a\":").is_empty());
        assert!(p.pending());
        let mut p = SseParser::new();
        assert!(p.push(b"event: x\ndata: 1\n").is_empty());
        assert!(p.pending());
        assert_eq!(p.push(b"\n"), vec![ev(Some("x"), "1")]);
        assert!(!p.pending());
    }
}
