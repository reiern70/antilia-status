//! Monitors that report by themselves: the secret address a job calls when it is done. Issue #18.
//!
//! The scheduler takes such a monitor when its report is late, and records a failure without asking anything.

/// A new secret for the address a job calls, for a monitor about to be added.
pub fn new_key() -> String {
    let mut key = [0; 16];
    getrandom::fill(&mut key).expect("the system gives random bytes");
    key.iter().map(|byte| format!("{byte:02x}")).collect()
}
