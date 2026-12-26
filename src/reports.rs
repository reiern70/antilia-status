//! Monitors that report by themselves: the secret address a job calls when it is done. Issue #18.
//!
//! The scheduler takes such a monitor when its report is late, and records a failure without asking anything.
