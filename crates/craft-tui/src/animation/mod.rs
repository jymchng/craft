//! Motion: one clock, a table of specs, and pure primitives.
//!
//! The numbers and rules here are the recommendations of
//! `docs/tui/animation-research.md` §8 ("Recommended Craft animation
//! system"); the table lives in [`AnimationSpecs::RESEARCH`].
//!
//! * **One clock.** [`AnimationState::elapsed`] is the only time an animation
//!   reads. The event loop owns it: it schedules a frame only while
//!   [`demand`] reports an active animation and advances the clock with a
//!   `TuiEvent::Frame` carrying the time that really passed (a late frame
//!   shows the correct later phase; nothing queues). An idle screen arms no
//!   animation timer and paints nothing. Tests inject time the same way
//!   (`App::advance`), so a frame is reproducible.
//! * **Bound to real state.** [`motions`] derives "is anything moving" from
//!   the projection of server state (a turn is running, an item is being
//!   written, a tool is executing, the runtime is recovering, the connection
//!   is being re-established) and from the completion flash the dispatcher
//!   stamps on the clock. It never invents activity, motion stops in the
//!   frame the state ends, and while history is replayed after an attach or
//!   a reconnect only the "replaying" indicator moves.
//! * **Pure primitives.** [`spinner`], [`sweep`], [`blink`], [`flash`],
//!   [`caret`], [`counter`] and [`elapsed_label`] are functions of
//!   `(spec, level, elapsed)`; they do no I/O and read no clock. Elapsed
//!   *times* shown to the user (the running turn, a running tool) come from
//!   server timestamps and the wall clock of the state, so two clients show
//!   the same number.
//! * **Data, not code.** Every interval, duration, width and glyph cycle is a
//!   field of [`AnimationSpecs`]. Colours never appear here: callers pass
//!   theme tokens.
//! * **Degradation.** [`AnimationMode::Reduced`] makes every indicator
//!   static (the elapsed counter keeps updating: it is information);
//!   [`AnimationMode::Off`] additionally drops the dedicated reduced-motion
//!   glyph so the output is exactly the static rendering. `Full` becomes
//!   `Reduced` on terminals without colour or Unicode. A window that lost
//!   the focus for [`AnimationSpecs::unfocused_after`] freezes sweep, blink
//!   and caret and slows the spinner. A slow link widens the tick and drops
//!   the sweep.
//!
//! The glyphs and labels are Craft's own and deliberately plain.

use std::time::Duration;

use ratatui::style::{Color, Style};
use ratatui::text::Span;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::state::{AppState, StreamLink, TextPhase};
use crate::themes::ColorDepth;
use craft_protocol::dto::{RuntimeStatus, SessionStatus};

/// How much motion the interface shows (configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AnimationMode {
    /// Everything.
    #[default]
    Full,
    /// Static indicators; only the elapsed counter updates.
    Reduced,
    /// Static glyphs and text; output does not depend on the animation clock.
    Off,
}

impl AnimationMode {
    /// Parses `full`, `reduced` or `off`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "full" => Some(Self::Full),
            "reduced" => Some(Self::Reduced),
            "off" | "none" => Some(Self::Off),
            _ => None,
        }
    }

    /// Configuration name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Reduced => "reduced",
            Self::Off => "off",
        }
    }

    /// The mode a terminal can actually show: sweeps and flashes need colour
    /// and the glyph cycles need Unicode, so `Full` becomes `Reduced` without
    /// either. A configured `Reduced` or `Off` is never raised.
    #[must_use]
    pub const fn for_terminal(self, color: bool, unicode: bool) -> Self {
        match self {
            Self::Full if !color || !unicode => Self::Reduced,
            other => other,
        }
    }
}

/// What may move right now: the configured mode narrowed by focus and link
/// quality. Every primitive takes a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    /// Everything moves.
    Full,
    /// Only the spinner moves, slowly (the window is unfocused): sweep,
    /// blink and caret stay in their visible state.
    Frozen,
    /// Nothing moves; indicators use their reduced-motion glyph.
    Reduced,
    /// Nothing moves; indicators use their plain static glyph.
    Off,
}

