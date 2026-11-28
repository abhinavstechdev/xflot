use crate::activity::types::{
    BatteryStatus, DriveSummary, GpuAdapterSummary, ProcessSummary, SysMonSample,
};
use crate::core::config::{CompactSysMetric, Config, SysCardKind, SysMonPerfMode};
use crate::core::events::{AppEvent, EventBus};
use std::collections::HashMap;
use std::time::Instant;
use windows::core::{PCWSTR, PWSTR};
use windows::Wdk::Graphics::Direct3D::{
    D3DKMTQueryStatistics, D3DKMT_QUERYSTATISTICS, D3DKMT_QUERYSTATISTICS_ADAPTER,
    D3DKMT_QUERYSTATISTICS_NODE, D3DKMT_QUERYSTATISTICS_PHYSICAL_ADAPTER,
    D3DKMT_QUERYSTATISTICS_SEGMENT,
};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HLOCAL, LocalFree, ERROR_SUCCESS, LUID,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE,
};
use windows::Win32::System::Power::{
    CallNtPowerInformation, GetSystemPowerStatus, PowerGetActiveScheme, PowerReadFriendlyName,
    ProcessorInformation, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, K32EnumProcesses, PROCESS_MEMORY_COUNTERS,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, GetSystemTimes, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

#[derive(Debug, Clone)]
struct DetectedGpu {
    name: String,
    luid: LUID,
    vram_total_gb: f32,
    is_discrete: bool,
}

#[derive(Debug, Clone)]
struct HardwareInventory {
    cpu_name: String,
    cpu_cores: u32,
    gpus: Vec<DetectedGpu>,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProcessorPowerInfo {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

struct PdhCollector {
    query: isize,
    cpu_freq: Option<isize>,
    cpu_perf: Option<isize>,
    thermal: Option<isize>,
    disk_time: Option<isize>,
    disk_bytes: Option<isize>,
    primed: bool,
    arr_buf: Vec<u8>,
}

impl Drop for PdhCollector {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

impl PdhCollector {
    fn open() -> Option<Self> {
        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let cpu_freq = add_counter(query, "\\Processor Information(_Total)\\Processor Frequency");
            let cpu_perf = add_counter(query, "\\Processor Information(_Total)\\% Processor Performance");
            let thermal = add_counter(query, "\\Thermal Zone Information(*)\\Temperature");
            let disk_time = add_counter(query, "\\PhysicalDisk(_Total)\\% Disk Time");
            let disk_bytes = add_counter(query, "\\PhysicalDisk(_Total)\\Disk Bytes/sec");
            let _ = PdhCollectQueryData(query);
            Some(Self {
                query,
                cpu_freq,
                cpu_perf,
                thermal,
                disk_time,
                disk_bytes,
                primed: false,
                arr_buf: vec![0u8; 1024],
            })
        }
    }

    fn collect(&mut self) -> bool {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return false;
            }
            let was_primed = self.primed;
            self.primed = true;
            was_primed
        }
    }

    fn read_scalar(&self, counter: Option<isize>) -> Option<f64> {
        let c = counter?;
        unsafe {
            let mut val = PDH_FMT_COUNTERVALUE::default();
            let status = PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, None, &mut val);
            if status == 0 && (val.CStatus == 0 || val.CStatus == 1) {
                let d = val.Anonymous.doubleValue;
                if d.is_finite() {
                    return Some(d);
                }
            }
        }
        None
    }

    fn read_array<F>(&mut self, counter: Option<isize>, mut cb: F)
    where
        F: FnMut(&str, f64),
    {
        let Some(c) = counter else { return };
        unsafe {
            let mut buf_size = self.arr_buf.len() as u32;
            let mut item_count = 0u32;
            let mut status = PdhGetFormattedCounterArrayW(
                c,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                Some(self.arr_buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
            );
            // PDH_MORE_DATA == 0x800007D2
            if status == 0x8000_07D2 {
                let needed = (buf_size as usize).min(512 * 1024);
                if needed > self.arr_buf.len() {
                    self.arr_buf.resize(needed, 0);
                }
                buf_size = self.arr_buf.len() as u32;
                item_count = 0;
                status = PdhGetFormattedCounterArrayW(
                    c,
                    PDH_FMT_DOUBLE,
                    &mut buf_size,
                    &mut item_count,
                    Some(self.arr_buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
                );
            }
            if status != 0 || item_count == 0 {
                return;
            }
            let items = std::slice::from_raw_parts(
                self.arr_buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
                item_count as usize,
            );
            for item in items {
                if item.FmtValue.CStatus != 0 && item.FmtValue.CStatus != 1 {
                    continue;
                }
                let val = item.FmtValue.Anonymous.doubleValue;
                if !val.is_finite() || item.szName.is_null() {
                    continue;
                }
                let name = pwstr_to_string(item.szName);
                cb(&name, val);
            }
        }
    }
}

/// Centralized, native Win32/PDH system monitoring sampler with adaptive intervals
/// and automatic resource suspension when hidden.
pub struct SysMonSampler {
    inventory: Option<HardwareInventory>,
    pdh: Option<PdhCollector>,
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    prev_net_in: u64,
    prev_net_out: u64,
    cached_net_label: String,
    cached_drives: Vec<DriveSummary>,
    last_drives_at: Option<Instant>,
    cached_power_mode: String,
    last_power_at: Option<Instant>,
    prev_proc_times: HashMap<u32, u64>,
    last_proc_sample: Option<Instant>,
    prev_gpu_node_time: HashMap<(u64, u32), i64>,
    last_gpu_sample: Option<Instant>,
    pid_scratch: Vec<u32>,
    last_sample: Instant,
}

impl SysMonSampler {
    pub fn new() -> Self {
        let (idle, kernel, user) = read_sys_times();
        let (nin, nout, net_lbl) = read_net_bytes();
        Self {
            inventory: None,
            pdh: None,
            prev_idle: idle,
            prev_kernel: kernel,
            prev_user: user,
            prev_net_in: nin,
            prev_net_out: nout,
            cached_net_label: net_lbl,
            cached_drives: Vec::new(),
            last_drives_at: None,
            cached_power_mode: String::new(),
            last_power_at: None,
            prev_proc_times: HashMap::new(),
            last_proc_sample: None,
            prev_gpu_node_time: HashMap::new(),
            last_gpu_sample: None,
            pid_scratch: Vec::new(),
            last_sample: Instant::now(),
        }
    }

    /// Computes desired sampling interval in milliseconds, or `None` to suspend collection completely.
    pub fn desired_interval_ms(
        cfg: &Config,
        dashboard_visible: bool,
        compact_visible: bool,
        hidden: bool,
        in_fullscreen_game: bool,
    ) -> Option<u64> {
        if !cfg.modules.sysmon || cfg.ultra_low_resource || hidden {
            return None;
        }
        if in_fullscreen_game {
            // Automatically throttle telemetry during fullscreen gaming even if not hidden
            if dashboard_visible || (compact_visible && cfg.sysmon.compact_enabled) {
                return Some(cfg.sysmon.perf_mode.dashboard_interval_ms().max(3000));
            }
            return None;
        }
        if dashboard_visible {
            return Some(cfg.sysmon.perf_mode.dashboard_interval_ms());
        }
        if compact_visible && cfg.sysmon.compact_enabled {
            return Some(cfg.sysmon.perf_mode.compact_interval_ms());
        }
        if cfg.sysmon.perf_mode == SysMonPerfMode::RealTime && cfg.sysmon.compact_enabled {
            return Some(3000);
        }
        None
    }

    /// Releases PDH queries & scratch buffers when monitoring is disabled or suspended.
    pub fn suspend(&mut self) {
        self.pdh = None;
        self.prev_proc_times.clear();
        self.last_proc_sample = None;
        self.prev_gpu_node_time.clear();
        self.last_gpu_sample = None;
        self.pid_scratch = Vec::new();
    }

    pub fn should_sample_now(&self, interval_ms: u64) -> bool {
        self.last_sample.elapsed().as_millis() as u64 >= interval_ms.saturating_sub(40)
    }

    pub fn force_due(&mut self) {
        self.last_sample = Instant::now() - std::time::Duration::from_secs(60);
    }

    pub fn sample_and_emit(
        &mut self,
        bus: &EventBus,
        cfg: &Config,
        dashboard_visible: bool,
        want_processes: bool,
    ) {
        let sample = self.collect_sample(cfg, dashboard_visible, want_processes);
        bus.push(AppEvent::SysMonUpdated(Box::new(sample)));
    }

    pub fn collect_sample(
        &mut self,
        cfg: &Config,
        dashboard_visible: bool,
        want_processes: bool,
    ) -> SysMonSample {
        let elapsed = self.last_sample.elapsed().as_secs_f32().max(0.2);
        self.last_sample = Instant::now();

        if self.inventory.is_none() {
            self.inventory = Some(detect_hardware_inventory());
        }
        let inv = self.inventory.as_ref().unwrap();

        // Determine whether GPU counters or PDH counters are needed for this tick
        let need_gpu = (dashboard_visible && cfg.sysmon.is_card_enabled(SysCardKind::Gpu))
            || cfg.sysmon.compact_metrics.contains(&CompactSysMetric::Gpu);
        let need_disk = (dashboard_visible
            && cfg.sysmon.is_card_enabled(SysCardKind::Storage)
            && cfg.sysmon.perf_mode != SysMonPerfMode::Eco)
            || cfg.sysmon.compact_metrics.contains(&CompactSysMetric::Disk);
        let need_temp = (dashboard_visible
            && (cfg.sysmon.is_card_enabled(SysCardKind::Cpu)
                || cfg.sysmon.is_card_enabled(SysCardKind::Gpu)))
            || cfg.sysmon.compact_metrics.contains(&CompactSysMetric::Temp);
        let need_light_pdh = (dashboard_visible && cfg.sysmon.perf_mode != SysMonPerfMode::Eco)
            || need_disk
            || need_temp;

        if need_light_pdh && self.pdh.is_none() {
            self.pdh = PdhCollector::open();
        } else if !need_light_pdh && cfg.sysmon.perf_mode == SysMonPerfMode::Eco {
            // Eco mode avoids keeping PDH open when not needed
            self.pdh = None;
        }

        // 1. CPU Usage (%)
        let (idle, kernel, user) = read_sys_times();
        let d_idle = idle.saturating_sub(self.prev_idle) as f64;
        let d_kernel = kernel.saturating_sub(self.prev_kernel) as f64;
        let d_user = user.saturating_sub(self.prev_user) as f64;
        self.prev_idle = idle;
        self.prev_kernel = kernel;
        self.prev_user = user;
        let total_cpu_t = d_kernel + d_user;
        let cpu_pct = if total_cpu_t > 0.0 {
            (((total_cpu_t - d_idle) / total_cpu_t) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };

        // 2. RAM Usage & Available Memory
        let (ram_used_gb, ram_avail_gb, ram_total_gb, ram_pct) = read_ram_gb();

        // 3. Network Throughput
        let (nin, nout, net_lbl) = read_net_bytes();
        let d_in = nin.saturating_sub(self.prev_net_in) as f32;
        let d_out = nout.saturating_sub(self.prev_net_out) as f32;
        self.prev_net_in = nin;
        self.prev_net_out = nout;
        if !net_lbl.is_empty() {
            self.cached_net_label = net_lbl;
        }
        let net_down_kbps = (d_in / 1024.0) / elapsed;
        let net_up_kbps = (d_out / 1024.0) / elapsed;

        // 4. Battery & Power State
        let (battery_pct, battery_status, charging, ac_online, battery_life_secs, battery_saver) =
            read_power_status();

        // 5. Refresh Storage Drive Capacities (~every 12s) and Windows Power Plan (~every 6s)
        if self
            .last_drives_at
            .map(|t| t.elapsed().as_secs() >= 12)
            .unwrap_or(true)
        {
            self.cached_drives = read_fixed_drives();
            self.last_drives_at = Some(Instant::now());
        }
        if self
            .last_power_at
            .map(|t| t.elapsed().as_secs() >= 6)
            .unwrap_or(true)
        {
            self.cached_power_mode = read_active_power_mode(battery_saver);
            self.last_power_at = Some(Instant::now());
        }
        let primary_drive = self.cached_drives.first().cloned().unwrap_or_default();

        // 6. Lightweight PDH Counters (CPU Freq, Thermal Zone, Disk Activity — zero GPU wildcard!)
        let mut cpu_freq_ghz = None;
        let mut cpu_temp_c = None;
        let mut disk_active_pct = None;
        let mut disk_throughput_kbps = None;

        if let Some(ref mut pdh) = self.pdh {
            let primed = pdh.collect();

            if let Some(base_mhz) = pdh.read_scalar(pdh.cpu_freq) {
                let perf_pct = if primed {
                    pdh.read_scalar(pdh.cpu_perf).unwrap_or(100.0)
                } else {
                    100.0
                };
                let eff_mhz = (base_mhz * (perf_pct / 100.0)).clamp(200.0, 9500.0);
                cpu_freq_ghz = Some((eff_mhz / 1000.0) as f32);
            }

            let thermal_c = pdh.thermal;
            let mut best_temp: Option<f32> = None;
            pdh.read_array(thermal_c, |_inst, raw| {
                if let Some(c) = kelvin_or_decikelvin_to_c(raw) {
                    best_temp = Some(match best_temp {
                        Some(prev) => prev.max(c),
                        None => c,
                    });
                }
            });
            cpu_temp_c = best_temp;

            if primed {
                if let Some(dt) = pdh.read_scalar(pdh.disk_time) {
                    disk_active_pct = Some((dt as f32).clamp(0.0, 100.0));
                }
                if let Some(db) = pdh.read_scalar(pdh.disk_bytes) {
                    disk_throughput_kbps = Some((db / 1024.0).max(0.0) as f32);
                }
            }
        }

        if cpu_freq_ghz.is_none() {
            cpu_freq_ghz = read_cpu_freq_nt(inv.cpu_cores);
        }

        // 7. Ultra-fast kernel D3DKMT GPU statistics (zero PDH bloat, never wakes sleeping dGPU)
        let mut gpu_adapters = Vec::with_capacity(inv.gpus.len());
        let mut hero_fan_rpm: Option<u32> = None;
        let has_igpu = inv.gpus.iter().any(|g| !g.is_discrete);

        // Clone minimal GPU descriptors briefly to avoid borrow conflicts across self.prev_gpu_node_time
        let gpus_meta = inv.gpus.clone();
        let cpu_name = inv.cpu_name.clone();
        let cpu_cores = inv.cpu_cores;

        let now_gpu = Instant::now();
        let gpu_wall_100ns = self
            .last_gpu_sample
            .map(|t| (now_gpu.duration_since(t).as_secs_f64() * 10_000_000.0).max(1.0));
        if need_gpu {
            self.last_gpu_sample = Some(now_gpu);
        }

        let eco_mode = cfg.sysmon.perf_mode == SysMonPerfMode::Eco;
        for g in &gpus_meta {
            let sleep_guarded = g.is_discrete && has_igpu;
            if !need_gpu {
                gpu_adapters.push(GpuAdapterSummary {
                    name: short_gpu_name(&g.name),
                    util_pct: None,
                    vram_used_gb: None,
                    vram_total_gb: g.vram_total_gb,
                    temp_c: None,
                    temp_warn_c: None,
                    temp_crit_c: None,
                    sleeping: sleep_guarded,
                });
                continue;
            }
            let (util, vram_used, temp_c, warn_c, crit_c, fan_rpm) = query_adapter_d3dkmt(
                g.luid,
                sleep_guarded,
                eco_mode,
                gpu_wall_100ns,
                &mut self.prev_gpu_node_time,
            );
            let sleeping = sleep_guarded && util.map(|v| v < 0.5).unwrap_or(true);
            if !sleeping && hero_fan_rpm.is_none() {
                hero_fan_rpm = fan_rpm;
            }
            gpu_adapters.push(GpuAdapterSummary {
                name: short_gpu_name(&g.name),
                util_pct: util,
                vram_used_gb: vram_used,
                vram_total_gb: g.vram_total_gb,
                temp_c,
                temp_warn_c: warn_c,
                temp_crit_c: crit_c,
                sleeping,
            });
        }

        // Select hero GPU: honor manual GPU selection when valid, else active non-sleeping adapter
        let primary_gpu_idx = cfg
            .sysmon
            .selected_gpu
            .filter(|&i| i < gpu_adapters.len())
            .or_else(|| {
                gpu_adapters
                    .iter()
                    .position(|g| !g.sleeping && g.util_pct.unwrap_or(0.0) >= 0.5)
                    .or_else(|| gpu_adapters.iter().position(|g| !g.sleeping))
                    .or(if gpu_adapters.is_empty() { None } else { Some(0) })
            });

        let (
            gpu_name,
            gpu_present,
            gpu_sleeping,
            gpu_pct,
            gpu_temp_c,
            gpu_vram_used_gb,
            gpu_vram_total_gb,
            gpu_temp_warn_c,
            gpu_temp_crit_c,
        ) = if let Some(idx) = primary_gpu_idx {
            let g = &gpu_adapters[idx];
            (
                g.name.clone(),
                true,
                g.sleeping,
                g.util_pct,
                g.temp_c,
                g.vram_used_gb,
                Some(g.vram_total_gb),
                g.temp_warn_c,
                g.temp_crit_c,
            )
        } else {
            (String::new(), false, false, None, None, None, None, None, None)
        };

        // 8. On-Demand Top Resource-Consuming Processes (never run when overview/compact only!)
        let top_processes = if want_processes {
            Some(self.sample_top_processes(cpu_cores))
        } else {
            self.prev_proc_times.clear();
            self.last_proc_sample = None;
            None
        };

        let uptime_secs = unsafe { GetTickCount64() / 1000 };

        SysMonSample {
            cpu_name,
            cpu_cores,
            cpu_pct,
            cpu_freq_ghz,
            cpu_temp_c,
            ram_used_gb,
            ram_avail_gb,
            ram_total_gb,
            ram_pct,
            gpu_name,
            gpu_present,
            gpu_sleeping,
            gpu_pct,
            gpu_temp_c,
            gpu_vram_used_gb,
            gpu_vram_total_gb,
            gpu_temp_warn_c,
            gpu_temp_crit_c,
            active_gpu_idx: primary_gpu_idx,
            gpu_adapters,
            net_down_kbps,
            net_up_kbps,
            net_label: self.cached_net_label.clone(),
            disk_used_gb: primary_drive.used_gb,
            disk_total_gb: primary_drive.total_gb,
            disk_free_gb: primary_drive.free_gb,
            disk_pct: primary_drive.pct,
            disk_active_pct,
            disk_throughput_kbps,
            drives: self.cached_drives.clone(),
            battery_pct,
            battery_status,
            charging,
            ac_online,
            battery_life_secs,
            battery_saver,
            power_mode: self.cached_power_mode.clone(),
            uptime_secs,
            fan_rpm: hero_fan_rpm,
            top_processes,
        }
    }

    fn sample_top_processes(&mut self, cpu_cores: u32) -> Vec<ProcessSummary> {
        let now = Instant::now();
        let wall_secs = self
            .last_proc_sample
            .map(|t| now.duration_since(t).as_secs_f64().max(0.2))
            .unwrap_or(1.0);
        self.last_proc_sample = Some(now);

        if self.pid_scratch.len() < 1024 {
            self.pid_scratch.resize(1024, 0);
        }
        let mut bytes_returned = 0u32;
        unsafe {
            if !K32EnumProcesses(
                self.pid_scratch.as_mut_ptr(),
                (self.pid_scratch.len() * 4) as u32,
                &mut bytes_returned,
            )
            .as_bool()
            {
                return Vec::new();
            }
        }
        let count = (bytes_returned as usize / 4).min(self.pid_scratch.len());
        let mut new_times: HashMap<u32, u64> = HashMap::with_capacity(count.min(256));
        let mut results: Vec<ProcessSummary> = Vec::with_capacity(64);
        let cores = cpu_cores.max(1) as f64;
        let mut path_buf = [0u16; 260];

        for &pid in &self.pid_scratch[..count] {
            if pid == 0 || pid == 4 {
                continue;
            }
            unsafe {
                let Ok(handle) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                    false,
                    pid,
                ) else {
                    continue;
                };

                let mut create = FILETIME::default();
                let mut exit = FILETIME::default();
                let mut kernel = FILETIME::default();
                let mut user = FILETIME::default();
                let mut cpu_pct = 0.0f32;
                if GetProcessTimes(handle, &mut create, &mut exit, &mut kernel, &mut user).is_ok() {
                    let t100ns = ft_to_u64(kernel).saturating_add(ft_to_u64(user));
                    new_times.insert(pid, t100ns);
                    if let Some(&prev) = self.prev_proc_times.get(&pid) {
                        let dt_sec = t100ns.saturating_sub(prev) as f64 / 10_000_000.0;
                        cpu_pct = ((dt_sec / (wall_secs * cores)) * 100.0).clamp(0.0, 100.0) as f32;
                    }
                }

                let mut pmc = PROCESS_MEMORY_COUNTERS::default();
                pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                let mem_mb = if GetProcessMemoryInfo(handle, &mut pmc, pmc.cb).is_ok() {
                    (pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)) as f32
                } else {
                    0.0
                };

                let mut len = path_buf.len() as u32;
                let name = if QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_WIN32,
                    PWSTR(path_buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok()
                    && len > 0
                {
                    let full = String::from_utf16_lossy(&path_buf[..len as usize]);
                    full.rsplit('\\')
                        .next()
                        .unwrap_or(&full)
                        .trim_end_matches(".exe")
                        .trim_end_matches(".EXE")
                        .to_string()
                } else {
                    format!("PID {}", pid)
                };

                let _ = CloseHandle(handle);

                if mem_mb >= 4.0 || cpu_pct >= 0.2 {
                    results.push(ProcessSummary {
                        pid,
                        name,
                        cpu_pct,
                        mem_mb,
                    });
                }
            }
        }

        self.prev_proc_times = new_times;
        results.sort_by(|a, b| {
            let sa = a.cpu_pct * 4.0 + a.mem_mb * 0.015;
            let sb = b.cpu_pct * 4.0 + b.mem_mb * 0.015;
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(6);
        results
    }
}

unsafe fn add_counter(query: isize, path: &str) -> Option<isize> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut counter: isize = 0;
    if PdhAddEnglishCounterW(query, PCWSTR(wide.as_ptr()), 0, &mut counter) == 0 {
        Some(counter)
    } else {
        None
    }
}

unsafe fn pwstr_to_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.0.add(len) != 0 {
        len += 1;
        if len > 512 {
            break;
        }
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr.0, len))
}

fn kelvin_or_decikelvin_to_c(raw: f64) -> Option<f32> {
    if !raw.is_finite() || raw <= 10.0 {
        return None;
    }
    let c = if raw > 2000.0 {
        raw * 0.1 - 273.15
    } else if raw > 180.0 {
        raw - 273.15
    } else {
        raw
    };
    if (5.0..=125.0).contains(&c) {
        Some(c as f32)
    } else {
        None
    }
}

fn detect_hardware_inventory() -> HardwareInventory {
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    let cpu_name = read_cpu_brand_string();
    let gpus = detect_dxgi_gpus();
    HardwareInventory {
        cpu_name,
        cpu_cores,
        gpus,
    }
}

fn read_cpu_brand_string() -> String {
    let subkey: Vec<u16> = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0\0"
        .encode_utf16()
        .collect();
    let value: Vec<u16> = "ProcessorNameString\0".encode_utf16().collect();
    let mut buf = [0u16; 128];
    let mut bytes = (buf.len() * 2) as u32;
    unsafe {
        let res = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut bytes),
        );
        if res == ERROR_SUCCESS && bytes >= 2 {
            let n = (bytes as usize / 2).saturating_sub(1).min(buf.len());
            let raw = String::from_utf16_lossy(&buf[..n]);
            return shorten_cpu_name(&raw);
        }
    }
    "Processor".to_string()
}

