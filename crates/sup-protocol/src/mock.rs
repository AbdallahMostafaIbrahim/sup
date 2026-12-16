//! A deterministic, in-process WhatsApp-like server. It links devices with
//! pairing codes, routes direct and group messages, acknowledges sends,
//! sends delivery and read receipts, queues messages for offline accounts
//! and recognizes repeated message IDs. Faults reproduce lost
//! acknowledgments, refused sends, duplicate deliveries and unreachable
//! networks. It is Sup's own mock and does not model the real protocol's
//! encryption or framing.

use crate::{Command, Connector, Event, Incoming, Jid, Link, Receipt, is_group, now_ms};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Accept the next send but lose its acknowledgment.
    DropNextAck,
    /// Refuse the next send.
    FailNextSend,
    /// Deliver the next message twice.
    DuplicateNextDelivery,
}

#[derive(Default)]
struct Account {
    name: String,
    /// IDs this account has sent, to recognize retries.
    sent: HashSet<String>,
    queue: Vec<Event>,
    reachable: bool,
}

struct Client {
    account: Option<Jid>,
    tx: mpsc::Sender<Event>,
}

struct Group {
    name: String,
    members: Vec<Jid>,
}

#[derive(Default)]
struct State {
    accounts: HashMap<Jid, Account>,
    groups: HashMap<Jid, Group>,
    tokens: HashMap<String, Jid>,
    codes: HashMap<String, u64>,
    clients: HashMap<u64, Client>,
    /// Message ID to sender and recipients still waiting for delivery.
    waiting: HashMap<String, (Jid, usize)>,
    deliveries: HashMap<String, usize>,
    faults: Vec<Fault>,
    auto_pair: Option<Jid>,
    next: u64,
}

#[derive(Clone, Default)]
pub struct MockServer(Arc<Mutex<State>>);

impl MockServer {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn register(&self, jid: &str, name: &str) {
        self.state().accounts.insert(
            jid.into(),
            Account {
                name: name.into(),
                reachable: true,
                ..Default::default()
            },
        );
    }

    pub fn group(&self, jid: &str, name: &str, members: &[&str]) {
        self.state().groups.insert(
            jid.into(),
            Group {
                name: name.into(),
                members: members.iter().map(|m| m.to_string()).collect(),
            },
        );
    }

    /// Link unpaired connections to `jid` right after showing the code, as
    /// if the phone scanned it.
    pub fn set_auto_pair(&self, jid: Option<&str>) {
        self.state().auto_pair = jid.map(Into::into);
    }

    pub fn inject(&self, fault: Fault) {
        self.state().faults.push(fault);
    }

    /// Simulate the phone scanning a pairing code.
    pub fn scan(&self, code: &str, jid: &str) -> bool {
        let mut s = self.state();
        let Some(client) = s.codes.remove(code) else {
            return false;
        };
        s.pair(client, jid)
    }

    /// Drop every connection of `jid`, as a network failure would.
    pub fn disconnect(&self, jid: &str) {
        self.state()
            .clients
            .retain(|_, c| c.account.as_deref() != Some(jid));
    }

    /// Make new connections for `jid` fail until it is reachable again.
    pub fn set_reachable(&self, jid: &str, reachable: bool) {
        let mut s = self.state();
        if let Some(a) = s.accounts.get_mut(jid) {
            a.reachable = reachable;
        }
        if !reachable {
            s.clients.retain(|_, c| c.account.as_deref() != Some(jid));
        }
    }

    /// The phone unlinks the device: tokens stop working.
    pub fn revoke(&self, jid: &str) {
        let mut s = self.state();
        s.tokens.retain(|_, a| a != jid);
        for c in s
            .clients
            .values()
            .filter(|c| c.account.as_deref() == Some(jid))
        {
            let _ = c.tx.try_send(Event::LoggedOut);
        }
        s.clients.retain(|_, c| c.account.as_deref() != Some(jid));
    }

    /// How many times the server handed message `id` to a recipient.
    pub fn deliveries(&self, id: &str) -> usize {
        self.state().deliveries.get(id).copied().unwrap_or(0)
    }

    pub fn is_online(&self, jid: &str) -> bool {
        self.state()
            .clients
            .values()
            .any(|c| c.account.as_deref() == Some(jid))
    }

