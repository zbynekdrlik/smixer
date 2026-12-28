//! What a plug-in needs and Wine does not have, inside the plug-in's process.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::S_OK;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput_Vtbl};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};
use windows::core::{HRESULT, Interface, s, w};

use super::refused;
use crate::WindowError;

/// Sixty pictures in a second.
const PICTURE: Duration = Duration::from_nanos(16_666_667);

/// Whoever waits for the display's next picture, gets one 60 times in a second.
/// Wine 12 refuses at once, and a plug-in made with JUCE 8 then asks for ever:
/// its window never closes. Without Wine this does nothing.
///
/// # Errors
///
/// Fails without a display.
pub fn mend() -> Result<(), WindowError> {
    if !is_wine() {
        return Ok(());
    }
    // SAFETY: the display's functions are in a table that all displays of this
    // process share. It is Wine's own, and stays where it is: the library is
    // never given back, for the factory is not either. The one function that is
    // written there has the form of the one it replaces.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(refused)?;
        let adapter = factory.EnumAdapters(0).map_err(refused)?;
        let display = adapter.EnumOutputs(0).map_err(refused)?;
        // The first thing in it is the place of its table.
        let table = *display.as_raw().cast::<*mut IDXGIOutput_Vtbl>();
        let place = &raw mut (*table).WaitForVBlank;
        let mut before = PAGE_PROTECTION_FLAGS::default();
        let size = size_of_val(&(*table).WaitForVBlank);
        VirtualProtect(place.cast(), size, PAGE_READWRITE, &raw mut before).map_err(refused)?;
        place.write(next_picture);
        let _ = VirtualProtect(place.cast(), size, before, &raw mut before);
        std::mem::forget(factory);
    }
    Ok(())
}

fn is_wine() -> bool {
    // SAFETY: plain questions, with constants. The library is always loaded.
    unsafe {
        GetModuleHandleW(w!("ntdll.dll"))
            .is_ok_and(|system| GetProcAddress(system, s!("wine_get_version")).is_some())
    }
}

/// In the place of `IDXGIOutput::WaitForVBlank`.
unsafe extern "system" fn next_picture(_display: *mut c_void) -> HRESULT {
    static BEGAN: OnceLock<Instant> = OnceLock::new();
    let passed = BEGAN.get_or_init(Instant::now).elapsed().as_nanos();
    let rest = PICTURE.as_nanos() - passed % PICTURE.as_nanos();
    std::thread::sleep(Duration::from_nanos(rest as u64));
    S_OK
}
