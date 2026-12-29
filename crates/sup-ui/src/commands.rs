//! One action registry for the context menu, the command menu (Ctrl+K) and
//! the shortcut guide (Ctrl+/). Each action has an ID, a label, a default
//! shortcut, a test for when it applies and a place in the guide. The
//! inbox runs actions by ID.

use crate::os;
use std::collections::HashMap;
use sup_core::search_key;

/// Where a shortcut works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Anywhere in Sup. The shortcut needs Ctrl or Alt, or a function key,
    /// so typing never triggers it.
    Global,
    /// Only while the message history has focus. Single keys are allowed.
    History,
    /// A gesture or editing key. Listed in the guide, never rebound.
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    General,
    Navigation,
    Tabs,
    Chats,
    Messages,
    Selection,
    Composer,
    Search,
    Mouse,
}

impl Group {
    pub const ORDER: [Group; 9] = [
        Group::General,
        Group::Navigation,
        Group::Tabs,
        Group::Chats,
        Group::Messages,
        Group::Selection,
        Group::Composer,
        Group::Search,
        Group::Mouse,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Group::General => "General",
            Group::Navigation => "Navigation",
            Group::Tabs => "Tabs and split view",
            Group::Chats => "Chats",
            Group::Messages => "Messages",
            Group::Selection => "Selection",
            Group::Composer => "Composer",
            Group::Search => "Search filters",
            Group::Mouse => "Mouse",
        }
    }
}

/// Which context menu lists an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    None,
    /// The menu for one message.
    Message,
    /// The menu for a selection of messages.
    Selection,
    /// The menu for one chat, or the selected chats.
    Chat,
}

/// The chat menu, group by group. The two IDs that start with "menu-" and
/// "chat-folder" open a second level.
pub const CHAT_MENU: [&[&str]; 4] = [
    &[
        "chat-read",
        "chat-unread",
        "chat-pin",
        "chat-unpin",
        "menu-mute",
        "chat-unmute",
        "chat-notify",
    ],
    &["chat-favorite", "chat-unfavorite", "chat-folder"],
    &["menu-open", "chat-open-tab", "chat-select"],
    &["chat-archive", "chat-unarchive", "chat-delete"],
];

/// What an action does in its message or selection menu: answer it, keep
/// and pick it, or remove it. A separator sits between the three.
pub fn message_group(id: &str) -> u8 {
    match id {
        "star" | "unstar" | "sticker-favorite" | "sticker-unfavorite" | "sticker-info"
        | "view-gif" | "select" | "select-media" | "select-links" | "select-sender"
        | "select-invert" => 1,
        "delete" | "delete-me" | "delete-all" | "delete-selection" | "clear" => 2,
        _ => 0,
    }
}

/// What an action can see when deciding whether it applies.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ctx {
    /// A message is the target: the focused row or the one under the menu.
    pub message: bool,
    /// Only the placeholder of that message is left.
    pub deleted: bool,
    pub mine: bool,
    pub has_text: bool,
    pub file: bool,
    pub photo: bool,
    /// A voice note or audio file that plays in Sup, and whether it plays now.
    pub voice: bool,
    pub playing: bool,
    /// One of our messages, not deleted: message info can open.
    pub info: bool,
    /// A synced file that is not on this PC yet and can still download.
    pub downloadable: bool,
    /// A synced document, video or audio file that opens in another app.
    pub openable: bool,
    pub forwardable: bool,
    /// An album with files that are not on this PC.
    pub album: bool,
    pub editable: bool,
    /// Queued and never sent.
    pub queued: bool,
    /// Held for being a day old.
    pub held: bool,
    pub failed: bool,
    /// Ours, recent enough to delete for everyone.
    pub revocable: bool,
    /// The target is in the selection.
    pub selected: bool,
    /// The target is starred, or can be: synced messages need an archive
    /// row.
    pub starred: bool,
    pub starrable: bool,
    /// A synced sticker, and whether it is in the sticker favorites.
    pub sticker: bool,
    pub sticker_favorite: bool,
    /// A synced GIF, which plays in its bubble.
    pub gif: bool,
    /// The target is a poll, or an event that takes answers.
    pub poll: bool,
    pub event: bool,
    /// Someone reacted to the target.
    pub reacted: bool,
    /// The chat syncs through the engine.
    pub synced: bool,
    pub selection: usize,
    pub selection_text: usize,
    pub selection_files: usize,
    pub selection_forward: usize,
    /// Selected messages with a web link, and the selection's senders.
    pub selection_links: usize,
    pub selection_senders: usize,
    pub can_back: bool,
    pub can_forward: bool,
    pub chats: usize,
    /// Chats a chat action applies to: the chat under the menu, the
    /// selected chats or the open chat.
    pub chat_targets: usize,
    /// Whether every target chat is pinned, muted or archived.
    pub chats_pinned: bool,
    pub chats_muted: bool,
    pub chats_archived: bool,
    /// Whether any target chat is unread or marked unread.
    pub chats_unread: bool,
    /// Whether every target chat is a favorite.
    pub chats_favorite: bool,
    /// Custom folders exist.
    pub folders: usize,
    /// History shows one sender's messages.
    pub sender_filter: bool,
    /// The side panel shows archived chats or starred messages.
    pub side_view: bool,
    /// Open tabs, and whether the active tab shows two chats.
    pub tabs: usize,
    pub split: bool,
    /// No tab is open: the home page shows instead of a chat.
    pub home: bool,
}

pub struct Action {
    pub id: &'static str,
    pub label: &'static str,
    pub group: Group,
    /// Default shortcut, empty for none.
    pub keys: &'static str,
    pub scope: Scope,
    pub menu: Menu,
    pub icon: &'static str,
    /// Extra words the command menu matches.
    pub alias: &'static str,
    /// Whether the command menu can run it.
    pub runnable: bool,
    pub when: fn(&Ctx) -> bool,
}

