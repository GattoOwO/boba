//! Diagnostic and fallback detour for the title's spatial audio endpoint
//! initializer (`larp_game::hooks::SpatialAudioInit`, `0x1E7_F580` on 1.0.2.1).
//!
//! On setups where the default playback device is a virtual audio router (such
//! as SteelSeries GG Sonar, #2451) or rejects `ISpatialAudioClient` (#3044),
//! the title's initializer returns 0, leaving `manager+0x52C == 0` and running
//! completely silent.
//!
//! The title passes `headphones = 1` for every endpoint, which turns a 5.1/7.1
//! receiver into two-channel headphone output. The flag is therefore derived
//! from the endpoint before the first call ([`effective_headphones`]);
//! `LARP_AUDIO_HEADPHONES=auto|0|1` overrides it.
//!
//! Try the original initializer first. On failure, check which endpoints can
//! enumerate spatial formats and let the title select the actual format.
//! Retry the selected endpoint in stereo, then try other active outputs in
//! form-factor order. A failed stereo retry restores the original flag.
//!
//! Adapted from larpcity/larp v1.3.0 (#3179 and #3794).

use std::cmp::Reverse;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Signature of the title's spatial audio initializer (`0x1E7_F580` on 1.0.2.1).
///
/// Register layout verified from disassembly:
/// - `rcx`: `this`
/// - `rdx`: `IMMDevice*`
/// - `r8d`: `headphones` flag (`0` or `1`)
/// - `r9d`: `device_changed` flag (`0` or `1`)
/// - `[rsp+0x28]`: `config` pointer
/// - `eax`: `1` on success, `0` on failure
type SpatialInitFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, *const c_void) -> u32;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FORCE_STEREO_ADDR: AtomicUsize = AtomicUsize::new(0);

/// Installs the detour for [`larp_game::hooks::SpatialAudioInit`] before any
/// title thread runs.
///
/// # Safety
/// `base` is the mapped title image matching `spec`, and no title thread is
/// running yet.
pub unsafe fn install(
    base: usize,
    spec: &larp_game::hooks::SpatialAudioInit,
) -> Result<(), larp_loader::DetourError> {
    FORCE_STEREO_ADDR.store(base + spec.force_stereo_rva, Ordering::Release);
    // SAFETY: caller guarantees `base` matches `spec` and no title code runs yet.
    unsafe {
        larp_loader::detour(
            base + spec.init.rva,
            spec.init.entry,
            spec.init.rip_relative,
            hook_spatial_init as *const () as usize,
            &ORIGINAL,
        )
    }
}

/// Summary of an active render endpoint used by the pure candidate selector.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidateInfo {
    /// Index in the list of successfully retrieved devices.
    index: usize,
    /// Endpoint ID (`IMMDevice::GetId`), if readable.
    id: Option<String>,
    /// Friendly name (`PKEY_Device_FriendlyName`), if readable.
    friendly_name: Option<String>,
    /// `EndpointFormFactor` (`PKEY_AudioEndpoint_FormFactor`), if readable.
    form_factor: Option<u32>,
    /// Whether `Activate(ISpatialAudioClient)` and format enumeration succeeded.
    spatial_ok: bool,
    /// Number of formats returned by `IAudioFormatEnumerator::GetCount`.
    format_count: u32,
}

/// Priority tier for Windows `EndpointFormFactor` values.
///
/// Lower values are preferred:
/// - `0`: `Headphones` (3), `Headset` (5)
/// - `1`: `Speakers` (1)
/// - `2`: Other known physical outputs (`LineLevel` 2, `Handset` 6,
///   `UnknownDigitalPassthrough` 7, `SPDIF` 8, `DigitalAudioDisplayDevice` 9)
/// - `3`: `RemoteNetworkDevice` (0), `UnknownFormFactor` (10), unreadable, or
///   virtual endpoints
fn form_factor_rank(form_factor: Option<u32>) -> u8 {
    match form_factor {
        Some(3 | 5) => 0,
        Some(1) => 1,
        Some(2 | 6 | 7 | 8 | 9) => 2,
        _ => 3,
    }
}

/// Maps `EndpointFormFactor` to the title's `headphones` argument (`r8d`),
/// preserving `original_headphones` when the form factor is unknown/unreadable.
fn headphones_flag_for_form_factor(form_factor: Option<u32>, original_headphones: u32) -> u32 {
    match form_factor {
        Some(3 | 5) => 1,
        Some(1 | 2 | 7 | 8 | 9) => 0,
        _ => original_headphones,
    }
}

