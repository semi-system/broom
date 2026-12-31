//! Write the same self-contained downloads as the embedded documentation.
#![cfg(not(test))]

#[path = "../../contract.rs"]
mod contract;

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let output = std::env::args_os().nth(1).expect("output directory");
    contract::export(&dir, std::path::Path::new(&output));
}