    /// Open a connection. Must run inside a Tokio runtime.
    pub fn open(&self, token: Option<String>) -> Link {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Command>(64);
        let (ev_tx, ev_rx) = mpsc::channel::<Event>(256);
        let id = {
            let mut s = self.state();
            s.next += 1;
            let id = s.next;
            let resumed = token.as_ref().and_then(|t| s.tokens.get(t).cloned());
            let blocked = |s: &State, jid: &Jid| s.accounts.get(jid).is_some_and(|a| !a.reachable);
            match resumed {
                Some(jid) if blocked(&s, &jid) => {
                    return Link {
                        commands: cmd_tx,
                        events: closed(),
                    };
                }
                Some(jid) => {
                    s.clients.insert(
                        id,
                        Client {
                            account: None,
                            tx: ev_tx,
                        },
                    );
                    s.connect(id, jid, token.unwrap());
                }
                None => {
                    let code = format!("2@mock-{id}-{}", crate::new_message_id());
                    let _ = ev_tx.try_send(Event::Pairing { code: code.clone() });
                    s.clients.insert(
                        id,
                        Client {
                            account: None,
                            tx: ev_tx,
                        },
                    );
                    if let Some(jid) = s.auto_pair.clone() {
                        s.pair(id, &jid);
                    } else {
                        s.codes.insert(code, id);
                    }
                }
            }
            id
        };
        let server = self.clone();
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                if !server.state().handle(id, cmd) {
                    break;
                }
            }
            server.state().clients.remove(&id);
        });
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    }
}

fn closed() -> mpsc::Receiver<Event> {
    mpsc::channel(1).1
}

impl Connector for MockServer {
    fn connect(&self, token: Option<String>) -> Link {
        self.open(token)
    }
}

impl State {
    fn pair(&mut self, client: u64, jid: &str) -> bool {
        if !self.accounts.contains_key(jid) || !self.clients.contains_key(&client) {
            return false;
        }
        let token = format!("token-{}", crate::new_message_id());
        self.tokens.insert(token.clone(), jid.into());
        self.connect(client, jid.into(), token);
        true
    }

    fn connect(&mut self, client: u64, jid: Jid, token: String) {
        let name = self
            .accounts
            .get(&jid)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let Some(c) = self.clients.get_mut(&client) else {
            return;
        };
        c.account = Some(jid.clone());
        let _ = c.tx.try_send(Event::Connected {
            account: jid.clone(),
            name,
            token,
        });
        let queued = self
            .accounts
            .get_mut(&jid)
            .map(|a| std::mem::take(&mut a.queue))
            .unwrap_or_default();
        for event in queued {
            self.deliver(&jid, event);
        }
    }

    fn online(&self, jid: &str) -> Vec<mpsc::Sender<Event>> {
        self.clients
            .values()
            .filter(|c| c.account.as_deref() == Some(jid))
            .map(|c| c.tx.clone())
            .collect()
    }

    /// Hand an event to an account, or queue it until the account is online.
    fn deliver(&mut self, jid: &str, event: Event) {
        let online = self.online(jid);
        if online.is_empty() {
            if let Some(a) = self.accounts.get_mut(jid) {
                a.queue.push(event);
            }
            return;
        }
        let duplicate =
            matches!(event, Event::Message(_)) && self.take(Fault::DuplicateNextDelivery);
        for tx in &online {
            let _ = tx.try_send(event.clone());
            if duplicate {
                let _ = tx.try_send(event.clone());
            }
        }
        if let Event::Message(m) = &event {
            *self.deliveries.entry(m.id.clone()).or_default() += 1;
            if let Some((sender, left)) = self.waiting.get_mut(&m.id) {
                *left -= 1;
                if *left == 0 {
                    let sender = sender.clone();
                    self.waiting.remove(&m.id);
                    self.deliver(
                        &sender,
                        Event::Receipt {
                            id: m.id.clone(),
                            status: Receipt::Delivered,
                        },
                    );
                }
            }
        }
    }

    fn take(&mut self, fault: Fault) -> bool {
        match self.faults.iter().position(|f| *f == fault) {
            Some(i) => {
                self.faults.remove(i);
                true
            }
            None => false,
        }
    }

    fn reply(&self, client: u64, event: Event) {
        if let Some(c) = self.clients.get(&client) {
            let _ = c.tx.try_send(event);
        }
    }