/// A glyph cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpinnerSpec {
    /// Frames for Unicode terminals.
    pub unicode: &'static [&'static str],
    /// Frames for ASCII terminals.
    pub ascii: &'static [&'static str],
    /// Time per Unicode frame.
    pub interval: Duration,
    /// Time per ASCII frame.
    pub ascii_interval: Duration,
    /// Time per frame while the window is unfocused.
    pub unfocused_interval: Duration,
    /// Static glyph for reduced motion, Unicode.
    pub reduced_unicode: &'static str,
    /// Static glyph for reduced motion, ASCII.
    pub reduced_ascii: &'static str,
}

/// A soft highlight that travels across a label from left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepSpec {
    /// Width of the highlight in cells.
    pub band: u16,
    /// Time per cell with 24-bit colour.
    pub cell: Duration,
    /// Time per cell with 256 colours.
    pub cell_256: Duration,
    /// One sweep starts every period.
    pub period: Duration,
}

/// The two-state alternation of an "in progress" marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlinkSpec {
    /// Time in each state.
    pub half: Duration,
}

/// The brief emphasis when work ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlashSpec {
    /// Duration after a success.
    pub success: Duration,
    /// Duration after a failure.
    pub failure: Duration,
}

/// How long notifications stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToastSpec {
    /// Double-press hints ("press again to leave"); also the window in which
    /// the second press counts.
    pub hint: Duration,
    /// Information and success.
    pub info: Duration,
    /// Warnings. Errors stay until dismissed.
    pub warning: Duration,
}

/// The caret at the end of text that is being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaretSpec {
    /// Caret for Unicode terminals.
    pub unicode: &'static str,
    /// Caret for ASCII terminals.
    pub ascii: &'static str,
    /// Time on and time off. It stays on while text arrives faster.
    pub blink: Duration,
}

/// Counters show the value of an event; easing is optional.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterSpec {
    /// Time to reach a new value (zero: no easing).
    pub ease: Duration,
}

/// Every animation parameter of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimationSpecs {
    /// Animation tick.
    pub tick: Duration,
    /// Animation tick on a slow link.
    pub slow_tick: Duration,
    /// Shortest time between two paints (content redraw cap).
    pub paint_cap: Duration,
    /// How long the window must be unfocused before motion freezes.
    pub unfocused_after: Duration,
    /// Spinner of running turns, recovery and reconnects.
    pub spinner: SpinnerSpec,
    /// Spinner of running rows in the agent hub: slower than the
    /// conversation's (one shared phase for every row; at most
    /// `state::hub::MAX_ANIMATED_ROWS` rows move).
    pub hub_spinner: SpinnerSpec,
    /// Sweep over the activity label.
    pub sweep: SweepSpec,
    /// Marker of a running tool.
    pub blink: BlinkSpec,
    /// Completion flash.
    pub flash: FlashSpec,
    /// Notification lifetimes.
    pub toast: ToastSpec,
    /// Streaming caret.
    pub caret: CaretSpec,
    /// Counter easing.
    pub counter: CounterSpec,
}

impl AnimationSpecs {
    /// The values recommended by `docs/tui/animation-research.md` §8.2, §8.3
    /// and §8.5 (derived from the measurements in that study).
    pub const RESEARCH: Self = Self {
        tick: Duration::from_millis(80),
        slow_tick: Duration::from_millis(160),
        paint_cap: Duration::from_millis(33),
        unfocused_after: Duration::from_secs(2),
        spinner: SpinnerSpec {
            unicode: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
            ascii: &["-", "\\", "|", "/"],
            interval: Duration::from_millis(80),
            ascii_interval: Duration::from_millis(120),
            unfocused_interval: Duration::from_millis(320),
            reduced_unicode: "•",
            reduced_ascii: "*",
        },
        hub_spinner: SpinnerSpec {
            unicode: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
            ascii: &["-", "\\", "|", "/"],
            interval: Duration::from_millis(160),
            ascii_interval: Duration::from_millis(240),
            unfocused_interval: Duration::from_millis(320),
            reduced_unicode: "•",
            reduced_ascii: "*",
        },
        sweep: SweepSpec {
            band: 4,
            cell: Duration::from_millis(40),
            cell_256: Duration::from_millis(80),
            period: Duration::from_secs(3),
        },
        blink: BlinkSpec {
            half: Duration::from_millis(500),
        },
        flash: FlashSpec {
            success: Duration::from_millis(240),
            failure: Duration::from_millis(400),
        },
        toast: ToastSpec {
            hint: Duration::from_millis(800),
            info: Duration::from_secs(4),
            warning: Duration::from_secs(6),
        },
        caret: CaretSpec {
            unicode: "▍",
            ascii: "_",
            blink: Duration::from_millis(530),
        },
        counter: CounterSpec {
            ease: Duration::ZERO,
        },
    };
}

