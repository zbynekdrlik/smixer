//! The sound's own threads go before all others of the program.
//!
//! dstack asks Windows for that, and has them join MMCSS, Windows' service for
//! sound, on top. Where the service is switched off the join raises nothing and
//! takes back what was given before (dstack#461): in a program of the priority
//! "high" they run behind everything else that it does. On the mixing computer
//! they woke up to 12 ms late for that, and up to 5 ms with this (#9). dstack
//! leaves it so on purpose, for programs that shall not be in anybody's way.
#![allow(unsafe_code)] // Windows' own functions.

use std::collections::BTreeMap;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetThreadDescription, GetThreadPriority, OpenThread, SetThreadPriority,
    THREAD_PRIORITY_HIGHEST, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION,
};

/// As dstack names them: the one that has the mixer compute, the sender and the
/// receiver.
const SOUND: [&str; 3] = ["dstack-engine", "dstack-tx", "dstack-rx"];
const LOOKS: u32 = 60;
const BETWEEN: Duration = Duration::from_millis(50);

/// Something of Windows that is closed again.
struct Open(HANDLE);

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and is not used any more. There is nothing
        // to be done when Windows does not close it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Has the threads of a device that has just started go first. It returns when
/// they do.
pub(super) fn go_first() {
    if SOUND.len() == 3 {
        return;
    }
    let mut before = BTreeMap::new();
    for _ in 0..LOOKS {
        let threads = match sound() {
            Ok(threads) => threads,
            Err(error) => {
                tracing::warn!(%error, "the sound's threads are where Windows has them");
                return;
            }
        };
        // They ask for their priority themselves, as the first thing they do.
        // What is the same twice is what came of it.
        let settled = |id: &u32, level: i32| before.get(id) == Some(&level);
        let wanted = THREAD_PRIORITY_HIGHEST.0;
        for (id, (level, thread)) in &threads {
            if *level < wanted && settled(id, *level) {
                // SAFETY: the thread is one of this program and is open.
                let raised = unsafe { SetThreadPriority(thread.0, THREAD_PRIORITY_HIGHEST) };
                tracing::info!(
                    thread = id,
                    was = level,
                    ?raised,
                    "a thread of the sound goes first"
                );
            }
        }
        let well = |(id, (level, _)): (&u32, &(i32, Open))| *level >= wanted && settled(id, *level);
        if threads.len() >= SOUND.len() && threads.iter().all(well) {
            return;
        }
        before = threads
            .iter()
            .map(|(id, (level, _))| (*id, *level))
            .collect();
        std::thread::sleep(BETWEEN);
    }
    tracing::warn!("the sound's threads do not go first, or are not there");
}

/// The threads of the sound in this program, with their priority in it.
fn sound() -> windows::core::Result<BTreeMap<u32, (i32, Open)>> {
    // SAFETY: a list of our own, closed at the end.
    let all = Open(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }?);
    // SAFETY: a program may always ask for its own number.
    let me = unsafe { GetCurrentProcessId() };
    let mut one = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut found = BTreeMap::new();
    // SAFETY: the list is open, and the entry says how long it is.
    let mut more = unsafe { Thread32First(all.0, &mut one) };
    while more.is_ok() {
        if one.th32OwnerProcessID == me
            && let Some(thread) = open(one.th32ThreadID)
            && name(&thread).is_some_and(|name| SOUND.contains(&&*name))
        {
            // SAFETY: the thread is open.
            let level = unsafe { GetThreadPriority(thread.0) };
            found.insert(one.th32ThreadID, (level, thread));
        }
        // SAFETY: as for the first one.
        more = unsafe { Thread32Next(all.0, &mut one) };
    }
    Ok(found)
}

/// Nothing for a thread that has ended meanwhile.
fn open(id: u32) -> Option<Open> {
    let access = THREAD_QUERY_LIMITED_INFORMATION | THREAD_SET_INFORMATION;
    // SAFETY: whatever the number is, Windows says whether there is such a thread.
    unsafe { OpenThread(access, false, id) }.ok().map(Open)
}

fn name(thread: &Open) -> Option<String> {
    // SAFETY: the thread is open; the text is Windows' own until it is freed.
    unsafe {
        let text = GetThreadDescription(thread.0).ok()?;
        let name = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use windows::Win32::System::Threading::{
        GetCurrentThread, THREAD_PRIORITY, THREAD_PRIORITY_BELOW_NORMAL,
        THREAD_PRIORITY_TIME_CRITICAL,
    };

    /// A thread at `level` that tells what it has when it is asked.
    fn thread(name: &str, level: THREAD_PRIORITY) -> (Sender<()>, Receiver<i32>) {
        let (ask, asked) = channel();
        let (tell, told) = channel();
        let begun = tell.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // SAFETY: only this thread itself is changed.
                unsafe { SetThreadPriority(GetCurrentThread(), level) }.unwrap();
                begun.send(0).unwrap();
                while asked.recv().is_ok() {
                    // SAFETY: a thread may always ask about itself.
                    tell.send(unsafe { GetThreadPriority(GetCurrentThread()) })
                        .unwrap();
                }
            })
            .unwrap();
        told.recv().unwrap();
        (ask, told)
    }

    #[test]
    fn the_sound_goes_before_the_rest_of_the_program() {
        let low = THREAD_PRIORITY_BELOW_NORMAL;
        let threads = [
            thread("dstack-engine", low),
            thread("dstack-tx", low),
            // One that goes before them already stays there.
            thread("dstack-rx", THREAD_PRIORITY_TIME_CRITICAL),
            thread("another", low),
        ];
        go_first();
        let levels = threads.each_ref().map(|(ask, told)| {
            ask.send(()).unwrap();
            told.recv().unwrap()
        });
        assert_eq!(levels, [2, 2, 15, -1]);
    }
}
