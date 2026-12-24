//! Sup's local MCP server. An assistant such as Claude Code starts
//! `sup --mcp`, a small stdio program ([`bridge`]). It speaks MCP to the
//! assistant and a private JSON-lines protocol ([`wire`]) over a named pipe
//! to the running Sup process ([`host`]). On macOS the pipe is a Unix domain
//! socket.
//!
//! Sup owns the archive and the WhatsApp connection, so every decision is
//! made there: whether the server is on, the access level, the app lock and
//! the rate limits. The bridge holds no data and can be replaced by any
//! program the same user runs. See docs/mcp.md.

pub mod bridge;
pub mod catalog;
pub mod host;
mod limits;
mod read;
mod render;
mod resolve;
mod schema;
mod wait;
pub mod wire;
mod write;

pub use catalog::Level;
pub use host::{App, Client, Entry, Host, Info, Prepared, SendAs, Ui};
pub use limits::Rates;

/// What a call returns when it does not succeed.
#[derive(Clone, Debug, PartialEq)]
pub struct Fail {
    /// A stable name for programs, such as `ambiguous_recipient`.
    pub code: &'static str,
    /// What happened and what to do, for the assistant.
    pub message: String,
    /// More fields, such as candidates. `Null` for none.
    pub extra: serde_json::Value,
}

impl Fail {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            extra: serde_json::Value::Null,
        }
    }

    fn with(mut self, extra: serde_json::Value) -> Self {
        self.extra = extra;
        self
    }

    fn not_found(what: &str) -> Self {
        Self::new("not_found", format!("Sup has no {what}"))
    }
}

type Outcome<T> = Result<T, Fail>;
