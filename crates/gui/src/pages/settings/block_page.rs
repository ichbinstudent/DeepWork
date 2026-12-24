//! "Block page" global message, rotating quotes, and redirect URL section.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{
    MAX_BLOCK_QUOTES, Settings, ValidationError, validate_block_message, validate_redirect_url,
    validate_single_quote,
};
use deepwork_core::protocol::Status;

use crate::a11y;
use crate::util::{
    AsyncFocusGuard, FormError, decorative_image, glib_escape, has_focus_within,
    icon_button_labeled, rebuild_listbox, set_control_name, set_row_key, text_button_labeled,
};
use crate::window::Ctx;

use super::display::extension_status_display;
use super::save::save_settings;

const MAX_QUOTE_A11Y_CHARS: usize = 60;

pub(super) fn format_remove_quote_a11y_label(quote: &str) -> String {
    let normalized = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return "Remove quote".to_string();
    }
    let mut chars = normalized.chars();
    let snippet: String = chars.by_ref().take(MAX_QUOTE_A11Y_CHARS).collect();
    if chars.next().is_some() {
        format!("Remove quote: {}…", snippet.trim_end())
    } else {
        format!("Remove quote: {snippet}")
    }
}

pub(super) struct BlockPageSection {
    group: adw::PreferencesGroup,
    extension_row: adw::ActionRow,
    extension_icon: gtk::Image,
    extension_action_btn: gtk::Button,
    message: SyncedTextField,
    redirect: SyncedTextField,
    add_quote_row: adw::EntryRow,
    quotes: QuotesController,
    in_flight: Rc<Cell<bool>>,
}

impl BlockPageSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Block page")
            .description(
                "Default message, rotating motivational quotes, and redirect URL for blocked \
                 websites. With the DeepWork browser extension installed, both HTTPS and HTTP \
                 visits show the in-tab block page or redirect. Without the extension, plain \
                 HTTP visits show the block page or redirect and HTTPS visits show the browser's \
                 own error page.",
            )
            .build();

        let (extension_row, extension_icon, extension_action_btn) =
            build_extension_row(ctx, &group);
        let in_flight = Rc::new(Cell::new(false));

        let message = SyncedTextField::new(&group, "Default block message");
        message.wire_apply(
            ctx,
            &in_flight,
            validate_block_message,
            |settings, value| settings.block_message = value,
            |settings| &settings.block_message,
        );

        let redirect = SyncedTextField::new(&group, "Default redirect URL (http:// or https://)");
        redirect.wire_apply(
            ctx,
            &in_flight,
            validate_redirect_url,
            |settings, value| settings.redirect_url = value,
            |settings| &settings.redirect_url,
        );

        let (add_quote_row, quotes) = QuotesController::new(ctx, &group, &in_flight);

        Self {
            group,
            extension_row,
            extension_icon,
            extension_action_btn,
            message,
            redirect,
            add_quote_row,
            quotes,
            in_flight,
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn focus_fallback(&self) -> gtk::Widget {
        self.message.row.clone().upcast()
    }

    pub(super) fn update(&self, _ctx: &Rc<Ctx>, status: &Status) {
        let ext_disp = extension_status_display(&status.extension);
        self.extension_icon.set_icon_name(Some(ext_disp.icon));
        self.extension_row
            .set_subtitle(&glib_escape(&ext_disp.subtitle));
        self.extension_action_btn.set_label(ext_disp.action_label);
        if ext_disp.action_suggested {
            self.extension_action_btn.add_css_class("suggested-action");
        } else {
            self.extension_action_btn
                .remove_css_class("suggested-action");
        }
        a11y::set_label(&self.extension_action_btn, ext_disp.action_a11y);

        if self.in_flight.get() {
            return;
        }
        self.message
            .sync_from_status(&status.settings.block_message);
        self.redirect
            .sync_from_status(&status.settings.redirect_url);
        self.quotes.sync_from_status(&status.settings.block_quotes);
        self.add_quote_row.set_sensitive(true);
    }
}

