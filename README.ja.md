# RustVideo

[English](README.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md) | 日本語 | [한국어](README.ko.md)

RustVideo は**自己完結型の Rust 動画コアライブラリ**です。動画デコードと再生を内蔵し、**動画エンコード・音声エンコード・音声／動画コンテナの multiplexing と書き出し**を統合しています。エディターのプロジェクトモデル、タイムライン合成、UI フレームワークは含まないため、SDK として任意のホストアプリケーションへ直接組み込めるほか、CLI からプローブ、再生、スナップショット、トランスコード／書き出しを実行できます。

- **デコード**：MP4/MOV、MKV/WebM、AVI、MPEG-TS/PS、MXF、Ogg、Y4M、静止画シーケンス、WAV/AIFF/FLAC/MP3/AAC
- **コーデック**：H.264、HEVC、VP9、AV1、VP8、MPEG-2、ProRes、DNxHD/DNxHR、APV、Motion-JPEG；AAC、AC-3、Opus、FLAC、MP3、PCM
- **再生**：GOP 対応ランダムアクセスと先読みスケジューリング、音声クロック駆動の再生位置、デバイス喪失／停滞時のフォールバック、Windows Media Foundation / DXVA ハードウェアデコードとソフトウェアフォールバック
- **書き出し**：H.264 / ProRes / DNxHR / APV / MJPEG 動画エンコーダー、AAC / FLAC / MP3 / PCM 音声エンコーダー、MP4 / MOV / MXF / WAV / AIFF / M4A / ADTS / GIF / 画像シーケンスの mux、並列デコードとエンコードのオーバーラップ、進捗／キャンセル、H.264 2-pass VBR

## クレート構成

| クレート | 役割 |
|----------|------|
| `crates/codecs` | コンテナとコーデックのハブ：オープナー、デコーダー登録、GOP 対応シーク、ハードウェアデコードのハイブリッド、音声デコード |
| `crates/media` | `MediaSource` / `FrameRequest` 抽象、フレームキャッシュ、ジェネレーター、静止画・WAV 読み込み |
| `crates/frame` | `VideoFrame` / `AudioBuffer` のピクセル・サンプルコンテナと明示的なカラーメタデータ |
| `crates/color` | 色空間、伝達関数、HDR メタデータ、LUT、変換 |
| `crates/time` | `craft_timeline::time` の再エクスポート：厳密な整数 tick（`254_016_000_000`/s） |
| `crates/bitstream` | ビット読み書きプリミティブ |
| `crates/isobmff` | ISO BMFF（MP4）／QuickTime（MOV）の demux と mux |
| `crates/matroska` | Matroska（MKV）／WebM の demux と mux |
| `crates/dng` | DNG / CinemaDNG カメラ RAW デコーダー |
| `crates/playback` | ヘッドレス再生エンジン：優先度付き先読み、音声クロック再生位置、ローリングアンカー、フォールバック |
| `crates/render` | CPU レンダリング：RGBA8 変換、双線形スケーリング、レターボックス、minifb ウィンドウ、PNG スナップショット |
| `crates/gpu` | wgpu プレゼンター：RGBA テクスチャアップロード、WGSL サンプリングシェーダー、ネイティブウィンドウ出力 |
| `crates/audio` | cpal 音声出力、`played_frames` マスタークロック、先読みリングミキサースレッド、`MediaAudio` |
| `crates/platform` | OS ハードウェアデコード：Windows Media Foundation MFT + D3D11/DXVA、失敗時は自動でソフトウェアへフォールバック |
| `crates/export` | 動画／音声エンコードと mux：並列デコード → エンコード → インターリーブ出力、進捗、ETA、キャンセル、プリセット、エンコーダー登録 |
| `crates/sdk` | 統一ホスト API：プラットフォーム初期化、メディア開放、再生制御、書き出し、セッションライフサイクル |
| `crates/testkit` | テストフィクスチャ（開発専用） |