impl Action {
    /// The icon beside the action in the command menu. Actions in a context
    /// menu use the same one there.
    pub fn picture(&self) -> &'static str {
        match self.id {
            _ if !self.icon.is_empty() => self.icon,
            "settings" => "settings",
            "lock-now" => "lock",
            "privacy" => "eye-off",
            "shortcuts" => "keyboard",
            "downloads" | "download" => "download",
            "about" => "info",
            "resync-history" | "retry" => "arrow-clockwise",
            "unlink" => "smartphone",
            "palette" | "search-all" | "search-chat" | "search-whole-chat" => "search",
            "details" => "panel-right",
            "zoom-in" => "zoom-in",
            "zoom-out" => "zoom-out",
            "zoom-reset" => "text-aa",
            "theme-toggle" => "sun",
            "appearance" => "palette",
            "back" | "tab-previous" => "chevron-left",
            "forward" | "tab-next" => "chevron-right",
            "next-chat" | "previous-chat" | "side-main" => "chats",
            "show-starred" => "star",
            "show-archived" => "archive",
            "tab-new" => "tab-new",
            "tab-close" => "x",
            "split-pick" | "split-focus" => "columns",
            "split-close" => "square",
            "window-pick" => "app-window",
            "folder-new" => "folder-plus",
            "filter-next" | "filter-previous" => "funnel",
            "compact-list" => "sidebar",
            "sender-clear" => "users",
            "open" => "maximize",
            "more-reactions" => "smile-plus",
            "edit-last" => "pencil",
            "emoji" => "smile",
            "voice" => "microphone",
            "attach" => "image",
            "attach-document" => "file",
            _ => "",
        }
    }

    pub fn available(&self, ctx: &Ctx) -> bool {
        !(ctx.home && self.needs_chat(ctx)) && (self.when)(ctx)
    }

    /// Actions that work on the open chat. The home page has none.
    fn needs_chat(&self, ctx: &Ctx) -> bool {
        matches!(
            self.group,
            Group::Messages | Group::Selection | Group::Composer
        ) || matches!(
            self.id,
            "details"
                | "search-chat"
                | "search-whole-chat"
                | "sender-clear"
                | "back"
                | "forward"
                | "extend"
                | "menu"
                | "move"
                | "split-close"
                | "split-focus"
                | "split-pick"
                | "tab-close"
                | "tab-next"
                | "tab-previous"
                | "tab-number"
                | "chat-split"
        ) || (self.menu == Menu::Chat && ctx.chat_targets == 0)
    }

    /// The label, with counts for selection actions.
    pub fn label(&self, ctx: &Ctx) -> String {
        match self.id {
            "copy-selection" => format!("Copy text ({})", ctx.selection_text),
            "save-selection" => format!(
                "Save {} {}",
                ctx.selection_files,
                if ctx.selection_files == 1 {
                    "file"
                } else {
                    "files"
                }
            ),
            "forward-selection" => format!("Forward {}", ctx.selection_forward),
            "delete-selection" => format!("Delete {}", ctx.selection),
            "copy-links" => format!("Copy links ({})", ctx.selection_links),
            "save-zip" => format!("Save {} as ZIP", ctx.selection_files),
            "delete" if ctx.synced => "Delete for me".into(),
            "view-votes" if ctx.event => "View answers".into(),
            "play" if ctx.playing => "Pause".into(),
            "select" if ctx.selected => "Deselect".into(),
            id if id.starts_with("chat-") && ctx.chat_targets > 1 => {
                let n = ctx.chat_targets;
                match id {
                    "chat-pin" => format!("Pin {n} chats"),
                    "chat-unpin" => format!("Unpin {n} chats"),
                    "chat-mute-8h" => format!("Mute {n} chats for 8 hours"),
                    "chat-mute-week" => format!("Mute {n} chats for 1 week"),
                    "chat-mute-always" => format!("Mute {n} chats always"),
                    "chat-unmute" => format!("Unmute {n} chats"),
                    "chat-archive" => format!("Archive {n} chats"),
                    "chat-unarchive" => format!("Unarchive {n} chats"),
                    "chat-read" => format!("Mark {n} chats as read"),
                    "chat-unread" => format!("Mark {n} chats as unread"),
                    "chat-delete" => format!("Delete {n} chats"),
                    "chat-favorite" => format!("Add {n} chats to favorites"),
                    "chat-unfavorite" => format!("Remove {n} chats from favorites"),
                    "chat-folder" => format!("Add {n} chats to a folder"),
                    "chat-open-tab" => format!("Open {n} chats in new tabs"),
                    _ => self.label.into(),
                }
            }
            _ => self.label.into(),
        }
    }
}

const fn act(
    id: &'static str,
    label: &'static str,
    group: Group,
    keys: &'static str,
    scope: Scope,
    when: fn(&Ctx) -> bool,
) -> Action {
    Action {
        id,
        label,
        group,
        keys,
        scope,
        menu: Menu::None,
        icon: "",
        alias: "",
        runnable: true,
        when,
    }
}

const fn menu(mut a: Action, menu: Menu, icon: &'static str) -> Action {
    a.menu = menu;
    a.icon = icon;
    a
}

const fn alias(mut a: Action, words: &'static str) -> Action {
    a.alias = words;
    a
}

/// A chat menu action. It has no default shortcut; one can be set.
const fn chat(
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    when: fn(&Ctx) -> bool,
) -> Action {
    menu(
        act(id, label, Group::Chats, "", Scope::Global, when),
        Menu::Chat,
        icon,
    )
}

/// Listed in the guide only.
const fn shown(mut a: Action) -> Action {
    a.runnable = false;
    a
}

fn always(_: &Ctx) -> bool {
    true
}
fn never(_: &Ctx) -> bool {
    false
}

