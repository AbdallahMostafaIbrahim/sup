use diesel::RunQueryDsl;
use std::{path::PathBuf, sync::Arc};
use sup_protocol::{Command, Connector, Event, Incoming, Link, Receipt};
use tokio::sync::mpsc;
use wacore::proto_helpers::{MessageBuilderExt, MessageExt};
use wacore::types::events::{Event as WaEvent, EventKind};
use wacore::types::presence::ReceiptType;
use whatsapp_rust::prelude::*;
use whatsapp_rust::{Jid, MessageId};
use whatsapp_rust_sqlite_storage::{SqliteDatabase, SqliteDatabaseConfig};

/// Connects through whatsapp-rust. The library keeps its session in the
/// account's session database, keyed with Sup's session key on every pooled
/// connection before its migrations run.
pub struct WhatsApp {
    session: PathBuf,
    key_hex: String,
}

impl WhatsApp {
    pub fn new(session: PathBuf, key: &sup_store::Key) -> Self {
        Self {
            session,
            key_hex: key.hex(),
        }
    }
}

impl Connector for WhatsApp {
    fn connect(&self, _token: Option<String>) -> Link {
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (ev_tx, ev_rx) = mpsc::channel(256);
        let session = self.session.to_string_lossy().into_owned();
        let key = self.key_hex.clone();
        tokio::spawn(run(session, key, cmd_rx, ev_tx));
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    }
}

async fn run(
    session: String,
    key: String,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
) {
    let config = SqliteDatabaseConfig::default().with_connection_init(move |conn| {
        diesel::sql_query(format!("PRAGMA key = \"x'{key}'\";")).execute(conn)?;
        diesel::sql_query("SELECT count(*) FROM sqlite_master;").execute(conn)?;
        Ok(())
    });
    let Ok(database) = SqliteDatabase::open(&session, config).await else {
        // Closing the event channel reports the connection as dropped.
        return;
    };
    let tx = events.clone();
    let on_qr = move |code: String, _| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(Event::Pairing { code }).await;
        }
    };
    let tx = events.clone();
    let on_connected = move |client: Arc<Client>| {
        let tx = tx.clone();
        async move {
            let account = client.pn().map(|j| j.to_string()).unwrap_or_default();
            let name = client.push_name();
            // whatsapp-rust resumes from its own store, so the token is a marker.
            let _ = tx
                .send(Event::Connected {
                    account,
                    name,
                    token: "whatsapp-rust".into(),
                })
                .await;
        }
    };
    let tx = events.clone();
    let on_logged_out = move |_| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(Event::LoggedOut).await;
        }
    };
    let tx = events.clone();
    let on_message = move |ctx: MessageContext| {
        let tx = tx.clone();
        let text = ctx.message.text_content().map(str::to_owned);
        let source = &ctx.info.source;
        let incoming = text.map(|text| Incoming {
            id: ctx.info.id.as_str().to_owned(),
            chat: source.chat.to_string(),
            chat_name: if source.is_group {
                String::new()
            } else {
                ctx.info.push_name.to_string()
            },
            sender: source.sender.to_string(),
            sender_name: ctx.info.push_name.to_string(),
            from_me: source.is_from_me,
            text,
            ts: ctx.info.timestamp.as_millis(),
            quote: None,
            ..Default::default()
        });
        async move {
            if let Some(m) = incoming {
                let _ = tx.send(Event::Message(m)).await;
            }
        }
    };
    let tx = events.clone();
    let on_receipt = move |event: Arc<WaEvent>, _client: Arc<Client>| {
        let tx = tx.clone();
        let mapped: Vec<Event> = match &*event {
            WaEvent::Receipt(r) => {
                let status = match r.r#type {
                    ReceiptType::Delivered => Some(Receipt::Delivered),
                    ReceiptType::Read | ReceiptType::ReadSelf => Some(Receipt::Read),
                    _ => None,
                };
                status
                    .map(|status| {
                        r.message_ids
                            .iter()
                            .map(|id| Event::Receipt {
                                id: id.as_str().to_owned(),
                                status,
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            _ => vec![],
        };
        async move {
            for e in mapped {
                let _ = tx.send(e).await;
            }
        }
    };
    let built = Bot::builder()
        .with_backend(database.store(1))
        .on_qr_code(on_qr)
        .on_connected(on_connected)
        .on_logged_out(on_logged_out)
        .on_message(on_message)
        .on_event_for(&[EventKind::Receipt], on_receipt)
        .build()
        .await;
    let Ok(bot) = built else { return };
    let client = bot.client();
    let mut handle = bot.spawn();
    loop {
        tokio::select! {
            _ = &mut handle => break,
            command = commands.recv() => match command {
                None => {
                    let _ = handle.shutdown().await;
                    break;
                }
                Some(Command::Send { id, to, text, quote: _ }) => {
                    let result = async {
                        let jid: Jid = to.parse().map_err(|e| format!("{e}"))?;
                        let message_id = MessageId::new(id.as_str()).map_err(|e| format!("{e}"))?;
                        let request = SendRequest::new(&jid, wa::Message::text(text))
                            .with_options(SendOptions::default().with_message_id(message_id));
                        client.send(request).await.map_err(|e| format!("{e}"))
                    }
                    .await;
                    let event = match result {
                        Ok(_) => Event::Ack { id },
                        Err(reason) => Event::SendFailed { id, reason },
                    };
                    let _ = events.send(event).await;
                }
                Some(Command::Read { chat, ids }) => {
                    let Ok(chat) = chat.parse::<Jid>() else { continue };
                    let group = sup_protocol::is_group(chat.to_string().as_str());
                    for (id, sender) in ids {
                        let sender = if group { sender.parse::<Jid>().ok() } else { None };
                        let _ = client.mark_as_read(&chat, sender.as_ref(), &[id.as_str()]).await;
                    }
                }
                // Not mapped yet: whatsapp-rust has the calls, but they are
                // unverified without a server.
                Some(Command::React { .. } | Command::Edit { .. } | Command::Revoke { .. }) => {}
                Some(Command::Logout) => {
                    let _ = client.logout().await;
                }
            }
        }
    }
}