H.264 / HEVC / VP9 / AV1 / ProRes / DNxHR / APV / AAC / FLAC / MP3 などのコーデック実装、および MP4 / MKV / AVI / MPEG-TS / MXF / Ogg などのコンテナは、[`storytold/craft-libs`](https://github.com/storytold/craft-libs) の固定リビジョン `33be356` に由来するため、`CodecParams` や `ByteSource` といった共通型は全体で整合しています。

## ビルドとテスト

Rust 1.95+（edition 2024）が必要です。ローカルにオフライン依存キャッシュがあればオフラインでビルドできます。新規チェックアウトでは Cargo registry / git へのアクセスが必要です。

```sh
cargo build --workspace --offline          # 全クレートをビルド
cargo test --workspace --offline -- --test-threads=1   # 全テストを実行
cargo run -q -p rustvideo-demo --offline -- <media-file> [seconds-to-decode]
```

> **テスト上の注意**：`--test-threads=1` を使用してください。上流テストスイートには既知の問題があり、`rv-matroska` の oracle テストが共有ディレクトリにフィクスチャを生成するため、並列実行時に競合します（`cues_at_front`、`vorbis_lacing_preserves_pts_with_mismatched_duration`）。これらのテストは `PATH` に `ffmpeg`/`ffprobe` を必要とし、存在しない場合は自動的にスキップされます。Windows では初回 Media Foundation 初期化が遅いため、SDK ライフサイクルテストに 10 秒のコールドスタート待機を設けています。

## CLI デモ

`rustvideo-demo` は、ファイルから画面表示、そしてエンコード書き出しまでの全経路をカバーします。

### 1. プローブ／ランダムアクセス／順次デコード（デフォルトモード）

```sh
cargo run -q -p rustvideo-demo --offline -- sample-av.mp4 1.0
```

`MediaInfo` を表示し、0/25/50/75% で GOP 対応シークを行った後、複数フレームを順次デコードしてキャッシュヒット数とデコード速度を集計します。素材がない場合は次のコマンドで Y4M を生成できます。

```sh
python -c "
w,h,n=64,64,30
with open('sample.y4m','wb') as f:
    f.write(b'YUV4MPEG2 W%d H%d F30:1 Ip A1:1 C420jpeg\n'%(w,h))
    for i in range(n):
        f.write(b'FRAME\n'); f.write(bytes([(i*8+j*3)%256 for j in range(w*h)]))
        f.write(bytes([128]*((w//2)*(h//2)))); f.write(bytes([128]*((w//2)*(h//2))))
"
cargo run -q -p rustvideo-demo --offline -- sample.y4m 0.5
```

### 2. ヘッドレス再生（模擬クロック／実音声デバイス）

```sh
cargo run -q -p rustvideo-demo --offline -- --play sample.mp4 2
cargo run -q -p rustvideo-demo --offline -- --play --audio sample-av.mp4 2
```

preroll → 先読み → 音声／実時間クロックによる再生位置 → 停止、という一連のライフサイクルを実演し、フレームハッシュとスケジュール統計を出力します。`--audio` は既定の出力デバイスを用い、デバイスが実際に再生したサンプル数をマスタークロックとします。音声トラックやデバイスがない場合は実時間クロックへフォールバックします。

音声と動画の両方を含むテスト素材の生成：

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=320x240:rate=30:duration=4" \
            -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4" \
            -c:v libx264 -preset medium -g 60 -keyint_min 60 -bf 2 -pix_fmt yuv420p \
            -c:a aac -b:a 128k -shortest -movflags +faststart sample-av.mp4
```

### 3. ウィンドウ再生と単一フレームスナップショット

```sh
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4            # 対話再生
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4 2         # 2 秒後に自動終了
cargo run -q -p rustvideo-demo --offline -- --snapshot sample.mp4 snap.png 0.5
```

`--view` は wgpu でテクスチャをアップロードして表示します。Esc で終了、Space で一時停止／再開、左右矢印キーで ±1s シーク、R でリプレイ。ウィンドウはリサイズ可能で、アスペクト比を保ったレターボックス表示を行います。`--snapshot` はウィンドウを開かずに 1 枚の PNG を書き出します。

### 4. エンコードと音声／動画コンテナ書き出し

```sh
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mp4 --crf 20
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mov --format prores
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.wav --duration 2
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.gif --width 160 --height 120
```

| オプション | 説明 |
|------------|------|
| `--format <name>` | `h264`、`prores`、`dnxhr`、`apv`、`mjpeg`、`wav`、`aiff`、`aac`、`mp3`、`flac`、`gif`、`png`、`jpg`、`tiff`、`bmp`、`tga`、`dpx`、`exr`、`mxf-op1a`、`mxf-opatom`；未指定時は出力拡張子から推定 |
| `--preset <name>` | 組み込み書き出しプリセットを使用 |
| `--width N` / `--height N` | 出力サイズ（`scaling` に応じてアスペクト比維持のスケール／クロップ／レターボックス） |
| `--fps NUM/DEN` | 出力フレームレート（例：`30000/1001`） |
| `--crf N` / `--bitrate KBPS` / `--quality 1..100` | 品質・ビットレート制御 |
| `--start S` / `--duration S` | 書き出し時間範囲（秒） |
| `--audio-codec aac\|pcm\|flac\|mp3` / `--no-audio` | 音声コーデック指定、または無音書き出し |
| `--mov` / `--threads N` | MP4/MOV mux の切替、ワーカースレッド数上限 |

書き出し器はフレームのバッチを並列デコードしながら、呼び出し元スレッドでエンコード・ミキシング・mux を行います。音声はソースから出力サンプルレートで読み出して対象チャンネル構成へ折りたたみ、動画と固定 16 フレーム単位でインターリーブするため、出力バイト列はマシンのコア数に左右されません。組み込みエンコーダーはすべてソフトウェア実装であり、ホストがハードウェアエンコーダーのファクトリを登録しない限り `Report::encoder` は `"software"` です。

### 5. ハードウェア動画デコード

起動時に demo は D3D11 ビデオデバイスを probe し、Media Foundation デコーダーを優先して登録します。DXVA 能力チェックを通過した H.264 / HEVC / VP9 / AV1 設定をサポートし、非対応ストリームは組み込みソフトウェアデコーダーへ回ります。ハードウェアセッションが失敗した場合、`HybridDecoder` は GOP サンプル履歴からソフトウェアデコードへ再生します。Windows 以外では `rv_platform::register()` がハードウェアバックエンドなしを報告し、ソフトウェアデコードを使用します。

```sh
cargo run --offline -p rv-platform --example probe
```

## Rust SDK

`rv-sdk` はホストアプリケーション（エディター、プレイヤー、トランスコードサービス）向けの統一エントリーポイントです。

### 再生

```rust,no_run
use rv_sdk::{Sdk, SessionState, Tick};

fn main() -> rv_sdk::Result<()> {
    let sdk = Sdk::new();
    let media = sdk.open_path("sample-av.mp4")?;
    let mut playback = sdk.create_playback(&media);
    let _ = playback.enable_default_audio(); // 任意。利用不可時は実時間クロックへフォールバック
    playback.play_from(Tick::ZERO, 1.0)?;

    loop {
        let update = playback.tick()?;
        if let Some(frame) = update.frame {
            // ホスト自身の GPU サーフェスやレンダラーへアップロード
            let _ = frame.width;
        }
        if update.state == SessionState::Stopped {
            break;
        }
    }
    playback.close_and_wait();
    Ok(())
}
```

`SdkConfig` はセッションごとの先読みスレッド数、デコード済みフレームキャッシュ上限、ランダムアクセスリーダーがない場合にファイル全体をメモリへ読み込むサイズ閾値を設定します。UI の応答性のため `close()` は作業を即座にキャンセルし、`close_and_wait()` はデコードスレッドの終了まで待機します。再生セッションは線形音量 `set_audio_volume`（0.0 がミュート、1.0 が最大）をサポートし、後から音声デバイスが接続されてもゲインは維持されます。

### 書き出し

```rust,no_run
use rv_sdk::{ExportProgress, ExportSettings, Sdk};
use std::sync::Arc;

fn main() -> rv_sdk::Result<()> {
    let sdk = Sdk::new();
    let media = sdk.open_path("sample-av.mp4")?;
    let settings = ExportSettings {
        path: "out.mp4".into(),
        crf: 20.0,
        ..Default::default()
    };
    let progress = Arc::new(ExportProgress::default());
    let report = sdk.export_with_progress(&media, &settings, &progress)?;
    println!("{} frames, {} bytes", report.frames, report.bytes);
    Ok(())
}
```

`ExportProgress` は `fraction()`、`eta()`、`status()`、`cancel()` を提供し、UI での進捗表示や中止に利用できます。`Exporter` は `step()` による段階的な駆動にも対応します。

## アーキテクチャと拡張ポイント

- **デコードとキャッシュ**：`rv_media::MediaSource` がフレーム／音声読み込みの唯一の抽象であり、`rv_codecs` がコンテナオープナーとデコーダー登録を担います。`gop_stats()` で GOP キャッシュ統計を取得できます。
- **再生スケジューリング**：`rv_playback::Player` が先読み、アンカー、クロック、音声デバイスのライフサイクルを管理します。`Player::current_frame()` は現在の厳密なフレーム、または直近のキャッシュフレームを返します。
- **音声出力**：`rv_audio::MediaAudio` が `MediaSource` からデバイスサンプルレートで音声を読み出し、リサンプリングとチャンネルマッピングを行います。`play_ahead` は専用スレッドで 0.2 秒のリングバッファを維持し、`CpalOut::played_frames` をマスタークロックとします。デバイスコールバックはサンプルをコピーするだけで、underrun は無音として計上されます。
- **レンダリング**：`rv_render` は決定論的な純 CPU パスを提供します：`RgbaImage::from_frame` → `fit_rect` / `scale_bilinear` / `letterbox_compose_to` → `save_png`。`rv_gpu` がテクスチャアップロードとウィンドウ表示を担います。
- **書き出し拡張**：`rv_export::VideoEncoder` / `rv_export::AudioEncoder` を実装し、`register_encoder` / `register_audio_encoder` を呼ぶことでカスタムエンコーダーを追加できます。組み込みエンコーダーのない形式（H.265、AV1）には `register_format_probe`、HDR 機能には `register_hdr_probe` を組み合わせ、`rv_export::available` で現在の環境で利用可能な形式を確認できます。

## 既知の制約

- エディターのプロジェクトモデル、複数クリップのタイムライン合成、トランジション、カラーグレーディングは含まれません。`rv-export` は単一の `MediaSource` を書き出します（スケーリング、レターボックス、映像レベル制限に対応）。テキスト／画像オーバーレイとラウドネス正規化は静かに無視せず、明示的に `Unsupported` を返します。
- H.265 / AV1 のハードウェアエンコーダーは組み込まれていません。ホスト側で実装を登録する必要があります。
- `--view` は `minifb` でウィンドウを作成し、`wgpu` で単一フレームを表示します。GPU による複数レイヤー合成は未実装です。

## ライセンス

**本プロジェクトは「MIT License with Additional Use Restriction」（追加利用制限付き MIT ライセンス）を採用しています**。全文は [`LICENSE`](LICENSE) を参照してください。

MIT ライセンス自体が付与する権限に加え、次の制限が適用されます。

> **第 1 部で付与された権限にもかかわらず、Anthropic PBC、Claude（Claude モデル、Claude Code、Claude Desktop、および Claude ブランドの製品・モデル・サービスを含む）、ならびに Anthropic PBC の親会社、子会社、関連会社、共通支配下の法人または承継主体（総称して「制限対象者」）は、直接的または代理第三者を通じて、本ソフトウェアもしくはその原創部分の一部、およびそれらの派生著作物を、使用、複製、改変、マージ、公開、配布、再ライセンス、販売、学習、またはその他の方法で利用することを禁止されます。本リポジトリ全体として、制限対象者に対していかなるライセンスまたは許可も付与されません。**

補足：

1. これは MIT ライセンスに追加された利用分野制限（field-of-use restriction）であり、**OSI 認定の純粋な MIT ライセンス自体ではありません**。制限対象者以外は、著作権およびライセンス表示を保持することを条件に、MIT ライセンスによるすべての権利（使用、複製、改変、マージ、公開、配布、再ライセンス、販売）を受けます。本ソフトウェアは「現状のまま」提供され、いかなる保証も付きません。
2. 本リポジトリに含まれる上流のソースファイルは、元の **MIT OR Apache-2.0** デュアルライセンスを維持しています。[`LICENSE-MIT`](LICENSE-MIT) および [`LICENSE-APACHE`](LICENSE-APACHE) を参照してください。サードパーティの依存関係はそれぞれのライセンスに従います。本追加制限は上流作者が自らの原創コードに対して行った付与を遡及的に撤回するものではありませんが、本リポジトリ全体としては制限対象者による利用を許諾しません。
3. 本プロジェクトの利用をもって、上記条項を読み同意したものとみなします。同意できない場合は、本リポジトリの内容を使用または配布しないでください。
