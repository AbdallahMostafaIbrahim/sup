//! What an assistant may do in the window over MCP. See src/mcp.rs.

use super::*;

impl Inbox {
    /// Show a chat, and jump to a message by its archive ID.
    pub fn show_message(
        &mut self,
        app: &App,
        jid: &str,
        message: Option<i64>,
    ) -> Result<(), String> {
        let chat = self
            .index_of(jid)
            .ok_or("Sup has not loaded this chat in the window")?;
        self.open(app, chat);
        let Some(store_id) = message.filter(|_| self.current == chat) else {
            return Ok(());
        };
        let loaded = self.chats[chat].borrow().by_store_id(store_id);
        if let Some(id) = loaded {
            self.jump(app, id);
            return Ok(());
        }
        let before = {
            let c = self.chats[chat].borrow();
            c.messages().first().and_then(|m| m.store_id)
        };
        self.pending_jump = Some((chat, store_id, Jump::Saved));
        self.ask(
            app,
            Request::LoadRange {
                chat: jid.into(),
                from: store_id,
                before,
            },
        );
        self.render(app);
        Ok(())
    }

    /// Replace a chat's draft. Empty text removes it.
    pub fn put_draft(&mut self, app: &App, jid: &str, text: &str) -> Result<(), String> {
        let chat = self
            .index_of(jid)
            .ok_or("Sup has not loaded this chat in the window")?;
        if self.chats[chat].borrow().editing.is_some() {
            return Err("The user is editing a message in this chat".into());
        }
        let text = self.draft_from_wire(chat, text);
        self.chats[chat].borrow_mut().draft = text.clone();
        if chat == self.current && !self.home() {
            app.set_draft(text.into());
        }
        self.save_draft(chat);
        self.render(app);
        Ok(())
    }
}
