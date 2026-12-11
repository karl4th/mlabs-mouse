//! Platform-independent state: turns captured mouse input into packets for the ESP32.
//!
//! Packet (9 bytes): 0xA5, buttons, dx_lo, dx_hi, dy_lo, dy_hi, wheel(i8), hwheel(i8), checksum
//! checksum = XOR of bytes 1..=7. Buttons: bit0 left, bit1 right, bit2 middle, bit3 back, bit4 forward.

use std::sync::mpsc::Sender;
use std::sync::Mutex;

pub const BTN_LEFT: u8 = 1 << 0;
pub const BTN_RIGHT: u8 = 1 << 1;
pub const BTN_MIDDLE: u8 = 1 << 2;
pub const BTN_BACK: u8 = 1 << 3;
pub const BTN_FORWARD: u8 = 1 << 4;

pub type Packet = [u8; 9];

pub fn encode(buttons: u8, dx: i16, dy: i16, wheel: i8, pan: i8) -> Packet {
    let x = dx.to_le_bytes();
    let y = dy.to_le_bytes();
    let mut p = [
        0xA5,
        buttons & 0x1F,
        x[0],
        x[1],
        y[0],
        y[1],
        wheel as u8,
        pan as u8,
        0,
    ];
    p[8] = p[1..8].iter().fold(0, |a, b| a ^ b);
    p
}

/// Merges queued packets into as few as possible: consecutive packets with the same buttons
/// are summed, and a button change always starts a new packet so clicks keep their order.
pub fn coalesce(packets: &[Packet]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 * 4);
    let mut cur: Option<(u8, i32, i32, i32, i32)> = None;
    let flush = |out: &mut Vec<u8>, c: (u8, i32, i32, i32, i32)| {
        out.extend_from_slice(&encode(c.0, c.1 as i16, c.2 as i16, c.3 as i8, c.4 as i8));
    };
    for p in packets {
        let b = p[1];
        let dx = i16::from_le_bytes([p[2], p[3]]) as i32;
        let dy = i16::from_le_bytes([p[4], p[5]]) as i32;
        let w = p[6] as i8 as i32;
        let h = p[7] as i8 as i32;
        cur = match cur {
            Some(c)
                if c.0 == b
                    && (c.1 + dx).abs() <= 32767
                    && (c.2 + dy).abs() <= 32767
                    && (c.3 + w).abs() <= 127
                    && (c.4 + h).abs() <= 127 =>
            {
                Some((b, c.1 + dx, c.2 + dy, c.3 + w, c.4 + h))
            }
            Some(c) => {
                flush(&mut out, c);
                Some((b, dx, dy, w, h))
            }
            None => Some((b, dx, dy, w, h)),
        };
    }
    if let Some(c) = cur {
        flush(&mut out, c);
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Pointer speed multiplier.
    pub speed: f64,
    /// Trackpad pixels per wheel notch (macOS continuous scrolling).
    pub scroll_px: f64,
    /// Reverse vertical and horizontal scroll direction.
    pub invert_scroll: bool,
    /// Mirror the cursor position (any source) instead of capturing the mouse (Windows).
    pub follow_cursor: bool,
}

struct State {
    active: bool,
    buttons: u8,
    fx: f64,
    fy: f64,
    sv: f64,
    sh: f64,
}

pub struct Bridge {
    tx: Sender<Packet>,
    pub settings: Settings,
    st: Mutex<State>,
}

impl Bridge {
    pub fn new(tx: Sender<Packet>, settings: Settings) -> Self {
        Bridge {
            tx,
            settings,
            st: Mutex::new(State {
                active: false,
                buttons: 0,
                fx: 0.0,
                fy: 0.0,
                sv: 0.0,
                sh: 0.0,
            }),
        }
    }

    pub fn is_active(&self) -> bool {
        self.st.lock().unwrap().active
    }

    /// Switch forwarding on or off. Turning it off releases every remote button.
    pub fn set_active(&self, on: bool) {
        let mut st = self.st.lock().unwrap();
        if st.active == on {
            return;
        }
        st.active = on;
        st.buttons = 0;
        st.fx = 0.0;
        st.fy = 0.0;
        st.sv = 0.0;
        st.sh = 0.0;
        let _ = self.tx.send(encode(0, 0, 0, 0, 0));
        drop(st);
        if on {
            eprintln!(">> Mouse -> remote computer (Ctrl+Alt+M to come back)");
        } else {
            eprintln!(">> Mouse -> this computer");
        }
    }

