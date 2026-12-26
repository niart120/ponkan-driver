//! Ponkan の映像・音声処理を Windows API から独立して扱うライブラリ。

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod audio;
pub mod protocol;
pub mod video;
