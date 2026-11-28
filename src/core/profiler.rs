use std::time::Instant;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

#[derive(Debug, Clone, Default)]
pub struct PerfSnapshot {
    pub startup_ms: f64,
    pub working_set_mb: f64,
    pub private_bytes_mb: f64,
    pub cpu_pct: f64,
    pub last_frame_ms: f64,
    pub avg_frame_ms: f64,
    pub max_frame_ms: f64,
    pub frames_rendered: u64,
    pub idle_skips: u64,
    pub frame_drops: u64,
}

pub struct Profiler {
    start_instant: Instant,
    startup_ms: f64,
    last_cpu_check: Instant,
    last_proc_time_100ns: u64,
    cpu_pct: f64,
    last_frame_ms: f64,
    avg_frame_ms: f64,
    max_frame_ms: f64,
    frames_rendered: u64,
    idle_skips: u64,
    frame_drops: u64,
    num_cpus: f64,
}

impl Profiler {
    pub fn new() -> Self {
        let num_cpus = std::thread::available_parallelism()
            .map(|n| n.get() as f64)
            .unwrap_or(1.0);
        Self {
            start_instant: Instant::now(),
            startup_ms: 0.0,
            last_cpu_check: Instant::now(),
            last_proc_time_100ns: Self::read_process_time_100ns(),
            cpu_pct: 0.0,
            last_frame_ms: 0.0,
            avg_frame_ms: 0.0,
            max_frame_ms: 0.0,
            frames_rendered: 0,
            idle_skips: 0,
            frame_drops: 0,
            num_cpus,
        }
    }

    pub fn mark_startup_complete(&mut self) {
        if self.startup_ms == 0.0 {
            self.startup_ms = self.start_instant.elapsed().as_secs_f64() * 1000.0;
        }
    }

    pub fn record_frame(&mut self, frame_ms: f64, budget_ms: f64) {
        self.frames_rendered += 1;
        self.last_frame_ms = frame_ms;
        if self.frames_rendered == 1 {
            self.avg_frame_ms = frame_ms;
        } else {
            self.avg_frame_ms = self.avg_frame_ms * 0.92 + frame_ms * 0.08;
        }
        if frame_ms > self.max_frame_ms {
            self.max_frame_ms = frame_ms;
        }
        if frame_ms > budget_ms {
            self.frame_drops += 1;
        }
    }

    pub fn record_idle_skip(&mut self) {
        self.idle_skips += 1;
    }

    pub fn sample_system(&mut self) -> PerfSnapshot {
        let elapsed = self.last_cpu_check.elapsed().as_secs_f64();
        if elapsed >= 0.5 {
            let now_100ns = Self::read_process_time_100ns();
            let delta_proc_sec = (now_100ns.saturating_sub(self.last_proc_time_100ns)) as f64 / 10_000_000.0;
            self.cpu_pct = ((delta_proc_sec / (elapsed * self.num_cpus)) * 100.0).clamp(0.0, 100.0);
            self.last_proc_time_100ns = now_100ns;
            self.last_cpu_check = Instant::now();
        }

        let (ws_mb, priv_mb) = Self::read_memory_mb();
        PerfSnapshot {
            startup_ms: self.startup_ms,
            working_set_mb: ws_mb,
            private_bytes_mb: priv_mb,
            cpu_pct: self.cpu_pct,
            last_frame_ms: self.last_frame_ms,
            avg_frame_ms: self.avg_frame_ms,
            max_frame_ms: self.max_frame_ms,
            frames_rendered: self.frames_rendered,
            idle_skips: self.idle_skips,
            frame_drops: self.frame_drops,
        }
    }

    fn read_memory_mb() -> (f64, f64) {
        unsafe {
            let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            let ok = GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut pmc as *mut _ as *mut _,
                pmc.cb,
            );
            if ok.is_ok() {
                let ws = pmc.WorkingSetSize as f64 / (1024.0 * 1024.0);
                let pb = pmc.PrivateUsage as f64 / (1024.0 * 1024.0);
                return (ws, pb);
            }
        }
        (0.0, 0.0)
    }

    fn read_process_time_100ns() -> u64 {
        unsafe {
            let mut create = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetProcessTimes(GetCurrentProcess(), &mut create, &mut exit, &mut kernel, &mut user).is_ok() {
                let k = ((kernel.dwHighDateTime as u64) << 32) | (kernel.dwLowDateTime as u64);
                let u = ((user.dwHighDateTime as u64) << 32) | (user.dwLowDateTime as u64);
                return k + u;
            }
        }
        0
    }
}
