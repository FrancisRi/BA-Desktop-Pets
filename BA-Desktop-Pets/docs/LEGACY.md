# 版本关系与升级

BA Desktop Pets 从 2.0.0 起作为 BA Cafe Pets 1.x 的新一代实现维护。新版使用 Rust 桌宠核心和 WinUI 3 界面，主程序为 `BA Desktop Pets.exe`。

## 仓库与发行

- 主分支维护 `BA-Desktop-Pets/` 中的新版源码。
- `v1.1.17` 标签和 `legacy/1.x` 分支保留旧架构基线，旧版本停止常规功能开发。
- 保留 `v1.1.14` 至 `v1.1.17` 的旧版发行及其安装包、校验文件；`v1.1.14` 之前的 GitHub Release 已移除，Git 标签和提交历史仍保留。旧版许可声明以各自标签和发行包为准。
- 新版使用 `v2.0.0` 及后续版本标签，每个发行包对应同版本源码。
- 原 ba-cafe-lite 的来源与历史贡献继续保留在 Git 历史和致谢中。

## 从旧版迁移

1. 正常退出旧程序，并备份 `data/` 和模型库。
2. 便携版可将新包解压到原目录，保留 `data/` 和 `model/`，运行 `BA Desktop Pets.exe`。默认模型库随便携目录一起移动时，角色记录会跟随模型。使用自选模型库时请保留该目录。也可指定原资料目录：

   ```powershell
   & '.\BA Desktop Pets.exe' --data-dir 'D:\Pets\data'
   ```

3. 单文件版默认使用 `%LOCALAPPDATA%\BA-Desktop-Pets\`。首次启动会将旧 `%LOCALAPPDATA%\ba_cafe_lite_native\data\` 复制到新目录，保留旧资料和模型库位置。已有新版资料时保留新版资料。新缓存独立保存于 `app/`。
4. 在新版设置中重新启用开机启动，清理旧版启动项；在「Agent 消息」重新连接所用预设，将旧命令替换为新程序路径。

旧格式的 `settings.ini`、`model-library.json` 和角色记录沿用既有迁移流程。模型、位置、缩放和支持的设置会恢复到新版；首次转换角色记录会创建备份。第三方角色与模型的权利仍归相应权利人。

## 新版名称与开发接口

| 项目 | 2.0.0 名称 |
| --- | --- |
| 产品名称 | BA Desktop Pets |
| 主程序 | `BA Desktop Pets.exe` |
| 设置程序 | `BaDesktopPets.Settings.exe` |
| Rust 包 | `ba-desktop-pets-core` |
| 源码目录 | `BA-Desktop-Pets/` |
| 单文件主目录 | `%LOCALAPPDATA%\BA-Desktop-Pets\` |
| 主目录覆盖 | `BA_DESKTOP_PETS_HOME` |
| 资料目录覆盖 | `BA_DESKTOP_PETS_DATA_DIR` |
| 模型与持久文件主目录覆盖 | `BA_DESKTOP_PETS_PROGRAM_DIR` |
| 启动器路径 | `BA_DESKTOP_PETS_LAUNCHER_PATH` |

旧名称在新版中用于识别历史资料、启动项和受管理的 Agent Hook，不作为新的默认产品标识。
