//! `/import`: the background download and what happens when it is done
//! (the duplicate question, and the lorebook question that may follow).

use super::*;

impl App {
    /// `/import <card>`: add a character card (file, chub.ai / pygmalion.chat
    /// link, direct link or JSON text) to the characters folder. It runs in
    /// the background, so the chat stays usable while a download is going.
    /// The card lands in the data folder, which under `tarpi connect` is the
    /// copy that the running sync uploads, so the other devices get it too.
    pub(super) async fn start_import(&mut self, arg: String) {
        if self.import_job.is_some() {
            self.set_status("an import is already running", false);
            return;
        }
        let job = tokio::spawn(async move {
            let ready = crate::import::prepare(&arg).await?;
            Ok::<_, anyhow::Error>(ready)
        });
        self.status = None;
        self.import_job = Some((job, Instant::now()));
    }

    /// Pick up the result of `/import` once it is done (called on every tick).
    pub(super) fn collect_import(&mut self) {
        if !self.import_job.as_ref().is_some_and(|(j, _)| j.is_finished()) {
            return;
        }
        let Some((job, _)) = self.import_job.take() else {
            return;
        };
        match job.now_or_never() {
            Some(Ok(Ok(ready))) => self.import_ready(ready),
            Some(Ok(Err(e))) => {
                // One row: the message may have line breaks (a download that failed several ways).
                let msg = format!("{:#}", e).split_whitespace().collect::<Vec<_>>().join(" ");
                self.set_status(format!("import failed: {}", msg), true);
            }
            Some(Err(_)) => self.set_status("import failed (stopped)", true),
            None => {}
        }
    }

    /// The card is read: a name that is already taken is asked about first
    /// (and a *Yes* saves it as `Name-1`, `Name-2`, ...); any other card is
    /// saved at once.
    fn import_ready(&mut self, ready: crate::import::Ready) {
        let base = charstore::stem_for(&ready.name, &ready.file_name);
        if !charstore::stem_taken(&base) && !charstore::name_taken(&ready.name) {
            self.import_saved(ready);
            return;
        }
        let (new_name, stem) = charstore::duplicate_name(&ready.name, &ready.file_name);
        let character = if ready.name.trim().is_empty() {
            base.clone()
        } else {
            ready.name.trim().to_string()
        };
        let avatar = format!("{}.png", stem);
        let lorebook = card_lorebook(&ready, &avatar);
        self.import_pending.push(ImportAsk::new(
            character.clone(),
            new_name.clone(),
            lorebook,
            ready,
        ));
        self.promote_import_ask();
        self.set_status(
            format!(
                "\"{}\" is already in your characters \u{2014} import it as \"{}\" ({})?",
                character, new_name, avatar
            ),
            false,
        );
    }

    /// Save a card that raised no question, then do what follows an import.
    fn import_saved(&mut self, ready: crate::import::Ready) {
        match crate::import::save(&ready) {
            Ok(saved) => {
                report_import(&self.services, &saved);
                self.imported(saved);
            }
            Err(e) => {
                let msg = format!("{:#}", e).split_whitespace().collect::<Vec<_>>().join(" ");
                self.set_status(format!("import failed: {}", msg), true);
            }
        }
    }

    /// What happens after a card was written: if it carries a lorebook not
    /// copied yet, ask whether to copy it into `/lore` and link it.
    fn imported(&mut self, saved: charstore::Saved) {
        let name = if saved.name.is_empty() {
            saved.avatar.clone()
        } else {
            saved.name.clone()
        };
        let ask = charstore::get(&saved.avatar)
            .and_then(|card| crate::lorestore::from_card(&card, &saved.avatar, &saved.avatar))
            .ok()
            // Not again when this card's book is already among the user's
            // lorebooks. A copy remembers its character, so a book of the same
            // name from another character does not count (only older copies,
            // with no character, go by name).
            .filter(|imp| {
                !crate::lorestore::list()
                    .0
                    .iter()
                    .any(|b| b.is_copy_of(&saved.avatar, &imp.book.name))
            })
            .map(|imp| {
                LoreAsk::new(
                    saved.avatar.clone(),
                    name.clone(),
                    imp.book.name.clone(),
                    imp.book.entries.len(),
                )
            });
        let asking = ask.is_some();
        if let Some(a) = ask {
            self.lore_pending.push(a);
            self.promote_lore_ask();
        }
        // A card imported again may carry a changed lorebook while the
        // copy made earlier is still the one in use: say so.
        let outdated = !asking && !crate::lorestore::outdated_copies(&saved.avatar).is_empty();
        self.set_status(
            format!(
                "imported \"{}\" ({}) \u{2014} {}",
                name,
                saved.avatar,
                if asking {
                    "it has a lorebook"
                } else if outdated {
                    "its lorebook copy in /lore is out of date (the card's book changed)"
                } else {
                    "switch to it with /chars"
                }
            ),
            false,
        );
    }

    /// Is a window open that the import or lorebook question must not cover?
    pub(super) fn other_window_open(&self) -> bool {
        self.show_help
            || self.prompt_view.is_some()
            || self.image_modal.is_some()
            || self.card_modal.is_some()
            || self.pos_edit.is_some()
            || self.picker.is_some()
            || self.import_ask.is_some()
            || self.lore_ask.is_some()
            || self.greet_ask.is_some()
            || self.greet_edit.is_some()
    }

