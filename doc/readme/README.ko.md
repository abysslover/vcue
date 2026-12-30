# VCUE (`Video + CUE`)

[English](../../README.md) | [简体中文](README.zh-CN.md) | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | [Français](README.fr.md) | [Português](README.pt.md) | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | [Deutsch](README.de.md) | [日本語](README.ja.md) | [Tiếng Việt](README.vi.md) | **한국어**

**단일 실행 파일로 동작하는 100% Rust AI 영상 제작 워크벤치 (평상시 메모리 ~20 MiB, Electron/WebView 없음).**

챕터 기획, 다각도 캐릭터 시트 잠금, 3D 카메라 블로킹 검증, 초기 영상 생성과 결함 구간 프레임 단위 검수 및 복구를 거쳐 확정된 최종 영상에 음성과 BGM을 맞춰 넣고 BT.709 마스터와 자막까지 내보내는 빠른 네이티브 데스크톱 앱 및 CLI입니다. **한국어**와 **영어** UI를 기본 내장합니다(`--lang ko|en`).

![VCUE 전체 화면](../assets/vcue-demo.gif)

*데모 재생 영상은 LTX-2.5로 생성한 100% 합성 샘플 푸티지를 사용합니다.*

## 하나의 타임라인에서 감상과 검수

동기화된 **음성(Voice)**과 **음악(Music)** 파형, 클릭으로 바로 이동하는 챕터 대본, 재생 속도 조절(`1x`–`1/8x`), 프레임 단위 이동, 샷/프레임 문맥이 자동 첨부되는 디렉터 코멘트를 한 화면에서 다룹니다.

![음성과 음악 파형이 동기화된 감상 탭](../assets/vcue-watch.png)

## 3D 공간 블로킹 및 실시간 제약 검증

GPU 자원을 쓰기 전에 탑다운 3D 무대에서 인물, 소품, 카메라 배치를 먼저 확정합니다. 지면 접지, 카메라 간섭, 180도 시선 축, 화면 내 시선 배치를 실시간 검증하고, 카메라 각도에 맞는 4면 캐릭터 시트를 자동 매핑하며, 필요 시 외부 **Blender** 패스(뷰포트/깊이/포즈) 렌더링까지 연계합니다.

![3D 공간 블로킹과 실시간 공간 제약 게이트](../assets/vcue-blocking.png)

## 대사 오디오, BGM 더킹 및 최종 믹싱

음성과 BGM 소스를 미리 준비해 두고, 기획 → 초기 영상 생성 → 검수 및 수정 반복을 거쳐 확정된 최종 영상 타이밍에 맞춰 오디오를 정렬하고 믹싱합니다. 대사 WAV 파일 자동 사전 검수, 라인별 파형과 음량(LUFS) 표시, 구간별 BGM 더킹과 무음(Silence Gap) 관리, 결정론적 UTF-8 `.srt` 자막 내보내기를 지원합니다.

![대사 파형과 BGM 구간이 표시된 오디오 탭](../assets/vcue-audio.png)

## 4단계 프레임 앵커 복구

몇 프레임만 흔들렸다고 샷 전체를 처음부터 다시 생성할 필요가 없습니다. 결함 구간(`M`)을 표시하고 깨끗한 전후 기준 프레임을 지정해 손상된 브리지 구간만 다시 생성한 뒤, 앞뒤 이음매를 나란히 비교해 비파괴적으로 채택합니다(전체 실행 취소/다시 실행 지원).

![샷 버전 관리와 4단계 프레임 앵커 복구 화면](../assets/vcue-video.png)

## 빠른 시작

```sh
vcue                                # 네이티브 데스크톱 워크벤치 열기 (백그라운드)
vcue --lang ko                      # UI 언어 지정 실행 (ko | en)
vcue --root /path/to/project        # 기존 워크스페이스 열기
vcue init-sample --out ./demo       # 독립 샘플 워크스페이스 생성
vcue status --root ./demo           # 챕터 진행률 및 메모리 사용량 확인
vcue v4-export --root ./demo        # 채택된 테이크 + 믹스 오디오를 MP4로 내보내기
vcue export-subtitles --root ./demo # 결정론적 UTF-8 .srt 자막 내보내기
vcue --help                         # 전체 CLI 명령 보기
```

## 아키텍처

- **100% Rust 코어:** 직접 그린 소프트웨어 네이티브 UI(`winit` + `softbuffer` + `cosmic-text`) 단일 실행 파일과 엄격한 `<= 100 MiB` 메모리 상한.
- **모듈형 워크스페이스:** `components/`와 `src/` 아래 계약 기반으로 분리된 크레이트 구조.
- **깨끗한 외부 경계:** 무거운 미디어 및 GPU 도구(ComfyUI HTTP 서버, Blender, `ffmpeg`)는 코어 `vcue` 프로세스 바깥에서만 실행됩니다.

## 소스에서 빌드 및 검증

사전 준비: **Rust** 툴체인 및 `PATH`의 `ffmpeg`(미디어 재생, 오디오 믹싱, MP4 내보내기용).

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## 후원 및 라이선스

- **후원:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **라이선스:** [MIT](../../LICENSE)