/// Parses `LARP_AUDIO_HEADPHONES`: `1` forces headphones, `0` forces speakers,
/// and anything else (`auto`) goes by the endpoint.
fn headphones_override(value: Option<&str>) -> Option<bool> {
    match value.map(str::trim) {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    }
}

/// What decides whether an endpoint is worn on the head.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct EndpointKind {
    /// `EndpointFormFactor`, if readable.
    form_factor: Option<u32>,
    /// `nChannels` of the shared-mode mix format, if readable.
    channels: Option<u16>,
}

/// The `headphones` argument for an endpoint: the override, then the form
/// factor, then speakers if the mix format has more than two channels, then
/// the title's own value.
fn effective_headphones(forced: Option<bool>, kind: EndpointKind, title_headphones: u32) -> u32 {
    if let Some(forced) = forced {
        return u32::from(forced);
    }
    let unknown = if kind.channels.is_some_and(|channels| channels > 2) {
        0
    } else {
        title_headphones
    };
    headphones_flag_for_form_factor(kind.form_factor, unknown)
}

fn form_factor_name(form_factor: Option<u32>) -> &'static str {
    match form_factor {
        Some(0) => "RemoteNetworkDevice",
        Some(1) => "Speakers",
        Some(2) => "LineLevel",
        Some(3) => "Headphones",
        Some(4) => "Microphone",
        Some(5) => "Headset",
        Some(6) => "Handset",
        Some(7) => "UnknownDigitalPassthrough",
        Some(8) => "SPDIF",
        Some(9) => "DigitalAudioDisplayDevice",
        _ => "Unknown",
    }
}

/// Logs the detected endpoint and the chosen mode, once until they change: the
/// title repeats the call while it has no output.
fn log_mode(forced: Option<bool>, kind: EndpointKind, headphones: bool) {
    static LAST: Mutex<Option<(Option<bool>, EndpointKind, bool)>> = Mutex::new(None);
    let now = Some((forced, kind, headphones));
    let last = std::mem::replace(&mut *LAST.lock().unwrap_or_else(|e| e.into_inner()), now);
    if last != now {
        tracing::info!(
            form_factor = form_factor_name(kind.form_factor),
            form_factor_value = ?kind.form_factor,
            channels = ?kind.channels,
            mode = if headphones { "headphones" } else { "speakers" },
            setting = match forced {
                None => "auto",
                Some(false) => "0",
                Some(true) => "1",
            },
            "audio: endpoint form factor and output mode (LARP_AUDIO_HEADPHONES)"
        );
    }
}

/// Filters and orders active render endpoint candidates for spatial fallback.
///
/// Skips:
/// - the already-failed selected endpoint ID (if known)
/// - any endpoint that failed `ISpatialAudioClient` activation or reported 0
///   supported audio object formats
///
/// Orders viable endpoints by:
/// 1. Physical form factor tier (`Headphones`/`Headset` -> `Speakers` ->
///    other physical outputs -> `UnknownFormFactor`/virtual)
/// 2. Higher supported spatial format count first
/// 3. Original enumeration index as a deterministic tie-breaker
fn rank_fallback_candidates(candidates: &[CandidateInfo], failed_id: Option<&str>) -> Vec<usize> {
    let mut viable: Vec<&CandidateInfo> = candidates
        .iter()
        .filter(|c| c.spatial_ok && c.format_count > 0)
        .filter(|c| match (failed_id, c.id.as_deref()) {
            (Some(bad), Some(id)) => !id.eq_ignore_ascii_case(bad),
            _ => true,
        })
        .collect();
    viable.sort_by_key(|c| {
        (
            form_factor_rank(c.form_factor),
            Reverse(c.format_count),
            c.index,
        )
    });
    viable.into_iter().map(|c| c.index).collect()
}

