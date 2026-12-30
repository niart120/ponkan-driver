# ADR 0018　OS による機器探索と D3XX による列挙を分ける

採用。[ADR 0017](0017-device-exclusivity.md) の 1 プロセス 1 台と、`enumerate()` と `DeviceInfo::connect()` の排他を維持する。接続を保ったまま切り替え先を探すために `discover()` を追加する。

## 背景

機器 A からの取得中に、切り替え先の機器 B を USB ポートに挿す場合を考える。B が認識されたかを確認するために A を切断すると、B が見つからなくても取得が途切れる。A の接続前に取得した一覧には、後から追加した B は載っていない。

Linux 版 D3XX には、[一覧の再構築で使用中のハンドルが無効になり得る経路](0016-linux-session-and-read.md#列挙とハンドルの寿命)がある。OS の USB 一覧なら D3XX の状態を変えずに候補を探せる。ただし、OS の情報だけでは D3XX の使用中フラグ、列挙番号、位置 ID を取得できない。

## 決定

両 OS で、呼び出しの目的によって情報源を分ける。接続状態によって同じ API の意味を変えない。

| 操作 | 情報源と結果 | 取得中の呼び出し |
| --- | --- | --- |
| `discover()` | OS が認識した対応機器の候補。使用中の機器も含む。 | 可能 |
| `enumerate()` | D3XX が使用中と報告した機器を除いた `DeviceInfo` の一覧。 | `Error::Busy` |
| `DeviceInfo::connect()` | D3XX で対象を再確認し、機器を開いて初期化する。 | `Error::Busy` |

探索は `ponkan-device` 内で自前実装する。Windows では既存の `windows-sys` を使って PnP の登録情報を読み、Linux では標準ライブラリで sysfs を読む。探索のために機器を開いたり、USB ハブに記述子を要求したりしない。

## 選択の理由と影響

`enumerate()` を OS の一覧に置き換えると、使用中の機器の除外と `DeviceInfo::index()` の意味を維持できない。探索結果は別の型にし、[切り替え時に最新の列挙結果と照合する](../capture.md#機器の切り替え)。利用側は A を切断する前に B の存在を確認できるが、B の接続成功までは保証できない。

nusb を使えば OS 固有の処理を減らせる。ただし [nusb 0.2.11 の Windows 実装](https://github.com/kevinmehall/nusb/blob/936e1dae886d500018aac48afbc3904ea362289d/src/platform/windows_winusb/enumeration.rs#L36-L122) は、利用側が VID で絞り込む前に USB ハブを通じて機器情報を照会する。取得への干渉は未確認だが、候補の表示に必要な情報だけを OS から読む方針を優先する。OS ごとの情報取得とエラー処理は本クレートで保守する。