fn shorten_cpu_name(raw: &str) -> String {
    let cleaned = raw
        .replace("(TM)", "")
        .replace("(R)", "")
        .replace("(tm)", "")
        .replace("(r)", "")
        .replace("with Radeon Graphics", "")
        .replace("Processor", "")
        .replace("CPU", "");
    let compact: Vec<&str> = cleaned.split_whitespace().collect();
    if compact.is_empty() {
        return "Processor".to_string();
    }
    // Trim trailing clock suffix like "@ 3.40GHz"
    let trimmed: Vec<&str> = compact
        .into_iter()
        .take_while(|&tok| tok != "@")
        .collect();
    trimmed.join(" ")
}

fn short_gpu_name(raw: &str) -> String {
    raw.replace("NVIDIA ", "")
        .replace("GeForce ", "")
        .replace("AMD ", "")
        .replace("Laptop GPU", "")
        .replace("Graphics", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Enumerates DXGI adapter descriptors ONLY without creating a D3D device,
/// ensuring sleeping discrete GPUs remain powered down.
fn detect_dxgi_gpus() -> Vec<DetectedGpu> {
    let mut list = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return list;
        };
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            if let Ok(desc) = adapter.GetDesc1() {
                if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                    continue;
                }
                let end = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end]);
                let vram_total_gb =
                    (desc.DedicatedVideoMemory as f64 / (1024.0 * 1024.0 * 1024.0)) as f32;
                let is_discrete = desc.DedicatedVideoMemory >= 2_147_483_648
                    || desc.VendorId == 0x10DE;
                list.push(DetectedGpu {
                    name,
                    luid: desc.AdapterLuid,
                    vram_total_gb,
                    is_discrete,
                });
            }
        }
    }
    list
}

