"""Generate the eight BA Desktop Pets documentation diagrams."""
from pathlib import Path
import json

ROOT = Path(__file__).resolve().parent
CORE = "BA-Desktop-Pets/rust/pet-core/src/"
GUI = "BA-Desktop-Pets/winui/"
GRAPHS = []


def graph(key, title, description, nodes, edges, sources, direction="TB"):
    GRAPHS.append({
        "key": key,
        "title": title,
        "description": description,
        "nodes": [
            {"id": node_id, "label": label, "kind": kind[0] if kind else "state"}
            for node_id, label, *kind in nodes
        ],
        "edges": [
            {"source": source, "target": target, "label": label[0] if label else "",
             "kind": label[1] if len(label) > 1 else "normal"}
            for source, target, *label in edges
        ],
        "sources": sources,
        "direction": direction,
    })


graph(
    "01-architecture", "代码框架与线程边界",
    "Rust 核心负责桌面事件、共享设置和角色协调。常规运行时每个角色有独立帧工作线程，WinUI 3 设置与菜单在子进程中运行。",
    [
        ("launcher", "单文件 Rust 启动器\n校验 CAB、准备解压缓存、迁移资料"),
        ("desktop", "Rust 桌面主线程\nWin32 消息、配置、托盘与角色协调"),
        ("input", "桌面输入与会话\nRaw Input、鼠标捕获、锁屏与暂停"),
        ("settings", "WinUI 3 子进程\n设置、角色管理、快捷菜单与托盘菜单"),
        ("pipe", "JSON 行协议\n后台读写管道，Win32 消息唤醒核心"),
        ("profile", "角色与模型库\n最多同时显示 5 个角色，共享设置"),
        ("actor", "每角色 Actor\n独立动作、位置、显示窗口和帧工作线程"),
        ("behavior", "咖啡厅 XML 配置\n提起、点击、散步、返程和视线选项"),
        ("playback", "Playback\n动画片段、过渡与战斗动作"),
        ("motion", "Motion 与寻路\n透视地面、可见窗沿、避让与限位"),
        ("frame", "每角色 FramePainter\n采样姿势、蒙皮、绘制离屏帧"),
        ("gl", "WGL / OpenGL 3.3\n离屏绘制、采样解析及像素回读"),
        ("cpu", "软件光栅化\nOpenGL 不可用时回退"),
        ("window", "Win32 分层窗口\n稳定画布、边缘裁切与角色层级"),
        ("agent", "Agent Hook 与通知气泡\n按资料目录投递本机消息"),
        ("compose", "桌面合成\n窗口提交后统一 DwmFlush"),
        ("storage", "本地资料\ncharacters.json、behavior、模型库"),
        ("diagnostics", "可选诊断\n帧率、日志与挂起转储"),
    ],
    [
        ("launcher", "desktop", "启动单文件版"), ("input", "desktop"),
        ("settings", "pipe"), ("pipe", "settings", "状态与结果"), ("pipe", "desktop", "操作"),
        ("desktop", "pipe"), ("desktop", "profile"), ("profile", "actor"),
        ("actor", "behavior"), ("actor", "motion"), ("behavior", "playback"),
        ("behavior", "motion"), ("motion", "playback", "动作事件"),
        ("playback", "frame", "呈现姿势"), ("motion", "frame", "位置和朝向"),
        ("frame", "gl"), ("frame", "cpu", "回退"), ("gl", "window"), ("cpu", "window"),
        ("window", "compose"), ("agent", "desktop", "通知"), ("desktop", "compose", "气泡与提示"),
        ("profile", "storage", "读写", "dashed"), ("behavior", "storage", "轮询 XML", "dashed"),
        ("desktop", "diagnostics", "记录进度", "dashed"),
    ],
    [CORE + "desktop/mod.rs", CORE + "desktop/gui.rs", GUI + "SettingsApplication.cs",
     CORE + "desktop/frame.rs", CORE + "desktop/platform.rs", CORE + "gpu.rs",
     CORE + "bin/ba-desktop-pets-launcher.rs"],
)

