use super::platform;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{AllowSetForegroundWindow, PostMessageW},
};

pub struct Gui {
    process: Child,
    input: Sender<Value>,
    pub commands: Receiver<Value>,
}

impl Gui {
    pub fn start(path: &Path, target: HWND) -> io::Result<Self> {
        let mut process = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()?;
        let mut writer = process.stdin.take().expect("WinUI input is piped");
        let (input, messages) = mpsc::channel::<Value>();
        // WinUI may take time to start reading. A full pipe must never stall
        // the animation and window message thread.
        thread::Builder::new()
            .name("BA Desktop Pets WinUI input".into())
            .spawn(move || {
                for message in messages {
                    if serde_json::to_writer(&mut writer, &message).is_err()
                        || writer.write_all(b"\n").is_err()
                        || writer.flush().is_err()
                    {
                        break;
                    }
                }
            })?;
        let output = process.stdout.take().expect("WinUI output is piped");
        let (sender, commands) = mpsc::channel();
        let address = target.0 as usize;
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str(&line) {
                    if sender.send(message).is_err() {
                        break;
                    }
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(address as *mut _)),
                            platform::UI_COMMAND,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        });
        let gui = Self {
            process,
            input,
            commands,
        };
        gui.send(&json!({"type":"initialize", "fields":fields()}))?;
        Ok(gui)
    }

    pub fn send(&self, message: &Value) -> io::Result<()> {
        self.input
            .send(message.clone())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WinUI 消息连接已关闭"))
    }

    pub fn closed(&mut self) -> bool {
        self.process.try_wait().is_ok_and(|status| status.is_some())
    }

    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    pub fn allow_activation(&self) {
        unsafe {
            let _ = AllowSetForegroundWindow(self.pid());
        }
    }
}

impl Drop for Gui {
    fn drop(&mut self) {
        let _ = self.send(&json!({"type":"shutdown"}));
    }
}

fn fields() -> Vec<Value> {
    let mut fields = Vec::new();
    for (key, title, detail, icon, page, kind, min, max) in [
        (
            "mode",
            "动作模式",
            "仅切换当前角色的动作模式",
            '\u{e768}',
            0,
            2,
            0.0,
            0,
        ),
        (
            "renderQuality",
            "画质与抗锯齿",
            "清晰档平滑模型边缘与线条",
            '\u{e7f4}',
            0,
            2,
            0.0,
            0,
        ),
        (
            "outlineMode",
            "角色线条",
            "设置角色外轮廓和内部线条的显示",
            '\u{e790}',
            0,
            2,
            0.0,
            0,
        ),
        (
            "outlineWidth",
            "线条粗细",
            "描边宽度（10–300%）",
            '\u{e70f}',
            0,
            3,
            10.0,
            300,
        ),
        (
            "inspectionMode",
            "观赏模式",
            "暂停移动和追踪，右键拖动可旋转和翻转",
            '\u{e890}',
            0,
            0,
            0.0,
            0,
        ),
        (
            "rightDragRotation",
            "右键拖动旋转",
            "在所有模式及 Exs 动画中手动调整朝向",
            '\u{e7ad}',
            0,
            0,
            0.0,
            0,
        ),
        (
            "wandering",
            "允许散步",
            "无操作时随机走动",
            '\u{e7c1}',
            1,
            0,
            0.0,
            0,
        ),
        (
            "follow",
            "位置跟随鼠标",
            "超出距离区间后靠近或远离鼠标",
            '\u{e7c2}',
            1,
            0,
            0.0,
            0,
        ),
        (
            "followNear",
            "最近跟随距离",
            "单位为身位，设为 0 时持续允许靠近",
            '\u{e8a0}',
            1,
            1,
            0.0,
            20,
        ),
        (
            "followFar",
            "最远跟随距离",
            "单位为身位，移动到区间中点后停止",
            '\u{e8a0}',
            1,
            1,
            0.5,
            20,
        ),
        (
            "cafeTracking",
            "视线追踪鼠标",
            "关闭跟随和散步后，静止时继续追踪",
            '\u{e890}',
            1,
            0,
            0.0,
            0,
        ),
        (
            "cafeLookMode",
            "视线追踪方式",
            "选择连续转向或以 30° 为转向阈值",
            '\u{e7ad}',
            1,
            2,
            0.0,
            0,
        ),
        (
            "idleSeconds",
            "无输入等待",
            "触发无操作行为所需的秒数",
            '\u{e823}',
            1,
            1,
            1.0,
            3600,
        ),
        (
            "activeSeconds",
            "持续输入时间",
            "触发活动行为所需的秒数",
            '\u{e765}',
            1,
            1,
            1.0,
            3600,
        ),
        (
            "moveInterval",
            "走动间隔",
            "两次自动走动相隔的秒数",
            '\u{e787}',
            1,
            1,
            1.0,
            600,
        ),
        (
            "moveBodies",
            "走动距离",
            "每次自动走动的距离，以身位计",
            '\u{e81d}',
            1,
            1,
            0.5,
            20,
        ),
        (
            "walkTimeJitter",
            "等待随机幅度",
            "走动间隔的随机变化（±%）",
            '\u{e8b1}',
            1,
            1,
            0.0,
            50,
        ),
        (
            "walkDistanceJitter",
            "距离随机幅度",
            "走动距离的随机变化（±%）",
            '\u{e8b1}',
            1,
            1,
            0.0,
            50,
        ),
        (
            "battleWalking",
            "允许战斗走动",
            "持续输入时触发短距离走动",
            '\u{e7c1}',
            2,
            0,
            0.0,
            0,
        ),
        (
            "look",
            "战斗动作朝向鼠标",
            "攻击或指挥时转向鼠标",
            '\u{e890}',
            2,
            0,
            0.0,
            0,
        ),
        (
            "skillProbability",
            "EX 技能触发概率",
            "持续输入时的触发概率（%）",
            '\u{e945}',
            2,
            1,
            0.0,
            100,
        ),
        (
            "clickProbability",
            "点击指挥概率",
            "点击时播放指挥动作的概率（%）",
            '\u{e8b0}',
            2,
            1,
            0.0,
            100,
        ),
        (
            "keyboardIdle",
            "无键盘输入收枪",
            "停止键盘输入后收枪的等待秒数",
            '\u{e823}',
            2,
            1,
            1.0,
            3600,
        ),
    ] {
        fields.push(json!({"key":key,"title":title,"detail":detail,"icon":icon,"kind":kind,"page":page,"min":min,"max":max}));
    }
    fields
}