    /// Returns false when the connection should close.
    fn handle(&mut self, client: u64, cmd: Command) -> bool {
        let Some(me) = self.clients.get(&client).and_then(|c| c.account.clone()) else {
            if let Command::Send { id, .. } = cmd {
                self.reply(
                    client,
                    Event::SendFailed {
                        id,
                        reason: "This device is not linked".into(),
                    },
                );
            }
            return true;
        };
        match cmd {
            Command::Send {
                id,
                to,
                text,
                quote,
            } => {
                if self.take(Fault::FailNextSend) {
                    self.reply(
                        client,
                        Event::SendFailed {
                            id,
                            reason: "The server refused the message".into(),
                        },
                    );
                    return true;
                }
                let first = self
                    .accounts
                    .get_mut(&me)
                    .is_some_and(|a| a.sent.insert(id.clone()));
                // The server acknowledges before it routes, as WhatsApp does.
                if !self.take(Fault::DropNextAck) {
                    self.reply(client, Event::Ack { id: id.clone() });
                }
                if first {
                    let me_name = self
                        .accounts
                        .get(&me)
                        .map(|a| a.name.clone())
                        .unwrap_or_default();
                    let (chat, chat_name, recipients) = if is_group(&to) {
                        let Some(g) = self.groups.get(&to) else {
                            self.reply(
                                client,
                                Event::SendFailed {
                                    id,
                                    reason: "Unknown group".into(),
                                },
                            );
                            return true;
                        };
                        let members = g
                            .members
                            .iter()
                            .filter(|m| **m != me)
                            .cloned()
                            .collect::<Vec<_>>();
                        (to.clone(), g.name.clone(), members)
                    } else {
                        if !self.accounts.contains_key(&to) {
                            self.reply(
                                client,
                                Event::SendFailed {
                                    id,
                                    reason: "Unknown recipient".into(),
                                },
                            );
                            return true;
                        }
                        (me.clone(), me_name.clone(), vec![to.clone()])
                    };
                    let incoming = Incoming {
                        id: id.clone(),
                        chat,
                        chat_name,
                        sender: me.clone(),
                        sender_name: me_name,
                        from_me: false,
                        text,
                        ts: now_ms(),
                        quote,
                    };
                    self.waiting
                        .insert(id.clone(), (me.clone(), recipients.len()));
                    for r in recipients {
                        self.deliver(&r, Event::Message(incoming.clone()));
                    }
                }
            }
            Command::Read { ids, .. } => {
                for (id, sender) in ids {
                    self.deliver(
                        &sender,
                        Event::Receipt {
                            id,
                            status: Receipt::Read,
                        },
                    );
                }
            }
            Command::Logout => {
                self.tokens.retain(|_, a| *a != me);
                self.reply(client, Event::LoggedOut);
                self.clients.remove(&client);
                return false;
            }
        }
        true
    }
}