/// Every action, in context menu order within each menu.
pub static ACTIONS: &[Action] = &[
    // General
    // main.slint handles these before dispatching to the keymap.
    act(
        "settings",
        "Settings",
        Group::General,
        "Ctrl+,",
        Scope::Fixed,
        always,
    ),
    act(
        "lock-now",
        "Lock Sup",
        Group::General,
        "Ctrl+L",
        Scope::Fixed,
        always,
    ),
    act(
        "privacy",
        "Toggle privacy mode",
        Group::General,
        "Ctrl+Shift+H",
        Scope::Fixed,
        always,
    ),
    shown(act(
        "zoom-plus",
        "Make text bigger",
        Group::General,
        "Ctrl++",
        Scope::Fixed,
        always,
    )),
    alias(
        act(
            "palette",
            "Find a chat or run a command",
            Group::General,
            "Ctrl+K",
            Scope::Global,
            always,
        ),
        "switch jump goto",
    ),
    act(
        "shortcuts",
        "Keyboard shortcuts",
        Group::General,
        "Ctrl+/",
        Scope::Global,
        always,
    ),
    alias(
        act(
            "downloads",
            "Downloads",
            Group::General,
            "Ctrl+J",
            Scope::Global,
            always,
        ),
        "files transfers saved history",
    ),
    alias(
        act(
            "about",
            "About Sup",
            Group::General,
            "",
            Scope::Global,
            always,
        ),
        "version license notices slint",
    ),
    alias(
        act(
            "resync-history",
            "Re-sync history from phone",
            Group::General,
            "",
            Scope::Global,
            |c| c.synced,
        ),
        "sync restore old photos media missing",
    ),
    alias(
        act(
            "unlink",
            os::keys("Unlink this PC", "Unlink this Mac"),
            Group::General,
            "",
            Scope::Global,
            |c| c.synced,
        ),
        "log out logout sign out linked devices remove account delete history",
    ),
    alias(
        act(
            "search-all",
            "Search all chats",
            Group::General,
            "Ctrl+Shift+F",
            Scope::Global,
            always,
        ),
        "find messages global",
    ),
    alias(
        act(
            "search-chat",
            "Search this chat",
            Group::General,
            "Ctrl+F",
            Scope::Global,
            |c| c.chats > 0,
        ),
        "find filter",
    ),
    alias(
        act(
            "search-whole-chat",
            "Search the whole chat",
            Group::General,
            "",
            Scope::Global,
            |c| c.chats > 0,
        ),
        "find older messages archive history",
    ),
    alias(
        act(
            "details",
            "Chat details",
            Group::General,
            "Ctrl+I",
            Scope::Global,
            |c| c.chats > 0,
        ),
        "info members profile",
    ),
    shown(act(
        "dismiss",
        "Close, cancel or move to history",
        Group::General,
        "Esc",
        Scope::Fixed,
        always,
    )),
    alias(
        act(
            "zoom-in",
            "Make text bigger",
            Group::General,
            "Ctrl+=",
            Scope::Global,
            always,
        ),
        "zoom font size larger scale",
    ),
    alias(
        act(
            "zoom-out",
            "Make text smaller",
            Group::General,
            "Ctrl+-",
            Scope::Global,
            always,
        ),
        "zoom font size smaller scale",
    ),
    alias(
        act(
            "zoom-reset",
            "Reset text size",
            Group::General,
            "Ctrl+0",
            Scope::Global,
            always,
        ),
        "zoom font size 100",
    ),
    alias(
        act(
            "theme-toggle",
            "Switch between light and dark",
            Group::General,
            "",
            Scope::Global,
            always,
        ),
        "theme appearance dark mode light mode night",
    ),
    alias(
        act(
            "appearance",
            "Appearance settings",
            Group::General,
            "",
            Scope::Global,
            always,
        ),
        "theme accent color wallpaper background density font",
    ),
    // Navigation
    act(
        "back",
        "Go back",
        Group::Navigation,
        os::keys("Alt+Left", "Ctrl+["),
        Scope::Global,
        |c| c.can_back,
    ),
    act(
        "forward",
        "Go forward",
        Group::Navigation,
        os::keys("Alt+Right", "Ctrl+]"),
        Scope::Global,
        |c| c.can_forward,
    ),
    act(
        "next-chat",
        "Next chat",
        Group::Navigation,
        os::keys("Alt+Down", "Ctrl+Alt+Down"),
        Scope::Global,
        |c| c.chats > 1,
    ),
    act(
        "previous-chat",
        "Previous chat",
        Group::Navigation,
        os::keys("Alt+Up", "Ctrl+Alt+Up"),
        Scope::Global,
        |c| c.chats > 1,
    ),
    shown(act(
        "chat-number",
        "Open a chat by its place in the list",
        Group::Navigation,
        "Alt+1-9",
        Scope::Fixed,
        always,
    )),
    shown(act(
        "move",
        "Move through messages",
        Group::Navigation,
        "Up  Down",
        Scope::Fixed,
        always,
    )),
    shown(act(
        "extend",
        "Extend the selection",
        Group::Navigation,
        "Shift+Up  Shift+Down",
        Scope::Fixed,
        always,
    )),
    alias(
        act(
            "show-starred",
            "Starred messages",
            Group::Navigation,
            "",
            Scope::Global,
            always,
        ),
        "star favorite saved",
    ),
    act(
        "show-archived",
        "Archived chats",
        Group::Navigation,
        "",
        Scope::Global,
        always,
    ),
    act(
        "side-main",
        "Back to all chats",
        Group::Navigation,
        "",
        Scope::Global,
        |c| c.side_view,
    ),
    shown(act(
        "menu",
        "Open the message or chat menu",
        Group::Navigation,
        "Shift+F10",
        Scope::Fixed,
        always,
    )),
    // Tabs and split view. See src/tabs.rs.
    alias(
        act(
            "tab-new",
            "New tab",
            Group::Tabs,
            "Ctrl+T",
            Scope::Global,
            always,
        ),
        "open chat picker",
    ),
    act(
        "tab-close",
        "Close tab",
        Group::Tabs,
        "Ctrl+W",
        Scope::Global,
        |c| c.tabs > 0,
    ),
    act(
        "tab-next",
        "Next tab",
        Group::Tabs,
        "Ctrl+Tab",
        Scope::Global,
        |c| c.tabs > 1,
    ),
    act(
        "tab-previous",
        "Previous tab",
        Group::Tabs,
        "Ctrl+Shift+Tab",
        Scope::Global,
        |c| c.tabs > 1,
    ),
    shown(act(
        "tab-number",
        "Go to a tab by its place",
        Group::Tabs,
        "Ctrl+1-9",
        Scope::Fixed,
        always,
    )),
    alias(
        act(
            "split-pick",
            "Open a chat beside this one",
            Group::Tabs,
            "",
            Scope::Global,
            |c| !c.split && c.chats > 1,
        ),
        "split view side by side two panes",
    ),
    alias(
        act(
            "window-pick",
            "Open a chat in a new window",
            Group::Tabs,
            "",
            Scope::Global,
            always,
        ),
        "separate window pop out",
    ),
    act(
        "split-focus",
        "Switch to the other pane",
        Group::Tabs,
        "Ctrl+\\",
        Scope::Global,
        |c| c.split,
    ),
    act(
        "split-close",
        "Close split view",
        Group::Tabs,
        "",
        Scope::Global,
        |c| c.split,
    ),
    // Chats, in chat menu order. They act on the chat under the menu, the
    // selected chats or the open chat.
    chat("chat-open-tab", "Open in new tab", "tab-new", |c| {
        c.chat_targets > 0
    }),
    chat("chat-split", "Open in split view", "columns", |c| {
        c.chat_targets == 1 && c.chats > 1
    }),
    chat("chat-window", "Open in new window", "app-window", |c| {
        c.chat_targets == 1
    }),
    chat("chat-pin", "Pin chat", "pin", |c| {
        c.chat_targets > 0 && !c.chats_pinned
    }),
    chat("chat-unpin", "Unpin chat", "pin-off", |c| {
        c.chat_targets > 0 && c.chats_pinned
    }),
    chat("chat-mute-8h", "Mute for 8 hours", "clock-countdown", |c| {
        c.chat_targets > 0 && !c.chats_muted
    }),
    chat("chat-mute-week", "Mute for 1 week", "calendar-x", |c| {
        c.chat_targets > 0 && !c.chats_muted
    }),
    chat("chat-mute-always", "Mute always", "bell-off", |c| {
        c.chat_targets > 0 && !c.chats_muted
    }),
    chat("chat-unmute", "Unmute", "bell", |c| {
        c.chat_targets > 0 && c.chats_muted
    }),
    chat("chat-notify", "Notification settings", "bell-ring", |c| {
        c.chat_targets == 1
    }),
    chat("chat-archive", "Archive chat", "archive", |c| {
        c.chat_targets > 0 && !c.chats_archived
    }),
    chat("chat-unarchive", "Unarchive chat", "unarchive", |c| {
        c.chat_targets > 0 && c.chats_archived
    }),
    chat("chat-read", "Mark as read", "check-check", |c| {
        c.chat_targets > 0 && c.chats_unread
    }),
    chat("chat-unread", "Mark as unread", "mail", |c| {
        c.chat_targets > 0 && !c.chats_unread
    }),
    chat("chat-favorite", "Add to favorites", "heart", |c| {
        c.chat_targets > 0 && !c.chats_favorite
    }),
    chat(
        "chat-unfavorite",
        "Remove from favorites",
        "heart-off",
        |c| c.chat_targets > 0 && c.chats_favorite,
    ),
    chat("chat-folder", "Add to folder", "folder-plus", |c| {
        c.chat_targets > 0
    }),
    chat("chat-select", "Select chats", "check-circle", |c| {
        c.chat_targets == 1
    }),
    chat("chat-delete", "Delete chat", "trash", |c| {
        c.chat_targets > 0
    }),
    alias(
        act(
            "folder-new",
            "New folder",
            Group::Chats,
            "",
            Scope::Global,
            always,
        ),
        "custom list filter group chats",
    ),
    alias(
        act(
            "filter-next",
            "Next chat filter",
            Group::Chats,
            os::keys("Ctrl+]", "Ctrl+Alt+Right"),
            Scope::Global,
            always,
        ),
        "folder chip unread favorites groups",
    ),
    alias(
        act(
            "filter-previous",
            "Previous chat filter",
            Group::Chats,
            os::keys("Ctrl+[", "Ctrl+Alt+Left"),
            Scope::Global,
            always,
        ),
        "folder chip unread favorites groups",
    ),
    alias(
        act(
            "compact-list",
            "Show or hide chat names in the list",
            Group::Chats,
            "",
            Scope::Global,
            always,
        ),
        "compact collapse sidebar avatars narrow",
    ),
    alias(
        act(
            "sender-clear",
            "Show messages from everyone",
            Group::Chats,
            "",
            Scope::Global,
            |c| c.sender_filter,
        ),
        "sender filter person",
    ),
    // Messages, in context menu order. Message info comes first on our
    // own messages, as in WhatsApp.
    menu(
        alias(
            act(
                "message-info",
                "Message info",
                Group::Messages,
                "I",
                Scope::History,
                |c| c.message && c.info,
            ),
            "receipts ticks seen delivered",
        ),
        Menu::Message,
        "info",
    ),
    menu(
        alias(
            act(
                "view-reactions",
                "View reactions",
                Group::Messages,
                "",
                Scope::History,
                |c| c.message && c.reacted,
            ),
            "who reacted emoji people",
        ),
        Menu::Message,
        "smile",
    ),
    // Who voted in a poll, or answered an event, by name.
    menu(
        alias(
            act(
                "view-votes",
                "View votes",
                Group::Messages,
                "",
                Scope::History,
                |c| c.message && (c.poll || c.event),
            ),
            "poll voters answers event rsvp who voted",
        ),
        Menu::Message,
        "chart-bar",
    ),
    menu(
        act(
            "reply",
            "Reply",
            Group::Messages,
            "R",
            Scope::History,
            |c| c.message && !c.deleted,
        ),
        Menu::Message,
        "reply",
    ),
    menu(
        act("copy", "Copy", Group::Messages, "C", Scope::History, |c| {
            c.message && c.has_text
        }),
        Menu::Message,
        "copy",
    ),
    // Download saves into the Sup folder and shows the file in Explorer.
    // Save as asks where.
    menu(
        alias(
            act(
                "save",
                "Download",
                Group::Messages,
                "S",
                Scope::History,
                |c| c.message && c.file,
            ),
            "save keep export",
        ),
        Menu::Message,
        "download",
    ),
    menu(
        act(
            "save-as",
            "Save as…",
            Group::Messages,
            "Shift+S",
            Scope::History,
            |c| c.message && c.file,
        ),
        Menu::Message,
        "floppy-disk",
    ),
    // Get brings a file into Sup without saving a copy, as a click on a
    // photo does.
    alias(
        act(
            "download",
            "Get file",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.downloadable,
        ),
        "fetch load media",
    ),
    menu(
        alias(
            act(
                "album-get",
                "Get album files",
                Group::Messages,
                "",
                Scope::History,
                |c| c.message && c.album,
            ),
            "download photos videos group",
        ),
        Menu::Message,
        "cloud-download",
    ),
    menu(
        alias(
            act(
                "open-file",
                "Open file",
                Group::Messages,
                "O",
                Scope::History,
                |c| c.message && c.openable,
            ),
            "document video launch",
        ),
        Menu::Message,
        "external-link",
    ),
    menu(
        alias(
            act("play", "Play", Group::Messages, "P", Scope::History, |c| {
                c.message && c.voice
            }),
            "pause voice audio listen",
        ),
        Menu::Message,
        "play",
    ),
    menu(
        act(
            "forward-message",
            "Forward",
            Group::Messages,
            "F",
            Scope::History,
            |c| c.message && c.forwardable,
        ),
        Menu::Message,
        "forward",
    ),
    menu(
        act(
            "send-held",
            "Send now",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.held,
        ),
        Menu::Message,
        "send",
    ),
    menu(
        act(
            "discard-held",
            "Discard",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.held,
        ),
        Menu::Message,
        "x-circle",
    ),
    menu(
        act("edit", "Edit", Group::Messages, "E", Scope::History, |c| {
            c.message && c.editable
        }),
        Menu::Message,
        "pencil",
    ),
    menu(
        act(
            "withdraw",
            "Withdraw",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.queued && !c.held,
        ),
        Menu::Message,
        "undo",
    ),
    menu(
        alias(
            act("star", "Star", Group::Messages, "", Scope::History, |c| {
                c.message && c.starrable && !c.starred
            }),
            "favorite save",
        ),
        Menu::Message,
        "star",
    ),
    menu(
        act(
            "unstar",
            "Unstar",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.starrable && c.starred,
        ),
        Menu::Message,
        "star-half",
    ),
    menu(
        act(
            "sticker-favorite",
            "Add to favorites",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.sticker && !c.sticker_favorite,
        ),
        Menu::Message,
        "heart",
    ),
    menu(
        act(
            "sticker-unfavorite",
            "Remove from favorites",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.sticker && c.sticker_favorite,
        ),
        Menu::Message,
        "heart-off",
    ),
    menu(
        alias(
            act(
                "sticker-info",
                "Sticker info",
                Group::Messages,
                "",
                Scope::History,
                |c| c.message && c.sticker,
            ),
            "pack emoji publisher",
        ),
        Menu::Message,
        "sticker",
    ),
    // A click on a GIF starts it over, so the menu opens it full size.
    menu(
        alias(
            act(
                "view-gif",
                "Open full size",
                Group::Messages,
                "",
                Scope::History,
                |c| c.message && c.gif,
            ),
            "gif viewer zoom",
        ),
        Menu::Message,
        "image",
    ),
    menu(
        alias(
            act(
                "select",
                "Select",
                Group::Messages,
                "Space",
                Scope::History,
                |c| c.message,
            ),
            "mark",
        ),
        Menu::Message,
        "check-circle",
    ),
    // Destructive actions come last, as in WhatsApp and Windows menus.
    menu(
        act(
            "delete",
            "Delete",
            Group::Messages,
            "Delete",
            Scope::History,
            |c| c.message && !(c.synced && c.queued),
        ),
        Menu::Message,
        "trash",
    ),
    menu(
        act(
            "delete-all",
            "Delete for everyone",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message && c.synced && c.revocable && !c.queued,
        ),
        Menu::Message,
        "eraser",
    ),
    act(
        "open",
        "Open photo",
        Group::Messages,
        "Enter",
        Scope::History,
        |c| c.message && c.photo,
    ),
    alias(
        act(
            "more-reactions",
            "React",
            Group::Messages,
            "",
            Scope::History,
            |c| c.message,
        ),
        "emoji reaction",
    ),
    act(
        "retry",
        "Retry sending",
        Group::Messages,
        "",
        Scope::History,
        |c| c.message && c.failed,
    ),
    // Selection
    menu(
        act(
            "copy-selection",
            "Copy selected text",
            Group::Selection,
            "",
            Scope::Global,
            |c| c.selection_text > 0,
        ),
        Menu::Selection,
        "copy",
    ),
    menu(
        act(
            "save-selection",
            "Save selected files",
            Group::Selection,
            "",
            Scope::Global,
            |c| c.selection_files > 0,
        ),
        Menu::Selection,
        "download",
    ),
    menu(
        act(
            "forward-selection",
            "Forward selected",
            Group::Selection,
            "",
            Scope::Global,
            |c| c.selection_forward > 0,
        ),
        Menu::Selection,
        "forward",
    ),
    menu(
        act(
            "copy-transcript",
            "Copy as transcript",
            Group::Selection,
            "",
            Scope::Global,
            |c| c.selection > 0,
        ),
        Menu::Selection,
        "file-text",
    ),
    menu(
        act(
            "copy-links",
            "Copy links",
            Group::Selection,
            "",
            Scope::Global,
            |c| c.selection_links > 0,
        ),
        Menu::Selection,
        "link",
    ),
    menu(
        alias(
            act(
                "save-zip",
                "Save selected files as ZIP",
                Group::Selection,
                "",
                Scope::Global,
                |c| c.selection_files > 1,
            ),
            "archive download",
        ),
        Menu::Selection,
        "file-zip",
    ),
    menu(
        alias(
            act(
                "select-media",
                "Keep only media",
                Group::Selection,
                "",
                Scope::Global,
                |c| c.selection > 1 && c.selection_files > 0 && c.selection_files < c.selection,
            ),
            "filter selection media",
        ),
        Menu::Selection,
        "image",
    ),
    menu(
        alias(
            act(
                "select-links",
                "Keep only messages with links",
                Group::Selection,
                "",
                Scope::Global,
                |c| c.selection > 1 && c.selection_links > 0 && c.selection_links < c.selection,
            ),
            "filter selection",
        ),
        Menu::Selection,
        "funnel",
    ),
    menu(
        alias(
            act(
                "select-sender",
                "Keep only this sender",
                Group::Selection,
                "",
                Scope::Global,
                |c| c.message && c.selection > 1 && c.selection_senders > 1,
            ),
            "filter selection person",
        ),
        Menu::Selection,
        "user",
    ),
    menu(
        alias(
            act(
                "select-invert",
                "Invert selection",
                Group::Selection,
                "",
                Scope::Global,
                |c| c.selection > 0,
            ),
            "reverse",
        ),
        Menu::Selection,
        "selection-inverse",
    ),
    menu(
        act(
            "delete-selection",
            "Delete selected",
            Group::Selection,
            "",
            Scope::Global,
            |c| c.selection > 0,
        ),
        Menu::Selection,
        "trash",
    ),
    menu(
        act(
            "clear",
            "Clear selection",
            Group::Selection,
            "Esc",
            Scope::Fixed,
            |c| c.selection > 0,
        ),
        Menu::Selection,
        "selection-off",
    ),
    // What the message search understands besides plain words.
    alias(
        shown(act(
            "filter-from",
            "Messages from one person",
            Group::Search,
            "from:name",
            Scope::Fixed,
            never,
        )),
        "sender",
    ),
    alias(
        shown(act(
            "filter-in",
            "Messages in one chat",
            Group::Search,
            "in:\"chat\"",
            Scope::Fixed,
            never,
        )),
        "where",
    ),
    alias(
        shown(act(
            "filter-file",
            "A file by its name",
            Group::Search,
            "file:name",
            Scope::Fixed,
            never,
        )),
        "document",
    ),
    alias(
        shown(act(
            "filter-link",
            "Links to one site",
            Group::Search,
            "link:site",
            Scope::Fixed,
            never,
        )),
        "url web",
    ),
    alias(
        shown(act(
            "filter-has",
            "Only photos, videos, files, voice or links",
            Group::Search,
            "has:photo",
            Scope::Fixed,
            never,
        )),
        "kind type media",
    ),
    alias(
        shown(act(
            "filter-after",
            "Messages since a day",
            Group::Search,
            "after:2026-01-01",
            Scope::Fixed,
            never,
        )),
        "date before on",
    ),
    shown(act(
        "toggle",
        "Select a message",
        Group::Mouse,
        "Ctrl+click",
        Scope::Fixed,
        never,
    )),
    shown(act(
        "range",
        "Select a range",
        Group::Mouse,
        "Shift+click",
        Scope::Fixed,
        never,
    )),
    shown(act(
        "hold",
        "Add a message to the selection",
        Group::Mouse,
        "Press and hold",
        Scope::Fixed,
        never,
    )),
    shown(act(
        "drag",
        "Select messages",
        Group::Mouse,
        "Drag in margin",
        Scope::Fixed,
        never,
    )),
    shown(act(
        "chat-toggle",
        "Select several chats",
        Group::Mouse,
        "Alt+click chat",
        Scope::Fixed,
        never,
    )),
    shown(act(
        "chat-tab-click",
        "Open a chat in a new tab",
        Group::Mouse,
        "Ctrl+click chat  Middle-click chat",
        Scope::Fixed,
        never,
    )),
    shown(act(
        "chat-split-click",
        "Open a chat side by side",
        Group::Mouse,
        "Ctrl+Alt+click chat",
        Scope::Fixed,
        never,
    )),
    shown(act(
        "autoscroll",
        "Scroll by pointing",
        Group::Mouse,
        "Middle-click",
        Scope::Fixed,
        never,
    )),
    // Composer
    act(
        "edit-last",
        "Edit your last message",
        Group::Composer,
        "Up",
        Scope::Fixed,
        |c| c.chats > 0,
    ),
    shown(act(
        "line-break",
        "Insert a line break",
        Group::Composer,
        "Shift+Enter",
        Scope::Fixed,
        always,
    )),
    alias(
        act(
            "emoji",
            "Insert emoji",
            Group::Composer,
            "",
            Scope::Global,
            |c| c.chats > 0,
        ),
        "smiley",
    ),
    alias(
        act(
            "voice",
            "Record a voice message",
            Group::Composer,
            "Ctrl+Shift+R",
            Scope::Global,
            |c| c.chats > 0,
        ),
        "microphone audio record voice note",
    ),
    alias(
        act(
            "attach",
            "Send photos or videos",
            Group::Composer,
            "",
            Scope::Global,
            |c| c.chats > 0,
        ),
        "attach image picture photo video paperclip plus",
    ),
    alias(
        act(
            "attach-document",
            "Send a document",
            Group::Composer,
            "",
            Scope::Global,
            |c| c.chats > 0 && c.synced,
        ),
        "attach file document pdf paperclip plus",
    ),
    shown(act(
        "paste-image",
        "Attach a copied image",
        Group::Composer,
        "Ctrl+V",
        Scope::Fixed,
        always,
    )),
    // WhatsApp formatting. The composer wraps the selection; see
    // src/compose.rs. Ctrl+I makes text italic only with a selection, so
    // it stays the details shortcut and is not listed here.
    shown(act(
        "format-bold",
        "Bold",
        Group::Composer,
        "Ctrl+B",
        Scope::Fixed,
        always,
    )),
    shown(act(
        "format-strike",
        "Strikethrough",
        Group::Composer,
        "Ctrl+Shift+X",
        Scope::Fixed,
        always,
    )),
    shown(act(
        "format-mono",
        "Monospace",
        Group::Composer,
        "Ctrl+Shift+M",
        Scope::Fixed,
        always,
    )),
    shown(act(
        "drop-files",
        "Attach files",
        Group::Mouse,
        "Drop on Sup",
        Scope::Fixed,
        never,
    )),
];

