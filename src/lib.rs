//! dahdit: decode Morse code from a WAV recording, and encode text as Morse audio.
//!
//! The decoder works in stages, each in its own module: [`wav`] reads the file, [`dsp`] finds
//! the keyed tone and turns it into an amplitude envelope, and [`decode`] cuts the envelope
//! into marks and gaps, sorts them by length with the exact clustering in [`cluster`], and
//! reads the letters off with [`morse`]. [`synth`] goes the other way and is what the tests
//! use to produce recordings with known content.

pub mod cluster;
pub mod decode;
pub mod dsp;
pub mod morse;
pub mod rng;
pub mod synth;
pub mod wav;
