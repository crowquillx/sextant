//! The player's own Path of Building, run without its window, to say what an item would do to
//! a build: damage, life, defences and resistances before and after equipping it.
//!
//! Sextant does not calculate any of this itself. It finds the Path of Building the player has
//! installed ([`locate`]), starts it in a separate process ([`Pob`], which runs
//! `sextant pob-worker`, see [`worker`]) and asks it the same question its item tooltip answers
//! when an item is pasted into the Items tab. A crash, hang or runaway allocation in that
//! process can't take Sextant down: it has a memory limit and time limits, and is started again
//! on the next question.
//!
//! Path of Building is only read. Its update check, downloads and every file it would write
//! are switched off before its code runs.
//!
//! ```no_run
//! use sextant_core::Game;
//! use sextant_pob::{Pob, WorkerCommand, locate};
//!
//! let install = locate::find(Game::Poe1, None).into_iter().next().expect("no Path of Building found");
//! let mut pob = Pob::new(install, WorkerCommand::current_exe()?);
//! let before = pob.load_build(&std::fs::read_to_string("build.xml")?)?;
//! let cmp = pob.compare(&std::fs::read_to_string("item.txt")?, None)?;
//! if let Some(best) = cmp.slots.first() {
//!     println!("{} in {}: {:?} → {:?} DPS", cmp.item, best.label, before.stats.dps(), best.after.dps());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod client;
pub mod locate;
pub mod protocol;
pub mod stats;
pub mod worker;

#[cfg(feature = "engine")]
pub mod engine;
#[cfg(feature = "engine")]
mod utf8;

pub use client::{Limits, Pob, PobError, WorkerCommand};
pub use locate::{Install, InstallKind};
pub use stats::{Baseline, Comparison, SlotComparison, StatChange, Stats};
