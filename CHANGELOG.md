# 変更履歴

## ponkan-device 0.3.0（未リリース）

**破壊的変更**　Windows 11 x64 の D3XX を [WinUSB 版 1.4.0.6](https://ftdichip.com/drivers/d3xx-drivers/) に統一した。Windows 11 Arm64（MSVC）も同じ方式で Experimental として追加した。Windows Arm64 の実機取得・終了・再接続は未検証。

### 0.2 系からの移行

依存指定を `ponkan-device = "0.3"` に変更する。公開 API と Linux の実行条件は変わらない。

Windows ではボードに `WU_FTD3XX_Driver` の WinUSB ドライバーを適用し、アプリの CPU に合う `FTD3XXWU.dll` を[実行ファイルの隣に配置する](README.md#実行環境)。旧 `FTD3XX.dll` は読み込まない。ドライバーの変更は同じボードを使う他のアプリにも影響し得る。WDF が必要な環境ではドライバーと 0.2 系を維持する。

### 検証範囲

Windows の `FT_SetStreamPipe` のフラグを公式ヘッダーの 1 バイトの `BOOLEAN` に合わせた。WinUSB 1.4.0.6 の x64・Arm64 DLL は `FT_ResetDevicePort` を含む必須の 17 関数をすべて公開している。

Windows でファームウェア選択後の構成応答に映像断片が混入し、接続が `Error::InvalidResponse` で失敗する問題を修正した。取得開始時に読み捨てる最大 2 件の断片には、Windows に限り最初の読み取りがゼロ長の場合も含める。

Windows の `connect()` は、最初の排出が期限を超えた場合や最初の構成読み取りで D3XX がタイムアウトを返した場合に、[対象の USB ポートをリセット](docs/decisions/0023-winusb-port-reset.md)することがある。本体の電源が切れていても USB の再認識が起こり得る。既存の一時消失からの復旧も含めて、再初期化は 1 回の接続につき最大 1 回とする。

| 環境 | 検査範囲 |
| --- | --- |
| Windows 11 x64 | 自動テスト 60 件とドキュメントテスト 2 件に合格。WinUSB 版の実 DLL で未接続時の空の列挙、接続失敗、再列挙を確認。旧 DLL が同居しても同じ結果となり、旧 DLL だけの場合は `Error::Library` を確認 |
| Windows 11 Arm64 | テストと全サンプルをクロスビルド。実 DLL での未接続試験は未実施。[Arm64 での自動テストと探索の実行](https://github.com/niart120/ponkan-driver/actions/runs/52713305211)は DLL 選択処理を削除する前の結果 |

Windows 11 x64 と N3DSXL.2 で [WinUSB 移行時の実機試験](docs/requirements.md#winusb-移行時の公開条件)に合格した。3,600 件の連続取得、終了後の再接続、USB を挿したまま本体の電源を切って接続に失敗した後の電源 ON と再取得、取得中の抜線と挿し直し後の再取得を確認した。[自動復旧の実機試験](investigations/read-timeout.md#接続時の自動復旧を組み込んだ後の実機試験)を参照。

## ponkan-device 0.2.0

glibc を使う Linux x86_64 と Arm64 に対応した。**Linux は Experimental。両 CPU とも実機での映像・音声取得、終了、再接続は未検証。**

0.1 系からは依存指定を `ponkan-device = "0.2"` に変更する。ponkan-core 0.1.0 への依存と Windows の非同期初期化、再試行条件は変わらない。

**Windows での互換性に影響する変更**として、両 OS の同時接続を 1 プロセス 1 台に統一した。接続中に機器を切り替える場合は、先に `disconnect()` を呼んでから列挙する。同じ `ponkan-device` 内で列挙や接続が競合すると、取得中や後始末中も含めて直ちに `Error::Busy` を返す。接続時に対象が見つからない場合は引き続き `Error::Disconnected` を返す。

接続中も D3XX を使わずに候補を探せる `discover()` を追加した。OS の一覧を取得できない場合は `Error::Discovery` を返す。切断後は `DiscoveredDevice::find_in()` で候補と最新の列挙結果を照合できる。取得中の探索と複数台の切り替えは実機未検証。

接続直前に D3XX が同じ空でないシリアル番号を複数返した場合は、誤接続を防ぐため `Error::Disconnected` を返す。対象の一台だけを残して再列挙する。

Linux ではアプリの CPU に合う [D3XX 1.1.8 と USB アクセス権](README.md#linuxexperimental) が必要になる。非同期読み取りを一件ずつ回収し、初期化は一度だけ試みる。転送が映像と PCM の境界で止まるかは未確認。抜線などで D3XX が戻らない場合は終了処理も待ち続ける。

| 検査環境 | D3XX | 検査範囲 |
| --- | --- | --- |
| Windows 11、x64 | 自動テストでは不要 | 自動テスト 52 件に合格。0.2.0 での実機回帰試験は未実施 |
| Ubuntu 24.04、WSL2、x86_64 | Linux x64 1.1.8 | 自動テスト 48 件に合格。実ライブラリでボード未接続時の列挙と転送設定の読み戻しを確認 |
| 同環境でクロスビルド、QEMU で Arm64 を実行 | [FTDI 公式 Linux ARM v8 1.1.8](https://ftdichip.com/wp-content/uploads/2026/07/libftd3xx-linux-arm-v8-1.1.8.tgz) | 自動テスト 48 件に合格。実ライブラリでボード未接続時の列挙と転送設定の読み戻しを確認。Raspberry Pi での実行は未検証 |

Arm64 版の配布ヘッダーと Rust 実装を照合し、関数の呼び出し規約と構造体のサイズ・フィールド位置が一致することを確認した。共有ライブラリは ELF64（AArch64）で、必須の 17 関数をすべて公開している。[PyD3XX 1.2.0](https://pypi.org/project/PyD3XX/1.2.0/) 同梱の Arm64 版と SHA-256 が一致した。

## ponkan-device 0.1.1

Windows x64 での初期化と再接続の安定性を改善した。公開 API の型と呼び出し方に変更はない。依存する ponkan-core は 0.1.0 のまま。

### 0.1.0 からの更新時に確認すること

- x64 版 FTD3XX.dll に OVERLAPPED 読み取り用の関数と FT_ControlTransfer が必要になった。ドライバーと DLL はともに 1.3.0.10 で検証した。必須関数が見つからない場合は `Error::Library` を返す。
- 接続準備の待機は取得スレッド起動後、再試行を含めて最長 4 秒。タイムアウト後も後始末が続く場合がある。取得開始後の再接続は引き続き利用側が判断する。
- 最初の有効転送まで、1～518,399 バイトの断片を接続ごとに最大 2 件読み捨てる。この分は `Error::Packet` として通知されなくなる。3 件目以降や取得中の転送長異常には従来の処理が必要となる。

### 接続処理の修正

- 初期化途中の再オープンを廃止した。書き込みや構成読み取りに失敗した場合は対象のパイプを中断してから閉じる。
- 初期化時の読み取りに完了待ちの期限を設けた。残留データを排出し、構成応答の USB 要求長を 1,024 バイトに変更した。16 バイトを超える応答は拒否する。
- ファームウェア選択後の待機中に USB 標準の GET_STATUS を送り、通信の空白を短くした。照会に失敗した場合は初期化を中止する。
- 初期化中の FT_WritePipe 32 または FT_Create 3 の後に対象の消失と同一機器の復帰を確認した場合だけ、後始末から 2 秒以内に一度だけ再試行を開始する。

[取得の設計](docs/capture.md)に各処理の期限とエラーを、[実機検証](investigations/README.md)に比較結果と未確認の範囲を記載した。
