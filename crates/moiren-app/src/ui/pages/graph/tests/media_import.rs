//! The published import scan as a graph-page cache key input.
//!
//! `CanvasWorld::positioned` projects each media card's `importing` flag from
//! `AppSnapshot.media_imports`, and that cached flag is what makes the hot
//! layer paint the scan's progress line at all (`media_live::import_slot`).
//! Keyed without the import list, an import starting or finishing on a node
//! changed nothing the page key or the world cache saw: the card kept its old
//! flag, showed no feedback while a big directory scanned, and — once some
//! unrelated frame had picked the flag up — kept saying it was importing after
//! the scan was over. The keys now carry the *node set*: a progress tick only
//! moves the counts, which the hot layer reads off the snapshot every frame,
//! and must replay the cache untouched.

use super::*;

use crate::service::MediaImport;
use moiren_core::graph::NodeKind;

/// A media card alone on a clear canvas with an empty list, its service
/// stopped after the graph landed: the crafts below write the import list
/// straight into the shell's snapshot, and a later service poll must not
/// overwrite them (the `media_live` fixtures' rule).
fn media_card(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    moiren_core::graph::NodeId,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (700., 400.));
        cx.notify();
    });
    render(cx);
    finish_service(runtime);
    // Absorb the first-notification rebuild a full-window refresh can spend
    // on the retained-frame bookkeeping, so the measured cache starts settled.
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    (view, cx, node)
}

/// The cached canvas world's projection of the node's `importing` flag —
/// what the cached layer actually paints from, as opposed to the published
/// snapshot the hot layer reads.
fn cached_importing(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) -> Option<bool> {
    view.read_with(cx, |shell, _| -> Option<bool> {
        let cache = shell.graph_view.world_cache.as_ref()?;
        let card = cache
            .world
            .nodes
            .iter()
            .find(|card| card.node_id == Some(node))?;
        card.media.as_ref().map(|media| media.importing)
    })
}

/// The graph-page cache counters a publish is allowed (or not allowed) to
/// move: the panel's rebuild count, the world's re-projection count and the
/// shaded-panel render count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheCounters {
    rebuilds: usize,
    projections: usize,
    renders: usize,
}

fn cache_counters(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> CacheCounters {
    CacheCounters {
        rebuilds: controls_rebuilds(view, cx),
        projections: world_projections(view, cx),
        renders: view.read_with(cx, |shell, _| shell.trace.borrow().graph_renders),
    }
}

/// The import list is the only snapshot input a scan start moves: the canvas
/// projects the card's `importing` flag from it, so the cached page must
/// rebuild and the world re-project on that publish alone — and the cached
/// card then carries the flag the hot layer's progress line gates on.
#[gpui_kit::test]
fn an_import_start_reprojects_its_card_through_the_cache(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    assert_eq!(
        cached_importing(&view, cx, node),
        Some(false),
        "a settled card starts outside any import"
    );
    let before = cache_counters(&view, cx);

    publish_snapshot(&view, cx, |snapshot| {
        snapshot.media_imports.push(MediaImport {
            node,
            playlist: 0,
            scanned: 3,
            found: 2,
        });
    });

    let after = cache_counters(&view, cx);
    assert_eq!(
        after.rebuilds,
        before.rebuilds + 1,
        "the import start must rebuild the cached page exactly once"
    );
    assert_eq!(
        after.projections,
        before.projections + 1,
        "the import start must re-project the canvas world exactly once"
    );
    assert_eq!(
        after.renders,
        before.renders + 1,
        "the import start must re-render the cached page exactly once"
    );
    assert_eq!(
        cached_importing(&view, cx, node),
        Some(true),
        "the cached canvas must mark the card as importing, or the hot layer \
         never paints the scan's progress line"
    );
    // The hot layer's slot choice reads the projected flag and the list; an
    // empty list puts the progress line on the notice row. The count itself
    // is read from the snapshot per frame, not from the cache.
    let drafted = view.read_with(cx, |shell, _| -> Option<(bool, usize)> {
        let cache = shell.graph_view.world_cache.as_ref()?;
        let card = cache
            .world
            .nodes
            .iter()
            .find(|card| card.node_id == Some(node))?;
        card.media
            .as_ref()
            .map(|media| (media.importing, media.tracks.len()))
    });
    assert_eq!(
        drafted,
        Some((true, 0)),
        "the empty list keeps the importing card on its notice row"
    );
    let scanned = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .media_imports
            .first()
            .map(|import| import.scanned)
    });
    assert_eq!(
        scanned,
        Some(3),
        "the live count the hot layer reads must be in the published snapshot"
    );
}

