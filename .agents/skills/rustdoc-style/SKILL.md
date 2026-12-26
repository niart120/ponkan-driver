---
name: rustdoc-style
description: "Rust の公開 API rustdoc を型・error・Safety・README/docs と整合させる skill。ユーザが rustdoc、/// コメント、公開 API 説明、Examples、Errors、Panics、Safety、ドキュメントとの整合を依頼したときに使う。"
---

# Rustdoc Style

rustdoc を、利用者が呼び出し方、失敗条件、安全性条件を判断できる契約として書く。

## 規則

- 公開 item は一文で役割を示し、必要な前提・副作用・所有権・error を具体的に続ける。
- 失敗する `Result` には `# Errors`、panic の可能性には `# Panics`、unsafe function には `# Safety` を書く。
- 関数内やモジュール内の `unsafe` ブロックには、直前に `// SAFETY:` で不変条件を簡潔に書く。
- コードの直訳コメントや、括弧書きによる過剰な補足を避ける。
- 公開 API の example は最小の利用例にし、実行可能な例だけを載せる。
- README や `docs/` は全体方針・要件、rustdoc は item ごとの契約に分け、同じ説明を二重管理しない。

## 手順

1. 公開 module、re-export、`Cargo.toml` の設定を確認する。
2. API 契約を先に確定し、rustdoc を追加・更新する。
3. doctest を実行可能な範囲で `cargo test --workspace --doc --locked` により確認する。

## 確認コマンド

```powershell
cargo fmt --all --check
cargo test --workspace --doc --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```
