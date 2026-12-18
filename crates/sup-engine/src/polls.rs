//! Polls and events. Creating one stores it with a fresh secret, then
//! sends it like text. A vote or an event answer applies at once; it then
//! goes out with the message's key from the archive. A failure or a lost
//! connection puts our earlier choice back and says so. Keys of recent
//! polls and events go to each new connection first, so votes and answers
//! on them from earlier sessions can be read.

use crate::{Update, Worker};
use std::collections::HashMap;
use sup_core::rich::Rsvp;
use sup_core::{Delivery, PollKey, Rich};
use sup_protocol::{Command, new_message_id, new_message_secret};
use sup_store::{Inserted, NewMessage};

/// Poll and event keys sent to each new connection, newest first. Votes
/// on older polls still send, since a vote carries its own key; only
/// reading other people's live votes on them needs the key in the adapter.
pub(crate) const PRIMED_POLLS: usize = 2000;

/// Content the user creates and Sup sends with [`Command::SendRich`].
pub(crate) fn created(rich: &Rich) -> bool {
    match rich {
        Rich::Poll(_) | Rich::Contacts(_) | Rich::Location(_) => true,
        Rich::Card(c) => c.is_event(),
        _ => false,
    }
}

/// Content whose votes or answers a secret encrypts.
fn keyed(rich: &Rich) -> bool {
    match rich {
        Rich::Poll(_) => true,
        Rich::Card(c) => c.is_event(),
        _ => false,
    }
}

/// One of our votes or answers on its way.
struct Pending {
    chat: String,
    poll: String,
    /// Our choice before the tap, to put back on failure.
    before: Vec<String>,
    /// Orders taps on one message: only the newest one may revert.
    seq: u64,
    /// An event answer rather than a vote.
    answer: bool,
}

#[derive(Default)]
pub(crate) struct Votes {
    pending: HashMap<String, Pending>,
    /// The newest tap per message, by chat and message ID.
    newest: HashMap<(String, String), u64>,
    seq: u64,
}

fn failed(answer: bool) -> Update {
    Update::Error(if answer {
        "Your answer didn't send. Try again".into()
    } else {
        "Your vote didn't send. Try again".into()
    })
}

impl<P: Fn(Update)> Worker<P> {
    /// Send the keys of recent polls and events to the connection that
    /// just opened. The link is new, so its queue has room and the adapter
    /// reads this before any event.
    pub(crate) fn prime_polls(&self) {
        let Some(keys) = self.report(self.store.archive.recent_poll_keys(PRIMED_POLLS)) else {
            return;
        };
        if keys.is_empty() {
            return;
        }
        if let Some(link) = &self.link {
            let _ = link.commands.try_send(Command::PollKeys(keys));
        }
    }

    /// Store created content as a pending message, with a fresh secret for
    /// a poll or an event, then send it. The key goes in before the send,
    /// so our own poll takes votes at once and a retry reuses the secret.
    pub(crate) async fn send_rich(&mut self, chat: String, rich: Rich, quote: Option<String>) {
        if !created(&rich) {
            return;
        }
        if matches!(&rich, Rich::Card(_)) && !sup_protocol::is_group(&chat) {
            return (self.publish)(Update::Error("Events work in groups only".into()));
        }
        self.sent_to(&chat);
        let group = sup_protocol::is_group(&chat);
        self.report(self.store.archive.upsert_chat(&chat, "", group));
        let id = new_message_id();
        let extra = sup_core::Extra {
            rich: Some(rich.clone()),
            ..Default::default()
        };
        let stored = self.report(self.store.archive.insert(&NewMessage {
            chat: &chat,
            remote_id: &id,
            sender_name: sup_core::YOU,
            from_me: true,
            text: "",
            ts: self.now(),
            delivery: Delivery::Pending,
            quote: quote.as_deref(),
            extra: Some(&extra),
            ..Default::default()
        }));
        let Some(Inserted::New(m)) = stored else {
            return;
        };
        if keyed(&rich) {
            let key = PollKey {
                chat: chat.clone(),
                id: id.clone(),
                creator: sup_core::ME.into(),
                secret: new_message_secret(),
                options: match &rich {
                    Rich::Poll(p) => p.options.clone(),
                    _ => vec![],
                },
            };
            self.report(self.store.archive.set_poll_keys(&[key]));
        }
        (self.publish)(Update::Message(m.clone()));
        self.send(&m).await;
    }

    pub(crate) async fn vote(&mut self, id: i64, option: &str) {
        let Some(Some(m)) = self.report(self.store.archive.get(id)) else {
            return;
        };
        let Some(Rich::Poll(poll)) = m.extra.rich.as_ref().filter(|_| !m.deleted) else {
            return;
        };
        if !self.online {
            return (self.publish)(Update::Error(
                "Votes need a connection. Try again when online".into(),
            ));
        }
        let Some(Some(key)) = self.report(self.store.archive.poll_key(&m.chat, &m.remote_id))
        else {
            return (self.publish)(Update::Error(
                "Sup has no key for this poll. Vote on your phone".into(),
            ));
        };
        let before = mine(&m);
        let options = sup_core::rich::toggle_vote(poll, &before, option);
        let vote_id = self.apply(&m, before, &options, false);
        self.command(Command::Vote {
            id: vote_id,
            chat: m.chat.clone(),
            poll: m.remote_id.clone(),
            author: author(&m),
            options,
            key,
        })
        .await;
    }

