//! Drag a file into Finder or another app with an AppKit drag session.

use crate::drag::Dropped;
use objc2::{
    AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
    NSDraggingSource, NSEvent, NSEventModifierFlags, NSEventType, NSWorkspace,
};
use objc2_foundation::{NSArray, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSURL};
use std::{cell::RefCell, path::Path};

define_class!(
    // SAFETY: NSObject has no subclassing rules and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SupDragSource"]
    struct Source;

    unsafe impl NSObjectProtocol for Source {}

    unsafe impl NSDraggingSource for Source {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }
);

thread_local! {
    static SOURCE: RefCell<Option<Retained<Source>>> = const { RefCell::new(None) };
}

/// Start the drag and return at once: AppKit runs it from the event loop.
/// `Copied` here only means the drag started.
pub fn files(path: &Path) -> Result<Dropped, String> {
    let mtm = MainThreadMarker::new().ok_or("drags start on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    let window = app.keyWindow().ok_or("Sup's window is not in front")?;
    let view = window.contentView().ok_or("the window has no view")?;
    let at = window.mouseLocationOutsideOfEventStream();
    // The drag needs the mouse event it follows. A timer runs between
    // events, so make one where the pointer is.
    let event =
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            NSEventType::LeftMouseDragged,
            at,
            NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            0,
            1,
            1.0,
        )
        .ok_or("macOS made no mouse event")?;
    let name = NSString::from_str(&path.to_string_lossy());
    let item = NSDraggingItem::initWithPasteboardWriter(
        NSDraggingItem::alloc(),
        ProtocolObject::from_ref(&*NSURL::fileURLWithPath(&name)),
    );
    let local = view.convertPoint_fromView(at, None);
    let side = 48.0;
    let frame = NSRect::new(
        NSPoint::new(local.x - side / 2.0, local.y - side / 2.0),
        NSSize::new(side, side),
    );
    let icon = NSWorkspace::sharedWorkspace().iconForFile(&name);
    // SAFETY: an NSImage is a valid drag image.
    unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
    let source = SOURCE.with(|s| {
        s.borrow_mut()
            .get_or_insert_with(|| {
                let source = Source::alloc(mtm).set_ivars(());
                // SAFETY: plain init.
                unsafe { msg_send![super(source), init] }
            })
            .clone()
    });
    view.beginDraggingSessionWithItems_event_source(
        &NSArray::from_retained_slice(&[item]),
        &event,
        ProtocolObject::from_ref(&*source),
    );
    Ok(Dropped::Copied)
}

pub fn left_button_down() -> bool {
    NSEvent::pressedMouseButtons() & 1 != 0
}
