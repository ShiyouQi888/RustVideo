# RustVideo

[English](README.md) | 简体中文 | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md) | [한국어](README.ko.md)

RustVideo 是一个**独立、自包含的 Rust 视频核心库**：内置视频解码与播放引擎，并整合了**视频编码、音频编码与音视频封装导出**。它不含编辑器工程模型、时间线合成或 UI 框架，可以作为 SDK 直接嵌入任意宿主程序，也可以通过命令行完成探测、播放、截图与转码导出。

- **解码**：MP4/MOV、MKV/WebM、AVI、MPEG-TS/PS、MXF、Ogg、Y4M、静态图像序列与 WAV/AIFF/FLAC/MP3/AAC 等
- **编解码器**：H.264、HEVC、VP9、AV1、VP8、MPEG-2、ProRes、DNxHD/DNxHR、APV、Motion-JPEG；AAC、AC-3、Opus、FLAC、MP3、PCM
- **播放**：GOP 感知随机访问与预取调度、音频时钟驱动播放头、设备丢失/卡顿回退、Windows Media Foundation / DXVA 硬件解码与软件回退
- **导出**：H.264 / ProRes / DNxHR / APV / MJPEG 视频编码，AAC / FLAC / MP3 / PCM 音频编码，MP4 / MOV / MXF / WAV / AIFF / M4A / ADTS / GIF / 图像序列封装，并行解码与编码重叠、进度/取消、H.264 两遍 VBR

## 目录结构

| Crate | 职责 |
|-------|------|
| `crates/codecs` | 容器与编解码中枢：打开器、解码器注册表、GOP 感知 seek、硬件解码混合器、音频解码 |
| `crates/media` | `MediaSource` / `FrameRequest` 抽象、帧缓存、生成器、静态图像与 WAV 读取 |
| `crates/frame` | `VideoFrame` / `AudioBuffer` 像素与采样容器，显式色彩元数据 |
| `crates/color` | 色彩空间、传递函数、HDR 元数据、LUT 与变换 |
| `crates/time` | `craft_timeline::time` 再导出：精确整数 tick（`254_016_000_000`/s） |
| `crates/bitstream` | 比特读写原语 |
| `crates/isobmff` | ISO BMFF（MP4）/ QuickTime（MOV）解封装与封装 |
| `crates/matroska` | Matroska（MKV）/ WebM 解封装与封装 |
| `crates/dng` | DNG / CinemaDNG 相机 RAW 解码器 |
| `crates/playback` | 无界面播放引擎：优先级预取调度、音频时钟播放头、滚动锚点与回退 |
| `crates/render` | CPU 渲染：RGBA8 转换、双线性缩放、信箱留边、minifb 窗口、PNG 快照 |
| `crates/gpu` | wgpu 呈现器：RGBA 纹理上传、WGSL 采样着色器、原生窗口输出 |
| `crates/audio` | cpal 音频输出、`played_frames` 主时钟、预读环形混音线程与 `MediaAudio` |
| `crates/platform` | 操作系统硬件解码：Windows Media Foundation MFT + D3D11/DXVA，失败自动回退软件解码 |
| `crates/export` | 视频/音频编码与封装导出：并行解码 → 编码 → 交错复用，进度、ETA、取消、预设与编码器注册 |
| `crates/sdk` | 统一宿主 API：平台初始化、媒体打开、播放控制、导出与会话生命周期 |
| `crates/testkit` | 测试夹具（仅开发用） |