pub fn action(id: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|a| a.id == id)
}

/// Named keys, as Slint reports them.
fn key_name(text: &str) -> Option<&'static str> {
    use slint::platform::Key;
    let named = [
        (Key::LeftArrow, "Left"),
        (Key::RightArrow, "Right"),
        (Key::UpArrow, "Up"),
        (Key::DownArrow, "Down"),
        (Key::Return, "Enter"),
        (Key::Delete, "Delete"),
        (Key::Backspace, "Backspace"),
        (Key::Tab, "Tab"),
        (Key::Backtab, "Tab"),
        (Key::Home, "Home"),
        (Key::End, "End"),
        (Key::PageUp, "PageUp"),
        (Key::PageDown, "PageDown"),
        (Key::Insert, "Insert"),
        (Key::Escape, "Esc"),
        (Key::F1, "F1"),
        (Key::F2, "F2"),
        (Key::F3, "F3"),
        (Key::F4, "F4"),
        (Key::F5, "F5"),
        (Key::F6, "F6"),
        (Key::F7, "F7"),
        (Key::F8, "F8"),
        (Key::F9, "F9"),
        (Key::F10, "F10"),
        (Key::F11, "F11"),
        (Key::F12, "F12"),
    ];
    named.into_iter().find_map(|(k, name)| {
        let s: slint::SharedString = k.into();
        (s == text).then_some(name)
    })
}

