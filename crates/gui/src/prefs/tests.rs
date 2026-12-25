use super::*;
use deepwork_core::testing::temp_dir;

fn read(json: &str) -> GuiPrefs {
    serde_json::from_str(json).unwrap()
}

/// What is in a file with `json` after each of the changes.
fn changed<const N: usize>(json: &str, changes: [fn(&mut GuiPrefs); N]) -> [GuiPrefs; N] {
    let dir = temp_dir();
    let path = dir.join("settings.json");
    std::fs::write(&path, json).unwrap();
    changes.map(|change| {
        update_at(&path, change);
        load_from(&path)
    })
}

#[test]
fn starts_with_defaults_without_a_valid_file() {
    let dir = temp_dir();
    let path = dir.join("new").join("settings.json");
    assert_eq!(load_from(&path), GuiPrefs::default());
    save_to(&path, &read(r#"{"show_timer":false}"#));
    assert!(!load_from(&path).show_timer);
    std::fs::write(&path, "{ not valid json").unwrap();
    assert_eq!(load_from(&path), GuiPrefs::default());
}

#[test]
fn files_of_older_versions_get_the_defaults() {
    let defaults = GuiPrefs::default();
    assert!(defaults.show_timer && !defaults.setup_checklist_dismissed);
    assert!(!defaults.mini_timer_enabled && !defaults.mini_timer_auto_show);
    assert_eq!(
        (
            defaults.last_block_id.as_ref(),
            defaults.last_duration_minutes
        ),
        (None, None)
    );
    let dnd = &defaults.dnd;
    assert!(!dnd.enabled && !dnd.pause_during_breaks);
    let shortcut = &defaults.global_shortcut;
    assert!(!shortcut.enabled);
    assert_eq!(
        (shortcut.block_id.as_ref(), shortcut.duration_minutes),
        (None, None)
    );
    assert_eq!(shortcut.accelerator, DEFAULT_GLOBAL_SHORTCUT_ACCEL);
    let sounds = AudioPrefs {
        chimes_enabled: true,
        chime_tone: ChimeTone::Gentle,
        chime_volume: DEFAULT_CHIME_VOLUME,
        ambient_sound: AmbientSound::BrownNoise,
        ambient_volume: DEFAULT_AMBIENT_VOLUME,
        ambient_auto_play: false,
        muted: false,
    };
    assert_eq!(defaults.audio, sounds);

    let old = read(r#"{"show_timer":false,"last_duration_minutes":30}"#);
    let expected = GuiPrefs {
        show_timer: false,
        last_duration_minutes: Some(30),
        ..defaults
    };
    assert_eq!(old, expected);

    // Parts of settings.
    let partial = read(
        r#"{"global_shortcut":{"enabled":true},"dnd":{"enabled":true},
            "audio":{"chime_tone":"marimba","ambient_auto_play":true,"chime_volume":150}}"#,
    );
    assert!(partial.dnd.enabled && !partial.dnd.pause_during_breaks);
    let shortcut = partial.global_shortcut;
    assert!(shortcut.enabled);
    assert_eq!(shortcut.accelerator, DEFAULT_GLOBAL_SHORTCUT_ACCEL);
    assert_eq!(shortcut.effective_duration_minutes(Some(35)), 35);
    assert_eq!(
        shortcut.effective_duration_minutes(None),
        DEFAULT_DURATION_MINUTES
    );
    let expected = AudioPrefs {
        chime_tone: ChimeTone::Marimba,
        chime_volume: MAX_AUDIO_VOLUME,
        ambient_auto_play: true,
        ..sounds
    };
    assert_eq!(partial.audio.normalized(), expected);
}

#[test]
fn a_change_keeps_the_other_settings() {
    let [started, shown, mini, hidden] = changed(
        r#"{"show_timer":false}"#,
        [
            |p| {
                p.last_block_id = Some("focus-1".into());
                p.last_duration_minutes = Some(25);
            },
            |p| (p.show_timer, p.setup_checklist_dismissed) = (true, true),
            |p| (p.mini_timer_enabled, p.mini_timer_auto_show) = (true, true),
            |p| p.mini_timer_enabled = false,
        ],
    );
    for prefs in [&started, &shown, &mini, &hidden] {
        assert_eq!(prefs.last_start(), (Some("focus-1".into()), 25));
    }
    assert!(!started.show_timer && !started.setup_checklist_dismissed);
    assert!(shown.show_timer && shown.setup_checklist_dismissed);
    assert!(mini.mini_timer_enabled && mini.mini_timer_auto_show);
    assert!(!hidden.mini_timer_enabled && hidden.mini_timer_auto_show);
    assert!(hidden.show_timer && hidden.setup_checklist_dismissed);
}

#[test]
fn stores_hooks_shortcut_dnd_and_sounds() {
    fn sounds() -> AudioPrefs {
        AudioPrefs {
            chimes_enabled: false,
            chime_tone: ChimeTone::Crisp,
            chime_volume: 90,
            ambient_sound: AmbientSound::SoftRain,
            ambient_volume: 55,
            ambient_auto_play: true,
            muted: true,
        }
    }
    let [stored] = changed(
        r#"{"show_timer":false,"last_duration_minutes":30}"#,
        [|p| {
            p.hooks.timeout_secs = clamp_hook_timeout(15);
            let mut hooks = HookSet::default();
            hooks.set_for("block_started", "  notify-send start  ".into());
            hooks.set_for("block_ended", "notify-send end".into());
            p.hooks.global = hooks.normalized();
            hooks.set_for("block_started", "echo block-start".into());
            p.hooks.blocks.insert("b-1".into(), hooks);
            p.global_shortcut = GlobalShortcutPrefs {
                enabled: true,
                block_id: Some("  work-block  ".into()),
                duration_minutes: Some(0),
                accelerator: " <Control><Shift>f ".into(),
            }
            .normalized();
            (p.dnd.enabled, p.dnd.pause_during_breaks) = (true, true);
            p.audio = sounds().normalized();
        }],
    );
    assert!(!stored.show_timer);
    assert_eq!(stored.last_duration_minutes, Some(30));
    assert_eq!(stored.hooks.effective_timeout_secs(), 15);
    let hooks = &stored.hooks.global;
    for (kind, command) in [
        ("block_started", Some("notify-send start")),
        ("block_ended", Some("notify-send end")),
        ("break_started", None),
    ] {
        assert_eq!(hooks.command_for(kind), command);
    }
    let own = stored.hooks.blocks["b-1"].command_for("block_started");
    assert_eq!(own, Some("echo block-start"));
    let shortcut = GlobalShortcutPrefs {
        enabled: true,
        block_id: Some("work-block".into()),
        duration_minutes: Some(MIN_DURATION_MINUTES),
        accelerator: "<Control><Shift>f".into(),
    };
    assert_eq!(stored.global_shortcut, shortcut);
    assert!(stored.dnd.enabled && stored.dnd.pause_during_breaks);
    assert_eq!(stored.audio, sounds());
}

#[test]
fn the_last_duration_stays_in_its_limits() {
    let mut prefs = GuiPrefs::default();
    assert_eq!(prefs.last_start(), (None, DEFAULT_DURATION_MINUTES));
    prefs.last_block_id = Some("deep-work".into());
    for (last, duration) in [
        (None, DEFAULT_DURATION_MINUTES),
        (Some(0), MIN_DURATION_MINUTES),
        (Some(1), 1),
        (Some(45), 45),
        (Some(MAX_DURATION_MINUTES), MAX_DURATION_MINUTES),
        (Some(MAX_DURATION_MINUTES + 1000), MAX_DURATION_MINUTES),
    ] {
        prefs.last_duration_minutes = last;
        assert_eq!(clamp_duration(last), duration);
        assert_eq!(prefs.last_start(), (Some("deep-work".into()), duration));
    }
}