fn build_extension_row(
    ctx: &Rc<Ctx>,
    group: &adw::PreferencesGroup,
) -> (adw::ActionRow, gtk::Image, gtk::Button) {
    let row = adw::ActionRow::builder()
        .title("Browser extension")
        .focusable(false)
        .build();
    let icon = decorative_image();
    icon.set_icon_name(Some("security-low-symbolic"));
    row.add_prefix(&icon);

    let action_btn =
        text_button_labeled("Set up", &["suggested-action"], "Set up browser extension");
    let ctx_open = ctx.clone();
    action_btn.connect_clicked(move |_| {
        crate::dialogs::extension_setup(&ctx_open);
    });
    row.add_suffix(&action_btn);
    row.set_activatable_widget(Some(&action_btn));
    group.add(&row);
    (row, icon, action_btn)
}

pub(super) fn should_sync_text_field(
    last_synced: Option<&str>,
    incoming: &str,
    has_focus: bool,
) -> bool {
    last_synced != Some(incoming) && (last_synced.is_none() || !has_focus)
}

pub(super) fn validate_quote_addition(raw: &str, existing: &[String]) -> Result<String, String> {
    let quote = validate_single_quote(raw).map_err(|e| e.0)?;
    if existing.contains(&quote) {
        return Err("That quote is already in your list".into());
    }
    if existing.len() >= MAX_BLOCK_QUOTES {
        return Err(format!("You can add at most {MAX_BLOCK_QUOTES} quotes"));
    }
    Ok(quote)
}

struct SyncedTextField {
    row: adw::EntryRow,
    error: FormError,
    last_synced: Rc<RefCell<Option<String>>>,
}

impl SyncedTextField {
    fn new(group: &adw::PreferencesGroup, title: &str) -> Self {
        let row = adw::EntryRow::builder()
            .title(title)
            .show_apply_button(true)
            .build();
        let error = FormError::new(&row);
        error.clear_on_changed(&row);
        group.add(&row);
        group.add(&error.list_row());
        Self {
            row,
            error,
            last_synced: Rc::new(RefCell::new(None)),
        }
    }

    fn wire_apply(
        &self,
        ctx: &Rc<Ctx>,
        in_flight: &Rc<Cell<bool>>,
        validate: fn(&str) -> Result<String, ValidationError>,
        apply_setting: fn(&mut Settings, String),
        read_setting: fn(&Settings) -> &str,
    ) {
        let ctx = ctx.clone();
        let error = self.error.clone();
        let in_flight = in_flight.clone();
        let last_synced = self.last_synced.clone();
        self.row.connect_apply(move |row| {
            if in_flight.get() {
                return;
            }
            error.clear();
            let validated = match validate(&row.text()) {
                Ok(v) => v,
                Err(e) => {
                    error.set(&e.0);
                    return;
                }
            };
            let row_pre = row.clone();
            let row_post = row.clone();
            let synced_post = last_synced.clone();
            save_settings(
                &ctx,
                &in_flight,
                row,
                &error,
                move || row_pre.set_sensitive(false),
                move |settings| apply_setting(settings, validated),
                move |_ctx, status| {
                    row_post.set_sensitive(true);
                    if let Some(s) = status {
                        let current = read_setting(&s.settings);
                        if row_post.text().as_str() != current {
                            row_post.set_text(current);
                        }
                        *synced_post.borrow_mut() = Some(current.to_owned());
                    }
                },
            );
        });
    }

    fn sync_from_status(&self, incoming: &str) {
        let should_sync = should_sync_text_field(
            self.last_synced.borrow().as_deref(),
            incoming,
            has_focus_within(&self.row),
        );
        if should_sync {
            if self.row.text().as_str() != incoming {
                self.row.set_text(incoming);
            }
            *self.last_synced.borrow_mut() = Some(incoming.to_owned());
        }
        self.row.set_sensitive(true);
    }
}

#[derive(Clone)]
pub(super) struct QuotesController {
    ctx: Rc<Ctx>,
    pub(super) add_row: adw::EntryRow,
    pub(super) list: gtk::ListBox,
    error: FormError,
    in_flight: Rc<Cell<bool>>,
    last_synced: Rc<RefCell<Option<Vec<String>>>>,
}

