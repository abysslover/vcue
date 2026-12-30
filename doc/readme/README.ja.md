# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | [Français](README.fr.md) | [Português](README.pt.md) | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | [Deutsch](README.de.md) | **日本語** | [Tiếng Việt](README.vi.md) | [한국어](README.ko.md)

**単一バイナリの 100% Rust 製 AI 映像制作ワークベンチ（通常 RSS 約 20 MiB、Electron / WebView 不使用）。**

チャプター計画、多面キャラクターシート固定、3D カメラブロッキング検証、音声・BGM の先行同期、欠陥区間のフレーム単位修復、BT.709 マスターと字幕書き出しまでを 1 つのネイティブデスクトップアプリと CLI で完結させます。**英語**・**韓国語** UI を内蔵（`--lang en|ko`）。

![VCUE 概要](../assets/vcue-demo.gif)

## 1 つのタイムラインで視聴・レビュー

同期された **Voice** / **Music** 波形、クリックで即ジャンプできるスクリプト、再生速度（`1x`–`1/8x`）、コマ送り、ショット文脈付きのディレクターコメントを 1 画面で確認できます。

![音声・音楽波形が同期された Watch タブ](../assets/vcue-watch.png)

## 3D 空間ブロッキングと制約チェック

GPU を使う前にトップダウン 3D ステージ上で人物・小道具・カメラ配置を検証します。接地・カメラ間隔・180 度ルール・視線配置をリアルタイム確認し、カメラ角度に応じたキャラクターシートを自動選択、外部 **Blender** パス出力にも対応します。

![3D 空間ブロッキングと空間制約ゲート](../assets/vcue-blocking.png)

## オーディオ優先タイムライン & BGM ダッキング

映像生成の前にセリフのタイミングと音質を確定します。WAV 自動検査、行ごとの波形・ラウドネス表示、BGM ダッキングと無音区間管理、UTF-8 `.srt` 字幕出力を備えます。

![セリフ波形と BGM 区間を表示する Audio タブ](../assets/vcue-audio.png)

## 4 ステップのフレームアンカー修復

数フレームの崩れのためにショット全体を作り直す必要はありません。欠陥区間（`M`）を指定し、前後の健全なアンカーフレーム間のブリッジだけを再生成して継ぎ目を比較・採用できます（Undo/Redo 完全対応）。

![ショットバージョンと 4 ステップ修復ワークフロー](../assets/vcue-video.png)

## クイックスタート

```sh
vcue                                # ネイティブ GUI を起動
vcue --lang en                      # UI 言語を指定 (en | ko)
vcue --root /path/to/project        # 既存ワークスペースを開く
vcue init-sample --out ./demo       # サンプルワークスペースを作成
vcue status --root ./demo           # 進捗とメモリ使用量を確認
vcue v4-export --root ./demo        # 選択テイク + ミックス音声を MP4 出力
vcue export-subtitles --root ./demo # UTF-8 .srt 字幕を出力
vcue --help                         # すべての CLI コマンドを表示
```

## ソースからビルド

必要なツール: **Rust** ツールチェインおよび `PATH` 上の `ffmpeg`。

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## サポート & ライセンス

- **スポンサー:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **ライセンス:** [MIT](../../LICENSE)
