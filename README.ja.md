<div align="center">

[English](README.md) · [简体中文](README.zh-CN.md) · **日本語** · [한국어](README.ko.md) · [Русский](README.ru.md) · [Español](README.es.md) · [Français](README.fr.md) · [Deutsch](README.de.md) · [Português (Brasil)](README.pt-BR.md) · [Italiano](README.it.md)

</div>

<div align="center">

<img src="desktop/src-tauri/icons/icon.png" alt="DeepSeek Harness icon" width="128" height="128">

# DeepSeek Harness · Rust

**Rust で書き直されたエージェントハーネス — 1 つのホスト、3 つのサーフェス、固定された上流との完全なパリティ。**

ネイティブ Rust 実装 · デスクトップ / CLI / Web の三面一致 · 読み取り専用 oracle と挙動を逐次照合

[![CI](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/long12310225/deepseek-harness-rust/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)](https://tauri.app/)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

</div>

> DeepSeek Harness Rust は、コミット `841f76d3c51966375ebed9b25512ebce4ac02079` 時点の
> [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) の直接移植です。上流のソースは
> 挙動、ヘルプテキスト、記録済みケース、パッケージング情報を照合するための読み取り専用 oracle としてのみ
> 使用します。本リポジトリはそのサーフェスを、Tauri 2 デスクトップシェル、ヘッドレス/SDK CLI、ループバック
> Web ホストを備えたネイティブ Rust ワークスペースとして再実装します。

---

## Rust を選ぶ理由

| | |
|---|---|
| **1 つのバイナリ、複数のプロファイル** | `dsh` は `headless`、`sdk`、`web`、またはプラグインプロファイルとして動作し、追加のランタイムを同梱する必要がありません。 |
| **本物の並行処理** | Tokio ベースのセッション、ツール、ジョブ、サブプロセスのスケジューリングが全コアを活用します。 |
| **境界におけるメモリ安全性** | プラグイン sidecar、ブラウザブリッジ、IPC プロトコルは型付き境界の内側に保たれます。 |
| **ポータブルなデスクトップ** | 1 つのコードベースから macOS、Linux（AppImage/deb）、Windows（NSIS/MSI）向けの Tauri 2 バンドルを生成します。 |
| **検証済みのパリティ** | 211 件の記録済みアプリケース、497 件のセッション fixture、51 件のブラウザ spec、デスクトップ e2e ゲート。 |

## アーキテクチャ

```mermaid
flowchart TB
    subgraph Clients["クライアント"]
        Desktop["Tauri 2 デスクトップ<br/>（同梱 React クライアント）"]
        CLI["dsh CLI<br/>headless · SDK · web"]
    end

    subgraph Host["Rust ホスト"]
        HOST["dsh-host<br/>起動 / セッション / SSE"]
        WEB["dsh-web<br/>Typert Remote + mux"]
        LOOP["dsh-agent-loop<br/>ターン · ツール · 圧縮"]
    end

    subgraph Core["コア"]
        SESSION["dsh-session<br/>V0–V4 JSONL + マイグレーション"]
        TOOLS["dsh-tools<br/>fs · shell · jobs · web · LSP"]
        GUARD["dsh-permissions<br/>+ dsh-sandbox"]
        LLM["dsh-llm<br/>DeepSeek · OpenAI 互換"]
    end

    subgraph Extensions["拡張"]
        SIDECAR["plugin-host sidecar<br/>Cordis プラグイン"]
        MCP["dsh-mcp"]
        CONNECT["Feishu / WeCom コネクタ"]
    end

    Desktop -->|ループバック| WEB
    CLI --> HOST
    Desktop --> HOST
    HOST --> LOOP
    WEB --> HOST
    LOOP --> SESSION
    LOOP --> TOOLS
    LOOP --> GUARD
    LOOP --> LLM
    LOOP --> SIDECAR
    LOOP --> MCP
    LOOP --> CONNECT
```

## 機能サーフェス

| 領域 | 提供内容 |
|---|---|
| **エージェントループ** | インポート、ターン/ステップログ、アシスタントストリームの組み立て、ツールスケジューリング、キャンセル、ステップ上限、圧縮プレッシャー、`request/header` エンベロープ書き込み。 |
| **セッション** | V4 物理 JSONL と V0→V4 マイグレーション、surface op、`deriveMessages`、破棄可能な SQLite/FTS5 クエリインデックス。 |
| **ツール** | `read`/`write`/`edit`/`apply_patch`/`glob`/`grep`、`bash` ファミリ、Web 取得/ブラウザ、スキル、ToDo、ゴール、PTC スクリプト、サブエージェント、チームツール。 |
| **安全性** | 権限プリセット、承認プロンプト、サンドボックスプロバイダ、集約された拒否、上流と完全一致するエラーエンベロープ。 |
| **モデル** | DeepSeek Messages ワイヤ形式（テキスト、ツール、`dsh_*` 拡張）と、カスタム base URL を備えた OpenAI 互換 Chat Completions。 |
| **プラグイン** | JSON-RPC 経由の Cordis plugin-host sidecar、プラグインマーケット/インストールライフサイクル、プラグインブリッジ。 |
| **統合** | MCP、LSP、Feishu/WeCom アカウント、音声認識、読み上げ、forge プロバイダ（GitHub/GitLab）、worktree。 |
| **デスクトップ** | ネイティブショートカット、ファイルドラッグ＆ドロップ、ディレクトリピッカー、アップデータ接続点、ディープリンク、各プラットフォームのインストーラ。 |

## クイックスタート

**前提条件：** Rust 1.89+（edition 2024）、sidecar とフロントエンド用の Node 24、デスクトップアプリを
ビルドする場合は [Tauri Linux 依存パッケージ](https://tauri.app/start/prerequisites/)。

```sh
# npm インストール
npm install -g dsh-cli-rust
npm install -g dsh-desktop-app-rust
dsh-desktop install
```

```sh
# Rust ワークスペースと CLI
cargo build --workspace
cargo build -p dsh-cli --release        # target/release/dsh

# プラグイン sidecar
pnpm -C sidecar/plugin-host build
pnpm -C sidecar/plugin-host test

# デスクトップ（debug バンドル）
cargo tauri build --debug

# Run from Cargo (no bundler)
cargo run --bin dsh-desktop-app
```

```sh
# ヘッドレスタスク
dsh --profile headless "summarize this repository"

# ループバック Web ホスト
dsh --profile web

# SDK プロファイル（改行 JSON-RPC）
dsh --profile sdk
```

`vendor/dsh-frontend` の同梱クライアントはビルド済みの `dist` を同梱しています。再ビルドには上流の
アプリエントリが必要で、既知の制限として [`REPORT.md`](REPORT.md) に記載されています。

## ワークスペース構成

| パス | 内容 |
|---|---|
| `crates/` | 67 個の Rust クレート：ホスト、CLI、セッション、ツール、LLM アダプタ、プラグイン、コネクタ、デスクトップ、Web。 |
| `desktop/` | Tauri 2 アプリ、プラットフォーム設定、ケイパビリティ、インストーラ。 |
| `sidecar/plugin-host/` | Node + Cordis プラグインホストとその dist 出力、テスト。 |
| `vendor/dsh-frontend/` | Web ホストとデスクトップホストが配信する固定 React クライアント。 |
| `compat/` | 記録済み fixture、パリティマトリクス、oracle スクリプト。 |
| `tests/` | Playwright ブラウザ spec とデスクトップ e2e スイート。 |
| `rust/app-cases/` | 記録済み `rust-anything` リプレイコーパス。 |
| `scripts/`、`tools/` | インストール、リリース検証、mock LLM、ブラウザホストの補助ツール。 |

## 品質ゲート

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --workspace
cargo deny check
cargo audit
npx playwright test
rust-anything app replay . --build "target/release/dsh"
```

| ゲート | 現在の結果 |
|---|---|
| ワークスペースチェック + clippy | パス |
| Rust テスト | パス（並行負荷時のフレークに関する注記は `REPORT.md`） |
| Playwright パリティスイート | 51 spec パス |
| `rust-anything app` リプレイ | 211 / 211 ケース |
| デスクトップ debug バンドル | AppImage + deb をビルド |
| Forge アダプタ、コネクタ、音声、ドキュメント | 移植・接続済み |

## ドキュメント

| ドキュメント | 用途 |
|---|---|
| [`HANDOFF.md`](HANDOFF.md) | 現在の wave 状態、環境メモ、次のアクション。 |
| [`PORT_MAP.md`](PORT_MAP.md) | ユニット単位の移植状況と証拠。 |
| [`DECISIONS.md`](DECISIONS.md) | oracle からの明示的な逸脱すべて。 |
| [`REPORT.md`](REPORT.md) | パリティ概要、検証証拠、延期項目。 |
| [`RULES.md`](RULES.md) · [`GLOSSARY.md`](GLOSSARY.md) | 作業ルールとドメイン用語集。 |
| [`NOTICE`](NOTICE) | 上流の帰属とライセンスの詳細。 |

---

## 連絡先

<div align="center">

<img src="images/me.jpg" alt="メンテナーのプロフィール写真" width="160" />

**@long12310225** · メンテナー

[GitHub](https://github.com/long12310225) · [Email](mailto:375102274@qq.com)

</div>

## ライセンス

[MIT License](LICENSE) の下で公開されています。本移植は MIT ライセンスの上流 DeepSeek Harness に
基づきます。完全な帰属情報は [NOTICE](NOTICE) を参照してください。