#[inline]
pub fn should_query_dgpu_sensors(sleep_guarded: bool, util_pct: Option<f32>, eco_mode: bool) -> bool {
    if sleep_guarded && util_pct.map(|u| u < 0.5).unwrap_or(true) {
        return false;
    }
    if eco_mode && util_pct.is_none() {
        return false;
    }
    true
}

fn wddm_temp_to_c(raw: u32) -> Option<f32> {
    if raw == 0 {
        return None;
    }
    let t = raw as f32;
    let c = if t > 2000.0 {
        t * 0.1 - 273.15
    } else if t > 180.0 {
        t * 0.1
    } else {
        t
    };
    if (10.0..=125.0).contains(&c) {
        Some(c)
    } else {
        None
    }
}

/// Queries WDDM kernel statistics directly via D3DKMTQueryStatistics (sub-millisecond, zero PDH overhead).
/// Skips physical-adapter performance/thermal queries for sleeping hybrid dGPUs so they stay powered down.
fn query_adapter_d3dkmt(
    luid: LUID,
    sleep_guarded_dgpu: bool,
    eco_mode: bool,
    wall_100ns: Option<f64>,
    prev_nodes: &mut HashMap<(u64, u32), i64>,
) -> (Option<f32>, Option<f32>, Option<f32>, Option<f32>, Option<f32>, Option<u32>) {
    let luid_key = ((luid.HighPart as u32 as u64) << 32) | (luid.LowPart as u64);
    unsafe {
        let qs = D3DKMT_QUERYSTATISTICS {
            Type: D3DKMT_QUERYSTATISTICS_ADAPTER,
            AdapterLuid: luid,
            ..Default::default()
        };
        if D3DKMTQueryStatistics(&qs).is_err() {
            return (None, None, None, None, None, None);
        }
        let info = qs.QueryResult.AdapterInformation;
        let node_count = info.NodeCount.min(32);
        let seg_count = info.NbSegments.min(32);

        // Node running-time utilization (in-memory DxgKrnl stats, never wakes dGPU)
        let mut max_util: Option<f32> = None;
        for nid in 0..node_count {
            let mut nq = D3DKMT_QUERYSTATISTICS {
                Type: D3DKMT_QUERYSTATISTICS_NODE,
                AdapterLuid: luid,
                ..Default::default()
            };
            nq.Anonymous.QueryNode.NodeId = nid;
            if D3DKMTQueryStatistics(&nq).is_ok() {
                let rt = nq.QueryResult.NodeInformation.GlobalInformation.RunningTime;
                if let Some(&prev) = prev_nodes.get(&(luid_key, nid)) {
                    if let Some(w) = wall_100ns {
                        let d = rt.saturating_sub(prev).max(0) as f64;
                        let pct = ((d / w) * 100.0).clamp(0.0, 100.0) as f32;
                        max_util = Some(max_util.map(|m| m.max(pct)).unwrap_or(pct));
                    }
                }
                prev_nodes.insert((luid_key, nid), rt);
            }
        }

        // Dedicated VRAM segment residency (Aperture == 0 means local VRAM, not system aperture)
        let mut vram_bytes: u64 = 0;
        let mut saw_seg = false;
        for sid in 0..seg_count {
            let mut sq = D3DKMT_QUERYSTATISTICS {
                Type: D3DKMT_QUERYSTATISTICS_SEGMENT,
                AdapterLuid: luid,
                ..Default::default()
            };
            sq.Anonymous.QuerySegment.SegmentId = sid;
            if D3DKMTQueryStatistics(&sq).is_ok() {
                let seg = sq.QueryResult.SegmentInformation;
                if seg.Aperture == 0 {
                    saw_seg = true;
                    vram_bytes = vram_bytes.saturating_add(seg.BytesResident);
                }
            }
        }
        let vram_used_gb = if saw_seg {
            Some((vram_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) as f32)
        } else {
            None
        };

        // Guard sleeping dGPUs: never query PhysicalAdapter PerfData while dGPU is idle/sleeping
        let mut temp_c = None;
        let mut temp_warn_c = None;
        let mut temp_crit_c = None;
        let mut fan_rpm = None;
        if should_query_dgpu_sensors(sleep_guarded_dgpu, max_util, eco_mode) {
            let mut pq = D3DKMT_QUERYSTATISTICS {
                Type: D3DKMT_QUERYSTATISTICS_PHYSICAL_ADAPTER,
                AdapterLuid: luid,
                ..Default::default()
            };
            pq.Anonymous.QueryPhysAdapter.PhysicalAdapterIndex = 0;
            if D3DKMTQueryStatistics(&pq).is_ok() {
                let phys = pq.QueryResult.PhysAdapterInformation;
                let perf = phys.AdapterPerfData;
                let caps = phys.AdapterPerfDataCaps;
                temp_c = wddm_temp_to_c(perf.Temperature);
                temp_warn_c = wddm_temp_to_c(caps.TemperatureWarning).filter(|&t| t >= 45.0);
                temp_crit_c = wddm_temp_to_c(caps.TemperatureMax).filter(|&t| t >= 55.0);
                if perf.FanRPM > 50 && perf.FanRPM < 15000 {
                    fan_rpm = Some(perf.FanRPM);
                }
            }
        }

        (max_util, vram_used_gb, temp_c, temp_warn_c, temp_crit_c, fan_rpm)
    }
}

