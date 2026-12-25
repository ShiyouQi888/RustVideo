# RustVideo

[English](README.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md) | 한국어

RustVideo는 **독립적이고 자체 완결된 Rust 비디오 코어 라이브러리**입니다. 비디오 디코딩과 재생을 내장하고 **비디오 인코딩, 오디오 인코딩, 오디오/비디오 컨테이너 멀티플렉싱 및 내보내기**를 통합했습니다. 편집기 프로젝트 모델, 타임라인 합성, UI 프레임워크가 없으므로 SDK로 모든 호스트 애플리케이션에 직접 내장하거나, CLI로 프로브·재생·스냅샷·트랜스코딩/내보내기를 수행할 수 있습니다.

- **디코딩**: MP4/MOV, MKV/WebM, AVI, MPEG-TS/PS, MXF, Ogg, Y4M, 정적 이미지 시퀀스, WAV/AIFF/FLAC/MP3/AAC
- **코덱**: H.264, HEVC, VP9, AV1, VP8, MPEG-2, ProRes, DNxHD/DNxHR, APV, Motion-JPEG; AAC, AC-3, Opus, FLAC, MP3, PCM
- **재생**: GOP 인식 랜덤 액세스 및 프리페치 스케줄링, 오디오 클럭 기반 재생 위치, 장치 손실/정체 폴백, Windows Media Foundation / DXVA 하드웨어 디코딩 및 소프트웨어 폴백
- **내보내기**: H.264 / ProRes / DNxHR / APV / MJPEG 비디오 인코더, AAC / FLAC / MP3 / PCM 오디오 인코더, MP4 / MOV / MXF / WAV / AIFF / M4A / ADTS / GIF / 이미지 시퀀스 멀티플렉싱, 병렬 디코딩과 인코딩 겹침, 진행률/취소, H.264 2-pass VBR

## 크레이트 구조

| 크레이트 | 역할 |
|----------|------|
| `crates/codecs` | 컨테이너 및 코덱 허브: 오프너, 디코더 레지스트리, GOP 인식 탐색, 하드웨어 디코딩 하이브리드, 오디오 디코딩 |
| `crates/media` | `MediaSource` / `FrameRequest` 추상화, 프레임 캐시, 생성기, 정적 이미지 및 WAV 읽기 |
| `crates/frame` | `VideoFrame` / `AudioBuffer` 픽셀·샘플 컨테이너 및 명시적 색상 메타데이터 |
| `crates/color` | 색 공간, 전달 함수, HDR 메타데이터, LUT 및 변환 |
| `crates/time` | `craft_timeline::time` 재내보내기: 정밀 정수 tick(`254_016_000_000`/s) |
| `crates/bitstream` | 비트 읽기/쓰기 프리미티브 |
| `crates/isobmff` | ISO BMFF(MP4) / QuickTime(MOV) 역멀티플렉싱 및 멀티플렉싱 |
| `crates/matroska` | Matroska(MKV) / WebM 역멀티플렉싱 및 멀티플렉싱 |
| `crates/dng` | DNG / CinemaDNG 카메라 RAW 디코더 |
| `crates/playback` | 헤드리스 재생 엔진: 우선순위 프리페치, 오디오 클럭 재생 위치, 롤링 앵커 및 폴백 |
| `crates/render` | CPU 렌더링: RGBA8 변환, 쌍선형 스케일링, 레터박스, minifb 창, PNG 스냅샷 |
| `crates/gpu` | wgpu 프레젠터: RGBA 텍스처 업로드, WGSL 샘플링 셰이더, 네이티브 창 출력 |
| `crates/audio` | cpal 오디오 출력, `played_frames` 마스터 클럭, 선행 링 믹서 스레드, `MediaAudio` |
| `crates/platform` | OS 하드웨어 디코딩: Windows Media Foundation MFT + D3D11/DXVA, 실패 시 자동 소프트웨어 폴백 |
| `crates/export` | 비디오/오디오 인코딩 및 멀티플렉싱: 병렬 디코딩 → 인코딩 → 인터리빙 출력, 진행률, ETA, 취소, 프리셋, 인코더 레지스트리 |
| `crates/sdk` | 통합 호스트 API: 플랫폼 초기화, 미디어 열기, 재생 제어, 내보내기, 세션 수명 주기 |
| `crates/testkit` | 테스트 픽스처(개발 전용) |

