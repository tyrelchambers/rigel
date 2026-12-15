//! The Rigel assistant: the agent bridge, its Bash permission policy and the
//! parsing of the action/question/alert blocks the model writes.

pub mod blocks;
pub mod bridge;
pub mod policy;
mod prompt;
pub mod suggestions;
