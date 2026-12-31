//! The cross-surface slider and click-to-type editing kernel, shared by
//! every surface that edits a mixer-side value: the Mixer page's strips,
//! the graph page's inspector (channel strip, compressor parameters,
//! Gain/Pan fields) and the tray flyout. Extracted verbatim from
//! `pages/mixer/model.rs` (audit 2026-11-09 AU-1 / 2026-11-11 B-4), whose
//! graph and tray consumers reached the kernel through the shell's page
//! re-exports; mixer, graph and tray now import this module directly as
//! equal consumers.
//!
//! It also owns the one step every stereo-position control shares: the mixer
//! strip's balance track, the inspector dials (node balance, pan, send pan)
//! and the graph card's pan knob all move by [`PAN_STEP`], so one physical
//! quantity never steps by a different amount on a different surface.
//!
//! Two standing rules the kernel encodes (kept untouched by the move):
//! - A gpui `SliderState` serves exactly one view: the kit stores the
//!   pointer-mapping bounds of whichever view registered last, so every
//!   surface keeps its own slot set (strip faders, inspector fader rows,
//!   compressor sliders, the tray flyout's own map) over the same snapshot.
//! - Every edit a slot dispatches fences the snapshot write-back
//!   ([`SliderSlot::leads`], design 22): a refused or unconfirmed edit
//!   leaves the thumb at its own value until the snapshot catches up.

use gpui_kit::prelude::*;
use gpui_kit::*;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use moiren_i18n::t;

use crate::service::{
    AppRequest, GraphEdit, GraphNodeState, GraphSnapshot, MixerModeLabel, MixerState, RequestId,
};
use crate::ui::shell::StudioShell;
use crate::ui::state::UiState;
use crate::ui::theme;
use crate::ui::widgets::actions::{ActionButton, ButtonVariant, ControlSize};
use crate::ui::widgets::fader::{Commit, FaderScale, SliderBehavior, send_gain, send_value};
use crate::ui::widgets::layout::ButtonGroupFrame;
use moiren_core::graph::{EdgeId, NodeId, SendParams};

/// Per-slider bookkeeping kept next to its entity: the dragging flag and the
/// edit path's revision fence decide when the snapshot write-back in
/// [`sync_slider_range`] may move the thumb, and the behavior carries the
/// shared wheel/double-click actions.
pub(crate) struct SliderSlot {
    pub state: Entity<base::slider::SliderState>,
    pub dragging: Rc<Cell<bool>>,
    pub rotary_press: Rc<Cell<Option<(Pixels, f32)>>>,
    cancelled: Rc<Cell<bool>>,
    gate: Rc<RefCell<DispatchGate>>,
    dispatch: Rc<SliderDispatch>,
    pub behavior: SliderBehavior,
}

impl SliderSlot {
    /// Cancels an in-flight pointer drag: the write-back stand-down lifts
    /// immediately and the gesture's tail — the coalesced pending value and
    /// the release's stale pointer value — is dropped instead of landing as
    /// fresh edits. Used when a journal step (undo) lands under a live drag:
    /// without this, the suppressed write-back hides the undone value and
    /// the release then overwrites it (audit SD-7). The revision fence stays:
    /// the journal step is a newer request than any edit the drag sent, so
    /// its publish clears the fence while older echoes of the drag cannot.
    pub(crate) fn cancel_drag(&self) {
        self.dragging.set(false);
        self.rotary_press.set(None);
        self.cancelled.set(true);
        self.gate.borrow_mut().discard();
    }

    /// Whether the slider is ahead of the snapshot that consumed request
    /// `consumed`: a drag owns the thumb, or the slot's newest edit is not
    /// in that snapshot yet. Either way the snapshot's value for this slider
    /// is older than the one the slider shows.
    pub(crate) fn leads(&self, consumed: RequestId) -> bool {
        self.dragging.get() || self.dispatch.unconfirmed(consumed)
    }

    /// The slider's own value while it leads the published snapshot (see
    /// [`Self::leads`]); `None` once the snapshot caught up.
    pub(crate) fn leading_value(&self, cx: &App) -> Option<f32> {
        let consumed = self.dispatch.ui.read(cx).snapshot.consumed_request_id;
        self.leads(consumed)
            .then(|| self.state.read(cx).value().end())
    }
}

/// The gain a fader readout shows (design 22 D1): the slot's own value while
/// it leads the snapshot — a drag, or an edit the service has not confirmed
/// yet — and the published gain otherwise, so the number moves with the
/// thumb instead of trailing it by a service round trip. The edit dispatches
/// exactly this gain, so the switch back to the published one is seamless.
pub(crate) fn fader_readout_gain(slot: Option<&SliderSlot>, published: f64, cx: &App) -> f64 {
    slot.and_then(|slot| slot.leading_value(cx))
        .map_or(published, |value| FaderScale::gain(1. - value))
}

/// [`fader_readout_gain`] for a send slider, mapped through the send bar's
/// own gain pair ([`send_gain`]).
pub(crate) fn send_readout_gain(slot: Option<&SliderSlot>, published: f64, cx: &App) -> f64 {
    slot.and_then(|slot| slot.leading_value(cx))
        .map_or(published, send_gain)
}

/// One slider's edit path: builds the request against the live snapshot,
/// dispatches it, and fences the slot's snapshot write-back on it (design 22
/// D2). The drag subscription and the wheel/double-click commit share one,
/// so every edit a slot sends fences the echoes that predate it.
pub(crate) struct SliderDispatch {
    ui: Entity<UiState>,
    edit: SliderEdit,
    /// The newest request this slot dispatched. A snapshot that consumed an
    /// older request was built before the service applied it, so its value
    /// for this slider is stale: writing it back is the release echo race
    /// that pulled a just-released thumb back by one dispatch tick of
    /// travel, until the next publish snapped it forward again.
    sent: Cell<Option<RequestId>>,
}

impl SliderDispatch {
    fn new(ui: Entity<UiState>, edit: SliderEdit) -> Self {
        Self {
            ui,
            edit,
            sent: Cell::new(None),
        }
    }

    /// Applies one slider value; a target that vanished since the slider was
    /// created simply skips. A refused dispatch leaves the fence on the last
    /// request that did go out.
    fn send(&self, value: f32, cx: &mut App) {
        let sent = self.ui.update(cx, |state, _| {
            let request = (self.edit)(value, &state.snapshot.graph)?;
            state.try_dispatch(request).ok()
        });
        if sent.is_some() {
            self.sent.set(sent);
        }
    }

    /// Whether a snapshot that consumed request `consumed` predates this
    /// slot's newest edit.
    fn unconfirmed(&self, consumed: RequestId) -> bool {
        self.sent.get().is_some_and(|sent| consumed < sent)
    }
}

/// Drag Changes reach the service at most once per displayed frame (design
/// 22 D4). The first Change dispatches at once and arms a frame boundary;
/// later Changes before it supersede one pending value, which the boundary
/// dispatches — re-arming while the pointer keeps producing Changes and
/// reopening after a frame without one. A drag that pauses therefore lands
/// its last value one frame later, where the fixed 33 ms interval this
/// replaced only flushed on the next move or at release. Pure so the tests
/// drive it without gpui; the subscription schedules the boundary through
/// `Window::on_next_frame` ([`flush_at_next_frame`]).
#[derive(Default)]
struct DispatchGate {
    /// A frame boundary is scheduled: Changes until it only stash.
    armed: bool,
    pending: Option<f32>,
}

impl DispatchGate {
    /// One drag Change: `Some` to dispatch now — the caller then schedules
    /// the frame boundary — or `None` when it only supersedes the pending
    /// value.
    fn change(&mut self, value: f32) -> Option<f32> {
        if self.armed {
            self.pending = Some(value);
            None
        } else {
            self.armed = true;
            Some(value)
        }
    }

    /// The frame boundary: the pending value to dispatch now, which keeps
    /// the gate armed for one more frame (the caller schedules it); with
    /// nothing pending the gate reopens.
    fn frame(&mut self) -> Option<f32> {
        let pending = self.pending.take();
        self.armed = pending.is_some();
        pending
    }

