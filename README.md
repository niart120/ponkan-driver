# Ponkan

Loopy 製 new 3DS XL キャプチャボード（`N3DSXL` / `N3DSXL.2`）から、2D の上下画面とステレオ PCM を Rust アプリで直接取得するライブラリです。

取得開始後の再接続、欠落補完、再生周期や遅延の制御、音声の再標本化、配信や仮想入力は対象外です。必要に応じて利用側で実装してください。

## 導入

`Cargo.toml` に `ponkan-device` を追加します。

```toml
[dependencies]
ponkan-device = { git = "https://github.com/niart120/ponkan-driver" }
```

USB 転送データの解析や画像合成のみを行う場合は、OS 非依存（`no_std` + `alloc`）の `ponkan-core` を使用してください。利用例は [crates/ponkan-core/README.md](crates/ponkan-core/README.md) にあります。

## 使い方

使用可能な機器を列挙して接続し、`device.read()` でフレームを取得します。

```rust
use ponkan_device::{Error, enumerate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let devices = enumerate()?;
    let mut device = devices.first().ok_or("no available board")?.connect()?;

    loop {
        match device.read() {
            Ok(frame) => {
                let top = frame.video.top();       // 400 x 240 RGB8
                let bottom = frame.video.bottom(); // 320 x 240 RGB8
                println!(
                    "{} (100ns): top {}B, bottom {}B, {} stereo pairs",
                    frame.captured_at_100ns,
                    top.len(),
                    bottom.len(),
                    frame.pcm.len(),
                );
                break;
            }
            Err(Error::Packet(_) | Error::WaitTimeout) => continue,
            Err(e) => return Err(e.into()),
        }
    }

    device.disconnect();
    Ok(())
}
```

- **機器の指定**: 特定のボードに固定する場合は、`DeviceInfo::serial()` で対象を選んでから接続してください。
- **フレームの保持**: `Frame` は `Device` 内部のバッファを参照します。次の `read()` をまたいで保持するデータはコピーしてください。
- **初期化中の一時消失**: 特定の D3XX エラーの後に機器が一覧から消え、同じシリアルの機器を再び識別できた場合、`connect()` は 2 秒以内に一度だけ再試行します。[再試行の条件](docs/decisions/0008-initialization-recovery.md)を参照してください。
- **接続時のタイムアウト**: `connect()` は取得スレッドの起動後、準備完了を最長 4 秒待ちます。`Error::Timeout("connect")` の後も USB の後始末が続く場合があります。その間、同じ機器への接続は `Error::Disconnected` になります。ドライバーが応答しないままの場合は、利用アプリの再起動が必要になることがあります。
- **取得開始時**　最初の正常な転送までに届く 1～518,399 バイトの断片は、接続ごとに最大 2 件までライブラリが読み捨てます。
- **エラー処理**　`Error::Packet` と `Error::WaitTimeout` は接続を保ったまま次の `read()` を続けられます。それ以外のエラーでは取得が終了するため、必要に応じて再接続してください。
- **終了処理**: `Device` を破棄するか `disconnect()` を実行すると、取得を停止して USB 接続を解放します。

映像・音声の形式、上下画面の合成、時刻やエラーの仕様は [取得の設計](docs/capture.md) を、各 API の詳細は rustdoc（`cargo doc --no-deps --open`）を参照してください。

## 実行環境

`ponkan-device` で実機から取得するには、Windows 11 x64 環境で次の準備が必要です。ドライバーと DLL は実行時に読み込むため、ビルド時には不要です（本リポジトリには同梱していません）。

- **FTDI D3XX ドライバー（x64 版 1.3.0.10 以上）**: [FTDI の配布ページ](https://ftdichip.com/drivers/d3xx-drivers/) からインストールしてください。デバイスマネージャーの「ドライバー」タブでバージョンを確認できます。
- **`FTD3XX.dll`（x64 版）**: 実行ファイルと同じフォルダー、または Windows の System32 に配置してください。[初期化時の USB 状態照会](docs/decisions/0013-firmware-status.md)に `FT_ControlTransfer` を使います。
- **実機の準備**: ボードを使用する他のアプリを閉じ、3DS 本体の電源を入れてください。

## 実機での動作確認

このリポジトリのサンプルを使って実機との疎通を確認できます。

```powershell
cargo run --release --locked --example capture -- 0
cargo run --release --locked --example check_stream -- 3600
```

- [capture](crates/ponkan-device/examples/capture.rs): 使用可能な機器を一覧表示し、指定した番号（先頭は `0`）の機器から 1 フレーム取得します。
- [check_stream](crates/ponkan-device/examples/check_stream.rs): 先頭の機器で連続取得と再接続を行い、時刻の順序・映像・音声の統計を表示します（ファイルへの保存は行いません）。

## 関連文書

- 仕様・設計
  - [要求](docs/requirements.md)
  - [取得の設計](docs/capture.md)
  - [設計判断](docs/decisions/0006-device-library.md)
- 各クレート
  - [ponkan-device](crates/ponkan-device/README.md)
  - [ponkan-core](crates/ponkan-core/README.md)
- 開発
  - [開発と検証](AGENTS.md)

## ライセンス

Ponkan は [MIT ライセンス](LICENSE) で提供します。FTDI のドライバーと DLL には FTDI の利用条件が適用されます。
