//! Lets an AI control the running IDE, and look at its logs when it is not running.

pub mod log;
mod paths;
#[cfg(test)]
mod testing;
#[cfg(unix)]
mod wire;
