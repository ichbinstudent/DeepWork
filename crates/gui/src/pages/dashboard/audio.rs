//! The menu for ambient sounds in the Focus page's header.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::Align;

use crate::a11y;
use crate::prefs::AmbientSound;
use crate::util::{Margins, hbox, set_control_name, start_label, vbox};
use crate::window::Ctx;

/// A line with a label and a switch.
fn switch_line(label: &gtk::Label, tooltip: &str, name: &str) -> (gtk::Box, gtk::Switch) {
    let switch = gtk::Switch::builder()
        .valign(Align::Center)
        .tooltip_text(tooltip)
        .build();
    a11y::set_label(&switch, name);
    let line = hbox(8).build();
    append!(line; label, switch);
    (line, switch)
}

pub(super) fn build_audio_header_button(ctx: &Rc<Ctx>) -> gtk::MenuButton {
    let audio = &ctx.audio;
    let muted_text = ["caption", "muted-text"];
    let heading = start_label("Focus sounds")
        .hexpand(true)
        .css_classes(["heading"])
        .build();
    let tooltip = "Play or pause ambient sound";
    let (play_line, play) = switch_line(&heading, tooltip, "Play ambient focus sound");

    // While it's set, the widgets change because the sounds did.
    let syncing = Rc::new(Cell::new(false));
    let sound_label = start_label("Soundscape").css_classes(muted_text).build();
    let sounds = a11y::radio_group(6, &sound_label);
    let mut sound_buttons: Vec<(AmbientSound, gtk::ToggleButton)> = Vec::new();
    for sound in AmbientSound::ALL {
        let button = a11y::radio_toggle(&gtk::Label::new(Some(sound.label())), sound.label());
        button.add_css_class("audio-sound-choice");
        button.set_group(sound_buttons.first().map(|(_, first)| first));
        button.connect_toggled(with!([audio, syncing], move |button| {
            if !syncing.get() && button.is_active() {
                audio.set_ambient_sound(sound);
            }
        }));
        sounds.append(&button);
        sound_buttons.push((sound, button));
    }

    let volume_label = start_label("Volume")
        .hexpand(true)
        .css_classes(muted_text)
        .build();
    let percent = gtk::Label::builder()
        .css_classes(["caption", "numeric", "muted-text"])
        .build();
    a11y::hide_from_screen_reader(&percent);
    let volume_line = hbox(8).build();
    append!(volume_line; volume_label, percent);
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
    volume.set_draw_value(false);
    volume.set_hexpand(true);
    a11y::set_label(&volume, "Ambient sound volume");
    a11y::set_progress_range(&volume, 0.0, 100.0);
    let volume_box = vbox(4).build();
    append!(volume_box; volume_line, volume);

    let mute_label = start_label("Mute all audio").hexpand(true).build();
    let tooltip = "Mute chimes and ambient sounds";
    let (mute_line, mute) = switch_line(&mute_label, tooltip, "Mute all audio");

    let content = vbox(12).margins(12, 12).width_request(264).build();
    content.add_css_class("audio-popover");
    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    append!(content; play_line, sound_label, sounds, volume_box, line, mute_line);
    let popover = gtk::Popover::builder().child(&content).build();
    let button = gtk::MenuButton::builder()
        .valign(Align::Center)
        .popover(&popover)
        .build();
    button.add_css_class("flat");
    set_control_name(&button, "ambient-sound-toggle");

    play.connect_active_notify(with!([audio, syncing], move |play| {
        if !syncing.get() {
            audio.set_ambient_playing(play.is_active());
        }
    }));
    volume.connect_value_changed(with!([audio, syncing], move |volume| {
        if !syncing.get() {
            audio.set_ambient_volume(volume.value().round() as u8);
        }
    }));
    mute.connect_active_notify(with!([audio, syncing], move |mute| {
        if !syncing.get() {
            audio.set_muted(mute.is_active());
        }
    }));
    let sync = with!([audio, button], move || {
        let prefs = audio.prefs();
        let playing = audio.is_ambient_playing();
        let (icon, tooltip) = if prefs.muted {
            ("audio-volume-muted-symbolic", "Focus sounds (muted)".into())
        } else if playing {
            let sound = prefs.ambient_sound.label();
            (
                "audio-volume-high-symbolic",
                format!("Focus sounds — playing {sound}"),
            )
        } else {
            ("audio-volume-low-symbolic", "Focus sounds".into())
        };
        button.set_icon_name(icon);
        button.set_tooltip_text(Some(&tooltip));
        a11y::set_label(&button, &tooltip);
        if playing && !prefs.muted {
            button.add_css_class("accent");
        } else {
            button.remove_css_class("accent");
        }
        syncing.set(true);
        play.set_active(playing);
        mute.set_active(prefs.muted);
        for (sound, button) in &sound_buttons {
            button.set_active(*sound == prefs.ambient_sound);
        }
        if volume.value().round() as u8 != prefs.ambient_volume {
            volume.set_value(f64::from(prefs.ambient_volume));
        }
        let text = format!("{}%", prefs.ambient_volume);
        percent.set_label(&text);
        a11y::set_value_text(&volume, &text);
        syncing.set(false);
    });
    sync();
    audio.subscribe(sync);
    button
}
