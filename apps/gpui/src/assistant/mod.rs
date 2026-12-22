//! The Rigel assistant: the agent runners and their dispatch, the Bash/SSH
//! permission policy (hook + PATH shim) and the parsing of the
//! action/question/alert/watch blocks the model writes.

pub mod agents;
pub mod approve;
pub mod blocks;
pub mod bridge;
mod codex;
mod gemini;
pub mod guard;
mod opencode;
pub mod policy;
mod prompt;
pub mod ssh;
pub mod suggestions;
pub mod watch;
