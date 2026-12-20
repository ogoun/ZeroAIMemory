//! Document metadata and report-specific link policy.
use crate::doc::{Link, OutlineItem, doc_from_root, outline};
use crate::options::comrak_options;
use crate::sanitize::{REPORT_SANITIZER, SANITIZER};
use comrak::Arena;
use serde::Serialize;
pub use zero_markdown::render::{
    LinkResolution, NoResolve, RENDER_VERSION, Resolver, attachment_ref,
};
use zero_markdown::render::{LinkTarget, render_tree};
pub(crate) use zero_markdown::render::{is_callout, key, make_callout};

/// Результат рендера.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rendered {
    /// Санитизированный HTML.
    pub html: String,
    /// Оглавление H1–H3 (`outline(&parse(src))`).
    pub toc: Vec<OutlineItem>,
    /// Ссылки документа (`parse(src).links`).
    pub links: Vec<Link>,
    /// Битые вики-ссылки и неразрешённые вложения, по порядку документа.
    pub warnings: Vec<String>,
}

/// Рендерит заметку в санитизированный HTML. Не паникует на любом входе.
pub fn render_html(src: &str, resolver: &dyn Resolver) -> Rendered {
    render(src, resolver, false)
}

/// Рендерит тело отчёта (M6 §16 п. 15): как [`render_html`], но ссылкам (не картинкам)
/// разрешены схемы [`zam_core::REPORT_LINK_SCHEMES`] — к `http`, `https`, `mailto` добавлены
/// `vscode:` и `file:`. `href` получает только ссылка, по которой разрешён переход
/// ([`zam_core::link::report_link_clickable`]: `http`, `https`, `mailto`, `vscode://file/…`), и
/// каждая такая ссылка со схемой или `//host` — `rel="noopener noreferrer"`. Ссылке `file:` и
/// прочим `vscode:` вместо `href` пишется `data-url` с адресом: перехода из HTML нет, что бы ни
/// делал потребитель страницы. Ссылка с иной схемой остаётся без обоих атрибутов. HTML заметок
/// этот рендер не меняет: [`RENDER_VERSION`] прежняя.
pub fn render_report_html(src: &str, resolver: &dyn Resolver) -> Rendered {
    render(src, resolver, true)
}

fn render(src: &str, resolver: &dyn Resolver, report: bool) -> Rendered {
    let arena = Arena::new();
    let options = comrak_options();
    let root = zero_markdown::render::parse_for_display(&arena, src, &options);
    // Doc строится до проходов: они меняют текстовые узлы callout
    let doc = doc_from_root(src, root);

    let (html, warnings) = render_tree(
        &arena,
        root,
        &options,
        resolver,
        report.then_some(report_link),
        if report {
            &REPORT_SANITIZER
        } else {
            &SANITIZER
        },
    );
    Rendered {
        html,
        toc: outline(&doc),
        links: doc.links,
        warnings,
    }
}

fn report_link(url: &str) -> LinkTarget {
    match zam_core::link::url_scheme(url) {
        None => LinkTarget::Standard,
        Some(s) if !zam_core::link::report_scheme_allowed(&s) => LinkTarget::Blocked,
        Some(_) if zam_core::link::report_link_clickable(url) => LinkTarget::External,
        Some(_) => LinkTarget::DisplayOnly,
    }
}
