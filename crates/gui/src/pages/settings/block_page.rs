//! "Block page" global message, rotating quotes, and redirect URL section.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::model::{
    MAX_BLOCK_QUOTES, validate_block_message, validate_redirect_url, validate_single_quote,
};
use deepwork_core::protocol::Status;

use crate::util::{FormError, decorative_image, glib_escape, has_focus_within, icon_button};
use crate::window::Ctx;

use super::display::extension_status_display;
use super::save::save_settings;

pub(super) struct BlockPageSection {
    group: adw::PreferencesGroup,
    extension_row: adw::ActionRow,
    extension_icon: gtk::Image,
    message_row: adw::EntryRow,
    redirect_row: adw::EntryRow,
    add_quote_row: adw::EntryRow,
    quotes_list: gtk::ListBox,
    quotes_error: FormError,
    in_flight: Rc<Cell<bool>>,
    last_synced_message: Rc<RefCell<Option<String>>>,
    last_synced_redirect: Rc<RefCell<Option<String>>>,
    last_synced_quotes: Rc<RefCell<Option<Vec<String>>>>,
}

impl BlockPageSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let group = adw::PreferencesGroup::builder()
            .title("Block page")
            .description(
                "Default message, rotating motivational quotes, and redirect URL for blocked \
                 websites. With the DeepWork companion browser extension installed, both HTTPS \
                 and HTTP visits show the in-tab block page or redirect. Without the extension, \
                 plain HTTP visits show the block page or redirect and HTTPS visits fall back to \
                 desktop notifications.",
            )
            .build();

        let extension_row = adw::ActionRow::builder()
            .title("Browser extension")
            .subtitle(
                "Not connected · Install the DeepWork Manifest V3 browser extension for Chrome, \
                 Edge, Brave, or Firefox to show in-tab block pages and redirects on HTTPS sites",
            )
            .build();
        extension_row.add_css_class("property");
        let extension_icon = decorative_image();
        extension_icon.set_icon_name(Some("security-low-symbolic"));
        extension_row.add_prefix(&extension_icon);
        group.add(&extension_row);

        let message_row = adw::EntryRow::builder()
            .title("Default block message")
            .show_apply_button(true)
            .build();
        let message_error = FormError::new(&message_row);
        message_error.clear_on_changed(&message_row);
        group.add(&message_row);
        group.add(&message_error.list_row());

        let redirect_row = adw::EntryRow::builder()
            .title("Default redirect URL (http:// or https://)")
            .show_apply_button(true)
            .build();
        let redirect_error = FormError::new(&redirect_row);
        redirect_error.clear_on_changed(&redirect_row);
        group.add(&redirect_row);
        group.add(&redirect_error.list_row());

        let add_quote_row = adw::EntryRow::builder()
            .title("Add motivational quote")
            .show_apply_button(true)
            .build();
        let quotes_error = FormError::new(&add_quote_row);
        quotes_error.clear_on_changed(&add_quote_row);
        group.add(&add_quote_row);
        group.add(&quotes_error.list_row());

        let quotes_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .margin_top(12)
            .visible(false)
            .build();
        quotes_list.add_css_class("boxed-list");
        group.add(&quotes_list);

        let in_flight = Rc::new(Cell::new(false));
        let last_synced_message: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let last_synced_redirect: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let last_synced_quotes: Rc<RefCell<Option<Vec<String>>>> = Rc::new(RefCell::new(None));

        {
            let (ctx, message_error, in_flight, last_synced_message) = (
                ctx.clone(),
                message_error.clone(),
                in_flight.clone(),
                last_synced_message.clone(),
            );
            message_row.connect_apply(move |row| {
                if in_flight.get() {
                    return;
                }
                message_error.clear();
                let validated = match validate_block_message(&row.text()) {
                    Ok(v) => v,
                    Err(e) => {
                        message_error.set(&e.0);
                        return;
                    }
                };
                let row_pre = row.clone();
                let (row_post, synced_post) = (row.clone(), last_synced_message.clone());
                save_settings(
                    &ctx,
                    &in_flight,
                    row,
                    &message_error,
                    move || row_pre.set_sensitive(false),
                    move |settings| settings.block_message = validated,
                    move |_ctx, status| {
                        row_post.set_sensitive(true);
                        if let Some(s) = status {
                            if row_post.text().as_str() != s.settings.block_message {
                                row_post.set_text(&s.settings.block_message);
                            }
                            *synced_post.borrow_mut() = Some(s.settings.block_message.clone());
                        }
                    },
                );
            });
        }

        {
            let (ctx, redirect_error, in_flight, last_synced_redirect) = (
                ctx.clone(),
                redirect_error.clone(),
                in_flight.clone(),
                last_synced_redirect.clone(),
            );
            redirect_row.connect_apply(move |row| {
                if in_flight.get() {
                    return;
                }
                redirect_error.clear();
                let validated = match validate_redirect_url(&row.text()) {
                    Ok(v) => v,
                    Err(e) => {
                        redirect_error.set(&e.0);
                        return;
                    }
                };
                let row_pre = row.clone();
                let (row_post, synced_post) = (row.clone(), last_synced_redirect.clone());
                save_settings(
                    &ctx,
                    &in_flight,
                    row,
                    &redirect_error,
                    move || row_pre.set_sensitive(false),
                    move |settings| settings.redirect_url = validated,
                    move |_ctx, status| {
                        row_post.set_sensitive(true);
                        if let Some(s) = status {
                            if row_post.text().as_str() != s.settings.redirect_url {
                                row_post.set_text(&s.settings.redirect_url);
                            }
                            *synced_post.borrow_mut() = Some(s.settings.redirect_url.clone());
                        }
                    },
                );
            });
        }

        {
            let (ctx, quotes_error, in_flight, last_synced_quotes, quotes_list) = (
                ctx.clone(),
                quotes_error.clone(),
                in_flight.clone(),
                last_synced_quotes.clone(),
                quotes_list.clone(),
            );
            add_quote_row.connect_apply(move |row| {
                if in_flight.get() {
                    return;
                }
                quotes_error.clear();
                let quote = match validate_single_quote(&row.text()) {
                    Ok(q) => q,
                    Err(e) => {
                        quotes_error.set(&e.0);
                        return;
                    }
                };
                let existing = ctx
                    .store
                    .status()
                    .map(|s| s.settings.block_quotes.clone())
                    .unwrap_or_default();
                if existing.contains(&quote) {
                    quotes_error.set("That quote is already in your list");
                    return;
                }
                if existing.len() >= MAX_BLOCK_QUOTES {
                    quotes_error.set(&format!("You can add at most {MAX_BLOCK_QUOTES} quotes"));
                    return;
                }
                let row_pre = row.clone();
                let (
                    row_post,
                    synced_post,
                    list_post,
                    in_flight_post,
                    quotes_error_post,
                    ctx_render,
                ) = (
                    row.clone(),
                    last_synced_quotes.clone(),
                    quotes_list.clone(),
                    in_flight.clone(),
                    quotes_error.clone(),
                    ctx.clone(),
                );
                save_settings(
                    &ctx,
                    &in_flight,
                    row,
                    &quotes_error,
                    move || row_pre.set_sensitive(false),
                    move |settings| settings.block_quotes.push(quote),
                    move |_ctx, status| {
                        row_post.set_sensitive(true);
                        if let Some(s) = status {
                            row_post.set_text("");
                            *synced_post.borrow_mut() = Some(s.settings.block_quotes.clone());
                            render_quotes(
                                &ctx_render,
                                &list_post,
                                &s.settings.block_quotes,
                                &in_flight_post,
                                &quotes_error_post,
                                &synced_post,
                            );
                        }
                    },
                );
            });
        }

        Self {
            group,
            extension_row,
            extension_icon,
            message_row,
            redirect_row,
            add_quote_row,
            quotes_list,
            quotes_error,
            in_flight,
            last_synced_message,
            last_synced_redirect,
            last_synced_quotes,
        }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }

    pub(super) fn update(&self, ctx: &Rc<Ctx>, status: &Status) {
        let ext_disp = extension_status_display(&status.extension);
        self.extension_icon.set_icon_name(Some(ext_disp.icon));
        self.extension_row
            .set_subtitle(&glib_escape(&ext_disp.subtitle));

        if self.in_flight.get() {
            return;
        }
        let msg_changed = self.last_synced_message.borrow().as_deref()
            != Some(status.settings.block_message.as_str());
        if msg_changed
            && (self.last_synced_message.borrow().is_none() || !has_focus_within(&self.message_row))
        {
            if self.message_row.text().as_str() != status.settings.block_message {
                self.message_row.set_text(&status.settings.block_message);
            }
            *self.last_synced_message.borrow_mut() = Some(status.settings.block_message.clone());
        }
        self.message_row.set_sensitive(true);

        let redirect_changed = self.last_synced_redirect.borrow().as_deref()
            != Some(status.settings.redirect_url.as_str());
        if redirect_changed
            && (self.last_synced_redirect.borrow().is_none()
                || !has_focus_within(&self.redirect_row))
        {
            if self.redirect_row.text().as_str() != status.settings.redirect_url {
                self.redirect_row.set_text(&status.settings.redirect_url);
            }
            *self.last_synced_redirect.borrow_mut() = Some(status.settings.redirect_url.clone());
        }
        self.redirect_row.set_sensitive(true);

        let quotes_changed = self.last_synced_quotes.borrow().as_deref()
            != Some(status.settings.block_quotes.as_slice());
        if quotes_changed {
            render_quotes(
                ctx,
                &self.quotes_list,
                &status.settings.block_quotes,
                &self.in_flight,
                &self.quotes_error,
                &self.last_synced_quotes,
            );
            *self.last_synced_quotes.borrow_mut() = Some(status.settings.block_quotes.clone());
        }
        self.add_quote_row.set_sensitive(true);
    }
}

