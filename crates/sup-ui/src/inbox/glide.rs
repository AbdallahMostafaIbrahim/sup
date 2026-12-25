//! Chat rows slide when the list changes: a message moves its chat to the
//! top, or a chat is pinned, archived or brought back. A chat that lands in a
//! new place fades in there, and the rows around it slide to make room.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use slint::ComponentHandle;

use super::{Inbox, list};
use crate::{App, Motion};

/// More changes than this at once is another list, not a move.
const MOST: usize = 3;
/// A slide and a short rest. Changes that arrive sooner land at once, so a
/// burst of messages does not keep the list moving.
const REST: Duration = Duration::from_millis(450);

/// How a row got to its place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Step {
    /// Rows it moved by: positive when it came from below.
    moved: i32,
    fresh: bool,
}

#[derive(Default)]
pub(super) struct Glide {
    /// The view, chip and search the order belongs to.
    view: (String, String, String),
    order: Vec<usize>,
    steps: HashMap<usize, Step>,
    started: Option<Instant>,
}

/// The way from one order to the next, or nothing when too much changed.
fn steps(old: &[usize], new: &[usize]) -> Option<HashMap<usize, Step>> {
    if old.is_empty() || old == new || old.len().abs_diff(new.len()) > MOST {
        return None;
    }
    let was: HashMap<usize, usize> = old.iter().enumerate().map(|(i, c)| (*c, i)).collect();
    // The longest run of chats that kept their order stays put. It ends at
    // `tails`, with `back` leading from each chat to the one before it.
    let places: Vec<Option<usize>> = new.iter().map(|c| was.get(c).copied()).collect();
    let mut tails: Vec<usize> = Vec::new();
    let mut back = vec![usize::MAX; new.len()];
    for (i, place) in places.iter().enumerate() {
        let Some(place) = place else { continue };
        let at = tails.partition_point(|&t| places[t] < Some(*place));
        if at > 0 {
            back[i] = tails[at - 1];
        }
        if at == tails.len() {
            tails.push(i);
        } else {
            tails[at] = i;
        }
    }
    let kept = tails.len();
    if old.len().max(new.len()) - kept > MOST {
        return None;
    }
    let mut out: HashMap<usize, Step> = new
        .iter()
        .map(|c| {
            let fresh = Step {
                moved: 0,
                fresh: true,
            };
            (*c, fresh)
        })
        .collect();
    let mut at = tails.last().copied().unwrap_or(usize::MAX);
    while at != usize::MAX {
        let from = places[at].unwrap_or(at);
        let step = Step {
            moved: from as i32 - at as i32,
            fresh: false,
        };
        out.insert(new[at], step);
        at = back[at];
    }
    out.retain(|_, s| *s != Step::default());
    Some(out)
}

impl Inbox {
    /// Show the chat list, sliding rows that moved.
    pub(super) fn render_chats(&self, app: &App) {
        let order = self.listed(app);
        let view = (
            app.get_side_view().to_string(),
            app.get_chip().to_string(),
            app.get_filter_query().to_string(),
        );
        let mut glide = self.glide.borrow_mut();
        let resting = glide.started.is_none_or(|t| t.elapsed() > REST);
        let mut start = false;
        if glide.view != view || glide.order != order {
            let next = (glide.view == view && resting && !app.global::<Motion>().get_reduce())
                .then(|| steps(&glide.order, &order))
                .flatten();
            start = next.is_some();
            glide.steps = next.unwrap_or_default();
            glide.view = view;
            glide.order.clone_from(&order);
            if start {
                glide.started = Some(Instant::now());
            }
        } else if resting {
            glide.steps.clear();
        }
        let entries = order
            .into_iter()
            .map(|i| {
                let step = glide.steps.get(&i).copied().unwrap_or_default();
                let mut entry = self.entry(i);
                entry.moved = step.moved;
                entry.fresh = step.fresh;
                entry
            })
            .collect();
        app.set_chats(list(entries));
        if start {
            // Reading the value between the two makes the change animate.
            app.set_list_settled(false);
            app.get_list_t();
            app.set_list_settled(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(moved: i32, fresh: bool) -> Step {
        Step { moved, fresh }
    }

    #[test]
    fn a_chat_that_moves_up_fades_in_and_the_rest_step_down() {
        let s = steps(&[1, 2, 3, 4], &[3, 1, 2, 4]).unwrap();
        assert_eq!(s.len(), 3);
        assert_eq!(s[&3], step(0, true));
        assert_eq!(s[&1], step(-1, false));
        assert_eq!(s[&2], step(-1, false));
    }

    #[test]
    fn rows_below_an_archived_chat_close_the_gap() {
        let s = steps(&[1, 2, 3, 4], &[1, 3, 4]).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[&3], step(1, false));
        assert_eq!(s[&4], step(1, false));
    }

    #[test]
    fn another_list_does_not_slide() {
        assert!(steps(&[], &[1, 2]).is_none());
        assert!(steps(&[1, 2], &[1, 2]).is_none());
        assert!(steps(&[1, 2, 3, 4, 5, 6], &[6, 5, 4, 3, 2, 1]).is_none());
        assert!(steps(&[1, 2, 3, 4, 5, 6], &[1]).is_none());
    }
}
