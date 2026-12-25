# RustVideo

[English](README.md) | [简体中文](README.zh-CN.md) | 繁體中文 | [日本語](README.ja.md) | [한국어](README.ko.md)

RustVideo 是一個**獨立、自包含的 Rust 影片核心函式庫**，內建影片解碼與播放，並整合**影片編碼、音訊編碼與音訊／影片容器封裝匯出**。它不含編輯器專案模型、時間軸合成或 UI 框架，可作為 SDK 直接嵌入任意宿主程式，也可透過命令列完成探測、播放、擷取畫面與轉檔匯出。

- **解碼**：MP4/MOV、MKV/WebM、AVI、MPEG-TS/PS、MXF、Ogg、Y4M、靜態影像序列，以及 WAV/AIFF/FLAC/MP3/AAC
- **編解碼器**：H.264、HEVC、VP9、AV1、VP8、MPEG-2、ProRes、DNxHD/DNxHR、APV、Motion-JPEG；AAC、AC-3、Opus、FLAC、MP3、PCM
- **播放**：GOP 感知隨機存取與預取排程、音訊時脈驅動播放頭、裝置遺失／停頓回退、Windows Media Foundation／DXVA 硬體解碼與軟體回退
- **匯出**：H.264 / ProRes / DNxHR / APV / MJPEG 影片編碼，AAC / FLAC / MP3 / PCM 音訊編碼，MP4 / MOV / MXF / WAV / AIFF / M4A / ADTS / GIF / 影像序列封裝，平行解碼與編碼重疊、進度／取消、H.264 兩遍 VBR

## Crate 結構

| Crate | 職責 |
|-------|------|
| `crates/codecs` | 容器與編解碼中樞：開啟器、解碼器登錄、GOP 感知 seek、硬體解碼混合器、音訊解碼 |
| `crates/media` | `MediaSource` / `FrameRequest` 抽象、影格快取、產生器、靜態影像與 WAV 讀取 |
| `crates/frame` | `VideoFrame` / `AudioBuffer` 像素與取樣容器，附明確色彩中繼資料 |
| `crates/color` | 色彩空間、傳遞函數、HDR 中繼資料、LUT 與轉換 |
| `crates/time` | `craft_timeline::time` 再匯出：精確整數 tick（`254_016_000_000`/s） |
| `crates/bitstream` | 位元讀寫原語 |
| `crates/isobmff` | ISO BMFF（MP4）／QuickTime（MOV）解封裝與封裝 |
| `crates/matroska` | Matroska（MKV）／WebM 解封裝與封裝 |
| `crates/dng` | DNG／CinemaDNG 相機 RAW 解碼器 |
| `crates/playback` | 無介面播放引擎：優先預取排程、音訊時脈播放頭、滾動錨點與回退 |
| `crates/render` | CPU 渲染：RGBA8 轉換、雙線性縮放、信件箱留邊、minifb 視窗、PNG 快照 |
| `crates/gpu` | wgpu 呈現器：RGBA 紋理上傳、WGSL 取樣著色器、原生視窗輸出 |
| `crates/audio` | cpal 音訊輸出、`played_frames` 主時脈、預讀環形混音執行緒與 `MediaAudio` |
| `crates/platform` | 作業系統硬體解碼：Windows Media Foundation MFT + D3D11/DXVA，失敗自動回退軟體解碼 |
| `crates/export` | 影片／音訊編碼與封裝匯出：平行解碼 → 編碼 → 交錯複用，進度、ETA、取消、預設與編碼器登錄 |
| `crates/sdk` | 統一宿主 API：平台初始化、媒體開啟、播放控制、匯出與工作階段生命週期 |
| `crates/testkit` | 測試夾具（僅供開發使用） |