    /// Drops the pending value: the release dispatches its own final value,
    /// and a cancelled gesture's tail must not land at all. A boundary that
    /// is already scheduled still fires, finds nothing and reopens the gate.
    fn discard(&mut self) {
        self.pending = None;
    }
}

/// Schedules a drag gate's frame boundary: the pending value, if any,
/// dispatches when the next frame starts, and the boundary re-arms for as
/// long as the pointer keeps the value moving.
fn flush_at_next_frame(
    window: &Window,
    gate: &Rc<RefCell<DispatchGate>>,
    dispatch: &Rc<SliderDispatch>,
) {
    let (gate, dispatch) = (gate.clone(), dispatch.clone());
    window.on_next_frame(move |window, cx| {
        let pending = gate.borrow_mut().frame();
        if let Some(value) = pending {
            dispatch.send(value, cx);
            flush_at_next_frame(window, &gate, &dispatch);
        }
    });
}

/// One wheel notch of every stereo-position control: 1/40 of the −1..=1
/// range, so the full Left..Right span is exactly 80 notches. Balance, pan
/// and send pan share this one value — the strip's balance track, the
/// inspector's rotaries and the graph card's pan knob all step by it — which
/// is why it lives next to the slider kernel rather than in any one surface.
pub(crate) const PAN_STEP: f64 = 1. / 40.;

/// Applies `notches` wheel notches to a stereo position (balance, pan, send
/// pan) and clamps it to the −1..=1 range; +1 is one notch toward right, and
/// a fractional notch is a fine-grained wheel's share of one. Every
/// stereo-position control routes its wheel travel through this, so the step
/// and the range cannot drift between surfaces.
pub(crate) fn pan_step(position: f64, notches: f64) -> f64 {
    notches.mul_add(PAN_STEP, position).clamp(-1., 1.)
}

/// Loudness domain of the click-to-type dB entries. +24 dB keeps the parsed
/// amplitude inside [`MixerState::valid`]'s 0..=16 bound (10^(24/20) ≈ 15.8);
/// the −120 dB floor matches the send readouts' editing domain.
const ENTRY_MIN_DB: f64 = -120.;
const ENTRY_MAX_DB: f64 = 24.;

pub(crate) fn send_entry_hint() -> String {
    t!(
        "Click to enter the send level (%{min} … %{max} dB)",
        min = format!("−{}", -ENTRY_MIN_DB),
        max = format!("{ENTRY_MAX_DB:+}"),
    )
    .into_owned()
}

/// The minus signs other than the ASCII hyphen that a typed entry can
/// carry: the typographic minus the readouts display (U+2212) and the
/// full-width minus of a zh IME (U+FF0D, accepted next to the half-width
/// spelling).
const OTHER_MINUSES: [char; 2] = ['\u{2212}', '\u{FF0D}'];

/// Folds [`OTHER_MINUSES`] onto the ASCII hyphen. Every signed numeric
/// entry folds its text before parsing, so a minus typed in either
/// keyboard width reads the same. Text that carries neither is borrowed
/// untouched: the compressor's echo check parses every parameter on each
/// shell sync, and an unchanged entry must not allocate there.
pub(crate) fn fold_minus(text: &str) -> Cow<'_, str> {
    if text.contains(OTHER_MINUSES) {
        Cow::Owned(text.replace(OTHER_MINUSES, "-"))
    } else {
        Cow::Borrowed(text)
    }
}

/// Parses a fader/gain dB entry into an amplitude. Digital silence accepts
/// the `-inf` spellings (any case, `∞`); otherwise the text must be a finite
/// number inside the entry domain. Minus spellings fold first
/// ([`fold_minus`]). Out-of-range or garbage input is `None` — never
/// clamped — so an invalid entry changes nothing.
fn parse_gain_db(text: &str) -> Option<f64> {
    let text = fold_minus(text.trim());
    match text.to_lowercase().as_str() {
        "-inf" | "-infinity" | "-∞" => return Some(0.),
        _ => {}
    }
    let db: f64 = text.parse().ok()?;
    (db.is_finite() && (ENTRY_MIN_DB..=ENTRY_MAX_DB).contains(&db)).then(|| 10f64.powf(db / 20.))
}

/// Parses a balance label entry (`C`, `L 50`, `R25`, `-25`, `+100`) into the
/// −1..=1 mixer balance. Numbers outside 0..=100 after the optional
/// left/right sign are rejected, never clamped (e.g. "150" is `None`).
pub(crate) fn parse_balance(text: &str) -> Option<f64> {
    parse_centered(&fold_minus(text.trim()), true)
}

/// Parses a pan-node position entry: a bare finite number in −1..=1, or the
/// same `C`/`L`/`R` percent grammar as [`parse_balance`].
pub(crate) fn parse_pan(text: &str) -> Option<f64> {
    // The bare-number path also accepts the other minus spellings, so a
    // typed raw position like "−0.5" reads as a position and never as the
    // percent grammar's left-0.5%.
    let text = fold_minus(text.trim());
    if let Ok(value) = text.parse::<f64>()
        && value.is_finite()
        && (-1. ..=1.).contains(&value)
    {
        return Some(value);
    }
    parse_centered(&text, false)
}

/// The `C` / `L`·`R`·`−`·`+` percent grammar shared by balance and pan:
/// center tokens, then an optional direction prefix before a 0..=100 number
/// mapped onto −1..=1. `bare` lets an un-signed number be a plain −100..=100
/// reading (balance); otherwise the direction prefix is required so a bare
/// out-of-range position is rejected instead of read as a percent. `text`
/// arrives trimmed and already through [`fold_minus`].
fn parse_centered(text: &str, bare: bool) -> Option<f64> {
    if text.eq_ignore_ascii_case("C") || text == "0" {
        return Some(0.);
    }
    let mut chars = text.char_indices();
    let (direction, skip) = match chars.next()?.1 {
        'l' | 'L' | '-' => (-1., chars.next().map_or(text.len(), |(i, _)| i)),
        'r' | 'R' | '+' => (1., chars.next().map_or(text.len(), |(i, _)| i)),
        _ if bare => (1., 0),
        _ => return None,
    };
    let percent: f64 = text[skip..].trim().parse().ok()?;
    (percent.is_finite() && (0. ..=100.).contains(&percent)).then_some(direction * percent / 100.)
}

/// Editable text for a gain: exact digital silence is `-inf`, anything else
/// is dB with one decimal. Shared by the send sync and the click-to-type
/// prefills so both round-trip through [`parse_gain_db`].
pub(crate) fn gain_db_text(gain: f64) -> String {
    if gain <= 0. {
        "-inf".into()
    } else {
        format!("{:.1}", 20. * gain.log10())
    }
}

/// Balance label text: `C` at center, otherwise `L`/`R` with the percent
/// offset. Shared by the strip label and its editor prefill so the shown
/// value always round-trips through [`parse_balance`].
pub(crate) fn balance_text(balance: f64) -> String {
    if balance.abs() < 0.005 {
        "C".into()
    } else {
        format!(
            "{} {:.0}",
            if balance < 0. { "L" } else { "R" },
            balance.abs() * 100.
        )
    }
}

/// Builds the real-time edit for a slider's new value from the current
/// snapshot; None when the target vanished since the slider was created.
pub(crate) type SliderEdit = Box<dyn Fn(f32, &GraphSnapshot) -> Option<AppRequest>>;

/// Loudest gain a [`MixerState`] accepts. The fader scale tops out at +12 dB,
/// well below this, so clamping only guards edit validity.
const FADER_MAX_GAIN: f64 = 16.;

