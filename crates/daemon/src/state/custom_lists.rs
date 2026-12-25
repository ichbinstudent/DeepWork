use std::collections::HashSet;
use std::sync::Arc;

use deepwork_core::model::{
    Block, CustomList, MAX_CUSTOM_LISTS, MAX_WEBSITES, custom_list_update_weakens_block,
    new_custom_list_id, validate_custom_list,
};
use deepwork_core::protocol::ErrorCode;

use super::{Daemon, MAX_TOTAL_WEBSITES, R, refuse, unlocked_active};

/// How many website rules all blocks and custom lists have together.
pub(super) fn total_websites(blocks: &[Block], lists: &[CustomList]) -> usize {
    let blocks = blocks.iter().map(|b| b.config.website_rules());
    blocks.chain(lists.iter().map(|l| l.websites.len())).sum()
}

/// Refuses a change (`by`) after which there would be too many website rules.
pub(super) fn check_total(total: usize, by: &str) -> R<()> {
    if total <= MAX_TOTAL_WEBSITES {
        return Ok(());
    }
    Err(format!(
        "All blocks and custom lists together can hold at most {MAX_TOTAL_WEBSITES} websites \
         ({by} would bring the total to {total})"
    )
    .into())
}

/// Gives a list an ID that no other one has, if it has none.
pub(super) fn ensure_id(list: &mut CustomList, others: &[CustomList]) {
    while list.id.is_empty() || others.iter().any(|l| l.id == list.id) {
        list.id = new_custom_list_id();
    }
}

fn uses(b: &Block, list_id: &str) -> bool {
    b.config.lists.iter().any(|l| l == list_id)
}

impl Daemon {
    /// Refuses more websites than fit. Changes that don't add any always do,
    /// e.g. on an existing state file that already exceeds the limit.
    pub(super) fn check_total_websites(&self, old: usize, new: usize) -> R<()> {
        if new <= old {
            return Ok(());
        }
        let total = total_websites(&self.p.blocks, &self.p.custom_lists);
        check_total(total - old + new, "this")
    }

    fn custom_list(&self, id: &str) -> R<usize> {
        let found = self.p.custom_lists.iter().position(|l| l.id == id);
        let missing = || refuse(ErrorCode::NotFound, format!("Custom list “{id}” not found"));
        found.map_or_else(missing, Ok)
    }

    /// The blocks without a lock that are on and block less with `lists` instead
    /// of the custom lists there are, one of which (`id`) changed. Refuses that
    /// for locked blocks.
    pub(super) fn weakened_by_list(
        &self,
        id: &str,
        lists: &[CustomList],
        refusal: impl Fn(&str) -> String,
        now: f64,
    ) -> R<Vec<String>> {
        let mut weakened = Vec::new();
        for b in self.p.blocks.iter().filter(|b| uses(b, id)) {
            let locked = self.settings_locked(b, now);
            if (locked || unlocked_active(b, now))
                && custom_list_update_weakens_block(&b.config, &self.p.custom_lists, lists)
            {
                if locked {
                    return refuse(ErrorCode::Locked, refusal(&b.config.name));
                }
                weakened.push(b.id.clone());
            }
        }
        Ok(weakened)
    }

    pub(super) fn create_custom_list(&mut self, list: CustomList) -> R<String> {
        let lists = &self.p.custom_lists;
        if lists.len() >= MAX_CUSTOM_LISTS {
            return Err(format!("There can be at most {MAX_CUSTOM_LISTS} custom lists").into());
        }
        let mut list = validate_custom_list(list)?;
        if !list.id.is_empty() && lists.iter().any(|l| l.id == list.id) {
            return Err(format!("Custom list ID “{}” already exists", list.id).into());
        }
        ensure_id(&mut list, lists);
        self.check_total_websites(0, list.websites.len())?;
        let id = list.id.clone();
        self.p.custom_lists.push(list);
        self.config_changed();
        Ok(id)
    }

    pub(super) fn update_custom_list(
        &mut self,
        id: &str,
        mut list: CustomList,
        merge_only: bool,
        now: f64,
    ) -> R<()> {
        self.check_not_frozen(now)?;
        let idx = self.custom_list(id)?;
        let old = &self.p.custom_lists[idx];
        list.id = id.into();
        let mut list = validate_custom_list(list)?;
        if merge_only {
            let had: HashSet<&String> = old.websites.iter().collect();
            list.websites.retain(|site| !had.contains(site));
            list.websites.splice(0..0, old.websites.iter().cloned());
            if list.websites.len() > MAX_WEBSITES {
                return Err(format!(
                    "A custom list can hold at most {MAX_WEBSITES} websites (merging would result in {})",
                    list.websites.len()
                )
                .into());
            }
        }
        self.check_total_websites(old.websites.len(), list.websites.len())?;
        let mut lists = self.p.custom_lists.clone();
        lists[idx] = list;
        let refusal = |block: &str| {
            format!(
                "“{block}” is locked, so you can't remove websites from “{}”. \
                 You can still add websites or use additive merge.",
                old.name
            )
        };
        let weakened = self.weakened_by_list(id, &lists, refusal, now)?;
        self.require_exit_cooldowns(&weakened, now)?;
        // Preserve lock priority order before adding newly introduced domains.
        self.order_locked_sites(now);
        self.p.custom_lists = lists;
        self.recount(|b| uses(b, id));
        self.config_changed();
        Ok(())
    }

    pub(super) fn delete_custom_list(&mut self, id: &str, now: f64) -> R<()> {
        self.check_not_frozen(now)?;
        let idx = self.custom_list(id)?;
        let mut lists = self.p.custom_lists.clone();
        let list = lists.remove(idx);
        let locked = |b: &&Block| uses(b, id) && self.settings_locked(b, now);
        if let Some(b) = self.p.blocks.iter().find(locked) {
            let (block, list) = (&b.config.name, list.name);
            let message = format!("“{block}” is locked, so you can't delete “{list}”.");
            return refuse(ErrorCode::Locked, message);
        }
        let weakened = self.weakened_by_list(id, &lists, |_| String::new(), now)?;
        self.require_exit_cooldowns(&weakened, now)?;
        self.p.custom_lists = lists;
        let mut changed = HashSet::new();
        for b in self.p.blocks.iter_mut().filter(|b| uses(b, id)) {
            Arc::make_mut(&mut b.config).lists.retain(|l| l != id);
            changed.insert(b.id.clone());
        }
        self.recount(|b| changed.contains(&b.id));
        self.config_changed();
        Ok(())
    }
}
