//! mlabs-mouse: capture this computer's mouse and send it over USB to an ESP32-S3,
//! which forwards it over Bluetooth as "M-Labs Mouse 1" to another computer.
//!
//!   Ctrl+Alt+M (Ctrl+Option+M on a Mac)  switch the mouse between this and the remote computer
//!   Ctrl+Alt+Q (Ctrl+Option+Q on a Mac)  quit

mod bridge;
mod platform;

use bridge::{Bridge, Packet, Settings};
use std::io::{Read, Write};
use std::sync::mpsc::channel;
use std::sync::OnceLock;
use std::time::Duration;

pub static BRIDGE: OnceLock<Bridge> = OnceLock::new();

const ESPRESSIF_VID: u16 = 0x303A;

fn usage() -> ! {
    eprintln!(
        "usage: mlabs-mouse [--port PORT] [--speed X] [--scroll-px N] [--invert-scroll] [--list] [--test]\n\
         \n\
         --port PORT       serial port of the ESP32 (default: found by Espressif USB id)\n\
         --speed X         pointer speed multiplier (default 1.0)\n\
         --scroll-px N     trackpad pixels per wheel notch on macOS (default 12)\n\
         --invert-scroll   reverse scroll direction\n\
         --list            list serial ports and exit\n\
         --follow-cursor   Windows: mirror the cursor, whatever moves it (also programs\n\
         \x20                 using SetCursorPos); starts forwarding right away\n\
         --test            no capture: move the remote cursor in a square and click once\n\
         \n\
         Ctrl+Alt+M (Ctrl+Option+M on a Mac) switches the mouse, Ctrl+Alt+Q quits."
    );
    std::process::exit(2);
}

fn find_port() -> Option<String> {
    let ports = serialport::available_ports().ok()?;
    for p in &ports {
        if let serialport::SerialPortType::UsbPort(u) = &p.port_type {
            if u.vid == ESPRESSIF_VID {
                // On macOS prefer the call-out device.
                return Some(p.port_name.replace("/dev/tty.", "/dev/cu."));
            }
        }
    }
    None
}

fn list_ports() {
    match serialport::available_ports() {
        Ok(ports) => {
            for p in ports {
                match p.port_type {
                    serialport::SerialPortType::UsbPort(u) => println!(
                        "{}  USB {:04x}:{:04x} {}",
                        p.port_name,
                        u.vid,
                        u.pid,
                        u.product.unwrap_or_default()
                    ),
                    _ => println!("{}", p.port_name),
                }
            }
        }
        Err(e) => eprintln!("cannot list ports: {e}"),
    }
}

