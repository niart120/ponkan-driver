//! Loopy new 3DS XL の 2D 転送を境界検査し、上下画面とステレオ PCM を取り出す。
//!
//! 一回の USB 読み取りが一つの取得単位になる。ボードのタイムスタンプは識別できて
//! いないため、呼び出し側で同じ転送の映像と音声に共通の取得時刻を付ける。

use core::fmt;

use crate::audio::StereoFrame;
use crate::video::{BOTTOM_SIZE, BYTES_PER_PIXEL, FrameLengthError, Layout, TOP_SIZE};

/// 2D 転送の先頭から映像が占めるバイト数。
pub const VIDEO_BYTES: usize = Layout::Top.byte_len() + Layout::Bottom.byte_len();
const AUDIO_BYTES: usize = 1096 * 16 * 2;
/// 一転送に含まれる左右組数の上限。重複確保を避けるために使う。
pub const MAX_STEREO_FRAMES: usize = AUDIO_BYTES / size_of::<StereoFrame>();
const ALIGNMENT: usize = 1024;
/// FTD3 の 2D ストリーム設定と一回の USB 読み取りで要求するバイト数。
pub const TRANSFER_BYTES: usize =
    (VIDEO_BYTES + AUDIO_BYTES + 2 * ALIGNMENT) / ALIGNMENT * ALIGNMENT;
/// cc3dsfs がエラー領域に達していないと判定する実転送長の上限。
pub const MAX_VALID_BYTES: usize = TRANSFER_BYTES - ALIGNMENT;
/// cc3dsfs がゲーム音の再生に用いる毎秒ステレオフレーム数の分子と分母。
/// 実機の発振周波数や個体差を測定した値ではない。
pub const AUDIO_RATE: (u32, u32) = (67_027_964, 2_048);

/// USB 読み取りの実転送長が 2D 映像の受理範囲を外れたことを示す。
#[derive(Debug, PartialEq, Eq)]
pub struct PacketLengthError {
    /// 失敗した読み取りで実際に受信したバイト数。
    pub actual: usize,
}

impl fmt::Display for PacketLengthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "2D transfer contains {} bytes, expected {VIDEO_BYTES}..={MAX_VALID_BYTES}",
            self.actual
        )
    }
}

impl core::error::Error for PacketLengthError {}

/// 長さを検証した一回分の 2D 転送を借用する。
#[derive(Debug)]
pub struct Packet<'a> {
    video: &'a [u8],
    audio: &'a [u8],
}

impl<'a> Packet<'a> {
    /// USB 読み取りの完了時に返された有効領域を映像と音声に分ける。
    /// 指定した読み取り長と実転送長が異なる場合は、実際に届いた部分だけを渡す。
    ///
    /// # Errors
    ///
    /// 映像が途中で終わる場合と、エラー検出用の上限を超える場合に
    /// [`PacketLengthError`] を返す。別の読み取りのデータを継ぎ足してはならない。
    pub fn parse(transfer: &'a [u8]) -> Result<Self, PacketLengthError> {
        if !(VIDEO_BYTES..=MAX_VALID_BYTES).contains(&transfer.len()) {
            return Err(PacketLengthError {
                actual: transfer.len(),
            });
        }
        let (video, tail) = transfer.split_at(VIDEO_BYTES);
        let audio = &tail[..tail.len().min(AUDIO_BYTES)];
        Ok(Self { video, audio })
    }

    /// 完全な左右一組を転送順に返す。末尾の 1〜3 バイトと音声領域より後ろは捨てる。
    pub fn audio(&self) -> impl ExactSizeIterator<Item = StereoFrame> + '_ {
        self.audio.chunks_exact(4).map(|pair| {
            [
                i16::from_le_bytes([pair[0], pair[1]]),
                i16::from_le_bytes([pair[2], pair[3]]),
            ]
        })
    }

    /// 同じ転送の上下画面を、左上原点の行優先 RGB8 として出力先に書き込む。
    /// 出力先は次の転送でも再利用できる。
    ///
    /// # Errors
    ///
    /// 上画面または下画面の長さが寸法と合わない場合に [`FrameLengthError`] を返す。
    /// このとき両方の出力先が呼び出し時の内容を保つ。
    pub fn decode_video(&self, top: &mut [u8], bottom: &mut [u8]) -> Result<(), FrameLengthError> {
        Layout::Top.check_len(top.len())?;
        Layout::Bottom.check_len(bottom.len())?;

        const COLUMN_BYTES: usize = TOP_SIZE.1 * BYTES_PER_PIXEL;
        const TOP_ONLY: usize = TOP_SIZE.0 - BOTTOM_SIZE.0;
        let (prefix, alternating) = self.video.split_at(TOP_ONLY * COLUMN_BYTES);
        for (x, column) in prefix.chunks_exact(COLUMN_BYTES).enumerate() {
            write_column(top, TOP_SIZE.0, x, column);
        }
        for (x, columns) in alternating.chunks_exact(2 * COLUMN_BYTES).enumerate() {
            let (bottom_column, top_column) = columns.split_at(COLUMN_BYTES);
            write_column(bottom, BOTTOM_SIZE.0, x, bottom_column);
            write_column(top, TOP_SIZE.0, x + TOP_ONLY, top_column);
        }
        Ok(())
    }
}

