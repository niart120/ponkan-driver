# Ponkan

Loopy 製 new 3DS XL キャプチャボードから、上下画面とゲーム音を Rust アプリで直接取得します。Windows 11 x64 で FTDI D3XX を使います。

## 導入

[FTDI の配布ページ](https://ftdichip.com/drivers/d3xx-drivers/) から Windows x64 用の D3XX ドライバー **1.3.0.10 以上**をインストールしてください。デバイスマネージャーで「FTDI FT600 USB 3.0 Bridge Device」などのプロパティを開き、「ドライバー」タブでバージョンを確認します。旧版の 1.3.0.4 では、本体の電源が切れていると初期化が完了しないことがあります。DLL だけの更新では解消しません。

FTDI 製の x64 版 `FTD3XX.dll` は実行ファイルと同じフォルダーか Windows の System32 に置いてください。ドライバーと DLL は同梱していません。ビルドだけなら両方とも不要です。取得時はボードを使う別のアプリを閉じ、3DS 本体の電源を入れてください。

外部プロジェクトの Cargo.toml に次の依存を追加します。

```toml
[dependencies]
ponkan-device = { git = "https://github.com/niart120/ponkan-driver" }
```

機器アクセスには `ponkan-device` だけで足ります。保存した転送の解析や合成だけを行う場合は、依存名を `ponkan-core` に変更します。こちらは OS 非依存の `no_std` クレートで、画像領域の確保に `alloc` を使います。

## 最初の取得

[最小実行例](crates/ponkan-device/examples/capture.rs)を外部プロジェクトの src/main.rs として使えます。このリポジトリでは x64 MSVC 版 Rust と Visual Studio の C++ ビルドツール、Windows SDK を用意し、次のように実行します。DLL を実行ファイルの隣に置く場合は、ビルド後に `target/release/examples/` へ配置してください。

```powershell
cargo build --release --locked --examples
cargo run --release --locked --example capture -- 0
```

例は使用可能な機器を列挙し、引数で指定した一覧の位置を開きます。先頭は 0 です。起動直後の短い転送は最大 3 回まで報告して読み直します。機器を固定する場合は `enumerate()?` の結果から `info.serial().to_bytes()` で選び、`info.connect()?` を呼んでください。

`device.read()?` で得たフレームの `video.top()` と `video.bottom()` は 400 × 240 と 320 × 240 の RGB8、`pcm` は左右順の `[i16; 2]` のスライスです。公称レートは `ponkan_device::AUDIO_RATE` の分子と分母で取得できます。`captured_at_100ns` は USB 読み取り直後の時刻です。同じ PC の処理時刻を `ponkan_device::clock_100ns()` で採ると差を計算できます。

フレームは次の読み取りまで借用します。終了時は `device.disconnect()` を呼ぶか、スコープを抜けてください。エラー後の再接続はアプリ側で行います。

## 継続取得の確認

```powershell
cargo run --release --locked --example check_stream -- 3600
```

[継続試験](crates/ponkan-device/examples/check_stream.rs)では先頭の機器を指定回数読み、切断後に同じ機器を開いて 60 回読みます。時刻が逆行しないことを確認し、有効・無効な転送数、黒一色でない画面数、PCM の左右組数とピーク値を表示します。画像や音声は保存しません。

[要求](docs/requirements.md)・[転送形式、時刻、エラーの扱い](docs/capture.md)・[設計判断](docs/decisions/0006-device-library.md)・[開発と検証](AGENTS.md)

## ライセンス

Ponkan は [MIT ライセンス](LICENSE) で提供します。FTDI のドライバーと DLL には FTDI の利用条件が適用されます。
