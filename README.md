# BA Desktop Pets

让《Blue Archive》的角色陪在你的桌面上。

BA Desktop Pets 是面向 Windows 的 3D 桌宠应用。角色可以在桌面散步、跟随鼠标、翻越窗口，响应点击与拖拽；也可以接收 Codex、Claude Code 和 Cursor 的消息，用气泡告诉你任务进展。

[下载最新版](https://github.com/FrancisRi/BA-Desktop-Pets/releases/latest) · [使用指南](BA-Desktop-Pets/README.md) · [更新记录](BA-Desktop-Pets/release/CHANGELOG.md) · [问题反馈](https://github.com/FrancisRi/BA-Desktop-Pets/issues)

## 开始使用

支持 **Windows 10 1809 及以上版本、Windows 11，x64**。发行包包含所需的 .NET 和 WinUI 运行时。

在 [Releases](https://github.com/FrancisRi/BA-Desktop-Pets/releases/latest) 中选择一种下载方式：

| 文件 | 使用方式 |
| --- | --- |
| `BA-Desktop-Pets-<版本>-x64.exe` | 单文件版，双击运行，首次启动自动释放资源 |
| `BA-Desktop-Pets-<版本>-portable-x64.zip` | 便携版，完整解压后运行 `BA Desktop Pets.exe` |
| 对应的 `.sha256` | 校验下载文件的完整性 |

首次运行会显示默认角色 Reisa。右键点击角色打开快捷菜单，选择“打开设置”即可管理模型、调整动作和画面。程序也会在任务栏通知区域显示图标，单击图标可打开设置。

## 桌面上的角色

- **三种动作模式**：咖啡厅模式适合日常陪伴；战斗模式提供攻击、换弹与移动动作；列队模式展示角色的编队待机姿态。可用动作取决于模型。
- **桌面互动**：提起、放下、缩放、旋转、双击释放技能，还可以开启散步、位置跟随和视线追踪。支持翻越窗口、避让和跨屏移动。
- **观赏模式**：暂停自主移动和追踪，自由旋转、翻转角色，查看模型与动画。
- **多角色陪伴**：最多同时显示 5 个角色，分别保存模式、大小和显示状态。
- **GLB 模型库**：批量导入、重命名、显示或隐藏角色，选择模型保存位置，直接从设置中管理本地文件。
- **画面设置**：省电、均衡、清晰三档画质，支持超采样、MSAA、描边和线条粗细调节。
- **Agent 消息气泡**：连接 Codex、Claude Code、Cursor，或使用通用命令接入其他工具，在角色上方显示任务消息。
- **日常常驻**：托盘操作、可选开机启动、自动保存设置，以及适配深浅主题和 DPI 缩放的 WinUI 3 界面。

## 常用操作

| 操作 | 效果 |
| --- | --- |
| 左键拖拽 | 提起并移动角色 |
| 右键点击 | 打开快捷菜单 |
| 鼠标滚轮 | 缩放角色 |
| 右键拖拽／中键拖拽 | 旋转角色 |
| 双击角色 | 播放模型的 Exs 技能动画 |
| 1.2 秒内原处三连击 | 循环切换咖啡厅、战斗、列队模式 |
| 单击托盘图标 | 打开设置 |

三连击会跳过模型不支持的模式；观赏模式中暂停三连击切换。更多操作见 [使用指南](BA-Desktop-Pets/README.md#日常操作)。

## 接收 Agent 消息

打开设置中的 **Agent 消息**，选择“连接 Codex”“连接 Claude Code”或“连接 Cursor”，再用“发送测试消息”检查气泡。Codex 连接后，需要在 Codex 的设置中审核并信任生成的 Hook。

展开 **提示词提交行为**，可同时开启自定义气泡、切换角色模式和播放一次动画。全部取消后仍会显示进度和结果。

气泡使用角色显示名作为标题，可调整底色不透明度、背景模糊和空闲停留时间。接入其他工具时，可在此页面复制通用通知命令。

## 模型与资料

导入支持的 **GLB 2.0** 模型即可使用，动作由模型内的动画决定。模型应内嵌缓冲区及 PNG/JPEG 贴图；目前不支持 Draco、Meshopt 和 KTX2 解码。

| 运行方式 | 默认资料位置 |
| --- | --- |
| 便携版 | 解压目录中的 `data/` |
| 单文件版 | `%LOCALAPPDATA%\BA-Desktop-Pets\data\` |

模型库位置可在“模型管理”中查看和更改。备份时请同时保存资料目录和模型库；便携版更新时先退出程序，并保留 `data/` 和 `model/`。

## 从源码构建

桌宠核心与单文件启动器使用 **Rust**，通过 **OpenGL** 渲染角色；设置窗口和菜单使用 **WinUI 3**。硬件渲染需要 OpenGL 3.3，不可用时使用软件光栅化。

开发环境需要 Rust 1.88 或更新版本、Windows 链接器和资源编译器，以及 .NET 8 SDK。使用 MSVC 时，请从 Developer PowerShell 运行以下命令：

```powershell
git clone https://github.com/FrancisRi/BA-Desktop-Pets.git
cd BA-Desktop-Pets/BA-Desktop-Pets
./build.ps1 -Test
& './build-rust-pet/product/BA Desktop Pets.exe' --settings
```

生成单文件 EXE、便携 ZIP 和校验文件：

```powershell
./package.ps1 -SkipBuild
```

构建产物位于 `BA-Desktop-Pets/build-rust-pet/`。依赖已缓存时可添加 `-Offline`；环境配置、桌面回归与诊断命令见 [开发说明](BA-Desktop-Pets/docs/DEVELOPMENT.md)。

## 参与项目

遇到问题或有功能建议，欢迎提交 [Issue](https://github.com/FrancisRi/BA-Desktop-Pets/issues)。反馈时请附上程序版本、Windows 版本、模型名称和复现步骤。参与开发请阅读 [贡献指南](BA-Desktop-Pets/CONTRIBUTING.md)。

## 许可与致谢

应用源码采用 **GPL-3.0-only**，详见 [许可证](LICENSE.md) 与 [许可范围](BA-Desktop-Pets/docs/LICENSE-SCOPE.md)。角色、模型、贴图、动画及第三方依赖分别适用其自身的权利与许可声明。

[模型与依赖声明](BA-Desktop-Pets/NOTICE.md) · [项目致谢](BA-Desktop-Pets/CREDITS.md)
