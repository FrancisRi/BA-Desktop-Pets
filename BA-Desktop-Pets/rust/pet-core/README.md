# BA Desktop Pets 2.0.0

Windows x64 桌宠。完整解压便携包后运行 `BA Desktop Pets.exe`，或直接双击单文件发行包。设置和快捷菜单使用随包附带的 WinUI 3 界面。

首次运行显示 Reisa，升级时恢复已有模型和显示状态。

## 日常操作

- 左键拖动角色，右键或中键拖动旋转，滚轮缩放。
- 双击播放 Exs，三连击切换咖啡厅、战斗或列队。可选动作取决于 GLB。
- 右键角色打开快捷菜单，双击模型名显示或隐藏该角色。托盘图标也可打开设置。
- 到「模型管理」导入、勾选、重命名、定位或删除模型。最多同时显示五个角色。
- 到「移动」调整位置跟随、散步和视线追踪。
- 到「Agent 消息」连接 Codex、Claude Code 或 Cursor，也可复制通用 UTF-8 JSON 命令。

## 数据与升级

便携版资料位于程序同目录的 `data/`，单文件版使用 `%LOCALAPPDATA%/BA-Desktop-Pets/data/`。首次升级会复制旧版 AppData 资料，保留原目录及模型库位置，不覆盖已有新版资料。升级前退出旧版本并备份资料和模型目录。首次转换旧格式角色记录时创建 `characters.before-rust-*.json` 备份。

可用 `--data-dir` 指定独立资料目录。传入 `--diagnostics` 时，运行日志与挂起诊断保存于资料目录的 `logs/`。

便携包需保留 `winui/` 和 `model/`。 [许可证](../../LICENSE.md) · [模型和依赖声明](../../NOTICE.md) · [致谢](../../CREDITS.md)
