use super::*;

impl Controller {
    // One writer per controller. Coalesce changes while it runs; never publish stale snapshots out of order.
    pub(super) fn persist(&mut self) -> bool {
        if self.history_unread.is_some() {
            return false;
        }
        if self.history_writer.is_some() {
            self.history_pending = true;
            return true;
        }
        let path = version::history_path();
        let items = self.history.clone();
        match std::thread::Builder::new()
            .name("library-write".into())
            .spawn(move || clips::save_history_to(&items, &path))
        {
            Ok(worker) => {
                self.history_writer = Some(worker);
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn poll_history(&mut self, wait: bool) {
        while self
            .history_writer
            .as_ref()
            .is_some_and(|w| wait || w.is_finished())
        {
            let saved = self.history_writer.take().unwrap().join().unwrap_or(false);
            if std::mem::take(&mut self.history_pending) {
                if self.persist() {
                    continue;
                }
            } else if saved {
                let was_dirty = self.history_dirty;
                self.mark_history_saved();
                if was_dirty {
                    log::info!("clip history saved after retry");
                }
                break;
            }
            let was_dirty = self.history_dirty;
            self.mark_history_save_failed("Library changes not saved. Retrying automatically.");
            if !was_dirty {
                self.show_or_defer_info("Library history not saved", "Retrying automatically");
            }
        }
    }

    pub fn has_unsaved_history(&self) -> bool {
        self.history_dirty
    }

    pub(super) fn mark_history_changed(&mut self) {
        self.history_revision += 1;
    }

    pub(super) fn mark_history_saved(&mut self) {
        self.history_revision += 1;
        self.history_dirty = false;
        self.history_recovered = false;
        self.history_save_error = None;
        self.last_history_retry = None;
    }

    pub(super) fn mark_history_save_failed(&mut self, msg: impl Into<String>) {
        self.history_revision += 1;
        self.history_dirty = true;
        self.history_save_error = Some(msg.into());
        self.last_history_retry = Some(Instant::now());
    }

    /// Retry persisting in-memory clip history to disk after an earlier write failure.
    pub fn retry_save_history(&mut self) -> bool {
        if !self.history_dirty {
            return true;
        }
        self.last_history_retry = Some(Instant::now());
        if !self.persist() {
            return false;
        }
        self.poll_history(true);
        !self.history_dirty
    }

    pub(super) fn warn_history_save_failure(&mut self, toast_id: Option<u64>) {
        if let Some(t) = self.toast.as_mut() {
            if toast_id.is_some() && Some(t.id) == toast_id && t.mode == ToastMode::Saved {
                t.subtitle = "Saved file · history write failed (retrying)".to_string();
                t.expires_at = Some(Instant::now() + Duration::from_secs(4));
                self.toast_dirty = true;
                return;
            }
            let same_clip_ack =
                toast_id.is_some() && Some(t.id) == toast_id && t.mode == ToastMode::ClipAck;
            if !same_clip_ack
                && matches!(
                    t.mode,
                    ToastMode::Ask
                        | ToastMode::Pending
                        | ToastMode::Saving
                        | ToastMode::ClipAck
                        | ToastMode::Failed
                        | ToastMode::Info
                )
            {
                return;
            }
        }
        self.show_info(
            "History didn't save",
            "Clip file saved, but history couldn't be updated. Retrying…",
        );
    }

    #[cfg(test)]
    pub(super) fn record_history(&mut self, status: &str, path: &str) -> bool {
        let m = self.moment.take();
        self.record_history_for(m, status, path)
    }

    pub(super) fn record_history_for(
        &mut self,
        m: Option<Moment>,
        status: &str,
        path: &str,
    ) -> bool {
        let game = m.as_ref().and_then(|x| x.game.clone()).unwrap_or_default();
        let entry = HistoryEntry {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            sound: m
                .as_ref()
                .map(|x| x.sound.clone())
                .unwrap_or_else(|| "laughter".to_string()),
            source: m.as_ref().map(|x| x.source.clone()).unwrap_or_default(),
            game,
            score: (m.as_ref().map(|x| x.peak).unwrap_or(0.0) * 100.0).round() / 100.0,
            auto: m.as_ref().map(|x| x.auto).unwrap_or(false),
            length: m.as_ref().map(|x| x.length).unwrap_or(0),
            status: status.to_string(),
            file: path.to_string(),
            why: m.as_ref().map(|x| x.why.clone()).unwrap_or_default(),
            favorite: false,
            file_id: None,
            cleanup: if status == "saved" {
                clips::CleanupStamp::new(path, Local::now().timestamp())
            } else {
                None
            },
            title: String::new(),
            runtime_id: 0,
        };
        self.append_history(entry)
    }

    pub(crate) fn apply_folder_history(&mut self, update: crate::core::library_folder::Update) {
        let crate::core::library_folder::Update { mut entries, .. } = update;
        for entry in &mut entries {
            if entry.runtime_id == 0 {
                entry.runtime_id = self.next_history_id;
                self.next_history_id += 1;
            }
        }
        self.history = entries;
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
        } else {
            self.mark_history_save_failed("Couldn't save folder changes. Retrying automatically.");
        }
    }

    pub(super) fn append_history(&mut self, mut entry: HistoryEntry) -> bool {
        entry.file_id = crate::core::library_folder::file_id(Path::new(&entry.file));
        self.history
            .retain(|e| !e.is_imported() || !same_clip_path(&e.file, &entry.file));
        entry.runtime_id = self.next_history_id;
        self.next_history_id += 1;
        self.history.push(entry);
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            true
        } else {
            self.mark_history_save_failed(
                "Couldn't update clip history. Will retry automatically.",
            );
            false
        }
    }

    /// Add a picture saved from a clip to the Library.
    pub fn register_frame(&mut self, file: &Path, game: String) -> bool {
        self.append_history(HistoryEntry {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            game,
            file: file.to_string_lossy().into_owned(),
            sound: "screenshot".into(),
            source: "Saved frame".into(),
            status: "saved".into(),
            title: String::new(),
            score: 0.0,
            auto: false,
            length: 0,
            why: String::new(),
            favorite: false,
            cleanup: None,
            file_id: None,
            runtime_id: 0,
        })
    }

    pub fn register_edit(&mut self, mut entry: HistoryEntry) -> bool {
        entry.file_id = crate::core::library_folder::file_id(Path::new(&entry.file));
        self.history
            .retain(|e| !e.is_imported() || !same_clip_path(&e.file, &entry.file));
        entry.runtime_id = self.next_history_id;
        entry.time = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        entry.status = "saved".into();
        if !entry.title.is_empty() && !entry.is_edited() {
            entry.title = format!(
                "{} (edit)",
                entry.title.chars().take(113).collect::<String>()
            );
        }
        entry.cleanup = None;
        entry.source = "Edited copy".into();
        entry.auto = false;
        entry.favorite = false;
        self.next_history_id += 1;
        self.history.push(entry);
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            true
        } else {
            self.mark_history_save_failed(
                "Edited clip saved, but clip history couldn't be updated. Retrying automatically.",
            );
            false
        }
    }