/// Temporarily sets `*force_stereo_ptr = 1` when it is currently `0`, runs
/// `call`, and restores the previous byte if `call` fails (`ret & 0xFF == 0`).
///
/// Returns `0` without calling `call` if `force_stereo_ptr` is null or already
/// non-zero.
///
/// # Safety
/// If non-null, `force_stereo_ptr` must point to a valid, writable `u8`.
unsafe fn retry_with_force_stereo<F>(force_stereo_ptr: *mut u8, call: F) -> u32
where
    F: FnOnce() -> u32,
{
    if force_stereo_ptr.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `force_stereo_ptr` is valid and writable.
    let prev = unsafe { force_stereo_ptr.read_volatile() };
    if prev != 0 {
        return 0;
    }
    // SAFETY: as above.
    unsafe { force_stereo_ptr.write_volatile(1) };
    let ret = call();
    if ret & 0xFF == 0 {
        // SAFETY: as above.
        unsafe { force_stereo_ptr.write_volatile(prev) };
    }
    ret
}

// Only the low byte of each flag is meaningful to diagnostics. Leave the
// full register values untouched when forwarding the title's own flags.
fn logged_flag(raw: u32) -> u8 {
    raw as u8
}

unsafe extern "system" fn hook_spatial_init(
    this: *mut c_void,
    device: *mut c_void,
    headphones: u32,
    device_changed: u32,
    config: *const c_void,
) -> u32 {
    let orig_addr = ORIGINAL.load(Ordering::Acquire);
    if orig_addr == 0 {
        return 0;
    }
    // SAFETY: `ORIGINAL` holds the trampoline created by `larp_loader::detour`
    // for `SpatialInitFn`.
    let orig: SpatialInitFn = unsafe { std::mem::transmute(orig_addr) };
    let forced = headphones_override(std::env::var("LARP_AUDIO_HEADPHONES").ok().as_deref());
    #[cfg(windows)]
    let kind = std::panic::catch_unwind(|| {
        // SAFETY: the title owns this IMMDevice for the duration of the call.
        unsafe { endpoint_kind_raw(device) }
    })
    .unwrap_or_default();
    #[cfg(not(windows))]
    let kind = EndpointKind::default();
    // SAFETY: the title's function and its live arguments.
    unsafe {
        init_endpoint(
            orig,
            forced,
            kind,
            this,
            device,
            headphones,
            device_changed,
            config,
        )
    }
}

/// Initializes the selected endpoint as what it is, then falls back.
///
/// # Safety
/// `orig` is the title's initializer; the rest are its live arguments, with
/// `title_headphones` the flag the title passed.
#[allow(clippy::too_many_arguments)]
unsafe fn init_endpoint(
    orig: SpatialInitFn,
    forced: Option<bool>,
    kind: EndpointKind,
    this: *mut c_void,
    device: *mut c_void,
    title_headphones: u32,
    device_changed: u32,
    config: *const c_void,
) -> u32 {
    let headphones = effective_headphones(forced, kind, title_headphones);
    let _ = std::panic::catch_unwind(|| log_mode(forced, kind, logged_flag(headphones) != 0));

    let started = std::time::Instant::now();
    // SAFETY: forwarding the title's arguments to the original function; only
    // the headphones flag may differ.
    let ret = unsafe { orig(this, device, headphones, device_changed, config) };
    if ret & 0xFF != 0 {
        // Said each time (the start, and each change of playback device): a
        // report of missing sounds otherwise cannot tell this path from the
        // fallback below (#3794).
        tracing::info!(
            headphones = logged_flag(headphones),
            device_changed = logged_flag(device_changed),
            init_us = started.elapsed().as_micros() as u64,
            "audio: the title set up its spatial output on the selected endpoint (no fallback)"
        );
        return ret;
    }

    // Failure path: guard against any panic unwinding across the FFI boundary.
    #[cfg(windows)]
    {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: inside the title's audio init call with valid arguments.
            unsafe {
                recover_spatial_init(
                    orig,
                    this,
                    device,
                    headphones,
                    &|kind| effective_headphones(forced, kind, title_headphones),
                    device_changed,
                    config,
                    started,
                )
            }
        })) {
            Ok(recovered) => recovered,
            Err(_) => {
                tracing::warn!("audio: panic during spatial audio fallback recovery");
                0
            }
        }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Outcome of the read-only `ISpatialAudioClient` diagnostic probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpatialStep {
    ActivateFailed(u32),
    EnumeratorFailed(u32),
    GetCountFailed(u32),
    EmptyFormats,
    FormatsAvailable { format_count: u32 },
}