fn read_cpu_freq_nt(cores: u32) -> Option<f32> {
    let n = cores.max(1) as usize;
    let mut infos = vec![ProcessorPowerInfo::default(); n];
    let byte_len = (infos.len() * std::mem::size_of::<ProcessorPowerInfo>()) as u32;
    unsafe {
        let status = CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(infos.as_mut_ptr() as *mut _),
            byte_len,
        );
        if status.0 == 0 && !infos.is_empty() {
            let sum_mhz: u64 = infos.iter().map(|i| i.current_mhz as u64).sum();
            let avg = sum_mhz as f64 / infos.len() as f64;
            if avg > 100.0 {
                return Some((avg / 1000.0) as f32);
            }
        }
    }
    None
}

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_sys_times() -> (u64, u64, u64) {
    unsafe {
        let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).is_ok() {
            return (ft_to_u64(i), ft_to_u64(k), ft_to_u64(u));
        }
    }
    (0, 0, 0)
}

fn read_ram_gb() -> (f32, f32, f32, f32) {
    unsafe {
        let mut ms = MEMORYSTATUSEX::default();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            let total = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let avail = ms.ullAvailPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let used = (total - avail).max(0.0);
            let pct = if total > 0.0 {
                ((used / total) * 100.0).clamp(0.0, 100.0) as f32
            } else {
                ms.dwMemoryLoad as f32
            };
            return (used as f32, avail as f32, total as f32, pct);
        }
    }
    (0.0, 0.0, 0.0, 0.0)
}