具体的 H.264 / HEVC / VP9 / AV1 / ProRes / DNxHR / APV / AAC / FLAC / MP3 等编解码实现，以及 MP4 / MKV / AVI / MPEG-TS / MXF / Ogg 等容器来自 [`storytold/craft-libs`](https://github.com/storytold/craft-libs) 的固定版本 `33be356`，因此 `CodecParams`、`ByteSource` 等共享类型完全一致。

## 构建与测试

要求 Rust 1.95+（edition 2024）。本机已具备离线依赖缓存时可直接离线构建；全新检出需要访问 Cargo registry / git 拉取依赖。

```sh
cargo build --workspace --offline          # 构建全部 crate
cargo test --workspace --offline -- --test-threads=1   # 运行全部测试
cargo run -q -p rustvideo-demo --offline -- <media-file> [seconds-to-decode]
```

> **测试说明**：请使用 `--test-threads=1`。继承自上游的一个已知问题：`rv-matroska` 的 oracle 测试向共享目录生成夹具，并行运行时会互相竞争（`cues_at_front`、`vorbis_lacing_preserves_pts_with_mismatched_duration`）；这些测试需要 `ffmpeg`/`ffprobe` 在 `PATH` 中，否则自动跳过。Windows 上首次 Media Foundation 初始化较慢，SDK 生命周期测试预留了 10 秒冷启动等待。

## 命令行 Demo

`rustvideo-demo` 覆盖从文件到屏幕、再到编码导出的完整链路。

### 1. 探测 / 随机访问 / 顺序解码（默认模式）

```sh
cargo run -q -p rustvideo-demo --offline -- sample-av.mp4 1.0
```

打印 `MediaInfo`，在 0/25/50/75% 处做 GOP 感知 seek，然后顺序解码若干帧并统计缓存命中与解码速度。无需素材时可用以下命令生成一份 Y4M：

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

### 2. 无界面播放（模拟时钟 / 真实声卡）

```sh
cargo run -q -p rustvideo-demo --offline -- --play sample.mp4 2
cargo run -q -p rustvideo-demo --offline -- --play --audio sample-av.mp4 2
```

演示 preroll → 预取 → 音频/墙钟播放头 → 停止的完整生命周期并输出帧哈希与调度统计。`--audio` 使用默认输出设备，以设备实际播放的采样数作为主时钟；无音频轨或无设备时回退模拟时钟。

生成带音视频的测试素材：

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=320x240:rate=30:duration=4" \
            -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4" \
            -c:v libx264 -preset medium -g 60 -keyint_min 60 -bf 2 -pix_fmt yuv420p \
            -c:a aac -b:a 128k -shortest -movflags +faststart sample-av.mp4
```

### 3. 窗口播放与单帧快照

```sh
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4            # 交互播放
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4 2         # 2 秒后自动关闭
cargo run -q -p rustvideo-demo --offline -- --snapshot sample.mp4 snap.png 0.5
```

`--view` 通过 wgpu 上传并呈现纹理，支持 Esc 退出、Space 暂停/继续、左右方向键 ±1s seek、R 重播；窗口可缩放并保持比例信箱。`--snapshot` 无窗口导出一帧 PNG。

### 4. 编码与音视频封装导出

```sh
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mp4 --crf 20
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mov --format prores
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.wav --duration 2
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.gif --width 160 --height 120
```

| 选项 | 说明 |
|------|------|
| `--format <name>` | `h264`、`prores`、`dnxhr`、`apv`、`mjpeg`、`wav`、`aiff`、`aac`、`mp3`、`flac`、`gif`、`png`、`jpg`、`tiff`、`bmp`、`tga`、`dpx`、`exr`、`mxf-op1a`、`mxf-opatom`；未指定时按输出扩展名推断 |
| `--preset <name>` | 使用内置导出预设 |
| `--width N` / `--height N` | 输出尺寸（等比例缩放/裁剪/信箱由 `scaling` 决定） |
| `--fps NUM/DEN` | 输出帧率，如 `30000/1001` |
| `--crf N` / `--bitrate KBPS` / `--quality 1..100` | 质量与码率控制 |
| `--start S` / `--duration S` | 导出时间范围（秒） |
| `--audio-codec aac\|pcm\|flac\|mp3` / `--no-audio` | 音频编码或静音导出 |
| `--mov` / `--threads N` | MP4/MOV 复用器切换、线程数上限 |

导出器并行解码帧批次，同时在调用线程编码、混音与封装；音频按输出采样率从源读取并折叠到目标声道布局，与视频按固定 16 帧分组交错，因此输出字节不随机器核心数变化。默认内置编码器均为软件实现；`Report::encoder` 为 `"software"`，除非宿主注册了硬件编码器工厂。

### 5. 硬件视频解码

启动时 demo 会探测 D3D11 视频设备，并优先注册 Media Foundation 解码器。支持其 DXVA 能力检查通过的 H.264 / HEVC / VP9 / AV1 配置；不支持的码流自动走内置软件解码器，硬件会话失败时 `HybridDecoder` 用 GOP 样本历史回放到软件解码。非 Windows 平台 `rv_platform::register()` 报告无硬件后端，仍使用软件解码。

```sh
cargo run --offline -p rv-platform --example probe
```

## Rust SDK

`rv-sdk` 是宿主程序（编辑器、播放器、转码服务）的统一入口。

### 播放

```rust,no_run
use rv_sdk::{Sdk, SessionState, Tick};

fn main() -> rv_sdk::Result<()> {
    let sdk = Sdk::new();
    let media = sdk.open_path("sample-av.mp4")?;
    let mut playback = sdk.create_playback(&media);
    let _ = playback.enable_default_audio(); // 可选；无设备时回退墙钟
    playback.play_from(Tick::ZERO, 1.0)?;

    loop {
        let update = playback.tick()?;
        if let Some(frame) = update.frame {
            // 上传到宿主自己的 GPU 表面或渲染器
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

`SdkConfig` 设置每个会话的预取线程数、解码帧缓存上限与无随机访问读取器时可整体读入内存的文件上限。`close()` 立即取消工作适合响应式 UI，`close_and_wait()` 还会等待解码线程退出；播放会话支持线性音量 `set_audio_volume`（0.0 静音，1.0 满音量），音频设备后 attaching 也会保留该增益。

### 导出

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

`ExportProgress` 提供 `fraction()`、`eta()`、`status()` 与 `cancel()`，便于 UI 展示进度或中止任务。`Exporter` 也支持逐批 `step()` 驱动。

## 架构与扩展点

- **解码与缓存**：`rv_media::MediaSource` 是帧/音频读取的唯一抽象；`rv_codecs` 负责容器打开器与解码器注册，`gop_stats()` 暴露 GOP 缓存统计。
- **播放调度**：`rv_playback::Player` 管理预取、锚点、时钟与音频设备生命周期；`Player::current_frame()` 返回当前精确帧或最近缓存帧。
- **音频输出**：`rv_audio::MediaAudio` 从 `MediaSource` 按设备采样率读取并做重采样与声道映射；`play_ahead` 在独立线程维护 0.2 秒环形缓冲，`CpalOut::played_frames` 作为主时钟，设备回调只拷贝采样并以静音计入 underrun。
- **渲染**：`rv_render` 提供确定性的纯 CPU 路径：`RgbaImage::from_frame` → `fit_rect` / `scale_bilinear` / `letterbox_compose_to` → `save_png`；`rv_gpu` 负责纹理上传与窗口呈现。
- **导出扩展**：实现 `rv_export::VideoEncoder` / `rv_export::AudioEncoder` 并调用 `register_encoder` / `register_audio_encoder` 可加入自定义编码器；对无内置编码器的格式（H.265、AV1）配合 `register_format_probe`，HDR 能力配合 `register_hdr_probe`，`rv_export::available` 会报告当前环境可用的格式。

## 已知边界

- 不含编辑器工程模型、多片段时间线合成、转场或调色；`rv-export` 导出单个 `MediaSource`（支持缩放、信箱、视频限幅），文字/图片叠加与响度归一化会明确返回 `Unsupported`，不会静默忽略。
- 无内置 H.265 / AV1 硬件编码器；需要宿主自行注册实现。
- `--view` 使用 `minifb` 创建窗口 + `wgpu` 呈现单帧，未实现 GPU 多图层合成。

## 开源协议

**本项目采用 MIT 许可 + 附加使用限制（MIT License with Additional Use Restriction）**，完整条款见 [`LICENSE`](LICENSE)。

除 MIT 许可本身赋予的权利外，增加以下限制：

> **禁止 Anthropic PBC、Claude（包括但不限于 Claude 模型、Claude Code、Claude Desktop 以及任何以 Claude 命名的产品、模型或服务），以及 Anthropic PBC 的母公司、子公司、关联企业、受共同控制的实体或其继受主体（统称「受限方」），以任何方式使用、复制、修改、合并、发布、分发、再许可、销售、用于训练或以其他方式利用本软件的原创部分及其任何衍生内容；亦不得通过代表其行事的第三方间接实施上述行为。本仓库整体不向受限方授予任何许可。**

说明：

1. 这是附加于 MIT 的使用领域限制（field-of-use restriction），因此**不等同于 OSI 认证的纯 MIT 许可**；除受限方外，其他人享有 MIT 许可赋予的全部权利（使用、复制、修改、合并、发布、分发、再许可、销售），需保留版权与许可声明，软件按「原样」提供、不附带任何担保。
2. 本仓库中包含的上游源码保留其原有的 **MIT OR Apache-2.0** 双许可，见 [`LICENSE-MIT`](LICENSE-MIT) 与 [`LICENSE-APACHE`](LICENSE-APACHE)；第三方依赖按其各自许可授权。附加限制不追溯撤销上游作者对其原创代码已作出的授权，但本仓库作为整体不向受限方提供许可。
3. 使用本项目即表示你已阅读并同意上述条款；如不接受，请勿使用或分发本仓库内容。
