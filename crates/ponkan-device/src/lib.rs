//! Ponkan 取得 API。利用可能な機器を [enumerate] で選び、
//! [DeviceInfo::connect] の後に [Device::read] で一転送ずつ受け取る。
//!
//! Windows 11 と Linux（glibc）の x86_64・Arm64 を対象とする。
//! Windows では WinUSB 版 D3XX の FTD3XXWU.dll を使う。
//! Windows Arm64 と Linux は Experimental。これらの環境での実機取得、終了、再接続は未検証。
//!
//! 同時接続は 1 プロセス 1 台。接続中も [discover] で切り替え先を探せる。
//! [Device::disconnect] の完了後に [enumerate] で接続先を確認する。
#![warn(missing_docs)]

#[cfg(not(any(
    all(windows, target_arch = "x86_64"),
    all(windows, target_arch = "aarch64", target_env = "msvc"),
    all(
        target_os = "linux",
        target_env = "gnu",
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
compile_error!(
    "ponkan-device supports Windows x64, Windows Arm64 MSVC or Linux GNU on x86_64 and aarch64"
);

mod clock;
mod d3xx;
mod discovery;
pub use discovery::{DiscoveredDevice, discover};
use ponkan_core::protocol::{
    MAX_STEREO_FRAMES, MAX_VALID_BYTES, Packet, TRANSFER_BYTES, VIDEO_BYTES,
};
pub use ponkan_core::{
    audio::StereoFrame,
    protocol::{AUDIO_RATE, PacketLengthError},
    video::{CapturedFrame, FrameLengthError, Layout},
};
use std::{
    ffi::{CStr, CString},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

type Result<T> = std::result::Result<T, Error>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const VID: u16 = 0x0403;
const PRODUCTS: [&str; 2] = ["N3DSXL", "N3DSXL.2"];

fn supported_product(vid: u16, name: &[u8]) -> Option<&'static str> {
    PRODUCTS
        .into_iter()
        .find(|p| vid == VID && p.as_bytes() == name)
}

/// 機器の探索、列挙、初期化、取得の失敗。
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// OS の USB 機器一覧を取得できない。
    #[error("USB discovery: {0}")]
    Discovery(#[source] std::io::Error),
    /// D3XX ライブラリまたは必須の関数を読み込めない。
    #[error("{name}: {0}", name = d3xx::LIBRARY_NAME)]
    Library(#[source] libloading::Error),
    /// 同じ ponkan-device 内で別の列挙や接続が進行中。取得中や後始末中も含む。
    #[error("another enumeration or connection is active")]
    Busy,
    /// 対象が見つからない、使用中、一意に識別できない、または切断された。
    #[error("selected device unavailable")]
    Disconnected,
    /// 転送待ちが 1 秒を超えた。再度読み取りを呼べる。
    #[error("no transfer received within one second")]
    WaitTimeout,
    /// D3XX 処理、初期化時の排出、または接続準備の待機がタイムアウトした。
    #[error("{0} timed out")]
    Timeout(&'static str),
    /// 原因を特定できない I/O エラーを含む D3XX の失敗。
    #[error("{function}: D3XX status {code}")]
    D3xx {
        /// 失敗した処理。
        function: &'static str,
        /// D3XX の FT_STATUS。
        code: u32,
    },
    /// 初期化応答や転送バイト数が異常。
    #[error("invalid D3XX response")]
    InvalidResponse,
    /// 一回の転送が 2D 映像の許容長を外れた。
    #[error(transparent)]
    Packet(#[from] PacketLengthError),
    /// 復号領域の長さが画面と一致しない。
    #[error(transparent)]
    Frame(#[from] FrameLengthError),
    /// 取得スレッドを開始できなかった。
    #[error("USB thread: {0}")]
    Spawn(#[source] std::io::Error),
    /// 取得スレッドが終了した。
    #[error("USB worker stopped")]
    Stopped,
}

/// 列挙時の機器情報。機器を占有しない。
#[derive(Debug)]
pub struct DeviceInfo {
    index: u32,
    id: u32,
    location: u32,
    serial: CString,
    product: &'static str,
}

impl DeviceInfo {
    /// 製品文字列を返す。
    pub fn product(&self) -> &str {
        self.product
    }
    /// シリアル番号を返す。未設定なら空文字列となる。
    pub fn serial(&self) -> &CStr {
        &self.serial
    }
    /// D3XX の列挙番号を返す。抜き差しで変化し得る。
    pub fn index(&self) -> u32 {
        self.index
    }

    fn unique_by_serial<'a>(devices: &'a [Self], serial: &CStr) -> Option<&'a Self> {
        let mut matches = devices.iter().filter(|d| d.serial() == serial);
        let device = matches.next()?;
        matches.next().is_none().then_some(device)
    }

    fn matches(&self, other: &Self) -> bool {
        self.id == other.id
            && self.product == other.product
            && self.serial == other.serial
            && (!self.serial.is_empty()
                || (self.location == other.location && self.index == other.index))
    }

    /// この機器を開き、初期化の完了を待ってから連続取得を開始する。
    ///
    /// Windows では固有のシリアルを持つ機器で、最初の排出の期限切れか
    /// 最初の構成読み取りで D3XX のタイムアウトが発生すると、USB ポートを一度だけ
    /// リセットすることがある。本体の電源が切れていても機器が一覧から一時的に消え得る。
    /// リセット成功時、または FT_WritePipe が 32 か FT_Create が 3 を返したときに、
    /// 対象の消失と再出現を確認できれば、後始末から 2 秒以内に一度だけ再試行する。
    /// 再試行の失敗時は最初のエラーを返す。準備待ちの期限は延長しない。
    /// Linux では初期化を再試行しない。
    ///
    /// # Errors
    /// 別の列挙や接続が進行中なら、対象機器を問わず待機せずに [Error::Busy] を返す。
    /// 再列挙で対象が見つからない、識別情報が一致しない、または空でないシリアル番号が
    /// 重複する場合は、機器を開かずに [Error::Disconnected] を返す。
    /// スレッドの起動、D3XX ライブラリの読み込み、対象の再確認、初期化に失敗すると返す。
    /// ファームウェア選択後の USB 状態照会に失敗すると接続を中止する。
    /// 応答が 2 バイトでなければ [Error::InvalidResponse] を返す。
    /// 初期化時に残留データの排出が 750 ms 以内に完了せず、復旧できなければ
    /// `Timeout("drain")` になる。個別の読み取りは先にタイムアウトすることがある。
    /// 取得スレッドの起動後、4 秒以内に準備が完了しなければ [Error::Timeout] を返す。
    /// 後始末が終わるまで、新たな列挙と接続は [Error::Busy] になる。
    pub fn connect(&self) -> Result<Device> {
        self.connect_with(CONNECT_TIMEOUT, |selected, pipe| {
            let api = d3xx::Api::load()?;
            let device = api.connect(selected, &pipe.stop)?;
            pipe.receive(|buf| device.read_transfer(buf))
        })
    }

    fn connect_with(
        &self,
        limit: Duration,
        run: impl FnOnce(&Self, Pipe) -> Result<()> + Send + 'static,
    ) -> Result<Device> {
        let reservation = Reservation::acquire()?;
        let selected = Self {
            serial: self.serial.clone(),
            ..*self
        };
        Device::spawn_worker(limit, move |pipe| {
            // Keep the reservation through driver cleanup, even if the caller timed out.
            let _reservation = reservation;
            run(&selected, pipe)
        })
    }
}

// One reservation covers enumeration or the entire USB worker lifetime (ADR 0017).
static ACTIVE: AtomicBool = AtomicBool::new(false);

#[must_use]
struct Reservation;

impl Reservation {
    fn acquire() -> Result<Self> {
        ACTIVE
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Self)
            .map_err(|_| Error::Busy)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

/// 使用中の機器を除く対応ボードを列挙する。該当機器がなければ空になる。
/// 返された [DeviceInfo] を保持しても、次の列挙や接続を妨げない。
/// 接続を維持したまま候補を確認するには [discover] を使う。
///
/// # Errors
/// 別の列挙や接続が進行中なら、取得中や後始末中も含め、待機せずに [Error::Busy] を返す。
/// D3XX ライブラリを読み込めない場合や D3XX が機器情報を返せない場合に失敗する。
pub fn enumerate() -> Result<Vec<DeviceInfo>> {
    let _reservation = Reservation::acquire()?;
    let api = d3xx::Api::load()?;
    api.list()
}

/// 同じ OS の起動中に別プロセスと比較できる単調時計の値を 100 ns 単位で返す。
///
/// Windows は QPC、Linux はサスペンド時間を除く `CLOCK_MONOTONIC` を使う。
/// Linux では同じ時刻名前空間に限る。UTC や WSL2 とホストの間では直接比較できない。
///
/// # Panics
/// Linux で OS が `CLOCK_MONOTONIC` の読み取りに失敗した場合にパニックする。
pub fn clock_100ns() -> u64 {
    clock::now()
}

/// 一回の USB 読み取りから得た画像と音声。次の読み取りまで借用できる。
#[derive(Debug)]
pub struct Frame<'a> {
    /// 読み取り完了を確認した直後、復号前に [clock_100ns] で採った時刻。
    pub captured_at_100ns: u64,
    /// 左上原点、行優先の RGB8 画像。
    pub video: CapturedFrame<'a>,
    /// 左右順の PCM16。公称レートは [AUDIO_RATE]。空の場合もある。
    pub pcm: &'a [StereoFrame],
}

struct Transfer {
    data: Vec<u8>,
    len: usize,
    time: u64,
}

struct Pipe {
    stop: Arc<AtomicBool>,
    ready: SyncSender<()>,
    free: Receiver<Vec<u8>>,
    completed: SyncSender<Transfer>,
}

impl Pipe {
    fn receive(self, mut read: impl FnMut(&mut [u8]) -> Result<usize>) -> Result<()> {
        self.ready.send(()).map_err(|_| Error::Stopped)?;
        // Capture can start partway through a frame. Reuse the same buffer until
        // the first complete transfer or the two-fragment limit (ADR 0014, 0022).
        let mut remaining = 2;
        let mut allow_empty = d3xx::ALLOW_EMPTY_FIRST_READ;
        for mut data in self.free {
            let len = loop {
                if self.stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let len = read(&mut data)?;
                let fragment = len < VIDEO_BYTES && (len != 0 || allow_empty);
                allow_empty = false;
                if remaining > 0 && fragment {
                    remaining -= 1;
                    continue;
                }
                break len;
            };
            let time = clock_100ns();
            if (VIDEO_BYTES..=MAX_VALID_BYTES).contains(&len) {
                remaining = 0;
            }
            if self.completed.send(Transfer { data, len, time }).is_err() {
                break;
            }
        }
        Ok(())
    }
}

/// 一つの接続。破棄時に読み取りの終了とハンドルの解放を待つ。
pub struct Device {
    stop: Arc<AtomicBool>,
    free: Option<SyncSender<Vec<u8>>>,
    completed: Receiver<Transfer>,
    worker: Option<JoinHandle<Result<()>>>,
    top: Vec<u8>,
    bottom: Vec<u8>,
    pcm: Vec<StereoFrame>,
}

impl Device {
    fn spawn_worker(
        limit: Duration,
        run: impl FnOnce(Pipe) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let (ready, started) = sync_channel(0);
        let (recycle, free) = sync_channel(2);
        let (completed, packets) = sync_channel(2);
        for _ in 0..2 {
            recycle
                .send(vec![0; TRANSFER_BYTES])
                .map_err(|_| Error::Stopped)?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("ponkan-usb".into())
            .spawn(move || {
                // An early drop of Pipe must not turn a blocked cleanup into a blocking join.
                let _startup_guard = ready.clone();
                run(Pipe {
                    stop: stop_worker,
                    ready,
                    free,
                    completed,
                })
            })
            .map_err(Error::Spawn)?;
        match started.recv_timeout(limit) {
            Ok(()) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(worker_error(worker));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Dropping the JoinHandle leaves all USB resources with their owner.
                stop.store(true, Ordering::Release);
                return Err(Error::Timeout("connect"));
            }
        }
        Ok(Self {
            stop,
            free: Some(recycle),
            completed: packets,
            worker: Some(worker),
            top: Layout::Top.black_frame(),
            bottom: Layout::Bottom.black_frame(),
            pcm: Vec::with_capacity(MAX_STEREO_FRAMES),
        })
    }

    /// 次の転送を待ち、内部の再利用領域に復号する。
    /// 接続後、最初の有効な転送までに届く 1～518,399 バイトの転送を
    /// 接続ごとに最大 2 件読み捨てる。Windows では先頭の 1 件がゼロ長ならその分も含める。
    /// 完了キューの待機は読み捨てを含めて 1 秒。
    /// [Error::WaitTimeout] の場合は接続を維持したまま再度待てる。
    ///
    /// # Errors
    /// 読み捨ての対象外の転送長異常では [Error::Packet] を返す。次の呼び出しで継続できる。
    /// USB エラーで取得が終了すると完了済みの転送を渡した後に原因を一度返し、
    /// 以降は [Error::Stopped] を返す。
    pub fn read(&mut self) -> Result<Frame<'_>> {
        use std::sync::mpsc::RecvTimeoutError;
        let Transfer { data, len, time } = match self
            .completed
            .recv_timeout(std::time::Duration::from_secs(1))
        {
            Ok(packet) => packet,
            Err(RecvTimeoutError::Timeout) => return Err(Error::WaitTimeout),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(self.worker.take().map_or(Error::Stopped, worker_error));
            }
        };
        let result = data
            .get(..len)
            .ok_or(Error::InvalidResponse)
            .and_then(|bytes| {
                let packet = Packet::parse(bytes)?;
                packet.decode_video(&mut self.top, &mut self.bottom)?;
                self.pcm.clear();
                self.pcm.extend(packet.audio());
                Ok(())
            });
        // 最後の正常な転送の復号中に次の USB 読み取りが失敗することがある。
        if let Some(free) = &self.free {
            let _ = free.send(data);
        }
        result?;
        Ok(Frame {
            captured_at_100ns: time,
            video: CapturedFrame::new(&self.top, &self.bottom)?,
            pcm: &self.pcm,
        })
    }

    /// 取得を止めて USB の解放を待つ。破棄時にも同じ処理を行う。
    /// D3XX の呼び出しが戻らない場合は終了までの時間を保証できない。
    pub fn disconnect(self) {
        drop(self);
    }
}

fn worker_error(worker: JoinHandle<Result<()>>) -> Error {
    worker
        .join()
        .ok()
        .and_then(Result::err)
        .unwrap_or(Error::Stopped)
}

impl Drop for Device {
    fn drop(&mut self) {
        // 完了キューの容量は全転送領域の個数と同じなので送信待ちにはならない。
        self.stop.store(true, Ordering::Release);
        self.free.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests;
