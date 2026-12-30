use serde::Serialize;

use crate::cpu_profile::{self, AutoChoice, CpuInfo, Profile};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    /// 1-based monitor index matching `LARP_DISPLAY` (primary first, then `(left, top)`).
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub gpu: Option<String>,
    pub display_width: Option<u32>,
    pub display_height: Option<u32>,
    pub monitors: Vec<MonitorInfo>,
    pub estimated_vram_mib: Option<i64>,
    pub(crate) vendor_id: Option<u32>,
    pub vram_bytes: Option<usize>,
    /// DXGI local-memory budget the OS grants this process (`QueryVideoMemoryInfo`).
    pub vram_budget_bytes: Option<u64>,
    pub ram_bytes: Option<u64>,
    pub logical_cores: usize,
    pub os: String,
    /// Whether to suggest Windows' Developer Mode (`devmode.rs`).
    pub developer_mode_tip: bool,
    pub cpu: CpuInfo,
    pub cpu_auto: AutoChoice,
    pub cpu_profiles: Vec<Profile>,
}

// Adapted from VK 94ca6b8 (GPL-3.0-or-later). Match larp-ultrawide's
// physical primary screen size even when Windows display scaling is active.
#[cfg(windows)]
fn primary_display() -> Option<(u32, u32)> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
        fn SetThreadDpiAwarenessContext(context: isize) -> isize;
    }
    // SAFETY: use the documented per-monitor V2 context and restore it on this thread.
    unsafe {
        let previous = SetThreadDpiAwarenessContext(-4);
        let (w, h) = (GetSystemMetrics(0), GetSystemMetrics(1));
        if previous != 0 {
            SetThreadDpiAwarenessContext(previous);
        }
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    }
}

#[cfg(not(windows))]
fn primary_display() -> Option<(u32, u32)> {
    None
}

#[derive(Clone, Debug)]
struct RawMonitor {
    name: String,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    primary: bool,
}

fn sort_monitors(mut raw: Vec<RawMonitor>) -> Vec<MonitorInfo> {
    raw.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| a.left.cmp(&b.left))
            .then_with(|| a.top.cmp(&b.top))
            .then_with(|| a.name.cmp(&b.name))
    });
    raw.into_iter()
        .enumerate()
        .map(|(i, m)| MonitorInfo {
            index: i + 1,
            name: m.name,
            width: m.width,
            height: m.height,
            primary: m.primary,
        })
        .collect()
}

#[cfg(windows)]
fn enumerate_monitors() -> Vec<MonitorInfo> {
    const MONITORINFOF_PRIMARY: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfoExW {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
        sz_device: [u16; 32],
    }

    #[repr(C)]
    struct DisplayDeviceW {
        cb: u32,
        device_name: [u16; 32],
        device_string: [u16; 128],
        state_flags: u32,
        device_id: [u16; 128],
        device_key: [u16; 128],
    }

    type MonitorEnumProc = unsafe extern "system" fn(isize, isize, *mut Rect, isize) -> i32;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetThreadDpiAwarenessContext(context: isize) -> isize;
        fn EnumDisplayMonitors(
            hdc: isize,
            lprc_clip: *const Rect,
            lpfn_enum: MonitorEnumProc,
            dw_data: isize,
        ) -> i32;
        fn GetMonitorInfoW(hmonitor: isize, lpmi: *mut MonitorInfoExW) -> i32;
        fn EnumDisplayDevicesW(
            lp_device: *const u16,
            i_dev_num: u32,
            lp_display_device: *mut DisplayDeviceW,
            dw_flags: u32,
        ) -> i32;
    }

    fn utf16_z(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len]).trim().to_owned()
    }

    unsafe extern "system" fn callback(
        hmonitor: isize,
        _hdc: isize,
        _rect: *mut Rect,
        lparam: isize,
    ) -> i32 {
        let mut info = MonitorInfoExW {
            cb_size: std::mem::size_of::<MonitorInfoExW>() as u32,
            rc_monitor: Rect::default(),
            rc_work: Rect::default(),
            dw_flags: 0,
            sz_device: [0; 32],
        };
        if unsafe { GetMonitorInfoW(hmonitor, &mut info) } == 0 {
            return 1;
        }
        let width = info.rc_monitor.right.saturating_sub(info.rc_monitor.left).max(0) as u32;
        let height = info.rc_monitor.bottom.saturating_sub(info.rc_monitor.top).max(0) as u32;
        if width == 0 || height == 0 {
            return 1;
        }
        let raw_device = utf16_z(&info.sz_device);
        let fallback = raw_device
            .strip_prefix(r"\\.\")
            .unwrap_or(&raw_device)
            .to_owned();
        let mut dev = DisplayDeviceW {
            cb: std::mem::size_of::<DisplayDeviceW>() as u32,
            device_name: [0; 32],
            device_string: [0; 128],
            state_flags: 0,
            device_id: [0; 128],
            device_key: [0; 128],
        };
        let friendly = if unsafe { EnumDisplayDevicesW(info.sz_device.as_ptr(), 0, &mut dev, 0) } != 0 {
            let s = utf16_z(&dev.device_string);
            if s.is_empty()
                || s.eq_ignore_ascii_case("Generic PnP Monitor")
                || s.eq_ignore_ascii_case("Generic Non-PnP Monitor")
                || s.eq_ignore_ascii_case("Generic Monitor")
            {
                None
            } else {
                Some(s)
            }
        } else {
            None
        };
        let name = friendly.unwrap_or_else(|| {
            if fallback.is_empty() {
                "Display".to_owned()
            } else {
                fallback
            }
        });
        let out = unsafe { &mut *(lparam as *mut Vec<RawMonitor>) };
        out.push(RawMonitor {
            name,
            left: info.rc_monitor.left,
            top: info.rc_monitor.top,
            width,
            height,
            primary: (info.dw_flags & MONITORINFOF_PRIMARY) != 0,
        });
        1
    }

    let mut raw = Vec::new();
    // SAFETY: per-monitor V2 DPI awareness matches `primary_display()` and is restored on return.
    unsafe {
        let previous = SetThreadDpiAwarenessContext(-4);
        EnumDisplayMonitors(0, std::ptr::null(), callback, (&mut raw as *mut Vec<RawMonitor>) as isize);
        if previous != 0 {
            SetThreadDpiAwarenessContext(previous);
        }
    }
    sort_monitors(raw)
}

