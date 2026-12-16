//! Sup's protocol boundary. The engine speaks these types. Adapters
//! translate them to a real protocol library; [`mock`] simulates a server
//! for tests and the offline mock mode. No library type crosses this line.

pub mod mock;

use tokio::sync::mpsc;

/// A WhatsApp address, such as `name@s.whatsapp.net` or `id@g.us`.
pub type Jid = String;

pub fn is_group(jid: &str) -> bool {
    jid.ends_with("@g.us")
}

/// A message that arrived from the network.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub id: String,
    pub chat: Jid,
    pub chat_name: String,
    pub sender: Jid,
    pub sender_name: String,
    pub from_me: bool,
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub ts: i64,
    pub quote: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receipt {
    Delivered,
    Read,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Send text. The client picks `id`, so a retry with the same ID lets
    /// the server recognize a message it already has.
    Send {
        id: String,
        to: Jid,
        text: String,
        quote: Option<String>,
    },
    /// Report messages as read. Each entry is a message ID and its sender.
    Read {
        chat: Jid,
        ids: Vec<(String, Jid)>,
    },
    Logout,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Show this code so a phone can link the device.
    Pairing {
        code: String,
    },
    /// Linked and online. Keep `token` to resume without pairing.
    Connected {
        account: Jid,
        name: String,
        token: String,
    },
    /// The phone removed this device. The session is gone.
    LoggedOut,
    Message(Incoming),
    /// The server accepted our message.
    Ack {
        id: String,
    },
    Receipt {
        id: String,
        status: Receipt,
    },
    SendFailed {
        id: String,
        reason: String,
    },
}

/// One connection. When `events` closes, the connection is gone.
pub struct Link {
    pub commands: mpsc::Sender<Command>,
    pub events: mpsc::Receiver<Event>,
}

/// Opens connections. `token` resumes a saved session.
pub trait Connector: Send + Sync + 'static {
    fn connect(&self, token: Option<String>) -> Link;
}

/// A new message ID in the style WhatsApp Web uses.
pub fn new_message_id() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("system random source");
    format!("3EB0{}", hex::encode_upper(bytes))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}