impl QuotesController {
    pub(super) fn new(
        ctx: &Rc<Ctx>,
        group: &adw::PreferencesGroup,
        in_flight: &Rc<Cell<bool>>,
    ) -> (adw::EntryRow, Self) {
        let add_row = adw::EntryRow::builder()
            .title("Add motivational quote")
            .show_apply_button(true)
            .build();
        let error = FormError::new(&add_row);
        error.clear_on_changed(&add_row);
        group.add(&add_row);
        group.add(&error.list_row());

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .margin_top(12)
            .visible(false)
            .build();
        list.add_css_class("boxed-list");
        group.add(&list);

        let controller = Self {
            ctx: ctx.clone(),
            add_row: add_row.clone(),
            list,
            error,
            in_flight: in_flight.clone(),
            last_synced: Rc::new(RefCell::new(None)),
        };

        let ctrl = controller.clone();
        add_row.connect_apply(move |row| {
            if ctrl.in_flight.get() {
                return;
            }
            ctrl.error.clear();
            let existing = ctrl
                .ctx
                .store
                .status()
                .map(|s| s.settings.block_quotes.clone())
                .unwrap_or_default();
            let quote = match validate_quote_addition(&row.text(), &existing) {
                Ok(q) => q,
                Err(msg) => {
                    ctrl.error.set(&msg);
                    return;
                }
            };
            ctrl.save_quotes(
                row,
                move |quotes| quotes.push(quote),
                |row| row.set_text(""),
            );
        });

        (add_row, controller)
    }

    fn sync_from_status(&self, quotes: &[String]) {
        let quotes_changed = self.last_synced.borrow().as_deref() != Some(quotes);
        if quotes_changed {
            self.render(quotes);
            *self.last_synced.borrow_mut() = Some(quotes.to_vec());
        }
    }

    fn save_quotes<W>(
        &self,
        target: &W,
        mutate: impl FnOnce(&mut Vec<String>),
        on_saved: impl FnOnce(&W) + 'static,
    ) where
        W: IsA<gtk::Widget> + Clone + 'static,
    {
        let focus_guard = AsyncFocusGuard::capture(target);
        let target_pre = target.clone();
        let target_post = target.clone();
        let ctrl = self.clone();
        save_settings(
            &self.ctx,
            &self.in_flight,
            target,
            &self.error,
            move || target_pre.set_sensitive(false),
            move |settings| mutate(&mut settings.block_quotes),
            move |_ctx, status| {
                target_post.set_sensitive(true);
                if let Some(s) = status {
                    on_saved(&target_post);
                    *ctrl.last_synced.borrow_mut() = Some(s.settings.block_quotes.clone());
                    // Restore focus to `target_post` before `rebuild_listbox` so
                    // `capture_list_focus` sees which quote row/control had focus when a
                    // remove button was disabled during the async save.
                    focus_guard.restore();
                    ctrl.render(&s.settings.block_quotes);
                }
            },
        );
    }

    pub(super) fn render(&self, quotes: &[String]) {
        let fallbacks: [&gtk::Widget; 1] = [self.add_row.upcast_ref()];
        rebuild_listbox(&self.list, &fallbacks, |list| {
            list.set_visible(!quotes.is_empty());
            for quote in quotes {
                let row = adw::ActionRow::builder().title(glib_escape(quote)).build();
                set_row_key(&row, quote);
                let remove = icon_button_labeled(
                    "user-trash-symbolic",
                    "Remove quote",
                    &format_remove_quote_a11y_label(quote),
                );
                set_control_name(&remove, "remove");
                let ctrl = self.clone();
                let quote_to_remove = quote.clone();
                remove.connect_clicked(move |btn| {
                    let q = quote_to_remove.clone();
                    ctrl.save_quotes(
                        btn,
                        move |quotes| quotes.retain(|existing| existing != &q),
                        |_| {},
                    );
                });
                row.add_suffix(&remove);
                list.append(&row);
            }
        });
    }
}