graph(
    "02-behavior-overview", "角色行为总览",
    "每个角色独立选择咖啡厅、战斗或列队模式。移动、视线和手动旋转由 Motion 协调，动作由 Playback 播放。",
    [
        ("start", "启动或导入 GLB\n分析可用片段和动作能力"),
        ("mode", "选择受支持的角色模式", "decision"),
        ("cafe", "咖啡厅\n待机、点击反应、散步与返程"),
        ("battle", "战斗\n待机、移动、翻越、攻击、换弹和指挥"),
        ("formation", "列队\n列队待机、提起及手动技能"),
        ("input", "桌面输入\n空闲时长、连续输入、鼠标与键盘"),
        ("follow", "位置跟随\n区间外启动，向区间中点移动"),
        ("look", "咖啡厅视线\n平滑跟踪或 30° 阈值转身"),
        ("interaction", "手动操作\n左键提放、右键或中键旋转、滚轮缩放"),
        ("clicks", "点击序列\n单击反应、双击技能、三击切换模式"),
        ("inspection", "观赏模式\n暂停自行移动、追踪与三击切换"),
        ("pause", "桌面暂停与快捷菜单\n桌面暂停时停止更新，翻越可继续"),
        ("frame", "绘制角色、气泡与提示\n透视投影、置顶与边缘裁切"),
        ("roster", "隐藏角色或退出\n隐藏最后一个角色后可由托盘恢复", "exit"),
    ],
    [
        ("start", "mode"), ("mode", "cafe", "咖啡厅"), ("mode", "battle", "战斗"),
        ("mode", "formation", "列队"), ("input", "cafe"), ("input", "battle"),
        ("input", "follow"), ("input", "look"), ("cafe", "follow", "有行走片段"),
        ("battle", "follow", "有移动片段"), ("cafe", "look", "无移动目标"),
        ("interaction", "frame"), ("interaction", "pause", "打开快捷菜单"),
        ("clicks", "cafe", "反应"), ("clicks", "battle", "指挥"),
        ("clicks", "mode", "三击"), ("inspection", "frame"), ("pause", "frame", "恢复或允许继续的动作"),
        ("cafe", "frame"), ("battle", "frame"), ("formation", "frame"),
        ("follow", "frame"), ("look", "frame"), ("interaction", "roster", "菜单操作"),
    ],
    [CORE + "playback.rs", CORE + "motion.rs", CORE + "desktop/mod.rs", CORE + "desktop/session.rs"],
)

graph(
    "03-cafe-behavior-tree", "咖啡厅行为配置与执行",
    "每角色 XML 提供动作和能力配置。Rust 读取模板节点并提取规则，实际动作顺序由 Playback 和 Motion 决定。",
    [
        ("xml", "behavior/*.bt.xml\n首次生成模板，每 500 ms 检查"),
        ("parse", "查找主树并校验节点和动画片段", "decision"),
        ("error", "保留上次有效规则\n写入对应 .error.txt", "exit"),
        ("rules", "提取咖啡厅规则\n待机、提起、点击、散步、返程、视线"),
        ("pickup", "IsDragging / LoopAnimation\n提起时选用配置片段或待机"),
        ("reaction", "HasPendingClick / PlayAnimation\n待机或走动时响应点击"),
        ("pending", "反应播放中再点击\n记录一次待处理反应"),
        ("home", "ReturnHome\n无输入后恢复输入，且散步开启、跟随关闭"),
        ("wander", "WalkRandom\n空闲达标且冷却结束后选择可达路线"),
        ("gaze", "FaceCursor\n启用视线能力，由 Motion 检查输入"),
        ("idle", "LoopAnimation\n咖啡厅纯待机以 0.75× 播放"),
        ("host", "Motion / Playback\n依模式、动作与交互状态执行规则"),
        ("fallback", "模型缺少可选片段\n模板省略对应分支或使用待机", "note"),
    ],
    [
        ("xml", "parse"), ("parse", "error", "失败"), ("parse", "rules", "有效"),
        ("rules", "pickup"), ("rules", "reaction"), ("rules", "home"), ("rules", "wander"),
        ("rules", "gaze"), ("rules", "idle"), ("reaction", "pending", "播放中再点击"),
        ("pending", "reaction", "当前反应完成"), ("fallback", "rules", "能力映射", "dashed"),
        ("pickup", "host"), ("reaction", "host"), ("home", "host"), ("wander", "host"),
        ("gaze", "host"), ("idle", "host"),
    ],
    [CORE + "desktop/behavior.rs", CORE + "desktop/behavior/xml.rs", CORE + "motion.rs", CORE + "playback.rs"],
)