具體的 H.264 / HEVC / VP9 / AV1 / ProRes / DNxHR / APV / AAC / FLAC / MP3 等編解碼實作，以及 MP4 / MKV / AVI / MPEG-TS / MXF / Ogg 等容器，來自 [`storytold/craft-libs`](https://github.com/storytold/craft-libs) 的固定版本 `33be356`，因此 `CodecParams`、`ByteSource` 等共用型別完全一致。

## 建置與測試

需要 Rust 1.95+（edition 2024）。本機已有離線依賴快取時可直接離線建置；全新檢出需要存取 Cargo registry／git 以拉取依賴。

```sh
cargo build --workspace --offline          # 建置全部 crate
cargo test --workspace --offline -- --test-threads=1   # 執行全部測試
cargo run -q -p rustvideo-demo --offline -- <media-file> [seconds-to-decode]
```

> **測試說明**：請使用 `--test-threads=1`。上游測試套件中有一個已知問題：`rv-matroska` 的 oracle 測試會向共用目錄產生夾具，平行執行時會互相競爭（`cues_at_front`、`vorbis_lacing_preserves_pts_with_mismatched_duration`）；這些測試需要 `PATH` 中有 `ffmpeg`/`ffprobe`，否則會自動略過。Windows 上首次 Media Foundation 初始化較慢，SDK 生命週期測試預留了 10 秒冷啟動等待。

## 命令列 Demo

`rustvideo-demo` 涵蓋從檔案到畫面、再到編碼匯出的完整鏈路。

### 1. 探測／隨機存取／順序解碼（預設模式）

```sh
cargo run -q -p rustvideo-demo --offline -- sample-av.mp4 1.0
```

列出 `MediaInfo`，在 0/25/50/75% 處執行 GOP 感知 seek，接著順序解碼若干影格並統計快取命中與解碼速度。若手邊沒有素材，可用下列指令產生 Y4M：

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

### 2. 無介面播放（模擬時脈／真實音效裝置）

```sh
cargo run -q -p rustvideo-demo --offline -- --play sample.mp4 2
cargo run -q -p rustvideo-demo --offline -- --play --audio sample-av.mp4 2
```

示範 preroll → 預取 → 音訊／牆鐘播放頭 → 停止的完整生命週期，並輸出影格雜湊與排程統計。`--audio` 使用預設輸出裝置，以裝置實際播放的取樣數作為主時脈；無音訊軌或無裝置時回退至牆鐘。

產生同時含音訊與影片的測試素材：

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=320x240:rate=30:duration=4" \
            -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4" \
            -c:v libx264 -preset medium -g 60 -keyint_min 60 -bf 2 -pix_fmt yuv420p \
            -c:a aac -b:a 128k -shortest -movflags +faststart sample-av.mp4
```

### 3. 視窗播放與單影格快照

```sh
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4            # 互動播放
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4 2         # 2 秒後自動關閉
cargo run -q -p rustvideo-demo --offline -- --snapshot sample.mp4 snap.png 0.5
```

`--view` 透過 wgpu 上傳並呈現紋理，支援 Esc 退出、Space 暫停／繼續、左右方向鍵 ±1s seek、R 重播；視窗可縮放並維持比例留邊。`--snapshot` 不開視窗直接匯出單張 PNG。

### 4. 編碼與音訊／影片容器匯出

```sh
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mp4 --crf 20
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mov --format prores
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.wav --duration 2
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.gif --width 160 --height 120
```

| 選項 | 說明 |
|------|------|
| `--format <name>` | `h264`、`prores`、`dnxhr`、`apv`、`mjpeg`、`wav`、`aiff`、`aac`、`mp3`、`flac`、`gif`、`png`、`jpg`、`tiff`、`bmp`、`tga`、`dpx`、`exr`、`mxf-op1a`、`mxf-opatom`；未指定時依輸出副檔名推斷 |
| `--preset <name>` | 使用內建匯出預設 |
| `--width N` / `--height N` | 輸出尺寸（等比例縮放／裁切／留邊由 `scaling` 決定） |
| `--fps NUM/DEN` | 輸出影格率，例如 `30000/1001` |
| `--crf N` / `--bitrate KBPS` / `--quality 1..100` | 品質與位元率控制 |
| `--start S` / `--duration S` | 匯出時間範圍（秒） |
| `--audio-codec aac\|pcm\|flac\|mp3` / `--no-audio` | 音訊編碼或靜音匯出 |
| `--mov` / `--threads N` | 切換 MP4/MOV 複用器、限制執行緒數 |

匯出器平行解碼影格批次，同時在呼叫執行緒上編碼、混音與封裝；音訊依輸出取樣率自來源讀取並折疊至目標聲道配置，與影片以固定 16 影格群組交錯，因此輸出位元組不隨機器核心數變化。所有內建編碼器皆為軟體實作；除非宿主登錄硬體編碼器工廠，否則 `Report::encoder` 為 `"software"`。

### 5. 硬體影片解碼

啟動時 demo 會探測 D3D11 影片裝置，並優先登錄 Media Foundation 解碼器。支援其 DXVA 能力檢查通過的 H.264 / HEVC / VP9 / AV1 設定；不支援的碼流自動走內建軟體解碼器，硬體工作階段失敗時 `HybridDecoder` 以 GOP 樣本歷史回放到軟體解碼。非 Windows 平台 `rv_platform::register()` 回報無硬體後端，仍使用軟體解碼。

```sh
cargo run --offline -p rv-platform --example probe
```

## Rust SDK

`rv-sdk` 是宿主程式（編輯器、播放器、轉檔服務）的統一入口。

### 播放

```rust,no_run
use rv_sdk::{Sdk, SessionState, Tick};

fn main() -> rv_sdk::Result<()> {
    let sdk = Sdk::new();
    let media = sdk.open_path("sample-av.mp4")?;
    let mut playback = sdk.create_playback(&media);
    let _ = playback.enable_default_audio(); // 選用；無裝置時回退牆鐘
    playback.play_from(Tick::ZERO, 1.0)?;

    loop {
        let update = playback.tick()?;
        if let Some(frame) = update.frame {
            // 上傳至宿主自己的 GPU 表面或渲染器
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

`SdkConfig` 設定每個工作階段的預取執行緒數、解碼影格快取上限，以及無隨機存取讀取器時可整體讀入記憶體的檔案大小上限。`close()` 立即取消工作以維持 UI 反應，`close_and_wait()` 另會等待解碼執行緒結束；播放工作階段支援線性音量 `set_audio_volume`（0.0 靜音、1.0 滿音量），音訊裝置稍後掛上時仍會保留該增益。

### 匯出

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

`ExportProgress` 提供 `fraction()`、`eta()`、`status()` 與 `cancel()`，便於 UI 顯示進度或中止任務。`Exporter` 亦支援以 `step()` 逐批驅動。

## 架構與擴充點

- **解碼與快取**：`rv_media::MediaSource` 是影格／音訊讀取的唯一抽象；`rv_codecs` 負責容器開啟器與解碼器登錄，`gop_stats()` 暴露 GOP 快取統計。
- **播放排程**：`rv_playback::Player` 管理預取、錨點、時脈與音訊裝置生命週期；`Player::current_frame()` 回傳目前精確影格或最近的快取影格。
- **音訊輸出**：`rv_audio::MediaAudio` 自 `MediaSource` 依裝置取樣率讀取並做重取樣與聲道映射；`play_ahead` 在獨立執行緒維護 0.2 秒環形緩衝，`CpalOut::played_frames` 作為主時脈，裝置回呼只複製取樣並將 underrun 計為靜音。
- **渲染**：`rv_render` 提供確定性的純 CPU 路徑：`RgbaImage::from_frame` → `fit_rect` / `scale_bilinear` / `letterbox_compose_to` → `save_png`；`rv_gpu` 負責紋理上傳與視窗呈現。
- **匯出擴充**：實作 `rv_export::VideoEncoder` / `rv_export::AudioEncoder` 並呼叫 `register_encoder` / `register_audio_encoder` 可加入自訂編碼器；對無內建編碼器的格式（H.265、AV1）搭配 `register_format_probe`，HDR 能力搭配 `register_hdr_probe`，`rv_export::available` 會回報目前環境可用的格式。

## 已知限制

- 不含編輯器專案模型、多片段時間軸合成、轉場或調色；`rv-export` 匯出單一 `MediaSource`（支援縮放、留邊、影片位準限制），文字／圖片疊加與響度正規化會明確回傳 `Unsupported`，不會靜默忽略。
- 無內建 H.265 / AV1 硬體編碼器；需要宿主自行登錄實作。
- `--view` 使用 `minifb` 建立視窗 + `wgpu` 呈現單一影格，未實作 GPU 多圖層合成。

## 授權條款

**本專案採用 MIT License with Additional Use Restriction（MIT 授權附加使用限制）**，完整條款見 [`LICENSE`](LICENSE)。

除 MIT 授權本身賦予的權利外，另增加以下限制：

> **不論第一部分所授予的權限，Anthropic PBC、Claude（包括 Claude 模型、Claude Code、Claude Desktop 及任何以 Claude 命名的產品、模型或服務），以及 Anthropic PBC 的母公司、子公司、關聯企業、受共同控制的實體或其繼受主體（統稱「受限方」），均不得直接或透過代其行事的第三方，以任何方式使用、複製、修改、合併、發布、散佈、再授權、銷售、用於訓練或以其他方式利用本軟體或其原創部分的任何內容及其衍生內容。本倉庫整體不向受限方授予任何授權或許可。**

說明：

1. 這是附加於 MIT 授權的使用領域限制（field-of-use restriction），因此**不等同於 OSI 認證的純 MIT 授權**；除受限方外，其他人均享有 MIT 授權賦予的全部權利（使用、複製、修改、合併、發布、散佈、再授權、銷售），須保留版權與授權聲明，軟體按「現狀」提供、不附帶任何擔保。
2. 本倉庫中包含的上游原始碼保留其原有的 **MIT OR Apache-2.0** 雙授權，見 [`LICENSE-MIT`](LICENSE-MIT) 與 [`LICENSE-APACHE`](LICENSE-APACHE)；第三方依賴依其各自授權。附加限制不追溯撤銷上游作者對其原創程式碼已作出的授權，但本倉庫作為整體不向受限方提供授權。
3. 使用本專案即表示你已閱讀並同意上述條款；若不接受，請勿使用或散佈本倉庫內容。
