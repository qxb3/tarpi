//! The character card's greetings: building a chat's first message, keeping
//! its swipes in step with the card, and writing an edited greeting back to the
//! card.

use super::charstore;
use super::chat;
use super::prompt;
use super::App;
use super::Character;
use super::ChatState;
use super::GreetAsk;
use super::GreetAskAction;
use super::GreetEditAction;
use super::GreetingSlot;

/// First message for a fresh chat: `first_mes` plus alternate greetings as swipes.
pub fn make_greeting(ch: &Character, user_name: &str, persona: &str) -> Option<chat::Message> {
    let mut all: Vec<String> = Vec::new();
    if !ch.first_mes.trim().is_empty() {
        all.push(ch.first_mes.clone());
    }
    all.extend(ch.alternate_greetings.iter().cloned());
    let all: Vec<String> = all
        .iter()
        .map(|g| chat::tidy(&prompt::subst_card(g, user_name, persona, ch)))
        // A greeting that is only a comment counts as empty.
        .filter(|g| !g.trim().is_empty())
        .collect();
    if all.is_empty() {
        None
    } else {
        Some(chat::greeting_message(&ch.name, &all))
    }
}

/// Chats started before the card had alternate greetings (or by another
/// client) carry only one greeting. Add the card's other greetings as swipes of
/// the first message, so Left/Right can browse them. Only a first message
/// that really is one of the card's greetings is touched. Returns true when
/// something was added.
pub fn sync_greetings(
    state: &mut ChatState,
    ch: &Character,
    user_name: &str,
    persona: &str,
) -> bool {
    let mut cards: Vec<String> = Vec::new();
    if !ch.first_mes.trim().is_empty() {
        cards.push(ch.first_mes.clone());
    }
    cards.extend(ch.alternate_greetings.iter().cloned());
    let cards: Vec<String> = cards
        .iter()
        .map(|g| chat::tidy(&prompt::subst_card(g, user_name, persona, ch)))
        .filter(|g| !g.trim().is_empty())
        .collect();
    if cards.len() < 2 {
        return false;
    }
    let Some(first) = state.first_message_mut() else {
        return false;
    };
    if chat::is_user(first) || chat::is_system(first) || chat::is_generated(first) {
        return false;
    }
    // A branched chat (original conversation + summary) keeps its first messages as they are.
    if chat::branch_pos(first).is_some() {
        return false;
    }
    let have: Vec<String> = match first.get("swipes").and_then(|s| s.as_array()) {
        Some(a) if !a.is_empty() => a
            .iter()
            .filter_map(|t| t.as_str())
            .map(chat::tidy)
            .collect(),
        _ => vec![chat::tidy(chat::mes(first))],
    };
    if !have.iter().any(|t| cards.contains(t)) {
        return false;
    }
    let mut missing: Vec<String> = Vec::new();
    for c in cards {
        if !have.contains(&c) && !missing.contains(&c) {
            missing.push(c);
        }
    }
    if missing.is_empty() {
        return false;
    }
    chat::add_greeting_swipes(first, &missing);
    true
}

/// Put a newly written greeting into the chat: add a swipe to an existing
/// greeting message, or create the chat's first message when the card had no
/// greeting yet (the chat starts empty then).
pub(super) fn apply_new_greeting(state: &mut ChatState, name: &str, text: &str) {
    if let Some(m) = state.first_message_mut() {
        chat::add_greeting_swipes(m, std::slice::from_ref(&text.to_string()));
        let new_idx = m["swipes"].as_array().map(|a| a.len()).unwrap_or(1) - 1;
        chat::set_swipe(m, new_idx);
    } else {
        state.push_message(chat::greeting_message(name, &[text.to_string()]));
    }
}