graph(
    "04-battle-state-machine", "战斗动作状态与片段",
    "图中区分 Playback 的动作、攻击内部阶段与 Motion 的位移。Normal、Stand、Kneel 按模型可用的待机与攻击配对选择。",
    [
        ("entry", "进入战斗或结束提起\n选择可用待机姿态", "note"),
        ("idle", "Idle · 姿态待机"),
        ("walking", "Walk · Move_Ing 循环"),
        ("jumping", "Jump · Move_Jump 单次\n按计划持续位移"),
        ("brake", "Walk 收尾 · Move_End_姿态\n与脚部制动位移同步"),
        ("attack_start", "Attack / Start\nAttack_Start，缺少时直接开火"),
        ("attack_fire", "Attack / Fire\nAttack_Ing 单次"),
        ("attack_ready", "Attack / Ready\nAttack_Delay 或同姿态 Idle"),
        ("attack_end", "Attack / End\nAttack_End 收枪，可跳过"),
        ("reload", "Reload · 换弹片段"),
        ("command", "Command · Callsign 指挥"),
        ("lift", "Lift · 提起片段或待机"),
        ("skill", "Skill · 手动或自动技能"),
        ("restore", "自动技能结束\n恢复原动作、片段队列及进度", "note"),
        ("victory", "Victory · 胜利序列\n可选 Start，End 最多三次"),
        ("retreat", "Retreat · 死亡及退场片段"),
        ("cafe", "返回咖啡厅", "exit"),
        ("interrupts", "按事件进入可用的独立动作\n打断与缓存见 05 图", "note"),
    ],
    [
        ("entry", "idle"), ("idle", "walking", "行走"), ("walking", "jumping", "可跨越边界"),
        ("jumping", "walking", "落地后继续"), ("jumping", "brake", "落地后停止"),
        ("jumping", "victory", "消费待处理结算"), ("walking", "brake", "结束行走"),
        ("brake", "walking", "收到新的移动目标"), ("brake", "idle", "停稳"),
        ("idle", "attack_start", "攻击"), ("attack_start", "attack_fire"),
        ("attack_fire", "attack_ready", "开火完成"), ("attack_ready", "attack_fire", "有后续攻击"),
        ("attack_ready", "attack_end", "有换弹请求或键盘超时"),
        ("attack_end", "reload", "存在缓存的换弹"), ("attack_end", "idle", "无换弹或缺片段"),
        ("idle", "reload", "可用换弹请求"), ("reload", "idle"), ("idle", "command", "指挥事件"),
        ("command", "idle"), ("interrupts", "lift", "提起"), ("lift", "entry", "松开"),
        ("interrupts", "skill", "技能"), ("skill", "restore", "自动技能"),
        ("skill", "idle", "手动技能"), ("interrupts", "victory", "其他窗口关闭"),
        ("victory", "entry"), ("interrupts", "retreat", "退场事件"), ("retreat", "cafe", "结束或缺片段"),
    ],
    [CORE + "playback.rs", CORE + "playback/catalogue.rs", CORE + "motion.rs"],
)