impl Default for AnimationSpecs {
    fn default() -> Self {
        Self::RESEARCH
    }
}

/// The animation clock and what the dispatcher stamps on it. Part of the UI
/// state; advanced only by frame events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnimationState {
    /// Effective mode (configuration reduced by the terminal's abilities).
    pub mode: AnimationMode,
    /// Time accumulated by frame events.
    pub elapsed: Duration,
    /// The parameter table.
    pub specs: AnimationSpecs,
    /// A completion flash keeps frames coming until this clock reading.
    pub hold_until: Duration,
    /// Clock reading when the window lost the focus.
    pub unfocused_since: Option<Duration>,
    /// Paints have been slower than the tick: widen it and drop the sweep.
    pub slow_link: bool,
}

impl AnimationState {
    /// Advances the clock by `delta`.
    pub fn advance(&mut self, delta: Duration) {
        self.elapsed = self.elapsed.saturating_add(delta);
    }

    /// Keeps frames coming for `duration` from now (a flash started).
    pub fn hold(&mut self, duration: Duration) {
        if self.mode == AnimationMode::Full {
            self.hold_until = self.hold_until.max(self.elapsed.saturating_add(duration));
        }
    }

    /// Time since `stamp`, or `None` when there is no stamp.
    #[must_use]
    pub fn since(&self, stamp: Option<Duration>) -> Option<Duration> {
        stamp.map(|at| self.elapsed.saturating_sub(at))
    }

    /// Notes a focus change of the terminal window.
    pub fn set_focused(&mut self, focused: bool) {
        self.unfocused_since = if focused { None } else { Some(self.elapsed) };
    }

    /// What may move right now.
    #[must_use]
    pub fn level(&self) -> Level {
        match self.mode {
            AnimationMode::Off => Level::Off,
            AnimationMode::Reduced => Level::Reduced,
            AnimationMode::Full => {
                let frozen = self
                    .since(self.unfocused_since)
                    .is_some_and(|away| away >= self.specs.unfocused_after);
                if frozen { Level::Frozen } else { Level::Full }
            }
        }
    }
}

/// Why frames are needed right now. Each variant names the real state the
/// motion is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Motion {
    /// A turn of the open session is running (spinner, sweep).
    TurnRunning,
    /// An item is being written (streaming caret).
    Streaming,
    /// A tool, command or child agent is executing (blinking marker).
    Working,
    /// The runtime is recovering (spinner).
    Recovering,
    /// The connection or the event stream is being re-established, or
    /// history is being replayed (spinner).
    Reconnecting,
    /// A completion flash stamped by the dispatcher is still showing.
    Flash,
    /// Running rows of the agent hub with fresh activity (shared phase).
    HubRows,
}

/// What the open session is doing, as a literal label for the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activity {
    /// The stream is being re-established or history replayed.
    Reconnecting(&'static str),
    /// The runtime is recovering.
    Recovering,
    /// The session is blocked on an approval decision: steady, not moving.
    WaitingForApproval,
    /// A tool is running.
    Running(String),
    /// A reasoning item is open.
    Reasoning,
    /// Assistant text is arriving.
    Responding,
    /// A turn is running and nothing has been produced yet.
    WaitingForModel,
}