fn main() {
    let mut port: Option<String> = None;
    let mut settings = Settings {
        speed: 1.0,
        scroll_px: 12.0,
        invert_scroll: false,
        follow_cursor: false,
    };
    let mut test = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => port = Some(args.next().unwrap_or_else(|| usage())),
            "--speed" => {
                settings.speed = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "--scroll-px" => {
                settings.scroll_px = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|v: &f64| *v > 0.0)
                    .unwrap_or_else(|| usage())
            }
            "--invert-scroll" => settings.invert_scroll = true,
            "--follow-cursor" => settings.follow_cursor = true,
            "--list" => {
                list_ports();
                return;
            }
            "--test" => test = true,
            _ => usage(),
        }
    }

    let port_name = match port.or_else(find_port) {
        Some(p) => p,
        None => {
            eprintln!(
                "ESP32 not found. Plug it into the USB port of the board, or pass --port. Ports:"
            );
            list_ports();
            std::process::exit(1);
        }
    };

    // Open without touching DTR/RTS: toggling them can reset the ESP32 and drop Bluetooth.
    let serial = match serialport::new(&port_name, 115_200)
        .timeout(Duration::from_millis(200))
        .open()
    {
        Ok(mut s) => {
            // The ESP32-S3 USB serial resets when RTS=1 while DTR=0, and boots into the
            // bootloader if DTR=1 at that moment. Drop RTS first, then DTR, so neither the
            // open nor the close (which also drops both lines) ever hits a reset state.
            let _ = s.write_request_to_send(false);
            let _ = s.write_data_terminal_ready(false);
            s
        }
        Err(e) => {
            eprintln!("cannot open {port_name}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("ESP32 on {port_name}");

    // One thread owns the port. On Windows a blocking read on a cloned handle stalls every
    // write until the read times out, which made the remote cursor lag badly. Packets that
    // queue up between writes are merged, so a 1000 Hz mouse never builds a backlog.
    let (tx, rx) = channel::<Packet>();
    let mut port = serial;
    let _ = port.write_all(b"?");
    std::thread::spawn(move || {
        let mut line = Vec::new();
        let mut rbuf = [0u8; 256];
        loop {
            let first = match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(p) => Some(p),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            };
            if let Some(p) = first {
                let mut pending = vec![p];
                pending.extend(rx.try_iter());
                let out = bridge::coalesce(&pending);
                if let Err(e) = port.write_all(&out) {
                    eprintln!("lost the ESP32 ({e}), giving the mouse back and quitting");
                    platform::release();
                    std::process::exit(1);
                }
            }
            // Status lines from the firmware ("# BLE connected" ...), read without blocking.
            if let Ok(n) = port.bytes_to_read() {
                if n > 0 {
                    let n = (n as usize).min(rbuf.len());
                    if let Ok(n) = port.read(&mut rbuf[..n]) {
                        for &c in &rbuf[..n] {
                            if c == b'\n' {
                                let s = String::from_utf8_lossy(&line);
                                let s = s.trim();
                                if !s.is_empty() {
                                    eprintln!("[esp32] {}", s.trim_start_matches("# "));
                                }
                                line.clear();
                            } else if c != b'\r' {
                                line.push(c);
                            }
                        }
                    }
                }
            }
        }
    });

    if BRIDGE.set(Bridge::new(tx, settings)).is_err() {
        unreachable!();
    }
    let bridge = BRIDGE.get().unwrap();

    ctrlc::set_handler(|| {
        if let Some(b) = BRIDGE.get() {
            b.set_active(false);
        }
        platform::release();
        std::thread::sleep(Duration::from_millis(50));
        std::process::exit(0);
    })
    .expect("Ctrl+C handler");

    if test {
        run_test(bridge);
        return;
    }

    eprintln!(
        "Ctrl+Alt+M (Ctrl+Option+M on a Mac): switch the mouse to the other computer and back"
    );
    #[cfg(target_os = "macos")]
    eprintln!("Control+Option+click: same switch, works even without Input Monitoring");
    eprintln!("Ctrl+Alt+Q (Ctrl+Option+Q on a Mac): quit");
    if settings.follow_cursor {
        if !cfg!(windows) {
            eprintln!("--follow-cursor is available on Windows only");
            std::process::exit(2);
        }
        eprintln!("Follow-cursor mode: the remote cursor repeats every move of this cursor");
        bridge.set_active(true);
    }
    platform::run();
}

/// Moves the remote cursor in a square and right-clicks once, without capturing anything.
fn run_test(b: &Bridge) {
    std::thread::sleep(Duration::from_millis(500));
    b.set_active(true);
    for (dx, dy) in [(10.0, 0.0), (0.0, 10.0), (-10.0, 0.0), (0.0, -10.0)] {
        for _ in 0..30 {
            b.on_move(dx, dy);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    b.on_button(bridge::BTN_RIGHT, true);
    std::thread::sleep(Duration::from_millis(60));
    b.on_button(bridge::BTN_RIGHT, false);
    std::thread::sleep(Duration::from_millis(100));
    b.set_active(false);
    std::thread::sleep(Duration::from_millis(300));
    eprintln!("test done");
}
