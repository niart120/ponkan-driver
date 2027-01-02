# ADR 0021　Windows の D3XX を WinUSB 版に統一する

採用。ponkan-device 0.3.0 から [ADR 0020](0020-windows-winusb.md) の DLL 選択規則と公開条件を置き換える。Windows 11 x64 と Arm64（MSVC）はともに WinUSB 版 D3XX 1.4.0.6 を使う。

## 判断の理由

実行ファイルの隣にある DLL から、ボードに割り当てられたドライバーは判定できない。両方の DLL を同梱したアプリが WDF 版を選ぶと、WinUSB で接続したボードを見落とし得る。空の一覧は正常な列挙結果でもあるため、別方式で再試行する根拠にはならない。[FTDI も WinUSB への移行を推奨している](https://ftdichip.com/windows-driver-updates-released-vcp-d2xx-and-winusb-d3xx/)。

## 実行時の契約

両 CPU で `FTD3XXWU.dll` だけを読み込む。検索先は実行ファイルのディレクトリと System32 に限る。旧 DLL の有無を調べず、読み込みや必須関数の解決に失敗したら `Error::Library` を返す。[Windows 共通の呼び出し](0020-windows-winusb.md#windows-共通の呼び出し)と公開 API は維持する。

WDF 版を使っていた環境では、ボードへの WinUSB ドライバーの適用と、アプリの CPU に合う DLL の配置が必要になる。同じ機器を使う WDF 専用アプリにも影響し得る。WDF が必要な環境ではドライバーを維持し、ponkan-device 0.2 系を使う。

## 公開条件

従来の x64 の実機試験は WDF での結果である。WinUSB での短い転送や中断後の完了を確認するため、[Windows 11 x64 の実機試験](../requirements.md#winusb-移行時の公開条件)に合格するまで 0.3.0 を公開しない。Windows Arm64 は Experimental とし、実機検証の有無を個別に示す。