/// Whether the key is a modifier pressed on its own.
pub fn is_modifier(text: &str) -> bool {
    use slint::platform::Key;
    [
        Key::Shift,
        Key::ShiftR,
        Key::Control,
        Key::ControlR,
        Key::Alt,
        Key::AltGr,
        Key::Meta,
        Key::MetaR,
    ]
    .into_iter()
    .any(|k| slint::SharedString::from(k) == text)
}

/// The guide displays these nine fixed shortcuts as one range.
pub fn tab_number(combo: &str) -> Option<usize> {
    match combo.strip_prefix("Ctrl+")?.as_bytes() {
        [n @ b'1'..=b'9'] => Some(usize::from(n - b'0')),
        _ => None,
    }
}

/// Alt+1 to Alt+9 open a chat by its place in the side list; Alt+9 opens
/// the last. Ctrl+1 to Ctrl+9 already pick tabs. Arabic-Indic and Persian
/// digits count too, for keyboards that type them.
pub fn chat_number(combo: &str) -> Option<usize> {
    let mut chars = combo.strip_prefix("Alt+")?.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let n = match c {
        '1'..='9' => u32::from(c) - u32::from('0'),
        '\u{0661}'..='\u{0669}' => u32::from(c) - 0x0660,
        '\u{06F1}'..='\u{06F9}' => u32::from(c) - 0x06F0,
        _ => return None,
    };
    Some(n as usize)
}