impl App {
    /// Which card greeting message `idx` shows: only the very first chat
    /// message can be one. The text it shows is matched against the card's
    /// `first_mes` and alternate greetings (with names filled in, as they
    /// were when the chat was made), so it is right even when the swipes are
    /// not in card order. If nothing matches (the greeting was edited in this
    /// chat only), the swipe number is used, counting `first_mes` first.
    pub(super) fn greeting_slot_of(&self, idx: usize) -> Option<GreetingSlot> {
        if idx != 0 {
            return None;
        }
        let m = self.chat_session.chat.messages().first()?;
        if chat::is_user(m) || chat::is_system(m) || chat::is_generated(m) {
            return None;
        }
        let ch = &self.chat_session.character;
        let display = |raw: &str| {
            chat::tidy(&prompt::subst_card(
                raw,
                self.runtime.config.user_name(),
                self.runtime.config.persona_text(),
                ch,
            ))
        };
        // The greetings the chat was built from (see `make_greeting`): empty
        // and comment-only entries are left out, while keeping each alternate
        // greeting's index in the card's own list for writing it back.
        let mut cards: Vec<(GreetingSlot, String)> = Vec::new();
        if !ch.first_mes.trim().is_empty() {
            let text = display(&ch.first_mes);
            if !text.trim().is_empty() {
                cards.push((GreetingSlot::First, text));
            }
        }
        for (n, g) in ch.alternate_greetings.iter().enumerate() {
            let text = display(g);
            if !text.trim().is_empty() {
                cards.push((GreetingSlot::Alt(n), text));
            }
        }
        let shown = chat::tidy(chat::mes(m));
        if let Some((slot, _)) = cards.iter().find(|(_, text)| *text == shown) {
            return Some(*slot);
        }
        // The summary is not a greeting: never write it into the card.
        if chat::is_summary_branch(m) {
            return None;
        }
        let (cur, _) = chat::swipe_pos(m).unwrap_or((0, 1));
        cards.get(cur).map(|(slot, _)| *slot)
    }

    /// The card greeting the message being edited stands for.
    pub(super) fn editing_slot(&self) -> Option<GreetingSlot> {
        self.chat_session.editing.as_ref()?.slot
    }

    /// Human-readable name of a greeting slot, for status messages.
    pub(super) fn slot_name(&self, slot: GreetingSlot) -> String {
        match slot {
            GreetingSlot::First => "first message".to_string(),
            GreetingSlot::Alt(n) => format!("alternate greeting {}", n + 1),
            GreetingSlot::New => "new greeting".to_string(),
        }
    }

    /// Whether the extra "Card save" button applies right now.
    pub fn card_edit_available(&self) -> bool {
        self.editing_slot().is_some()
    }

    /// "Card save" / Ctrl+S: write the edited greeting into the character
    /// card for good (first message or the matching alternate greeting), then
    /// save it into this chat too, like a normal edit.
    pub(super) async fn commit_edit_to_card(&mut self) {
        let Some(slot) = self.editing_slot() else {
            self.set_status(
                format!(
                    "{} saves to the card only while editing the card's greeting (first message)",
                    self.chat_session
                        .keybinds
                        .label(crate::keybinds::Action::SaveCard)
                ),
                false,
            );
            return;
        };
        let new_text = chat::tidy(&self.chat_session.input.text);
        if new_text.trim().is_empty() && matches!(slot, GreetingSlot::First | GreetingSlot::New) {
            self.set_status(
                "the first message would be empty \u{2014} not saving it to the card",
                true,
            );
            return;
        }
        match self.write_greeting_to_card(slot, &new_text).await {
            Ok(()) => {
                self.commit_edit().await;
                let which = self.slot_name(slot);
                self.set_status(format!("saved to the character card ({})", which), false);
            }
            // Stay in the edit so nothing typed is lost.
            Err(e) => self.set_status(format!("{:#}", e), true),
        }
    }