impl Activity {
    /// The literal, lower-case label.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Reconnecting(label) => (*label).to_owned(),
            Self::Recovering => "recovering runtime".to_owned(),
            Self::WaitingForApproval => "waiting for approval".to_owned(),
            Self::Running(tool) => format!("running {tool}"),
            Self::Reasoning => "reasoning".to_owned(),
            Self::Responding => "responding".to_owned(),
            Self::WaitingForModel => "waiting for model".to_owned(),
        }
    }

    /// Whether a spinner belongs to it (nothing spins while the session
    /// waits for a person).
    #[must_use]
    pub const fn spins(&self) -> bool {
        !matches!(self, Self::WaitingForApproval)
    }
}

fn replaying(state: &AppState) -> Option<&'static str> {
    if matches!(
        state.client.connection,
        crate::events::ConnectionStatus::Reconnecting { .. }
    ) {
        return Some("reconnecting");
    }
    match state.client.link() {
        Some(StreamLink::Reconnecting { .. }) => Some("reconnecting"),
        Some(StreamLink::Replaying) => Some("replaying events"),
        _ => None,
    }
}

/// The activity of the open session, from its projection. `None` when it is
/// idle.
#[must_use]
pub fn activity(state: &AppState) -> Option<Activity> {
    if let Some(label) = replaying(state) {
        return Some(Activity::Reconnecting(label));
    }
    let view = state.view()?;
    let recovering = view.session.status == SessionStatus::Recovering
        || view
            .runtime
            .as_ref()
            .is_some_and(|runtime| runtime.status == RuntimeStatus::Recovering);
    if recovering {
        return Some(Activity::Recovering);
    }
    if !view.pending_approvals.is_empty()
        || view.session.status == SessionStatus::WaitingForApproval
    {
        return Some(Activity::WaitingForApproval);
    }
    view.running_turn()?;
    use craft_protocol::dto::ItemKind;
    for item in view.items.iter().rev().take(64).filter(|i| i.in_progress()) {
        match item.item.kind {
            ItemKind::ToolCall => {
                let tool = item
                    .item
                    .payload
                    .get("tool_name")
                    .and_then(|name| name.as_str())
                    .unwrap_or("tool");
                return Some(Activity::Running(tool.to_owned()));
            }
            ItemKind::CommandExecution => return Some(Activity::Running("command".to_owned())),
            ItemKind::AgentDelegation => return Some(Activity::Running("agent".to_owned())),
            ItemKind::ReasoningSummary => return Some(Activity::Reasoning),
            ItemKind::AssistantMessage => return Some(Activity::Responding),
            _ => {}
        }
    }
    Some(Activity::WaitingForModel)
}

/// The motions bound to the current state. Empty when nothing moves: then no
/// frame is scheduled.
#[must_use]
pub fn motions(state: &AppState) -> Vec<Motion> {
    let animation = &state.ui.animation;
    let level = animation.level();
    let mut out = Vec::new();
    if matches!(level, Level::Off | Level::Reduced) {
        return out;
    }
    let full = level == Level::Full;
    // While history is replayed nothing but the replay indicator moves, so
    // that old transitions are not shown as motion.
    if replaying(state).is_some() {
        out.push(Motion::Reconnecting);
        return out;
    }
    if let Some(view) = state.view() {
        match activity(state) {
            Some(Activity::Recovering) => out.push(Motion::Recovering),
            Some(Activity::WaitingForApproval) | None => {}
            Some(_) => out.push(Motion::TurnRunning),
        }
        if full && view.running_turn().is_some() {
            let mut streaming = false;
            let mut working = false;
            for item in view.items.iter().rev().take(64).filter(|i| i.in_progress()) {
                if item.phase == TextPhase::Streaming {
                    streaming = true;
                } else if !matches!(
                    item.item.kind,
                    craft_protocol::dto::ItemKind::AssistantMessage
                        | craft_protocol::dto::ItemKind::UserMessage
                        | craft_protocol::dto::ItemKind::ApprovalRequest
                ) {
                    working = true;
                }
            }
            if streaming {
                out.push(Motion::Streaming);
            }
            if working && view.pending_approvals.is_empty() {
                out.push(Motion::Working);
            }
        }
    }
    if full && animation.elapsed < animation.hold_until {
        out.push(Motion::Flash);
    }
    if !crate::screens::agents::layout::animated(state).is_empty() {
        out.push(Motion::HubRows);
    }
    out
}