    /// The Library entry an edit may take over. None when it's gone or another entry uses the same file.
    pub fn replaceable_clip(&self, id: u64) -> Option<HistoryEntry> {
        let entry = self
            .history
            .iter()
            .find(|e| e.runtime_id == id && e.is_kept() && !e.file.is_empty())?;
        let shared = self
            .history
            .iter()
            .any(|e| e.runtime_id != id && same_clip_path(&e.file, &entry.file));
        (!shared).then(|| entry.clone())
    }

    /// Point the original's Library entry at its edited version. It keeps its place, title and heart.
    pub fn register_replacement(
        &mut self,
        original: HistoryEntry,
        edited: &HistoryEntry,
        file: &Path,
    ) -> (HistoryEntry, bool) {
        let id = original.runtime_id;
        let path = file.to_string_lossy().into_owned();
        let file_id = crate::core::library_folder::file_id(file);
        // A folder check during the swap may have listed the edited file as a new import.
        self.history.retain(|e| {
            e.runtime_id == id
                || !e.is_imported()
                || !(same_clip_path(&e.file, &path)
                    || same_clip_path(&e.file, &edited.file)
                    || (file_id.is_some() && e.file_id == file_id))
        });
        self.thumb_cache.invalidate(&original.file);
        self.wav_cache.invalidate(&original.file);
        let pos = self
            .history
            .iter()
            .position(|e| e.runtime_id == id)
            .unwrap_or_else(|| {
                let at = self
                    .history
                    .iter()
                    .position(|e| e.time > original.time)
                    .unwrap_or(self.history.len());
                self.history.insert(at, original);
                at
            });
        let entry = &mut self.history[pos];
        if entry.is_imported() && entry.title.is_empty() {
            entry.title = entry.display_title();
        }
        entry.file = path;
        entry.file_id = file_id;
        entry.length = edited.length;
        entry.status = "saved".into();
        // Edited clips are never cleaned up automatically.
        entry.source = "Edited copy".into();
        entry.cleanup = None;
        let entry = entry.clone();
        self.storage_cache.invalidate();
        let saved = self.persist();
        if saved {
            self.mark_history_changed();
        } else {
            self.mark_history_save_failed(
                "Original replaced, but clip history couldn't be updated. Retrying automatically.",
            );
        }
        (entry, saved)
    }