    /// Show the next waiting duplicate question when nothing else is open.
    pub(super) fn promote_import_ask(&mut self) {
        if self.import_ask.is_none() && !self.import_pending.is_empty() && !self.other_window_open()
        {
            self.import_ask = Some(self.import_pending.remove(0));
        }
    }

    /// Show the next waiting lorebook question when nothing else is open.
    pub(super) fn promote_lore_ask(&mut self) {
        if self.lore_ask.is_none() && !self.lore_pending.is_empty() && !self.other_window_open() {
            self.lore_ask = Some(self.lore_pending.remove(0));
        }
    }

    /// The answer to the duplicate question: *Import* writes the card under
    /// its numbered name and copies its lorebook (linked to it), *Cancel*
    /// leaves the card out completely.
    pub(super) fn import_ask_action(&mut self, act: ImportAskAction) {
        match act {
            ImportAskAction::None => {}
            ImportAskAction::Cancel => {
                if let Some(a) = self.import_ask.take() {
                    self.set_status(
                        format!("\"{}\" was not imported", a.character),
                        false,
                    );
                }
                self.promote_import_ask();
            }
            ImportAskAction::Import => {
                let Some(a) = self.import_ask.take() else {
                    return;
                };
                let saved = match crate::import::save(&a.ready) {
                    Ok(s) => s,
                    Err(e) => {
                        let mut a = a;
                        a.note = Some(format!("could not import: {:#}", e));
                        self.import_ask = Some(a);
                        return;
                    }
                };
                report_import(&self.services, &saved);
                let mut msg = format!(
                    "imported duplicate \"{}\" as \"{}\" ({})",
                    a.character, a.new_name, saved.avatar
                );
                let mut err = false;
                if a.lorebook.is_some() {
                    let result = charstore::get(&saved.avatar)
                        .and_then(|card| crate::lorestore::from_card(&card, &saved.avatar, &saved.avatar))
                        .map(|mut imp| {
                            imp.book
                                .characters
                                .push(saved.avatar.trim_end_matches(".png").to_string());
                            imp
                        })
                        .and_then(crate::lorestore::add);
                    match result {
                        Ok(b) => msg.push_str(&format!(
                            " \u{2014} lorebook '{}' ({}) copied and linked",
                            b.name,
                            plural(b.entries.len(), "entry", "entries")
                        )),
                        Err(e) => {
                            err = true;
                            msg.push_str(&format!(
                                " \u{2014} could not copy its lorebook: {:#}",
                                e
                            ));
                        }
                    }
                }
                self.set_status(msg, err);
                self.promote_import_ask();
            }
        }
    }

    /// The answer to the lorebook question: *Yes* copies the card's lorebook
    /// into `/lore` and puts the character in its *On for* list, *No* leaves
    /// it (it can still be copied later with `c` in `/lore`).
    pub(super) fn lore_ask_action(&mut self, act: LoreAskAction) {
        match act {
            LoreAskAction::None => {}
            LoreAskAction::No => {
                if let Some(a) = self.lore_ask.take() {
                    self.set_status(
                        format!(
                            "lorebook of {} not copied \u{2014} /lore, then c, copies it later",
                            a.character
                        ),
                        false,
                    );
                }
                self.promote_lore_ask();
            }
            LoreAskAction::Yes => {
                let Some(a) = self.lore_ask.as_ref() else {
                    return;
                };
                let (avatar, character) = (a.avatar.clone(), a.character.clone());
                let result = charstore::get(&avatar)
                    .and_then(|card| crate::lorestore::from_card(&card, &avatar, &avatar))
                    .map(|mut imp| {
                        imp.book.characters.push(avatar.trim_end_matches(".png").to_string());
                        imp
                    })
                    .and_then(crate::lorestore::add);
                match result {
                    Ok(b) => {
                        self.lore_ask = None;
                        self.set_status(
                            format!(
                                "lorebook '{}' ({} entries) copied and linked to {}",
                                b.name,
                                b.entries.len(),
                                character
                            ),
                            false,
                        );
                        self.promote_lore_ask();
                    }
                    Err(e) => {
                        if let Some(a) = self.lore_ask.as_mut() {
                            a.note = Some(format!("could not copy: {:#}", e));
                        }
                    }
                }
            }
        }
    }
}

/// Tell `tarpi connect`, if it is running, that a card was added.
fn report_import(services: &crate::services::Services, saved: &charstore::Saved) {
    let name = if saved.name.is_empty() {
        saved.avatar.clone()
    } else {
        saved.name.clone()
    };
    services.report(format!("imported character {} ({})", name, saved.avatar));
}

/// The lorebook in the waiting card, under the name it will get (`Name-1`
/// when that name is taken): its entries.
fn card_lorebook(ready: &crate::import::Ready, avatar: &str) -> Option<(String, usize)> {
    let card = charstore::raw_card(&ready.bytes)
        .ok()
        .map(|raw| charstore::normalize(&raw))?;
    let imp = crate::lorestore::from_card(&card, avatar, avatar).ok()?;
    Some((
        crate::lorestore::next_name(&imp.book.name),
        imp.book.entries.len(),
    ))
}

/// `1 entry`, `2 entries`.
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}
