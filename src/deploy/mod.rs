//! The development loop: build here, release, run and measure on the Deck.
pub mod bench;
pub mod frames;
pub mod release;
pub mod run;
pub mod source;

pub use bench::Benchmark;
pub use release::Release;
