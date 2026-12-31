//! The media playlist's two-step clear confirmation. Clearing a playlist used
//! to happen on the first press, so a stray double click wiped the list; now
//! the first press arms a confirmation (which the card's hot layer paints as
//! a warning face on the clear slot, and which the node inspector paints as
//! the same question on its Files button) and only a second press past a
//! short dead zone dispatches the same `Clear` edit as before. The arming
//! restores itself after [`CLEAR_PATIENCE`] of silence, and the render sync
//! retires it when its card, its active list or the list's content goes away.
//!
//! The confirmation belongs to the shell's graph view, not to a surface: the
//! card's footer slot and the inspector's button both answer one arming for
//! one node and active list, so a press on either surface confirms (or
//! re-arms) the same question.
//!
//! The verdict is pure — every timestamp rides a `now` parameter (the
//! `HandleFade` shape) — so the boundaries carry their own assertions; the
//! shell-side glue below only resolves the pressed target, writes the state
//! and schedules the one-shot restore timer.

use std::time::{Duration, Instant};

use moiren_core::graph::NodeId;

use super::*;

/// How long after arming a press is swallowed whole: no dispatch, and the
/// arming time stands, so patience keeps running from the first click.
pub(in crate::ui::pages::graph) const CLEAR_DEAD_ZONE: Duration = Duration::from_millis(800);

/// How long an arming waits for its confirming press before it restores
/// the default state on its own.
pub(in crate::ui::pages::graph) const CLEAR_PATIENCE: Duration = Duration::from_secs(3);

/// The armed clear confirmation: which card's which active playlist it
/// waits on, and when it armed. `playlist` is the list's stable id
/// (`Playlist::id`), not the `active` index — the id survives renames and
/// reorders, so switching the active list or moving lists around always
/// re-points the confirmation instead of silently re-targeting it. The
/// struct is nameable wherever the graph view state is held; its fields
/// stay scoped to the graph page, which is where every reader lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) struct ClearConfirm {
    pub(in crate::ui) node: NodeId,
    pub(in crate::ui) playlist: u64,
    pub(in crate::ui::pages::graph) armed_at: Instant,
}

impl ClearConfirm {
    /// The target as a cached-panel key sees it: the card and the active list
    /// it waits on. The arming time stays off the key — an expired arming
    /// retires through the patience timer, whose `None` moves the key itself.
    pub(in crate::ui) fn target(&self) -> (NodeId, u64) {
        (self.node, self.playlist)
    }

    /// Whether the arming has outlived [`CLEAR_PATIENCE`] at `now`: an
    /// expired arming counts as no confirmation at all.
    pub(in crate::ui) fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.armed_at) >= CLEAR_PATIENCE
    }
}

/// What a press on the clear action does against the confirmation state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui::pages::graph) enum ClearPress {
    /// No live confirmation names this card and list: the press arms one.
    Arm,
    /// A live confirmation names this card and list, but the press falls
    /// inside its dead zone: ignored, the arming time stands.
    DeadZone,
    /// Confirmed: the caller dispatches the clear and drops the state.
    Confirm,
}

/// Pure: the verdict for a press on `node`'s active list `playlist` at
/// `now`. A foreign confirmation (other card or other list) and an expired
/// one both re-arm; a live one for the same target waits out the dead
/// zone before it confirms.
pub(in crate::ui::pages::graph) fn clear_press(
    confirm: Option<ClearConfirm>,
    node: NodeId,
    playlist: u64,
    now: Instant,
) -> ClearPress {
    let Some(confirm) = confirm.filter(|confirm| !confirm.expired(now)) else {
        return ClearPress::Arm;
    };
    if confirm.node != node || confirm.playlist != playlist {
        return ClearPress::Arm;
    }
    if now.saturating_duration_since(confirm.armed_at) < CLEAR_DEAD_ZONE {
        return ClearPress::DeadZone;
    }
    ClearPress::Confirm
}