fn read_net_bytes() -> (u64, u64, String) {
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).is_ok() && !table.is_null() {
            let tbl = &*table;
            let rows = std::slice::from_raw_parts(tbl.Table.as_ptr(), tbl.NumEntries as usize);
            let mut in_b = 0u64;
            let mut out_b = 0u64;
            let mut label = String::new();
            let mut best_traffic = 0u64;
            for r in rows {
                // Skip loopback (type 24)
                if r.Type != 24 {
                    in_b = in_b.saturating_add(r.InOctets);
                    out_b = out_b.saturating_add(r.OutOctets);
                    // OperStatus 1 == Up; MediaType 71 == Wi-Fi, 6 == Ethernet
                    let tot = r.InOctets.saturating_add(r.OutOctets);
                    if r.OperStatus.0 == 1 && tot >= best_traffic {
                        best_traffic = tot;
                        label = if r.Type == 71 {
                            "Wi-Fi".to_string()
                        } else if r.Type == 6 {
                            "Eth".to_string()
                        } else {
                            let end = r.Alias.iter().position(|&c| c == 0).unwrap_or(r.Alias.len());
                            let raw = String::from_utf16_lossy(&r.Alias[..end]);
                            if raw.to_ascii_lowercase().contains("wi-fi") || raw.to_ascii_lowercase().contains("wlan") {
                                "Wi-Fi".to_string()
                            } else if !raw.is_empty() {
                                raw.chars().take(10).collect()
                            } else {
                                "Link".to_string()
                            }
                        };
                    }
                }
            }
            FreeMibTable(table as *const _);
            return (in_b, out_b, label);
        }
    }
    (0, 0, String::new())
}

