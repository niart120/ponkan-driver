# Ponkan

Loopy 製 new 3DS XL キャプチャボード（`N3DSXL` / `N3DSXL.2`）から、2D の上下画面とステレオ PCM を Rust アプリで直接取得するライブラリです。

取得開始後の再接続、欠落補完、再生周期や遅延の制御、音声の再標本化、配信や仮想入力は対象外です。必要に応じて利用側で実装してください。

**Windows の WinUSB 版と Linux 対応は Experimental です。** いずれも x86_64 と Arm64 で実機による映像・音声取得、終了、再接続は未検証です。[検証範囲と制約](CHANGELOG.md)を確認してください。

## 導入

このリポジトリのコードを使うには、`Cargo.toml` に次の依存関係を追加します。

```toml
[dependencies]
ponkan-device = { git = "https://github.com/niart120/ponkan-driver" }
```

代わりに [crates.io の公開版](https://crates.io/crates/ponkan-device) を使う場合は、次のコマンドで追加します。Linux 対応と `discover()` は 0.2.0 以降で利用できます。

```sh
cargo add ponkan-device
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

特定のボードを使う場合は、`DeviceInfo::serial()` で対象を選んでから接続してください。`Frame` は `Device` 内部のバッファを参照します。次の `read()` をまたいで保持するデータはコピーしてください。

### 接続とエラー処理

Windows と Linux のどちらでも、同時接続は 1 プロセス 1 台です。接続中も `discover()` で切り替え先を探せます。OS が認識した候補には使用中の機器も含まれます。探索には D3XX は不要です。

切り替えるときは `disconnect()` の完了後に `enumerate()` を呼び、選んだ候補の `find_in(&devices)` に列挙結果全体を渡してください。照合できない場合は `None` が返ります。シリアル番号のない機器は最新の一覧から選べます。同じ番号の機器が複数ある場合は、接続したい一台だけを残して再列挙してください。`connect()` でも接続直前に番号の重複を検出すると、機器を開かずに `Error::Disconnected` を返します。

| 状況 | ライブラリの動作と利用側の対応 |
|---|---|
| 機器の探索 | OS の USB 一覧を取得できない場合は `Error::Discovery` を返します。探索に成功して候補がなければ空の一覧を返します。 |
| 列挙や接続の競合 | 同じ `ponkan-device` 内で列挙・接続準備・取得・後始末の最中に `enumerate()` や `connect()` を呼ぶと、対象機器を問わず直ちに `Error::Busy` を返します。接続時に対象が見つからない場合は `Error::Disconnected` を返します。 |
| 初期化中の一時消失 | Windows は[再試行の条件](docs/decisions/0008-initialization-recovery.md)を満たす場合に限り、後始末から 2 秒以内に一度だけ再試行を開始します。Linux は初回の失敗を返します。 |
| 接続のタイムアウト | `connect()` は取得スレッド起動後、再試行を含めて最長 4 秒間、準備完了を待ちます。`Error::Timeout("connect")` が返っても、後始末が終わるまで新たな列挙と接続は `Error::Busy` になります。ドライバーが復帰しなければアプリの再起動が必要になる場合があります。 |
| 取得開始時の断片 | 最初の有効転送までに届く 1～518,399 バイトの転送を、接続ごとに最大 2 件読み捨てます。 |
| 読み取りエラー | `Error::Packet` と `Error::WaitTimeout` では、接続を保ったまま次の `read()` を呼べます。それ以外のエラーでは必要に応じて再接続してください。 |
| 取得終了 | `Device` を破棄するか `disconnect()` を実行すると、取得を停止して USB 接続の解放を待ちます。 |

映像・音声の形式、上下画面の合成、時刻やエラーの仕様は [取得の設計](docs/capture.md) を、各 API の詳細は rustdoc（`cargo doc --no-deps --open`）を参照してください。

## 実行環境

D3XX は実行時に読み込みます。ビルド時には不要で、本リポジトリには同梱していません。取得前にボードを使用する他のアプリを閉じ、3DS 本体の電源を入れてください。

### Windows 11 x64（WDF）

- **FTDI D3XX ドライバー（WDF 版 1.3.0.10 以上）**　[FTDI の配布ページ](https://ftdichip.com/drivers/d3xx-drivers/) からインストールしてください。デバイスマネージャーの「ドライバー」タブでバージョンを確認できます。
- **`FTD3XX.dll`（x64 版）**　実行ファイルと同じフォルダー、または Windows の System32 に配置してください。同期・非同期の読み取りに加え、[初期化時の USB 状態照会](docs/decisions/0013-firmware-status.md)に `FT_ControlTransfer` が必要です。

### Windows 11 x64・Arm64（WinUSB、Experimental）

[FTDI の WinUSB 版 D3XX 1.4.0.6](https://ftdichip.com/drivers/d3xx-drivers/) を使います。Arm64 の対象は `aarch64-pc-windows-msvc` です。

1. ボードに `WU_FTD3XX_Driver` の WinUSB ドライバーを適用します。
2. アプリの CPU に合わせて `WU_FTD3XXLib/Dynamic` の `x64` または `ARM64` から `FTD3XXWU.dll` を実行ファイルと同じフォルダーに配置します。

x64 では同じフォルダーに `FTD3XX.dll` もあると WDF 版が優先されます。[DLL の選択規則](docs/decisions/0020-windows-winusb.md)を確認してください。

### Linux（Experimental）

[FTDI の配布ページ](https://ftdichip.com/drivers/d3xx-drivers/) から D3XX 1.1.8 の Linux x64 版（x86_64）または ARM v8 版（Arm64）を選び、アプリの実行環境で `libftd3xx.so` を読み込めるようにしてください。64 ビット版 Raspberry Pi OS では ARM v8 版を使います。

実行ユーザーに対象 USB 機器の読み書き権限が必要です。配布物の `51-ftd3xx.rules` を参考に、対象機器と利用者に合わせて udev を設定してください。WSL2 では別途 USB/IP で機器を割り当ててください。

抜線などで D3XX の読み取りが完了しない場合、`disconnect()` や `Device` の破棄も待ち続けます。

未接続での列挙と転送設定の読み戻しだけを確認するには、USB バスが見え、ボードを接続していない状態で次を実行します。

```sh
cargo test --locked -p ponkan-device real_library_without_board -- --ignored --nocapture
```

## 実機での動作確認

このリポジトリのサンプルを使って実機との疎通を確認できます。

```powershell
cargo run --release --locked --example discover
cargo run --release --locked --example capture -- 0
cargo run --release --locked --example check_stream -- 3600
```

- [discover](crates/ponkan-device/examples/discover.rs) は機器を開かずに候補を表示します。表示順は接続用の番号に対応しません。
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

Ponkan は [MIT ライセンス](LICENSE) で提供します。FTDI のドライバーとライブラリには FTDI の利用条件が適用されます。