/// Arms a confirmation for `node`'s active list `playlist` and schedules
/// its one-shot restore. The timer fires exactly once, [`CLEAR_PATIENCE`]
/// later, and retires the arming only if the stored confirmation is still
/// the very one it was scheduled for — a newer arming owns the slot with
/// its own task, and a confirmed or invalidated arming already emptied it.
/// A one-shot timer instead of a frame demand keeps the idle window from
/// repainting for the whole wait. Reachable from the shell's screenshot
/// scenes, which arm the face directly instead of clicking it.
pub(in crate::ui) fn arm(
    shell: &mut StudioShell,
    node: NodeId,
    playlist: u64,
    cx: &mut Context<StudioShell>,
) {
    let confirm = ClearConfirm {
        node,
        playlist,
        armed_at: Instant::now(),
    };
    shell.graph_view.media_clear_confirm = Some(confirm);
    cx.notify();
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(CLEAR_PATIENCE).await;
        let _ = this.update(cx, |shell, cx| {
            if shell.graph_view.media_clear_confirm == Some(confirm) {
                shell.graph_view.media_clear_confirm = None;
                cx.notify();
            }
        });
    })
    .detach();
}

/// One press on the clear action, shared by every surface that offers it:
/// the card's footer slot and the node inspector's Files button both land
/// here, so one entry point runs the arming/dead-zone/confirm verdict and the
/// two surfaces cannot drift apart. The target is resolved from the live
/// snapshot, not from the caller's render — the active list may have moved or
/// emptied since that frame, and an empty or vanished list keeps the old
/// no-op (it never arms). A confirmed press dispatches exactly the plain
/// `Clear` edit; the callers own their own repaint notification.
pub(in crate::ui) fn press(shell: &mut StudioShell, node: NodeId, cx: &mut Context<StudioShell>) {
    let target = {
        let state = shell.state.read(cx);
        state
            .snapshot
            .graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| {
                media
                    .active()
                    .filter(|list| !list.tracks.is_empty())
                    .map(|list| (media.active, list.id))
            })
    };
    let Some((playlist_index, playlist_id)) = target else {
        return;
    };
    match clear_press(
        shell.graph_view.media_clear_confirm,
        node,
        playlist_id,
        Instant::now(),
    ) {
        // The dead zone swallows the press whole: no dispatch, no re-arm —
        // patience keeps running from the first click.
        ClearPress::DeadZone => {}
        ClearPress::Arm => arm(shell, node, playlist_id, cx),
        ClearPress::Confirm => {
            shell.graph_view.media_clear_confirm = None;
            shell.state.update(cx, |state, _| {
                state.dispatch(crate::service::AppRequest::EditGraph(
                    crate::service::GraphEdit::EditMedia {
                        node,
                        edit: crate::service::MediaEdit::Clear {
                            playlist: playlist_index,
                        },
                    },
                ))
            });
        }
    }
}

