//! macOS: a CGEventTap sees every mouse event. While forwarding, events are swallowed and
//! the cursor is detached from the mouse, so this Mac's cursor stays put.

use crate::bridge::{BTN_BACK, BTN_FORWARD, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::BRIDGE;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

type CFMachPortRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFStringRef = *const c_void;
type CGEventRef = *mut c_void;
type CGEventTapProxy = *mut c_void;
type CGEventType = u32;
type CGEventMask = u64;
type TapCallback =
    extern "C" fn(CGEventTapProxy, CGEventType, CGEventRef, *mut c_void) -> CGEventRef;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: CGEventMask,
        callback: TapCallback,
        user_info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetDoubleValueField(event: CGEventRef, field: u32) -> f64;
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u32) -> i32;
    fn AXIsProcessTrusted() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFMachPortCreateRunLoopSource(
        alloc: *const c_void,
        port: CFMachPortRef,
        order: isize,
    ) -> CFRunLoopSourceRef;
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopRun();
    static kCFRunLoopCommonModes: CFStringRef;
}

// Event types
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const RIGHT_DOWN: u32 = 3;
const RIGHT_UP: u32 = 4;
const MOUSE_MOVED: u32 = 5;
const LEFT_DRAGGED: u32 = 6;
const RIGHT_DRAGGED: u32 = 7;
const KEY_DOWN: u32 = 10;
const SCROLL_WHEEL: u32 = 22;
const OTHER_DOWN: u32 = 25;
const OTHER_UP: u32 = 26;
const OTHER_DRAGGED: u32 = 27;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
// Trackpad gestures (pinch, rotate, swipe, smart zoom, force touch): swallowed while forwarding.
const GESTURE_TYPES: [u32; 9] = [18, 19, 20, 29, 30, 31, 32, 33, 34];

// Event fields
const MOUSE_BUTTON_NUMBER: u32 = 3;
const MOUSE_DELTA_X: u32 = 4;
const MOUSE_DELTA_Y: u32 = 5;
const KEYCODE: u32 = 9;
const SCROLL_DELTA_AXIS1: u32 = 11;
const SCROLL_DELTA_AXIS2: u32 = 12;
const SCROLL_IS_CONTINUOUS: u32 = 88;
const SCROLL_POINT_DELTA_AXIS1: u32 = 96;
const SCROLL_POINT_DELTA_AXIS2: u32 = 97;

const FLAG_CONTROL: u64 = 0x0004_0000;
const FLAG_OPTION: u64 = 0x0008_0000;
const KEY_M: i64 = 46;
const KEY_Q: i64 = 12;

static TAP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// Set after a Control+Option+click toggled forwarding, so the matching mouse-up is swallowed too.
static SWALLOW_UP: AtomicBool = AtomicBool::new(false);

pub fn release() {
    unsafe {
        CGAssociateMouseAndMouseCursorPosition(1);
    }
}

fn freeze(on: bool) {
    unsafe {
        CGAssociateMouseAndMouseCursorPosition(if on { 0 } else { 1 });
    }
}

fn other_button_bit(event: CGEventRef) -> u8 {
    match unsafe { CGEventGetIntegerValueField(event, MOUSE_BUTTON_NUMBER) } {
        2 => BTN_MIDDLE,
        3 => BTN_BACK,
        4 => BTN_FORWARD,
        _ => 0,
    }
}