H.264 / HEVC / VP9 / AV1 / ProRes / DNxHR / APV / AAC / FLAC / MP3 등의 코덱 구현과 MP4 / MKV / AVI / MPEG-TS / MXF / Ogg 등의 컨테이너는 [`storytold/craft-libs`](https://github.com/storytold/craft-libs) 고정 리비전 `33be356`에서 비롯되므로 `CodecParams`, `ByteSource` 같은 공유 타입이 전체에서 일관됩니다.

## 빌드 및 테스트

Rust 1.95+(edition 2024)가 필요합니다. 로컬 오프라인 의존성 캐시가 있으면 오프라인으로 빌드할 수 있고, 새로 체크아웃한 경우 Cargo registry / git 접근이 필요합니다.

```sh
cargo build --workspace --offline          # 모든 크레이트 빌드
cargo test --workspace --offline -- --test-threads=1   # 전체 테스트 실행
cargo run -q -p rustvideo-demo --offline -- <media-file> [seconds-to-decode]
```

> **테스트 참고**: `--test-threads=1`을 사용하십시오. 상위 테스트 스위트의 알려진 문제로 `rv-matroska` oracle 테스트가 공유 디렉터리에 픽스처를 생성하므로 병렬 실행 시 경합이 발생합니다(`cues_at_front`, `vorbis_lacing_preserves_pts_with_mismatched_duration`). 해당 테스트는 `PATH`에 `ffmpeg`/`ffprobe`가 필요하며 없으면 자동으로 건너뜁니다. Windows에서는 첫 Media Foundation 초기화가 느리므로 SDK 수명 주기 테스트에 10초 콜드 스타트 대기 시간을 두었습니다.

## CLI 데모

`rustvideo-demo`는 파일에서 화면 표시, 다시 인코딩 내보내기까지 전체 경로를 다룹니다.

### 1. 프로브 / 랜덤 액세스 / 순차 디코딩 (기본 모드)

```sh
cargo run -q -p rustvideo-demo --offline -- sample-av.mp4 1.0
```

`MediaInfo`를 출력하고 0/25/50/75% 지점에서 GOP 인식 탐색을 수행한 뒤, 여러 프레임을 순차 디코딩하여 캐시 적중과 디코딩 속도를 집계합니다.테스트 미디어가 없다면 다음 명령으로 Y4M을 생성할 수 있습니다.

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

### 2. 헤드리스 재생 (모의 클럭 / 실제 오디오 장치)

```sh
cargo run -q -p rustvideo-demo --offline -- --play sample.mp4 2
cargo run -q -p rustvideo-demo --offline -- --play --audio sample-av.mp4 2
```

preroll → 프리페치 → 오디오/실시간 클럭 재생 위치 → 정지의 전체 수명 주기를 시연하고 프레임 해시와 스케줄링 통계를 출력합니다. `--audio`는 기본 출력 장치를 사용하며 장치가 실제로 재생한 샘플 수를 마스터 클럭으로 삼습니다. 오디오 트랙이나 장치가 없으면 실시간 클럭으로 폴백합니다.

오디오와 비디오가 모두 포함된 테스트 미디어 생성:

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=320x240:rate=30:duration=4" \
            -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4" \
            -c:v libx264 -preset medium -g 60 -keyint_min 60 -bf 2 -pix_fmt yuv420p \
            -c:a aac -b:a 128k -shortest -movflags +faststart sample-av.mp4
```

### 3. 창 재생 및 단일 프레임 스냅샷

```sh
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4            # 대화형 재생
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4 2         # 2초 후 자동 종료
cargo run -q -p rustvideo-demo --offline -- --snapshot sample.mp4 snap.png 0.5
```

`--view`는 wgpu로 텍스처를 업로드해 표시합니다. Esc로 종료, Space로 일시정지/재개, 좌우 방향키로 ±1s 탐색, R로 다시 재생. 창은 크기 조절이 가능하며 비율을 유지하는 레터박스를 적용합니다. `--snapshot`은 창을 열지 않고 PNG 한 장을 저장합니다.

### 4. 인코딩 및 오디오/비디오 컨테이너 내보내기

```sh
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mp4 --crf 20
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mov --format prores
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.wav --duration 2
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.gif --width 160 --height 120
```

| 옵션 | 설명 |
|------|------|
| `--format <name>` | `h264`, `prores`, `dnxhr`, `apv`, `mjpeg`, `wav`, `aiff`, `aac`, `mp3`, `flac`, `gif`, `png`, `jpg`, `tiff`, `bmp`, `tga`, `dpx`, `exr`, `mxf-op1a`, `mxf-opatom`; 미지정 시 출력 확장자로부터 추론 |
| `--preset <name>` | 내장 내보내기 프리셋 사용 |
| `--width N` / `--height N` | 출력 크기(`scaling`에 따라 비율 유지 스케일/크롭/레터박스) |
| `--fps NUM/DEN` | 출력 프레임 레이트(예: `30000/1001`) |
| `--crf N` / `--bitrate KBPS` / `--quality 1..100` | 품질 및 비트레이트 제어 |
| `--start S` / `--duration S` | 내보내기 시간 범위(초) |
| `--audio-codec aac\|pcm\|flac\|mp3` / `--no-audio` | 오디오 코덱 지정 또는 무음 내보내기 |
| `--mov` / `--threads N` | MP4/MOV 멀티플렉서 전환, 작업 스레드 수 상한 |

내보내기는 프레임 배치를 병렬로 디코딩하는 동시에 호출 스레드에서 인코딩·믹싱·멀티플렉싱을 수행합니다. 오디오는 소스에서 출력 샘플 레이트로 읽어 대상 채널 구성으로 축소한 뒤 비디오와 고정 16프레임 단위로 인터리빙하므로, 출력 바이트는 머신 코어 수에 따라 달라지지 않습니다. 내장 인코더는 모두 소프트웨어 구현이며, 호스트가 하드웨어 인코더 팩토리를 등록하지 않는 한 `Report::encoder`는 `"software"`입니다.

### 5. 하드웨어 비디오 디코딩

시작 시 데모는 D3D11 비디오 장치를 프로브하고 Media Foundation 디코더를 우선 등록합니다. DXVA 기능 검사를 통과한 H.264 / HEVC / VP9 / AV1 구성을 지원하며, 지원하지 않는 스트림은 내장 소프트웨어 디코더로 넘어갑니다. 하드웨어 세션이 실패하면 `HybridDecoder`가 GOP 샘플 이력으로 소프트웨어 디코딩을 재생합니다. Windows가 아닌 플랫폼에서는 `rv_platform::register()`가 하드웨어 백엔드 없음을 보고하며 소프트웨어 디코딩을 사용합니다.

```sh
cargo run --offline -p rv-platform --example probe
```

## Rust SDK

`rv-sdk`는 호스트 애플리케이션(편집기, 플레이어, 트랜스코딩 서비스)을 위한 통합 진입점입니다.

### 재생

```rust,no_run
use rv_sdk::{Sdk, SessionState, Tick};

fn main() -> rv_sdk::Result<()> {
    let sdk = Sdk::new();
    let media = sdk.open_path("sample-av.mp4")?;
    let mut playback = sdk.create_playback(&media);
    let _ = playback.enable_default_audio(); // 선택 사항. 사용 불가 시 실시간 클럭으로 폴백
    playback.play_from(Tick::ZERO, 1.0)?;

    loop {
        let update = playback.tick()?;
        if let Some(frame) = update.frame {
            // 호스트 자체의 GPU 표면이나 렌더러로 업로드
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

`SdkConfig`는 세션별 프리페치 스레드 수, 디코딩된 프레임 캐시 상한, 랜덤 액세스 리더가 없을 때 전체 파일을 메모리로 읽어 들이는 크기 임계값을 설정합니다. UI 반응성을 위해 `close()`는 작업을 즉시 취소하고, `close_and_wait()`는 디코더 스레드 종료까지 대기합니다. 재생 세션은 선형 볼륨 `set_audio_volume`(0.0 무음, 1.0 최대)을 지원하며, 이후 오디오 장치가 연결되어도 게인이 유지됩니다.

### 내보내기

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

`ExportProgress`는 `fraction()`, `eta()`, `status()`, `cancel()`을 제공하여 UI 진행률 표시와 작업 중단에 활용할 수 있습니다. `Exporter`는 `step()`으로 단계별 구동도 지원합니다.

## 아키텍처 및 확장 지점

- **디코딩과 캐시**: `rv_media::MediaSource`가 프레임/오디오 읽기의 유일한 추상화이며, `rv_codecs`가 컨테이너 오프너와 디코더 등록을 담당합니다. `gop_stats()`로 GOP 캐시 통계를 확인할 수 있습니다.
- **재생 스케줄링**: `rv_playback::Player`가 프리페치, 앵커, 클럭, 오디오 장치 수명 주기를 관리합니다. `Player::current_frame()`은 현재 정확한 프레임 또는 가장 가까운 캐시 프레임을 반환합니다.
- **오디오 출력**: `rv_audio::MediaAudio`가 `MediaSource`에서 장치 샘플 레이트로 오디오를 읽어 리샘플링과 채널 매핑을 수행합니다. `play_ahead`는 별도 스레드에서 0.2초 링 버퍼를 유지하고 `CpalOut::played_frames`가 마스터 클럭이 됩니다. 장치 콜백은 샘플 복사만 하며 underrun은 무음으로 집계합니다.
- **렌더링**: `rv_render`는 결정론적 순수 CPU 경로를 제공합니다: `RgbaImage::from_frame` → `fit_rect` / `scale_bilinear` / `letterbox_compose_to` → `save_png`. `rv_gpu`는 텍스처 업로드와 창 출력을 담당합니다.
- **내보내기 확장**: `rv_export::VideoEncoder` / `rv_export::AudioEncoder`를 구현하고 `register_encoder` / `register_audio_encoder`를 호출해 사용자 정의 인코더를 추가할 수 있습니다. 내장 인코더가 없는 포맷(H.265, AV1)에는 `register_format_probe`, HDR 기능에는 `register_hdr_probe`를 함께 사용하며, `rv_export::available`이 현재 환경에서 사용 가능한 포맷을 보고합니다.

## 알려진 제약

- 편집기 프로젝트 모델, 여러 클립의 타임라인 합성, 전환, 색보정은 포함되지 않습니다. `rv-export`는 단일 `MediaSource`를 내보냅니다(스케일링, 레터박스, 비디오 레벨 제한 지원). 텍스트/이미지 오버레이와 라우드니스 정규화는 조용히 무시하지 않고 명시적으로 `Unsupported`를 반환합니다.
- H.265 / AV1 하드웨어 인코더는 내장되어 있지 않으며 호스트에서 구현을 등록해야 합니다.
- `--view`는 `minifb`로 창을 만들고 `wgpu`로 단일 프레임을 표시합니다. GPU 다중 레이어 합성은 구현되지 않았습니다.

## 라이선스

**이 프로젝트는 「MIT License with Additional Use Restriction」(추가 사용 제한이 붙은 MIT 라이선스)를 채택합니다**. 전체 조항은 [`LICENSE`](LICENSE)를 참조하십시오.

MIT 라이선스 자체가 부여하는 권한 외에 다음 제한이 추가됩니다.

> **제1부에서 부여된 권한에도 불구하고, Anthropic PBC, Claude(Claude 모델, Claude Code, Claude Desktop 및 Claude 브랜드의 모든 제품·모델·서비스 포함), 그리고 Anthropic PBC의 모회사·자회사·관계사·공동 통제 하의 법인 또는 승계 주체(총칭 「제한 대상자」)는 직접 또는 대리 제3자를 통해 본 소프트웨어, 그 원저작 부분 또는 이들의 파생물의 일부를 사용·복제·수정·병합·공개·배포·재라이선스·판매·학습 또는 그 밖의 방법으로 이용하는 것이 금지됩니다. 본 저장소 전체로서 제한 대상자에게 어떠한 라이선스나 허가도 부여되지 않습니다.**

참고:

1. 이는 MIT 라이선스에 추가된 사용 분야 제한(field-of-use restriction)이므로 **OSI 인증 순수 MIT 라이선스 자체는 아닙니다**. 제한 대상자 외의 모든 사람은 저작권 및 라이선스 고지를 유지하는 조건으로 MIT 라이선스가 부여하는 모든 권리(사용, 복제, 수정, 병합, 공개, 배포, 재라이선스, 판매)를 받습니다. 본 소프트웨어는 「있는 그대로」 제공되며 어떠한 보증도 없습니다.
2. 본 저장소에 포함된 상위 소스 파일은 기존 **MIT OR Apache-2.0** 이중 라이선스를 유지합니다. [`LICENSE-MIT`](LICENSE-MIT) 및 [`LICENSE-APACHE`](LICENSE-APACHE)를 참조하십시오. 서드파티 의존성은 각각의 라이선스를 따릅니다. 본 추가 제한은 상위 저자가 자체 원저작 코드에 대해 행한 허여를 소급하여 철회하지 않으나, 본 저장소 전체로서는 제한 대상자의 사용을 허가하지 않습니다.
3. 본 프로젝트를 사용하는 것은 위 조항을 읽고 동의한 것으로 간주됩니다. 동의하지 않을 경우 본 저장소의 내용을 사용하거나 배포하지 마십시오.
