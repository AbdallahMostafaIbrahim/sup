//! Waiting for what WhatsApp answers after a request went out.

use crate::{
    Fail, Outcome,
    host::{Ctx, Signal},
    render,
};
use serde_json::{Value, json};
use std::time::Duration;
use sup_core::Delivery;
use tokio::{
    sync::broadcast::{Receiver, error::RecvError},
    time::{Instant, timeout_at},
};

/// The next signal, or `None` at `until`. A lost stretch counts
/// as a message, so the caller looks again.
pub(crate) async fn next(rx: &mut Receiver<Signal>, until: Instant) -> Option<Signal> {
    match timeout_at(until, rx.recv()).await {
        Ok(Ok(s)) => Some(s),
        Ok(Err(RecvError::Lagged(_))) => Some(Signal::Message),
        Ok(Err(RecvError::Closed)) => {
            tokio::time::sleep_until(until).await;
            None
        }
        Err(_) => None,
    }
}

/// Where each of our messages is, waiting up to `seconds` for all of them
/// to leave the queue. Offline, the answer comes at once.
pub(crate) async fn sent(
    ctx: &Ctx,
    rx: &mut Receiver<Signal>,
    ids: Vec<i64>,
    seconds: u64,
) -> Outcome<Value> {
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        let ask = ids.clone();
        let (online, now) = ctx
            .read(move |v| {
                let mut out = vec![];
                for id in ask {
                    let m = v
                        .archive
                        .get(id)
                        .map_err(|e| Fail::new("archive", e.to_string()))?;
                    out.push((id, m.map(|m| (m.chat, m.delivery)), v.paused.contains(&id)));
                }
                Ok((v.online, out))
            })
            .await?;
        let waiting = now
            .iter()
            .any(|(_, m, paused)| matches!(m, Some((_, Delivery::Pending))) && !paused);
        if !waiting || !online || Instant::now() >= until {
            return Ok(report(online, now));
        }
        // Wait for one of ours to move, then look again.
        loop {
            match next(rx, until).await {
                Some(Signal::Changed { id, delivery })
                    if ids.contains(&id) && delivery != Delivery::Pending =>
                {
                    break;
                }
                Some(Signal::Error(_)) | None => break,
                _ => {}
            }
        }
    }
}

type Where = (i64, Option<(String, Delivery)>, bool);

fn report(online: bool, list: Vec<Where>) -> Value {
    let status = |m: &Option<(String, Delivery)>, paused: bool| match m {
        None => "deleted",
        Some((_, Delivery::Pending)) if paused => "paused",
        Some((_, d)) => render::delivery(*d),
    };
    let messages: Vec<Value> = list
        .iter()
        .map(|(id, m, paused)| {
            json!({"message_id": id, "chat_id": m.as_ref().map(|m| &m.0),
                "status": status(m, *paused)})
        })
        .collect();
    let all: Vec<&str> = list.iter().map(|(_, m, p)| status(m, *p)).collect();
    // The least finished state speaks for all of them.
    let overall = ["failed", "deleted", "queued", "paused"]
        .into_iter()
        .find(|s| all.contains(s))
        .unwrap_or("sent");
    let note = match overall {
        "queued" if !online => {
            "Sup is offline. The message stays in the queue and goes out when it reconnects. Do not send it again."
        }
        "queued" => {
            "WhatsApp has not accepted it yet. It stays in the queue. Check get_message later. Do not send it again."
        }
        "failed" => "WhatsApp refused it. manage_send with action retry tries again.",
        _ => "",
    };
    let mut out = match messages.as_slice() {
        [one] => one.clone(),
        _ => json!({ "messages": messages }),
    };
    out["status"] = overall.into();
    if !note.is_empty() {
        out["note"] = note.into();
    }
    out
}
