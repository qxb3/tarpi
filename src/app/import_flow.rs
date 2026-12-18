//! `/import`: the background download and what happens when it is done
//! (the duplicate question, and the lorebook question that may follow).

use super::charstore;
use super::App;
use super::ImportAsk;
use super::ImportAskAction;
use super::LoreAsk;
use super::LoreAskAction;

impl App {
    /// `/import <card>`: add a character card (file, chub.ai / pygmalion.chat
    /// link, direct link or JSON text) to the characters folder. It runs in
    /// the background, so the chat stays usable while a download is going.
    /// The card lands in the data folder, which under `tarpi connect` is the
    /// copy that the running sync uploads, so the other devices get it too.
    pub(super) async fn start_import(&mut self, arg: String) {
        if self.runtime.jobs.is_importing() {
            self.set_status("an import is already running", false);
            return;
        }
        self.ui.status = None;
        self.runtime.jobs.begin_import();
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            // No loop attached (tests): fetch inline as before.
            let res = crate::import::prepare(&arg).await;
            self.apply_import_prepared(match res {
                Ok(ready) => Ok(ready),
                Err(e) => Err(format!("{:#}", e)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")),
            })
            .await;
            return;
        };
        // Session-owned fetch job (not a bare spawn): it reports over
        // the inbox, and a panicked fetch still clears the running
        // flag because the report goes through `catch_unwind`.
        self.runtime.session.spawn(async move {
            use futures_util::FutureExt;
            let res = std::panic::AssertUnwindSafe(crate::import::prepare(&arg))
                .catch_unwind()
                .await;
            let out = match res {
                Ok(Ok(ready)) => Ok(ready),
                Ok(Err(e)) => Err(format!("{:#}", e)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")),
                Err(_) => Err("stopped".to_string()),
            };
            let _ = inbox
                .send(crate::services::UiMsg::ImportPrepared(out))
                .await;
        });
    }

    /// Apply a finished `/import` fetch (`UiMsg::ImportPrepared`):
    /// cards go through the duplicate-check plan as before, lorebooks
    /// and presets import on their store workers.
    pub(crate) async fn apply_import_prepared(
        &mut self,
        res: Result<crate::import::Prepared, String>,
    ) {
        self.runtime.jobs.end_import();
        match res {
            Ok(crate::import::Prepared::Card(ready)) => self.dispatch_import_plan(ready),
            Ok(crate::import::Prepared::Lorebook(lore)) => {
                self.dispatch_lorebook_import(lore.text, lore.stem)
            }
            Ok(crate::import::Prepared::Preset(preset)) => {
                self.dispatch_preset_import(preset.bytes, preset.stem).await
            }
            Err(msg) => self.set_status(format!("import failed: {}", msg), true),
        }
    }

    /// A standalone lorebook: parse + save on the lore store worker
    /// (name de-duplication reads the whole lorebooks folder, so it
    /// belongs on that serialized thread), status via the inbox.
    fn dispatch_lorebook_import(&mut self, text: String, stem: String) {
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            match lorebook_import_now(&text, &stem) {
                Ok(msg) => self.set_status(msg, false),
                Err(e) => self.set_status(e, true),
            }
            return;
        };
        self.set_status("importing lorebook\u{2026}", false);
        let services = self.runtime.services.clone();
        self.runtime.session.spawn(async move {
            // lorebook_import_now's Result is the run's own Result
            // shape (Ok = status line, Err = error text).
            let out = services
                .store_worker("lore")
                .run(move || {
                    lorebook_import_now(&text, &stem).map_err(crate::store::StorageError::from)
                })
                .await
                .map_err(|e| e.to_string());
            let _ = inbox
                .send(crate::services::UiMsg::LorebookImported(out))
                .await;
        });
    }

    /// Apply a finished standalone-lorebook import.
    pub(crate) fn apply_lorebook_imported(&mut self, res: Result<String, String>) {
        match res {
            Ok(msg) => self.set_status(msg, false),
            Err(e) => self.set_status(e, true),
        }
    }

