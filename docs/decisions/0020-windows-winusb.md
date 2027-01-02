# ADR 0020　Windows Arm64 と x64 で WinUSB 版 D3XX を使う

[ADR 0021](0021-windows-winusb-only.md) で DLL の選択と公開条件を変更した。以下は両方式を併用する当初の設計である。

Windows 11 Arm64（`aarch64-pc-windows-msvc`）を Experimental とし、x64 でも WinUSB 版を選べるようにする。両 CPU とも WinUSB での実機取得は未検証。

## DLL の選択

[FTDI の Windows 向け配布物](https://ftdichip.com/drivers/d3xx-drivers/)には、従来の WDF 版と [WinUSB への移行先](https://ftdichip.com/windows-driver-updates-released-vcp-d2xx-and-winusb-d3xx/)がある。USB 機器に割り当てたドライバーとアプリが読み込む DLL は同じ方式にそろえる。WinUSB 版のパッケージと DLL は 1.4.0.6 で、同梱 INF の DriverVer は 1.4.0.1 となる。

| アプリ | 実行ファイルと同じディレクトリの DLL | 読み込む名前 |
| --- | --- | --- |
| Arm64 | 配置にかかわらず | `FTD3XXWU.dll` |
| x64 | `FTD3XXWU.dll` だけ | `FTD3XXWU.dll` |
| x64 | `FTD3XX.dll` がある、またはどちらもない | `FTD3XX.dll` |

x64 では既存の WDF 配布を維持し、アプリ単位で WinUSB に移行できるようにする。System32 に別方式の DLL が追加されても選択は変えない。Cargo の機能指定で切り替えると、依存先の機能の統合によって他の利用側が読み込む DLL まで変わり得る。

選んだ名前の検索先は実行ファイルのディレクトリと System32 に限る。読み込みや関数解決の失敗は `Error::Library` とする。列挙結果が空でも別の DLL でやり直さない。異なる方式の機器を一つの一覧にまとめる処理は提供しない。`discover()` は DLL の選択に関与せず、従来どおり物理 USB ノードを参照する。

## Windows 共通の呼び出し

WDF 1.3.0.10 と WinUSB 1.4.0.6 の `FTD3XX.h` で必要な関数の宣言は共通である。1.4.0.6 で一部の名前に追加された `FT3_*` の別名は使わず、DLL が引き続き公開する `FT_*` を解決する。DLL の選択だけを Windows の読み込み処理に閉じ、初期化、非同期要求の完了回収、連続取得、再試行、終了は共用する。

- `FT_SetStreamPipe` の二つのフラグは 1 バイトの `BOOLEAN`、`FT_GetOverlappedResult` の待機指定は 4 バイトの `BOOL` とする。
- `FT_ControlTransfer` は 8 バイトの `FT_SETUP_PACKET` を値渡しする。パイプの読み書きは末尾に `OVERLAPPED` へのポインターを渡し、同期転送では null とする。

ABI の一致だけでは、短い転送、入力中断後の完了通知、電源 OFF 時の待機時間は分からない。[受け入れ条件](../requirements.md#winusb-移行時の公開条件)に従って CPU とドライバーごとに結果を区別する。
