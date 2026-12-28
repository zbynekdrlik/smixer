//! The six functions inside the plug-in's process, and their counters.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::{
    CloseHandle, HMODULE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile, OpenFileMappingW,
    PAGE_PROTECTION_FLAGS, PAGE_READWRITE, UnmapViewOfFile, VirtualProtect,
};
use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleInformation, MODULEINFO};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TME_CANCEL, TME_LEAVE, TME_QUERY, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GetAncestor, GetWindowRect, MSG, PM_REMOVE, RegisterWindowMessageW,
    SetWindowsHookExW, WH_GETMESSAGE, WM_MOUSEFIRST, WM_MOUSELAST,
};
use windows::core::{BOOL, HSTRING, PCSTR, w};

use super::{Desk, area_of, handle, number, refused};
use crate::answers::{Answers, COUNTS, Mark, NAMES, Pointer};
use crate::messages::{packed, unpacked};
use crate::{Spot, WindowError, imports};

/// The number of the message with the marks: the same one in every process, and
/// no window takes it for anything else.
pub(super) fn message() -> Result<u32, WindowError> {
    static NUMBER: OnceLock<u32> = OnceLock::new();
    // SAFETY: the name is a constant.
    let number = *NUMBER.get_or_init(|| unsafe { RegisterWindowMessageW(w!("smixer.hand")) });
    // Windows has 16384 such numbers for all programs together.
    (number != 0)
        .then_some(number)
        .ok_or_else(|| WindowError::Refused("it has no number left for a message".into()))
}

/// The counters, which another process may read.
type Counters = [AtomicU32; COUNTS];

fn counters_name(process: u32) -> HSTRING {
    format!("Local\\smixer.hand.{process}").into()
}

/// What this process answers with.
struct Service {
    pointer: Pointer,
    /// The plug-ins, until their functions are answered.
    files: Vec<PathBuf>,
    counters: &'static Counters,
}

thread_local! {
    /// On the thread of the plug-in's windows alone: others get what Windows
    /// says.
    static SERVICE: RefCell<Option<Service>> = const { RefCell::new(None) };
}

/// The addresses of the functions in Windows itself, in the order of [`NAMES`].
static OWN: OnceLock<[usize; NAMES.len()]> = OnceLock::new();

static COUNTERS: OnceLock<&'static Counters> = OnceLock::new();

pub(crate) fn answer(answers: Answers, files: Vec<PathBuf>) -> Result<(), WindowError> {
    message()?;
    OWN.get_or_init(|| NAMES.map(own));
    let counters = match COUNTERS.get() {
        Some(counters) => counters,
        None => COUNTERS.get_or_init({
            let counters = make_counters()?;
            || counters
        }),
    };
    SERVICE.set(Some(Service {
        pointer: Pointer::new(answers),
        files,
        counters,
    }));
    // SAFETY: `taken` is such a function, and it is asked on this thread of this
    // process only.
    unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(taken), None, GetCurrentThreadId()) }
        .map_err(refused)?;
    Ok(())
}

/// Memory that has a name while this process lives. It begins with zeros.
fn make_counters() -> Result<&'static Counters, WindowError> {
    // SAFETY: the memory is as large as the counters, begins at the start of a
    // page, and is never given back.
    unsafe {
        let memory = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            None,
            PAGE_READWRITE,
            0,
            size_of::<Counters>() as u32,
            &counters_name(GetCurrentProcessId()),
        )
        .map_err(refused)?;
        let place = MapViewOfFile(memory, FILE_MAP_WRITE, 0, 0, size_of::<Counters>());
        let counters = place.Value.cast::<Counters>();
        counters
            .as_ref()
            .ok_or_else(|| refused(windows::core::Error::from_thread()))
    }
}

pub(crate) fn counts(process: u32) -> Result<[u32; COUNTS], WindowError> {
    // SAFETY: the process made the memory as large as the counters, and it stays
    // until the view is taken away, also when the process ends meanwhile.
    unsafe {
        let memory = OpenFileMappingW(FILE_MAP_READ.0, false, &counters_name(process))
            .map_err(|_| WindowError::Refused("the plug-in's process does not answer".into()))?;
        let view = MapViewOfFile(memory, FILE_MAP_READ, 0, 0, size_of::<Counters>());
        let counters = view.Value.cast::<Counters>().as_ref();
        let counts = counters
            .map(|counters| std::array::from_fn(|index| counters[index].load(Ordering::Relaxed)))
            .ok_or_else(|| refused(windows::core::Error::from_thread()));
        let _ = UnmapViewOfFile(view);
        let _ = CloseHandle(memory);
        counts
    }
}

/// The address of a function in Windows itself, or 0. It never comes out of an
/// import table, which may have ours.
fn own(name: &str) -> usize {
    let name = format!("{name}\0");
    // SAFETY: both names end with a zero. The library is loaded: the hook and
    // the messages are in it.
    unsafe {
        GetModuleHandleW(w!("user32.dll"))
            .ok()
            .and_then(|library| GetProcAddress(library, PCSTR(name.as_ptr())))
            .map_or(0, |function| function as usize)
    }
}

