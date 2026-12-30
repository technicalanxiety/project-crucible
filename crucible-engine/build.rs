//! Rebuilds the crate when migrations change, because they are embedded in it.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
