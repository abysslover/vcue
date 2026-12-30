# VCUE (`Video + CUE`)

[English](../../README.md) | **简体中文** | [हिन्दी](README.hi.md) | [Español](README.es.md) | [العربية](README.ar.md) | [Français](README.fr.md) | [Português](README.pt.md) | [Bahasa Indonesia](README.id.md) | [Русский](README.ru.md) | [Deutsch](README.de.md) | [日本語](README.ja.md) | [Tiếng Việt](README.vi.md) | [한국어](README.ko.md)

**单二进制、100% Rust 编写的 AI 视频制作工作台（典型内存约 20 MiB，无 Electron、无 WebView）。**

在一个轻快原生桌面应用与可脚本化 CLI 中完成章节规划、多视图角色参考图锁定、3D 空间机位调度验证、初始视频生成与反复审修/帧锚点修复，再将人声与 BGM 贴合到定稿画面并导出 BT.709 成品与字幕。内置**英文**与**韩文**界面（`--lang en|ko`）。

![VCUE 总览](../assets/vcue-demo.gif)

*演示播放使用由 LTX-2.5 生成的 100% 合成示例素材。*

## 在同一时间线上预览与审片

在同步的 **Voice（人声）** 与 **Music（配乐）** 波形上审看整章内容，支持点击台词跳转、变速播放（`1x`–`1/8x`）、逐帧步进与自动关联上下文的导演批注。

![同步波形与脚本的 Watch 标签页](../assets/vcue-watch.png)

## 3D 空间调度与实时约束校验

在消耗 GPU 前，先于俯视 3D 舞台验证角色、道具与机位布局：实时检查接地、机位间距、180 度轴线与视线构图，自动按机位角度匹配四视图角色参考，并可按需调用外部 **Blender** 渲染深度与姿态通道。

![3D 空间调度与实时约束检查](../assets/vcue-blocking.png)

## 对白音频、BGM 闪避与最终混音

预先准备好人声与 BGM 素材，在完成规划 → 初始视频生成 → 反复审看与修复后，按最终定稿画面的节奏对齐并混入音频：自动筛查对话 WAV、展示逐句波形与响度、管理多段 BGM 闪避与静默间隙，并导出确定性的 UTF-8 `.srt` 字幕。

![展示台词波形与 BGM 区域的 Audio 标签页](../assets/vcue-audio.png)

## 四步帧锚点局部修复

不必因几帧瑕疵重绘整段镜头：标记缺陷区间（`M`），选定前后干净锚点帧，仅重绘受损过渡段并对比前后接缝，无损采纳最佳版本（支持完整撤销/重做）。

![镜头版本与四步帧锚点修复界面](../assets/vcue-video.png)

## 快速开始

```sh
vcue                                # 打开原生桌面工作台
vcue --lang en                      # 指定界面语言 (en | ko)
vcue --root /path/to/project        # 打开已有工作区
vcue init-sample --out ./demo       # 创建独立示例工作区
vcue status --root ./demo           # 查看进度与内存占用
vcue v4-export --root ./demo        # 导出所选镜头与混音 MP4
vcue export-subtitles --root ./demo # 导出确定性 UTF-8 .srt 字幕
vcue --help                         # 查看所有 CLI 命令
```

## 从源码构建

需要 **Rust** 工具链和位于 `PATH` 的 `ffmpeg`。

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## 赞助与许可

- **赞助:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **许可证:** [MIT](../../LICENSE)