/// The completion that lands no tracks — every file a duplicate or unreadable,
/// or a target that vanished mid-scan — publishes no graph edit. Clearing the
/// import list is then the only input that moves, and the card must stop
/// importing: keyed without the list this case left "Importing…" on screen
/// until some unrelated key input happened to rebuild the page.
#[gpui_kit::test]
fn a_completed_import_clears_its_card_through_the_cache(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    publish_snapshot(&view, cx, |snapshot| {
        snapshot.media_imports.push(MediaImport {
            node,
            playlist: 0,
            scanned: 12,
            found: 5,
        });
    });
    assert_eq!(
        cached_importing(&view, cx, node),
        Some(true),
        "the running scan is projected onto the card"
    );
    let before = cache_counters(&view, cx);

    publish_snapshot(&view, cx, |snapshot| snapshot.media_imports.clear());

    let after = cache_counters(&view, cx);
    assert_eq!(
        after.rebuilds,
        before.rebuilds + 1,
        "the completion must rebuild the cached page exactly once"
    );
    assert_eq!(
        after.projections,
        before.projections + 1,
        "the completion must re-project the canvas world exactly once"
    );
    assert_eq!(
        after.renders,
        before.renders + 1,
        "the completion must re-render the cached page exactly once"
    );
    assert_eq!(
        cached_importing(&view, cx, node),
        Some(false),
        "a finished import must clear the card's flag on that publish alone"
    );
}

/// A card that picked the flag up mid-scan — some unrelated input that
/// re-projects the world (a card drag's position commit, a graph edit, a
/// catalog refresh) — must drop it when the scan finishes. This is the
/// audit's "still says Importing… after the scan" symptom: the completion
/// that lands no tracks publishes no graph edit, so the import list is the
/// only input that moves.
#[gpui_kit::test]
fn a_stale_import_flag_clears_on_the_completion_publish_alone(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    publish_snapshot(&view, cx, |snapshot| {
        snapshot.media_imports.push(MediaImport {
            node,
            playlist: 0,
            scanned: 4,
            found: 2,
        });
    });
    // An unrelated presentation edit re-projects the world mid-scan, and the
    // card picks the running import up from that projection.
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (720., 430.));
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        cached_importing(&view, cx, node),
        Some(true),
        "the unrelated rebuild carries the running import onto the card"
    );

    let before = cache_counters(&view, cx);
    publish_snapshot(&view, cx, |snapshot| snapshot.media_imports.clear());

    assert_eq!(
        cache_counters(&view, cx).rebuilds,
        before.rebuilds + 1,
        "the completion must rebuild the cached page exactly once"
    );
    assert_eq!(
        cached_importing(&view, cx, node),
        Some(false),
        "the finished scan must clear the card on that publish alone"
    );
}

/// A scan reports progress on every service poll (`scanned`/`found` advance
/// while the job runs). Those counts are hot-layer data: keying them would
/// rebuild the whole page per tick, while the progress line already reads them
/// from the snapshot on every displayed frame. The cached page and its world
/// must replay across ticks, and the snapshot carrying the new count is what
/// the hot layer paints.
#[gpui_kit::test]
fn a_scan_progress_tick_replays_the_cached_page(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    publish_snapshot(&view, cx, |snapshot| {
        snapshot.media_imports.push(MediaImport {
            node,
            playlist: 0,
            scanned: 2,
            found: 1,
        });
    });
    let before = cache_counters(&view, cx);
    let world_before = view.read_with(cx, |shell, _| {
        Arc::clone(
            &shell
                .graph_view
                .world_cache
                .as_ref()
                .expect("the graph page holds a cached world")
                .world,
        )
    });

    for scanned in [9, 40, 120] {
        publish_snapshot(&view, cx, |snapshot| {
            let import = &mut snapshot.media_imports[0];
            import.scanned = scanned;
            import.found = scanned - 1;
        });
        assert_eq!(
            cache_counters(&view, cx),
            before,
            "a progress tick must not rebuild the page or re-project the world"
        );
        assert!(
            view.read_with(cx, |shell, _| Arc::ptr_eq(
                &shell
                    .graph_view
                    .world_cache
                    .as_ref()
                    .expect("the graph page holds a cached world")
                    .world,
                &world_before,
            )),
            "a progress tick must replay the world the page already holds"
        );
        assert_eq!(
            cached_importing(&view, cx, node),
            Some(true),
            "the card keeps importing while the counts move"
        );
        // What the hot layer paints per frame: the live count the poll moved.
        assert_eq!(
            view.read_with(cx, |shell, cx| {
                shell.state.read(cx).snapshot.media_imports[0].scanned
            }),
            scanned,
            "the progress count rides the snapshot into the hot layer"
        );
    }
}
