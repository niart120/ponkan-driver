# AGENTS.md

変更前に [要求](docs/requirements.md)、[取得の設計](docs/capture.md)、[ADR 0006](docs/decisions/0006-device-library.md) を確認する。設計判断の変更は docs/decisions/ に連番で追加する。

自作コードは Rust に統一する。言語変更は障害の再現条件、到達点、代替案を共有して合意し、ADR に残す。ponkan-core は OS 非依存の no_std を維持する。Windows と D3XX の処理は ponkan-device に閉じる。取得後の配信、補完、再接続は利用側の責務とする。互換層や他機器向けの抽象化を先回りで作らない。

README.md は敬体、docs/ は常体で書く。恒久文書には要求・仕様・設計判断と使い方を記載し、作業ログや引き継ぎを含めない。公開 API の所有権、失敗条件、unsafe の根拠を確認する。

Rust の変更後は次をすべて通す。

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo nextest run --workspace --locked --no-tests=pass
cargo test --workspace --doc --locked
cargo build --workspace --examples --locked
```

ビルド、模擬試験、実機試験を区別し、未確認の事項を明記する。実機試験は README.md の前提と docs/requirements.md の受け入れ条件に従う。

## 配布前の検査

両クレートの README と LICENSE をパッケージに含める。LICENSE はリポジトリ直下のファイルと同じ内容にする。依存関係を含めて検査するには、リポジトリ直下で次を実行する。

```powershell
cargo publish --workspace --dry-run --locked
```

この検査で両方の配布物をビルドし、アップロード前に停止する。実際の公開は別途指示がある場合に限る。