/// Every message on its way to a window of this thread.
unsafe extern "system" fn taken(code: i32, how: WPARAM, message: LPARAM) -> LRESULT {
    // One that is only looked at comes again.
    if code >= 0 && how.0 == PM_REMOVE.0 as usize {
        // SAFETY: Windows gives the address of the message in this case.
        note(unsafe { &*(message.0 as *const MSG) });
    }
    // SAFETY: with what Windows gave.
    unsafe { CallNextHookEx(None, code, how, message) }
}

fn note(taken: &MSG) {
    let own = Spot {
        x: taken.pt.x,
        y: taken.pt.y,
    };
    let is_mark = message().is_ok_and(|number| number == taken.message);
    let is_mouse = (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&taken.message);
    if !is_mark && !is_mouse {
        return;
    }
    with_service(|service| {
        if is_mouse {
            service.pointer.mouse(own);
        } else if let Some(mark) = Mark::of(taken.wParam.0) {
            // No plug-in was loaded yet when the answers began.
            for file in std::mem::take(&mut service.files) {
                answer_in_files(&file, service.counters);
            }
            // SAFETY: a plain question about the window.
            let window = number(unsafe { GetAncestor(taken.hwnd, GA_ROOT) });
            let spot = unpacked(taken.lParam.0);
            let now = Instant::now();
            service.pointer.mark(mark, spot, window, own, now);
        }
    });
}

fn with_service<T>(what: impl FnOnce(&mut Service) -> T) -> Option<T> {
    SERVICE.with(|service| service.try_borrow_mut().ok()?.as_mut().map(what))
}

/// Puts the answers into the import tables of the plug-in's files: its own one,
/// and those that lie in its folder when it is one.
fn answer_in_files(file: &Path, counters: &Counters) {
    let Ok(file) = file.canonicalize() else {
        return;
    };
    let mut modules = [HMODULE::default(); 1024];
    let mut needed = 0;
    // SAFETY: Windows fills the list, whose size is given.
    let listed = unsafe {
        EnumProcessModules(
            GetCurrentProcess(),
            modules.as_mut_ptr(),
            size_of_val(&modules) as u32,
            &raw mut needed,
        )
    };
    let count = needed as usize / size_of::<HMODULE>();
    for module in modules.iter().take(listed.map_or(0, |()| count)) {
        let mut path = [0; 1024];
        // SAFETY: Windows fills the text, whose size is given.
        let length = unsafe { GetModuleFileNameW(Some(*module), &mut path) } as usize;
        let path = PathBuf::from(String::from_utf16_lossy(&path[..length]));
        // Both in the form that Windows gives the file itself, with its capitals.
        if path
            .canonicalize()
            .is_ok_and(|path| path.starts_with(&file))
        {
            counters[0].fetch_add(1, Ordering::Relaxed);
            answer_in(*module, counters);
        }
    }
}

fn answer_in(module: HMODULE, counters: &Counters) {
    let ours = [
        message_pos as *const () as usize,
        cursor_pos as *const () as usize,
        set_cursor_pos as *const () as usize,
        track_mouse_event as *const () as usize,
        foreground_window as *const () as usize,
        window_from_point as *const () as usize,
    ];
    let mut size = MODULEINFO::default();
    // SAFETY: Windows fills the structure, whose size is given.
    let known = unsafe {
        GetModuleInformation(
            GetCurrentProcess(),
            module,
            &raw mut size,
            size_of::<MODULEINFO>() as u32,
        )
    };
    let size = known.map_or(0, |()| size.SizeOfImage as usize);
    let start = module.0 as usize;
    let read = |offset: usize, to: &mut [u8]| {
        let inside = offset.checked_add(to.len()).is_some_and(|end| end <= size);
        // SAFETY: Windows checks that the memory can be read, and `to` is as long
        // as is said.
        inside
            && unsafe {
                ReadProcessMemory(
                    GetCurrentProcess(),
                    (start + offset) as *const c_void,
                    to.as_mut_ptr().cast(),
                    to.len(),
                    None,
                )
            }
            .is_ok()
    };
    let Some(own) = OWN.get() else { return };
    let mut answered = [false; NAMES.len()];
    for (which, offset) in imports::of(read, "user32.dll", &NAMES) {
        let mut slot = [0; size_of::<usize>()];
        // Something else than Windows' own address means that somebody was here
        // before. They stay.
        if read(offset, &mut slot) && usize::from_le_bytes(slot) == own[which] {
            answered[which] |= replace(start + offset, ours[which]);
        }
    }
    for (which, _) in answered.iter().enumerate().filter(|(_, done)| **done) {
        counters[1 + 3 * which].fetch_add(1, Ordering::Relaxed);
    }
}