/// The delay until the next animation frame, or `None` when no animation is
/// active (mode off or reduced, or nothing bound to a moving state).
#[must_use]
pub fn demand(state: &AppState) -> Option<Duration> {
    let motions = motions(state);
    if motions.is_empty() {
        return None;
    }
    let animation = &state.ui.animation;
    let specs = &animation.specs;
    // The hub's rows step more slowly than the conversation: when they are
    // the only motion, frames follow their interval (one paint per step).
    if motions == [Motion::HubRows] {
        let hub = &specs.hub_spinner;
        let step = if state.ui.terminal.capabilities.unicode {
            hub.interval
        } else {
            hub.ascii_interval
        };
        return Some(match animation.level() {
            Level::Frozen => hub.unfocused_interval,
            _ if animation.slow_link => hub.unfocused_interval.max(step),
            _ => step,
        });
    }
    Some(match animation.level() {
        Level::Frozen => specs.spinner.unfocused_interval,
        _ if animation.slow_link => specs.slow_tick,
        _ => specs.tick,
    })
}

fn phase(elapsed: Duration, interval: Duration) -> u128 {
    elapsed.as_millis() / interval.as_millis().max(1)
}

/// The spinner frame at `elapsed`: the cycle while it may move (slowly when
/// frozen), the reduced-motion glyph in reduced mode, `None` when animation
/// is off (the caller shows its plain static glyph).
#[must_use]
pub fn spinner(
    spec: &SpinnerSpec,
    level: Level,
    unicode: bool,
    elapsed: Duration,
) -> Option<&'static str> {
    let (frames, interval) = if unicode {
        (spec.unicode, spec.interval)
    } else {
        (spec.ascii, spec.ascii_interval)
    };
    let interval = match level {
        Level::Full => interval,
        Level::Frozen => spec.unfocused_interval,
        Level::Reduced => {
            return Some(if unicode {
                spec.reduced_unicode
            } else {
                spec.reduced_ascii
            });
        }
        Level::Off => return None,
    };
    if frames.is_empty() {
        return None;
    }
    let index = usize::try_from(phase(elapsed, interval) % frames.len() as u128).unwrap_or(0);
    frames.get(index).copied()
}

fn blend(from: (u8, u8, u8), to: (u8, u8, u8), amount: f32) -> Color {
    let mix = |a: u8, b: u8| -> u8 {
        let value = f32::from(a) + (f32::from(b) - f32::from(a)) * amount.clamp(0.0, 1.0);
        // The value is within 0..=255 by construction.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            value.round() as u8
        }
    };
    Color::Rgb(mix(from.0, to.0), mix(from.1, to.1), mix(from.2, to.2))
}

/// The cell under the leading edge of the sweep at `elapsed`, or `None`
/// while it rests. The highlight enters at the left edge, moves one cell per
/// step and leaves past the right edge; one sweep starts every period.
#[must_use]
pub fn sweep_position(
    spec: &SweepSpec,
    depth: ColorDepth,
    width: usize,
    elapsed: Duration,
) -> Option<usize> {
    let cell = match depth {
        ColorDepth::TrueColor => spec.cell,
        ColorDepth::Ansi256 => spec.cell_256,
        ColorDepth::Ansi16 | ColorDepth::None => return None,
    };
    if width == 0 || cell.is_zero() || spec.period.is_zero() {
        return None;
    }
    let in_period = elapsed.as_millis() % spec.period.as_millis();
    let step = usize::try_from(in_period / cell.as_millis()).unwrap_or(usize::MAX);
    (step < width + usize::from(spec.band)).then_some(step)
}

