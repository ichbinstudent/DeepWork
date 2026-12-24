use deepwork_core::protocol::Event;

use super::*;

fn make_event(kind: &str, block_id: Option<&str>) -> Event {
    Event {
        seq: 1,
        ts: 100.0,
        kind: kind.to_string(),
        title: String::new(),
        body: String::new(),
        block_id: block_id.map(str::to_string),
        block_name: None,
    }
}

#[test]
fn chime_kind_maps_all_five_lifecycle_events_and_ignores_others() {
    assert_eq!(
        ChimeKind::from_event_kind("block_started"),
        Some(ChimeKind::BlockStarted)
    );
    assert_eq!(
        ChimeKind::from_event_kind("block_ended"),
        Some(ChimeKind::BlockEnded)
    );
    assert_eq!(
        ChimeKind::from_event_kind("break_started"),
        Some(ChimeKind::BreakStarted)
    );
    assert_eq!(
        ChimeKind::from_event_kind("break_ended"),
        Some(ChimeKind::BreakEnded)
    );
    assert_eq!(
        ChimeKind::from_event_kind("block_warning"),
        Some(ChimeKind::BlockWarning)
    );
    assert_eq!(
        ChimeKind::from_event_kind("freeze_warning"),
        Some(ChimeKind::BlockWarning)
    );
    assert_eq!(ChimeKind::from_event_kind("app_blocked"), None);
    assert_eq!(ChimeKind::from_event_kind("unknown"), None);
}

#[test]
fn synthesized_chimes_are_non_silent_bounded_and_distinct_for_work_and_break() {
    for tone in ChimeTone::ALL {
        let block_start = synthesize_chime(ChimeKind::BlockStarted, tone, 48_000, 0.8);
        let break_start = synthesize_chime(ChimeKind::BreakStarted, tone, 48_000, 0.8);
        let block_end = synthesize_chime(ChimeKind::BlockEnded, tone, 48_000, 0.8);
        let break_end = synthesize_chime(ChimeKind::BreakEnded, tone, 48_000, 0.8);
        let warning = synthesize_chime(ChimeKind::BlockWarning, tone, 48_000, 0.8);

        for buf in [&block_start, &break_start, &block_end, &break_end, &warning] {
            assert!(!buf.is_empty());
            assert!(
                buf.iter()
                    .all(|s| s.is_finite() && (-1.0..=1.0).contains(s))
            );
            let peak = buf.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
            assert!(
                peak > 0.05,
                "expected audible peak for {tone:?}, got {peak}"
            );
        }
        assert_ne!(block_start, break_start);
        assert_ne!(block_start, block_end);
        assert_ne!(break_start, break_end);
    }
}

#[test]
fn ambient_generators_produce_continuous_bounded_non_silent_audio() {
    for sound in AmbientSound::ALL {
        let mut generator = AmbientGenerator::new(48_000);
        generator.configure(sound, 0.7);
        let mut peak = 0.0_f32;
        let mut sum_sq = 0.0_f32;
        // Generate 0.5 seconds of continuous samples.
        for _ in 0..24_000 {
            let s = generator.next_sample();
            assert!(s.is_finite() && (-1.0..=1.0).contains(&s));
            peak = peak.max(s.abs());
            sum_sq += s * s;
        }
        let rms = (sum_sq / 24_000.0).sqrt();
        assert!(peak > 0.01, "expected audible peak for {sound:?}");
        assert!(rms > 0.002, "expected continuous RMS energy for {sound:?}");
    }
}

#[test]
fn mixer_overlays_chime_and_ambient_without_cutting_each_other_off() {
    let mut mixer = Mixer::new(48_000);
    mixer.set_ambient(AmbientSound::BrownNoise, 0.6);
    // Warm up ambient gain ramp.
    for _ in 0..4_000 {
        let _ = mixer.next_sample();
    }
    mixer.push_chime(ChimeKind::BlockStarted, ChimeTone::Gentle, 0.8);
    assert!(!mixer.is_idle());

    // Render 1 second: chime finishes while ambient keeps playing continuously.
    let mut mixed_peak = 0.0_f32;
    for _ in 0..48_000 {
        let s = mixer.next_sample();
        assert!(s.is_finite() && (-1.0..=1.0).contains(&s));
        mixed_peak = mixed_peak.max(s.abs());
    }
    assert!(mixed_peak > 0.1);
    assert!(
        mixer.chimes.is_empty(),
        "chime should finish within 1 second"
    );
    assert!(
        !mixer.is_idle(),
        "ambient soundscape must continue playing after chime ends"
    );

    // Turning ambient off smoothly ramps to silence and marks mixer idle.
    mixer.set_ambient(AmbientSound::BrownNoise, 0.0);
    for _ in 0..24_000 {
        let _ = mixer.next_sample();
    }
    assert!(mixer.is_idle());
}

#[test]
fn ambient_auto_transition_follows_lifecycle_events() {
    assert_eq!(ambient_auto_transition("block_started", false, false), None);
    assert_eq!(
        ambient_auto_transition("block_started", true, false),
        Some(true)
    );
    assert_eq!(
        ambient_auto_transition("break_started", true, false),
        Some(false)
    );
    assert_eq!(
        ambient_auto_transition("break_ended", true, false),
        Some(true)
    );
    assert_eq!(
        ambient_auto_transition("block_ended", true, false),
        Some(false)
    );
    // When another block is still actively enforcing, ending one block keeps ambient playing.
    assert_eq!(ambient_auto_transition("block_ended", true, true), None);
    assert_eq!(ambient_auto_transition("block_warning", true, false), None);
}

#[test]
fn controller_auto_plays_and_pauses_ambient_across_focus_and_break_events() {
    let controller = AudioController::new_for_test(AudioPrefs {
        ambient_auto_play: true,
        ..AudioPrefs::default()
    });
    assert!(!controller.is_ambient_playing());

    controller.handle_events(&[make_event("block_started", Some("b1"))], |_| false);
    assert!(controller.is_ambient_playing());

    controller.handle_events(&[make_event("break_started", Some("b1"))], |_| false);
    assert!(!controller.is_ambient_playing());

    controller.handle_events(&[make_event("break_ended", Some("b1"))], |_| false);
    assert!(controller.is_ambient_playing());

    // Another block still running -> keep playing.
    controller.handle_events(&[make_event("block_ended", Some("b1"))], |_| true);
    assert!(controller.is_ambient_playing());

    // Last block ends -> pause ambient.
    controller.handle_events(&[make_event("block_ended", Some("b2"))], |_| false);
    assert!(!controller.is_ambient_playing());
}

#[test]
fn controller_notifies_subscribers_on_mute_and_ambient_changes() {
    let controller = AudioController::new_for_test(AudioPrefs::default());
    let notifications = Rc::new(Cell::new(0usize));
    {
        let n = notifications.clone();
        controller.subscribe(move || n.set(n.get() + 1));
    }

    assert!(!controller.is_muted());
    assert!(controller.toggle_muted());
    assert!(controller.is_muted());
    assert_eq!(notifications.get(), 1);

    assert!(controller.toggle_ambient_playing());
    assert!(controller.is_ambient_playing());
    assert_eq!(notifications.get(), 2);

    controller.set_ambient_sound(AmbientSound::SoftRain);
    assert_eq!(controller.prefs().ambient_sound, AmbientSound::SoftRain);
    assert_eq!(notifications.get(), 3);
}