fn read_fixed_drives() -> Vec<DriveSummary> {
    let mut drives = Vec::new();
    let mut buf = [0u16; 256];
    unsafe {
        let len = GetLogicalDriveStringsW(Some(&mut buf));
        if len == 0 {
            return drives;
        }
        let slice = &buf[..(len as usize).min(buf.len())];
        for part in slice.split(|&c| c == 0) {
            if part.is_empty() {
                continue;
            }
            let mut z: Vec<u16> = part.to_vec();
            z.push(0);
            // DRIVE_FIXED == 3
            if GetDriveTypeW(PCWSTR(z.as_ptr())) != 3 {
                continue;
            }
            let mut avail_caller = 0u64;
            let mut total_bytes = 0u64;
            let mut total_free = 0u64;
            if GetDiskFreeSpaceExW(
                PCWSTR(z.as_ptr()),
                Some(&mut avail_caller),
                Some(&mut total_bytes),
                Some(&mut total_free),
            )
            .is_ok()
                && total_bytes > 0
            {
                let total_gb = (total_bytes as f64 / (1024.0 * 1024.0 * 1024.0)) as f32;
                let free_gb = (total_free as f64 / (1024.0 * 1024.0 * 1024.0)) as f32;
                let used_gb = (total_gb - free_gb).max(0.0);
                let pct = ((used_gb / total_gb) * 100.0).clamp(0.0, 100.0);
                let letter = String::from_utf16_lossy(part).trim_end_matches('\\').to_string();
                drives.push(DriveSummary {
                    letter,
                    used_gb,
                    total_gb,
                    free_gb,
                    pct,
                });
            }
        }
    }
    drives
}

