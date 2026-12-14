//! Desktop binary; the app itself is in the library (shared with Android).

// Release builds on Windows: no console window behind the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tomo_app::run(std::env::args().collect())
}