#[cfg(not(windows))]
fn enumerate_monitors() -> Vec<MonitorInfo> {
    Vec::new()
}

pub(crate) fn output_size(opt: &crate::LaunchOptions, display: Option<(u32, u32)>) -> String {
    if opt.resolution != crate::settings::DEFAULT {
        return opt.resolution.clone();
    }
    if let Some((w @ 640..=7680, h @ 360..=4320)) = display.filter(|_| opt.ultrawide) {
        return format!("{w}x{h}");
    }
    // Tequila leaves Auto unset on both consoles, without a preset clamp.
    if opt.console == "series-x" {
        "3840x2160"
    } else {
        "1920x1080"
    }
    .into()
}

fn finish(
    vendor_id: Option<u32>,
    gpu: Option<String>,
    vram_bytes: Option<usize>,
    vram_budget_bytes: Option<u64>,
    os: String,
) -> Hardware {
    let cpu = cpu_profile::detect();
    let ram = crate::config::host_ram();
    let monitors = enumerate_monitors();
    let display = primary_display().or_else(|| monitors.first().map(|m| (m.width, m.height)));
    Hardware {
        display_width: display.map(|d| d.0),
        display_height: display.map(|d| d.1),
        monitors,
        vendor_id,
        estimated_vram_mib: None,
        gpu,
        vram_bytes,
        vram_budget_bytes,
        ram_bytes: (ram > 0).then_some(ram),
        logical_cores: cpu.logical_cores,
        os,
        developer_mode_tip: false,
        cpu_auto: cpu_profile::auto_choice(&cpu),
        cpu_profiles: cpu_profile::profiles(&cpu),
        cpu,
    }
}

