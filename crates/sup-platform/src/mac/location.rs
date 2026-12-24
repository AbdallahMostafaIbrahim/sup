//! The Mac's location through Core Location. macOS asks the user first.

use crate::location::Failure;
use dispatch2::DispatchQueue;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_location::{
    CLAuthorizationStatus, CLError, CLLocation, CLLocationManager, CLLocationManagerDelegate,
    kCLLocationAccuracyHundredMeters,
};
use objc2_foundation::{NSArray, NSError};
use std::{
    cell::{Cell, RefCell},
    sync::mpsc,
    time::Duration,
};

/// Long enough to read and answer the permission question.
const WAIT: Duration = Duration::from_secs(90);

type Answer = Result<(f64, f64), Failure>;

struct State {
    reply: mpsc::Sender<Answer>,
    asked: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject has no subclassing rules and there is no Drop.
    #[unsafe(super(NSObject))]
    #[name = "SupLocationDelegate"]
    #[ivars = State]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl CLLocationManagerDelegate for Delegate {
        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn authorization(&self, manager: &CLLocationManager) {
            self.step(manager);
        }

        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn found(&self, _: &CLLocationManager, places: &NSArray<CLLocation>) {
            if let Some(place) = places.lastObject() {
                // SAFETY: reads a value of an immutable object.
                let at = unsafe { place.coordinate() };
                self.finish(Ok((at.latitude, at.longitude)));
            }
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn failed(&self, _: &CLLocationManager, error: &NSError) {
            self.finish(Err(if error.code() == CLError::Denied.0 {
                Failure::Denied
            } else {
                Failure::Unavailable
            }));
        }
    }
);

impl Delegate {
    fn finish(&self, answer: Answer) {
        let _ = self.ivars().reply.send(answer);
    }

    /// Ask for permission, then for the location, once each.
    fn step(&self, manager: &CLLocationManager) {
        // SAFETY: the manager belongs to this, the main, thread.
        unsafe {
            match manager.authorizationStatus() {
                CLAuthorizationStatus::NotDetermined => {
                    if !self.ivars().asked.replace(true) {
                        manager.requestWhenInUseAuthorization();
                    }
                }
                CLAuthorizationStatus::Denied | CLAuthorizationStatus::Restricted => {
                    self.finish(Err(Failure::Denied));
                }
                _ => manager.requestLocation(),
            }
        }
    }
}

thread_local! {
    /// The request that runs now. The manager holds its delegate weakly.
    static LIVE: RefCell<Option<(Retained<CLLocationManager>, Retained<Delegate>)>> =
        const { RefCell::new(None) };
}

pub fn current() -> Answer {
    // The answer needs the main thread's event loop, so it cannot wait there.
    if MainThreadMarker::new().is_some() {
        return Err(Failure::Unavailable);
    }
    let (tx, rx) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        let delegate = Delegate::alloc().set_ivars(State {
            reply: tx,
            asked: Cell::new(false),
        });
        // SAFETY: plain init, then calls on the thread that owns the manager.
        unsafe {
            let delegate: Retained<Delegate> = msg_send![super(delegate), init];
            let manager = CLLocationManager::new();
            manager.setDesiredAccuracy(kCLLocationAccuracyHundredMeters);
            LIVE.with(|l| *l.borrow_mut() = Some((manager.clone(), delegate.clone())));
            // Setting the delegate reports the current permission, which
            // starts the first step.
            manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }
    });
    let answer = rx.recv_timeout(WAIT).unwrap_or(Err(Failure::Unavailable));
    DispatchQueue::main().exec_async(|| LIVE.with(|l| drop(l.borrow_mut().take())));
    answer
}
