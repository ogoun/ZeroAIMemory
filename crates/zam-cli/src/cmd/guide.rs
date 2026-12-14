//! `zam guide` — краткий протокол работы агента с памятью; `--full` — полный Markdown
//! (`GET /api/v1/agent-guide`, §9.3, §14).
use super::{Ctx, emit};
use crate::client::{CliError, read_text};

pub fn run(ctx: &Ctx, lang: &str, full: bool) -> Result<(), CliError> {
    let brief = if full { "false" } else { "true" };
    let r = ctx
        .client
        .get("/agent-guide", &[("lang", lang), ("brief", brief)])?;
    let mut text = read_text(r)?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    emit(text.as_bytes())
}
