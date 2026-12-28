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
        let root = self.runtime.services.root();
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            match lorebook_import_now(&root, &text, &stem) {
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
                    lorebook_import_now(&root, &text, &stem)
                        .map_err(crate::store::StorageError::from)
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
        let root = self.runtime.services.root();
        let Some(inbox) = self.runtime.inbox_tx.clone() else {
            // No loop attached (tests): plan inline as before.
            let plan = plan_import_in(&root, ready);
            self.apply_import_planned(plan);
            return;
        };
        let services = self.runtime.services.clone();
        self.runtime.session.spawn(async move {
            let plan = services
                .charstore
                .run(move || Ok(plan_import_in(&root, ready)))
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
                let root = self.runtime.services.root();
                self.runtime.session.spawn(async move {
                    let character = a.character.clone();
                    let new_name = a.new_name.clone();
                    let lorebook = a.lorebook.clone();
                    let has_lorebook = lorebook.is_some();
                    let ready = a.ready;
                    let outcome = services
                        .charstore
                        .run(move || -> Result<crate::import::AskOutcome, crate::store::StorageError> {
                            match charstore::save_in(
                                &root,
                                &ready.bytes,
                                &ready.file_name,
                                None,
                                false,
                            ) {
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
                                        let result = charstore::get_in(&root, &saved.avatar)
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
                                            .and_then(|imp| add_lorebook_in(&root, imp));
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
                // A newer duplicate question may have been promoted while this
                // save ran: queue the failed one instead of covering it.
                if self.ui.windows.import_ask().is_some() {
                    self.ui.windows.push_import_ask(ask);
                } else {
                    self.ui.windows.set_import_ask(Some(ask));
                }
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
                let root = self.runtime.services.root();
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
                            let result = charstore::get_in(&root, &avatar)
                                .and_then(|card| {
                                    crate::lorestore::from_card(&card, &avatar, &avatar)
                                })
                                .map(|mut imp| {
                                    imp.book.characters.push(
                                        avatar.trim_end_matches(".png").to_string(),
                                    );
                                    imp
                                })
                                .and_then(|imp| add_lorebook_in(&root, imp));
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
fn lorebook_import_now(
    root: &crate::config::StorageRoot,
    text: &str,
    stem: &str,
) -> Result<String, String> {
    let imp =
        crate::lorestore::parse_import(text.as_bytes(), stem).map_err(|e| format!("{e:#}"))?;
    let n = imp.book.entries.len();
    let notes = imp.notes.clone();
    let book = add_lorebook_in(root, imp).map_err(|e| format!("{e:#}"))?;
    let mut msg = format!("lorebook '{}' imported ({} entries)", book.name, n);
    if !notes.is_empty() {
        msg.push_str(&format!(
            " (not supported, simplified: {})",
            notes.join("; ")
        ));
    }
    Ok(msg)
}

/// The next free name for a new book among `books` (same numbering rule as
/// `lorestore::next_name`, but against the services root's lorebooks folder).
fn unique_book_name(books: &[crate::lorestore::Book], name: &str) -> String {
    let taken = |n: &str| books.iter().any(|b| b.name.trim().eq_ignore_ascii_case(n));
    let base = name.trim();
    if !taken(base) {
        return name.to_string();
    }
    (1..)
        .map(|n| format!("{}-{}", base, n))
        .find(|n| !taken(n))
        .unwrap_or_else(|| name.to_string())
}

/// Save an imported book into the services root's lorebooks folder, with its
/// name de-duplicated there (the root-aware counterpart of `lorestore::add`).
fn add_lorebook_in(
    root: &crate::config::StorageRoot,
    mut imp: crate::lorestore::Imported,
) -> anyhow::Result<crate::lorestore::Book> {
    let dir = root
        .lorebooks_dir()
        .ok_or_else(|| anyhow::anyhow!("no config directory on this system"))?;
    let books = crate::lorestore::list_in(&dir).0;
    imp.book.name = unique_book_name(&books, &imp.book.name);
    let mut book = imp.book;
    book.id = String::new();
    let store =
        crate::store::Store::<crate::lorestore::Book>::new(dir, "json", crate::store::IdRule::Path);
    book.id = store.unique_random(&crate::store::slug(&book.name, "lorebook", 40));
    store.save(&book)?;
    Ok(book)
}

/// Name + entry count of a card's lorebook as it will be copied into `root`.
fn lorebook_of_in(
    root: &crate::config::StorageRoot,
    ready: &crate::import::Ready,
    avatar: &str,
) -> Option<(String, usize)> {
    let card = charstore::card_from_bytes(&ready.bytes).ok()?;
    let imp = crate::lorestore::from_card(&card, avatar, avatar).ok()?;
    let dir = root.lorebooks_dir()?;
    let books = crate::lorestore::list_in(&dir).0;
    Some((
        unique_book_name(&books, &imp.book.name),
        imp.book.entries.len(),
    ))
}

/// After a card save: its uncopied lorebook (if any) and whether an older
/// copy in `root` went out of date.
fn lore_after_save_in(
    root: &crate::config::StorageRoot,
    saved: &charstore::Saved,
) -> (Option<(String, usize)>, bool) {
    let card = charstore::get_in(root, &saved.avatar).ok();
    let books = root
        .lorebooks_dir()
        .map(|d| crate::lorestore::list_in(&d).0)
        .unwrap_or_default();
    let ask = card
        .as_ref()
        .and_then(|card| crate::lorestore::from_card(card, &saved.avatar, &saved.avatar).ok())
        .filter(|imp| {
            !books
                .iter()
                .any(|b| b.is_copy_of(&saved.avatar, &imp.book.name))
        })
        .map(|imp| (imp.book.name.clone(), imp.book.entries.len()));
    let outdated = card.as_ref().is_some_and(|card| {
        books.iter().any(|b| {
            !b.source.is_empty() && b.is_copy_of(&saved.avatar, "") && b.card_book_changed(card)
        })
    });
    (ask, outdated)
}

/// Root-aware counterpart of `import::plan`: check the duplicate name and
/// save on the services root (no global config folder).
fn plan_import_in(
    root: &crate::config::StorageRoot,
    ready: crate::import::Ready,
) -> crate::import::Planned {
    use crate::import::Planned;
    let base = charstore::stem_for(&ready.name, &ready.file_name);
    let stem_taken = root.characters_dir().is_some_and(|d| {
        d.join(format!("{}.png", base)).is_file() || d.join(format!("{}.json", base)).is_file()
    });
    if !stem_taken && !charstore::name_taken_in(root, &ready.name) {
        return match charstore::save_in(root, &ready.bytes, &ready.file_name, None, false) {
            Ok(saved) => {
                let (lore, outdated) = lore_after_save_in(root, &saved);
                Planned::Saved {
                    saved,
                    lore,
                    outdated,
                }
            }
            Err(e) => Planned::Failed(
                format!("{e:#}")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
        };
    }
    let (new_name, stem) = charstore::duplicate_name_in(root, &ready.name, &ready.file_name);
    let avatar = format!("{stem}.png");
    let lorebook = lorebook_of_in(root, &ready, &avatar);
    let character = if ready.name.trim().is_empty() {
        base
    } else {
        ready.name.trim().to_string()
    };
    Planned::Ask {
        ready,
        character,
        new_name,
        lorebook,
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

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Character;
    use crate::chat::ChatState;
    use serde_json::json;

    fn app_with_root(dir: &std::path::Path) -> (App, crate::config::StorageRoot) {
        let root = crate::config::StorageRoot::for_root(dir.to_path_buf());
        let app = App::for_test(
            json!({}),
            Character::default(),
            ChatState::new_empty("Tarpi.png", "Tarpi", "Tarpi01"),
        );
        app.runtime.services.set_root(root.clone());
        (app, root)
    }

    #[tokio::test]
    async fn lorebook_import_writes_into_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-lore-import-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, root) = app_with_root(&dir);
        let text = json!({
            "name": "MyLore",
            "entries": {
                "0": { "key": ["dragon"], "content": "A dragon lives here." }
            }
        })
        .to_string();
        app.apply_import_prepared(Ok(crate::import::Prepared::Lorebook(
            crate::import::LoreReady {
                text,
                stem: "MyLore".into(),
            },
        )))
        .await;
        let ldir = root.lorebooks_dir().unwrap();
        let books = crate::lorestore::list_in(&ldir).0;
        assert_eq!(books.len(), 1, "saved in the services root");
        assert_eq!(books[0].name, "MyLore");
        let status = app.ui.status.as_ref().unwrap();
        assert!(
            !status.1 && status.0.contains("lorebook 'MyLore' imported"),
            "{status:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn card_import_plans_and_saves_in_the_services_root() {
        let dir = std::env::temp_dir().join(format!(
            "tarpi-card-import-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut app, root) = app_with_root(&dir);
        let card = json!({
            "spec": "chara_card_v2",
            "spec_version": "2.0",
            "data": {
                "name": "TestChar",
                "description": "A test.",
                "personality": "",
                "scenario": "",
                "first_mes": "Hello.",
                "mes_example": "",
                "alternate_greetings": [],
                "system_prompt": "",
                "post_history_instructions": "",
                "creator_notes": "",
                "tags": [],
                "creator": "",
                "character_version": "",
                "extensions": {}
            }
        })
        .to_string();
        let ready = crate::import::Ready {
            bytes: card.into_bytes(),
            file_name: "test.json".into(),
            name: "TestChar".into(),
        };
        app.apply_import_prepared(Ok(crate::import::Prepared::Card(ready)))
            .await;
        assert!(charstore::get_in(&root, "TestChar.png").is_ok());
        let status = app.ui.status.as_ref().unwrap();
        assert!(
            !status.1 && status.0.contains("imported \"TestChar\""),
            "{status:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
