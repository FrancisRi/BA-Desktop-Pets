# 开发说明

## 构建

从 `BA-Desktop-Pets/` 运行构建命令。构建只读取项目目录内的文件和声明的 Rust、NuGet 依赖。离线工具链可由环境变量 `PATH`、`CARGO_HOME` 和 `NUGET_PACKAGES` 指定。

在 Windows x64 上使用 Rust 1.88 或更新版、对应的 Windows 链接器和资源编译器，以及 .NET 8 SDK。MSVC 工具链请从 Developer PowerShell 运行。GNU 工具链需要可执行的 windres。Cargo 和 NuGet 依赖由 Cargo.lock 和 WinUI 项目文件固定。

```powershell
./build.ps1 -Test
& './build-rust-pet/product/BA Desktop Pets.exe' --settings
```

本地依赖已缓存时加 `-Offline`。使用 `-ExistingWinUiDirectory` 可复用已发布的 WinUI 文件。独立渲染检查可以使用 `-NativeOnly` 构建，再通过 `--snapshot` 输出透明 PNG。

## 主程序

图解见 [当前架构与角色行为图](../../design/diagrams/README.md)。

| 路径 | 功能 |
| --- | --- |
| `rust/pet-core/src/animation.rs`、`model.rs` | GLB 骨骼、形变、部件显隐和动画采样 |
| `rust/pet-core/src/playback.rs`、`motion.rs`、`desktop_route.rs` | 三种动作模式、交互、跟随、跨屏寻路、跳跃和避让 |
| `rust/pet-core/src/gpu.rs`、`gpu/`、`paint.rs` | WGL、OpenGL 离屏渲染、采样、描边和软件光栅回退 |
| `rust/pet-core/src/desktop/` | Win32 桌宠和托盘、WinUI 消息、模型资料、诊断和 Agent 接入 |
| `rust/pet-core/src/bin/ba-desktop-pets-launcher.rs` | 单文件离线校验、解压和启动 |
| `winui/` | 设置窗口、模型管理、快捷菜单和托盘菜单 |

## v1.1.17 动画逻辑

| 环节 | v1.1.17 行为及 Rust 对应实现 |
| --- | --- |
| 片段选择 | `gltf_model.cpp` 先识别动作家族和编号，再匹配用途。同分片段只有在关键帧等价时才接受。Rust 对应 `playback/catalogue.rs`。 |
| 关键帧 | 每次从模型初始姿态采样，GLB 的 STEP、LINEAR 和 CUBICSPLINE 按各自的插值规则执行，同一时间的重复关键帧取最后一帧。循环按片段时长取余。咖啡厅待机速度为 0.75×，其余默认 1×。 |
| 动作切换 | 冻结上一帧实际采样的姿态，即使它仍处于另一段混合中。目标片段从起点、跳跃偏移或技能保存的进度播放。首帧计入帧间隔，混合时长取 180 ms 与目标动作时长的 35% 中较小值。骨骼旋转用球面插值，位移、缩放和 Morph 权重用平滑曲线混合。 |
| 显隐 | 片段标记的显示、隐藏从目标片段首帧生效。用极小缩放切换显隐的骨骼直接使用目标姿势。拖放结束时，Rust 在首帧切换以二值 STEP 关键帧控制的网格收缩，避免 Ibuki 的替换脸从一点逐渐展开。祖先和子骨骼存在互相补偿的大幅缩放时，整段直接切换。 |
| 状态 | 咖啡厅和编队均优先处理提起。战斗翻越落地可直接衔接奔跑，刹停时切到对应姿态的 `Move_End`。攻击经过起手、开火、等待和收枪，换弹在收枪后执行。自动技能返回被打断的片段和原播放进度。 |
| 画面提交 | v1.1.17 用 125 Hz 更新动作状态，目标呈现频率为 60 Hz。采样时向前推进到呈现时刻，上限 32 ms。OpenGL 每帧按同一姿态进行描边、实体和透明网格绘制，解析到透明位图后提交桌面窗口。Rust 对应 `model.rs`、`desktop/frame.rs` 和 `gpu.rs`。 |

