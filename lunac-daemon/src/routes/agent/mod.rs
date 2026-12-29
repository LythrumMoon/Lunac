//! Agent slot lifecycle and chat history endpoints.
//!
//! Split by concern: slot/session state, pet persona injection, auto-evolve,
//! usage accounting, route dispatch, rewind/fork, subagent worktrees, event
//! streaming and chat-history storage. Public entry points are re-exported
//! here so `routes::agent::*` keeps its original surface.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_agent::checkpoint as agent_checkpoint;
use lunac_core::{agent, chat_history, session_export, subagent};

pub use dispatch::*;
pub use history::*;
pub use stream::*;
use auto_evolve::*;
use pet::*;
use session_ops::*;
use slots::*;
use state::*;
use usage::*;
use worktrees::*;

mod auto_evolve;
mod dispatch;
mod history;
mod pet;
mod pet_bootstrap;
mod session_ops;
mod slots;
mod state;
mod stream;
mod usage;
mod worktrees;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_more;
