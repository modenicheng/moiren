use moiren_app::{
    service::*,
    ui::{Page, WindowPresentation, WorkspaceView},
};

#[test]
fn pure_presentation_hide_and_recreate_leaves_idle_service_untouched() {
    let runtime = crate::common::service();
    let handle = runtime.handle();
    let mut presentation = WindowPresentation::default();
    presentation.show();
    presentation.workspace = WorkspaceView::Page(Page::Graph);
    presentation.hide_to_tray();
    assert!(!presentation.visible);
    let mut replacement = WindowPresentation::default();
    replacement.show();
    assert!(replacement.visible);
    // Reads are intentionally nonblocking and may race the service publisher.
    let snapshot = crate::common::wait_snapshot(&handle);
    assert_eq!(snapshot.phase, SessionPhase::Idle);
    crate::common::finish(runtime);
}

#[test]
fn full_ordinary_mailbox_cannot_hide_exit() {
    let (handle, mailbox) = ServiceMailbox::new(std::thread::current());
    while handle.try_request(AppRequest::RedoGraph).is_ok() {}
    assert_eq!(
        handle.try_request(AppRequest::UndoGraph),
        Err(DispatchError::Busy)
    );
    handle.request_exit();
    assert!(mailbox.exit_requested());
    assert_eq!(
        handle.try_request(AppRequest::UndoGraph),
        Err(DispatchError::Exiting)
    );
}