/// Wheel travel on every level-bearing control in the strip family: a
/// multiplicative step of `notches` dB in the perceptual value space
/// (`1 - FaderScale::position(gain)`), ±1 per notch and a fraction of it
/// from fine-grained wheels. Stepping below the −72 dB floor snaps to exact
/// digital zero. Stepping up from below the floor — exact silence, or a
/// quieter gain only a drag reaches — enters one step above the floor:
/// silence cannot be multiplied into something audible, and a sub-floor gain
/// multiplied by a small step would still sit below the floor and snap to
/// silence, cutting the signal on a wheel up.
///
/// This is the ONLY step function for those controls — the strip faders on
/// all three surfaces (main Mixer and inspector channel strip through
/// [`sync_faders`], the tray flyout through its own [`sync_faders`] call,
/// both over [`fader_rows`]) and the send level bars ([`send_behavior`]
/// over [`sync_sliders`]) — so one notch is the same 1 dB everywhere. A new
/// level control reuses this function instead of defining a step of its
/// own.
pub(crate) fn fader_step(value: f32, notches: f32) -> f32 {
    if notches == 0. {
        return value;
    }
    let floor = 10f64.powf(-72. / 20.);
    let gain = FaderScale::gain(1. - value);
    let step = 10f64.powf(f64::from(notches) / 20.);
    let stepped = if gain < floor && notches > 0. {
        floor * step
    } else {
        gain * step
    };
    // f32 round-trips through FaderScale carry a few 1e-5 dB of slack, so
    // only fall a meaningful 0.001 dB below the floor: the floor itself must
    // stay finite across a wheel round trip.
    let gain = if stepped * 10f64.powf(0.001 / 20.) < floor {
        0.
    } else {
        stepped.min(FADER_MAX_GAIN)
    };
    1. - FaderScale::position(gain)
}

/// Wheel + double-click commit shared by every mixer slider: write the value
/// into the slider state (`set_value` emits no `Change`, so this never loops
/// through the drag path) and dispatch the edit immediately, bypassing the
/// drag coalescer. The dispatch fences the write-back like a drag's.
pub(crate) fn commit_closure(
    dispatch: &Rc<SliderDispatch>,
    slider: &Entity<base::slider::SliderState>,
) -> Commit {
    let dispatch = dispatch.clone();
    let slider = slider.clone();
    Rc::new(move |value, window, cx| {
        slider.update(cx, |state, cx| state.set_value(value, window, cx));
        dispatch.send(value, cx);
    })
}

/// Node fader behavior (main mixer, inspector channel strip, tray flyout):
/// ±1 dB per notch through [`fader_step`], double click restores unity. Slots
/// built by [`sync_faders`] carry it, so every surface renders the same
/// gestures.
fn fader_behavior(
    dispatch: &Rc<SliderDispatch>,
    slider: Entity<base::slider::SliderState>,
) -> SliderBehavior {
    SliderBehavior {
        step: Rc::new(fader_step),
        reset: 1. - FaderScale::position(1.),
        commit: commit_closure(dispatch, &slider),
    }
}

/// Send bars share the channel fader's perceptual value space (see
/// [`fader::send_value`]) and gestures: ±1 dB per wheel notch in gain space
/// through the same [`fader_step`], double click restores unity, and that
/// shared floor handling lets the wheel leave exact silence.
fn send_behavior(
    dispatch: &Rc<SliderDispatch>,
    slider: Entity<base::slider::SliderState>,
) -> SliderBehavior {
    SliderBehavior {
        step: Rc::new(fader_step),
        reset: send_value(1.),
        commit: commit_closure(dispatch, &slider),
    }
}

/// Both surfaces display the same snapshot but only one may mount the input.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditSurface {
    Strip,
    Inspector,
}

/// Which click-to-type editor family a readout belongs to. The strip fader
/// readout and the inspector Fader row share [`Self::Fader`]; the Gain and
/// Pan node fields stay separate families because a Gain/Pan node also has a
/// strip fader, and those edit a different value (`mixer.gain` vs the node's
/// own `gain`/`pan` parameter).
#[derive(Clone, Copy)]
pub(crate) enum EditableValueFamily {
    Fader,
    Balance,
    NodeGain,
    NodePan,
}

impl EditableValueFamily {
    /// Split borrow of the family's editing flag and editor map.
    fn parts(
        self,
        shell: &mut StudioShell,
    ) -> (
        &mut Option<NodeId>,
        &mut BTreeMap<NodeId, Entity<component::input::InputState>>,
    ) {
        match self {
            Self::Fader => (
                &mut shell.mixer.presentation.editing_value,
                &mut shell.mixer.presentation.value_inputs,
            ),
            Self::Balance => (
                &mut shell.mixer.presentation.editing_balance,
                &mut shell.mixer.presentation.balance_inputs,
            ),
            Self::NodeGain => (
                &mut shell.mixer.presentation.editing_node_gain,
                &mut shell.mixer.presentation.node_gain_inputs,
            ),
            Self::NodePan => (
                &mut shell.mixer.presentation.editing_node_pan,
                &mut shell.mixer.presentation.node_pan_inputs,
            ),
        }
    }

    /// The family's Enter/blur commit, so one match drives both the family's
    /// input subscription and [`commit_active_editor`].
    fn commit(self) -> fn(&mut StudioShell, &NodeId, &str, &mut App) -> EntryOutcome {
        match self {
            Self::Fader => commit_mixer_gain,
            Self::Balance => commit_mixer_balance,
            Self::NodeGain => commit_node_gain,
            Self::NodePan => commit_node_pan,
        }
    }
}

/// Click handler that opens one editable numeric readout: enters the family's
/// edit mode, prefills the editor from the live snapshot and focuses it.
/// Parsing and dispatch live in the family's input subscription, created once
/// by [`sync_value_inputs`]. Another editor still open — a refused one the
/// user left behind — closes without committing first: the user moved on.
pub(crate) fn start_value_edit(
    this: Entity<StudioShell>,
    surface: EditSurface,
    family: EditableValueFamily,
    id: NodeId,
    prefill: impl Fn(&GraphSnapshot) -> String + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        let focused = this.update(cx, |shell, cx| {
            shell.cancel_open_entries(cx);
            let text = prefill(&shell.state.read(cx).snapshot.graph);
            shell.mixer.presentation.edit_surface = surface;
            let (editing, inputs) = family.parts(shell);
            *editing = Some(id);
            let focused = inputs.get(&id).cloned();
            if let Some(input) = focused.clone() {
                input.update(cx, |input, cx| {
                    input.set_value(text, window, cx);
                    input.select_all(window, cx);
                });
            }
            cx.notify();
            focused
        });
        if let Some(input) = focused {
            let handle = input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }
}

/// One strip edit (mute/solo/mode/dim) shared by the main mixer and the tray
/// flyout: the edit applies through the live parameter path, then the hosting
/// view is notified so its page repaints. `owner` is whichever view hosts the
/// strip — each one notifies itself, so no surface changes whose render
/// invalidation wakes.
pub(crate) fn mixer_edit<O: 'static>(
    state: Entity<UiState>,
    owner: Entity<O>,
    id: NodeId,
    change: impl Fn(&mut MixerState) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        state.update(cx, |state, _| state.edit_mixer(id, &change));
        owner.update(cx, |_, cx| cx.notify());
    }
}

fn control(button: impl IntoElement) -> Div {
    div().flex_1().min_w_0().child(button)
}

/// Translate the service-side stable mode key at paint (APP-9): the keys
/// ("ST", "MONO", "L", "R", "SWAP", "%{channels} CH", "CH %{n} ONLY") stay
/// zh-CN catalog keys that only this UI layer looks up.
fn mode_label_text(label: MixerModeLabel) -> String {
    match label {
        MixerModeLabel::Stereo => t!("ST").into_owned(),
        MixerModeLabel::Channels(channels) => {
            t!("%{channels} CH", channels = channels).into_owned()
        }
        MixerModeLabel::Mono => t!("MONO").into_owned(),
        MixerModeLabel::Swap => t!("SWAP").into_owned(),
        MixerModeLabel::Left => t!("L").into_owned(),
        MixerModeLabel::Right => t!("R").into_owned(),
        MixerModeLabel::SoloChannel(channel) => t!("CH %{n} ONLY", n = channel).into_owned(),
    }
}

