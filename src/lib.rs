//! ProResのMOVを、1バイトも変えずに小さくする。
//!
//! ほかのプログラムから使うときは、[`archive::pack`] と [`archive::unpack`] を呼ぶ。

pub mod archive;
pub mod chunk;
mod coder;
pub mod hash;
pub mod io;
mod job;
mod model;
pub mod mov;
pub mod prores;

pub use model::Mode;
