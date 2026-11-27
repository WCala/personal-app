// Su Windows, in release, non aprire anche una finestra di console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    personal_lib::run()
}