    pub(super) async fn write_greeting_to_card(
        &mut self,
        slot: GreetingSlot,
        text: &str,
    ) -> anyhow::Result<()> {
        let avatar = self.chat_session.character.avatar.clone();
        // Read the card fresh: it may have been edited since the chat opened.
        let mut card = charstore::get_async(&self.runtime.services, &avatar).await?;
        // The chat shows {{char}} / {{user}} already replaced. Put them back
        // if the card text used them, so the card keeps working with any persona.
        let unsubst = |raw: &str| -> String {
            let lower = raw.to_lowercase();
            let mut out = text.to_string();
            let cname = self.chat_session.character.name.as_str();
            let uname = self.runtime.config.user_name();
            // Put back the placeholder style the card used.
            if !cname.is_empty() {
                if lower.contains("{{char}}") {
                    out = out.replace(cname, "{{char}}");
                } else if lower.contains("<bot>") {
                    out = out.replace(cname, "<BOT>");
                } else if lower.contains("<char>") {
                    out = out.replace(cname, "<CHAR>");
                }
            }
            if !uname.is_empty() {
                if lower.contains("{{user}}") {
                    out = out.replace(uname, "{{user}}");
                } else if lower.contains("<user>") {
                    out = out.replace(uname, "<USER>");
                }
            }
            out
        };
        match slot {
            GreetingSlot::First => {
                let raw = card.first_mes().to_string();
                let value = unsubst(&raw);
                card.set_first_mes(&value);
                charstore::write_card_async(&self.runtime.services, card).await?;
                self.chat_session.character.set_first_mes(value);
            }
            GreetingSlot::Alt(n) => {
                let mut arr = card.alternate_greetings().to_vec();
                if n >= arr.len() {
                    return Err(anyhow::anyhow!(
                        "that alternate greeting is no longer on the card"
                    ));
                }
                let raw = arr[n].clone();
                let value = unsubst(&raw);
                arr[n] = value.clone();
                card.set_alternate_greetings(arr);
                charstore::write_card_async(&self.runtime.services, card).await?;
                self.chat_session
                    .character
                    .replace_alternate_greeting(n, value);
            }
            GreetingSlot::New => {
                let mut arr = card.alternate_greetings().to_vec();
                arr.push(text.to_string());
                card.set_alternate_greetings(arr);
                charstore::write_card_async(&self.runtime.services, card).await?;
                self.chat_session.character.add_alternate_greeting(text);
            }
        }
        Ok(())
    }

    /// `/new-greeting`: open the modal to write a new alternate greeting.
    /// Nothing is added anywhere until *Save card* (Enter) writes it to the
    /// card and makes it the first message's current swipe; *Cancel* (Esc)
    /// throws the text away.
    pub(super) async fn new_greeting(&mut self) {
        if self.one_shot_blocks("adding greetings") {
            return;
        }
        if self.is_generating()
            || self.chat_session.editing.is_some()
            || self.ui.windows.greet_edit().is_some()
        {
            self.set_status("finish what you are doing first, then /new-greeting", false);
            return;
        }
        if let Some(first) = self.chat_session.chat.messages().first() {
            if chat::is_user(first)
                || chat::is_system(first)
                || chat::is_generated(first)
                || chat::branch_pos(first).is_some()
            {
                self.set_status(
                    "/new-greeting works on the chat's greeting, not on a reply or a summary",
                    false,
                );
                return;
            }
        }
        self.ui
            .windows
            .set_greet_edit(Some(crate::greetedit::GreetEdit::new(
                &self.chat_session.input,
            )));
    }

    /// The answer in the `/new-greeting` window. Save writes the greeting to
    /// the card and adds it to this chat as the first message's new current
    /// swipe; if the card cannot be written (or the text is empty) the
    /// window stays open with the reason on its bottom edge.
    pub(super) async fn greet_edit_action(&mut self, act: GreetEditAction) {
        match act {
            GreetEditAction::None => {}
            GreetEditAction::Cancel => {
                self.ui.windows.set_greet_edit(None);
                self.set_status("new greeting discarded", false);
            }
            GreetEditAction::Save => {
                let Some(mut e) = self.ui.windows.take_greet_edit() else {
                    return;
                };
                let text = chat::tidy(e.text());
                if text.trim().is_empty() {
                    e.edit.note = Some((
                        "the greeting would be empty \u{2014} write something first".into(),
                        true,
                    ));
                    self.ui.windows.set_greet_edit(Some(e));
                    return;
                }
                match self.write_greeting_to_card(GreetingSlot::New, &text).await {
                    Ok(()) => {
                        let name = self.chat_session.character.name.clone();
                        apply_new_greeting(&mut self.chat_session.chat, &name, &text);
                        self.save().await;
                        self.set_status(
                            format!(
                                "saved to the character card ({})",
                                self.slot_name(GreetingSlot::New)
                            ),
                            false,
                        );
                    }
                    Err(err) => {
                        e.edit.note = Some((format!("{:#}", err), true));
                        self.ui.windows.set_greet_edit(Some(e));
                    }
                }
            }
        }
    }

