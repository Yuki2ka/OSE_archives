//! API-only entry point: deliberately reuses the ordinary console and menu.
//! `api-only` only removes local GGUF/FFI entries from its existing selector.
mod common;
pub use common::console_bridge; // compatibility for entrypoints using crate::console_bridge
mod console;

fn main() {
    console::run_console();
}
