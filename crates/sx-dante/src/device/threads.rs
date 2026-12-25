//! The sound's own threads go before all others of the program.
//!
//! dstack asks Windows for that, and has them join MMCSS, Windows' service for
//! sound, on top. Where the service is switched off the join raises nothing and
//! takes back what was given before (dstack#461): in a program of the priority
//! "high" they run behind everything else that it does. On the mixing computer
//! they woke up to 12 ms late for that, and up to 5 ms with this (#9). dstack
//! leaves it so on purpose, for programs that shall not be in anybody's way.
#![allow(unsafe_code)] // Windows' own functions.

use std::sync::Arc;
use std::time::Duration;

use dlink::Media;
use dstack::media::tx::MediaThread;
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
/// How dstack calls them.
const TOLD: [MediaThread; 3] = [MediaThread::Pump, MediaThread::Tx, MediaThread::Rx];
const LOOKS: u32 = 200;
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

/// Has the threads of a device that has just started go first, as soon as each of
/// them has asked for its priority itself: what is given before is taken back.
pub(super) fn go_first(media: &Arc<Media>) {
    let media = Arc::downgrade(media);
    let wait = move || {
        for _ in 0..LOOKS {
            let Some(media) = media.upgrade() else {
                return;
            };
            let have = media.tx.scheduling().threads();
            if TOLD
                .iter()
                .all(|told| have.iter().any(|it| it.thread == *told))
            {
                match raise() {
                    Ok(raised) => tracing::info!(raised, "the sound's threads go first"),
                    Err(error) => tracing::warn!(%error, "the sound's threads do not go first"),
                }
                return;
            }
            drop(media);
            std::thread::sleep(BETWEEN);
        }
        tracing::warn!("the sound's threads are not there, so they do not go first");
    };
    // The device is not kept up by it.
    let thread = std::thread::Builder::new().name("sx-priority".into());
    if let Err(error) = thread.spawn(wait) {
        tracing::warn!(%error, "the sound's threads do not go first");
    }
}

/// Raises those that do not go first yet, and tells how many that were.
fn raise() -> windows::core::Result<u32> {
    let mut raised = 0;
    for (level, thread) in sound()? {
        if level < THREAD_PRIORITY_HIGHEST.0 {
            // SAFETY: the thread is one of this program and is open.
            unsafe { SetThreadPriority(thread.0, THREAD_PRIORITY_HIGHEST) }?;
            raised += 1;
        }
    }
    Ok(raised)
}

/// The threads of the sound in this program, with their priority in it.
fn sound() -> windows::core::Result<Vec<(i32, Open)>> {
    // SAFETY: a list of our own, closed at the end.
    let all = Open(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }?);
    // SAFETY: a program may always ask for its own number.
    let me = unsafe { GetCurrentProcessId() };
    let mut one = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: the list is open, and the entry says how long it is.
    let mut more = unsafe { Thread32First(all.0, &mut one) };
    while more.is_ok() {
        if one.th32OwnerProcessID == me
            && let Some(thread) = open(one.th32ThreadID)
            && name(&thread).is_some_and(|name| SOUND.contains(&&*name))
        {
            // SAFETY: the thread is open.
            let level = unsafe { GetThreadPriority(thread.0) };
            found.push((level, thread));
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
    use crate::site::Section;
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
        assert_eq!(raise().unwrap(), 2);
        let levels = threads.each_ref().map(|(ask, told)| {
            ask.send(()).unwrap();
            told.recv().unwrap()
        });
        assert_eq!(levels, [2, 2, 15, -1]);

        // They end with this one; then there are those of a real device.
        drop(threads);
        until("no such threads", || sound().unwrap().is_empty());
        let folder = tempfile::tempdir().unwrap();
        let text = format!(
            "[dante]\nname = \"first-{}\"\nstate = \"first.toml\"\naddress = \"127.0.0.1\"\n\
             [[dante.transmit]]\nlabel = \"A\"\n",
            std::process::id()
        );
        let section = Section::parse(&text, folder.path()).unwrap();
        let device = crate::device::start(&section, Silence).unwrap();
        until("a device whose sound goes first", || {
            let sound = sound().unwrap();
            sound.len() == SOUND.len() && sound.iter().all(|(level, _)| *level >= 2)
        });
        device.stop().unwrap();
    }

    struct Silence;

    impl dlink::Process for Silence {
        fn process(&mut self, _: &mut dlink::Block<'_>) {}
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let begun = std::time::Instant::now();
        while !done() {
            assert!(begun.elapsed() < Duration::from_secs(30), "in vain: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
