use deepwork_core::model::{BlockConfig, LockKind};
use deepwork_core::testing::rows;

use super::*;

#[test]
fn locks_limit_what_can_be_cancelled() {
    // The lock, whether the settings are locked, and whether a session is about
    // to start
    for [lock, settings, committed, expected] in rows(
        "None     | no  | no  | free
         Strict   | no  | no  | free
         Password | yes | no  | unlock: Block is locked — unlock required
         Random   | yes | yes | unlock: Block is locked — unlock required
         Cooldown | yes | no  | unlock: Block is locked — unlock required
         Password | no  | yes | unlock: Committed — unlock required
         Random   | no  | yes | unlock: Committed — unlock required
         Cooldown | no  | yes | unlock: Committed — unlock required
         Strict   | yes | yes | Locked: Strict lock is active
         Strict   | no  | yes | Locked: Committed — strict blocks can't
         Hardcore | yes | no  | Locked: Hardcore lock is active
         Hardcore | no  | yes | Locked: Committed — hardcore blocks can't
         Restart  | yes | no  | Locked: Unlocks after a restart
         Restart  | no  | yes | Locked: Committed — unlocks after a restart
         None     | yes | no  | Protected: Settings are protected
         None     | no  | yes | Locked: Block is locked — scheduled sessions can't",
    ) {
        let lock: LockKind = serde_json::from_value(lock.to_lowercase().into()).unwrap();
        let block = make!(
            BlockStatus, config: make!(BlockConfig, lock: lock), session_locked: true,
            settings_locked: settings == "yes", commitment_locked: committed == "yes",
            protected: expected.starts_with("Protected"),
        );
        let cancelling = Cancelling::of(&block);
        let kind = match cancelling {
            Cancelling::Free => "free".to_string(),
            Cancelling::Unlock(why) => format!("unlock: {why}"),
            Cancelling::Locked(label, why) => format!("{label}: {why}"),
        };
        assert!(kind.starts_with(expected), "{lock:?}: {kind}");
        assert_eq!(cancelling.explanation().is_some(), expected != "free");
    }
}