/// M/S and DIM are toggles. Mode cycles through multiple choices; a
/// non-default mode has emphasis but is not a binary toggle.
fn group_cell(
    id: SharedString,
    label: impl Into<SharedString>,
    toggled: Option<bool>,
    tooltip: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> ActionButton {
    ActionButton::new(id, label)
        .size(ControlSize::Small)
        .group_cell()
        .when_some(toggled, ActionButton::choice)
        .tooltip(tooltip)
        .on_click(on_click)
}

/// The channel actions group (mute, solo, channel mode, dim) shared by the
/// Mixer page's strips and the graph inspector's channel strip: both
/// surfaces mount this exact control stack and every cell dispatches through
/// [`mixer_edit`], so the two surfaces cannot drift apart.
pub(crate) fn node_controls(
    shell: &StudioShell,
    entry: &GraphNodeState,
    channels: usize,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    let id = entry.id;
    let requested = entry.mixer;
    let metrics = ControlSize::Small.metrics();
    // The shared edit handler carries both entities it touches: the strip's
    // state edits land on `UiState`, the invalidation on the hosting shell.
    let this = cx.entity();
    let state = shell.state.clone();
    div()
        .flex()
        .flex_col()
        .flex_none()
        .px(px(theme::SPACE_2))
        // 3 px: dense strip inset hugging the M/S/DIM group, tighter than
        // the spacing grid's steps.
        .py(px(3.))
        .child(
            // Square corners: the M/S and Mode/Dim cells form one
            // four-square block, and its outer frame is square like the
            // strip's own (FRONTEND §7.2).
            ButtonGroupFrame::new()
                .child(
                    div()
                        .flex()
                        .w_full()
                        .h(px(metrics.height))
                        .child(control(group_cell(
                            SharedString::from(format!("strip-mute-{id:?}")),
                            t!("M"),
                            Some(requested.muted),
                            t!("Mute this channel"),
                            mixer_edit(
                                state.clone(),
                                this.clone(),
                                id,
                                |state| state.muted = !state.muted,
                            ),
                        )))
                        .child(control(group_cell(
                            SharedString::from(format!("strip-solo-{id:?}")),
                            t!("S"),
                            Some(requested.solo),
                            t!("Solo this channel and its connected signal path"),
                            mixer_edit(
                                state.clone(),
                                this.clone(),
                                id,
                                |state| state.solo = !state.solo,
                            ),
                        ))
                        .border_l_1()
                        .border_color(theme::border::DEFAULT)),
                )
                .child(
                    div()
                        .flex()
                        .w_full()
                        .h(px(metrics.height))
                        .child(control(group_cell(
                            SharedString::from(format!("strip-mode-{id:?}")),
                            mode_label_text(requested.mode_label(channels)),
                            None,
                            if channels == 2 {
                                t!("Stereo -> Mono average -> Left to both -> Right to both -> Swap")
                            } else {
                                t!("Cycle normal, mono average, individual channels, and reverse channel order")
                            },
                            mixer_edit(state.clone(), this.clone(), id, move |state| {
                                *state = state.next_mode(channels)
                            }),
                        ).when(requested.channel_mode != 0, |button| button.variant(ButtonVariant::Primary)))
                        .border_t_1()
                        .border_color(theme::border::DEFAULT))
                        .child(control(group_cell(
                            SharedString::from(format!("strip-dim-{id:?}")),
                            t!("DIM"),
                            Some(requested.dimmed),
                            t!("Dim attenuates the post-fader signal by 12 dB"),
                            mixer_edit(state.clone(), this.clone(), id, |state| {
                                state.dimmed = !state.dimmed
                            }),
                        ))
                        .border_l_1()
                        .border_t_1()
                        .border_color(theme::border::DEFAULT)),
                ),
        )
}

/// Clip-latch reset on a meter-surface press, shared by every meter surface
/// (main strip, tray flyout, inspector track): one handler so the click
/// semantics cannot drift between surfaces. The hosting view — not `state` —
/// is notified, because the hot layer painting the meters belongs to it.
///
/// The reset is stamped with the live clock, so the latch stays off for the
/// meter's manual-reset hold before a continuing overload may re-latch it
/// (see `NodeMeters::reset_clip_at`).
pub(crate) fn reset_clip_on_click<O: 'static>(
    state: Entity<UiState>,
    owner: Entity<O>,
    id: NodeId,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        state.update(cx, |state, _| {
            state.node_meters.reset_clip_at(id, Instant::now())
        });
        owner.update(cx, |_, cx| cx.notify());
    }
}

/// Creates (once) and value-syncs the inline editors for one keyed family.
/// While a family member is being edited its text stands down, so typing is
/// never overwritten by the snapshot write-back. `commit` runs on Enter and
/// blur: it guards the family's editing flag, parses the text and dispatches
/// a valid, changed value; an invalid entry keeps the editor open on its
/// text, marked refused (see [`EntryOutcome`]).
pub(crate) fn sync_value_inputs<K: Ord + Clone + 'static>(
    window: &mut Window,
    cx: &mut Context<StudioShell>,
    map: &mut BTreeMap<K, Entity<component::input::InputState>>,
    editing: Option<&K>,
    rows: Vec<(K, String)>,
    commit: impl Fn(&mut StudioShell, &K, &str, &mut App) -> EntryOutcome + Clone + 'static,
) {
    for (id, text) in rows {
        let commit = commit.clone();
        let captured = id.clone();
        let input = map.entry(id.clone()).or_insert_with(|| {
            let input = cx.new(|cx| component::input::InputState::new(window, cx));
            cx.subscribe(
                &input,
                move |shell, input, event: &component::input::InputEvent, cx| {
                    if matches!(
                        event,
                        component::input::InputEvent::PressEnter { .. }
                            | component::input::InputEvent::Blur
                    ) {
                        let text = input.read(cx).value().to_string();
                        let _ = commit(shell, &captured, &text, cx);
                        cx.notify();
                    }
                },
            )
            .detach();
            input
        });
        // InputState::set_value notifies unconditionally, even for
        // identical text — writing every publish would wake every panel
        // that observes its editors. Skip the write when the text is
        // already current.
        if editing != Some(&id) && input.read(cx).value() != text {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }
}

/// What an Enter or blur commit of an inline entry decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryOutcome {
    /// The family's editing flag names another id, or nothing: the commit
    /// did not belong to the open editor and changed nothing.
    Other,
    /// The text parsed to the value the readout already shows: the editor
    /// closed, nothing was written back (an untouched entry leaves no
    /// journal step).
    Unchanged,
    /// The text parsed and the edit went out.
    Committed,
    /// The text does not parse or lies outside the entry's domain: the
    /// editor stays open on the user's text with the danger underline and
    /// the accepted range as its hint, until the text parses or Escape
    /// restores the original.
    Refused,
}

/// [`EntryOutcome`] before the family's commit has run its apply step.
enum Parsed<T> {
    Other,
    Valid(T),
    Invalid,
}

