//! The icon itself. What it shows is worked out in the library.

#![allow(unsafe_code)] // Windows' own functions.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use clap::Parser;
use sx_tray::{Icon, Light, Place, SIZE, Status, View, hidden, own_address, picture, view};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    SW_SHOWNORMAL, TranslateMessage,
};
use windows::core::{HSTRING, w};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

/// How often the server is asked, and how long it may take to answer.
const ASK: Duration = Duration::from_secs(3);
const ANSWER: Duration = Duration::from_secs(2);
/// Right after the logon there may be no taskbar yet.
const AGAIN: Duration = Duration::from_secs(5);
/// Windows notes a new icon some time after it came.
const LOOK: Duration = Duration::from_secs(10);
/// Where Windows keeps which icons are shown.
const ICONS: &str = r"Control Panel\NotifyIconSettings";

/// smixer's icon in the taskbar.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The site file, for the page's address.
    #[arg(long)]
    site: PathBuf,
    /// The folder for the log.
    #[arg(long)]
    log: Option<PathBuf>,
}

type Fault = Box<dyn std::error::Error>;

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    if sx_log::start("tray", cli.log.as_deref()).is_err() {
        return ExitCode::FAILURE;
    }
    match run(&cli.site) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the icon cannot go on");
            ExitCode::FAILURE
        }
    }
}

fn run(site: &Path) -> Result<(), Fault> {
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "smixer-tray");
    // SAFETY: a plain call; Windows closes the handle when the program ends.
    let _one = unsafe { CreateMutexW(None, true, w!("Local\\smixer-tray")) }?;
    // SAFETY: a plain call.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        tracing::info!("there is an icon already");
        return Ok(());
    }
    let place = Place::parse(&std::fs::read_to_string(site)?)?;
    let shown = view(None);
    let state = MenuItem::new(&shown.line, false, None);
    let open = MenuItem::new("Open smixer", true, None);
    let copy = MenuItem::new("Copy its address", true, None);
    let exit = MenuItem::new("Exit (smixer goes on)", true, None);
    let menu = Menu::new();
    menu.append_items(&[
        &state,
        &PredefinedMenuItem::separator(),
        &open,
        &copy,
        &PredefinedMenuItem::separator(),
        &exit,
    ])?;
    let tray = appear(&menu, &shown)?;
    let program = std::env::current_exe()?.display().to_string();
    let answers = ask(place.status());
    let mut shown = Some(shown);
    let mut refused = false;
    let mut looked: Option<Instant> = None;
    loop {
        pump();
        while let Ok(MenuEvent { id }) = MenuEvent::receiver().try_recv() {
            if id == open.id() {
                go_to(&place.here());
            } else if id == copy.id() {
                note(&place.everywhere(own_address()));
            } else if id == exit.id() {
                tracing::info!("ended by hand");
                return Ok(());
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                go_to(&place.here());
            }
        }
        while let Ok(answer) = answers.try_recv() {
            let now = view(answer.as_ref());
            if shown.as_ref() == Some(&now) && !refused {
                continue;
            }
            state.set_text(&now.line);
            match change(&tray, &now) {
                Ok(()) => {
                    tracing::info!(line = now.line, "it changed");
                    (shown, refused) = (Some(now), false);
                }
                // There is no taskbar while Windows' desktop starts again. The
                // next answer tries it again.
                Err(error) => {
                    if !refused {
                        tracing::warn!(%error, line = now.line, "Windows does not take the change yet");
                    }
                    refused = true;
                }
            }
        }
        if looked.is_none_or(|at| at.elapsed() >= LOOK) {
            looked = Some(Instant::now());
            if let Err(error) = bring_out(&program) {
                tracing::debug!(%error, "whether the icon is hidden is not known");
            }
        }
        // SAFETY: no handles are given; it returns when a message is there or
        // the time is over.
        unsafe { MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT) };
    }
}

fn icon(light: Light) -> Result<tray_icon::Icon, Fault> {
    Ok(tray_icon::Icon::from_rgba(picture(light), SIZE, SIZE)?)
}

fn change(tray: &TrayIcon, now: &View) -> Result<(), Fault> {
    tray.set_icon(Some(icon(now.light)?))?;
    tray.set_tooltip(Some(&now.line))?;
    Ok(())
}

/// Puts the icon into the taskbar once there is one.
fn appear(menu: &Menu, shown: &View) -> Result<TrayIcon, Fault> {
    loop {
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip(&shown.line)
            .with_icon(icon(shown.light)?);
        match builder.build() {
            Ok(tray) => return Ok(tray),
            Err(error) => {
                tracing::warn!(%error, "there is no place for the icon yet");
                std::thread::sleep(AGAIN);
            }
        }
    }
}

/// Asks the server again and again how smixer is.
fn ask(url: String) -> Receiver<Option<Status>> {
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let config = ureq::Agent::config_builder().timeout_global(Some(ANSWER));
        let agent = ureq::Agent::new_with_config(config.build());
        loop {
            let answer = agent.get(&url).call();
            let status = answer.and_then(|mut answer| answer.body_mut().read_json());
            if tell.send(status.ok()).is_err() {
                return;
            }
            std::thread::sleep(ASK);
        }
    });
    told
}

/// Handles what Windows sent to the icon and its menu.
fn pump() {
    let mut message = MSG::default();
    // SAFETY: the message is ours and is filled before it is read.
    unsafe {
        while PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
    }
}

fn go_to(url: &str) {
    // SAFETY: the texts live until the call returns.
    let opened = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(url),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // Windows says a number over 32 when it worked.
    if opened.0 as isize > 32 {
        tracing::info!(url, "opened");
    } else {
        tracing::error!(url, code = opened.0 as isize, "the browser did not open");
    }
}

fn note(url: &str) {
    match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(url)) {
        Ok(()) => tracing::info!(url, "copied"),
        Err(error) => tracing::error!(%error, "the address was not copied"),
    }
}

/// Has Windows show our icon beside the clock instead of behind the arrow.
fn bring_out(program: &str) -> std::io::Result<()> {
    let root = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(ICONS, KEY_READ)?;
    let known = root.enum_keys().filter_map(Result::ok).filter_map(|key| {
        let settings = root.open_subkey_with_flags(&key, KEY_READ).ok()?;
        Some(Icon {
            program: settings.get_value("ExecutablePath").ok()?,
            shown: settings.get_value("IsPromoted").ok(),
            key,
        })
    });
    let known: Vec<_> = known.collect();
    for key in hidden(&known, program) {
        let settings = root.open_subkey_with_flags(key, KEY_SET_VALUE)?;
        settings.set_value("IsPromoted", &1_u32)?;
        tracing::info!("the icon is shown beside the clock");
    }
    Ok(())
}