    /// Answer an event. The same answer again changes nothing.
    pub(crate) async fn respond(&mut self, id: i64, response: Rsvp) {
        let Some(Some(m)) = self.report(self.store.archive.get(id)) else {
            return;
        };
        let event = matches!(&m.extra.rich, Some(Rich::Card(c)) if c.is_event());
        if !event || m.deleted {
            return;
        }
        if !self.online {
            return (self.publish)(Update::Error(
                "Answers need a connection. Try again when online".into(),
            ));
        }
        let Some(Some(key)) = self.report(self.store.archive.poll_key(&m.chat, &m.remote_id))
        else {
            return (self.publish)(Update::Error(
                "Sup has no key for this event. Answer on your phone".into(),
            ));
        };
        let before = mine(&m);
        let answer = vec![response.code().to_owned()];
        if before == answer {
            return;
        }
        let answer_id = self.apply(&m, before, &answer, true);
        self.command(Command::Respond {
            id: answer_id,
            chat: m.chat.clone(),
            event: m.remote_id.clone(),
            author: author(&m),
            response,
            key,
        })
        .await;
    }

    /// Show our new choice at once and track it until the server answers.
    /// Returns the ID the vote or answer goes out with.
    fn apply(
        &mut self,
        m: &sup_store::StoredMessage,
        before: Vec<String>,
        options: &[String],
        answer: bool,
    ) -> String {
        let ts = self.now();
        if let Some(Some(changed)) = self.report(self.store.archive.set_vote(
            &m.chat,
            &m.remote_id,
            sup_core::ME,
            options,
            ts,
        )) {
            (self.publish)(Update::Changed(changed));
        }
        let vote_id = new_message_id();
        self.votes.seq += 1;
        let seq = self.votes.seq;
        self.votes
            .newest
            .insert((m.chat.clone(), m.remote_id.clone()), seq);
        self.votes.pending.insert(
            vote_id.clone(),
            Pending {
                chat: m.chat.clone(),
                poll: m.remote_id.clone(),
                before,
                seq,
                answer,
            },
        );
        vote_id
    }

    /// The server took vote or answer `id`. Returns false for other
    /// messages.
    pub(crate) fn vote_sent(&mut self, id: &str) -> bool {
        let Some(p) = self.votes.pending.remove(id) else {
            return false;
        };
        self.forget_newest(&p);
        true
    }

    /// Vote or answer `id` failed: put our earlier choice back, unless a
    /// newer tap on the same message is still on its way. That tap then
    /// reverts to the choice before this one. Returns false for other
    /// messages.
    pub(crate) fn vote_failed(&mut self, id: &str) -> bool {
        let Some(p) = self.votes.pending.remove(id) else {
            return false;
        };
        if self.forget_newest(&p) {
            // An older tap still on its way now decides what shows.
            let older = self
                .votes
                .pending
                .values()
                .filter(|q| q.chat == p.chat && q.poll == p.poll)
                .map(|q| q.seq)
                .max();
            if let Some(seq) = older {
                self.votes
                    .newest
                    .insert((p.chat.clone(), p.poll.clone()), seq);
            }
            self.put_back(&p.chat, &p.poll, &p.before);
            (self.publish)(failed(p.answer));
        } else if let Some(next) = self
            .votes
            .pending
            .values_mut()
            .filter(|q| q.chat == p.chat && q.poll == p.poll && q.seq > p.seq)
            .min_by_key(|q| q.seq)
        {
            next.before = p.before;
        }
        true
    }

    /// The connection dropped with votes or answers on their way. Whether
    /// they left is unknown, so each message goes back to our choice
    /// before the first of them.
    pub(crate) fn votes_lost(&mut self) {
        let mut lost: Vec<Pending> = self.votes.pending.drain().map(|(_, p)| p).collect();
        self.votes.newest.clear();
        if lost.is_empty() {
            return;
        }
        lost.sort_by_key(|p| p.seq);
        let mut done = std::collections::HashSet::new();
        for p in &lost {
            if done.insert((p.chat.clone(), p.poll.clone())) {
                self.put_back(&p.chat, &p.poll, &p.before);
            }
        }
        (self.publish)(failed(lost.iter().all(|p| p.answer)));
    }

    fn put_back(&self, chat: &str, poll: &str, options: &[String]) {
        let ts = self.now();
        if let Some(Some(changed)) =
            self.report(
                self.store
                    .archive
                    .set_vote(chat, poll, sup_core::ME, options, ts),
            )
        {
            (self.publish)(Update::Changed(changed));
        }
    }

    /// Drop the message's newest-tap mark if `p` holds it. Returns whether
    /// `p` was the newest tap on its message.
    fn forget_newest(&mut self, p: &Pending) -> bool {
        let key = (p.chat.clone(), p.poll.clone());
        if self.votes.newest.get(&key) == Some(&p.seq) {
            self.votes.newest.remove(&key);
            true
        } else {
            false
        }
    }
}

/// Our current choice in a poll or an event.
fn mine(m: &sup_store::StoredMessage) -> Vec<String> {
    m.votes
        .iter()
        .find(|v| v.voter == sup_core::ME)
        .map(|v| v.options.clone())
        .unwrap_or_default()
}

/// A message's author as a vote names it: `me` for our own.
fn author(m: &sup_store::StoredMessage) -> String {
    if m.from_me {
        sup_core::ME.to_owned()
    } else {
        m.sender.clone()
    }
}