    /// `/del-greeting`: open the confirmation window. Nothing is deleted until
    /// the user answers Yes in it (see `greet_ask_action`).
    pub(super) async fn delete_greeting(&mut self) {
        if self.one_shot_blocks("greetings") {
            return;
        }
        if self.is_generating() || self.chat_session.editing.is_some() {
            self.set_status("finish what you are doing first, then /del-greeting", false);
            return;
        }
        let Some(first) = self.chat_session.chat.messages().first() else {
            self.set_status("this chat has no greeting", false);
            return;
        };
        if chat::is_user(first)
            || chat::is_system(first)
            || chat::is_generated(first)
            || chat::branch_pos(first).is_some()
        {
            self.set_status(
                "/del-greeting works on the chat's greeting, not on a reply or a summary",
                true,
            );
            return;
        }
        let total = chat::swipe_pos(first).map(|(_, t)| t).unwrap_or(1);
        if total < 2 {
            self.set_status(
                "this is the only greeting, so there is nothing to switch to: it stays",
                true,
            );
            return;
        }
        let what = match self.greeting_slot_of(0) {
            Some(slot) => self.slot_name(slot),
            None => "this greeting".to_string(),
        };
        self.ui.windows.set_greet_ask(Some(GreetAsk::new(what)));
    }

    /// The answer in the `/del-greeting` window. Yes deletes the greeting that
    /// is showing; if the card cannot be written the window stays open.
    pub(super) async fn greet_ask_action(&mut self, act: GreetAskAction) {
        match act {
            GreetAskAction::None => {}
            GreetAskAction::No => {
                self.ui.windows.set_greet_ask(None);
                self.set_status("greeting kept", false);
            }
            GreetAskAction::Yes => {
                let Some(mut a) = self.ui.windows.take_greet_ask() else {
                    return;
                };
                match self.delete_shown_greeting().await {
                    Ok(msg) => self.set_status(msg, false),
                    Err(e) => {
                        a.note = Some(format!("{:#}", e));
                        self.ui.windows.set_greet_ask(Some(a));
                    }
                }
            }
        }
    }

    /// Delete the greeting the first message shows: from the card (if it is
    /// there) first, then from the chat's swipes.
    async fn delete_shown_greeting(&mut self) -> anyhow::Result<String> {
        let cur = self
            .chat_session
            .chat
            .messages()
            .first()
            .and_then(chat::swipe_pos)
            .map(|(c, _)| c)
            .unwrap_or(0);
        let what = match self.greeting_slot_of(0) {
            Some(slot) => {
                self.remove_greeting_from_card(slot).await?;
                self.slot_name(slot)
            }
            None => "this greeting".to_string(),
        };
        let m = self
            .chat_session
            .chat
            .first_message_mut()
            .ok_or_else(|| anyhow::anyhow!("this chat has no greeting"))?;
        if let Some(a) = m.get_mut("swipes").and_then(|s| s.as_array_mut()) {
            if cur < a.len() {
                a.remove(cur);
            }
        }
        if let Some(a) = m.get_mut("swipe_info").and_then(|s| s.as_array_mut()) {
            if cur < a.len() {
                a.remove(cur);
            }
        }
        let left = m["swipes"].as_array().map(|a| a.len()).unwrap_or(0);
        chat::set_swipe(m, cur.min(left.saturating_sub(1)));
        self.save().await;
        Ok(format!("deleted {}", what))
    }