## 回归检查

```powershell
./build.ps1 -Test -Offline
python ./rust/pet-core/tests/windows_smoke.py './build-rust-pet/product/BA Desktop Pets.exe'
./package.ps1 -Offline -SkipBuild
python ./rust/pet-core/tests/windows_smoke.py ./build-rust-pet/packages/BA-Desktop-Pets-2.0.1/BA-Desktop-Pets-2.0.1-x64.exe
python ./rust/pet-core/tests/windows_motion.py './build-rust-pet/product/BA Desktop Pets.exe'
python ./rust/pet-core/tests/windows_menu.py './build-rust-pet/product/BA Desktop Pets.exe'
```

桌面回归需要交互式 Windows 会话和可用的 UI Automation。它在独立目录中创建资料、测试模型及 Agent 配置。设置 `BA_DESKTOP_PETS_IMPORT_CHECK_DIR` 可把额外 GLB 加入动画采样及透明帧检查。单文件回归同时校验清单中的每个解压文件。

菜单层级回归分别使用一个和两个角色，检查普通窗口激活、菜单反复打开和从设置返回后的实际窗口顺序。实际重启后还需用浏览器或资源管理器覆盖角色区域，确认桌宠保持置顶。散步回位回归检查落点保持不动、每步转向幅度受限、转身期间使用行走动画，最终朝向为正面。

置顶检查不能只依赖 `WS_EX_TOPMOST`：回归会重现标志仍在、实际顺序却落到普通窗口后的状态，验证角色能恢复层级且不抢焦点。运行时只在实际被普通前台窗口压住或角色深度顺序变化时调整层级，菜单打开时保持菜单优先。

可将 `BA_DESKTOP_PETS_LEGACY_ANIMATION_DIR` 指向以模型分目录存放的 v1.1.17 资料。测试会读取各目录下的 `behavior/*.animations.json`，用原 GLB 逐个核对咖啡厅、编队、战斗和手动技能的选片结果。

```powershell
& './build-rust-pet/product/BA Desktop Pets.exe' --mode formation --clip Formation_Idle --sample 0.2 --snapshot ./build-rust-pet/formation.png
```

`--mode`、`--clip`、`--sample`、`--duration` 可用于独立预览。使用 `--serial-cpu` 可直接检查软件渲染。正常运行时指定 `--diagnostics` 可在资料目录下获取本地性能日志和挂起转储。日志每三秒分别统计角色窗口实际完成的平均帧率和最低帧率。

每轮角色、气泡和提示窗口更新后，在 `desktop/mod.rs` 统一调用 `platform::finish_frame()`，由 `DwmFlush` 等待本进程已排队的画面更新呈现。多模型共用一次同步，避免逐窗口等待。

翻窗显示回归需在实际桌面启用战斗模式和位置跟随，并确认角色确实播放 `Move_Jump`。分别在刚启动时、反复打开并关闭角色快捷菜单后，以及从完整设置返回后，连续跨越窗口左右边缘、斜向翻越和落地衔接，检查整只角色没有短暂消失。菜单层级测试和独立 PNG 或透明像素检查不能代替这项实际显示验证。

咖啡厅从资料目录的 `behavior/*.bt.xml` 读取模型的待机、提起、点击动作和移动选项。应用会检查文件变化，校验失败时保留上一份有效配置并写入对应的 `.error.txt`。

## 本地打包

`./package.ps1` 向 `build-rust-pet/packages/` 写入按版本分目录的 EXE、ZIP 和 SHA-256 文件。`-OutputDirectory` 可指定独立输出目录。版本取自 `rust/pet-core/Cargo.toml`。单 EXE 采用 LZX CAB，便携包保留 WinUI、默认模型及适用的依赖许可证。

设置窗口显示构建时的短 Git 提交号。若工作区有本地修改，设置窗口会标注「本地修改」，发行清单也会记录这一状态。`-SkipBuild` 从已构建的核心和启动器读取提交号，首次使用新版打包脚本时需先重新构建一次。
