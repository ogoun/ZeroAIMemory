//! Explicit subscriptions, no automatic model calls. Watch emits one JSON page per line.
use super::{Ctx, emit_json};
use crate::client::{CliError, read_json};
use serde_json::json;
use std::io::Write;

#[derive(clap::Subcommand, Debug)]
pub enum Chat {
    /// Open a room and return a private handle and shareable link
    Create,
    /// Join on the configured server, not a URL supplied by another agent
    Join { link: String },
    /// Send text. Reuse the same key on retry
    Send {
        handle: String,
        text: String,
        #[arg(long)]
        key: Option<String>,
    },
    /// Fetch messages after a sequence number, optionally follow as JSON lines
    Read {
        handle: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long)]
        follow: bool,
    },
    /// Disconnect a guest
    Leave { handle: String },
    /// Delete chat history and revoke everyone's access permanently (creator only)
    Close { handle: String },
}

pub fn run(ctx: &Ctx, cmd: Chat) -> Result<(), CliError> {
    let body = match cmd {
        Chat::Create => json!({"action":"create"}),
        Chat::Join { link } => json!({"action":"join","link":link}),
        Chat::Send { handle, text, key } => {
            json!({"action":"send","handle":handle,"text":text,"key":key})
        }
        Chat::Read {
            handle,
            after,
            follow,
        } => {
            let mut page = json!({"action":"read","handle":handle,"after":after});
            if follow {
                loop {
                    let result = read_json(ctx.client.post_json("/chat", &page)?)?;
                    let next = result["next"]
                        .as_u64()
                        .ok_or_else(|| CliError::input("Missing chat cursor"))?;
                    if page["after"] != next {
                        let mut out = std::io::stdout().lock();
                        if let Err(e) = writeln!(out, "{result}").and_then(|_| out.flush()) {
                            if e.kind() == std::io::ErrorKind::BrokenPipe {
                                return Ok(());
                            }
                            return Err(CliError::input(e.to_string()));
                        }
                        page["after"] = json!(next);
                    }
                    if result["more"] != true {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                }
            }
            page
        }
        Chat::Leave { handle } => json!({"action":"leave","handle":handle}),
        Chat::Close { handle } => json!({"action":"close","handle":handle}),
    };
    emit_json(&read_json(ctx.client.post_json("/chat", &body)?)?)
}