/// Render-time reconciliation: drops an arming whose card left the
/// snapshot, whose active list changed id, or whose list went empty — the
/// confirmation targets one concrete non-empty list, and none of these
/// states can answer its question anymore. Runs inside the render sync
/// like the playlist menu's step, so it never notifies: the frame that
/// runs it paints the result anyway.
pub(in crate::ui) fn sync(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
    let Some(confirm) = shell.graph_view.media_clear_confirm else {
        return;
    };
    if confirm.expired(Instant::now()) {
        shell.graph_view.media_clear_confirm = None;
        return;
    }
    let live = shell
        .state
        .read(cx)
        .snapshot
        .graph
        .node(confirm.node)
        .and_then(|node| node.media.as_ref())
        .and_then(|media| media.active())
        .is_some_and(|list| list.id == confirm.playlist && !list.tracks.is_empty());
    if !live {
        shell.graph_view.media_clear_confirm = None;
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: the glob chain would bind gpui_kit's `test`
    // macro here, and a plain `#[test]` would then resolve through it to
    // the gpui runner macro instead of the built-in (media_live's tests
    // carry the same note).
    use super::{CLEAR_DEAD_ZONE, CLEAR_PATIENCE, ClearConfirm, ClearPress, clear_press};
    use moiren_core::graph::{LogicalGraph, NodeId, NodeKind};
    use std::time::{Duration, Instant};

    /// Two media nodes on a fresh graph, so the ids are real and distinct.
    fn nodes() -> (NodeId, NodeId) {
        let mut graph = LogicalGraph::new();
        let mut node = || {
            graph
                .create_node(NodeKind::MediaPlaylist, 2)
                .expect("a fresh graph accepts a media node")
        };
        (node(), node())
    }

    #[test]
    fn a_press_without_a_confirmation_arms_one() {
        let (a, _) = nodes();
        let now = Instant::now();
        assert_eq!(clear_press(None, a, 0, now), ClearPress::Arm);
    }

    /// The dead zone swallows the press at 799 ms and ends exactly at
    /// 800 ms, where the same press confirms.
    #[test]
    fn the_dead_zone_ignores_a_press_until_exactly_eight_hundred_millis() {
        let (a, _) = nodes();
        let armed_at = Instant::now();
        let confirm = ClearConfirm {
            node: a,
            playlist: 0,
            armed_at,
        };
        assert_eq!(
            clear_press(
                Some(confirm),
                a,
                0,
                armed_at + CLEAR_DEAD_ZONE - Duration::from_millis(1)
            ),
            ClearPress::DeadZone,
            "799 ms is still inside the dead zone"
        );
        assert_eq!(
            clear_press(Some(confirm), a, 0, armed_at + CLEAR_DEAD_ZONE),
            ClearPress::Confirm,
            "800 ms is exactly past the dead zone"
        );
    }

    /// The arming holds through 2999 ms — past the dead zone, so the press
    /// confirms — and expires exactly at 3000 ms, where the same press
    /// re-arms instead.
    #[test]
    fn the_patience_expires_the_confirmation_exactly_at_three_seconds() {
        let (a, _) = nodes();
        let armed_at = Instant::now();
        let confirm = ClearConfirm {
            node: a,
            playlist: 0,
            armed_at,
        };
        assert_eq!(
            clear_press(
                Some(confirm),
                a,
                0,
                armed_at + CLEAR_PATIENCE - Duration::from_millis(1)
            ),
            ClearPress::Confirm,
            "2999 ms is still a live confirmation past the dead zone"
        );
        assert_eq!(
            clear_press(Some(confirm), a, 0, armed_at + CLEAR_PATIENCE),
            ClearPress::Arm,
            "3000 ms is an expired confirmation"
        );
    }

    /// An expired arming counts as no confirmation at all: the press
    /// re-arms rather than confirming against a question nobody has seen
    /// answered for a while.
    #[test]
    fn an_expired_confirmation_counts_as_no_confirmation() {
        let (a, _) = nodes();
        let armed_at = Instant::now() - CLEAR_PATIENCE;
        let confirm = ClearConfirm {
            node: a,
            playlist: 7,
            armed_at,
        };
        assert!(confirm.expired(Instant::now()));
        assert_eq!(
            clear_press(Some(confirm), a, 7, Instant::now()),
            ClearPress::Arm
        );
    }

    /// A live arming only answers its own card and list: a press on
    /// another card, or on another list of the same card, arms fresh.
    #[test]
    fn a_live_confirmation_for_one_target_arms_fresh_on_another() {
        let (a, b) = nodes();
        let armed_at = Instant::now();
        let confirm = ClearConfirm {
            node: a,
            playlist: 0,
            armed_at,
        };
        assert_eq!(
            clear_press(Some(confirm), b, 0, armed_at + Duration::from_millis(100)),
            ClearPress::Arm,
            "another card's press does not answer this arming"
        );
        assert_eq!(
            clear_press(Some(confirm), a, 1, armed_at + Duration::from_millis(100)),
            ClearPress::Arm,
            "another active list's press does not answer this arming"
        );
    }
}
