---
name: rust-api-boundary-review
description: "静的解析では見抜けない Rust の境界設計（所有権、Clone/Arc/Mutex の乱用、unsafe の根拠、エラー型、OS 非依存境界）をレビューする skill。ユーザが公開 API、所有権、unsafe、FFI 境界、型設計の見直しを依頼したときに使う。"
---

# Rust API Boundary Review

clippy やコンパイラでは防げない境界設計の歪みを確認する。

## 確認観点

- **不要な `Clone` / `Arc` / `Mutex`**: borrow checker 回避の逃げ道になっていないか。共有が必要な理由と競合条件が説明できるか。
- **`unsafe` と FFI 境界の妥当性**: `unsafe` が最小ブロックに閉じており、`// SAFETY:` に書かれた不変条件（ポインタ有効期間、境界長、アライメント、並行アクセス）が実際に成り立っているか。
- **エラー型の設計**: `String` で済ませず、呼び出し側が回復・分岐に必要な情報を型または variant で受け取れるか。
- **クレート境界と過剰な抽象化**: `ponkan-core` に Windows 固有の前提が漏れていないか。状態を持たない関数群を無理に `struct` + `impl` に閉じたり、実装が 1 つだけの `trait` 抽象化を増やしていないか。

## Report

```markdown
### Rust API Boundary Review

| severity | file:line | boundary | finding | disposition |
|---|---|---|---|---|
```