/// Guards the editing flag and parses the text. Another editor's commit
/// (`Other`) and an invalid entry both leave the flag alone — the invalid
/// editor stays open; a valid entry clears it and hands the value back.
fn parse_edit<K: PartialEq, T>(
    editing: &mut Option<K>,
    id: &K,
    text: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Parsed<T> {
    if editing.as_ref() != Some(id) {
        return Parsed::Other;
    }
    match parse(text) {
        Some(value) => {
            *editing = None;
            Parsed::Valid(value)
        }
        None => Parsed::Invalid,
    }
}

/// Finishes a parsed entry: a valid value lifts the refusal and runs `apply`
/// (which reports whether it dispatched — an unchanged value writes nothing
/// back); an invalid text records `hint` on the family's refusal slot so the
/// editor paints it under the danger underline.
fn settle_entry<T>(
    refused: &mut Option<SharedString>,
    parsed: Parsed<T>,
    hint: String,
    apply: impl FnOnce(T) -> bool,
) -> EntryOutcome {
    match parsed {
        Parsed::Other => EntryOutcome::Other,
        Parsed::Invalid => {
            *refused = Some(hint.into());
            EntryOutcome::Refused
        }
        Parsed::Valid(value) => {
            *refused = None;
            if apply(value) {
                EntryOutcome::Committed
            } else {
                EntryOutcome::Unchanged
            }
        }
    }
}

/// The hint a refused dB entry shows: the entry domain in the readouts' own
/// spelling (typographic minus, `-inf` as it is typed).
pub(crate) fn gain_entry_hint() -> String {
    t!(
        "Enter a level from %{min} to %{max} dB, or -inf",
        min = format!("−{}", -ENTRY_MIN_DB),
        max = format!("{ENTRY_MAX_DB:+}"),
    )
    .into_owned()
}

/// The hint a refused balance label shows: the `C` / `L`·`R` percent
/// grammar [`parse_balance`] accepts.
pub(crate) fn balance_entry_hint() -> String {
    t!("Enter C, or L / R with a percent from 0 to 100").into_owned()
}

/// The hint a refused pan position shows: a bare −1..=1 position or the
/// balance grammar ([`parse_pan`]).
pub(crate) fn pan_entry_hint() -> String {
    t!("Enter a position from -1 to 1, or L / R with a percent from 0 to 100").into_owned()
}

/// Enter/blur commit shared by the fader readout editors: the edit is built
/// from the live snapshot like the slider path, so a vanished node skips.
/// "Unchanged" compares the displayed dB: the prefill is the readout's own
/// one-decimal text, so pressing Enter on it never re-rounds a dragged gain.
/// The input subscription that calls these notifies afterwards.
pub(crate) fn commit_mixer_gain(
    shell: &mut StudioShell,
    id: &NodeId,
    text: &str,
    cx: &mut App,
) -> EntryOutcome {
    let parsed = parse_edit(
        &mut shell.mixer.presentation.editing_value,
        id,
        text,
        parse_gain_db,
    );
    settle_entry(
        &mut shell.mixer.presentation.refused_entry,
        parsed,
        gain_entry_hint(),
        |gain| {
            shell.state.update(cx, |state, _| {
                let Some(current) = state.snapshot.graph.node(*id).map(|node| node.mixer.gain)
                else {
                    return false;
                };
                if gain_db_text(gain) == gain_db_text(current) {
                    return false;
                }
                state.edit_mixer(*id, |state| state.gain = gain);
                true
            })
        },
    )
}

/// Enter/blur commit for the balance label editors.
pub(crate) fn commit_mixer_balance(
    shell: &mut StudioShell,
    id: &NodeId,
    text: &str,
    cx: &mut App,
) -> EntryOutcome {
    let parsed = parse_edit(
        &mut shell.mixer.presentation.editing_balance,
        id,
        text,
        parse_balance,
    );
    settle_entry(
        &mut shell.mixer.presentation.refused_entry,
        parsed,
        balance_entry_hint(),
        |balance| {
            shell.state.update(cx, |state, _| {
                let Some(current) = state
                    .snapshot
                    .graph
                    .node(*id)
                    .map(|node| node.mixer.balance)
                else {
                    return false;
                };
                if balance_text(balance) == balance_text(current) {
                    return false;
                }
                state.edit_mixer(*id, |state| state.balance = balance);
                true
            })
        },
    )
}

/// Enter/blur commit for the Gain node's "Requested" dB field.
pub(crate) fn commit_node_gain(
    shell: &mut StudioShell,
    id: &NodeId,
    text: &str,
    cx: &mut App,
) -> EntryOutcome {
    let parsed = parse_edit(
        &mut shell.mixer.presentation.editing_node_gain,
        id,
        text,
        parse_gain_db,
    );
    settle_entry(
        &mut shell.mixer.presentation.refused_entry,
        parsed,
        gain_entry_hint(),
        |gain| {
            shell.state.update(cx, |state, _| {
                let Some(node) = state.snapshot.graph.node(*id) else {
                    return false;
                };
                if gain_db_text(node.gain) == gain_db_text(gain) {
                    return false;
                }
                state.dispatch(AppRequest::EditGraph(GraphEdit::SetGain {
                    node: *id,
                    gain,
                }));
                true
            })
        },
    )
}

/// Enter/blur commit for the Pan node's position field.
pub(crate) fn commit_node_pan(
    shell: &mut StudioShell,
    id: &NodeId,
    text: &str,
    cx: &mut App,
) -> EntryOutcome {
    let parsed = parse_edit(
        &mut shell.mixer.presentation.editing_node_pan,
        id,
        text,
        parse_pan,
    );
    settle_entry(
        &mut shell.mixer.presentation.refused_entry,
        parsed,
        pan_entry_hint(),
        |pan| {
            shell.state.update(cx, |state, _| {
                // The prefill is the raw position, so an untouched entry
                // parses back to exactly the stored value.
                let Some(node) = state.snapshot.graph.node(*id) else {
                    return false;
                };
                if node.pan == pan {
                    return false;
                }
                state.dispatch(AppRequest::EditGraph(GraphEdit::SetPan { node: *id, pan }));
                true
            })
        },
    )
}

/// Enter/blur commit for the send gain editor; the input subscription and
/// [`commit_active_editor`] share it. Parsing goes through [`parse_gain_db`]
/// like every fader readout, so the send and fader entries accept the same
/// silence spellings and domain.
pub(crate) fn commit_send_gain(
    shell: &mut StudioShell,
    id: &EdgeId,
    text: &str,
    cx: &mut App,
) -> EntryOutcome {
    let parsed = parse_edit(
        &mut shell.mixer.presentation.editing_send,
        id,
        text,
        parse_gain_db,
    );
    settle_entry(
        &mut shell.mixer.presentation.refused_entry,
        parsed,
        gain_entry_hint(),
        |gain| {
            shell.state.update(cx, |state, _| {
                let Ok(edge) = state.snapshot.graph.graph.get_edge(*id) else {
                    return false;
                };
                if gain_db_text(gain) == gain_db_text(edge.params().gain) {
                    return false;
                }
                state.dispatch(AppRequest::EditGraph(GraphEdit::SetSend {
                    edge: *id,
                    params: SendParams {
                        gain,
                        ..*edge.params()
                    },
                }));
                true
            })
        },
    )
}

impl StudioShell {
    /// Whether any inline editor is open — numeric (editing or refused) or
    /// inline rename.
    pub(crate) fn inline_editor_open(&self, cx: &App) -> bool {
        let inspector = self.inspector.read(cx);
        self.mixer.presentation.editing_send.is_some()
            || self.mixer.presentation.editing_value.is_some()
            || self.mixer.presentation.editing_balance.is_some()
            || self.mixer.presentation.editing_node_gain.is_some()
            || self.mixer.presentation.editing_node_pan.is_some()
            || inspector.dials.editing.is_some()
            || inspector.node_name_editing.is_some()
            || inspector.media_playlist_editing.is_some()
    }

    /// Closes every open inline numeric editor without committing — the
    /// Escape path, and the start of another edit (the user moved on from a
    /// refused one). The flags drop and the refusal clears; the input's text
    /// is left alone because the next sync or click prefills it afresh.
    /// Returns whether any editor was open.
    pub(crate) fn cancel_open_entries(&mut self, cx: &mut Context<Self>) -> bool {
        let presentation = &mut self.mixer.presentation;
        let mut open = presentation.editing_send.take().is_some();
        for editing in [
            &mut presentation.editing_value,
            &mut presentation.editing_balance,
            &mut presentation.editing_node_gain,
            &mut presentation.editing_node_pan,
        ] {
            open |= editing.take().is_some();
        }
        presentation.refused_entry = None;
        let inspector_open = self.inspector.update(cx, |inspector, _| {
            let dial = inspector.dials.editing.take().is_some();
            inspector.dials.refused = None;
            let node_name = inspector.node_name_editing.take().is_some();
            let playlist_name = inspector.media_playlist_editing.take().is_some();
            if playlist_name {
                inspector.media_playlist_name_invalid = false;
            }
            dial || node_name || playlist_name
        });
        open || inspector_open
    }
}

/// Commits whichever inline editor is open, exactly as its Enter or blur
/// would — same guard, parse, and invalid-input semantics. The window root
/// listens for mouse presses and the editors stop presses inside their own
/// bounds from propagating, so a press that reaches the root landed outside
/// the active editor. Returns whether an editor was open (the caller
/// notifies only then).
pub(crate) fn commit_active_editor(shell: &mut StudioShell, cx: &mut App) -> bool {
    let mut active = false;
    for family in [
        EditableValueFamily::Fader,
        EditableValueFamily::Balance,
        EditableValueFamily::NodeGain,
        EditableValueFamily::NodePan,
    ] {
        let (editing, inputs) = family.parts(shell);
        let Some(id) = *editing else {
            continue;
        };
        active = true;
        if let Some(text) = inputs
            .get(&id)
            .map(|input| input.read(cx).value().to_string())
        {
            (family.commit())(shell, &id, &text, cx);
        } else {
            *editing = None;
        }
    }
    // The send family is EdgeId-keyed, so it stays explicit rather than
    // joining the NodeId-keyed loop above.
    if let Some(id) = shell.mixer.presentation.editing_send {
        active = true;
        if let Some(input) = shell.mixer.presentation.send_inputs.get(&id) {
            let text = input.read(cx).value().to_string();
            commit_send_gain(shell, &id, &text, cx);
        } else {
            shell.mixer.presentation.editing_send = None;
        }
    }
    active
}

/// Fader rows for every node, shared verbatim by the main mixer and the tray
/// flyout so both edit the same perceptual value space `[0..1]`: value
/// `1 - FaderScale::position(gain)` (1 = track top), and an edit maps back
/// through `FaderScale::gain`. The slot's subscription coalesces drag
/// Changes and dispatches the release's final value.
pub(crate) fn fader_rows(snapshot: &GraphSnapshot) -> Vec<(NodeId, f32, SliderEdit)> {
    snapshot
        .nodes
        .iter()
        .map(|node| {
            let id = node.id;
            (
                id,
                1. - FaderScale::position(node.mixer.gain),
                Box::new(move |value: f32, graph: &GraphSnapshot| {
                    graph.node(id).map(|node| {
                        AppRequest::EditGraph(GraphEdit::SetMixer {
                            node: id,
                            state: MixerState {
                                gain: FaderScale::gain(1. - value),
                                ..node.mixer
                            },
                        })
                    })
                }) as SliderEdit,
            )
        })
        .collect()
}

/// Creates and value-syncs fader sliders over [`fader_rows`] entries in the
/// shared perceptual range `[0..1]`. Callers pass the rows so a view can
/// filter them first: the tray flyout only shows audio-bearing strips.
pub(crate) fn sync_faders<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    state: &Entity<UiState>,
    faders: &mut BTreeMap<NodeId, SliderSlot>,
    rows: Vec<(NodeId, f32, SliderEdit)>,
) {
    sync_slider_range(
        window,
        cx,
        state,
        faders,
        rows,
        [0., 1., 0.0001],
        |_, dispatch, slider| fader_behavior(dispatch, slider),
    );
}

