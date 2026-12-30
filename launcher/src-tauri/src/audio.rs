//! The outputs Windows has, for the Sound page. The choice itself is a line of settings.ini, as the game's own menu keeps it (`settings.rs`).

use serde::Serialize;

#[derive(Debug, PartialEq, Serialize)]
pub struct Output {
    /// Windows' name for it, which stays the same.
    pub id: String,
    /// The one people see.
    pub name: String,
}

/// The outputs that are plugged in and on; none if Windows does not say.
#[tauri::command(async)]
pub fn audio_outputs() -> Vec<Output> {
    outputs()
}

#[cfg(not(windows))]
fn outputs() -> Vec<Output> {
    Vec::new()
}

#[cfg(windows)]
fn outputs() -> Vec<Output> {
    // (A thread of its own, so that nobody else's use of COM is in the way.)
    std::thread::spawn(|| list().unwrap_or_default()).join().unwrap_or_default()
}

#[cfg(windows)]
fn list() -> windows::core::Result<Vec<Output>> {
    use windows::Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::{DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eRender},
        System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ},
        System::Com::StructuredStorage::PropVariantToStringAlloc,
    };
    use windows::core::{GUID, PWSTR};

    // PKEY_Device_FriendlyName
    const NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
    // SAFETY: a string Windows gave away, which ends with a zero and is freed once.
    let taken = |text: PWSTR| unsafe {
        let string = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        string
    };
    // SAFETY: Windows' interfaces for its outputs, on a thread that uses COM for nothing else.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let there = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let read = |device: IMMDevice| {
            let id = taken(device.GetId().ok()?)?;
            let name = device.OpenPropertyStore(STGM_READ).and_then(|store| store.GetValue(&NAME)).and_then(|value| PropVariantToStringAlloc(&value));
            let name = name.ok().and_then(taken).map(|name| crate::settings::output_name(&name)).filter(|name| !name.is_empty());
            Some(Output { name: name.unwrap_or_else(|| id.clone()), id })
        };
        Ok((0..there.GetCount()?).filter_map(|at| there.Item(at).ok().and_then(read)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (A PC without any is one too.)
    #[test]
    fn every_output_of_this_pc_can_be_chosen() {
        for output in outputs() {
            assert!(crate::settings::valid_choice("audio_device", &output.id), "{output:?}");
            assert!(crate::settings::valid_choice("audio_device_name", &output.name), "{output:?}");
        }
    }
}