graph(
    "05-battle-priority", "战斗打断与请求处理",
    "桌面输入先形成事件，Playback 再按当前动作校验。移动规划与动画阶段各有独立的暂停和恢复条件。",
    [
        ("events", "Win32 输入与窗口观察\n拖拽、点击、按键、其他窗口关闭"),
        ("drag", "开始提起或松开？", "decision"),
        ("lift", "Lift 清理已缓存的攻击、换弹、胜利与技能"),
        ("drop", "Drop 返回当前模式待机\n提起期间抑制自动移动"),
        ("clicks", "角色点击序列\n双击尝试手动技能，三击切换模式"),
        ("menu", "角色快捷菜单打开？", "decision"),
        ("pause", "抑制常规桌面输入和移动计划\n已开始的翻越继续"),
        ("attack", "攻击输入\n按下沿去重 0.12 s，最多缓存一次"),
        ("reload", "换弹输入\n待机时直接尝试，攻击时缓存"),
        ("command", "指挥输入\n全局释放从战斗角色抽选，按概率发起"),
        ("closed", "其他应用可见窗口消失\n战斗翻越中将胜利请求留到落地"),
        ("auto", "持续输入触发自动技能\n按概率且具备片段、动作允许"),
        ("ready", "攻击等待阶段", "decision"),
        ("priority", "换弹优先，其次键盘超时收枪\n否则处理后续攻击"),
        ("play", "推进当前动作及阶段\n需要时恢复自动技能打断前的进度"),
    ],
    [
        ("events", "drag"), ("drag", "lift", "提起"), ("drag", "drop", "松开"),
        ("drag", "clicks", "点击"), ("events", "menu", "常规桌面输入"),
        ("menu", "pause", "是"), ("menu", "attack", "否"), ("menu", "reload", "否"),
        ("menu", "command", "否"), ("events", "closed"), ("attack", "ready"),
        ("reload", "ready"), ("ready", "priority", "是"), ("ready", "play", "其他阶段"),
        ("events", "auto", "连续输入"), ("lift", "play"), ("drop", "play"), ("clicks", "play"),
        ("command", "play"), ("closed", "play"), ("auto", "play"), ("priority", "play"), ("pause", "play"),
    ],
    [CORE + "desktop/mod.rs", CORE + "desktop/input.rs", CORE + "motion.rs", CORE + "playback.rs"],
)

graph(
    "06-follow-and-placement", "公共移动、屏幕边缘与翻越",
    "位置跟随以模型本体宽度衡量距离。地面锚点用于移动，待机轮廓用于贴边落点，当前动画超出屏幕的部分由显示窗口裁切。",
    [
        ("entry", "咖啡厅或战斗\n有行走能力且当前动作允许移动"),
        ("following", "位置跟随开启？", "decision"),
        ("pointer", "鼠标处于可跟随工作区？", "decision"),
        ("range", "本体与鼠标间距超出设定区间？", "decision"),
        ("target", "向区间中点规划落点\n最近距离为 0 时仅靠近"),
        ("wander", "空闲散步或战斗短走\n检查完整路线及待机落点"),
        ("route", "投影到地面路线\n优先工作区、安全距离与角色避让"),
        ("crossing", "战斗移动遇到可达的边界？", "decision"),
        ("jump", "按移动方向规划跳跃\n使用可见窗沿或跨屏路线"),
        ("walk", "按照透视地面速度移动\n缓存稳定跟随目标及避让方向"),
        ("settle", "抵达、会车受阻或当前目标失效\n停止移动或接续可用路线"),
        ("rest", "保持当前位置\n工作区外暂停跟随"),
        ("manual", "拖放使用待机包围盒\n左右及底边保留角色可见范围"),
        ("lock", "贴边旋转沿用旋转前的限位朝向\n松开仍保持落点"),
        ("clip", "裁切工作区外的动画部件\n底边保留至少 6 个逻辑像素"),
    ],
    [
        ("entry", "following"), ("following", "pointer", "是"), ("following", "wander", "否"),
        ("pointer", "range", "是"), ("pointer", "rest", "否"), ("range", "target", "启动或续行"),
        ("range", "rest", "区间内静止"), ("target", "route"), ("wander", "route"), ("route", "crossing"),
        ("crossing", "jump", "有 Jump 且落点可达"), ("crossing", "walk", "无需翻越"),
        ("jump", "walk", "落地继续"), ("jump", "settle", "落地停止"), ("walk", "settle"),
        ("settle", "rest"), ("manual", "clip"), ("lock", "clip"), ("walk", "clip"),
    ],
    [CORE + "motion.rs", CORE + "desktop_route.rs", CORE + "crowd.rs",
     CORE + "desktop/boundary.rs", CORE + "desktop/mod.rs"],
)