pub(crate) fn read_power_status() -> (Option<u8>, BatteryStatus, bool, bool, Option<u32>, bool) {
    unsafe {
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_ok() {
            let no_battery = (sps.BatteryFlag & 128) != 0 || sps.BatteryLifePercent > 100;
            if no_battery {
                let ac_online = sps.ACLineStatus == 1;
                let saver = sps.SystemStatusFlag == 1;
                return (None, BatteryStatus::NoBattery, false, ac_online, None, saver);
            }
            let pct = sps.BatteryLifePercent;
            let ac_online = sps.ACLineStatus == 1;
            let flag_charging = (sps.BatteryFlag & 8) != 0;
            let status = if ac_online {
                if flag_charging {
                    BatteryStatus::Charging
                } else if pct >= 98 {
                    BatteryStatus::FullOnAc
                } else {
                    BatteryStatus::PluggedIdle
                }
            } else {
                BatteryStatus::Discharging
            };
            let charging = matches!(status, BatteryStatus::Charging);
            let life = if !ac_online && sps.BatteryLifeTime != u32::MAX && sps.BatteryLifeTime > 0 {
                Some(sps.BatteryLifeTime)
            } else {
                None
            };
            let saver = sps.SystemStatusFlag == 1;
            return (Some(pct), status, charging, ac_online, life, saver);
        }
    }
    (None, BatteryStatus::NoBattery, false, true, None, false)
}

