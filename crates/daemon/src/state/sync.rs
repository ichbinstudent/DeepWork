use deepwork_core::model::{
    AppMode, BlockConfig, CustomList, ExitCooldownAction, LockKind, PomodoroOverride,
    is_custom_list_id, is_password_hash, normalize_app_rule,
};
use deepwork_core::protocol::ErrorCode;
use deepwork_core::sync::{
    SharedBlock, SharedRun, SharedSession, SyncChange, SyncConfigs, SyncState,
};

use super::config_io::is_valid_import_id;
use super::sessions::{Start, locked_first};
use super::{Daemon, R, refuse, upcoming};

const BAD_CHANGE: &str = "The other computer sent something that isn't possible";

/// Whether an allow-only rule is about a program of this system.
fn is_from_here(rule: &str) -> bool {
    let is_linux = ["/", "flatpak:", "snap:"]
        .iter()
        .any(|p| rule.starts_with(p));
    is_linux == cfg!(target_os = "linux")
}

/// What other computers may know, and what they may change: no more than the user could
/// on this one, with the same waits.
impl Daemon {
    /// Leaves out the configs if the one who asks has those with the tag `known`.
    pub(super) fn sync_state(&self, known: Option<&str>, now: f64) -> SyncState {
        let config_tag = format!("{}-{}", self.run_id, self.config_version);
        let configs = || SyncConfigs {
            blocks: self
                .p
                .blocks
                .iter()
                .map(|b| {
                    let mut config = BlockConfig::clone(&b.config);
                    config.one_off_sessions.retain(|s| s[1] > now);
                    let password_hash = b.password_hash.clone();
                    (
                        b.id.clone(),
                        SharedBlock {
                            config,
                            password_hash,
                        },
                    )
                })
                .collect(),
            custom_lists: self.p.custom_lists.clone(),
            settings: self.p.settings.clone(),
        };
        let runs = self.p.blocks.iter().filter_map(|b| {
            let is_on = b.session_active(now) && !b.in_undo_grace(now);
            let has_schedule = b.config.schedule_enabled && !b.config.schedule.is_empty();
            let run = SharedRun {
                session: is_on.then_some(SharedSession {
                    start: b.rt.session_start,
                    until: b.rt.session_until,
                    pomodoro: b.rt.pomodoro_override,
                }),
                paused_until: if has_schedule {
                    upcoming(b.schedule_suppressed_until(), now)
                } else {
                    0.0
                },
            };
            (run != SharedRun::default()).then(|| (b.id.clone(), run))
        });
        SyncState {
            store_id: self.p.store_id.clone(),
            configs: (known != Some(&config_tag)).then(configs),
            config_tag,
            runs: runs.collect(),
        }
    }

    pub(super) fn sync_apply(&mut self, change: SyncChange, now: f64) -> R<()> {
        match change {
            SyncChange::PutBlock { id, block } => self.sync_block(&id, *block, now),
            SyncChange::DeleteBlock { id } if self.find_block(&id).is_err() => Ok(()),
            SyncChange::DeleteBlock { id } => self.delete(&id, now),
            SyncChange::PutList { list } => self.sync_list(list, now),
            SyncChange::DeleteList { id } if !self.has_list(&id) => Ok(()),
            SyncChange::DeleteList { id } => self.delete_custom_list(&id, now),
            SyncChange::Settings { settings } => self.set_settings(settings, now),
            SyncChange::Session { id, session } => self.sync_session(&id, session, now),
            SyncChange::PauseSchedule { id, until } => self.sync_pause(&id, until, now),
        }
    }

    fn has_list(&self, id: &str) -> bool {
        self.p.custom_lists.iter().any(|list| list.id == id)
    }

    fn sync_list(&mut self, list: CustomList, now: f64) -> R<()> {
        if !is_custom_list_id(&list.id) {
            return Err(BAD_CHANGE.into());
        }
        if self.has_list(&list.id) {
            return self.update_custom_list(&list.id.clone(), list, false, now);
        }
        self.create_custom_list(list).map(drop)
    }

    fn sync_block(&mut self, id: &str, block: SharedBlock, now: f64) -> R<()> {
        let SharedBlock {
            config,
            password_hash,
        } = block;
        let hash = Some(password_hash).filter(|hash| !hash.is_empty());
        if !is_valid_import_id(id) || hash.as_deref().is_some_and(|hash| !is_password_hash(hash)) {
            return Err(BAD_CHANGE.into());
        }
        let hash = hash.filter(|_| config.lock == LockKind::Password);
        let config = self.for_this_computer(config)?;
        match self.find_block(id) {
            Ok(b) => {
                let hash = hash.filter(|hash| *hash != b.password_hash);
                self.update(id, config, hash, now)
            }
            Err(_) => self.create_as(id.into(), config, hash, now),
        }
    }

    /// Leaves out what this computer doesn't have, or can't block. The other ones keep
    /// it.
    fn for_this_computer(&self, mut config: BlockConfig) -> R<BlockConfig> {
        let had_apps = !config.apps.is_empty();
        let mode = config.app_mode;
        config.apps.retain(|rule| match mode {
            AppMode::Allow => is_from_here(rule),
            _ => self.caps.apps && normalize_app_rule(rule, mode).is_ok(),
        });
        if mode == AppMode::Allow && had_apps && config.apps.is_empty() {
            let message = format!("None of its allowed apps are for {}", self.caps.os);
            return refuse(ErrorCode::Unsupported, message);
        }
        if !self.caps.window_titles {
            config.window_titles.clear();
        }
        Ok(config)
    }

    fn sync_session(&mut self, id: &str, session: Option<SharedSession>, now: f64) -> R<()> {
        let b = self.find_block(id)?;
        let running_until = upcoming(b.rt.session_until, now);
        let session = session.unwrap_or_default();
        if !session.start.is_finite() || !session.until.is_finite() {
            return Err(BAD_CHANGE.into());
        }
        let until = upcoming(session.until, now);
        if until < running_until {
            self.check_not_frozen(now)?;
            let b = self.find_block(id)?;
            if b.session_locked(now, &self.boot_id) {
                return locked_first(b);
            }
            self.require_exit_cooldown(id, ExitCooldownAction::Stop, "Stopping", now)?;
            if until == 0.0 {
                return self.end_session(id, now);
            }
            self.block_mut(id)?.rt.session_until = until;
        }
        if until == 0.0 {
            return Ok(());
        }
        let rt = &self.find_block(id)?.rt;
        let is_new = |rhythm: &_| rt.session_until <= now || rt.pomodoro_override != Some(*rhythm);
        let pomodoro = session.pomodoro.map(PomodoroOverride::sanitized);
        let start = Start {
            since: session.start.clamp(0.0, now),
            until,
            pomodoro: pomodoro.filter(is_new),
            // The other computer gave the time for that already.
            can_undo: false,
        };
        self.start_session(id, start, now)
    }

    fn sync_pause(&mut self, id: &str, until: f64, now: f64) -> R<()> {
        if !until.is_finite() {
            return Err(BAD_CHANGE.into());
        }
        let off_until = self.find_block(id)?.schedule_suppressed_until();
        if until <= now {
            return self.resume_schedule(id);
        }
        if until > off_until {
            return self.pause_schedule(id, until, now);
        }
        // On again sooner than before.
        let rt = &mut self.block_mut(id)?.rt;
        (rt.schedule_paused_until, rt.skip_until) = (until, 0.0);
        self.schedule_override_changed(id);
        Ok(())
    }
}