fn write_column(screen: &mut [u8], width: usize, x: usize, column: &[u8]) {
    let left = x * BYTES_PER_PIXEL;
    let rows = screen.chunks_exact_mut(width * BYTES_PER_PIXEL).rev();
    for (row, pixel) in rows.zip(column.chunks_exact(BYTES_PER_PIXEL)) {
        row[left..left + BYTES_PER_PIXEL].copy_from_slice(pixel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    #[test]
    fn one_complete_read_is_required_and_error_guard_is_excluded() {
        assert_eq!(
            (VIDEO_BYTES, MAX_VALID_BYTES, TRANSFER_BYTES),
            (518400, 553984, 555008)
        );
        let memory = vec![0; TRANSFER_BYTES];
        for len in [0, VIDEO_BYTES - 1, MAX_VALID_BYTES + 1, TRANSFER_BYTES] {
            assert_eq!(Packet::parse(&memory[..len]).unwrap_err().actual, len);
        }
        assert_eq!(
            Packet::parse(&memory[..VIDEO_BYTES]).unwrap().audio().len(),
            0
        );
    }

    #[test]
    fn audio_uses_only_complete_little_endian_stereo_pairs() {
        let mut transfer = vec![0; MAX_VALID_BYTES];
        transfer[VIDEO_BYTES..VIDEO_BYTES + 8]
            .copy_from_slice(&[0x00, 0x80, 0xff, 0x7f, 0x34, 0x12, 0xfe, 0xff]);
        for tail in 0..4 {
            let packet = Packet::parse(&transfer[..VIDEO_BYTES + 8 + tail]).unwrap();
            assert_eq!(
                packet.audio().collect::<Vec<_>>(),
                [[i16::MIN, i16::MAX], [0x1234, -2]]
            );
        }
        transfer[VIDEO_BYTES + AUDIO_BYTES..].fill(0xff);
        let packet = Packet::parse(&transfer).unwrap();
        assert_eq!(packet.audio().len(), 8768);
        assert_eq!(packet.audio().last(), Some([0, 0]));
    }

    #[test]
    fn decodes_each_wire_column_and_preserves_rgb_order() {
        let mut wire = vec![0; VIDEO_BYTES];
        for (column_index, column) in wire.chunks_exact_mut(240 * 3).enumerate() {
            for (row_index, pixel) in column.chunks_exact_mut(3).enumerate() {
                let [lo, hi] = (column_index as u16).to_le_bytes();
                pixel.copy_from_slice(&[lo, hi, row_index as u8]);
            }
        }
        let packet = Packet::parse(&wire).unwrap();
        let mut top = Layout::Top.black_frame();
        let mut bottom = Layout::Bottom.black_frame();
        packet.decode_video(&mut top, &mut bottom).unwrap();
        for (width, rgb) in [(400, top), (320, bottom)] {
            for (index, pixel) in rgb.chunks_exact(3).enumerate() {
                let x = index % width;
                let y = index / width;
                let source_column = match (width, x) {
                    (320, _) => 80 + 2 * x,
                    (400, 0..80) => x,
                    _ => 81 + 2 * (x - 80),
                };
                let [lo, hi] = (source_column as u16).to_le_bytes();
                assert_eq!(pixel, [lo, hi, (239 - y) as u8], "({x}, {y})");
            }
        }
    }

    #[test]
    fn rejects_either_output_length_before_writing_any_pixels() {
        let wire = vec![0xff; VIDEO_BYTES];
        let packet = Packet::parse(&wire).unwrap();
        let mut top = Layout::Top.black_frame();
        let mut bottom = Layout::Bottom.black_frame();
        assert_eq!(
            packet
                .decode_video(&mut top[1..], &mut bottom)
                .unwrap_err()
                .layout,
            Layout::Top
        );
        assert_eq!(
            packet
                .decode_video(&mut top, &mut bottom[1..])
                .unwrap_err()
                .layout,
            Layout::Bottom
        );
        assert!(top.iter().chain(&bottom).all(|&byte| byte == 0));
    }
}