/// A scripted contact for mock mode. It reads each message after `delay`,
/// then replies with `reply(text)`. In groups it replies only when its first
/// name appears in the text.
pub fn spawn_bot(
    server: &MockServer,
    jid: &str,
    reply: fn(&str) -> String,
    delay: Duration,
) -> tokio::task::JoinHandle<()> {
    let jid = jid.to_string();
    let first_name = server
        .state()
        .accounts
        .get(&jid)
        .map(|a| a.name.split(' ').next().unwrap_or("").to_lowercase())
        .unwrap_or_default();
    let mut link = {
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (ev_tx, ev_rx) = mpsc::channel(256);
        let mut s = server.state();
        s.next += 1;
        let id = s.next;
        s.clients.insert(
            id,
            Client {
                account: None,
                tx: ev_tx,
            },
        );
        let token = format!("bot-{jid}");
        s.tokens.insert(token.clone(), jid.clone());
        s.connect(id, jid.clone(), token);
        drop(s);
        let server = server.clone();
        let mut cmd_rx: mpsc::Receiver<Command> = cmd_rx;
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                if !server.state().handle(id, cmd) {
                    break;
                }
            }
        });
        Link {
            commands: cmd_tx,
            events: ev_rx,
        }
    };
    tokio::spawn(async move {
        while let Some(event) = link.events.recv().await {
            let Event::Message(m) = event else { continue };
            if is_group(&m.chat) && !m.text.to_lowercase().contains(&first_name) {
                continue;
            }
            tokio::time::sleep(delay).await;
            let _ = link
                .commands
                .send(Command::Read {
                    chat: m.chat.clone(),
                    ids: vec![(m.id.clone(), m.sender.clone())],
                })
                .await;
            tokio::time::sleep(delay).await;
            let to = if is_group(&m.chat) {
                m.chat.clone()
            } else {
                m.sender.clone()
            };
            let _ = link
                .commands
                .send(Command::Send {
                    id: crate::new_message_id(),
                    to,
                    text: reply(&m.text),
                    quote: Some(m.id),
                })
                .await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn next(link: &mut Link) -> Event {
        tokio::time::timeout(Duration::from_secs(2), link.events.recv())
            .await
            .expect("event in time")
            .expect("connection open")
    }

    fn server() -> MockServer {
        let s = MockServer::new();
        s.register("a@s.whatsapp.net", "Ada Mock");
        s.register("b@s.whatsapp.net", "Bo Mock");
        s
    }

    async fn linked(s: &MockServer, jid: &str) -> (Link, String) {
        let mut link = s.open(None);
        let Event::Pairing { code } = next(&mut link).await else {
            panic!()
        };
        assert!(s.scan(&code, jid));
        let Event::Connected { token, .. } = next(&mut link).await else {
            panic!()
        };
        (link, token)
    }

    #[tokio::test]
    async fn pairing_resume_and_logout() {
        let s = server();
        let (link, token) = linked(&s, "a@s.whatsapp.net").await;
        assert!(!s.scan("2@unknown", "a@s.whatsapp.net"));
        drop(link);
        let mut again = s.open(Some(token.clone()));
        assert!(
            matches!(next(&mut again).await, Event::Connected { .. }),
            "the token resumes"
        );
        again.commands.send(Command::Logout).await.unwrap();
        assert_eq!(next(&mut again).await, Event::LoggedOut);
        let mut after = s.open(Some(token));
        assert!(
            matches!(next(&mut after).await, Event::Pairing { .. }),
            "a revoked token pairs again"
        );
    }

    #[tokio::test]
    async fn send_ack_receipts_and_offline_queue() {
        let s = server();
        let (mut a, _) = linked(&s, "a@s.whatsapp.net").await;
        let send = |id: &str| Command::Send {
            id: id.into(),
            to: "b@s.whatsapp.net".into(),
            text: "hi".into(),
            quote: None,
        };
        a.commands.send(send("m1")).await.unwrap();
        assert_eq!(next(&mut a).await, Event::Ack { id: "m1".into() });
        assert_eq!(
            s.deliveries("m1"),
            0,
            "B is offline, so the server queues it"
        );
        let (mut b, _) = linked(&s, "b@s.whatsapp.net").await;
        let Event::Message(m) = next(&mut b).await else {
            panic!()
        };
        assert_eq!((m.id.as_str(), m.chat.as_str()), ("m1", "a@s.whatsapp.net"));
        assert_eq!(
            next(&mut a).await,
            Event::Receipt {
                id: "m1".into(),
                status: Receipt::Delivered
            }
        );
        b.commands
            .send(Command::Read {
                chat: m.chat,
                ids: vec![("m1".into(), m.sender)],
            })
            .await
            .unwrap();
        assert_eq!(
            next(&mut a).await,
            Event::Receipt {
                id: "m1".into(),
                status: Receipt::Read
            }
        );
        // A retry with the same ID gets an ack but no second delivery.
        a.commands.send(send("m1")).await.unwrap();
        assert_eq!(next(&mut a).await, Event::Ack { id: "m1".into() });
        assert_eq!(s.deliveries("m1"), 1);
    }

    #[tokio::test]
    async fn faults_and_groups() {
        let s = server();
        s.register("c@s.whatsapp.net", "Cy Mock");
        s.group(
            "g@g.us",
            "Mock group",
            &["a@s.whatsapp.net", "b@s.whatsapp.net", "c@s.whatsapp.net"],
        );
        let (mut a, _) = linked(&s, "a@s.whatsapp.net").await;
        let (mut b, _) = linked(&s, "b@s.whatsapp.net").await;
        s.inject(Fault::FailNextSend);
        a.commands
            .send(Command::Send {
                id: "x".into(),
                to: "g@g.us".into(),
                text: "hey".into(),
                quote: None,
            })
            .await
            .unwrap();
        assert!(matches!(next(&mut a).await, Event::SendFailed { .. }));
        s.inject(Fault::DuplicateNextDelivery);
        s.inject(Fault::DropNextAck);
        a.commands
            .send(Command::Send {
                id: "g1".into(),
                to: "g@g.us".into(),
                text: "hey".into(),
                quote: None,
            })
            .await
            .unwrap();
        let Event::Message(m1) = next(&mut b).await else {
            panic!()
        };
        let Event::Message(m2) = next(&mut b).await else {
            panic!()
        };
        assert_eq!(m1, m2, "the duplicate fault repeats the delivery");
        assert_eq!(m1.chat, "g@g.us");
        s.set_reachable("a@s.whatsapp.net", false);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), a.events.recv())
                .await
                .unwrap()
                .is_none()
        );
        assert!(!s.is_online("a@s.whatsapp.net"));
    }
}
