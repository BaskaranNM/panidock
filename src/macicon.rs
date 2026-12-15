//! macOS: show the Panidock icon in the Dock and the app switcher. A plain binary has no bundle to
//! take an icon from, so the picture is handed to AppKit at run time.

use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use std::ffi::c_void;

const PNG: &[u8] = include_bytes!("../assets/icon/panidock-512.png");

#[allow(dead_code)]
pub fn set_dock_icon() {
    unsafe {
        let data: *mut AnyObject =
            msg_send![class!(NSData), dataWithBytes: PNG.as_ptr().cast::<c_void>(), length: PNG.len()];
        if data.is_null() {
            return;
        }
        let alloc: *mut AnyObject = msg_send![class!(NSImage), alloc];
        if alloc.is_null() {
            return;
        }
        let image: *mut AnyObject = msg_send![alloc, initWithData: data];
        if image.is_null() {
            return;
        }
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        // AppKit keeps the image; it lives as long as the app does.
        let _: () = msg_send![app, setApplicationIconImage: image];
    }
}
