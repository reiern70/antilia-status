//! Compiles the crate again when a migration changes, since `sqlx::migrate!` reads them into the binary.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