impl SpatialStep {
    /// Returns `(failing_step, optional_hresult, spatial_format_count)`.
    /// A successful probe cannot identify which later step failed in the title.
    fn summary(&self) -> (&'static str, Option<u32>, u32) {
        match *self {
            Self::ActivateFailed(hr) => ("Activate(ISpatialAudioClient)", Some(hr), 0),
            Self::EnumeratorFailed(hr) => ("GetSupportedAudioObjectFormatEnumerator", Some(hr), 0),
            Self::GetCountFailed(hr) => ("IAudioFormatEnumerator::GetCount", Some(hr), 0),
            Self::EmptyFormats => ("IAudioFormatEnumerator::GetCount(0)", None, 0),
            Self::FormatsAvailable { format_count } => (
                "spatial formats available (exact initialization failure unavailable)",
                None,
                format_count,
            ),
        }
    }

    fn ready(&self) -> bool {
        matches!(self, Self::FormatsAvailable { format_count } if *format_count > 0)
    }

    fn format_count(&self) -> u32 {
        match *self {
            Self::FormatsAvailable { format_count } => format_count,
            _ => 0,
        }
    }
}

#[cfg(windows)]
mod win_probe {
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;

    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, IAudioClient, IMMDevice, IMMDeviceEnumerator, ISpatialAudioClient,
        MMDeviceEnumerator, eRender,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
    use windows::Win32::System::Variant::{VT_LPWSTR, VT_UI4};
    use windows::core::{GUID, Interface};

    use super::{
        CandidateInfo, EndpointKind, FORCE_STEREO_ADDR, SpatialInitFn, SpatialStep,
        rank_fallback_candidates, retry_with_force_stereo,
    };