/// A key event as a shortcut name, such as `Ctrl+Shift+F` or `Alt+Left`.
/// Shift is part of a symbol already, so Shift+/ on a layout that needs it
/// reads `Ctrl+/`. Returns `None` for modifiers alone and empty keys.
pub fn combo(text: &str, ctrl: bool, alt: bool, shift: bool) -> Option<String> {
    if text.is_empty() || is_modifier(text) {
        return None;
    }
    let (key, letter) = match key_name(text) {
        // The key above Return deletes on a Mac, and laptops have no other.
        Some("Backspace") if os::MAC => ("Delete".into(), true),
        Some(name) => (name.to_string(), true),
        None if text == " " => ("Space".into(), true),
        None => {
            let mut chars = text.chars();
            let c = chars.next()?;
            if chars.next().is_some() || c.is_control() {
                return None;
            }
            // Private-use code points are other special keys.
            if ('\u{E000}'..='\u{F8FF}').contains(&c) {
                return None;
            }
            if c.is_alphabetic() {
                (c.to_uppercase().collect(), true)
            } else {
                (c.to_string(), false)
            }
        }
    };
    let mut out = String::new();
    if ctrl {
        out.push_str("Ctrl+");
    }
    if alt {
        out.push_str("Alt+");
    }
    if shift && letter {
        out.push_str("Shift+");
    }
    out.push_str(&key);
    Some(out)
}

/// How a shortcut reads in menus: `Delete` shows as `Del`.
pub fn display(keys: &str) -> String {
    os::text(&keys.replace("Delete", "Del"))
}

/// One piece of a shortcut drawn as keycaps.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// A key with a label, such as Ctrl or K.
    Key(String),
    /// An arrow key, turned from pointing left by this many degrees.
    Arrow(f32),
    /// Plain words, such as "click chat" or "Press and hold".
    Word(String),
    /// Space between two alternatives, as in "Up  Down".
    Gap,
}

fn is_key(token: &str) -> bool {
    const NAMED: [&str; 16] = [
        "Ctrl",
        "Alt",
        "Shift",
        "Esc",
        "Enter",
        "Tab",
        "Space",
        "Delete",
        "Del",
        "Backspace",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "Insert",
        "Menu",
    ];
    let mut chars = token.chars();
    let single = chars.next().is_some() && chars.next().is_none();
    let function = token.len() >= 2
        && token.starts_with('F')
        && token[1..].chars().all(|c| c.is_ascii_digit());
    // A range such as "1-9" in "Ctrl+1-9".
    let range = token.len() == 3
        && token.as_bytes()[1] == b'-'
        && token.as_bytes()[0].is_ascii_digit()
        && token.as_bytes()[2].is_ascii_digit();
    single || function || range || NAMED.contains(&token)
}

/// Split a shortcut such as `Ctrl+Shift+F`, `Shift+Up  Shift+Down` or
/// `Ctrl+click chat` into keycaps and words. Two spaces separate
/// alternatives.
pub fn parts(keys: &str) -> Vec<Part> {
    let mut out = vec![];
    for (n, alternative) in keys.split("  ").filter(|a| !a.is_empty()).enumerate() {
        if n > 0 {
            out.push(Part::Gap);
        }
        if os::MAC
            && let Some(([ctrl, alt, shift], key)) = os::mac_text::split(alternative)
        {
            let caps = os::mac_text::keys(ctrl, alt, shift, key);
            let word = key.starts_with("click");
            for (i, cap) in caps.iter().enumerate() {
                out.push(match key {
                    _ if i + 1 < caps.len() => Part::Key(cap.clone()),
                    "Left" => Part::Arrow(0.0),
                    "Up" => Part::Arrow(90.0),
                    "Right" => Part::Arrow(180.0),
                    "Down" => Part::Arrow(270.0),
                    _ if word => Part::Word(cap.clone()),
                    _ => Part::Key(cap.clone()),
                });
            }
            continue;
        }
        let tokens: Vec<&str> = alternative.split('+').collect();
        for (i, token) in tokens.iter().enumerate() {
            let last = i + 1 == tokens.len();
            // "+" itself as the last key: "Ctrl++".
            if token.is_empty() {
                if last && i > 0 {
                    out.push(Part::Key("+".into()));
                }
                continue;
            }
            let part = match *token {
                "Left" => Part::Arrow(0.0),
                "Up" => Part::Arrow(90.0),
                "Right" => Part::Arrow(180.0),
                "Down" => Part::Arrow(270.0),
                "Delete" => Part::Key(os::keys("Del", "⌫").into()),
                t if is_key(t) => Part::Key(t.into()),
                t => Part::Word(t.into()),
            };
            out.push(part);
        }
    }
    out
}

fn has_modifier(combo: &str) -> bool {
    combo.starts_with("Ctrl+") || combo.starts_with("Alt+") || {
        let key = combo.rsplit('+').next().unwrap_or("");
        key.len() >= 2 && key.starts_with('F') && key[1..].chars().all(|c| c.is_ascii_digit())
    }
}

/// Why a shortcut cannot work for an action.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Fixed,
    /// A global shortcut without Ctrl, Alt or a function key would fire
    /// while typing.
    NeedsModifier,
    /// Another action already uses the shortcut where both work.
    Taken(&'static str),
}

/// Shortcuts the user changed, over the defaults.
#[derive(Clone, Debug, Default)]
pub struct Keymap {
    custom: HashMap<&'static str, String>,
}

impl Keymap {
    /// The action's shortcut now, empty for none.
    pub fn keys(&self, id: &str) -> &str {
        let Some(a) = action(id) else { return "" };
        self.custom.get(a.id).map(String::as_str).unwrap_or(a.keys)
    }

    /// The action a shortcut runs. In the history, history shortcuts work
    /// too.
    pub fn lookup(&self, combo: &str, in_history: bool) -> Option<&'static Action> {
        ACTIONS.iter().find(|a| {
            let reachable = match a.scope {
                Scope::Global => true,
                Scope::History => in_history,
                Scope::Fixed => false,
            };
            reachable && !combo.is_empty() && self.keys(a.id) == combo
        })
    }

    /// The other action that already uses `combo` where `id` would work.
    /// Global shortcuts work in the history too, so they clash with
    /// history shortcuts.
    pub fn conflict(&self, id: &str, combo: &str) -> Option<&'static Action> {
        action(id)?;
        ACTIONS.iter().find(|a| {
            a.id != id
                && (self.keys(a.id) == combo
                    || (a.id == "tab-number" && tab_number(combo).is_some())
                    || (a.id == "chat-number" && chat_number(combo).is_some()))
        })
    }

    /// Check a new shortcut for an action.
    pub fn check(&self, id: &str, combo: &str) -> Result<(), Refusal> {
        let Some(a) = action(id) else {
            return Err(Refusal::Fixed);
        };
        if a.scope == Scope::Fixed {
            return Err(Refusal::Fixed);
        }
        if a.scope == Scope::Global && !has_modifier(combo) {
            return Err(Refusal::NeedsModifier);
        }
        match self.conflict(id, combo) {
            Some(other) => Err(Refusal::Taken(other.id)),
            None => Ok(()),
        }
    }

    /// Set an action's shortcut. An empty combination removes it. Returns
    /// the value to save: `None` when it matches the default again.
    pub fn set(&mut self, id: &str, combo: &str) -> Option<String> {
        let a = action(id)?;
        if combo == a.keys {
            self.custom.remove(a.id);
            None
        } else {
            self.custom.insert(a.id, combo.to_string());
            Some(combo.to_string())
        }
    }

    /// Restore a saved shortcut.
    pub fn load(&mut self, id: &str, combo: &str) {
        if let Some(a) = action(id)
            && a.scope != Scope::Fixed
            && (combo.is_empty()
                || self
                    .conflict(id, combo)
                    .is_none_or(|other| other.scope != Scope::Fixed))
        {
            self.custom.insert(a.id, combo.to_string());
        }
    }

    /// IDs whose shortcut differs from the default.
    pub fn changed(&self) -> Vec<&'static str> {
        let mut ids: Vec<_> = self.custom.keys().copied().collect();
        ids.sort();
        ids
    }

    pub fn reset(&mut self) {
        self.custom.clear();
    }
}

