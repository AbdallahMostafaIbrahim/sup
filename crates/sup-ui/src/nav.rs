//! Back and forward through chats, jumps and search results, like a
//! browser. Each step remembers the chat, the reading position and whether
//! the search panel was open.

use super::{Anchor, Inbox};
use crate::App;

/// Steps kept in each direction.
const DEPTH: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub chat: usize,
    pub anchor: Option<Anchor>,
    /// The search panel was open.
    pub panel: bool,
    /// Left by jumping to a message, so "Back to where you were" applies.
    pub jump: bool,
}

#[derive(Debug, Default)]
pub(super) struct Nav {
    pub back: Vec<Place>,
    pub forward: Vec<Place>,
}

impl Inbox {
    fn here(&self, app: &App, jump: bool) -> Place {
        Place {
            chat: self.current,
            anchor: self.anchor(app),
            panel: app.get_search_open(),
            jump,
        }
    }

    /// Record where the reader is before moving somewhere new. `jump` marks
    /// a jump to a message rather than a chat switch.
    pub(super) fn remember(&mut self, app: &App, jump: bool) {
        let place = self.here(app, jump);
        self.push_back(place);
    }

    /// Record a step back to `anchor` in this chat, a place other than the
    /// one on screen: the reading position before a filter, say.
    pub(super) fn remember_at(&mut self, app: &App, anchor: Option<Anchor>, jump: bool) {
        let place = Place {
            anchor,
            ..self.here(app, jump)
        };
        self.push_back(place);
    }

    fn push_back(&mut self, place: Place) {
        self.nav.back.push(place);
        if self.nav.back.len() > DEPTH {
            self.nav.back.remove(0);
        }
        self.nav.forward.clear();
    }

    pub fn go_back(&mut self, app: &App) {
        if let Some(place) = self.nav.back.pop() {
            let here = self.here(app, place.jump);
            self.nav.forward.push(here);
            self.visit(app, place);
        }
        self.render(app);
    }

    pub fn go_forward(&mut self, app: &App) {
        if let Some(place) = self.nav.forward.pop() {
            let here = self.here(app, place.jump);
            self.nav.back.push(here);
            self.visit(app, place);
        }
        self.render(app);
    }

    fn visit(&mut self, app: &App, place: Place) {
        let moved = place.chat != self.current;
        if place.chat != self.current && place.chat < self.chats.len() {
            self.switch(app, place.chat);
        }
        // Within one chat the history glides back. Another chat's list was
        // just rebuilt, so it opens at the place at once.
        if let Some(anchor) = place.anchor {
            self.restore(app, anchor, !moved && !self.history.is_filtered());
        }
        let was_open = app.get_search_open();
        if place.panel && (moved || !was_open) {
            // Back to a search: the query takes focus again.
            app.invoke_focus_search();
        } else if !place.panel {
            app.set_search_open(false);
            self.refocus(app);
        }
    }

    pub(super) fn nav_state(&self, app: &App) {
        app.set_can_back(!self.nav.back.is_empty());
        app.set_can_forward(!self.nav.forward.is_empty());
        app.set_jumped(self.nav.back.last().is_some_and(|p| p.jump));
    }
}
