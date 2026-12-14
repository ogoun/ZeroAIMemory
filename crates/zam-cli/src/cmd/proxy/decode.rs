//! Распаковка тела запроса или ответа для разбора и обратное кодирование пересобранного запроса
//! (M9.1 §7.4, §12). Неизменённые запросы и ответы передаются исходными байтами.
//!
//! - `identity` (и нет `Content-Encoding`), `gzip` (`x-gzip` — его старое имя, RFC 9110 §8.4.1.3;
//!   flate2, несколько членов подряд), `zstd` (несколько кадров подряд) — с пределом размера
//!   результата: распаковка сверх предела прерывается, бомба не раздувает память.
//! - `br`, `deflate`, цепочка кодировок и прочее — [`DecodeError::Unsupported`]: разбор такой копии
//!   отмечается `partial` (решение плана M9.1: новых библиотек не добавлять).
use std::borrow::Cow;
use std::io::{Read, Write};

/// Почему копия не распакована.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// Кодировка не поддерживается разбором.
    Unsupported,
    /// Результат больше предела.
    TooLarge,
    /// Сжатые данные повреждены или оборваны.
    Corrupt,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DecodeError::Unsupported => "сжатие тела не поддерживается разбором",
            DecodeError::TooLarge => "распакованное тело больше предела разбора",
            DecodeError::Corrupt => "сжатое тело повреждено или оборвано",
        })
    }
}

impl std::error::Error for DecodeError {}

/// Кодировка из `Content-Encoding`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coding {
    Identity,
    Gzip,
    Zstd,
}

/// Кодировка по значению `Content-Encoding` (регистр и пробелы по краям не важны); `None` —
/// не поддерживается.
fn coding(encoding: Option<&str>) -> Option<Coding> {
    let Some(e) = encoding.map(str::trim) else {
        return Some(Coding::Identity);
    };
    if e.is_empty() || e.eq_ignore_ascii_case("identity") {
        Some(Coding::Identity)
    } else if e.eq_ignore_ascii_case("gzip") || e.eq_ignore_ascii_case("x-gzip") {
        Some(Coding::Gzip)
    } else if e.eq_ignore_ascii_case("zstd") {
        Some(Coding::Zstd)
    } else {
        None
    }
}

/// Кодировку `encoding` разбор умеет распаковать ([`decode`]).
pub fn supported(encoding: Option<&str>) -> bool {
    coding(encoding).is_some()
}

/// Тело `bytes` в кодировке `encoding` (значение `Content-Encoding`, `None` — без сжатия),
/// распакованное не больше чем в `max` байт (модуль).
pub fn decode<'a>(
    encoding: Option<&str>,
    bytes: &'a [u8],
    max: usize,
) -> Result<Cow<'a, [u8]>, DecodeError> {
    match coding(encoding).ok_or(DecodeError::Unsupported)? {
        Coding::Identity if bytes.len() > max => Err(DecodeError::TooLarge),
        Coding::Identity => Ok(Cow::Borrowed(bytes)),
        Coding::Gzip => read_capped(flate2::read::MultiGzDecoder::new(bytes), max).map(Cow::Owned),
        Coding::Zstd => {
            let d = zstd::stream::read::Decoder::with_buffer(bytes)
                .map_err(|_| DecodeError::Corrupt)?;
            read_capped(d, max).map(Cow::Owned)
        }
    }
}

/// Потоковая распаковка ответа: выданные байты забираются после каждого куска.
pub struct StreamDecoder {
    inner: StreamInner,
    decoded: usize,
}

enum StreamInner {
    Gzip(Box<flate2::write::MultiGzDecoder<Vec<u8>>>),
    Zstd(zstd::stream::write::Decoder<'static, Vec<u8>>),
}

impl std::fmt::Debug for StreamInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            StreamInner::Gzip(_) => "Gzip",
            StreamInner::Zstd(_) => "Zstd",
        })
    }
}

impl std::fmt::Debug for StreamDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamDecoder")
            .field("inner", &self.inner)
            .field("decoded", &self.decoded)
            .finish()
    }
}

impl StreamDecoder {
    pub fn new(encoding: &str) -> Result<Self, DecodeError> {
        let inner = match coding(Some(encoding)).ok_or(DecodeError::Unsupported)? {
            Coding::Identity => return Err(DecodeError::Unsupported),
            Coding::Gzip => {
                StreamInner::Gzip(Box::new(flate2::write::MultiGzDecoder::new(Vec::new())))
            }
            Coding::Zstd => StreamInner::Zstd(
                zstd::stream::write::Decoder::new(Vec::new()).map_err(|_| DecodeError::Corrupt)?,
            ),
        };
        Ok(Self { inner, decoded: 0 })
    }

    pub fn push(&mut self, bytes: &[u8], max: usize) -> Result<Vec<u8>, DecodeError> {
        let out = match &mut self.inner {
            StreamInner::Gzip(d) => {
                d.write_all(bytes).map_err(|_| DecodeError::Corrupt)?;
                d.flush().map_err(|_| DecodeError::Corrupt)?;
                std::mem::take(d.get_mut())
            }
            StreamInner::Zstd(d) => {
                d.write_all(bytes).map_err(|_| DecodeError::Corrupt)?;
                d.flush().map_err(|_| DecodeError::Corrupt)?;
                std::mem::take(d.get_mut())
            }
        };
        self.cap(out, max)
    }