graph(
    "07-cafe-look-tracking", "咖啡厅视线追踪",
    "视线追踪改变朝向，地面锚点沿用上次放置的位置。平滑模式持续转向，阈值模式使用原地行走动画完成转身。",
    [
        ("entry", "咖啡厅开启视线追踪\n当前可进行自行行为"),
        ("activity", "持续输入达标，或关闭跟随与散步？", "decision"),
        ("eligible", "无移动目标、拖拽、旋转、观赏及冷却？", "decision"),
        ("pointer", "鼠标处于追踪工作区内？", "decision"),
        ("gaze", "由眼高计算方向\n鼠标静止时复用参考偏移"),
        ("mode", "选择追踪方式", "decision"),
        ("smooth", "平滑追踪\n向目标逐步转身，保留待机动画"),
        ("threshold", "角差达到 30°？", "decision"),
        ("turning", "原地转身并用 Cafe_Walk 表现步态\n最大角速度 240°/s"),
        ("settle", "转向完成，回到待机"),
        ("hold", "保持或恢复待机\n角色落点保持固定"),
    ],
    [
        ("entry", "activity"), ("activity", "eligible", "是"), ("activity", "hold", "否"),
        ("eligible", "pointer", "是"), ("eligible", "hold", "否"),
        ("pointer", "gaze", "是"), ("pointer", "hold", "否"), ("gaze", "mode"),
        ("mode", "smooth", "平滑"), ("mode", "threshold", "阈值"),
        ("threshold", "turning", "是"), ("threshold", "hold", "否"),
        ("turning", "settle", "到达目标朝向"), ("settle", "entry", "下一轮"),
        ("smooth", "entry", "下一帧"),
    ],
    [CORE + "motion.rs", CORE + "playback.rs", CORE + "desktop/boundary.rs", CORE + "desktop/mod.rs"],
)

graph(
    "08-import-pipeline", "GLB 导入与动作能力",
    "后台线程读取、校验和复制 GLB，主线程合入角色记录并复用解析后的 Model。动作能力由模型内容决定。",
    [
        ("select", "WinUI 发起批量导入\n通过 Windows 文件选择器选取 GLB"),
        ("worker", "导入工作线程读取文件\n按批次逐个处理"),
        ("parse", "Rust gltf 读取 GLB 2.0\n内嵌缓冲区和 PNG/JPEG 贴图"),
        ("valid", "结构及模型数据可用？", "decision"),
        ("error", "显示该文件的错误\n继续其他文件", "exit"),
        ("model", "节点层级、Skin、Morph 与原始动画\nSTEP / LINEAR / CUBICSPLINE"),
        ("library", "写入当前模型库\n同内容复用，同名不同内容另存"),
        ("record", "更新角色记录与选择\n有空位时显示，最多 5 个角色"),
        ("catalog", "动作名匹配\n关键词、别名、动画家族及编号"),
        ("cafe", "咖啡厅\n待机可回退到战斗待机或首片段"),
        ("battle", "战斗\n要求同姿态 Idle 与 Attack 配对"),
        ("formation", "列队\n依模型的编队待机片段开放"),
        ("optional", "可选动作缺失\n跳过对应技能、换弹或翻越"),
        ("metrics", "测量模型\n本体宽度、眼高、待机轮廓和制动"),
        ("render", "供帧线程采样和绘制\n动画姿势过渡、蒙皮、OpenGL 或软件"),
    ],
    [
        ("select", "worker"), ("worker", "parse"), ("parse", "valid"), ("valid", "error", "失败"),
        ("valid", "model", "通过"), ("model", "library"), ("library", "record"),
        ("record", "catalog"), ("catalog", "cafe"), ("catalog", "battle"),
        ("catalog", "formation"), ("catalog", "optional"), ("model", "metrics"),
        ("cafe", "render"), ("battle", "render"), ("formation", "render"),
        ("optional", "render"), ("metrics", "render"),
    ],
    [CORE + "desktop/mod.rs", CORE + "desktop/storage.rs", CORE + "model.rs",
     CORE + "animation.rs", CORE + "playback/catalogue.rs", CORE + "desktop/frame.rs"],
)