/// `text` with the sweep highlight at its position for `elapsed`.
///
/// * 24-bit colour, both styles with RGB foregrounds: the band blends from
///   `base` to `glow` and back.
/// * 256 colours: the cells of the band (one fewer) take `glow`.
/// * 16 colours, no colour, or any level but `Full`: one span in `base`.
#[must_use]
pub fn sweep(
    text: &str,
    base: Style,
    glow: Style,
    spec: &SweepSpec,
    level: Level,
    depth: ColorDepth,
    elapsed: Duration,
) -> Vec<Span<'static>> {
    let plain = || vec![Span::styled(text.to_owned(), base)];
    if level != Level::Full {
        return plain();
    }
    let width = UnicodeWidthStr::width(text);
    let Some(head) = sweep_position(spec, depth, width, elapsed) else {
        return plain();
    };
    let band = match depth {
        ColorDepth::TrueColor => usize::from(spec.band),
        _ => usize::from(spec.band).saturating_sub(1).max(1),
    };
    let gradient = match (depth, base.fg, glow.fg) {
        (ColorDepth::TrueColor, Some(Color::Rgb(r, g, b)), Some(Color::Rgb(gr, gg, gb))) => {
            Some(((r, g, b), (gr, gg, gb)))
        }
        _ => None,
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut column = 0usize;
    for grapheme in text.graphemes(true) {
        let cells = UnicodeWidthStr::width(grapheme);
        // `head` is the leading cell; the band trails behind it.
        let behind = head.checked_sub(column).filter(|distance| *distance < band);
        let style = match (behind, gradient) {
            (None, _) => base,
            (Some(distance), Some((from, to))) => {
                // Brightest in the middle of the band.
                #[allow(clippy::cast_precision_loss)]
                let centre = (band as f32 - 1.0) / 2.0;
                #[allow(clippy::cast_precision_loss)]
                let offset = (distance as f32 - centre).abs() / (centre + 1.0);
                base.fg(blend(from, to, 1.0 - offset))
            }
            (Some(_), None) => base.patch(glow),
        };
        match spans.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push_str(grapheme),
            _ => spans.push(Span::styled(grapheme.to_owned(), style)),
        }
        column += cells;
    }
    spans
}

/// True during the "on" half of a blink. Always on when it may not move, so
/// a frozen or static marker stays in its visible state.
#[must_use]
pub fn blink(spec: &BlinkSpec, level: Level, elapsed: Duration) -> bool {
    level != Level::Full || spec.half.is_zero() || phase(elapsed, spec.half).is_multiple_of(2)
}

/// True while a completion `since` ago should be emphasised: steady for the
/// duration of the flash (longer after a failure), then off.
#[must_use]
pub fn flash(spec: &FlashSpec, level: Level, since: Duration, failed: bool) -> bool {
    let duration = if failed { spec.failure } else { spec.success };
    level == Level::Full && since < duration
}

/// The caret after text that is still being written. `since_text` is the
/// time since text last arrived: the caret stays on while text arrives
/// faster than it blinks, and is steady when it may not move.
#[must_use]
pub fn caret(spec: &CaretSpec, level: Level, unicode: bool, since_text: Duration) -> &'static str {
    let glyph = if unicode { spec.unicode } else { spec.ascii };
    let visible = level != Level::Full
        || spec.blink.is_zero()
        || phase(since_text, spec.blink).is_multiple_of(2);
    if visible { glyph } else { " " }
}

/// The value a counter shows `since` it changed from `from` to `to`. Without
/// easing (the default) it is the real value at once; with easing it moves
/// towards it and never past it.
#[must_use]
pub fn counter(spec: &CounterSpec, level: Level, from: u64, to: u64, since: Duration) -> u64 {
    if level != Level::Full || spec.ease.is_zero() || since >= spec.ease {
        return to;
    }
    let t = since.as_secs_f64() / spec.ease.as_secs_f64();
    let eased = 1.0 - (1.0 - t).powi(3);
    #[allow(clippy::cast_precision_loss)]
    let value = from as f64 + (to as f64 - from as f64) * eased;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        value.round().max(0.0) as u64
    }
}

/// A duration as a compact label: `7s`, `3m 04s`, `1h 02m`.
#[must_use]
pub fn elapsed_label(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {:02}m", seconds / 3_600, (seconds % 3_600) / 60)
    }
}

#[cfg(test)]
mod tests;