    pub fn assign_game(&mut self, ids: &[u64], name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.chars().count() > 120 || name.chars().any(char::is_control) {
            return Err("Use a game name of up to 120 characters.".into());
        }
        let ids: std::collections::HashSet<_> = ids.iter().copied().collect();
        let previous: Vec<_> = self
            .history
            .iter()
            .enumerate()
            .filter(|(_, e)| ids.contains(&e.runtime_id))
            .map(|(i, e)| (i, e.game.clone()))
            .collect();
        if ids.is_empty() || previous.len() != ids.len() {
            return Err("Your selection changed. Please select the clips again.".into());
        }
        for (i, _) in &previous {
            self.history[*i].game = name.to_owned();
        }
        if !self.persist() {
            for (i, old) in previous {
                self.history[i].game = old;
            }
            return Err("Couldn't save the game assignment.".into());
        }
        self.mark_history_changed();
        Ok(())
    }

    pub fn rename_clip(&mut self, id: u64, title: &str) -> Result<(), String> {
        let title = title.trim();
        if title.chars().count() > 120 || title.chars().any(char::is_control) {
            return Err("Use a single line of up to 120 characters.".into());
        }
        let entry = self
            .history
            .iter_mut()
            .find(|e| e.runtime_id == id)
            .ok_or("This clip is no longer in the Library.")?;
        let previous = std::mem::replace(&mut entry.title, title.to_owned());
        if !self.persist() {
            self.history
                .iter_mut()
                .find(|e| e.runtime_id == id)
                .unwrap()
                .title = previous;
            return Err("Could not save the new title.".into());
        }
        self.mark_history_changed();
        Ok(())
    }

    pub fn toggle_favorite(&mut self, runtime_id: u64) -> Result<bool, String> {
        let Some(pos) = self
            .history
            .iter()
            .position(|e| e.runtime_id == runtime_id && e.is_kept())
        else {
            return Err("This clip is no longer in the library.".into());
        };
        let previous = self.history[pos].clone();
        let updated = &mut self.history;
        let favorite = !updated[pos].favorite;
        updated[pos].favorite = favorite;
        if !favorite {
            if let Some(stamp) = &mut updated[pos].cleanup {
                stamp.recorded = Local::now().timestamp();
            }
        }
        // Removing a heart must not immediately evict the clip the user wants to manage.
        if !self.persist() {
            self.history[pos] = previous;
            return Err("Couldn't save favorites. Check the app data folder.".into());
        }
        self.mark_history_changed();
        Ok(favorite)
    }

