# ADR 0011　構成応答の受信領域を USB パケットに合わせる

## 根拠

[実機の USB トレース](https://github.com/niart120/ponkan-driver/blob/56b292959de99db45948831686feb7eab4de89b9/investigations/read-timeout.md) で、構成応答の要求長 16 バイトがそのまま USB スタックに渡り、最大パケット長 512 バイトの入力で USBD_STATUS_BABBLE_DETECTED が発生した。機器が実際に送ろうとした長さは分からない。

Microsoft は[入力要求の長さを最大パケット長の倍数にする](https://learn.microsoft.com/windows-hardware/drivers/usbcon/usb-bandwidth-allocation#maximum-packet-size-restriction-on-read-transfer-buffers)よう案内している。[バルク転送の最大パケット長](https://learn.microsoft.com/windows-hardware/drivers/usbcon/usb-bulk-and-interrupt-transfer)は High Speed で 512 バイト、SuperSpeed で 1,024 バイトである。

## 決定

初期化時の二つの構成読み取りには、両速度で最大パケット長の倍数となる 1,024 バイトをそれぞれ要求する。短い正常応答は実長だけを扱う。従来の構成応答領域を超える 17 バイト以上を受け取った場合は InvalidResponse とし、先頭部分だけで機器の設定を決めない。各応答の最小長は従来通りとする。

この変更は USB 要求長の不整合を解消する。余分なデータの破棄を目的とする追加読み取りや、読み取り失敗時の再試行は行わない。タイムアウト、中断、所有権は [ADR 0009](0009-initialization-timeout.md) を維持する。