extern "C" fn callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: CGEventRef,
    _user: *mut c_void,
) -> CGEventRef {
    if ty == TAP_DISABLED_BY_TIMEOUT || ty == TAP_DISABLED_BY_USER_INPUT {
        let tap = TAP.load(Ordering::Relaxed);
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return event;
    }
    let Some(b) = BRIDGE.get() else { return event };

    if ty == KEY_DOWN {
        let flags = unsafe { CGEventGetFlags(event) };
        if flags & FLAG_CONTROL != 0 && flags & FLAG_OPTION != 0 {
            match unsafe { CGEventGetIntegerValueField(event, KEYCODE) } {
                KEY_M => {
                    let on = b.toggle();
                    freeze(on);
                    return null_mut();
                }
                KEY_Q => {
                    b.set_active(false);
                    release();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    eprintln!("bye");
                    std::process::exit(0);
                }
                _ => {}
            }
        }
        return event;
    }

    // Control+Option+click toggles too. Mouse events carry modifier flags even without
    // Input Monitoring access, so this works when key events are not delivered.
    if ty == LEFT_DOWN || ty == RIGHT_DOWN {
        let flags = unsafe { CGEventGetFlags(event) };
        if flags & FLAG_CONTROL != 0 && flags & FLAG_OPTION != 0 {
            let on = b.toggle();
            freeze(on);
            SWALLOW_UP.store(true, Ordering::Relaxed);
            return null_mut();
        }
    }
    if (ty == LEFT_UP || ty == RIGHT_UP) && SWALLOW_UP.swap(false, Ordering::Relaxed) {
        return null_mut();
    }

    if !b.is_active() {
        return event;
    }

    unsafe {
        match ty {
            MOUSE_MOVED | LEFT_DRAGGED | RIGHT_DRAGGED | OTHER_DRAGGED => {
                b.on_move(
                    CGEventGetDoubleValueField(event, MOUSE_DELTA_X),
                    CGEventGetDoubleValueField(event, MOUSE_DELTA_Y),
                );
            }
            LEFT_DOWN => b.on_button(BTN_LEFT, true),
            LEFT_UP => b.on_button(BTN_LEFT, false),
            RIGHT_DOWN => b.on_button(BTN_RIGHT, true),
            RIGHT_UP => b.on_button(BTN_RIGHT, false),
            OTHER_DOWN => b.on_button(other_button_bit(event), true),
            OTHER_UP => b.on_button(other_button_bit(event), false),
            SCROLL_WHEEL => {
                // macOS: axis1 > 0 = scroll up, axis2 > 0 = scroll left. HID pan > 0 = right.
                if CGEventGetIntegerValueField(event, SCROLL_IS_CONTINUOUS) != 0 {
                    b.on_scroll(
                        CGEventGetDoubleValueField(event, SCROLL_POINT_DELTA_AXIS1),
                        -CGEventGetDoubleValueField(event, SCROLL_POINT_DELTA_AXIS2),
                        b.settings.scroll_px,
                    );
                } else {
                    b.on_scroll(
                        CGEventGetIntegerValueField(event, SCROLL_DELTA_AXIS1) as f64,
                        -(CGEventGetIntegerValueField(event, SCROLL_DELTA_AXIS2) as f64),
                        1.0,
                    );
                }
            }
            _ => {}
        }
    }
    null_mut() // swallow: this Mac must not react while the mouse is on the other computer
}

pub fn run() {
    if !unsafe { AXIsProcessTrusted() } {
        eprintln!(
            "This program needs Accessibility access to capture the mouse.\n\
             Open System Settings > Privacy & Security > Accessibility, turn on the app you run this from\n\
             (Terminal, iTerm, ...), then restart that app and run this again."
        );
    }

    if !unsafe { CGPreflightListenEventAccess() } {
        unsafe { CGRequestListenEventAccess() };
        eprintln!(
            "No Input Monitoring access: the Control+Option+M keys will not reach this program.\n\
             Use Control+Option+click to switch instead, or turn the app you run this from on in\n\
             System Settings > Privacy & Security > Input Monitoring and restart it."
        );
    }

    let mut mask: CGEventMask = 0;
    for t in [
        LEFT_DOWN,
        LEFT_UP,
        RIGHT_DOWN,
        RIGHT_UP,
        MOUSE_MOVED,
        LEFT_DRAGGED,
        RIGHT_DRAGGED,
        KEY_DOWN,
        SCROLL_WHEEL,
        OTHER_DOWN,
        OTHER_UP,
        OTHER_DRAGGED,
    ]
    .into_iter()
    .chain(GESTURE_TYPES)
    {
        mask |= 1u64 << t;
    }

    unsafe {
        // kCGSessionEventTap = 1, kCGHeadInsertEventTap = 0, kCGEventTapOptionDefault = 0
        let tap = CGEventTapCreate(1, 0, 0, mask, callback, null_mut());
        if tap.is_null() {
            eprintln!(
                "Could not capture the mouse: macOS refused the event tap.\n\
                 Give your terminal app Accessibility (and Input Monitoring) access in\n\
                 System Settings > Privacy & Security, restart it, and try again."
            );
            std::process::exit(1);
        }
        TAP.store(tap, Ordering::Relaxed);
        let src = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        CFRunLoopRun();
    }
}
