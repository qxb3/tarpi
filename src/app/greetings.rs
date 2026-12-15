//! The character card's greetings: building a chat's first message, keeping
//! its swipes in step with the card, and writing an edited greeting back to the
//! card.

use super::*;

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
    messages: &mut [chat::Message],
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
    let Some(first) = messages.first_mut() else {
        return false;
    };
    if chat::is_user(first) || chat::is_system(first) {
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
    }

    #[test]
    fn a_comment_only_greeting_is_no_greeting() {
        assert!(make_greeting(&card("// note only", &[]), "U", "").is_none());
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
        let m = self.chat.messages.first()?;
        if chat::is_user(m) || chat::is_system(m) || chat::is_generated(m) {
            return None;
        }
        let ch = &self.character;
        let mut cards: Vec<(GreetingSlot, String)> = Vec::new();
        if !ch.first_mes.trim().is_empty() {
            cards.push((GreetingSlot::First, ch.first_mes.clone()));
        }
        for (n, g) in ch.alternate_greetings.iter().enumerate() {
            cards.push((GreetingSlot::Alt(n), g.clone()));
        }
        let shown = chat::tidy(chat::mes(m));
        let by_text = cards.iter().find(|(_, raw)| {
            let text = chat::tidy(&prompt::subst_card(raw, self.config.user_name(), self.config.persona_text(), ch));
            !text.trim().is_empty() && text == shown
        });
        if let Some((slot, _)) = by_text {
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
        self.editing.as_ref()?.slot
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
                "Ctrl+S saves to the card only while editing the card's greeting (first message)",
                false,
            );
            return;
        };
        let new_text = chat::tidy(&self.input.text);
        if new_text.trim().is_empty() && matches!(slot, GreetingSlot::First | GreetingSlot::New) {
            self.set_status("the first message would be empty \u{2014} not saving it to the card", true);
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

    pub(super) async fn write_greeting_to_card(&mut self, slot: GreetingSlot, text: &str) -> anyhow::Result<()> {
        let avatar = self.character.avatar.clone();
        // Read the card fresh: it may have been edited since the chat opened.
        let full = charstore::get_async(&self.services, &avatar).await?;
        let data = full.get("data").cloned().unwrap_or(Value::Null);
        // The chat shows {{char}} / {{user}} already replaced. Put them back
        // if the card text used them, so the card keeps working with any persona.
        let unsubst = |raw: &str| -> String {
            let lower = raw.to_lowercase();
            let mut out = text.to_string();
            let cname = self.character.name.as_str();
            let uname = self.config.user_name();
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
                let raw = {
                    let d = jstr(&data, "first_mes");
                    if d.trim().is_empty() { jstr(&full, "first_mes") } else { d }
                };
                let value = unsubst(&raw);
                charstore::set_field_async(&self.services, &avatar, "first_mes", &Value::String(value.clone())).await?;
                self.character.first_mes = value;
            }
            GreetingSlot::Alt(n) => {
                let mut arr: Vec<Value> = data
                    .get("alternate_greetings")
                    .or_else(|| full.get("alternate_greetings"))
                    .and_then(|a| a.as_array())
                    .cloned()
                    .unwrap_or_default();
                // `n` counts non-empty greetings only; find it in the raw list.
                let pos = arr
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.as_str().map(|t| !t.trim().is_empty()).unwrap_or(false))
                    .nth(n)
                    .map(|(i, _)| i)
                    .ok_or_else(|| anyhow::anyhow!("that alternate greeting is no longer on the card"))?;
                let raw = arr[pos].as_str().unwrap_or("").to_string();
                let value = unsubst(&raw);
                arr[pos] = Value::String(value.clone());
                charstore::set_field_async(&self.services, &avatar, "alternate_greetings", &Value::Array(arr)).await?;
                if let Some(slot) = self.character.alternate_greetings.get_mut(n) {
                    *slot = value;
                }
            }
            GreetingSlot::New => {
                let mut arr: Vec<Value> = data
                    .get("alternate_greetings")
                    .or_else(|| full.get("alternate_greetings"))
                    .and_then(|a| a.as_array())
                    .cloned()
                    .unwrap_or_default();
                arr.push(Value::String(text.to_string()));
                charstore::set_field_async(&self.services, &avatar, "alternate_greetings", &Value::Array(arr)).await?;
                self.character.alternate_greetings.push(text.to_string());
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
        if self.is_generating() || self.editing.is_some() || self.windows.greet_edit().is_some() {
            self.set_status("finish what you are doing first, then /new-greeting", false);
            return;
        }
        let Some(first) = self.chat.messages.first() else {
            self.set_status("this chat has no greeting to add to", false);
            return;
        };
        if chat::is_user(first)
            || chat::is_system(first)
            || chat::is_generated(first)
            || chat::branch_pos(first).is_some()
        {
            self.set_status("/new-greeting works on the chat's greeting, not on a reply or a summary", false);
            return;
        }
        self.windows.set_greet_edit(Some(crate::greetedit::GreetEdit::new(&self.input)));
    }

    /// The answer in the `/new-greeting` window. Save writes the greeting to
    /// the card and adds it to this chat as the first message's new current
    /// swipe; if the card cannot be written (or the text is empty) the
    /// window stays open with the reason on its bottom edge.
    pub(super) async fn greet_edit_action(&mut self, act: GreetEditAction) {
        match act {
            GreetEditAction::None => {}
            GreetEditAction::Cancel => {
                self.windows.set_greet_edit(None);
                self.set_status("new greeting discarded", false);
            }
            GreetEditAction::Save => {
                let Some(mut e) = self.windows.take_greet_edit() else {
                    return;
                };
                let text = chat::tidy(e.text());
                if text.trim().is_empty() {
                    e.edit.note =
                        Some(("the greeting would be empty \u{2014} write something first".into(), true));
                    self.windows.set_greet_edit(Some(e));
                    return;
                }
                match self.write_greeting_to_card(GreetingSlot::New, &text).await {
                    Ok(()) => {
                        if let Some(m) = self.chat.messages.first_mut() {
                            chat::add_greeting_swipes(m, &[text.clone()]);
                            let new_idx =
                                m["swipes"].as_array().map(|a| a.len()).unwrap_or(1) - 1;
                            chat::set_swipe(m, new_idx);
                        }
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
                        self.windows.set_greet_edit(Some(e));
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
        if self.is_generating() || self.editing.is_some() {
            self.set_status("finish what you are doing first, then /del-greeting", false);
            return;
        }
        let Some(first) = self.chat.messages.first() else {
            self.set_status("this chat has no greeting", false);
            return;
        };
        if chat::is_user(first)
            || chat::is_system(first)
            || chat::is_generated(first)
            || chat::branch_pos(first).is_some()
        {
            self.set_status("/del-greeting works on the chat's greeting, not on a reply or a summary", true);
            return;
        }
        let total = chat::swipe_pos(first).map(|(_, t)| t).unwrap_or(1);
        if total < 2 {
            self.set_status("this is the only greeting, so there is nothing to switch to: it stays", true);
            return;
        }
        let what = match self.greeting_slot_of(0) {
            Some(slot) => self.slot_name(slot),
            None => "this greeting".to_string(),
        };
        self.windows.set_greet_ask(Some(GreetAsk::new(what)));
    }

    /// The answer in the `/del-greeting` window. Yes deletes the greeting that
    /// is showing; if the card cannot be written the window stays open.
    pub(super) async fn greet_ask_action(&mut self, act: GreetAskAction) {
        match act {
            GreetAskAction::None => {}
            GreetAskAction::No => {
                self.windows.set_greet_ask(None);
                self.set_status("greeting kept", false);
            }
            GreetAskAction::Yes => {
                let Some(mut a) = self.windows.take_greet_ask() else {
                    return;
                };
                match self.delete_shown_greeting().await {
                    Ok(msg) => self.set_status(msg, false),
                    Err(e) => {
                        a.note = Some(format!("{:#}", e));
                        self.windows.set_greet_ask(Some(a));
                    }
                }
            }
        }
    }

    /// Delete the greeting the first message shows: from the card (if it is
    /// there) first, then from the chat's swipes.
    async fn delete_shown_greeting(&mut self) -> anyhow::Result<String> {
        let cur = self
            .chat
            .messages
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
            .chat
            .messages
            .first_mut()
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
        let avatar = self.character.avatar.clone();
        match slot {
            GreetingSlot::First => {
                charstore::set_field_async(&self.services, &avatar, "first_mes", &Value::String(String::new())).await?;
                self.character.first_mes = String::new();
            }
            GreetingSlot::Alt(n) => {
                let full = charstore::get_async(&self.services, &avatar).await?;
                let data = full.get("data").cloned().unwrap_or(Value::Null);
                let mut arr: Vec<Value> = data
                    .get("alternate_greetings")
                    .or_else(|| full.get("alternate_greetings"))
                    .and_then(|a| a.as_array())
                    .cloned()
                    .unwrap_or_default();
                let pos = arr
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| g.as_str().map(|t| !t.trim().is_empty()).unwrap_or(false))
                    .nth(n)
                    .map(|(i, _)| i)
                    .ok_or_else(|| anyhow::anyhow!("that alternate greeting is no longer on the card"))?;
                arr.remove(pos);
                charstore::set_field_async(&self.services, &avatar, "alternate_greetings", &Value::Array(arr)).await?;
                if n < self.character.alternate_greetings.len() {
                    self.character.alternate_greetings.remove(n);
                }
            }
            GreetingSlot::New => {}
        }
        Ok(())
    }
}