#[cfg(windows)]
pub fn detect() -> Hardware {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            Graphics::Dxgi::{
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
                DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
                DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter1, IDXGIAdapter3, IDXGIFactory1,
                IDXGIFactory6,
            },
            System::SystemInformation::OSVERSIONINFOW,
        },
        core::Interface,
    };

    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // DXGI fills the adapter descriptor and ntdll fills the sized version structure.
    let adapter = unsafe {
        CreateDXGIFactory1::<IDXGIFactory1>()
            .ok()
            .and_then(|factory| {
                let preferred = factory.cast::<IDXGIFactory6>().ok();
                (0..)
                    .map_while(|index| {
                        preferred
                            .as_ref()
                            .map_or_else(
                                || factory.EnumAdapters1(index),
                                |factory| {
                                    factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                                        index,
                                        DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                    )
                                },
                            )
                            .ok()
                    })
                    .filter_map(|adapter| adapter.GetDesc1().ok().map(|desc| (adapter, desc)))
                    .find(|(_, desc)| desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            })
    };
    let budget = adapter.as_ref().and_then(|(adapter, _)| {
        let adapter = adapter.cast::<IDXGIAdapter3>().ok()?;
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: node 0 exists on every adapter; `info` is a writable out value.
        unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }
            .ok()?;
        (info.Budget > 0).then_some(info.Budget)
    });
    let adapter = adapter.map(|(_, desc)| desc);
    let os = if unsafe { RtlGetVersion(&mut version) }.is_ok() {
        let name = if version.dwBuildNumber >= 22000 {
            "Windows 11"
        } else {
            "Windows"
        };
        format!(
            "{name} · {}.{}.{}",
            version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber
        )
    } else {
        "Windows".into()
    };
    finish(
        adapter.as_ref().map(|desc| desc.VendorId),
        adapter.as_ref().map(|desc| {
            String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .to_owned()
        }),
        adapter.map(|desc| desc.DedicatedVideoMemory),
        budget,
        os,
    )
}

#[cfg(not(windows))]
pub fn detect() -> Hardware {
    finish(None, None, None, None, std::env::consts::OS.to_owned())
}

#[test]
fn auto_ultrawide_budgets_native_pixels_and_preserves_explicit_modes() {
    use crate::{Config, budget, settings::Values};
    let mut hw = finish(Some(0x10de), None, Some(10 << 30), None, String::new());
    let mut cfg = Config::default();
    let values = Values::new();
    for (console, fallback) in [("series-s", "1920x1080"), ("series-x", "3840x2160")] {
        cfg.launch.console = console.into();
        for (w, h) in [(3840, 1600), (5120, 2160), (5120, 1440), (2560, 1080)] {
            hw.display_width = Some(w);
            hw.display_height = Some(h);
            let display = Some((w, h));
            cfg.launch.ultrawide = true;
            cfg.launch.resolution = crate::settings::DEFAULT.into();
            let auto = budget::estimate(&hw, &cfg, &values);
            let native = format!("{w}x{h}");
            assert_eq!(output_size(&cfg.launch, display), native);
            assert_eq!(output_size(&cfg.launch, None), fallback);
            assert_eq!(output_size(&cfg.launch, Some((7681, 2160))), fallback);
            cfg.launch.ultrawide = false;
            assert_eq!(output_size(&cfg.launch, display), fallback);
            cfg.launch.resolution = native;
            assert_eq!(auto, budget::estimate(&hw, &cfg, &values));
            cfg.launch.ultrawide = true;
            cfg.launch.resolution = "3440x1440".into();
            assert_eq!(output_size(&cfg.launch, display), "3440x1440");
            assert_ne!(auto, budget::estimate(&hw, &cfg, &values));
        }
    }
}

#[test]
fn monitors_sort_primary_first_then_left_to_right_and_top_to_bottom() {
    let raw = vec![
        RawMonitor { name: "Right".into(), left: 2560, top: 0, width: 1920, height: 1080, primary: false },
        RawMonitor { name: "LeftBottom".into(), left: -1920, top: 1080, width: 1920, height: 1080, primary: false },
        RawMonitor { name: "LeftTop".into(), left: -1920, top: 0, width: 1920, height: 1080, primary: false },
        RawMonitor { name: "Main".into(), left: 0, top: 0, width: 2560, height: 1440, primary: true },
    ];
    let sorted = sort_monitors(raw);
    assert_eq!(sorted.len(), 4);
    assert_eq!(
        sorted.iter().map(|m| (m.index, m.name.as_str(), m.primary)).collect::<Vec<_>>(),
        vec![
            (1, "Main", true),
            (2, "LeftTop", false),
            (3, "LeftBottom", false),
            (4, "Right", false),
        ]
    );
}

#[test]
fn hardware_serializes_vendor_id_and_monitors_in_camel_case() {
    let mut hw = finish(
        Some(0x1002),
        Some("AMD Radeon RX 6800".into()),
        Some(16usize << 30),
        None,
        "Windows 11".into(),
    );
    hw.monitors = vec![MonitorInfo {
        index: 1,
        name: "Main Monitor".into(),
        width: 2560,
        height: 1440,
        primary: true,
    }];
    let json = serde_json::to_value(&hw).unwrap();
    assert_eq!(json["vendorId"], 0x1002);
    assert_eq!(json["monitors"][0]["index"], 1);
    assert_eq!(json["monitors"][0]["name"], "Main Monitor");
    assert_eq!(json["monitors"][0]["primary"], true);
}