    pub fn toggle(&self) -> bool {
        let on = !self.is_active();
        self.set_active(on);
        on
    }

    /// Relative pointer motion in screen pixels.
    pub fn on_move(&self, dx: f64, dy: f64) {
        let mut st = self.st.lock().unwrap();
        if !st.active {
            return;
        }
        st.fx += dx * self.settings.speed;
        st.fy += dy * self.settings.speed;
        let ix = st.fx.trunc().clamp(-32767.0, 32767.0);
        let iy = st.fy.trunc().clamp(-32767.0, 32767.0);
        st.fx -= ix;
        st.fy -= iy;
        if ix != 0.0 || iy != 0.0 {
            let _ = self.tx.send(encode(st.buttons, ix as i16, iy as i16, 0, 0));
        }
    }

    pub fn on_button(&self, bit: u8, down: bool) {
        let mut st = self.st.lock().unwrap();
        if !st.active {
            return;
        }
        let b = if down {
            st.buttons | bit
        } else {
            st.buttons & !bit
        };
        if b != st.buttons {
            st.buttons = b;
            let _ = self.tx.send(encode(b, 0, 0, 0, 0));
        }
    }

    /// Scroll input. `v` positive = scroll up, `h` positive = scroll right.
    /// `per_notch` is how many input units make one wheel notch.
    pub fn on_scroll(&self, v: f64, h: f64, per_notch: f64) {
        let mut st = self.st.lock().unwrap();
        if !st.active {
            return;
        }
        let sign = if self.settings.invert_scroll {
            -1.0
        } else {
            1.0
        };
        st.sv += sign * v / per_notch;
        st.sh += sign * h / per_notch;
        let nv = st.sv.trunc().clamp(-127.0, 127.0);
        let nh = st.sh.trunc().clamp(-127.0, 127.0);
        st.sv -= nv;
        st.sh -= nh;
        if nv != 0.0 || nh != 0.0 {
            let _ = self.tx.send(encode(st.buttons, 0, 0, nv as i8, nh as i8));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn encode_layout_and_checksum() {
        let p = encode(BTN_LEFT, -2, 300, 1, -1);
        assert_eq!(p[0], 0xA5);
        assert_eq!(p[1], 1);
        assert_eq!(i16::from_le_bytes([p[2], p[3]]), -2);
        assert_eq!(i16::from_le_bytes([p[4], p[5]]), 300);
        assert_eq!(p[6] as i8, 1);
        assert_eq!(p[7] as i8, -1);
        assert_eq!(p[1..8].iter().fold(0u8, |a, b| a ^ b), p[8]);
    }

    #[test]
    fn coalesce_merges_motion_and_keeps_clicks() {
        let ps = [
            encode(0, 3, 1, 0, 0),
            encode(0, 4, -2, 1, 0),
            encode(BTN_LEFT, 0, 0, 0, 0),
            encode(BTN_LEFT, 5, 5, 0, 0),
            encode(0, 0, 0, 0, 0),
        ];
        let out = coalesce(&ps);
        assert_eq!(out.len(), 27);
        assert_eq!(&out[0..9], &encode(0, 7, -1, 1, 0));
        assert_eq!(&out[9..18], &encode(BTN_LEFT, 5, 5, 0, 0));
        assert_eq!(&out[18..27], &encode(0, 0, 0, 0, 0));
    }

    #[test]
    fn inactive_sends_nothing_and_fractions_accumulate() {
        let (tx, rx) = channel();
        let b = Bridge::new(
            tx,
            Settings {
                speed: 1.0,
                scroll_px: 10.0,
                invert_scroll: false,
                follow_cursor: false,
            },
        );
        b.on_move(5.0, 5.0);
        assert!(rx.try_recv().is_err());
        b.set_active(true);
        rx.try_recv().unwrap(); // release-all packet
        b.on_move(0.6, 0.0);
        assert!(rx.try_recv().is_err());
        b.on_move(0.6, 0.0);
        let p = rx.try_recv().unwrap();
        assert_eq!(i16::from_le_bytes([p[2], p[3]]), 1);
        b.on_scroll(25.0, 0.0, 10.0);
        let p = rx.try_recv().unwrap();
        assert_eq!(p[6] as i8, 2);
        b.on_button(BTN_RIGHT, true);
        assert_eq!(rx.try_recv().unwrap()[1], BTN_RIGHT);
        b.set_active(false);
        assert_eq!(rx.try_recv().unwrap()[1], 0);
    }
}
