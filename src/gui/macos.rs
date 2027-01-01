//! Launch Services delivers URL events instead of passing command-line arguments.
//! Install the delegate after winit creates NSApplication and before the first event.
use super::{Action, Link, SyncSender};
use objc2::{
    ClassType, DeclaredClass, declare_class, msg_send_id, mutability, rc::Retained,
    runtime::ProtocolObject,
};
use objc2_app_kit::{NSApplication, NSApplicationDelegate};
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSURL};
use winit::{event_loop::EventLoop, platform::run_on_demand::EventLoopExtRunOnDemand};

declare_class!(
    struct Delegate;

    // SAFETY: This NSObject subclass and all AppKit callbacks run on the main thread.
    unsafe impl ClassType for Delegate {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "HypertellaURLDelegate";
    }
    impl DeclaredClass for Delegate {
        type Ivars = SyncSender<Action>;
    }
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSApplicationDelegate for Delegate {
        #[method(application:openURLs:)]
        fn open(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            for url in urls.iter() {
                // SAFETY: AppKit supplies valid NSURLs for the duration of this callback.
                if let Some(s) = unsafe { url.absoluteString() }
                    && let Ok(link) = Link::parse(&s.to_string())
                {
                    let _ = self.ivars().try_send(Action::Open(link));
                }
            }
        }
    }
);

pub fn run(
    opts: eframe::NativeOptions,
    create: eframe::AppCreator<'static>,
    tx: SyncSender<Action>,
) -> eframe::Result {
    let mut events = EventLoop::with_user_event().build()?;
    let mtm = MainThreadMarker::new().expect("AppKit runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: Initialize the delegate's only ivar before NSObject's initializer.
    let delegate: Retained<Delegate> =
        unsafe { msg_send_id![super(mtm.alloc::<Delegate>().set_ivars(tx)), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let mut gui = eframe::create_native("Hypertella", opts, create, &events);
    let result = events.run_app_on_demand(&mut gui);
    app.setDelegate(None);
    result?;
    Ok(())
}
