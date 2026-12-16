use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    WAVEFORMATEXTENSIBLE, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};

/// CPAL passes samples through to the selected endpoint but doesn't expose the
/// speaker mask. Resolve its friendly name only when that endpoint is unique.
pub(super) fn speaker_mask(device_name: &str) -> Option<u32> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apartment = Apartment;
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let endpoints = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .ok()?;
        let mut matches = (0..endpoints.GetCount().ok()?)
            .filter_map(|index| endpoints.Item(index).ok())
            .filter(|endpoint| endpoint_name(endpoint).as_deref() == Some(device_name));
        let endpoint = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None).ok()?;
        let format = client.GetMixFormat().ok()?;
        if format.is_null() {
            return None;
        }
        let channels = (*format).nChannels;
        let extended = (*format).wFormatTag == 0xfffe && (*format).cbSize >= 22;
        let mask = if extended {
            (*format.cast::<WAVEFORMATEXTENSIBLE>()).dwChannelMask
        } else {
            0
        };
        CoTaskMemFree(Some(format.cast()));
        (mask.count_ones() == u32::from(channels)).then_some(mask)
    }
}

fn endpoint_name(endpoint: &IMMDevice) -> Option<String> {
    unsafe {
        let properties = endpoint.OpenPropertyStore(STGM_READ).ok()?;
        let mut value = properties.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let name = PropVariantToStringAlloc(&value);
        let _ = PropVariantClear(&mut value);
        let name = name.ok()?;
        let result = name.to_string().ok();
        CoTaskMemFree(Some(name.0.cast()));
        result
    }
}