    /// `PKEY_Device_FriendlyName`.
    const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };

    /// `PKEY_AudioEndpoint_FormFactor`.
    const PKEY_AUDIO_ENDPOINT_FORM_FACTOR: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
        pid: 0,
    };

    struct DeviceProbe {
        id: Option<String>,
        friendly_name: Option<String>,
        form_factor: Option<u32>,
        spatial: SpatialStep,
    }

    /// Reads `PKEY_AudioEndpoint_FormFactor`.
    fn endpoint_form_factor(device: &IMMDevice) -> Option<u32> {
        // SAFETY: read-only property store; the PROPVARIANT is initialized by
        // `GetValue`, read as the type it names, and cleared.
        unsafe {
            let store = device.OpenPropertyStore(STGM_READ).ok()?;
            let mut val = store.GetValue(&PKEY_AUDIO_ENDPOINT_FORM_FACTOR).ok()?;
            let inner = &val.Anonymous.Anonymous;
            let form_factor = (inner.vt == VT_UI4).then(|| inner.Anonymous.ulVal);
            let _ = PropVariantClear(&mut val);
            form_factor
        }
    }

    /// Channel count of the endpoint's shared-mode mix format.
    fn mix_channels(device: &IMMDevice) -> Option<u16> {
        // SAFETY: valid COM interface; the format is allocated with
        // CoTaskMemAlloc and freed after reading. No stream is initialized.
        unsafe {
            let client = device.Activate::<IAudioClient>(CLSCTX_ALL, None).ok()?;
            let format = client.GetMixFormat().ok()?;
            let channels = (!format.is_null()).then(|| (*format).nChannels);
            CoTaskMemFree(Some(format as *const c_void));
            channels
        }
    }

    /// # Safety
    /// `device` is null or a valid COM `IMMDevice` interface pointer.
    pub(super) unsafe fn endpoint_kind_raw(device: *mut c_void) -> EndpointKind {
        // SAFETY: by contract.
        match unsafe { IMMDevice::from_raw_borrowed(&device) } {
            Some(device) => EndpointKind {
                form_factor: endpoint_form_factor(device),
                channels: mix_channels(device),
            },
            None => EndpointKind::default(),
        }
    }

    /// Probes an `IMMDevice` for diagnostics and spatial capability.
    ///
    /// # Safety
    /// `device` must be a valid COM `IMMDevice` interface pointer.
    unsafe fn probe_device(device: &IMMDevice) -> DeviceProbe {
        // SAFETY: valid COM interface; `GetId` allocates with CoTaskMemAlloc.
        let id = unsafe {
            device.GetId().ok().and_then(|pwstr| {
                if pwstr.is_null() {
                    return None;
                }
                let s = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.0 as *const c_void));
                s
            })
        };

        let mut friendly_name = None;
        // SAFETY: read-only property store; PROPVARIANTs cleared after reading.
        if let Ok(store) = unsafe { device.OpenPropertyStore(STGM_READ) }
            && let Ok(mut val) = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }
        {
            // SAFETY: `val` is an initialized PROPVARIANT returned by `GetValue`.
            unsafe {
                let inner = &val.Anonymous.Anonymous;
                if inner.vt == VT_LPWSTR && !inner.Anonymous.pwszVal.is_null() {
                    friendly_name = inner.Anonymous.pwszVal.to_string().ok();
                }
                let _ = PropVariantClear(&mut val);
            }
        }

        // Only check that at least one format exists. The first format need
        // not be the one the title selects, especially on a stereo retry.
        // SAFETY: probing ISpatialAudioClient on the endpoint.
        let spatial = unsafe {
            match device.Activate::<ISpatialAudioClient>(CLSCTX_ALL, None) {
                Err(e) => SpatialStep::ActivateFailed(e.code().0 as u32),
                Ok(client) => match client.GetSupportedAudioObjectFormatEnumerator() {
                    Err(e) => SpatialStep::EnumeratorFailed(e.code().0 as u32),
                    Ok(enumerator) => match enumerator.GetCount() {
                        Err(e) => SpatialStep::GetCountFailed(e.code().0 as u32),
                        Ok(0) => SpatialStep::EmptyFormats,
                        Ok(format_count) => SpatialStep::FormatsAvailable { format_count },
                    },
                },
            }
        };

        DeviceProbe {
            id,
            friendly_name,
            form_factor: endpoint_form_factor(device),
            spatial,
        }
    }

    /// Diagnoses the failed selected endpoint and attempts recovery via
    /// force-stereo retry and active physical endpoint fallback.
    ///
    /// # Safety
    /// Called from `init_endpoint` with the title's live arguments.
    /// `headphones` is the flag the selected endpoint was tried with, and
    /// `headphones_for` gives the one for any other endpoint.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn recover_spatial_init(
        orig: SpatialInitFn,
        this: *mut c_void,
        device: *mut c_void,
        headphones: u32,
        headphones_for: &dyn Fn(EndpointKind) -> u32,
        device_changed: u32,
        config: *const c_void,
        started: std::time::Instant,
    ) -> u32 {
        let force_stereo_ptr = FORCE_STEREO_ADDR.load(Ordering::Acquire) as *mut u8;
        let mut failed_id: Option<String> = None;

        // SAFETY: the caller owns this IMMDevice for the duration of the call.
        if let Some(borrowed) = unsafe { IMMDevice::from_raw_borrowed(&device) } {
            let probe = unsafe { probe_device(borrowed) };
            let (failing_step, hr, fmt_count) = probe.spatial.summary();
            let hr_desc = match hr {
                Some(code) => format!("0x{code:08x}"),
                None => "unavailable".to_string(),
            };
            tracing::warn!(
                endpoint = probe.friendly_name.as_deref().unwrap_or("<unknown>"),
                endpoint_id = probe.id.as_deref().unwrap_or("<unknown>"),
                form_factor = ?probe.form_factor,
                failing_step,
                hresult = %hr_desc,
                spatial_formats = fmt_count,
                "audio: spatial init failed on selected endpoint"
            );

            // Same-device stereo retry if ISpatialAudioClient itself works.
            if probe.spatial.ready() {
                let ret = unsafe {
                    retry_with_force_stereo(force_stereo_ptr, || {
                        orig(this, device, headphones, device_changed, config)
                    })
                };
                if ret & 0xFF != 0 {
                    tracing::info!(
                        endpoint = probe.friendly_name.as_deref().unwrap_or("<unknown>"),
                        headphones = super::logged_flag(headphones),
                        device_changed = super::logged_flag(device_changed),
                        init_us = started.elapsed().as_micros() as u64,
                        "audio: recovered spatial audio on selected endpoint with force_stereo=1"
                    );
                    return ret;
                }
            }

            failed_id = probe.id;
        } else {
            tracing::warn!("audio: spatial init failed with null IMMDevice");
        }

        // Enumerate active render endpoints and try viable spatial fallbacks.
        let Ok(enumerator) = (unsafe {
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        }) else {
            tracing::warn!("audio: spatial fallback could not create IMMDeviceEnumerator");
            return 0;
        };
        let Ok(collection) =
            (unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) })
        else {
            tracing::warn!("audio: spatial fallback could not enumerate active render endpoints");
            return 0;
        };
        let count = unsafe { collection.GetCount() }.unwrap_or(0);
        if count == 0 {
            return 0;
        }

        let mut devices: Vec<IMMDevice> = Vec::with_capacity(count as usize);
        let mut candidates: Vec<CandidateInfo> = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(dev) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            if dev.as_raw() == device {
                continue;
            }
            let probe = unsafe { probe_device(&dev) };
            let index = devices.len();
            candidates.push(CandidateInfo {
                index,
                id: probe.id,
                friendly_name: probe.friendly_name,
                form_factor: probe.form_factor,
                spatial_ok: probe.spatial.ready(),
                format_count: probe.spatial.format_count(),
            });
            devices.push(dev);
        }

        let order = rank_fallback_candidates(&candidates, failed_id.as_deref());
        for idx in order {
            let dev = &devices[idx];
            let info = &candidates[idx];
            let fallback_headphones = headphones_for(EndpointKind {
                form_factor: info.form_factor,
                channels: mix_channels(dev),
            });
            let raw = dev.as_raw();
            // SAFETY: `dev` stays alive for the duration of `orig`; if the
            // title retains it, COM AddRef owns its reference.
            let ret = unsafe { orig(this, raw, fallback_headphones, device_changed, config) };
            if ret & 0xFF != 0 {
                tracing::info!(
                    endpoint = info.friendly_name.as_deref().unwrap_or("<unknown>"),
                    endpoint_id = info.id.as_deref().unwrap_or("<unknown>"),
                    form_factor = ?info.form_factor,
                    headphones = super::logged_flag(fallback_headphones),
                    device_changed = super::logged_flag(device_changed),
                    init_us = started.elapsed().as_micros() as u64,
                    "audio: recovered spatial audio using fallback endpoint"
                );
                return ret;
            }
            let stereo_ret = unsafe {
                retry_with_force_stereo(force_stereo_ptr, || {
                    orig(this, raw, fallback_headphones, device_changed, config)
                })
            };
            if stereo_ret & 0xFF != 0 {
                tracing::info!(
                    endpoint = info.friendly_name.as_deref().unwrap_or("<unknown>"),
                    endpoint_id = info.id.as_deref().unwrap_or("<unknown>"),
                    form_factor = ?info.form_factor,
                    headphones = super::logged_flag(fallback_headphones),
                    device_changed = super::logged_flag(device_changed),
                    init_us = started.elapsed().as_micros() as u64,
                    "audio: recovered spatial audio using fallback endpoint with force_stereo=1"
                );
                return stereo_ret;
            }
        }

        0
    }
}

