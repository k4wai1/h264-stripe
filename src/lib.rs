#![forbid(unsafe_code)]

pub mod bench;
pub mod bench_route2;
pub mod bitstream;
pub mod decoder;
pub mod encoder;
pub mod flv;
pub mod font8x16;
pub mod inspect;
pub mod manifest;
pub mod overlay;
pub mod prepare;
pub mod rtmp;
pub mod sha256;
pub mod splice;

pub type Result<T> = std::result::Result<T, String>;
