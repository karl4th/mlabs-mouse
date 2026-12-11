//! Mouse capture per operating system. Each module provides:
//!   run()      install the hooks and block forever (hotkeys toggle forwarding / quit)
//!   release()  give the cursor back to this computer (safe to call from any thread)

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{release, run};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{release, run};

#[cfg(not(any(target_os = "macos", windows)))]
pub fn run() {
    eprintln!("mouse capture is implemented for macOS and Windows only");
    std::process::exit(1);
}
#[cfg(not(any(target_os = "macos", windows)))]
pub fn release() {}