/// Score how well `query` matches `text`, both folded as search does.
/// Higher is better. The query has to appear in one piece, or as the starts
/// of words in order: "sac" finds "Search all chats". A word that misses a
/// letter or two still matches, as "settngs" does. Letters scattered over
/// the text do not count, so they add no noise. A match at the start or at a
/// word start scores more.
pub fn fuzzy(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = search_key(query)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return Some(0);
    }
    let folded = search_key(text);
    let t: Vec<char> = folded.chars().collect();
    let edge = |i: usize| i == 0 || !t[i - 1].is_alphanumeric();
    // An Arabic word starts at its first letter, or after "ال".
    let word_start = |i: usize| edge(i) || (i >= 2 && t[i - 2..i] == ['ا', 'ل'] && edge(i - 2));
    let shorter = t.len() as i32 / 4;
    // In one piece, with its spaces or without them.
    let joined: String = q.iter().collect();
    let spaced = search_key(query);
    if let Some(byte) = folded.find(spaced.trim()).or_else(|| folded.find(&joined)) {
        let at = folded[..byte].chars().count();
        let bonus = if at == 0 {
            300
        } else if word_start(at) {
            200
        } else {
            100
        };
        return Some(1000 + bonus - at as i32 - shorter);
    }
    // As word starts. `at` holds every place the letters so far can end, and
    // how many words they took: a word may give one letter or more.
    let mut at: Vec<(usize, i32)> = vec![];
    for (n, &c) in q.iter().enumerate() {
        let mut next: Vec<(usize, i32)> = vec![];
        for i in (0..t.len()).filter(|&i| t[i] == c) {
            let runs = at.iter().filter(|(l, _)| l + 1 == i).map(|(_, w)| *w);
            let starts = at
                .iter()
                .filter(|(l, _)| *l < i && word_start(i))
                .map(|(_, w)| w + 1);
            let first = (n == 0 && word_start(i)).then_some(1);
            if let Some(words) = runs.chain(starts).chain(first).min() {
                next.push((i, words));
            }
        }
        at = next;
    }
    if let Some(words) = at.iter().map(|(_, w)| *w).min() {
        return Some(q.len() as i32 * 25 - words * 5 - shorter);
    }
    // A long word typed with letters missing.
    let nearly = |word: &[char]| {
        let mut left = word.iter();
        word.first() == q.first()
            && q.len() * 10 >= word.len() * 7
            && q.iter().all(|c| left.any(|w| w == c))
    };
    (q.len() >= 4 && t.split(|c| !c.is_alphanumeric()).any(nearly)).then(|| (20 - shorter).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_defaults_do_not_clash() {
        let map = Keymap::default();
        for (i, a) in ACTIONS.iter().enumerate() {
            assert!(
                ACTIONS[i + 1..].iter().all(|b| b.id != a.id),
                "duplicate {}",
                a.id
            );
            if a.scope != Scope::Fixed && !a.keys.is_empty() {
                assert_eq!(map.conflict(a.id, a.keys).map(|b| b.id), None, "{}", a.id);
                if a.scope == Scope::Global {
                    assert!(has_modifier(a.keys), "{} would fire while typing", a.id);
                }
            }
        }
    }

    #[test]
    fn global_shortcuts_are_unique_and_do_not_shadow_window_keys() {
        let mut map = Keymap::default();
        let mut owners = HashMap::new();
        for action in ACTIONS
            .iter()
            .filter(|a| a.scope == Scope::Global && !a.keys.is_empty())
        {
            let previous = owners.insert(action.keys, action.id);
            assert_eq!(previous, None, "{} also uses {}", action.id, action.keys);
            assert_eq!(
                map.lookup(action.keys, false).map(|a| a.id),
                Some(action.id)
            );
        }
        for key in [
            "Ctrl+,",
            "Ctrl+L",
            "Ctrl+Shift+H",
            "Ctrl++",
            "Ctrl+1",
            "Ctrl+9",
            "Alt+1",
            "Alt+9",
        ] {
            assert!(
                matches!(map.check("downloads", key), Err(Refusal::Taken(_))),
                "{key}"
            );
            map.load("downloads", key);
            assert_eq!(map.keys("downloads"), "Ctrl+J");
        }
        assert_eq!(tab_number("Ctrl+0"), None);
    }

    #[test]
    fn alt_digits_pick_a_chat_and_leave_ctrl_digits_to_tabs() {
        assert_eq!(chat_number("Alt+1"), Some(1));
        assert_eq!(chat_number("Alt+9"), Some(9));
        assert_eq!(chat_number("Alt+\u{0663}"), Some(3), "Arabic-Indic three");
        assert_eq!(chat_number("Alt+\u{06F5}"), Some(5), "Persian five");
        assert_eq!(chat_number("Alt+0"), None);
        assert_eq!(chat_number("Alt+12"), None);
        assert_eq!(chat_number("Ctrl+1"), None);
        assert_eq!(chat_number("Ctrl+Alt+1"), None);
        assert_eq!(tab_number("Alt+1"), None);
        assert_eq!(combo("2", false, true, false).as_deref(), Some("Alt+2"));
    }

    #[test]
    fn availability_follows_context() {
        let reply = action("reply").unwrap();
        let edit = action("edit").unwrap();
        let back = action("back").unwrap();
        let mut ctx = Ctx::default();
        assert!(!reply.available(&ctx), "no target message");
        ctx.message = true;
        assert!(reply.available(&ctx));
        assert!(!edit.available(&ctx));
        ctx.editable = true;
        assert!(edit.available(&ctx));
        assert!(!back.available(&ctx));
        ctx.can_back = true;
        assert!(back.available(&ctx));
        let delete = action("delete").unwrap();
        assert_eq!(delete.label(&ctx), "Delete");
        ctx.synced = true;
        assert_eq!(delete.label(&ctx), "Delete for me");
        ctx.queued = true;
        assert!(
            !delete.available(&ctx),
            "queued synced messages withdraw instead"
        );
        ctx.selection = 3;
        ctx.selection_files = 1;
        let save = action("save-selection").unwrap();
        assert!(save.available(&ctx));
        assert_eq!(save.label(&ctx), "Save 1 file");
        assert!(!action("copy-selection").unwrap().available(&ctx));
    }

    #[test]
    fn chat_and_star_actions_follow_context() {
        let mut ctx = Ctx {
            chat_targets: 1,
            ..Default::default()
        };
        let menu: Vec<_> = ACTIONS
            .iter()
            .filter(|a| a.menu == Menu::Chat && a.available(&ctx))
            .map(|a| a.label(&ctx))
            .collect();
        assert_eq!(
            menu,
            [
                "Open in new tab",
                "Open in new window",
                "Pin chat",
                "Mute for 8 hours",
                "Mute for 1 week",
                "Mute always",
                "Notification settings",
                "Archive chat",
                "Mark as unread",
                "Add to favorites",
                "Add to folder",
                "Select chats",
                "Delete chat"
            ]
        );
        ctx.chat_targets = 3;
        ctx.chats_pinned = true;
        ctx.chats_unread = true;
        assert!(action("chat-unpin").unwrap().available(&ctx));
        assert_eq!(action("chat-unpin").unwrap().label(&ctx), "Unpin 3 chats");
        assert_eq!(
            action("chat-read").unwrap().label(&ctx),
            "Mark 3 chats as read"
        );
        assert!(!action("side-main").unwrap().available(&ctx));
        ctx.side_view = true;
        assert!(action("side-main").unwrap().available(&ctx));

        let star = action("star").unwrap();
        ctx.message = true;
        assert!(!star.available(&ctx), "synced messages need an archive row");
        ctx.starrable = true;
        assert!(star.available(&ctx));
        ctx.starred = true;
        assert!(!star.available(&ctx));
        assert!(action("unstar").unwrap().available(&ctx));
    }

    #[test]
    fn combos_name_keys_like_the_guide() {
        use slint::platform::Key;
        let s = |k: Key| slint::SharedString::from(k).to_string();
        assert_eq!(combo("k", true, false, false).as_deref(), Some("Ctrl+K"));
        assert_eq!(
            combo("F", true, false, true).as_deref(),
            Some("Ctrl+Shift+F")
        );
        assert_eq!(
            combo(&s(Key::LeftArrow), false, true, false).as_deref(),
            Some("Alt+Left")
        );
        assert_eq!(
            combo("/", true, false, true).as_deref(),
            Some("Ctrl+/"),
            "shift is in the symbol"
        );
        assert_eq!(combo(" ", false, false, false).as_deref(), Some("Space"));
        assert_eq!(
            combo(&s(Key::Delete), false, false, false).as_deref(),
            Some("Delete")
        );
        assert_eq!(combo("ر", false, false, false).as_deref(), Some("ر"));
        assert_eq!(combo(&s(Key::Control), true, false, false), None);
        assert_eq!(combo("", false, false, false), None);
    }

    #[test]
    fn shortcuts_split_into_caps() {
        use Part::*;
        let k = |s: &str| Key(s.into());
        assert_eq!(parts("Ctrl+Shift+F"), [k("Ctrl"), k("Shift"), k("F")]);
        assert_eq!(parts("Alt+Left"), [k("Alt"), Arrow(0.0)]);
        assert_eq!(
            parts("Shift+Up  Shift+Down"),
            [k("Shift"), Arrow(90.0), Gap, k("Shift"), Arrow(270.0)]
        );
        assert_eq!(
            parts("Ctrl+click chat"),
            [k("Ctrl"), Word("click chat".into())]
        );
        assert_eq!(parts("Middle-click"), [Word("Middle-click".into())]);
        assert_eq!(parts("Delete"), [k("Del")]);
        assert_eq!(parts("Ctrl+1-9"), [k("Ctrl"), k("1-9")]);
        assert_eq!(parts("Ctrl++"), [k("Ctrl"), k("+")]);
        assert_eq!(parts("F2"), [k("F2")]);
        assert_eq!(parts("ر"), [k("ر")]);
        assert!(parts("").is_empty());
    }

    #[test]
    fn lookups_respect_scope() {
        let map = Keymap::default();
        assert_eq!(map.lookup("Ctrl+K", false).map(|a| a.id), Some("palette"));
        assert_eq!(
            map.lookup("R", false).map(|a| a.id),
            None,
            "letters stay text in the composer"
        );
        assert_eq!(map.lookup("R", true).map(|a| a.id), Some("reply"));
        assert_eq!(
            map.lookup("Esc", true).map(|a| a.id),
            None,
            "fixed keys stay in the UI"
        );
    }

    #[test]
    fn conflicts_and_rebinding() {
        let mut map = Keymap::default();
        assert_eq!(
            map.check("search-all", "Ctrl+K"),
            Err(Refusal::Taken("palette"))
        );
        assert_eq!(map.check("reply", "C"), Err(Refusal::Taken("copy")));
        assert_eq!(
            map.check("reply", "Ctrl+K"),
            Err(Refusal::Taken("palette")),
            "global shortcuts also work in the history"
        );
        assert_eq!(map.check("palette", "P"), Err(Refusal::NeedsModifier));
        assert_eq!(map.check("palette", "F2"), Ok(()));
        assert_eq!(map.check("dismiss", "Ctrl+Q"), Err(Refusal::Fixed));
        assert_eq!(map.check("reply", "Esc"), Err(Refusal::Taken("dismiss")));
        assert_eq!(map.set("palette", "Ctrl+P"), Some("Ctrl+P".into()));
        assert_eq!(map.lookup("Ctrl+P", false).map(|a| a.id), Some("palette"));
        assert_eq!(map.lookup("Ctrl+K", false).map(|a| a.id), None);
        assert_eq!(
            map.check("search-all", "Ctrl+K"),
            Ok(()),
            "the old key is free"
        );
        assert_eq!(map.set("palette", "Ctrl+K"), None, "back to the default");
        assert!(map.changed().is_empty());
        map.load("reply", "");
        assert_eq!(map.keys("reply"), "");
        assert_eq!(map.lookup("R", true).map(|a| a.id), None);
        map.load("dismiss", "Ctrl+Q");
        assert_eq!(map.keys("dismiss"), "Esc", "fixed keys never load");
    }

    #[test]
    fn fuzzy_ranks_starts_runs_and_words() {
        fn rank<'a>(q: &str, items: &[&'a str]) -> Vec<&'a str> {
            let mut scored: Vec<_> = items
                .iter()
                .filter_map(|t| fuzzy(q, t).map(|s| (s, *t)))
                .collect();
            scored.sort_by_key(|a| std::cmp::Reverse(a.0));
            scored.into_iter().map(|(_, t)| t).collect::<Vec<_>>()
        }
        assert_eq!(
            rank("sa", &["Search all chats", "Sara Zaki", "Lina Osman"]),
            ["Sara Zaki", "Search all chats"],
            "a prefix, then word starts; scattered letters do not count"
        );
        assert_eq!(
            rank("sac", &["Save selected files", "Search all chats"]),
            ["Search all chats"],
            "word starts: Search All Chats"
        );
        assert_eq!(
            rank("nk", &["Nadia Karim", "Next chat", "Lina Osman"]),
            ["Nadia Karim"]
        );
        assert!(
            fuzzy("reply", "Reply").unwrap() > fuzzy("reply", "Reply to the whole group").unwrap()
        );
        assert_eq!(
            rank("mira h", &["Mira Haddad", "Amir Hassan"]),
            ["Mira Haddad"]
        );
        assert_eq!(
            rank("settngs", &["Settings", "See the next messages"]),
            ["Settings"],
            "a missing letter is fine, letters from all over are not"
        );
        assert!(fuzzy("zzz", "Reply").is_none());
        assert_eq!(fuzzy("", "anything"), Some(0));
    }

    #[test]
    fn fuzzy_folds_arabic() {
        assert!(fuzzy("احمد", "أحمد سامي").is_some());
        assert!(fuzzy("رحلات", "رِحلات الصيف").is_some());
        assert!(
            fuzzy("رص", "رحلات الصيف").is_some(),
            "word starts across Arabic words"
        );
    }
}