    /// Take a greeting out of the character card: `first_mes` is emptied, an
    /// alternate greeting is removed from the list. A `New` greeting is not on
    /// the card yet, so there is nothing to take out.
    async fn remove_greeting_from_card(&mut self, slot: GreetingSlot) -> anyhow::Result<()> {
        let avatar = self.chat_session.character.avatar.clone();
        let mut card = charstore::get_async(&self.runtime.services, &avatar).await?;
        match slot {
            GreetingSlot::First => {
                card.set_first_mes("");
                charstore::write_card_async(&self.runtime.services, card).await?;
                self.chat_session.character.set_first_mes("");
            }
            GreetingSlot::Alt(n) => {
                let mut arr = card.alternate_greetings().to_vec();
                if n >= arr.len() {
                    return Err(anyhow::anyhow!(
                        "that alternate greeting is no longer on the card"
                    ));
                }
                arr.remove(n);
                card.set_alternate_greetings(arr);
                charstore::write_card_async(&self.runtime.services, card).await?;
                if n < self.chat_session.character.alternate_greetings.len() {
                    self.chat_session.character.remove_alternate_greeting(n);
                }
            }
            GreetingSlot::New => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(first: &str, alts: &[&str]) -> Character {
        Character {
            name: "Al".into(),
            first_mes: first.into(),
            alternate_greetings: alts.iter().map(|s| s.to_string()).collect(),
            ..Character::default()
        }
    }

    #[test]
    fn a_comment_is_not_part_of_a_greeting() {
        let ch = card("Hello. // a note", &["Alt /* another */ there"]);
        let msg = make_greeting(&ch, "U", "").unwrap();
        let text = chat::mes(&msg).to_string();
        assert!(text.contains("Hello."));
        assert!(!text.contains("a note"));
        let swipes = msg.get("swipes").and_then(|s| s.as_array()).unwrap();
        let all: String = swipes
            .iter()
            .filter_map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!all.contains("another"));

        // merged: a_comment_only_greeting_is_no_greeting

        assert!(make_greeting(&card("// note only", &[]), "U", "").is_none());
    }

    #[test]
    fn a_new_greeting_creates_the_first_message_when_the_chat_is_empty() {
        let mut st = ChatState::new_empty("Al.png", "Al", "Al01");
        assert!(st.messages().is_empty());
        apply_new_greeting(&mut st, "Al", "Hello from nowhere.");
        assert_eq!(st.messages().len(), 1);
        let m = &st.messages()[0];
        assert_eq!(chat::mes(m), "Hello from nowhere.");
        assert_eq!(m["name"], "Al");
        assert_eq!(m["swipes"], serde_json::json!(["Hello from nowhere."]));
        assert_eq!(m["swipe_id"], 0);
    }

    #[test]
    fn a_new_greeting_becomes_the_current_swipe_of_an_existing_greeting() {
        let mut st = ChatState::new_empty("Al.png", "Al", "Al01");
        st.push_message(chat::greeting_message("Al", &["First.".to_string()]));
        apply_new_greeting(&mut st, "Al", "Second.");
        let m = &st.messages()[0];
        assert_eq!(st.messages().len(), 1);
        assert_eq!(chat::mes(m), "Second.");
        assert_eq!(m["swipes"], serde_json::json!(["First.", "Second."]));
        assert_eq!(m["swipe_id"], 1);
    }

    #[tokio::test]
    async fn slash_new_greeting_opens_when_the_chat_has_no_greeting_yet() {
        let chat = ChatState::new_empty("Al.png", "Al", "Al01");
        let mut app = App::for_test(serde_json::json!({}), card("", &[]), chat);
        app.new_greeting().await;
        assert!(app.ui.windows.greet_edit().is_some());
    }

    #[test]
    fn sync_greetings_leaves_a_generated_first_message_alone() {
        let ch = card("Hi", &["Alt."]);
        let mut st = ChatState::new_empty("Al.png", "Al", "Al01");
        // First message is a generated reply that happens to match a greeting.
        st.push_message(chat::assistant_message("Al", "Hi", "m", "t", "t"));
        assert!(!sync_greetings(&mut st, &ch, "U", ""));
        assert_eq!(st.messages().len(), 1);
        assert_eq!(
            st.messages()[0]["swipes"].as_array().map(|a| a.len()),
            Some(1)
        );
    }

    #[test]
    fn greeting_slot_matches_the_chat_swipes_when_the_card_has_empty_greetings() {
        // A comment-only alternate greeting is not in the chat's swipes; an
        // edited alternate greeting must still map to its card slot.
        let ch = card("Hi", &["// a note", "Second."]);
        let mut st = ChatState::new_empty("Al.png", "Al", "Al01");
        st.push_message(make_greeting(&ch, "U", "").unwrap());
        let m = st.message_mut(0).unwrap();
        assert_eq!(chat::mes(m), "Hi");
        chat::set_swipe(m, 1);
        chat::set_text(m, "Second, edited in chat.");
        let a = App::for_test(serde_json::json!({}), ch, st);
        assert_eq!(a.greeting_slot_of(0), Some(GreetingSlot::Alt(1)));

        // A comment-only first message is skipped the same way.
        let ch = card("// note only", &["Only alternate."]);
        let mut st = ChatState::new_empty("Al.png", "Al", "Al01");
        st.push_message(make_greeting(&ch, "U", "").unwrap());
        chat::set_text(st.message_mut(0).unwrap(), "Only alternate, edited.");
        let a = App::for_test(serde_json::json!({}), ch, st);
        assert_eq!(a.greeting_slot_of(0), Some(GreetingSlot::Alt(0)));
    }
}
