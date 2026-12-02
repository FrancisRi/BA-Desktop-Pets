use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::{
    Foundation::HANDLE,
    System::{
        Diagnostics::Debug::{MiniDumpNormal, MiniDumpWriteDump},
        Threading::GetCurrentProcess,
    },
};

pub struct Diagnostics {
    log: File,
    marker: Arc<Mutex<Marker>>,
    frames: Vec<f32>,
    presentation_start: Vec<u64>,
    measured: Instant,
}

struct Marker {
    time: Instant,
    phase: &'static str,
    captured: bool,
}

impl Diagnostics {
    pub fn start(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let log_path = directory.join("pet.log");
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)?;
        let now = Instant::now();
        let marker = Arc::new(Mutex::new(Marker {
            time: now,
            phase: "startup",
            captured: false,
        }));
        let monitor = Arc::downgrade(&marker);
        let directory = directory.to_path_buf();
        thread::Builder::new()
            .name("BA Desktop Pets watchdog".to_owned())
            .spawn(move || {
                loop {
                    thread::sleep(Duration::from_secs(1));
                    let Some(marker) = monitor.upgrade() else {
                        break;
                    };
                    let Ok(mut state) = marker.lock() else {
                        break;
                    };
                    if state.captured || state.time.elapsed() < Duration::from_secs(12) {
                        continue;
                    }
                    state.captured = true;
                    let phase = state.phase;
                    drop(state);
                    let result = capture(&directory);
                    if let Ok(mut log) = OpenOptions::new().append(true).open(&log_path) {
                        let _ = writeln!(log, "HANG stage={phase} result={result:?}");
                    }
                }
            })?;
        Ok(Self {
            log,
            marker,
            frames: Vec::with_capacity(512),
            presentation_start: Vec::new(),
            measured: now,
        })
    }

    pub fn phase(&self, phase: &'static str) {
        if let Ok(mut marker) = self.marker.lock() {
            *marker = Marker {
                time: Instant::now(),
                phase,
                captured: false,
            };
        }
    }

    pub fn frame(&mut self, dt: f32, frames_presented: &[u64]) -> bool {
        self.frames.push(dt * 1000.0);
        if self.measured.elapsed() < Duration::from_secs(3) {
            return false;
        }
        let interval = self.measured.elapsed().as_secs_f32();
        let mut rates = frames_presented.iter().enumerate().map(|(index, &total)| {
            total.saturating_sub(
                self.presentation_start
                    .get(index)
                    .copied()
                    .unwrap_or_default(),
            ) as f32
                / interval
        });
        let minimum = rates.clone().reduce(f32::min).unwrap_or(0.0);
        let display_fps = rates.by_ref().sum::<f32>() / frames_presented.len().max(1) as f32;
        self.presentation_start.clear();
        self.presentation_start.extend_from_slice(frames_presented);
        self.frames.sort_unstable_by(f32::total_cmp);
        let total = self.frames.len();
        let p95 = self.frames[(total * 95 / 100).min(total - 1)];
        let max = self.frames[total - 1];
        let _ = writeln!(
            self.log,
            "PERF scene actors={} frames={total} fps={display_fps:.1} min-fps={minimum:.1} p95={p95:.2}ms max={max:.2}ms",
            frames_presented.len()
        );
        self.frames.clear();
        self.measured = Instant::now();
        true
    }

    pub fn renderer(&mut self, name: &str, msaa: u32) {
        let _ = writeln!(self.log, "RENDER backend={name} msaa={msaa}");
    }
}

fn capture(directory: &Path) -> io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let path = directory.join(format!("hang-{}-{stamp}.dmp", std::process::id()));
    let file = File::create_new(&path)?;
    unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            std::process::id(),
            HANDLE(file.as_raw_handle()),
            MiniDumpNormal,
            None,
            None,
            None,
        )
        .map_err(io::Error::other)?;
    }
    Ok(path)
}