    pub fn finish(self, max: usize) -> Result<Vec<u8>, DecodeError> {
        let out = match self.inner {
            StreamInner::Gzip(d) => d.finish().map_err(|_| DecodeError::Corrupt)?,
            StreamInner::Zstd(d) => d.finish().map_err(|_| DecodeError::Corrupt)?,
        };
        if self.decoded.saturating_add(out.len()) > max {
            Err(DecodeError::TooLarge)
        } else {
            Ok(out)
        }
    }

    fn cap(&mut self, out: Vec<u8>, max: usize) -> Result<Vec<u8>, DecodeError> {
        self.decoded = self.decoded.saturating_add(out.len());
        if self.decoded > max {
            Err(DecodeError::TooLarge)
        } else {
            Ok(out)
        }
    }
}

/// Закодировать пересобранное тело той же кодировкой, что была у исходного запроса.
pub fn encode(encoding: Option<&str>, bytes: &[u8]) -> Result<Vec<u8>, DecodeError> {
    match coding(encoding).ok_or(DecodeError::Unsupported)? {
        Coding::Identity => Ok(bytes.to_vec()),
        Coding::Gzip => {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(bytes).map_err(|_| DecodeError::Corrupt)?;
            encoder.finish().map_err(|_| DecodeError::Corrupt)
        }
        Coding::Zstd => zstd::encode_all(bytes, 3).map_err(|_| DecodeError::Corrupt),
    }
}

/// Всё из `r`, но не больше `max` байт: на байт больше — [`DecodeError::TooLarge`].
fn read_capped(r: impl Read, max: usize) -> Result<Vec<u8>, DecodeError> {
    let cap = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    let mut out = Vec::new();
    r.take(cap)
        .read_to_end(&mut out)
        .map_err(|_| DecodeError::Corrupt)?;
    if out.len() > max {
        return Err(DecodeError::TooLarge);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gzip(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    /// identity, gzip (и `x-gzip`, регистр), zstd; предел — ровно `max` проходит, на байт больше —
    /// `TooLarge` (в том числе бомба); `br` и `deflate` — `Unsupported`; обрыв — `Corrupt`.
    #[test]
    fn decode_codings_and_limits() {
        let body = "тело ответа ".repeat(1000).into_bytes();
        let n = body.len();
        assert_eq!(decode(None, &body, n).unwrap(), body);
        assert!(matches!(decode(None, &body, n), Ok(Cow::Borrowed(_))));
        assert_eq!(decode(Some(" Identity "), &body, n).unwrap(), body);
        assert_eq!(decode(None, &body, n - 1), Err(DecodeError::TooLarge));
        let gz = gzip(&body);
        assert_eq!(decode(Some("gzip"), &gz, n).unwrap(), body);
        assert_eq!(decode(Some("X-GZIP"), &gz, n).unwrap(), body);
        assert_eq!(decode(Some("gzip"), &gz, n - 1), Err(DecodeError::TooLarge));
        let zs = zstd::encode_all(&body[..], 3).unwrap();
        assert_eq!(decode(Some("zstd"), &zs, n).unwrap(), body);
        assert_eq!(decode(Some("zstd"), &zs, n - 1), Err(DecodeError::TooLarge));
        // бомба: 16 МиБ нулей сжимаются в килобайты, распаковка останавливается на пределе
        let bomb = zstd::encode_all(&vec![0u8; 16 << 20][..], 3).unwrap();
        assert!(bomb.len() < 64 * 1024, "{}", bomb.len());
        assert_eq!(
            decode(Some("zstd"), &bomb, 1 << 20),
            Err(DecodeError::TooLarge)
        );
        for e in ["br", "deflate", "gzip, br", "compress"] {
            assert_eq!(
                decode(Some(e), &gz, n),
                Err(DecodeError::Unsupported),
                "{e}"
            );
            assert!(!supported(Some(e)), "{e}");
        }
        assert!(supported(None) && supported(Some("gzip")) && supported(Some("zstd")));
        assert_eq!(
            decode(Some("gzip"), &gz[..gz.len() / 2], n),
            Err(DecodeError::Corrupt)
        );
        assert_eq!(
            decode(Some("zstd"), &zs[..zs.len() / 2], n),
            Err(DecodeError::Corrupt)
        );
    }

    #[test]
    fn encode_roundtrip() {
        let body = r#"{"messages":[{"role":"user","content":"текст"}]}"#
            .as_bytes()
            .repeat(100);
        for encoding in [
            None,
            Some("identity"),
            Some("gzip"),
            Some("x-gzip"),
            Some("zstd"),
        ] {
            let encoded = encode(encoding, &body).unwrap();
            assert_eq!(decode(encoding, &encoded, body.len()).unwrap(), body);
        }
        assert_eq!(encode(Some("br"), &body), Err(DecodeError::Unsupported));
    }
}
