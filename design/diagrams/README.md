# BA Desktop Pets 架构与角色行为图

这些图对应 BA Desktop Pets 2.0.0 的 Rust 核心、OpenGL 渲染和 WinUI 3 界面。每张图附有现行源码位置。

打开 [离线图册](index.html) 可切换图表、滚轮缩放、拖拽平移和导出 SVG。使用 draw.io 打开 [八页可编辑图稿](ba-desktop-pets.drawio)。每张图还提供 Mermaid 和 Graphviz 源文件。

| 图 | 内容 | 源文件 |
| --- | --- | --- |
| [01 代码框架](01-architecture.svg) | 启动器、桌面主线程、WinUI 子进程、角色帧线程和资料 | [Mermaid](01-architecture.mmd) · [Graphviz](01-architecture.dot) |
| [02 行为总览](02-behavior-overview.svg) | 三种模式、手动操作、位置跟随、视线和暂停 | [Mermaid](02-behavior-overview.mmd) · [Graphviz](02-behavior-overview.dot) |
| [03 咖啡厅配置](03-cafe-behavior-tree.svg) | 每角色 XML、模板分支、动作能力和校验回退 | [Mermaid](03-cafe-behavior-tree.mmd) · [Graphviz](03-cafe-behavior-tree.dot) |
| [04 战斗动作](04-battle-state-machine.svg) | 行走、翻越、攻击阶段、换弹、技能、胜利与退场 | [Mermaid](04-battle-state-machine.mmd) · [Graphviz](04-battle-state-machine.dot) |
| [05 战斗请求](05-battle-priority.svg) | 输入、动作打断、请求缓存和处理顺序 | [Mermaid](05-battle-priority.mmd) · [Graphviz](05-battle-priority.dot) |
| [06 公共移动](06-follow-and-placement.svg) | 位置跟随、散步、避让、翻越和屏幕限位 | [Mermaid](06-follow-and-placement.mmd) · [Graphviz](06-follow-and-placement.dot) |
| [07 咖啡厅视线](07-cafe-look-tracking.svg) | 平滑追踪、30° 阈值转身及固定落点 | [Mermaid](07-cafe-look-tracking.mmd) · [Graphviz](07-cafe-look-tracking.dot) |
| [08 模型导入](08-import-pipeline.svg) | 批量导入、模型库、GLB 动画和模式能力 | [Mermaid](08-import-pipeline.mmd) · [Graphviz](08-import-pipeline.dot) |

## 读图说明

### 模式、动作与输入

- 咖啡厅、战斗和列队是角色模式。Playback 维护动作和片段队列，战斗的起手、开火、等待和收枪是攻击内部阶段。Motion 规划位置跟随、散步、跳跃和视线，向 Playback 发送动作事件。
- 左键提放，右键或中键拖动旋转，滚轮缩放。原处双击尝试手动技能，1.2 秒内三击按顺序切换受支持的模式。观赏模式暂停自行移动、视线和三击切换。隐藏最后一个角色后，应用留在托盘。
- 连续输入使用 3 秒宽限。攻击按下沿另用 0.12 秒去重，最多缓存一次后续攻击。战斗待机可换弹，攻击过程中可缓存换弹。等待阶段优先换弹，其次按键盘超时收枪，再处理后续攻击。
- 自动技能结束后恢复被打断的动作、片段队列及原播放进度。提起会清除被打断的技能和待处理战斗请求。战斗中其他受观察窗口关闭可触发胜利序列，翻越时先完成落地。
- 屏幕关闭、挂起或会话锁定时暂停更新。角色快捷菜单打开时抑制常规输入与移动计划，正在执行的翻越可以继续。

### 咖啡厅配置与移动

- 每角色的 `behavior/*.bt.xml` 保存待机、提起、点击、散步、返程和视线规则。运行时提取片段及选项，由 Playback 和 Motion 执行。`ActiveInputChance` 作为兼容节点读取，视线由持续输入和位置资格决定。无效改动保留上次有效规则并写入 `.error.txt`。
- 咖啡厅散步后恢复输入时，在允许散步且位置跟随关闭的条件下，角色可以返回上次拖放点并转回正面。无输入散步和战斗持续输入短走各有开关。位置跟随使用独立开关和距离区间。
- 跟随按本体宽度设置最近和最远距离，从区间外启动并向中点移动。屏幕可达性和其他角色避让优先。战斗翻越使用可见窗沿或跨屏路线，落地时接续行走、制动或待处理的胜利动作。
- 底边和左右侧按待机轮廓限制落点。原地追踪和手动贴边旋转沿用已有的限位朝向，越界动画部件在渲染时裁切。底边至少预留 6 个逻辑像素，任务栏和显示器间隙按实际工作区裁切。

## 默认参数

数值来自 [角色资料默认设置](../../BA-Desktop-Pets/rust/pet-core/src/desktop/storage.rs) 和动作实现。已有资料继续使用保存的设置。

| 设置 | 默认值 |
| --- | --- |
| 允许散步、战斗短走 | 开、开 |
| 无输入等待、持续输入时间 | 30 秒、5 秒 |
| 走动间隔、距离 | 10 秒、5 身位 |
| 走动间隔和距离的随机幅度 | 各 ±50% |
| 位置跟随、最近和最远距离 | 关、1 身位、5 身位 |
| 咖啡厅视线追踪 | 开，30° 阈值模式 |
| 战斗动作朝向鼠标 | 开 |
| 点击指挥概率、自动技能概率 | 50%、1% |
| 无键盘输入收枪 | 10 秒 |
| 画质、描边 | 清晰、逐网格描边，粗细 60% |
| Agent 气泡停留时间 | 自动 |

咖啡厅纯待机动画以 0.75× 播放。动作过渡通常使用目标片段时长的 35%，最长 180 ms。桌面透视会改变同一地面速度对应的屏幕像素位移。

## 模型兼容与降级

模型使用内嵌缓冲区和 PNG/JPEG 贴图的 GLB 2.0。导入保留层级、Skin、Morph 及原始动画关键帧。模型库可批量导入，并同时显示最多五个角色。片段通过语义名称、别名和动画组匹配。

咖啡厅待机可回退到战斗待机或首个片段。战斗至少要求一组同姿态的待机及攻击，列队依可用的编队待机开放。缺少可选片段时，相应的换弹、指挥、技能和翻越会跳过。攻击起手和收枪可以省略，攻击等待可使用同姿态待机。详见 [使用指南](../../BA-Desktop-Pets/README.md)。

## 重新生成

[generate.py](generate.py) 定义图稿，并输出 Graphviz、Mermaid 和 `graphs.json`。[render.cjs](render.cjs) 从同一份数据生成 SVG、离线图册及 draw.io。生成环境使用 Python 3、Node 和 `@viz-js/viz` 3.25.0。已生成的图册可直接离线打开。

~~~powershell
python design/diagrams/generate.py
# NODE_PATH 可指向已安装 @viz-js/viz 的 node_modules 目录。
node design/diagrams/render.cjs
~~~
