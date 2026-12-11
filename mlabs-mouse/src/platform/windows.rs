//! Windows: low-level mouse and keyboard hooks. While forwarding, mouse events are blocked,
//! so this PC's cursor stays where it was; motion is measured against that spot.
//!
//! With --follow-cursor nothing is blocked: the cursor position is polled ~1000 times a second
//! and every change is sent, whatever moved it (the mouse, a trackpad, or a program calling
//! SetCursorPos/SendInput). Clicks and the wheel are forwarded and still reach this PC.

use crate::bridge::{BTN_BACK, BTN_FORWARD, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
use crate::BRIDGE;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Media::timeBeginPeriod;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, SetProcessDPIAware, SetWindowsHookExW, HC_ACTION,
    KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

const WHEEL_DELTA: f64 = 120.0;
const VK_M: u32 = 0x4D;
const VK_Q: u32 = 0x51;

static ANCHOR_X: AtomicI32 = AtomicI32::new(0);
static ANCHOR_Y: AtomicI32 = AtomicI32::new(0);

pub fn release() {
    // Blocking happens only inside the hooks; once forwarding is off the cursor is free again.
}

fn key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn set_anchor() {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    ANCHOR_X.store(p.x, Ordering::Relaxed);
    ANCHOR_Y.store(p.y, Ordering::Relaxed);
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && (wparam == WM_KEYDOWN as WPARAM || wparam == WM_SYSKEYDOWN as WPARAM)
    {
        let k = &*(lparam as *const KBDLLHOOKSTRUCT);
        if key_down(VK_CONTROL) && key_down(VK_MENU) {
            if let Some(b) = BRIDGE.get() {
                if k.vkCode == VK_M {
                    set_anchor();
                    b.toggle();
                    return 1;
                }
                if k.vkCode == VK_Q {
                    b.set_active(false);
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    eprintln!("bye");
                    std::process::exit(0);
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

fn hiword_signed(v: u32) -> i16 {
    (v >> 16) as u16 as i16
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return CallNextHookEx(null_mut(), code, wparam, lparam);
    }
    let Some(b) = BRIDGE.get() else {
        return CallNextHookEx(null_mut(), code, wparam, lparam);
    };
    if !b.is_active() {
        return CallNextHookEx(null_mut(), code, wparam, lparam);
    }
    let follow = b.settings.follow_cursor;
    let m = &*(lparam as *const MSLLHOOKSTRUCT);
    let xbit = || {
        if (m.mouseData >> 16) == 1 {
            BTN_BACK
        } else {
            BTN_FORWARD
        }
    };
    match wparam as u32 {
        WM_MOUSEMOVE if follow => {} // the polling thread sends cursor motion
        WM_MOUSEMOVE => {
            // The event is blocked, so the cursor stays at the anchor and pt is where it
            // would have gone: the difference is the motion.
            let dx = m.pt.x - ANCHOR_X.load(Ordering::Relaxed);
            let dy = m.pt.y - ANCHOR_Y.load(Ordering::Relaxed);
            b.on_move(dx as f64, dy as f64);
        }
        WM_LBUTTONDOWN => b.on_button(BTN_LEFT, true),
        WM_LBUTTONUP => b.on_button(BTN_LEFT, false),
        WM_RBUTTONDOWN => b.on_button(BTN_RIGHT, true),
        WM_RBUTTONUP => b.on_button(BTN_RIGHT, false),
        WM_MBUTTONDOWN => b.on_button(BTN_MIDDLE, true),
        WM_MBUTTONUP => b.on_button(BTN_MIDDLE, false),
        WM_XBUTTONDOWN => b.on_button(xbit(), true),
        WM_XBUTTONUP => b.on_button(xbit(), false),
        // Windows: wheel > 0 = up, hwheel > 0 = right; 120 per notch.
        WM_MOUSEWHEEL => b.on_scroll(hiword_signed(m.mouseData) as f64, 0.0, WHEEL_DELTA),
        WM_MOUSEHWHEEL => b.on_scroll(0.0, hiword_signed(m.mouseData) as f64, WHEEL_DELTA),
        _ => {}
    }
    if follow {
        // Mirror mode: this PC keeps getting its clicks too.
        return CallNextHookEx(null_mut(), code, wparam, lparam);
    }
    1 // block: this PC must not react while the mouse is on the other computer
}

/// Sends every change of the cursor position, whatever caused it.
fn follow_cursor_loop() {
    unsafe { timeBeginPeriod(1) }; // 1 ms sleep resolution instead of ~15 ms
    let mut last = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut last) };
    loop {
        std::thread::sleep(std::time::Duration::from_millis(1));
        let mut p = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut p) } == 0 {
            continue; // e.g. secure desktop (UAC, lock screen)
        }
        if p.x != last.x || p.y != last.y {
            if let Some(b) = BRIDGE.get() {
                b.on_move((p.x - last.x) as f64, (p.y - last.y) as f64);
            }
            last = p;
        }
    }
}

pub fn run() {
    unsafe {
        SetProcessDPIAware();
        let module = GetModuleHandleW(null());
        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0);
        let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0);
        if kb.is_null() || ms.is_null() {
            eprintln!("could not install the mouse/keyboard hooks");
            std::process::exit(1);
        }
        if BRIDGE.get().is_some_and(|b| b.settings.follow_cursor) {
            std::thread::spawn(follow_cursor_loop);
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {}
    }
}
