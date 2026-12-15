//! macOS: ask before quitting from the app menu, Cmd+Q or the Dock.
//!
//! Those paths call `[NSApp terminate:]`, which never produces a window close request, so the
//! window-level confirmation is bypassed. We add `applicationShouldTerminate:` to the app
//! delegate; returning "cancel" aborts the termination and lets the UI show its own dialog.

use objc2::runtime::{AnyObject, Sel};
use objc2::{class, msg_send, sel};
use std::ffi::c_char;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set when a quit was blocked and the UI should confirm it.
pub static REQUESTED: AtomicBool = AtomicBool::new(false);
type Wake = Box<dyn Fn() + Send + Sync>;
static WAKE: OnceLock<Wake> = OnceLock::new();

const TERMINATE_NOW: usize = 1;
const TERMINATE_CANCEL: usize = 0;

extern "C" fn should_terminate(_this: *mut AnyObject, _cmd: Sel, _sender: *mut AnyObject) -> usize {
    if !crate::runner::has_live() {
        return TERMINATE_NOW;
    }
    REQUESTED.store(true, Ordering::SeqCst);
    if let Some(wake) = WAKE.get() {
        wake();
    }
    TERMINATE_CANCEL
}

/// `wake` is called when a quit was blocked so the front-end redraws and shows its dialog.
pub fn install(wake: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(wake));
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let delegate: *mut AnyObject = msg_send![app, delegate];
        if delegate.is_null() {
            return;
        }
        let cls: *mut AnyObject = msg_send![delegate, class];
        let imp: unsafe extern "C-unwind" fn() = std::mem::transmute(should_terminate as *const ());
        // `Sel` is a transparent wrapper around the runtime's selector pointer.
        let selector = std::mem::transmute(sel!(applicationShouldTerminate:));
        let added = objc2::ffi::class_addMethod(cls.cast(), selector, imp, c"Q@:@".as_ptr() as *const c_char);
        // Not added when the delegate already implements it; then Cmd-Q is not intercepted.
        if !added.as_bool() {
            eprintln!("panidock: could not hook applicationShouldTerminate:; quit from the menu will not ask first");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Entry;
    use crate::runner::Proc;
    use crate::testutil::lock;
    use std::time::{Duration, Instant};

    fn call() -> usize {
        should_terminate(std::ptr::null_mut(), sel!(applicationShouldTerminate:), std::ptr::null_mut())
    }

    fn wait(limit: Duration, mut ok: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        ok()
    }

    #[test]
    fn constants_match_the_appkit_contract() {
        // NSTerminateCancel = 0, NSTerminateNow = 1.
        assert_eq!(TERMINATE_CANCEL, 0);
        assert_eq!(TERMINATE_NOW, 1);
    }

    #[test]
    fn terminates_immediately_when_nothing_is_running() {
        let _g = lock();
        // Runner tests in other modules may briefly have a child alive; wait for a quiet moment.
        let mut result = None;
        let quiet = wait(Duration::from_secs(30), || {
            if crate::runner::has_live() {
                return false;
            }
            REQUESTED.store(false, Ordering::SeqCst);
            result = Some(call());
            // A child started between the check and the call would have cancelled the quit.
            result == Some(TERMINATE_NOW)
        });
        assert!(quiet, "never saw an idle runner; last result {result:?}");
        assert!(!REQUESTED.load(Ordering::SeqCst), "an immediate quit must not ask for confirmation");
    }

    #[test]
    fn cancels_and_requests_confirmation_while_a_command_is_live() {
        let _g = lock();
        // A short-lived child, stopped again before the test ends.
        let p = Proc::new();
        p.start(&Entry { name: "t".into(), command: "sleep 20".into(), ..Default::default() });
        assert!(wait(Duration::from_secs(10), || crate::runner::has_live()), "child never registered");

        // The wake-up goes to a no-op rather than a window.
        let _ = WAKE.set(Box::new(|| {}));
        REQUESTED.store(false, Ordering::SeqCst);
        let r = call();
        let requested = REQUESTED.swap(false, Ordering::SeqCst);

        p.stop();
        wait(Duration::from_secs(10), || !p.is_active());
        assert_eq!(r, TERMINATE_CANCEL);
        assert!(requested);
    }

    #[test]
    fn requested_flag_roundtrip() {
        let _g = lock();
        REQUESTED.store(true, Ordering::SeqCst);
        assert!(REQUESTED.swap(false, Ordering::SeqCst));
        assert!(!REQUESTED.load(Ordering::SeqCst));
    }
}
