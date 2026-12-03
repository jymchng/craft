//! Stepped-clock tests of the animation primitives and of the rule that
//! frames are only demanded while something real is moving.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use proptest::prelude::*;
use ratatui::style::{Color, Style};
use serde_json::json;

use super::*;
use crate::events::{ConnectionStatus, StreamEvent, TerminalEvent, TuiEvent};
use crate::testing::fixtures::{Harness, SES, item, session, sid, snapshot, turn};

const SPECS: AnimationSpecs = AnimationSpecs::RESEARCH;

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

fn text(spans: &[Span<'static>]) -> String {
    spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn the_spec_table_holds_the_recommended_values() {
    assert_eq!(SPECS.tick, ms(80));
    assert_eq!(SPECS.paint_cap, ms(33));
    assert_eq!(SPECS.spinner.unicode.len(), 10);
    assert_eq!(SPECS.spinner.interval * 10, ms(800), "a 800 ms loop");
    assert_eq!(SPECS.spinner.ascii_interval, ms(120));
    assert_eq!(SPECS.spinner.unfocused_interval, ms(320));
    assert_eq!((SPECS.sweep.band, SPECS.sweep.period), (4, ms(3_000)));
    assert_eq!((SPECS.sweep.cell, SPECS.sweep.cell_256), (ms(40), ms(80)));
    assert_eq!(SPECS.blink.half, ms(500));
    assert_eq!(
        (SPECS.flash.success, SPECS.flash.failure),
        (ms(240), ms(400))
    );
    assert_eq!(SPECS.toast.hint, ms(800));
    assert_eq!(
        (SPECS.toast.info, SPECS.toast.warning),
        (ms(4_000), ms(6_000))
    );
    assert_eq!((SPECS.caret.unicode, SPECS.caret.blink), ("▍", ms(530)));
    assert_eq!(SPECS.unfocused_after, ms(2_000));
    assert!(SPECS.spinner.ascii.iter().all(|glyph| glyph.is_ascii()));
}

#[test]
fn spinner_frame_n_shows_glyph_n() {
    let spec = &SPECS.spinner;
    // t = 0, 79 ms, 80 ms and the loop boundary.
    assert_eq!(spinner(spec, Level::Full, true, ms(0)), Some("⠋"));
    assert_eq!(spinner(spec, Level::Full, true, ms(79)), Some("⠋"));
    assert_eq!(spinner(spec, Level::Full, true, ms(80)), Some("⠙"));
    assert_eq!(spinner(spec, Level::Full, true, ms(799)), Some("⠏"));
    assert_eq!(spinner(spec, Level::Full, true, ms(800)), Some("⠋"));
    for (frame, glyph) in spec.unicode.iter().enumerate() {
        let elapsed = spec.interval * u32::try_from(frame).unwrap();
        assert_eq!(spinner(spec, Level::Full, true, elapsed), Some(*glyph));
    }
    // ASCII terminals get the ASCII cycle at its own pace.
    assert_eq!(spinner(spec, Level::Full, false, ms(119)), Some("-"));
    assert_eq!(spinner(spec, Level::Full, false, ms(120)), Some("\\"));
    // Unfocused: the same cycle, slowly.
    assert_eq!(spinner(spec, Level::Frozen, true, ms(319)), Some("⠋"));
    assert_eq!(spinner(spec, Level::Frozen, true, ms(320)), Some("⠙"));
    // Reduced motion: one static glyph. Off: no spinner at all.
    for elapsed in [ms(0), ms(80), ms(12_345)] {
        assert_eq!(spinner(spec, Level::Reduced, true, elapsed), Some("•"));
        assert_eq!(spinner(spec, Level::Reduced, false, elapsed), Some("*"));
        assert_eq!(spinner(spec, Level::Off, true, elapsed), None);
    }
}

#[test]
fn the_sweep_travels_left_to_right_then_rests() {
    let spec = &SPECS.sweep;
    let label = "waiting for model";
    let width = label.len();
    let depth = ColorDepth::Ansi256;
    assert_eq!(sweep_position(spec, depth, width, ms(0)), Some(0));
    assert_eq!(sweep_position(spec, depth, width, ms(79)), Some(0));
    assert_eq!(sweep_position(spec, depth, width, ms(80)), Some(1));
    // Twice as fast with 24-bit colour.
    assert_eq!(
        sweep_position(spec, ColorDepth::TrueColor, width, ms(80)),
        Some(2)
    );
    // It leaves past the right edge and rests until the next period.
    let done = spec.cell_256 * u32::try_from(width + usize::from(spec.band)).unwrap();
    assert_eq!(sweep_position(spec, depth, width, done), None);
    assert_eq!(
        sweep_position(spec, depth, width, spec.period - ms(1)),
        None
    );
    assert_eq!(sweep_position(spec, depth, width, spec.period), Some(0));
    // Off without enough colours.
    for depth in [ColorDepth::Ansi16, ColorDepth::None] {
        assert_eq!(sweep_position(spec, depth, width, ms(80)), None);
    }

    let base = Style::default().fg(Color::Rgb(100, 100, 100));
    let glow = Style::default().fg(Color::Rgb(250, 250, 250));
    let lit = |elapsed: Duration| -> Vec<usize> {
        let spans = sweep(label, base, glow, spec, Level::Full, depth, elapsed);
        assert_eq!(text(&spans), label, "the text itself never changes");
        let mut column = 0;
        let mut lit = Vec::new();
        for span in spans {
            for _ in span.content.chars() {
                if span.style != base {
                    lit.push(column);
                }
                column += 1;
            }
        }
        lit
    };
    assert_eq!(lit(ms(0)), [0]);
    assert_eq!(lit(ms(80 * 5)), [3, 4, 5], "three cells with 256 colours");
    assert_eq!(lit(ms(80 * 10)), [8, 9, 10], "it moves right");
    assert!(lit(spec.period - ms(1)).is_empty(), "resting");
}

#[test]
fn the_sweep_degrades_with_colour_depth_and_level() {
    let spec = &SPECS.sweep;
    let base = Style::default().fg(Color::Rgb(100, 100, 100));
    let glow = Style::default().fg(Color::Rgb(200, 200, 200));
    let styles = |depth, level, elapsed| -> Vec<Style> {
        sweep("abcdefghijklmnop", base, glow, spec, level, depth, elapsed)
            .into_iter()
            .map(|span| span.style)
            .collect()
    };
    // 24-bit: a gradient over four cells, so intermediate colours appear.
    let gradient = styles(ColorDepth::TrueColor, Level::Full, ms(40 * 8));
    let mut colours: Vec<String> = gradient.iter().map(|s| format!("{:?}", s.fg)).collect();
    colours.sort();
    colours.dedup();
    assert!(colours.len() >= 3, "{colours:?}");
    // 256 colours: the band takes the glow style, nothing in between.
    let stepped = styles(ColorDepth::Ansi256, Level::Full, ms(80 * 8));
    assert!(stepped.iter().all(|s| *s == base || *s == base.patch(glow)));
    assert!(stepped.contains(&base.patch(glow)));
    // 16 colours and monochrome: off.
    for depth in [ColorDepth::Ansi16, ColorDepth::None] {
        assert_eq!(styles(depth, Level::Full, ms(80 * 8)), [base]);
    }
    // Frozen, reduced and off: no sweep.
    for level in [Level::Frozen, Level::Reduced, Level::Off] {
        assert_eq!(styles(ColorDepth::TrueColor, level, ms(40 * 8)), [base]);
    }
}

#[test]
fn blink_flash_and_caret() {
    let half = SPECS.blink.half;
    assert!(blink(&SPECS.blink, Level::Full, ms(0)));
    assert!(blink(&SPECS.blink, Level::Full, half - ms(1)));
    assert!(!blink(&SPECS.blink, Level::Full, half));
    assert!(blink(&SPECS.blink, Level::Full, half * 2));
    for level in [Level::Frozen, Level::Reduced, Level::Off] {
        assert!(
            blink(&SPECS.blink, level, half),
            "stays in its visible state"
        );
    }

    // The flash is steady for its duration; a failure flashes longer.
    let spec = &SPECS.flash;
    assert!(flash(spec, Level::Full, ms(0), false));
    assert!(flash(spec, Level::Full, ms(239), false));
    assert!(!flash(spec, Level::Full, ms(240), false));
    assert!(flash(spec, Level::Full, ms(399), true));
    assert!(!flash(spec, Level::Full, ms(400), true));
    for level in [Level::Frozen, Level::Reduced, Level::Off] {
        assert!(!flash(spec, level, ms(0), true));
    }

    // The caret is on for 530 ms after text arrived, then blinks.
    let spec = &SPECS.caret;
    assert_eq!(caret(spec, Level::Full, true, ms(0)), "▍");
    assert_eq!(caret(spec, Level::Full, true, ms(529)), "▍");
    assert_eq!(caret(spec, Level::Full, true, ms(530)), " ");
    assert_eq!(caret(spec, Level::Full, true, ms(1_060)), "▍");
    assert_eq!(caret(spec, Level::Full, false, ms(0)), "_");
    for level in [Level::Frozen, Level::Reduced, Level::Off] {
        assert_eq!(caret(spec, level, true, ms(530)), "▍", "steady");
    }
}

#[test]
fn counters_show_the_real_value_and_easing_never_overshoots() {
    let full = Level::Full;
    assert_eq!(
        counter(&SPECS.counter, full, 100, 200, ms(0)),
        200,
        "no easing"
    );
    let eased = CounterSpec { ease: ms(300) };
    assert_eq!(counter(&eased, full, 100, 200, ms(0)), 100);
    assert_eq!(counter(&eased, full, 100, 200, ms(300)), 200);
    let mut previous = 100;
    for step in 0..=10 {
        let value = counter(&eased, full, 100, 200, ms(30 * step));
        assert!((previous..=200).contains(&value), "{value}");
        previous = value;
    }
    assert_eq!(counter(&eased, Level::Reduced, 100, 200, ms(0)), 200);
}

#[test]
fn elapsed_labels() {
    assert_eq!(elapsed_label(ms(0)), "0s");
    assert_eq!(elapsed_label(ms(12_900)), "12s");
    assert_eq!(elapsed_label(Duration::from_secs(65)), "1m 05s");
    assert_eq!(elapsed_label(Duration::from_secs(3_725)), "1h 02m");
}

#[test]
fn modes_parse_and_adapt_to_the_terminal() {
    assert_eq!(AnimationMode::parse("Full"), Some(AnimationMode::Full));
    assert_eq!(
        AnimationMode::parse(" reduced "),
        Some(AnimationMode::Reduced)
    );
    assert_eq!(AnimationMode::parse("off"), Some(AnimationMode::Off));
    assert_eq!(AnimationMode::parse("fast"), None);
    let full = AnimationMode::Full;
    assert_eq!(full.for_terminal(true, true), AnimationMode::Full);
    assert_eq!(full.for_terminal(false, true), AnimationMode::Reduced);
    assert_eq!(full.for_terminal(true, false), AnimationMode::Reduced);
    assert_eq!(
        AnimationMode::Off.for_terminal(true, true),
        AnimationMode::Off,
        "a configured mode is never raised"
    );
}

#[test]
fn the_clock_only_moves_when_it_is_advanced_and_freezes_unfocused() {
    let mut state = AnimationState::default();
    assert_eq!(
        (state.elapsed, state.level()),
        (Duration::ZERO, Level::Full)
    );
    state.advance(ms(80));
    state.advance(ms(80));
    assert_eq!(state.elapsed, ms(160));
    state.hold(ms(400));
    assert_eq!(state.hold_until, ms(560));
    // Two seconds without focus freeze everything but the spinner.
    state.set_focused(false);
    assert_eq!(state.level(), Level::Full);
    state.advance(SPECS.unfocused_after - ms(1));
    assert_eq!(state.level(), Level::Full);
    state.advance(ms(1));
    assert_eq!(state.level(), Level::Frozen);
    state.set_focused(true);
    assert_eq!(state.level(), Level::Full);
    // Outside full mode nothing is held.
    let mut reduced = AnimationState {
        mode: AnimationMode::Reduced,
        ..AnimationState::default()
    };
    reduced.hold(ms(500));
    assert_eq!(reduced.hold_until, Duration::ZERO);
    assert_eq!(reduced.level(), Level::Reduced);
}

fn tool(status: &str) -> serde_json::Value {
    json!({"item": item(SES, "itm_1", 1, "tool_call", status,
        json!({"tool_call_id": "c1", "tool_name": "bash", "arguments": {}}))})
}

fn running_harness() -> Harness {
    let mut h = Harness::new();
    h.open(snapshot(session(SES, "Animated", "running"), 0));
    h.emit(
        "turn.started",
        json!({"turn": turn(SES, "trn_1", 1, "running")}),
    );
    h
}

#[test]
fn activity_labels_are_literal_and_follow_the_events() {
    let mut h = Harness::new();
    assert_eq!(activity(&h.state), None);
    h.open_default();
    assert_eq!(activity(&h.state), None, "an idle session");

    let mut h = running_harness();
    assert_eq!(activity(&h.state).unwrap().label(), "waiting for model");
    h.emit("item.started", tool("in_progress"));
    assert_eq!(activity(&h.state).unwrap().label(), "running bash");
    h.emit("item.completed", tool("completed"));
    h.emit(
        "item.started",
        json!({"item": item(SES, "itm_2", 2, "assistant_message", "in_progress",
            json!({"text": ""}))}),
    );
    assert_eq!(activity(&h.state).unwrap().label(), "responding");
    // Waiting for a person is not activity: it does not spin.
    h.emit(
        "permission.requested",
        json!({"approval": crate::testing::fixtures::approval(SES, "apr_1", "rm -rf build")}),
    );
    let waiting = activity(&h.state).unwrap();
    assert_eq!(waiting.label(), "waiting for approval");
    assert!(!waiting.spins());
    assert!(!motions(&h.state).contains(&Motion::TurnRunning));
}

#[test]
fn an_idle_screen_demands_no_frame_and_real_work_does() {
    let mut h = Harness::new();
    assert_eq!(demand(&h.state), None, "no session");
    h.open_default();
    assert_eq!(motions(&h.state), [], "an idle session");
    assert_eq!(demand(&h.state), None);

    // Within one event of `turn.started` a frame is demanded.
    let mut h = running_harness();
    assert_eq!(motions(&h.state), [Motion::TurnRunning]);
    assert_eq!(demand(&h.state), Some(SPECS.tick));
    h.emit("item.started", tool("in_progress"));
    assert!(motions(&h.state).contains(&Motion::Working));
    // The tool and the turn end: motion stops in that frame, except for the
    // brief flash that marks the completion.
    h.emit("item.completed", tool("completed"));
    h.emit(
        "turn.completed",
        json!({"turn": turn(SES, "trn_1", 1, "completed")}),
    );
    assert_eq!(motions(&h.state), [Motion::Flash]);
    let hold = h.state.ui.animation.hold_until;
    assert!(hold <= SPECS.flash.failure + SPECS.tick);
    h.event(TuiEvent::Frame(hold));
    assert_eq!(motions(&h.state), [], "the flash is over");
    assert_eq!(demand(&h.state), None);
}

#[test]
fn modes_focus_and_reconnects_decide_the_demand() {
    let mut h = running_harness();
    for mode in [AnimationMode::Reduced, AnimationMode::Off] {
        h.state.ui.animation.mode = mode;
        assert_eq!(
            demand(&h.state),
            None,
            "{mode:?}: static, nothing scheduled"
        );
    }
    h.state.ui.animation.mode = AnimationMode::Full;
    h.state.ui.animation.slow_link = true;
    assert_eq!(demand(&h.state), Some(SPECS.slow_tick));
    h.state.ui.animation.slow_link = false;
    // Unfocused: after two seconds only the slow spinner is left.
    h.event(TuiEvent::Terminal(TerminalEvent::FocusLost));
    assert_eq!(demand(&h.state), Some(SPECS.tick));
    h.event(TuiEvent::Frame(SPECS.unfocused_after));
    assert_eq!(demand(&h.state), Some(SPECS.spinner.unfocused_interval));
    assert_eq!(motions(&h.state), [Motion::TurnRunning]);
    h.event(TuiEvent::Terminal(TerminalEvent::FocusGained));
    assert_eq!(demand(&h.state), Some(SPECS.tick));

    // Replaying history: only the replay indicator moves.
    h.stream(&sid(SES), StreamEvent::Reconnected { resumed_after: 1 });
    assert_eq!(motions(&h.state), [Motion::Reconnecting]);
    assert_eq!(activity(&h.state).unwrap().label(), "replaying events");
    h.stream(&sid(SES), StreamEvent::Live { head_sequence: 1 });
    assert_eq!(motions(&h.state), [Motion::TurnRunning]);

    let mut idle = Harness::new();
    idle.open_default();
    idle.event(TuiEvent::Connection(ConnectionStatus::Reconnecting {
        attempt: 2,
        cause: "reset".into(),
    }));
    assert_eq!(motions(&idle.state), [Motion::Reconnecting]);
    idle.event(TuiEvent::Connection(ConnectionStatus::Connected));
    assert_eq!(demand(&idle.state), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever the clock, the mode and the focus: a session in which
    /// nothing runs, streams, recovers or reconnects never asks for a frame,
    /// and frames alone never create a demand.
    #[test]
    fn no_active_animation_means_no_tick(
        frames in proptest::collection::vec(1u64..5_000, 0..20),
        mode in prop_oneof![
            Just(AnimationMode::Full),
            Just(AnimationMode::Reduced),
            Just(AnimationMode::Off)
        ],
        focused in any::<bool>(),
        status in prop_oneof![
            Just("created"), Just("completed"), Just("interrupted"), Just("failed")
        ],
        messages in 0u64..6,
    ) {
        let mut h = Harness::new();
        h.state.ui.animation.mode = mode;
        h.open(snapshot(session(SES, "Quiet", status), 0));
        if !focused {
            h.event(TuiEvent::Terminal(TerminalEvent::FocusLost));
        }
        for n in 0..messages {
            h.emit("item.completed", json!({"item": item(
                SES, &format!("itm_{n}"), n + 1, "assistant_message", "completed",
                json!({"text": "done"}))}));
        }
        // Let any completion flash run out, then keep stepping.
        let hold = h.state.ui.animation.hold_until;
        h.event(TuiEvent::Frame(hold));
        for millis in frames {
            prop_assert_eq!(demand(&h.state), None);
            prop_assert!(motions(&h.state).is_empty());
            h.event(TuiEvent::Frame(ms(millis)));
        }
        prop_assert_eq!(demand(&h.state), None);
    }
}