#[cfg(windows)]
use win_probe::{endpoint_kind_raw, recover_spatial_init};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_only_the_flag_bytes_and_forwards_the_original_arguments() {
        const HEADPHONES: u32 = 2622041089;
        const CHANGED: u32 = 905682688;
        assert_eq!(logged_flag(HEADPHONES), 1);
        assert_eq!(logged_flag(CHANGED), 0);
        assert_eq!(logged_flag(CHANGED + 1), 1);

        unsafe extern "system" fn init(
            this: *mut c_void,
            device: *mut c_void,
            headphones: u32,
            changed: u32,
            config: *const c_void,
        ) -> u32 {
            // SAFETY: the test passes its own counter for the duration of the call.
            unsafe { *this.cast::<usize>() += 1 };
            if device.is_null()
                && headphones == HEADPHONES
                && changed == CHANGED
                && config.is_null()
            {
                0x101
            } else {
                1
            }
        }
        let mut calls = 0usize;
        let saved = ORIGINAL.swap(init as *const () as usize, Ordering::AcqRel);
        // SAFETY: the test initializer accepts a counter and null opaque arguments.
        let result = unsafe {
            hook_spatial_init(
                (&raw mut calls).cast(),
                std::ptr::null_mut(),
                HEADPHONES,
                CHANGED,
                std::ptr::null(),
            )
        };
        ORIGINAL.store(saved, Ordering::Release);
        assert_eq!(result, 0x101);
        assert_eq!(calls, 1);
    }

    fn kind(form_factor: Option<u32>, channels: Option<u16>) -> EndpointKind {
        EndpointKind {
            form_factor,
            channels,
        }
    }

    #[test]
    fn auto_goes_by_form_factor_then_channels_then_the_title() {
        let auto = |form_factor, channels, title| {
            effective_headphones(None, kind(form_factor, channels), title)
        };
        // Headphones and headsets, virtual 7.1 ones included.
        for form_factor in [Some(3), Some(5)] {
            for channels in [None, Some(2), Some(8)] {
                assert_eq!(auto(form_factor, channels, 0), 1);
            }
        }
        // Speakers, LineLevel, passthrough, SPDIF, HDMI.
        for form_factor in [Some(1), Some(2), Some(7), Some(8), Some(9)] {
            for channels in [None, Some(2), Some(6), Some(8)] {
                assert_eq!(auto(form_factor, channels, 1), 0);
            }
        }
        for form_factor in [None, Some(0), Some(6), Some(10)] {
            assert_eq!(auto(form_factor, Some(6), 1), 0);
            for channels in [None, Some(1), Some(2)] {
                assert_eq!(auto(form_factor, channels, 0x1234_5601), 0x1234_5601);
                assert_eq!(auto(form_factor, channels, 0), 0);
            }
        }
    }

    #[test]
    fn the_headphones_setting_overrides_every_endpoint() {
        assert_eq!(headphones_override(None), None);
        for auto in ["auto", "", "yes", "2"] {
            assert_eq!(headphones_override(Some(auto)), None);
        }
        assert_eq!(headphones_override(Some(" 1 ")), Some(true));
        assert_eq!(headphones_override(Some("0")), Some(false));
        for form_factor in [None, Some(1), Some(3), Some(5), Some(9), Some(10)] {
            for channels in [None, Some(2), Some(6)] {
                let kind = kind(form_factor, channels);
                assert_eq!(
                    effective_headphones(headphones_override(Some("1")), kind, 0),
                    1
                );
                assert_eq!(
                    effective_headphones(headphones_override(Some("0")), kind, 1),
                    0
                );
            }
        }
    }

    #[test]
    fn the_first_call_already_has_the_derived_flag() {
        unsafe extern "system" fn init(
            this: *mut c_void,
            _: *mut c_void,
            headphones: u32,
            _: u32,
            _: *const c_void,
        ) -> u32 {
            // SAFETY: the test passes its own list for the duration of the call.
            unsafe { (*this.cast::<Vec<u32>>()).push(headphones) };
            1
        }
        let calls = |forced, kind, title| {
            let mut calls: Vec<u32> = Vec::new();
            // SAFETY: the test initializer accepts the list and null arguments.
            let ret = unsafe {
                init_endpoint(
                    init,
                    forced,
                    kind,
                    (&raw mut calls).cast(),
                    std::ptr::null_mut(),
                    title,
                    0,
                    std::ptr::null(),
                )
            };
            assert_eq!(ret, 1);
            calls
        };
        assert_eq!(calls(None, kind(Some(9), Some(6)), 1), [0]);
        assert_eq!(calls(None, kind(Some(1), Some(6)), 1), [0]);
        assert_eq!(calls(None, kind(Some(10), Some(6)), 1), [0]);
        assert_eq!(calls(None, kind(Some(3), Some(2)), 0), [1]);
        assert_eq!(calls(None, kind(Some(5), Some(2)), 0), [1]);
        assert_eq!(calls(Some(true), kind(Some(9), Some(6)), 0), [1]);
        assert_eq!(calls(Some(false), kind(Some(3), Some(2)), 1), [0]);
    }

    fn cand(
        index: usize,
        id: &str,
        name: &str,
        form_factor: Option<u32>,
        spatial_ok: bool,
        format_count: u32,
    ) -> CandidateInfo {
        CandidateInfo {
            index,
            id: Some(id.to_string()),
            friendly_name: Some(name.to_string()),
            form_factor,
            spatial_ok,
            format_count,
        }
    }

    #[test]
    fn skips_failed_virtual_sonar_and_ranks_physical_endpoints_first() {
        let candidates = vec![
            // Default virtual Sonar endpoint that failed.
            cand(
                0,
                "{sonar-game}",
                "SteelSeries Sonar - Gaming",
                Some(10),
                true,
                4,
            ),
            // Broken virtual cable (no spatial support).
            cand(
                1,
                "{vb-cable}",
                "CABLE Input (VB-Audio)",
                Some(10),
                false,
                0,
            ),
            // Unknown virtual endpoint that supports spatial.
            cand(
                2,
                "{sonar-chat}",
                "SteelSeries Sonar - Chat",
                Some(10),
                true,
                8,
            ),
            // HDMI monitor audio.
            cand(
                3,
                "{hdmi}",
                "NVIDIA High Definition Audio",
                Some(9),
                true,
                4,
            ),
            // Desktop speakers.
            cand(
                4,
                "{speakers}",
                "Speakers (Realtek Audio)",
                Some(1),
                true,
                2,
            ),
            // Physical headset (highest priority).
            cand(
                5,
                "{headset}",
                "Headphones (Arctis Nova Pro)",
                Some(3),
                true,
                2,
            ),
            // Endpoint with 0 formats must be excluded.
            cand(6, "{empty}", "Empty Spatial", Some(5), true, 0),
        ];

        let order = rank_fallback_candidates(&candidates, Some("{SONAR-GAME}"));
        assert_eq!(order, vec![5, 4, 3, 2]);
    }

    #[test]
    fn ties_within_same_form_factor_prefer_higher_format_count_then_index() {
        let candidates = vec![
            cand(0, "{hp-a}", "Headphones A", Some(3), true, 2),
            cand(1, "{hp-b}", "Headset B", Some(5), true, 6),
            cand(2, "{hp-c}", "Headphones C", Some(3), true, 6),
        ];
        let order = rank_fallback_candidates(&candidates, None);
        assert_eq!(order, vec![1, 2, 0]);
    }

    #[test]
    fn headphones_flag_matches_form_factor_or_preserves_original() {
        assert_eq!(headphones_flag_for_form_factor(Some(3), 0), 1);
        assert_eq!(headphones_flag_for_form_factor(Some(5), 0), 1);
        assert_eq!(headphones_flag_for_form_factor(Some(1), 1), 0);
        assert_eq!(headphones_flag_for_form_factor(Some(9), 1), 0);
        assert_eq!(headphones_flag_for_form_factor(Some(10), 1), 1);
        assert_eq!(headphones_flag_for_form_factor(None, 0), 0);
        for form_factor in [None, Some(10)] {
            let raw = headphones_flag_for_form_factor(form_factor, 0x1234_5601);
            assert_eq!(raw, 0x1234_5601);
            assert_eq!(logged_flag(raw), 1);
        }
    }

    #[test]
    fn force_stereo_retry_restores_on_failure_and_keeps_on_success() {
        let mut flag: u8 = 0;

        // Failed retry must restore flag back to 0.
        let r_fail = unsafe {
            retry_with_force_stereo(&raw mut flag, || {
                assert_eq!(flag, 1);
                0x100
            })
        };
        assert_eq!(r_fail, 0x100);
        assert_eq!(flag, 0);

        // Successful retry returns non-zero and keeps flag at 1.
        let r_ok = unsafe {
            retry_with_force_stereo(&raw mut flag, || {
                assert_eq!(flag, 1);
                1
            })
        };
        assert_eq!(r_ok, 1);
        assert_eq!(flag, 1);

        // When flag is already non-zero, retry is skipped.
        let mut called = false;
        let r_skip = unsafe {
            retry_with_force_stereo(&mut flag, || {
                called = true;
                1
            })
        };
        assert_eq!(r_skip, 0);
        assert!(!called);
        assert_eq!(flag, 1);

        // Null pointer is a safe no-op.
        let r_null = unsafe { retry_with_force_stereo(std::ptr::null_mut(), || 1) };
        assert_eq!(r_null, 0);
    }

    #[test]
    fn probe_does_not_invent_a_hresult_for_a_later_failure() {
        assert_eq!(
            SpatialStep::ActivateFailed(0x8889_0008).summary(),
            ("Activate(ISpatialAudioClient)", Some(0x8889_0008), 0)
        );
        assert_eq!(
            SpatialStep::EmptyFormats.summary(),
            ("IAudioFormatEnumerator::GetCount(0)", None, 0)
        );
        let (step, hr, count) = SpatialStep::FormatsAvailable { format_count: 4 }.summary();
        assert_eq!(hr, None);
        assert_eq!(count, 4);
        assert!(step.contains("unavailable"));
        assert!(SpatialStep::FormatsAvailable { format_count: 4 }.ready());
        assert!(!SpatialStep::EmptyFormats.ready());
    }
}