fn read_active_power_mode(battery_saver: bool) -> String {
    if battery_saver {
        return "Energy Saver".to_string();
    }
    unsafe {
        let mut scheme_ptr: *mut windows::core::GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut scheme_ptr) == ERROR_SUCCESS && !scheme_ptr.is_null() {
            let mut bytes = 0u32;
            let _ = PowerReadFriendlyName(None, Some(scheme_ptr), None, None, None, &mut bytes);
            let mut out = String::new();
            if bytes >= 2 && bytes <= 512 {
                let mut buf = vec![0u8; bytes as usize];
                if PowerReadFriendlyName(
                    None,
                    Some(scheme_ptr),
                    None,
                    None,
                    Some(buf.as_mut_ptr()),
                    &mut bytes,
                ) == ERROR_SUCCESS
                {
                    let u16_slice = std::slice::from_raw_parts(
                        buf.as_ptr() as *const u16,
                        (bytes as usize) / 2,
                    );
                    let end = u16_slice.iter().position(|&c| c == 0).unwrap_or(u16_slice.len());
                    out = String::from_utf16_lossy(&u16_slice[..end]);
                }
            }
            let _ = LocalFree(HLOCAL(scheme_ptr as *mut _));
            if !out.is_empty() {
                return out;
            }
        }
    }
    "Balanced".to_string()
}

pub fn read_battery() -> (Option<u8>, bool) {
    let (pct, _, chg, _, _, _) = read_power_status();
    (pct, chg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::types::{RingHistory, SysMonView};

    #[test]
    fn ring_buffer_fixed_capacity_and_ordering() {
        let mut ring: RingHistory<4> = RingHistory::default();
        assert_eq!(ring.len(), 0);
        for v in [10.0, 20.0, 30.0, 40.0, 50.0, 60.0] {
            ring.push(v);
        }
        assert_eq!(ring.len(), 4);
        let mut out = [0.0f32; 4];
        let n = ring.copy_ordered(&mut out);
        assert_eq!(n, 4);
        assert_eq!(out, [30.0, 40.0, 50.0, 60.0]);
    }

    #[test]
    fn adaptive_sampling_suspends_when_hidden_and_respects_modes_and_gaming() {
        let mut cfg = Config::default();
        cfg.modules.sysmon = true;
        cfg.sysmon.perf_mode = SysMonPerfMode::Balanced;

        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, true, false, false, false),
            Some(1000)
        );
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, false, true, false, false),
            Some(2000)
        );
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, false, false, false, false),
            None
        );
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, true, true, true, false),
            None
        );

        // Fullscreen gaming throttles interval down to >= 3000ms (or suspends when hidden)
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, true, false, false, true),
            Some(3000)
        );
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, false, false, false, true),
            None
        );

        cfg.sysmon.perf_mode = SysMonPerfMode::Eco;
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, true, false, false, false),
            Some(2500)
        );

        cfg.sysmon.perf_mode = SysMonPerfMode::RealTime;
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, true, false, false, false),
            Some(500)
        );

        cfg.modules.sysmon = false;
        assert_eq!(
            SysMonSampler::desired_interval_ms(&cfg, true, true, false, false),
            None
        );
    }

    #[test]
    fn sleeping_dgpu_guard_and_card_reordering() {
        // Never wake a sleeping discrete GPU
        assert!(!should_query_dgpu_sensors(true, None, false));
        assert!(!should_query_dgpu_sensors(true, Some(0.1), false));
        assert!(should_query_dgpu_sensors(true, Some(12.0), false));
        assert!(should_query_dgpu_sensors(false, Some(0.0), false));

        // Card ordering & enable/disable preservation
        let mut sc = crate::core::config::SysMonConfig::default();
        assert_eq!(sc.enabled_cards().len(), 6);
        sc.move_card(SysCardKind::Ram, -1);
        assert_eq!(sc.enabled_cards()[1], SysCardKind::Ram);
        sc.hide_card(SysCardKind::Battery);
        assert_eq!(sc.enabled_cards().len(), 5);
        assert!(!sc.is_card_enabled(SysCardKind::Battery));
        sc.restore_default_cards();
        assert_eq!(sc.enabled_cards().len(), 6);
    }

    #[test]
    fn disabled_and_unavailable_sensors_never_fabricate_zeros() {
        let mut view = SysMonView::default();
        assert!(!view.active);

        let sample = SysMonSample {
            cpu_pct: 22.5,
            cpu_temp_c: None,
            gpu_present: true,
            gpu_sleeping: true,
            gpu_pct: None,
            gpu_temp_c: None,
            battery_pct: None,
            fan_rpm: None,
            ..Default::default()
        };
        view.apply_sample(sample);
        assert!(view.active);
        assert_eq!(view.cpu_temp_c, None);
        assert_eq!(view.gpu_temp_c, None);
        assert_eq!(view.battery_pct, None);
        assert_eq!(view.fan_rpm, None);

        view.clear_live();
        assert!(!view.active);
        assert_eq!(view.cpu_hist.len(), 0);
    }
}
