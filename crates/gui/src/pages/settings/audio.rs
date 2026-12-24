//! "Sound & Ambience" preference section stored in per-user `settings.json`.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;

use crate::a11y;
use crate::prefs::{AmbientSound, ChimeTone};
use crate::window::Ctx;

pub(super) struct AudioSection {
    group: adw::PreferencesGroup,
}

impl AudioSection {
    pub(super) fn new(ctx: &Rc<Ctx>) -> Self {
        let initial = ctx.audio.prefs();
        let group = adw::PreferencesGroup::builder()
            .title("Sound and ambience")
            .description(
                "Built-in transition chimes and continuous focus soundscapes. \
                 Chimes play even when OS visual notifications are suppressed.",
            )
            .build();

        let chimes_row = adw::SwitchRow::builder()
            .title("Transition chimes")
            .subtitle("Play a short chime when blocks or breaks start, warn, or end")
            .active(initial.chimes_enabled)
            .build();
        group.add(&chimes_row);

        let tone_labels: Vec<&str> = ChimeTone::ALL.iter().map(|t| t.label()).collect();
        let tone_model = gtk::StringList::new(&tone_labels);
        let tone_row = adw::ComboRow::builder()
            .title("Chime tone")
            .subtitle("Choose the sound style used for work and break transitions")
            .model(&tone_model)
            .selected(initial.chime_tone.index())
            .build();

        let preview_btn = gtk::Button::builder()
            .label("Preview")
            .valign(gtk::Align::Center)
            .tooltip_text("Play the selected transition chime")
            .build();
        preview_btn.add_css_class("flat");
        a11y::set_label(&preview_btn, "Preview transition chime");
        tone_row.add_suffix(&preview_btn);
        group.add(&tone_row);

        let (chime_vol_row, chime_vol_scale, chime_vol_label) = build_volume_row(
            "Chime volume",
            "Volume for session and break transition chimes",
            initial.chime_volume,
        );
        group.add(&chime_vol_row);

        let ambient_labels: Vec<&str> = AmbientSound::ALL.iter().map(|s| s.label()).collect();
        let ambient_model = gtk::StringList::new(&ambient_labels);
        let ambient_row = adw::ComboRow::builder()
            .title("Ambient soundscape")
            .subtitle("Procedural background sound that loops seamlessly during focus")
            .model(&ambient_model)
            .selected(initial.ambient_sound.index())
            .build();
        group.add(&ambient_row);

        let (ambient_vol_row, ambient_vol_scale, ambient_vol_label) = build_volume_row(
            "Ambient volume",
            "Volume for continuous focus soundscapes",
            initial.ambient_volume,
        );
        group.add(&ambient_vol_row);

        let auto_play_row = adw::SwitchRow::builder()
            .title("Auto-play during focus blocks")
            .subtitle("Start the selected soundscape when a block begins and pause on breaks")
            .active(initial.ambient_auto_play)
            .build();
        group.add(&auto_play_row);

        let mute_row = adw::SwitchRow::builder()
            .title("Mute all audio")
            .subtitle("Temporarily silence both transition chimes and ambient sounds")
            .active(initial.muted)
            .build();
        group.add(&mute_row);

        let syncing = Rc::new(Cell::new(false));

        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            chimes_row.connect_active_notify(move |r| {
                if !syncing.get() {
                    audio.set_chimes_enabled(r.is_active());
                }
            });
        }
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            tone_row.connect_selected_notify(move |r| {
                if !syncing.get() {
                    audio.set_chime_tone(ChimeTone::from_index(r.selected()));
                }
            });
        }
        {
            let audio = ctx.audio.clone();
            preview_btn.connect_clicked(move |_| {
                audio.preview_chime();
            });
        }
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            let pct_label = chime_vol_label.clone();
            chime_vol_scale.connect_value_changed(move |scale| {
                let vol = scale.value().round() as u8;
                let text = format!("{vol}%");
                pct_label.set_label(&text);
                a11y::set_value_text(scale, &text);
                if !syncing.get() {
                    audio.set_chime_volume(vol);
                }
            });
        }
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            ambient_row.connect_selected_notify(move |r| {
                if !syncing.get() {
                    audio.set_ambient_sound(AmbientSound::from_index(r.selected()));
                }
            });
        }
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            let pct_label = ambient_vol_label.clone();
            ambient_vol_scale.connect_value_changed(move |scale| {
                let vol = scale.value().round() as u8;
                let text = format!("{vol}%");
                pct_label.set_label(&text);
                a11y::set_value_text(scale, &text);
                if !syncing.get() {
                    audio.set_ambient_volume(vol);
                }
            });
        }
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            auto_play_row.connect_active_notify(move |r| {
                if !syncing.get() {
                    audio.set_ambient_auto_play(r.is_active());
                }
            });
        }
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            mute_row.connect_active_notify(move |r| {
                if !syncing.get() {
                    audio.set_muted(r.is_active());
                }
            });
        }

        // Keep Settings rows in sync with Focus header popover and Tray mute toggles.
        {
            let audio = ctx.audio.clone();
            let syncing = syncing.clone();
            let chimes_row = chimes_row.clone();
            let tone_row = tone_row.clone();
            let chime_vol_scale = chime_vol_scale.clone();
            let chime_vol_label = chime_vol_label.clone();
            let ambient_row = ambient_row.clone();
            let ambient_vol_scale = ambient_vol_scale.clone();
            let ambient_vol_label = ambient_vol_label.clone();
            let auto_play_row = auto_play_row.clone();
            let mute_row = mute_row.clone();
            ctx.audio.subscribe(move || {
                let p = audio.prefs();
                syncing.set(true);
                if chimes_row.is_active() != p.chimes_enabled {
                    chimes_row.set_active(p.chimes_enabled);
                }
                if tone_row.selected() != p.chime_tone.index() {
                    tone_row.set_selected(p.chime_tone.index());
                }
                if chime_vol_scale.value().round() as u8 != p.chime_volume {
                    chime_vol_scale.set_value(f64::from(p.chime_volume));
                    let text = format!("{}%", p.chime_volume);
                    chime_vol_label.set_label(&text);
                    a11y::set_value_text(&chime_vol_scale, &text);
                }
                if ambient_row.selected() != p.ambient_sound.index() {
                    ambient_row.set_selected(p.ambient_sound.index());
                }
                if ambient_vol_scale.value().round() as u8 != p.ambient_volume {
                    ambient_vol_scale.set_value(f64::from(p.ambient_volume));
                    let text = format!("{}%", p.ambient_volume);
                    ambient_vol_label.set_label(&text);
                    a11y::set_value_text(&ambient_vol_scale, &text);
                }
                if auto_play_row.is_active() != p.ambient_auto_play {
                    auto_play_row.set_active(p.ambient_auto_play);
                }
                if mute_row.is_active() != p.muted {
                    mute_row.set_active(p.muted);
                }
                syncing.set(false);
            });
        }

        Self { group }
    }

    pub(super) fn widget(&self) -> &adw::PreferencesGroup {
        &self.group
    }
}

fn build_volume_row(
    title: &str,
    subtitle: &str,
    initial_volume: u8,
) -> (adw::ActionRow, gtk::Scale, gtk::Label) {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();

    let controls = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk::Align::Center)
        .build();

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
    scale.set_draw_value(false);
    scale.set_width_request(150);
    scale.set_valign(gtk::Align::Center);
    scale.set_value(f64::from(initial_volume));
    a11y::set_label(&scale, title);
    a11y::set_progress_range(&scale, 0.0, 100.0);
    let pct_text = format!("{initial_volume}%");
    a11y::set_value_text(&scale, &pct_text);

    let pct_label = gtk::Label::builder()
        .label(&pct_text)
        .width_chars(4)
        .xalign(1.0)
        .css_classes(["numeric", "muted-text"])
        .build();
    a11y::hide_from_screen_reader(&pct_label);

    controls.append(&scale);
    controls.append(&pct_label);
    row.add_suffix(&controls);
    row.set_activatable_widget(Some(&scale));

    (row, scale, pct_label)
}
