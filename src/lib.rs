//! The shared base: what happened, read from the parser output, and the shapes the other libraries hand
//! each other. Players, positions, shots, fights, lines of sight, each round's story, a finding, a
//! play. Nothing here judges a player, and it uses no other library.

pub mod aim_metrics;
pub mod bystanders;
pub mod combat;
pub mod fights;
pub mod finding;
pub mod ground;
pub mod guides;
pub mod habits;
pub mod insights;
pub mod lurk;
pub mod model;
pub mod noise;
pub mod play;
pub mod sight;
pub mod story;
pub mod terrain;
pub mod traps;
pub mod watch;