/// Writes an address into an import table, which Windows keeps from being
/// written otherwise.
fn replace(slot: usize, address: usize) -> bool {
    let mut before = PAGE_PROTECTION_FLAGS::default();
    let slot = slot as *mut usize;
    // SAFETY: the slot lies in a loaded module, holds the address of the same
    // function, and is aligned as every slot is. It is written in one go, so
    // another thread that calls meanwhile finds the one address or the other.
    unsafe {
        if !slot.is_aligned()
            || VirtualProtect(
                slot.cast(),
                size_of::<usize>(),
                PAGE_READWRITE,
                &raw mut before,
            )
            .is_err()
        {
            return false;
        }
        slot.write_volatile(address);
        VirtualProtect(slot.cast(), size_of::<usize>(), before, &raw mut before).is_ok()
    }
}

/// The hand, when the function `which` is to be answered with it. Counts both.
fn hand(which: usize) -> Option<(Spot, u64)> {
    let count = |place: usize| {
        if let Some(counters) = COUNTERS.get() {
            counters[1 + 3 * which + place].fetch_add(1, Ordering::Relaxed);
        }
    };
    count(1);
    let hand = with_service(|service| service.pointer.hand(Instant::now()))??;
    count(2);
    Some(hand)
}

/// The address of Windows' own function. Ours are called only where it was in
/// the table before, so it is never 0.
fn windows_own(which: usize) -> usize {
    OWN.get().map_or(0, |own| own[which])
}

unsafe extern "system" fn message_pos() -> u32 {
    if let Some((spot, _)) = hand(0) {
        return packed(spot) as u32;
    }
    // SAFETY: the address is that of the function with this form.
    unsafe {
        let own: unsafe extern "system" fn() -> u32 = std::mem::transmute(windows_own(0));
        own()
    }
}

unsafe extern "system" fn cursor_pos(place: *mut POINT) -> BOOL {
    if let Some((spot, _)) = hand(1).filter(|_| !place.is_null()) {
        // SAFETY: the plug-in gave the address to have the place written there.
        unsafe {
            place.write(POINT {
                x: spot.x,
                y: spot.y,
            });
        }
        return true.into();
    }
    // SAFETY: the address is that of the function with this form.
    unsafe {
        let own: unsafe extern "system" fn(*mut POINT) -> BOOL =
            std::mem::transmute(windows_own(1));
        own(place)
    }
}

unsafe extern "system" fn set_cursor_pos(x: i32, y: i32) -> BOOL {
    if hand(2).is_some() {
        with_service(|service| service.pointer.put(Spot { x, y }));
        return true.into();
    }
    // SAFETY: the address is that of the function with this form.
    unsafe {
        let own: unsafe extern "system" fn(i32, i32) -> BOOL = std::mem::transmute(windows_own(2));
        own(x, y)
    }
}

/// Windows would say at once that the pointer left the window. The hand says it
/// itself.
unsafe extern "system" fn track_mouse_event(what: *mut TRACKMOUSEEVENT) -> BOOL {
    let hand = hand(3);
    // SAFETY: the plug-in gave the address of what it wants.
    let wants_leave = unsafe { what.as_ref() }.is_some_and(|what| {
        what.dwFlags.contains(TME_LEAVE)
            && !what.dwFlags.contains(TME_CANCEL)
            && !what.dwFlags.contains(TME_QUERY)
    });
    if hand.is_some() && wants_leave {
        return true.into();
    }
    // SAFETY: the address is that of the function with this form.
    unsafe {
        let own: unsafe extern "system" fn(*mut TRACKMOUSEEVENT) -> BOOL =
            std::mem::transmute(windows_own(3));
        own(what)
    }
}

unsafe extern "system" fn foreground_window() -> HWND {
    if let Some((_, window)) = hand(4) {
        return handle(window);
    }
    // SAFETY: the address is that of the function with this form.
    unsafe {
        let own: unsafe extern "system" fn() -> HWND = std::mem::transmute(windows_own(4));
        own()
    }
}

/// The plug-in's window is on top wherever it is: the hand reaches it under the
/// windows of others too.
unsafe extern "system" fn window_from_point(place: POINT) -> HWND {
    let spot = Spot {
        x: place.x,
        y: place.y,
    };
    if let Some((_, window)) = hand(5) {
        let window = handle(window);
        let mut whole = RECT::default();
        // SAFETY: Windows itself checks the handle, and fills the structure.
        let known = unsafe { GetWindowRect(window, &raw mut whole) }.is_ok();
        if known && area_of(whole).has(spot) {
            return Desk::innermost(window, spot);
        }
    }
    // SAFETY: the address is that of the function with this form.
    unsafe {
        let own: unsafe extern "system" fn(POINT) -> HWND = std::mem::transmute(windows_own(5));
        own(place)
    }
}