    /// Clips "Delete unsaved clips" may recycle. Favorites, edited copies, the clip
    /// that's playing and any file a protected entry also uses always stay.
    pub fn unsaved_clip_files(&self, ids: &[u64]) -> Vec<(u64, String)> {
        let protected: Vec<&str> = self
            .history
            .iter()
            .filter(|e| {
                (e.favorite
                    || e.is_manual_recording()
                    || e.is_edited()
                    || e.is_screenshot()
                    || e.is_imported())
                    && !e.file.is_empty()
            })
            .map(|e| e.file.as_str())
            .collect();
        let ids: HashSet<u64> = ids.iter().copied().collect();
        self.history
            .iter()
            .filter(|e| {
                ids.contains(&e.runtime_id)
                    && e.is_kept()
                    && !e.favorite
                    && !e.is_edited()
                    && !e.is_screenshot()
                    && !e.is_manual_recording()
                    && !e.is_imported()
                    && Some(e.runtime_id) != self.playing_clip
                    && (e.file.is_empty() || !protected.iter().any(|p| same_clip_path(p, &e.file)))
            })
            .map(|e| (e.runtime_id, e.file.clone()))
            .collect()
    }

    /// Files the user chose to delete. Favorites need their own confirmation, and a
    /// file another favorite also uses always stays.
    pub fn chosen_clip_files(
        &self,
        ids: &[u64],
        confirmed_favorites: &[u64],
    ) -> Vec<(u64, String)> {
        ids.iter()
            .filter_map(|id| self.history.iter().find(|e| e.runtime_id == *id))
            .filter(|e| {
                (!e.favorite || confirmed_favorites.contains(&e.runtime_id))
                    && (e.file.is_empty()
                        || !self.history.iter().any(|o| {
                            o.runtime_id != e.runtime_id
                                && o.favorite
                                && same_clip_path(&o.file, &e.file)
                        }))
            })
            .map(|e| (e.runtime_id, e.file.clone()))
            .collect()
    }

    /// Drop Library entries whose files `recycle_clip_files` already handled.
    pub fn finish_unsaved_cleanup(&mut self, removed: &[u64]) -> bool {
        let removed: HashSet<u64> = removed.iter().copied().collect();
        let before = self.history.len();
        for entry in self
            .history
            .iter()
            .filter(|e| removed.contains(&e.runtime_id))
        {
            self.thumb_cache.invalidate(&entry.file);
        }
        self.history.retain(|e| !removed.contains(&e.runtime_id));
        if self.history.len() == before {
            return true;
        }
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            true
        } else {
            self.mark_history_save_failed(
                "Clips moved to the Recycle Bin, but clip history couldn't be saved. Retrying automatically.",
            );
            false
        }
    }

    /// Move a single clip file to the Windows Recycle Bin (if present) and remove it from history.
    /// Fails safely with both the file and history intact if the file cannot be recycled.
    pub fn delete_clip(&mut self, runtime_id: u64) -> Result<bool, String> {
        self.delete_clip_with(runtime_id, winutil::move_to_recycle_bin)
    }

    pub(super) fn delete_clip_with(
        &mut self,
        runtime_id: u64,
        recycle: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<bool, String> {
        self.recycle_entry(runtime_id, false, recycle)
    }

    pub(super) fn recycle_entry(
        &mut self,
        runtime_id: u64,
        confirmed_favorite: bool,
        recycle: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<bool, String> {
        let Some(pos) = self.history.iter().position(|e| e.runtime_id == runtime_id) else {
            return Ok(false);
        };
        let entry = self.history[pos].clone();
        if (entry.favorite && !confirmed_favorite)
            || (!entry.file.is_empty()
                && self.history.iter().any(|e| {
                    e.runtime_id != runtime_id && e.favorite && same_clip_path(&e.file, &entry.file)
                }))
        {
            return Err("Remove this clip from Favorites before deleting it.".into());
        }
        let deleted_file = recycle_clip_file(&entry.file, recycle)?;
        self.thumb_cache.invalidate(&entry.file);
        self.history.remove(pos);
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            Ok(deleted_file)
        } else {
            let msg = if deleted_file {
                "Clip file was moved to the Recycle Bin, but clip history couldn't be saved. Retrying automatically."
            } else {
                "Clip was removed, but clip history couldn't be saved. Retrying automatically."
            };
            self.mark_history_save_failed(msg);
            Err(msg.to_string())
        }
    }
}
