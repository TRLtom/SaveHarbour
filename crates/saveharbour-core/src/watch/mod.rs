//! Watch games and snapshot them when they exit.
//!
//! [`Daemon`] is driven from outside: the caller passes the time, sleeps as long
//! as [`Daemon::tick`] says, and calls [`Daemon::shutdown`] at the end. Every
//! failure becomes an [`Event::Error`]; nothing here ends the daemon.

mod child;
mod daemon;
mod event;
mod session;
mod taker;

pub use child::{Found, discover_in_child};
pub use daemon::{Catalog, Daemon, Listed, Listing, Timing, Wanted};
pub use event::{Event, GameRef, SCHEMA, Scope, Skip, Unwatched, Why};
pub use session::{Session, Step};
pub use taker::{EngineTaker, Outcome, Taker};
