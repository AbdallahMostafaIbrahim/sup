//! Our poll votes. A tap applies at once; the vote then goes out with the
//! poll's key from the archive. A failure or a lost connection puts our
//! earlier choice back and says so. Keys of recent polls go to each new
//! connection first, so votes on polls from earlier sessions can be read.

use crate::{Update, Worker};
use std::collections::HashMap;
use sup_core::Rich;
use sup_protocol::{Command, new_message_id};

/// Poll keys sent to each new connection, newest polls first. Votes on
/// older polls still send, since a vote carries its own key; only reading
/// other people's live votes on them needs the key in the adapter.
pub(crate) const PRIMED_POLLS: usize = 2000;

/// One of our votes on its way.
struct Pending {
    chat: String,
    poll: String,
    /// Our choice before the tap, to put back on failure.
    before: Vec<String>,
    /// Orders taps on one poll: only the newest one may revert.
    seq: u64,
}

#[derive(Default)]
pub(crate) struct Votes {
    pending: HashMap<String, Pending>,
    /// The newest tap per poll, by chat and poll ID.
    newest: HashMap<(String, String), u64>,
    seq: u64,
}

impl<P: Fn(Update)> Worker<P> {
    /// Send the keys of recent polls to the connection that just opened.
    /// The link is new, so its queue has room and the adapter reads this
    /// before any event.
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
        let before: Vec<String> = m
            .votes
            .iter()
            .find(|v| v.voter == sup_core::ME)
            .map(|v| v.options.clone())
            .unwrap_or_default();
        let options = sup_core::rich::toggle_vote(poll, &before, option);
        let author = if m.from_me {
            sup_core::ME.to_owned()
        } else {
            m.sender.clone()
        };
        let ts = self.now();
        if let Some(Some(changed)) = self.report(self.store.archive.set_vote(
            &m.chat,
            &m.remote_id,
            sup_core::ME,
            &options,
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
            },
        );
        self.command(Command::Vote {
            id: vote_id,
            chat: m.chat,
            poll: m.remote_id,
            author,
            options,
            key,
        })
        .await;
    }

    /// The server took vote `id`. Returns false for other messages.
    pub(crate) fn vote_sent(&mut self, id: &str) -> bool {
        let Some(p) = self.votes.pending.remove(id) else {
            return false;
        };
        self.forget_newest(&p);
        true
    }

    /// Vote `id` failed: put our earlier choice back, unless a newer tap
    /// on the same poll is still on its way. That tap then reverts to the
    /// choice before this one. Returns false for other messages.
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
            (self.publish)(Update::Error("Your vote didn't send. Try again".into()));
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

    /// The connection dropped with votes on their way. Whether they left
    /// is unknown, so each poll goes back to our choice before the first
    /// of them.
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
        (self.publish)(Update::Error("Your vote didn't send. Try again".into()));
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

    /// Drop the poll's newest-tap mark if `p` holds it. Returns whether
    /// `p` was the newest tap on its poll.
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