fn render_quotes(
    ctx: &Rc<Ctx>,
    list: &gtk::ListBox,
    quotes: &[String],
    in_flight: &Rc<Cell<bool>>,
    quotes_error: &FormError,
    last_synced_quotes: &Rc<RefCell<Option<Vec<String>>>>,
) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    list.set_visible(!quotes.is_empty());
    for quote in quotes {
        let row = adw::ActionRow::builder().title(glib_escape(quote)).build();
        let remove = icon_button("user-trash-symbolic", "Remove quote");
        remove.set_valign(gtk::Align::Center);
        let (ctx, quote_to_remove, in_flight, quotes_error, list_ref, synced_ref) = (
            ctx.clone(),
            quote.clone(),
            in_flight.clone(),
            quotes_error.clone(),
            list.clone(),
            last_synced_quotes.clone(),
        );
        remove.connect_clicked(move |btn| {
            if in_flight.get() {
                return;
            }
            let btn_pre = btn.clone();
            let (btn_post, list_post, in_flight_post, err_post, synced_post, ctx_post) = (
                btn.clone(),
                list_ref.clone(),
                in_flight.clone(),
                quotes_error.clone(),
                synced_ref.clone(),
                ctx.clone(),
            );
            let q = quote_to_remove.clone();
            save_settings(
                &ctx,
                &in_flight,
                btn,
                &quotes_error,
                move || btn_pre.set_sensitive(false),
                move |settings| settings.block_quotes.retain(|existing| existing != &q),
                move |_ctx, status| {
                    btn_post.set_sensitive(true);
                    if let Some(s) = status {
                        *synced_post.borrow_mut() = Some(s.settings.block_quotes.clone());
                        render_quotes(
                            &ctx_post,
                            &list_post,
                            &s.settings.block_quotes,
                            &in_flight_post,
                            &err_post,
                            &synced_post,
                        );
                    }
                },
            );
        });
        row.add_suffix(&remove);
        list.append(&row);
    }
}
