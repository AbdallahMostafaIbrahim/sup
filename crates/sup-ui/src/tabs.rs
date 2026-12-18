//! Tabs in the title bar. Each tab shows one chat, or two side by side in
//! split view, and keeps its own place: reading position, filter, search,
//! selection and back and forward history. The inbox stores that place in
//! `S`; this module only orders tabs.
//!
//! Every tab can close. With none open the inbox shows its home page.
//! Opening a chat that already has a tab moves to that tab instead of
//! adding a second one.

/// Which side of the window the second chat of a split tab sits on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    Left,
    #[default]
    Right,
}

impl Side {
    pub fn flip(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tab<S> {
    /// Stable for the session, for UI rows and drag targets.
    pub id: u32,
    /// The chat the tab works in: its composer, menus and shortcuts.
    pub chat: usize,
    /// Split view: the second chat and the side it sits on.
    pub other: Option<(usize, Side)>,
    /// Everything the tab remembers while another tab is active.
    pub saved: S,
}

impl<S> Tab<S> {
    pub fn shows(&self, chat: usize) -> bool {
        self.chat == chat || self.other.is_some_and(|(o, _)| o == chat)
    }
}

#[derive(Clone, Debug)]
pub struct Tabs<S> {
    list: Vec<Tab<S>>,
    active: usize,
    next_id: u32,
}

/// Tabs that can be on screen at once. More would shrink past their icons.
pub const MAX: usize = 24;

impl<S: Default> Tabs<S> {
    pub fn new(chat: usize) -> Self {
        Self {
            list: vec![Tab {
                id: 1,
                chat,
                other: None,
                saved: S::default(),
            }],
            active: 0,
            next_id: 2,
        }
    }

    pub fn list(&self) -> &[Tab<S>] {
        &self.list
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// No tab is open: the home page shows.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active(&self) -> Option<&Tab<S>> {
        self.list.get(self.active)
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab<S>> {
        self.list.get_mut(self.active)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Tab<S>> {
        self.list.get_mut(index)
    }

    /// The first tab whose working chat is `chat`.
    pub fn find(&self, chat: usize) -> Option<usize> {
        self.list.iter().position(|t| t.chat == chat)
    }

    /// Open `chat` in a tab after the active one, or find its tab. Returns
    /// the tab's index and whether it is new. Does not activate it.
    pub fn open(&mut self, chat: usize) -> (usize, bool) {
        if let Some(i) = self.find(chat) {
            return (i, false);
        }
        if self.list.len() >= MAX {
            return (self.active, false);
        }
        let at = (self.active + 1).min(self.list.len());
        self.list.insert(
            at,
            Tab {
                id: self.next_id,
                chat,
                other: None,
                saved: S::default(),
            },
        );
        self.next_id += 1;
        (at, true)
    }

    /// Make `index` the active tab. Returns false when it already was or
    /// does not exist.
    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.list.len() || index == self.active {
            return false;
        }
        self.active = index;
        true
    }

    /// The tab Ctrl+Tab or Ctrl+Shift+Tab moves to. It wraps around.
    pub fn step(&self, forward: bool) -> usize {
        let n = self.list.len().max(1);
        if forward {
            (self.active + 1) % n
        } else {
            (self.active + n - 1) % n
        }
    }

    /// The tab Ctrl+1 to Ctrl+9 moves to. Ctrl+9 is always the last tab.
    pub fn numbered(&self, number: usize) -> Option<usize> {
        match number {
            9 => self.list.len().checked_sub(1),
            1..=8 => (number <= self.list.len()).then(|| number - 1),
            _ => None,
        }
    }

    /// Close a tab and return it. When it was active, the tab to its
    /// right becomes active, or else the one to its left. Closing the last
    /// tab leaves none.
    pub fn close(&mut self, index: usize) -> Option<Tab<S>> {
        if index >= self.list.len() {
            return None;
        }
        let tab = self.list.remove(index);
        if index < self.active || self.active >= self.list.len() {
            self.active = self
                .active
                .saturating_sub(1)
                .min(self.list.len().saturating_sub(1));
        }
        Some(tab)
    }

    /// Move a tab to another place in the strip. The active tab stays
    /// active wherever it goes.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        let n = self.list.len();
        if from >= n || from == to {
            return;
        }
        let to = to.min(n - 1);
        let active_id = self.list[self.active].id;
        let tab = self.list.remove(from);
        self.list.insert(to, tab);
        self.active = self
            .list
            .iter()
            .position(|t| t.id == active_id)
            .unwrap_or(0);
    }

    /// Show `chat` beside the active tab's chat. When another tab already
    /// works in it, that tab merges into this one.
    pub fn split(&mut self, chat: usize, side: Side) {
        if self.active().is_none_or(|t| t.chat == chat) {
            return;
        }
        if let Some(i) = self.find(chat)
            && i != self.active
        {
            self.close(i);
        }
        if let Some(tab) = self.active_mut() {
            tab.other = Some((chat, side));
        }
    }

    /// Swap which chat of a split tab is the working one. The chats stay
    /// on their sides of the window.
    pub fn focus_other(&mut self) -> bool {
        let Some(tab) = self.active_mut() else {
            return false;
        };
        let Some((other, side)) = tab.other else {
            return false;
        };
        tab.other = Some((tab.chat, side.flip()));
        tab.chat = other;
        true
    }

    /// End split view in the active tab. With `keep_other`, the second
    /// chat stays and the working one leaves.
    pub fn unsplit(&mut self, keep_other: bool) -> bool {
        let Some(tab) = self.active_mut() else {
            return false;
        };
        let Some((other, _)) = tab.other.take() else {
            return false;
        };
        if keep_other {
            tab.chat = other;
        }
        true
    }

    /// Chat indexes change when a chat leaves: drop it from every tab.
    /// Tabs that showed only that chat close; the last one moves to
    /// `fallback`.
    pub fn remove_chat(&mut self, chat: usize, fallback: usize) {
        for tab in &mut self.list {
            if tab.other.is_some_and(|(o, _)| o == chat) {
                tab.other = None;
            }
        }
        while let Some(i) = self.find(chat) {
            if self.list.len() == 1 {
                let tab = &mut self.list[0];
                match tab.other.take() {
                    Some((o, _)) => tab.chat = o,
                    None => tab.chat = fallback,
                }
                break;
            }
            let tab = &self.list[i];
            if let Some((o, _)) = tab.other {
                let tab = &mut self.list[i];
                tab.chat = o;
                tab.other = None;
            } else {
                self.close(i);
            }
        }
    }

    /// Saved form: one line per tab, the working chat's key first and the
    /// split chat's key after a tab character, then a line with the active
    /// index. `key` returns `None` for chats that cannot be saved, such as
    /// local demo chats. With no tabs open, only the index line remains.
    pub fn encode(&self, key: impl Fn(usize) -> Option<String>) -> String {
        let mut lines = vec![];
        let mut active = 0;
        for (i, tab) in self.list.iter().enumerate() {
            let Some(k) = key(tab.chat) else { continue };
            if i == self.active {
                active = lines.len();
            }
            let other = tab.other.and_then(|(o, side)| {
                key(o).map(|k| match side {
                    Side::Left => format!("\t<{k}"),
                    Side::Right => format!("\t>{k}"),
                })
            });
            lines.push(format!("{k}{}", other.unwrap_or_default()));
        }
        lines.push(active.to_string());
        lines.join("\n")
    }

    /// Restore saved tabs. `find` maps a key back to a chat; unknown chats
    /// are skipped. Returns `None` when saved tabs exist but none could be
    /// restored. Saved with no tabs open, it restores no tabs.
    pub fn decode(saved: &str, find: impl Fn(&str) -> Option<usize>) -> Option<Self> {
        let mut lines: Vec<&str> = saved.lines().collect();
        let active: usize = lines.pop()?.parse().ok()?;
        if lines.is_empty() {
            return Some(Self {
                list: vec![],
                active: 0,
                next_id: 1,
            });
        }
        let mut tabs: Option<Self> = None;
        let mut active_index = 0;
        for (n, line) in lines.iter().enumerate() {
            let (main, other) = match line.split_once('\t') {
                Some((m, o)) => (m, Some(o)),
                None => (*line, None),
            };
            let Some(chat) = find(main) else { continue };
            let other = other.and_then(|o| {
                let (side, key) = match o.split_at_checked(1)? {
                    ("<", k) => (Side::Left, k),
                    (">", k) => (Side::Right, k),
                    _ => return None,
                };
                find(key).filter(|&c| c != chat).map(|c| (c, side))
            });
            let t = tabs.get_or_insert_with(|| {
                let mut t = Self::new(chat);
                t.list.clear();
                t
            });
            if t.find(chat).is_some() || t.list.len() >= MAX {
                continue;
            }
            if n == active {
                active_index = t.list.len();
            }
            t.list.push(Tab {
                id: t.next_id,
                chat,
                other,
                saved: S::default(),
            });
            t.next_id += 1;
        }
        let mut t = tabs.filter(|t| !t.list.is_empty())?;
        t.active = active_index.min(t.list.len() - 1);
        Some(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chats(t: &Tabs<()>) -> Vec<usize> {
        t.list().iter().map(|t| t.chat).collect()
    }

    #[test]
    fn open_finds_existing_and_inserts_after_active() {
        let mut t = Tabs::<()>::new(0);
        assert_eq!(t.open(3), (1, true));
        assert_eq!(t.open(5), (1, true), "after the active tab, not at the end");
        assert_eq!(chats(&t), [0, 5, 3]);
        assert_eq!(t.open(3), (2, false));
        assert!(t.select(2));
        assert!(!t.select(2), "already active");
        assert_eq!(t.active().unwrap().chat, 3);
    }

    #[test]
    fn close_picks_a_neighbour_and_can_empty_the_strip() {
        let mut t = Tabs::<()>::new(0);
        t.open(1);
        t.select(1);
        t.open(2);
        assert_eq!(chats(&t), [0, 1, 2]);
        // Closing the active middle tab activates the one to its right.
        t.close(1);
        assert_eq!(t.active().unwrap().chat, 2);
        // Closing a tab left of the active one keeps the active chat.
        t.open(4);
        t.close(0);
        assert_eq!(t.active().unwrap().chat, 2);
        t.close(1);
        assert_eq!(chats(&t), [2]);
        assert_eq!(t.close(0).map(|t| t.chat), Some(2), "the last tab closes");
        assert!(t.is_empty() && t.active().is_none());
        assert!(t.close(0).is_none());
        assert_eq!(t.step(true), 0);
        assert_eq!(t.numbered(9), None);
        assert!(!t.focus_other() && !t.unsplit(false));
        t.split(3, Side::Right);
        assert!(t.is_empty(), "nothing to split with");
        // A chat opened with no tabs gets the first one.
        assert_eq!(t.open(7), (0, true));
        assert_eq!(t.active().unwrap().chat, 7);
        // Closing the active last tab moves left.
        let mut t = Tabs::<()>::new(0);
        t.open(1);
        t.select(1);
        t.close(1);
        assert_eq!(t.active().unwrap().chat, 0);
    }

    #[test]
    fn stepping_and_numbers() {
        let mut t = Tabs::<()>::new(0);
        for c in [3, 2, 1] {
            t.open(c);
        }
        assert_eq!(chats(&t), [0, 1, 2, 3]);
        assert_eq!(t.step(false), 3, "wraps backwards");
        assert_eq!(t.step(true), 1);
        t.select(3);
        assert_eq!(t.step(true), 0, "wraps forwards");
        assert_eq!(t.numbered(1), Some(0));
        assert_eq!(t.numbered(4), Some(3));
        assert_eq!(t.numbered(5), None);
        assert_eq!(t.numbered(9), Some(3), "Ctrl+9 is the last tab");
        assert_eq!(t.numbered(0), None);
    }

    #[test]
    fn moving_keeps_the_active_tab() {
        let mut t = Tabs::<()>::new(0);
        for c in [3, 2, 1] {
            t.open(c);
        }
        t.select(1);
        t.move_tab(1, 3);
        assert_eq!(chats(&t), [0, 2, 3, 1]);
        assert_eq!(t.active().unwrap().chat, 1);
        t.move_tab(0, 9);
        assert_eq!(chats(&t), [2, 3, 1, 0]);
        assert_eq!(t.active_index(), 2);
    }

    #[test]
    fn split_merges_and_swaps() {
        let mut t = Tabs::<()>::new(0);
        t.open(1);
        t.split(1, Side::Right);
        assert_eq!(chats(&t), [0], "the dragged tab merged");
        assert_eq!(t.active().unwrap().other, Some((1, Side::Right)));
        assert!(t.active().unwrap().shows(1));
        assert!(t.focus_other());
        assert_eq!(t.active().unwrap().chat, 1);
        assert_eq!(
            t.active().unwrap().other,
            Some((0, Side::Left)),
            "chats keep their sides"
        );
        assert!(t.unsplit(true));
        assert_eq!(t.active().unwrap().chat, 0);
        assert!(!t.unsplit(false));
        t.split(0, Side::Right);
        assert_eq!(
            t.active().unwrap().other,
            None,
            "a chat never splits with itself"
        );
    }

    #[test]
    fn removing_a_chat_updates_tabs() {
        let mut t = Tabs::<()>::new(0);
        t.open(1);
        t.open(2);
        t.split(5, Side::Right);
        t.remove_chat(5, 9);
        assert_eq!(t.active().unwrap().other, None);
        t.remove_chat(2, 9);
        assert_eq!(chats(&t), [0, 1]);
        t.remove_chat(0, 9);
        t.remove_chat(1, 9);
        assert_eq!(chats(&t), [9], "the last tab moves to the fallback");
    }

    #[test]
    fn saved_tabs_round_trip_and_skip_unknown_chats() {
        let keys = ["a@s", "b@s", "", "d@g"];
        let key = |c: usize| keys.get(c).filter(|k| !k.is_empty()).map(|k| k.to_string());
        let find = |k: &str| keys.iter().position(|x| *x == k && !k.is_empty());
        let mut t = Tabs::<()>::new(0);
        t.open(2);
        t.open(1);
        t.select(1);
        t.open(3);
        t.split(0, Side::Left);
        t.move_tab(2, 0);
        t.select(2);
        // Tabs: the local chat 2, then b with a on its left, then d.
        assert_eq!(chats(&t), [2, 1, 3]);
        let saved = t.encode(key);
        let back = Tabs::<()>::decode(&saved, find).unwrap();
        assert_eq!(chats(&back), [1, 3]);
        assert_eq!(
            back.active().unwrap().chat,
            3,
            "the active tab survives the skipped one"
        );
        assert_eq!(back.list()[0].other, Some((0, Side::Left)));
        assert!(Tabs::<()>::decode("", find).is_none());
        assert!(Tabs::<()>::decode("zzz\n0", find).is_none());
        assert!(Tabs::<()>::decode("a@s\na@s\nb@s\n7", find).unwrap().len() == 2);
        // No tabs open saves as no tabs.
        let mut none = Tabs::<()>::new(0);
        none.close(0);
        let saved = none.encode(key);
        assert_eq!(saved, "0");
        assert!(Tabs::<()>::decode(&saved, find).unwrap().is_empty());
    }
}