/// Slider construction and value sync for the send (edge) column. The value
/// space is [`fader::send_value`]'s perceptual fraction — the same number the
/// bar paints as its fill — so dragging right raises the level with the fill
/// tracking the pointer one-to-one, the right rail is the +12 dB scale top
/// and the left rail is exact silence. Drag Changes are coalesced and the
/// release's final value dispatches unconditionally.
pub(crate) fn sync_sliders<K: Ord + Clone, T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    state: &Entity<UiState>,
    sliders: &mut BTreeMap<K, SliderSlot>,
    rows: Vec<(K, f32, SliderEdit)>,
) {
    sync_slider_range(
        window,
        cx,
        state,
        sliders,
        rows,
        [0., 1., 0.0001],
        |_, dispatch, slider| send_behavior(dispatch, slider),
    );
}

/// Slider construction and value sync shared by every mixer-style slider
/// (channel faders, sends, compressor parameters): per-slider slot with the
/// dragging flag and wheel/double-click behavior, drag Changes coalesced
/// through [`DispatchGate`], the release's final value dispatched, and the
/// snapshot write-back suppressed while the slider leads the snapshot (see
/// [`SliderSlot::leads`]). `behavior` receives the row key so one call can
/// serve keyed parameter families.
pub(crate) fn sync_slider_range<K: Ord + Clone, T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    state: &Entity<UiState>,
    sliders: &mut BTreeMap<K, SliderSlot>,
    rows: Vec<(K, f32, SliderEdit)>,
    range: [f32; 3],
    behavior: impl Fn(&K, &Rc<SliderDispatch>, Entity<base::slider::SliderState>) -> SliderBehavior,
) {
    let consumed = state.read(cx).snapshot.consumed_request_id;
    for (id, value, edit) in rows {
        let slot = sliders.entry(id.clone()).or_insert_with(|| {
            let dispatch = Rc::new(SliderDispatch::new(state.clone(), edit));
            let dragging = Rc::new(Cell::new(false));
            let cancelled = Rc::new(Cell::new(false));
            let slider = cx.new(|_| {
                base::slider::SliderState::new()
                    .min(range[0])
                    .max(range[1])
                    .step(range[2])
                    .default_value(value)
            });
            let drag_flag = dragging.clone();
            let cancel_flag = cancelled.clone();
            let drag_dispatch = dispatch.clone();
            let gate = Rc::new(RefCell::new(DispatchGate::default()));
            let drag_gate = gate.clone();
            cx.subscribe_in(
                &slider,
                window,
                move |_, slider, event: &base::slider::SliderEvent, window, cx| {
                    match event {
                        base::slider::SliderEvent::Change(value) => {
                            drag_flag.set(true);
                            // Pointer movement after a cancel reopens the
                            // drag: these edits are the user's own again,
                            // stacked on whatever the journal step landed.
                            cancel_flag.set(false);
                            let value = value.end();
                            // A degenerate pointer mapping (zero state bounds
                            // before the first layout) yields NaN; dispatching
                            // it would produce an invalid gain and strand the
                            // thumb until the next write-back.
                            if !value.is_finite() {
                                return;
                            }
                            let now = drag_gate.borrow_mut().change(value);
                            if let Some(value) = now {
                                drag_dispatch.send(value, cx);
                                flush_at_next_frame(window, &drag_gate, &drag_dispatch);
                            }
                        }
                        base::slider::SliderEvent::Release(value) => {
                            drag_flag.set(false);
                            drag_gate.borrow_mut().discard();
                            let value = value.end();
                            // A cancelled drag's release carries only the
                            // stale pointer tail: the journal already moved
                            // on, and landing it would overwrite the undone
                            // value (audit SD-7).
                            if !value.is_finite() || cancel_flag.take() {
                                return;
                            }
                            // The release always lands — unless a wheel or
                            // double-click commit already moved the slider
                            // past it: those handlers paint before the
                            // slider's release listener, so on the same
                            // mouse-up a stale track value would otherwise
                            // overwrite the committed one.
                            if slider.read(cx).value().end() == value {
                                drag_dispatch.send(value, cx);
                            }
                        }
                    }
                    cx.notify();
                },
            )
            .detach();
            SliderSlot {
                behavior: behavior(&id, &dispatch, slider.clone()),
                state: slider,
                dragging,
                rotary_press: Default::default(),
                cancelled,
                gate,
                dispatch,
            }
        });
        // The snapshot reconciles into the slider only once it caught up
        // with it. A live drag owns the thumb, and a snapshot older than the
        // slot's newest edit — the release's, a wheel step's — still carries
        // a value the pointer already left behind.
        if !slot.leads(consumed) && slot.state.read(cx).value().end() != value {
            slot.state
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DispatchGate, PAN_STEP, fader_step, fold_minus, pan_step, parse_balance, parse_gain_db,
        parse_pan,
    };
    use crate::ui::widgets::fader::FaderScale;

    #[test]
    fn one_pan_notch_is_a_fortieth_of_the_stereo_span() {
        // 80 notches across −1..=1 is the whole point of the step: a notch
        // moves exactly 1/40, from any position, in either direction.
        assert_eq!(PAN_STEP, 0.025);
        for start in [-0.5, 0., 0.25, 0.5] {
            assert!((pan_step(start, 1.) - (start + PAN_STEP)).abs() < 1e-12);
            assert!((pan_step(start, -1.) - (start - PAN_STEP)).abs() < 1e-12);
        }
        // Leaving a rail is a whole step; only the last notch into a rail
        // clamps (see `pan_steps_stop_at_the_rails_instead_of_overshooting`).
        assert!((pan_step(-1., 1.) - (-1. + PAN_STEP)).abs() < 1e-12);
        assert!((pan_step(1., -1.) - (1. - PAN_STEP)).abs() < 1e-12);
        // A fine-grained wheel's share of a notch is a share of the step.
        assert!((pan_step(0., 0.5) - 0.0125).abs() < 1e-12);
    }

    #[test]
    fn eighty_pan_notches_cross_the_span_and_the_round_trip_does_not_drift() {
        // From the left rail, exactly 80 notches reach the right rail ...
        let mut position = -1.;
        for notch in 1..=80 {
            position = pan_step(position, 1.);
            if notch < 80 {
                assert!(position < 1., "notch {notch} must not reach the rail");
            }
        }
        assert!(
            (position - 1.).abs() < 1e-12,
            "80 notches end at {position}"
        );
        // ... and 80 back from it return to the left rail, bit for bit: the
        // step never accumulates a residual offset.
        for _ in 0..80 {
            position = pan_step(position, -1.);
        }
        assert_eq!(position, -1.);
        // The other direction is the same round trip.
        let mut position = 1.;
        for _ in 0..80 {
            position = pan_step(position, -1.);
        }
        assert!((position - -1.).abs() < 1e-12);
        for _ in 0..80 {
            position = pan_step(position, 1.);
        }
        assert_eq!(position, 1.);
        // A short round trip anywhere in the middle lands where it started:
        // one notch each way is the same arithmetic, so no drift builds up.
        let start = 0.3;
        assert_eq!(pan_step(pan_step(start, 1.), -1.), start);
        assert_eq!(pan_step(pan_step(start, -1.), 1.), start);
    }

    #[test]
    fn pan_steps_stop_at_the_rails_instead_of_overshooting() {
        assert_eq!(pan_step(1., 1.), 1.);
        assert_eq!(pan_step(1., 100.), 1.);
        assert_eq!(pan_step(-1., -1.), -1.);
        assert_eq!(pan_step(-1., -100.), -1.);
        // A near-rail position still takes its whole final notch.
        assert_eq!(pan_step(0.99, 1.), 1.);
        assert_eq!(pan_step(-0.99, -1.), -1.);
    }

    #[test]
    fn first_change_dispatches_immediately_and_arms_the_frame_boundary() {
        let mut gate = DispatchGate::default();
        assert_eq!(gate.change(0.5), Some(0.5));
        assert_eq!(
            gate.change(0.6),
            None,
            "until the boundary, Changes only stash"
        );
    }

    #[test]
    fn changes_within_a_frame_supersede_one_pending_value() {
        let mut gate = DispatchGate::default();
        assert_eq!(gate.change(0.5), Some(0.5));
        assert_eq!(gate.change(0.6), None);
        assert_eq!(gate.change(0.7), None);
        assert_eq!(gate.frame(), Some(0.7), "the boundary sends the newest");
    }

    #[test]
    fn the_boundary_rearms_while_changes_keep_coming_and_reopens_after_a_quiet_frame() {
        let mut gate = DispatchGate::default();
        assert_eq!(gate.change(0.5), Some(0.5));
        assert_eq!(gate.change(0.6), None);
        assert_eq!(gate.frame(), Some(0.6));
        // The flush keeps the gate armed for the frame it started.
        assert_eq!(gate.change(0.65), None);
        assert_eq!(gate.frame(), Some(0.65));
        // A frame without Changes reopens it: the next one goes out at once.
        assert_eq!(gate.frame(), None);
        assert_eq!(gate.change(0.7), Some(0.7));
    }

    #[test]
    fn a_paused_drag_lands_its_last_value_at_the_next_frame() {
        // The fixed interval this gate replaced flushed only on the next
        // Change past the interval or at release: a drag that stopped
        // moving left the service on an older value while the button stayed
        // down. Frames keep coming without Changes.
        let mut gate = DispatchGate::default();
        assert_eq!(gate.change(0.5), Some(0.5));
        assert_eq!(gate.change(0.42), None);
        assert_eq!(gate.frame(), Some(0.42));
        assert_eq!(gate.frame(), None);
    }

    #[test]
    fn discard_drops_the_pending_value_and_the_next_drag_resumes_immediately() {
        let mut gate = DispatchGate::default();
        assert_eq!(gate.change(0.5), Some(0.5));
        assert_eq!(gate.change(0.6), None);
        gate.discard();
        assert_eq!(
            gate.frame(),
            None,
            "a released or cancelled gesture's tail never lands"
        );
        assert_eq!(gate.change(0.1), Some(0.1));
    }

    #[test]
    fn fader_step_moves_one_db_and_round_trips_symmetrically() {
        let at_db = |db: f64| 1. - FaderScale::position(10f64.powf(db / 20.));
        let db_of = |value: f32| 20. * FaderScale::gain(1. - value).log10();
        // Up then down from −6 dB returns to the same slider value.
        let start = at_db(-6.);
        let up = fader_step(start, 1.);
        assert!((db_of(up) + 5.).abs() < 0.001, "got {} dB", db_of(up));
        assert!((fader_step(up, -1.) - start).abs() < 0.00001);
        let down = fader_step(start, -1.);
        assert!((db_of(down) + 7.).abs() < 0.001, "got {} dB", db_of(down));
    }

    #[test]
    fn fader_step_glides_by_fractional_notches() {
        let at_db = |db: f64| 1. - FaderScale::position(10f64.powf(db / 20.));
        let db_of = |value: f32| 20. * FaderScale::gain(1. - value).log10();
        let start = at_db(-6.);
        let quarter = fader_step(start, 0.25);
        assert!(
            (db_of(quarter) + 5.75).abs() < 0.001,
            "got {} dB",
            db_of(quarter)
        );
        // Four quarter notches travel exactly one notch.
        let value = (0..4).fold(start, |value, _| fader_step(value, 0.25));
        assert!((db_of(value) + 5.).abs() < 0.001, "got {} dB", db_of(value));
    }

    #[test]
    fn fader_step_unsilences_into_the_quiet_tail_and_snaps_back_to_silence() {
        // Silence cannot be multiplied into something audible: the first
        // up-step lands one dB above the −72 dB floor, inside the final
        // finite segment between the −72 and −60 dB ticks.
        let unsilenced = fader_step(0., 1.);
        let db = 20. * FaderScale::gain(1. - unsilenced).log10();
        assert!(db > -72. && db <= -60., "got {db} dB");
        // Stepping down again returns to the floor (still finite); one more
        // step falls below it and snaps to exact digital zero.
        let floor = fader_step(unsilenced, -1.);
        assert!(
            (FaderScale::gain(1. - floor) - 10f64.powf(-72. / 20.)).abs() < 1e-9,
            "expected the −72 dB floor"
        );
        assert_eq!(FaderScale::gain(1. - fader_step(floor, -1.)), 0.);
        // Silence is sticky downwards.
        assert_eq!(fader_step(0., -1.), 0.);
    }

    #[test]
    fn fader_step_up_from_below_the_floor_never_cuts_to_silence() {
        // A drag can park the fader below the −72 dB floor. A wheel up there
        // used to multiply the gain by its step, stay under the floor and
        // snap to digital silence — muting the strip on a wheel up, and on
        // every fractional event of a fine-grained wheel.
        let deep = 1. - FaderScale::position(10f64.powf(-90. / 20.));
        for notches in [1., 0.25] {
            let db = 20. * FaderScale::gain(1. - fader_step(deep, notches)).log10();
            assert!(
                db > -72. && db < -70.9,
                "{notches} notch up from -90 dB landed at {db} dB"
            );
        }
    }

    #[test]
    fn fader_step_clamps_at_the_loud_ceiling() {
        // Stepping above the +12 dB scale top clamps back to the top value
        // through FaderScale::position, and the stepped gain stays inside
        // the amplitude-16 validity bound of MixerState.
        let top = 1. - FaderScale::position(10f64.powf(12. / 20.));
        assert_eq!(fader_step(top, 1.), top);
    }

    #[cfg(feature = "gpui-test")]
    #[test]
    fn fader_and_send_slots_step_one_notch_by_the_same_one_db() {
        // `fader_step` is the only step entry for level-bearing controls:
        // the strip faders on all three surfaces reach it through
        // `fader_behavior`, the send bars through `send_behavior`. Both
        // behaviors carry one `Rc<dyn Fn>` step — the same value, the same
        // vtable — so a private copy of the formula or a different function
        // at either call site would be caught here.
        use super::{SliderDispatch, fader_behavior, send_behavior};
        use crate::service::ServiceRuntime;
        use crate::ui::state::UiState;
        use gpui_kit::AppContext;
        use std::rc::Rc;

        let mut cx = gpui_kit::TestAppContext::single();
        let runtime = ServiceRuntime::spawn().expect("test service");
        let handle = runtime.handle();
        let snapshot = crate::ui::state::initial_snapshot(&handle).expect("initial snapshot");
        cx.update(gpui_kit::init);
        let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
        let slider = cx.new(|_| gpui_kit::base::slider::SliderState::new());
        // The same dispatch for both: its identity is irrelevant to the step.
        let dispatch = Rc::new(SliderDispatch::new(state, Box::new(|_, _| None)));
        let fader = fader_behavior(&dispatch, slider.clone());
        let send = send_behavior(&dispatch, slider);
        let db_of = |value: f32| 20. * FaderScale::gain(1. - value).log10();
        for db in [-6., 0., 6.] {
            let start = 1. - FaderScale::position(10f64.powf(db / 20.));
            let (by_fader, by_send) = ((fader.step)(start, 1.), (send.step)(start, 1.));
            assert_eq!(
                by_fader, by_send,
                "one notch from {db} dB must be the same step on both slots"
            );
            assert_eq!(
                db_of(by_fader),
                db_of(fader_step(start, 1.)),
                "the strip fader must step through fader_step itself"
            );
            assert!(
                (db_of(by_send) - (db + 1.)).abs() < 0.001,
                "one notch from {db} dB must land at {} dB, got {} dB",
                db + 1.,
                db_of(by_send)
            );
        }
        // The floor handling is shared too: silence steps off the rail by the
        // same one dB on both slots.
        assert_eq!((fader.step)(0., 1.), (send.step)(0., 1.));
        assert_eq!((fader.step)(0., 1.), fader_step(0., 1.));
        drop(dispatch);
        handle.request_exit();
        runtime.join().expect("service exit");
    }

    #[test]
    fn parse_gain_db_reads_the_entry_domain_and_silence_tokens() {
        assert_eq!(parse_gain_db("0"), Some(1.));
        assert_eq!(parse_gain_db(" -6 "), Some(10f64.powf(-6. / 20.)));
        assert_eq!(parse_gain_db("+24"), Some(10f64.powf(24. / 20.)));
        // Domain edges: the loudest boost is accepted, one tenth of a dB
        // more is rejected; the quiet floor mirrors the send editor.
        assert_eq!(parse_gain_db("-120"), Some(10f64.powf(-6.)));
        assert_eq!(parse_gain_db("24.1"), None);
        assert_eq!(parse_gain_db("-120.1"), None);
        // Silence accepts every spelling the readouts and users produce.
        assert_eq!(parse_gain_db("-inf"), Some(0.));
        assert_eq!(parse_gain_db("-INF"), Some(0.));
        assert_eq!(parse_gain_db("−Inf"), Some(0.));
        assert_eq!(parse_gain_db("-∞"), Some(0.));
        assert_eq!(parse_gain_db("−∞"), Some(0.));
        assert_eq!(parse_gain_db("−infinity"), Some(0.));
        // Plain "+inf" is loudness without a bound: rejected, not silence.
        assert_eq!(parse_gain_db("+inf"), None);
        assert_eq!(parse_gain_db("inf"), None);
        assert_eq!(parse_gain_db("nan"), None);
        assert_eq!(parse_gain_db("abc"), None);
        assert_eq!(parse_gain_db(""), None);
        assert_eq!(parse_gain_db("99"), None);
    }

    #[test]
    fn typed_entries_accept_the_fullwidth_ime_minus() {
        // A zh IME's full-width minus reads like the half-width one in every
        // signed entry: the silence spellings and the dB domain of a gain.
        assert_eq!(parse_gain_db("－inf"), Some(0.));
        assert_eq!(parse_gain_db("－INF"), Some(0.));
        assert_eq!(parse_gain_db("－∞"), Some(0.));
        assert_eq!(parse_gain_db("－6"), Some(10f64.powf(-6. / 20.)));
        assert_eq!(parse_gain_db("－120"), Some(10f64.powf(-6.)));
        // The fold moves no boundary: out of domain and garbage stay `None`.
        assert_eq!(parse_gain_db("－120.1"), None);
        assert_eq!(parse_gain_db("－abc"), None);
        // Balance and pan read the same minus in both of their grammars.
        assert_eq!(parse_balance("－25"), Some(-0.25));
        assert_eq!(parse_balance("L－50"), None);
        assert_eq!(parse_pan("－0.5"), Some(-0.5));
        assert_eq!(parse_pan("－25"), Some(-0.25));
        // One fold for every spelling: the typographic minus the readouts
        // display now reads in the gain's numeric path too, not only in
        // `-inf`; balance already read it and still does, through the fold.
        assert_eq!(parse_gain_db("−6"), Some(10f64.powf(-6. / 20.)));
        assert_eq!(parse_balance("−25"), Some(-0.25));
        assert_eq!(fold_minus("a−b－c"), "a-b-c");
        // An entry without either minus is borrowed, never copied: the
        // compressor's echo check parses every parameter on each shell sync.
        assert!(matches!(fold_minus("-6"), std::borrow::Cow::Borrowed(_)));
        assert!(matches!(fold_minus("－6"), std::borrow::Cow::Owned(_)));
    }

    #[test]
    fn parse_balance_reads_center_and_percent_offsets() {
        assert_eq!(parse_balance("C"), Some(0.));
        assert_eq!(parse_balance("c"), Some(0.));
        assert_eq!(parse_balance("0"), Some(0.));
        assert_eq!(parse_balance("L 50"), Some(-0.5));
        assert_eq!(parse_balance("R25"), Some(0.25));
        assert_eq!(parse_balance("l100"), Some(-1.));
        assert_eq!(parse_balance("-25"), Some(-0.25));
        assert_eq!(parse_balance("+100"), Some(1.));
        assert_eq!(parse_balance("100"), Some(1.));
        assert_eq!(parse_balance("-100"), Some(-1.));
        // Out of range is rejected, never clamped into range.
        assert_eq!(parse_balance("150"), None);
        assert_eq!(parse_balance("L101"), None);
        assert_eq!(parse_balance("-100.5"), None);
        assert_eq!(parse_balance("NaN"), None);
        assert_eq!(parse_balance("abc"), None);
        assert_eq!(parse_balance(""), None);
    }

    #[test]
    fn parse_pan_reads_positions_and_the_percent_form() {
        assert_eq!(parse_pan("0"), Some(0.));
        assert_eq!(parse_pan("-1"), Some(-1.));
        assert_eq!(parse_pan("1"), Some(1.));
        assert_eq!(parse_pan(" 0.25 "), Some(0.25));
        assert_eq!(parse_pan("−0.5"), Some(-0.5));
        assert_eq!(parse_pan("R25"), Some(0.25));
        assert_eq!(parse_pan("L 50"), Some(-0.5));
        assert_eq!(parse_pan("C"), Some(0.));
        // A bare number is a position, not a percent: out of −1..=1 it is
        // rejected even though "100" would be valid percent form.
        assert_eq!(parse_pan("1.01"), None);
        assert_eq!(parse_pan("150"), None);
        assert_eq!(parse_pan("inf"), None);
        assert_eq!(parse_pan("abc"), None);
        assert_eq!(parse_pan(""), None);
    }
}