    /// The card is read: hand it to the charstore worker, where the
    /// duplicate-name check and (when the name is free) the save run as
    /// one serialized unit — no other charstore operation can slip a
    /// card in between the check and the write. The result returns as
    /// `UiMsg::ImportPlanned` and is applied by
    /// [`App::apply_import_planned`].
    fn dispatch_import_plan(&mut self, ready: crate::import::Ready) {
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            // No loop attached (tests): plan inline as before.
            let plan = crate::import::plan(ready);
            self.apply_import_planned(plan);
            return;
        };
        let services = self.runtime.services.clone();
        self.runtime.session.spawn(async move {
            let plan = services
                .charstore
                .run(move || Ok(crate::import::plan(ready)))
                .await
                .unwrap_or_else(|e| crate::import::Planned::Failed(e.to_string()));
            let _ = inbox
                .send(crate::services::UiMsg::ImportPlanned(plan))
                .await;
        });
    }

    /// Apply a finished import plan (see [`crate::import::Planned`]).
    pub(crate) fn apply_import_planned(&mut self, plan: crate::import::Planned) {
        use crate::import::Planned;
        match plan {
            Planned::Saved {
                saved,
                lore,
                outdated,
            } => {
                report_import(&self.runtime.services, &saved);
                self.imported_with(&saved, lore, outdated);
            }
            Planned::Ask {
                ready,
                character,
                new_name,
                lorebook,
            } => {
                // The numbered avatar the duplicate would get, for the
                // status wording (the save re-derives it on confirm).
                let stem = charstore::stem_for(&new_name, &ready.file_name);
                let avatar = format!("{stem}.png");
                self.ui.windows.push_import_ask(ImportAsk::new(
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
            Planned::Failed(msg) => {
                self.set_status(format!("import failed: {}", msg), true);
            }
        }
    }

    /// What happens after a card was written: if it carries a lorebook not
    /// copied yet, ask whether to copy it into `/lore` and link it. The
    /// lorebook probing already happened on the charstore worker; this
    /// only builds the ask and the status line.
    fn imported_with(
        &mut self,
        saved: &charstore::Saved,
        lore: Option<(String, usize)>,
        outdated: bool,
    ) {
        let name = if saved.name.is_empty() {
            saved.avatar.clone()
        } else {
            saved.name.clone()
        };
        let ask = lore.map(|(book_name, entries)| {
            LoreAsk::new(saved.avatar.clone(), name.clone(), book_name, entries)
        });
        let asking = ask.is_some();
        if let Some(a) = ask {
            self.ui.windows.push_lore_ask(a);
            self.promote_lore_ask();
        }
        // A card imported again may carry a changed lorebook while the
        // copy made earlier is still the one in use: say so.
        let outdated = !asking && outdated;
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
        self.ui.windows.any_open()
    }

    /// Show the next waiting duplicate question when nothing else is open.
    pub(super) fn promote_import_ask(&mut self) {
        if self.ui.windows.import_ask().is_none()
            && self.ui.windows.has_pending_import()
            && !self.other_window_open()
        {
            let next = self.ui.windows.first_pending_import();
            self.ui.windows.set_import_ask(next);
        }
    }

    /// Show the next waiting lorebook question when nothing else is open.
    pub(super) fn promote_lore_ask(&mut self) {
        if self.ui.windows.lore_ask().is_none()
            && self.ui.windows.has_pending_lore()
            && !self.other_window_open()
        {
            let next = self.ui.windows.first_pending_lore();
            self.ui.windows.set_lore_ask(next);
        }
    }

    /// The answer to the duplicate question: *Import* writes the card under
    /// its numbered name and copies its lorebook (linked to it), *Cancel*
    /// leaves the card out completely.
    pub(super) fn import_ask_action(&mut self, act: ImportAskAction) {
        match act {
            ImportAskAction::None => {}
            ImportAskAction::Cancel => {
                if let Some(a) = self.ui.windows.take_import_ask() {
                    self.set_status(format!("\"{}\" was not imported", a.character), false);
                }
                self.promote_import_ask();
            }
            ImportAskAction::Import => {
                let Some(a) = self.ui.windows.take_import_ask() else {
                    return;
                };
                let Some(inbox) = self.runtime.inbox_tx.clone() else {
                    self.ui.windows.set_import_ask(Some(a));
                    self.set_status("import failed: no UI inbox", true);
                    return;
                };
                // Save (which re-checks the duplicate name) and the
                // lorebook copy run on the charstore worker as one
                // serialized unit; the outcome returns as
                // `UiMsg::ImportAskDone`.
                let services = self.runtime.services.clone();
                self.runtime.session.spawn(async move {
                    let character = a.character.clone();
                    let new_name = a.new_name.clone();
                    let lorebook = a.lorebook.clone();
                    let has_lorebook = lorebook.is_some();
                    let ready = a.ready;
                    let outcome = services
                        .charstore
                        .run(move || -> Result<crate::import::AskOutcome, crate::store::StorageError> {
                            match crate::import::save(&ready) {
                                Err(e) => Ok(crate::import::AskOutcome::Failed {
                                    ready,
                                    character,
                                    new_name,
                                    lorebook,
                                    note: format!("could not import: {:#}", e),
                                }),
                                Ok(saved) => {
                                    let mut msg = format!(
                                        "imported duplicate \"{}\" as \"{}\" ({})",
                                        character, new_name, saved.avatar
                                    );
                                    let mut err = false;
                                    if has_lorebook {
                                        let result = charstore::get(&saved.avatar)
                                            .and_then(|card| {
                                                crate::lorestore::from_card(
                                                    &card,
                                                    &saved.avatar,
                                                    &saved.avatar,
                                                )
                                            })
                                            .map(|mut imp| {
                                                imp.book.characters.push(
                                                    saved
                                                        .avatar
                                                        .trim_end_matches(".png")
                                                        .to_string(),
                                                );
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
                                    Ok(crate::import::AskOutcome::Done { msg, err })
                                }
                            }
                        })
                        .await
                        .unwrap_or_else(|e| crate::import::AskOutcome::Done {
                            msg: format!("import failed: {e}"),
                            err: true,
                        });
                    let _ = inbox
                        .send(crate::services::UiMsg::ImportAskDone(outcome))
                        .await;
                });
            }
        }
    }

    /// Apply a finished confirmed-duplicate import (see
    /// [`crate::import::AskOutcome`]): on failure the ask reopens with
    /// the error on its edge, exactly as the inline save used to.
    pub(crate) fn apply_import_ask_done(&mut self, outcome: crate::import::AskOutcome) {
        use crate::import::AskOutcome;
        match outcome {
            AskOutcome::Done { msg, err } => {
                self.set_status(msg, err);
                self.promote_import_ask();
            }
            AskOutcome::Failed {
                ready,
                character,
                new_name,
                lorebook,
                note,
            } => {
                let mut ask = ImportAsk::new(character, new_name, lorebook, ready);
                ask.note = Some(note);
                self.ui.windows.set_import_ask(Some(ask));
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
                if let Some(a) = self.ui.windows.take_lore_ask() {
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
                let Some(a) = self.ui.windows.take_lore_ask() else {
                    return;
                };
                let Some(inbox) = self.runtime.inbox_tx.clone() else {
                    // No loop attached (tests): put the ask back rather
                    // than doing the read+write inline here.
                    let mut a = a;
                    a.note = Some("could not copy: no UI inbox".to_string());
                    self.ui.windows.set_lore_ask(Some(a));
                    return;
                };
                // The card read/decode and the lorebook write run on
                // the charstore worker; the loop keeps drawing (and
                // the ask window is gone meanwhile — a failure puts
                // it back with its note, see `apply_lore_copy_done`).
                let services = self.runtime.services.clone();
                let avatar = a.avatar.clone();
                let character = a.character.clone();
                let book = a.book.clone();
                let entries = a.entries;
                self.set_status("copying lorebook\u{2026}", false);
                // Fallback copies for the worker-died path (the closure
                // moves the originals).
                let avatar_fb = avatar.clone();
                let character_fb = character.clone();
                let book_fb = book.clone();
                self.runtime.session.spawn(async move {
                    let outcome = services
                        .charstore
                        .run(move || -> Result<crate::loreask::LoreCopyOutcome, crate::store::StorageError> {
                            let result = charstore::get(&avatar)
                                .and_then(|card| {
                                    crate::lorestore::from_card(&card, &avatar, &avatar)
                                })
                                .map(|mut imp| {
                                    imp.book.characters.push(
                                        avatar.trim_end_matches(".png").to_string(),
                                    );
                                    imp
                                })
                                .and_then(crate::lorestore::add);
                            Ok(match result {
                                Ok(b) => crate::loreask::LoreCopyOutcome::Copied {
                                    avatar,
                                    character,
                                    book: b.name,
                                    entries: b.entries.len(),
                                },
                                Err(e) => crate::loreask::LoreCopyOutcome::Failed {
                                    avatar,
                                    character,
                                    book,
                                    entries,
                                    note: format!("could not copy: {:#}", e),
                                },
                            })
                        })
                        .await
                        .unwrap_or_else(|e| crate::loreask::LoreCopyOutcome::Failed {
                            avatar: avatar_fb,
                            character: character_fb,
                            book: book_fb,
                            entries,
                            note: format!("could not copy: {e}"),
                        });
                    let _ = inbox
                        .send(crate::services::UiMsg::LoreCopyDone(outcome))
                        .await;
                });
            }
        }
    }
    /// Apply a finished lorebook copy (see `LoreCopyOutcome`).
    pub(crate) fn apply_lore_copy_done(&mut self, outcome: crate::loreask::LoreCopyOutcome) {
        use crate::loreask::LoreCopyOutcome;
        match outcome {
            LoreCopyOutcome::Copied {
                avatar,
                character,
                book,
                entries,
            } => {
                // Only clear the ask if it is still this one (a queued
                // ask may have been promoted while the copy ran).
                if self
                    .ui
                    .windows
                    .lore_ask()
                    .is_some_and(|a| a.avatar == avatar)
                {
                    self.ui.windows.set_lore_ask(None);
                }
                self.set_status(
                    format!(
                        "lorebook '{}' ({} entries) copied and linked to {}",
                        book, entries, character
                    ),
                    false,
                );
                self.promote_lore_ask();
            }
            LoreCopyOutcome::Failed {
                avatar,
                character,
                book,
                entries,
                note,
            } => {
                if self.ui.windows.lore_ask().is_none() {
                    let mut ask = crate::loreask::LoreAsk::new(avatar, character, book, entries);
                    ask.note = Some(note);
                    self.ui.windows.set_lore_ask(Some(ask));
                } else {
                    self.set_status(note, true);
                }
            }
        }
    }
}

/// Parse + save a standalone lorebook, returning the status line.
/// Runs on the lore store worker (or inline when no loop is attached).
fn lorebook_import_now(text: &str, stem: &str) -> Result<String, String> {
    let imp =
        crate::lorestore::parse_import(text.as_bytes(), stem).map_err(|e| format!("{e:#}"))?;
    let n = imp.book.entries.len();
    let notes = imp.notes.clone();
    let book = crate::lorestore::add(imp).map_err(|e| format!("{e:#}"))?;
    let mut msg = format!("lorebook '{}' imported ({} entries)", book.name, n);
    if !notes.is_empty() {
        msg.push_str(&format!(
            " (not supported, simplified: {})",
            notes.join("; ")
        ));
    }
    Ok(msg)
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

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}