def quoted(value):
    return json.dumps(value, ensure_ascii=False)


def write_graph(graph_data):
    ids = {node["id"] for node in graph_data["nodes"]}
    assert len(ids) == len(graph_data["nodes"])
    assert all(edge["source"] in ids and edge["target"] in ids for edge in graph_data["edges"])
    dot = [
        "digraph G {",
        f'graph [rankdir={graph_data["direction"]}, bgcolor="transparent", pad=0.35, '
        'nodesep=0.45, ranksep=0.65, fontname="Microsoft YaHei", fontsize=18, splines=polyline];',
        'node [shape=box, style="rounded,filled", fillcolor="#eef8fc", color="#7cafc3", '
        'fontcolor="#183848", fontname="Microsoft YaHei", fontsize=14, margin="0.18,0.15", width=3.8];',
        'edge [color="#7093a3", fontcolor="#47697b", fontname="Microsoft YaHei", fontsize=12, arrowsize=0.65];',
    ]
    mmd = ["%% BA Desktop Pets 2.0.0", f'flowchart {graph_data["direction"]}']
    styles = {
        "decision": ',shape=diamond,fillcolor="#fff5d9"',
        "note": ',shape=note,fillcolor="#f4f6f8"',
        "exit": ',fillcolor="#fff0ef",color="#cc8c89"',
    }
    for node in graph_data["nodes"]:
        node_id, text, kind = node["id"], node["label"], node["kind"]
        dot.append(f'{node_id} [label={quoted(text)}{styles.get(kind, "")}];')
        text = quoted(text.replace("\n", "<br/>").replace('"', "&quot;"))
        label = "{" + text + "}" if kind == "decision" else "[" + text + "]"
        mmd.append(f"  {node_id}{label}")
    for edge in graph_data["edges"]:
        source, target, label = edge["source"], edge["target"], edge["label"]
        dashed = edge["kind"] == "dashed"
        style = ",style=dashed,constraint=false" if dashed else ""
        dot.append(f"{source} -> {target} [label={quoted(label)}{style}];")
        operator = "-.->" if dashed else "-->"
        text = f"|{quoted(label)}|" if label else ""
        mmd.append(f"  {source} {operator}{text} {target}")
    dot.append("}")
    (ROOT / f'{graph_data["key"]}.dot').write_text("\n".join(dot) + "\n", encoding="utf-8")
    (ROOT / f'{graph_data["key"]}.mmd').write_text("\n".join(mmd) + "\n", encoding="utf-8")


def main():
    for graph_data in GRAPHS:
        write_graph(graph_data)
    (ROOT / "graphs.json").write_text(
        json.dumps(GRAPHS, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"Generated {len(GRAPHS)} graph sources.")


if __name__ == "__main__":
    main()
