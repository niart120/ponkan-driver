//! 行の埋め草を含まない RGB8 画像を扱う。原点は左上で、各画素は R、G、B の順に並ぶ。

use alloc::{vec, vec::Vec};
use core::fmt;

/// 上画面の幅と高さをピクセル単位で表す。
pub const TOP_SIZE: (usize, usize) = (400, 240);
/// 下画面の幅と高さをピクセル単位で表す。
pub const BOTTOM_SIZE: (usize, usize) = (320, 240);
/// 上下を合成した画面の幅と高さをピクセル単位で表す。
pub const BOTH_SIZE: (usize, usize) = (TOP_SIZE.0, TOP_SIZE.1 + BOTTOM_SIZE.1);

pub(crate) const BYTES_PER_PIXEL: usize = 3;

/// 出力する画面の配置を指定する。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// 上画面だけを表示する。
    Top,
    /// 下画面だけを表示する。
    Bottom,
    /// 上段に上画面、下段中央に下画面を配置する。
    Both,
}

impl Layout {
    /// 画面の幅と高さをピクセル単位で返す。
    pub const fn size(self) -> (usize, usize) {
        match self {
            Self::Top => TOP_SIZE,
            Self::Bottom => BOTTOM_SIZE,
            Self::Both => BOTH_SIZE,
        }
    }

    /// この配置の RGB8 画像に必要なバイト数を返す。
    pub const fn byte_len(self) -> usize {
        let (width, height) = self.size();
        width * height * BYTES_PER_PIXEL
    }

    pub(crate) fn check_len(self, actual: usize) -> Result<(), FrameLengthError> {
        let expected = self.byte_len();
        if actual != expected {
            return Err(FrameLengthError {
                layout: self,
                expected,
                actual,
            });
        }
        Ok(())
    }

    /// この配置と同じ寸法の黒い RGB8 画像を生成する。
    pub fn black_frame(self) -> Vec<u8> {
        vec![0; self.byte_len()]
    }
}

/// 画面の RGB8 バッファが規定の長さと異なることを示す。
#[derive(Debug, PartialEq, Eq)]
pub struct FrameLengthError {
    /// バッファ長の検証に失敗した画面。
    pub layout: Layout,
    /// 画面の寸法から求めたバイト数。
    pub expected: usize,
    /// 渡されたバイト数。
    pub actual: usize,
}

impl fmt::Display for FrameLengthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} requires {} RGB8 bytes, got {}",
            self.layout, self.expected, self.actual
        )
    }
}

impl core::error::Error for FrameLengthError {}

/// 一回の取得で得た上下の RGB8 画像を借用する。
#[derive(Debug)]
pub struct CapturedFrame<'a> {
    top: &'a [u8],
    bottom: &'a [u8],
}

impl<'a> CapturedFrame<'a> {
    /// 同じ取得回の上画面と下画面を受け取る。取得回の対応付けは呼び出し側が行う。
    ///
    /// # Errors
    ///
    /// 各入力を上画面、下画面の順に検証し、長さが寸法と合わない最初の画面を
    /// [`FrameLengthError`] で返す。
    pub fn new(top: &'a [u8], bottom: &'a [u8]) -> Result<Self, FrameLengthError> {
        Layout::Top.check_len(top.len())?;
        Layout::Bottom.check_len(bottom.len())?;
        Ok(Self { top, bottom })
    }

    /// 上画面の RGB8 バッファを返す。
    pub fn top(&self) -> &'a [u8] {
        self.top
    }

    /// 下画面の RGB8 バッファを返す。
    pub fn bottom(&self) -> &'a [u8] {
        self.bottom
    }

    /// 上画面を (0, 0)、下画面を (40, 240) に原寸で配置した RGB8 画像を生成する。
    /// 下段の左右各 40 ピクセルは黒で埋める。
    ///
    /// # Examples
    ///
    /// ```
    /// use ponkan_core::video::{CapturedFrame, Layout};
    ///
    /// let top = Layout::Top.black_frame();
    /// let bottom = Layout::Bottom.black_frame();
    /// let frame = CapturedFrame::new(&top, &bottom)?;
    /// assert_eq!(frame.compose_both().len(), 400 * 480 * 3);
    /// # Ok::<(), ponkan_core::video::FrameLengthError>(())
    /// ```
    pub fn compose_both(&self) -> Vec<u8> {
        let mut both = Layout::Both.black_frame();
        let (upper, lower) = both.split_at_mut(self.top.len());
        upper.copy_from_slice(self.top);

        let output_stride = BOTH_SIZE.0 * BYTES_PER_PIXEL;
        let input_stride = BOTTOM_SIZE.0 * BYTES_PER_PIXEL;
        let left = (BOTH_SIZE.0 - BOTTOM_SIZE.0) / 2 * BYTES_PER_PIXEL;
        for (out, input) in lower
            .chunks_exact_mut(output_stride)
            .zip(self.bottom.chunks_exact(input_stride))
        {
            out[left..left + input_stride].copy_from_slice(input);
        }
        both
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(width: usize, height: usize, tag: u8) -> Vec<u8> {
        (0..height)
            .flat_map(|y| (0..width).flat_map(move |x| [tag + (x >> 8) as u8, x as u8, y as u8]))
            .collect()
    }

    #[test]
    fn both_preserves_every_pixel_and_centers_bottom_between_black_bars() {
        let top = pattern(400, 240, 10);
        let bottom = pattern(320, 240, 20);
        let frame = CapturedFrame::new(&top, &bottom).unwrap();
        assert_eq!(frame.top(), top);
        assert_eq!(frame.bottom(), bottom);
        let both = frame.compose_both();
        assert_eq!(both.len(), 400 * 480 * 3);
        for y in 0..480 {
            for x in 0..400 {
                let expected = match (x, y) {
                    (_, 0..240) => [10 + (x / 256) as u8, x as u8, y as u8],
                    (40..360, _) => [20 + ((x - 40) / 256) as u8, (x - 40) as u8, (y - 240) as u8],
                    _ => [0; 3],
                };
                let offset = (y * 400 + x) * 3;
                assert_eq!(both[offset..offset + 3], expected, "({x}, {y})");
            }
        }
    }

    #[test]
    fn black_frames_cover_the_entire_requested_layout() {
        for (layout, size) in [
            (Layout::Top, (400, 240)),
            (Layout::Bottom, (320, 240)),
            (Layout::Both, (400, 480)),
        ] {
            assert_eq!(layout.size(), size);
            assert_eq!(layout.black_frame(), vec![0; size.0 * size.1 * 3]);
        }
    }

    #[test]
    fn rejects_empty_short_and_long_buffers_for_each_screen() {
        let top_len = 400 * 240 * 3;
        let bottom_len = 320 * 240 * 3;
        let top = vec![0; top_len + 1];
        let bottom = vec![0; bottom_len + 1];
        for (layout, expected) in [(Layout::Top, top_len), (Layout::Bottom, bottom_len)] {
            for actual in [0, expected - 1, expected + 1] {
                let (t, b) = if layout == Layout::Top {
                    (actual, bottom_len)
                } else {
                    (top_len, actual)
                };
                assert_eq!(
                    CapturedFrame::new(&top[..t], &bottom[..b]).unwrap_err(),
                    FrameLengthError {
                        layout,
                        expected,
                        actual
                    }
                );
            }
        }
    }
}
