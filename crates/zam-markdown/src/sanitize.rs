//! Profiles for documents and reports.
use ammonia::Builder;
use std::borrow::Cow;
use std::sync::LazyLock;
use zero_markdown::sanitize::{URL_SCHEMES, builder};

/// Схемы URL-атрибутов страницы отчёта (M6 §16 п. 15): к обычным добавлена только `vscode` —
/// и только для `<a href>` вида `vscode://file/…` ([`report_filter`]). `file:` в `href` не
/// бывает: ссылка без перехода несёт адрес в `data-url`.
const REPORT_URL_SCHEMES: &[&str] = &["http", "https", "mailto", "vscode"];

pub(crate) static SANITIZER: LazyLock<Builder<'static>> =
    LazyLock::new(|| builder(URL_SCHEMES, filter, &[]));

/// Атрибуты тегов сверх `TAG_ATTRIBUTES` на странице отчёта: адрес ссылки без перехода.
const REPORT_TAG_ATTRIBUTES: &[(&str, &str)] = &[("a", "data-url")];

/// Санитайзер страницы отчёта: тот же allowlist, схемы — [`REPORT_URL_SCHEMES`], `href` — только
/// ссылкам, по которым разрешён переход, прочим — `data-url` ([`report_filter`]).
pub(crate) static REPORT_SANITIZER: LazyLock<Builder<'static>> =
    LazyLock::new(|| builder(REPORT_URL_SCHEMES, report_filter, REPORT_TAG_ATTRIBUTES));

/// Санитизирует HTML-фрагмент по allowlist рендера. Вызывается из
/// [`render_html`](crate::render_html); публична для тестов и для HTML,
/// собранного вне рендера.
pub fn sanitize_html(html: &str) -> String {
    SANITIZER.clean(html).to_string()
}

/// Санитизирует HTML страницы отчёта: как [`sanitize_html`], но `<a href>` разрешён ещё адрес
/// `vscode://file/…` ([`zam_core::link::report_link_clickable`]), а ссылке без перехода (`file:`,
/// прочие `vscode:`) — атрибут `data-url` с адресом. Вызывается из
/// [`render_report_html`](crate::render_report_html).
pub fn sanitize_report_html(html: &str) -> String {
    REPORT_SANITIZER.clean(html).to_string()
}

/// [`filter`] отчёта:
/// - `a[href]` — только адрес, по которому разрешён переход
///   ([`zam_core::link::report_link_clickable`]): `file:` и `vscode:` не вида `vscode://file/…`
///   без `href` остаются и тогда, когда HTML собран не рендером;
/// - `a[data-url]` — адрес ссылки без перехода: только схемы `file` и `vscode`;
/// - `src` картинки, видео и аудио (единственный другой URL-атрибут из `TAG_ATTRIBUTES`) —
///   без `vscode:`: файл с диска пользователя странице отчёта не нужен (и CSP WebUI
///   `img-src 'self' data: blob:` его не покажет).
///
/// Текстовые атрибуты (`alt`, `title`) с двоеточием не трогаются.
fn report_filter<'u>(element: &str, attribute: &str, value: &'u str) -> Option<Cow<'u, str>> {
    use zam_core::link::{report_link_clickable, url_scheme};
    let ok = match (element, attribute) {
        ("a", "href") => report_link_clickable(value),
        // адрес показывают человеку (подсказка, печать): невидимые, bidi и управляющие символы
        // подменили бы его вид — такая ссылка остаётся текстом
        ("a", "data-url") => {
            matches!(url_scheme(value).as_deref(), Some("file" | "vscode"))
                && !value
                    .chars()
                    .any(|c| c.is_control() || zam_core::text::is_invisible(c))
        }
        (_, "src") => url_scheme(value).is_none_or(|s| URL_SCHEMES.contains(&s.as_str())),
        _ => true,
    };
    if !ok {
        return None;
    }
    filter(element, attribute, value)
}

fn filter<'u>(element: &str, attribute: &str, value: &'u str) -> Option<Cow<'u, str>> {
    zero_markdown::sanitize::filter(element, attribute, value, zam_core::text::is_invisible)
}
