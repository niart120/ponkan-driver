# ADR 0007　排出から取得まで同じハンドルを使う

採用。接続ごとに一度だけ FT_Create し、取得スレッドが所有する Device の破棄時に FT_Close する。

排出後の入力中断と排出の終了条件は [ADR 0012](0012-drain.md) で変更した。
Windows の構成照会前の排出とストリーム長の設定手順は [ADR 0022](0022-winusb-capture-start.md) で変更した。

[cc3dsfs の接続手順](https://github.com/Lorenzooone/cc3dsfs/blob/6c039255a32970ac77b16ae5d8ef52d44464ede5/source/CaptureDeviceSpecific/3DSCapture_FTD3/3dscapture_ftd3_shared.cpp#L225-L265)は滞留データの排出後に入力を中断して閉じ、開き直す。従来の実装では開き直した直後の入力を中断していた。同期排出が成功した時点でアプリケーションの未完了要求はなく、N3DSXL.2 では同じハンドルで構成照会と取得に進める。再オープンによる失敗箇所と、転送開始前の不要な中断を除く。機器の再認識そのものを防ぐ保証はない。

[AN_379 の書き込み](https://ftdichip.com/wp-content/uploads/2020/07/AN_379-D3xx-Programmers-Guide-1.pdf#page=15)と[読み取り](https://ftdichip.com/wp-content/uploads/2020/08/AN_379-D3xx-Programmers-Guide.pdf#page=17)に従い、同期転送の失敗時に対象パイプを中断する。排出のタイムアウトだけは空のストリームでも起きるため、中断の成功を続行条件とする。[AN_412 §3.2](https://ftdichip.com/wp-content/uploads/2020/08/AN_412_FT600_FT601-USB-Bridge-chips-Integration.pdf#page=10)の FIFO マスターとの協調には基板側の対応が必要になる。Ponkan の帯域外信号の割り当ては未確認のため GPIO を操作しない。

SPI コマンドとファームウェア選択後の待機、排出開始からの待機は参照実装に由来する。最短時間は未確定であり、接続間の固定待機や再試行は設けない。ストリーム開始時の設定・中断・再設定は維持する。終了時は同期読み取りの復帰後に入力を中断して閉じる。同じハンドルを非ストリーム用に再利用しないため、モード解除操作は追加しない。
