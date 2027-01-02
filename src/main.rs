//! Tray panel listing T3 Code's open and working threads, and the project each is on.
//!
//! It never notifies: it only shows something when you click it. Click elsewhere or press Esc to
//! hide it, or pin it to keep it open. Drag it by the top to move it.
#![windows_subsystem = "windows"]

mod draw;
mod settings;
mod threads;

use draw::{Content, Painter, View, HEAD, PIN, W};
use settings::Settings;
use std::cell::RefCell;
use std::time::{Duration, Instant};
use threads::Load;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("T3TrackerPanel");
const WM_TRAY: u32 = WM_APP + 1;
const WM_LOADED: u32 = WM_APP + 2;
const WM_SHOW: u32 = WM_APP + 3;
const REFRESH: usize = 1;
const TRAY_RETRY: usize = 2;
const MAX_BODY: f32 = 760.0;
const GAP: f32 = 12.0;

const MENU_OPEN: usize = 1;
const MENU_PIN: usize = 2;
const MENU_CORNER: usize = 3;
const MENU_STARTUP: usize = 4;
const MENU_QUIT: usize = 5;
const MENU_TOP: usize = 6;
const MENU_BOTTOM: usize = 7;
const MENU_LINES: usize = 8;
const MENU_LONGEST: usize = 9;
const MENU_RECENT: usize = 10;
const MENU_RESET: usize = 11;

struct App {
    painter: Painter,
    settings: Settings,
    content: Content,
    demo: bool,
    loading: bool,
    folded: [bool; 3],
    scroll: f32,
    hover_pin: bool,
    moving: bool,
    /// Where the mouse was when the panel was opened: it appears on that monitor.
    opened_at: POINT,
    hidden: Instant,
    taskbar_created: u32,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Borrow the app. Windows calls back into `procedure` from many functions, so nothing that
/// can send a message to our own window may be called in here.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}

fn main() -> Result<()> {
    // A tracker launched from an Electron terminal must open desktop links in GUI mode.
    std::env::remove_var("ELECTRON_RUN_AS_NODE");
    let flags: Vec<String> = std::env::args().skip(1).collect();
    let demo = flags.iter().any(|f| f == "--demo");
    unsafe {
        let _mutex = if demo { None } else { Some(CreateMutexW(None, false, w!("Local\\T3TrackerPanel"))?) };
        if !demo && GetLastError() == ERROR_ALREADY_EXISTS {
            // already running: ask that copy to show its panel
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            if let Ok(window) = FindWindowW(CLASS, None) {
                PostMessageW(Some(window), WM_SHOW, WPARAM(0), LPARAM(0))?;
            }
            return Ok(());
        }

        let instance = HINSTANCE::from(GetModuleHandleW(None)?);
        let class = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // the demo is its own class, so opening the app never finds it
            lpszClassName: if demo { w!("T3TrackerDemo") } else { CLASS },
            ..Default::default()
        };
        RegisterClassW(&class);
        let app = App {
            painter: Painter::new()?,
            settings: if demo { Settings { pinned: true, place: None, display: Default::default() } } else { Settings::read() },
            content: Content::Loading,
            demo,
            loading: false,
            folded: [false; 3],
            scroll: 0.0,
            hover_pin: false,
            moving: false,
            opened_at: POINT::default(),
            hidden: Instant::now() - Duration::from_secs(1),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
        };
        APP.with(|a| *a.borrow_mut() = Some(app));
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class.lpszClassName, w!("T3 Tracker"), WS_POPUP,
            0, 0, W as i32, 200, None, None, Some(instance), None,
        )?;
        let round = DWMWCP_ROUND; // Windows 11 only; Windows 10 keeps square corners
        let _ = DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        if !demo {
            add_tray(window);
        }
        if !flags.iter().any(|f| f == "--hidden") {
            show(window);
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
        if !demo {
            let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(window));
        }
        // let go of the graphics objects before Windows unloads their code
        let app = APP.with(|a| a.borrow_mut().take());
        drop(app);
        let _ = DestroyWindow(window);
    }
    Ok(())
}

fn tray_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    unsafe {
        let instance = GetModuleHandleW(None).map(HINSTANCE::from).ok();
        let size = GetSystemMetrics(SM_CXSMICON);
        if let Ok(icon) = LoadImageW(instance, PCWSTR(1 as _), IMAGE_ICON, size, size, LR_SHARED) {
            data.hIcon = HICON(icon.0);
        }
    }
    for (to, from) in data.szTip.iter_mut().zip("T3 Tracker".encode_utf16()) {
        *to = from;
    }
    data
}

fn add_tray(window: HWND) {
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, &tray_data(window)).as_bool() {
            let _ = KillTimer(Some(window), TRAY_RETRY);
        } else {
            SetTimer(Some(window), TRAY_RETRY, 2000, None); // at sign-in the taskbar may not be ready yet
        }
    }
}

/// Read the threads on another thread, so the panel never freezes.
fn refresh(window: HWND) {
    let Some(demo) = with(|app| (!std::mem::replace(&mut app.loading, true)).then_some(app.demo)).flatten() else {
        return;
    };
    let window = window.0 as usize;
    std::thread::spawn(move || {
        let loaded = Box::into_raw(Box::new(if demo { threads::demo() } else { threads::load() }));
        let window = HWND(window as _);
        unsafe {
            if PostMessageW(Some(window), WM_LOADED, WPARAM(0), LPARAM(loaded as isize)).is_err() {
                drop(Box::from_raw(loaded));
            }
        }
    });
}

fn loaded(window: HWND, result: Load) {
    with(|app| {
        app.loading = false;
        app.content = match result {
            Load::Threads(mut threads) => {
                threads::sort_threads(&mut threads, app.settings.display);
                Content::Threads(threads)
            }
            Load::NotRunning => {
                Content::Message("Not running", "T3 Code isn't running", "Open it and your threads will show up here")
            }
            Load::NotInstalled => {
                Content::Message("Not found", "T3 Code wasn't found on this PC", "Install and open it, then look here again")
            }
            Load::Unreadable => {
                Content::Message("Can't read", "Couldn't read T3 Code's threads", "Try updating T3 Code or T3 Tracker")
            }
        };
    });
    place(window);
}

fn monitor_info(monitor: HMONITOR) -> (RECT, f32) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut same) = (96, 96);
    unsafe {
        let _ = GetMonitorInfoW(monitor, &mut info);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
    }
    (info.rcWork, dpi as f32 / 96.0)
}

/// Size the panel to its content. It sits where it was dragged to, or else in the bottom-right
/// corner of the monitor it was opened on.
fn place(window: HWND) {
    let Some(Some((x, y, width, height))) = with(|app| {
        if app.moving {
            return None;
        }
        // a spot on a monitor that is no longer connected is ignored
        let dragged = app.settings.place.and_then(|(x, y)| {
            let middle = POINT { x: x + 100, y: y + 20 };
            let monitor = unsafe { MonitorFromPoint(middle, MONITOR_DEFAULTTONULL) };
            (!monitor.is_invalid()).then_some((monitor, x, y))
        });
        let monitor = dragged.map_or_else(
            || unsafe { MonitorFromPoint(app.opened_at, MONITOR_DEFAULTTONEAREST) },
            |(monitor, ..)| monitor,
        );
        let (area, scale) = monitor_info(monitor);
        let room = ((area.bottom - area.top) as f32 / scale - HEAD - 2.0 * GAP).clamp(100.0, MAX_BODY);
        let full = draw::body_height(&app.content, app.folded);
        app.scroll = app.scroll.clamp(0.0, (full - full.min(room)).max(0.0));

        let width = (W * scale).round() as i32;
        let height = ((HEAD + full.min(room)) * scale).round() as i32;
        let gap = (GAP * scale).round() as i32;
        let (x, y) = match dragged {
            Some((_, x, y)) => (
                x.min(area.right - width).max(area.left),
                y.min(area.bottom - height).max(area.top),
            ),
            None => (area.right - gap - width, area.bottom - gap - height),
        };
        Some((x, y, width, height))
    }) else {
        return;
    };
    unsafe {
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE);
        let _ = InvalidateRect(Some(window), None, false);
    }
}

fn show(window: HWND) {
    let mut mouse = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut mouse);
        if !IsWindowVisible(window).as_bool() {
            with(|app| {
                app.opened_at = mouse;
                app.scroll = 0.0;
            });
            place(window);
        }
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window); // so that clicking elsewhere is noticed
        SetTimer(Some(window), REFRESH, 3000, None);
    }
    refresh(window);
}

fn hide(window: HWND) {
    unsafe {
        if !IsWindowVisible(window).as_bool() {
            return;
        }
        if with(|app| app.demo) == Some(true) {
            PostQuitMessage(0);
        }
        let _ = KillTimer(Some(window), REFRESH); // nothing is read while it is hidden
        with(|app| app.hidden = Instant::now());
        let _ = ShowWindow(window, SW_HIDE);
    }
}

fn change(window: HWND, f: impl FnOnce(&mut App)) {
    with(|app| {
        f(app);
        if !app.demo {
            app.settings.write();
        }
    });
    place(window);
}

fn tray_menu(window: HWND) {
    let Some((pinned, moved, display)) = with(|app| (app.settings.pinned, app.settings.place.is_some(), app.settings.display)) else { return };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let tick = |on: bool| if on { MF_STRING | MF_CHECKED } else { MF_STRING };
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Open"));
        let _ = AppendMenuW(menu, tick(pinned), MENU_PIN, w!("Pin (stay open)"));
        let _ = AppendMenuW(menu, if moved { MF_STRING } else { MF_GRAYED }, MENU_CORNER, w!("Move back to the corner"));
        if let Ok(options) = CreatePopupMenu() {
            let _ = AppendMenuW(options, tick(!display.bottom), MENU_TOP, w!("Working at top"));
            let _ = AppendMenuW(options, tick(display.bottom), MENU_BOTTOM, w!("Working at bottom"));
            let _ = AppendMenuW(options, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(options, tick(display.show_lines), MENU_LINES, w!("Dividers between working threads"));
            let _ = AppendMenuW(options, tick(display.longest_first), MENU_LONGEST, w!("Longest-running first"));
            let _ = AppendMenuW(options, tick(!display.chronological), MENU_RECENT, w!("Prioritize finishes from the last hour"));
            let _ = AppendMenuW(options, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(options, MF_STRING, MENU_RESET, w!("Reset display settings"));
            let _ = AppendMenuW(menu, MF_POPUP, options.0 as usize, w!("Display"));
        }
        let _ = AppendMenuW(menu, tick(settings::starts_with_windows()), MENU_STARTUP, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));
        let _ = SetMenuDefaultItem(menu, MENU_OPEN as u32, 0);
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        let _ = SetForegroundWindow(window); // or the menu doesn't close when clicking elsewhere
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, mouse.x, mouse.y, None, window, None);
        let _ = DestroyMenu(menu);
        match picked.0 as usize {
            MENU_OPEN => show(window),
            MENU_PIN => change(window, |app| app.settings.pinned = !pinned),
            MENU_CORNER => change(window, |app| app.settings.place = None),
            MENU_STARTUP => settings::toggle_startup(),
            choice @ MENU_TOP..=MENU_RESET => change(window, |app| {
                let d = &mut app.settings.display;
                match choice {
                    MENU_TOP | MENU_BOTTOM => d.bottom = choice == MENU_BOTTOM,
                    MENU_LINES => d.show_lines = !d.show_lines,
                    MENU_LONGEST => d.longest_first = !d.longest_first,
                    MENU_RECENT => d.chronological = !d.chronological,
                    _ => *d = Default::default(),
                }
                if let Content::Threads(threads) = &mut app.content {
                    threads::sort_threads(threads, *d);
                }
                app.scroll = 0.0;
            }),
            MENU_QUIT => PostQuitMessage(0),
            _ => {}
        }
    }
}

/// A mouse position inside the panel, in the units everything is drawn in.
fn point(window: HWND, lparam: LPARAM) -> (f32, f32) {
    let scale = unsafe { GetDpiForWindow(window) } as f32 / 96.0;
    ((lparam.0 as i16) as f32 / scale, ((lparam.0 >> 16) as i16) as f32 / scale)
}

fn over_pin((x, y): (f32, f32)) -> bool {
    x >= PIN[0] && x < PIN[2] && y >= PIN[1] && y < PIN[3]
}

fn over_fold((_, y): (f32, f32)) -> Option<usize> {
    if y < HEAD { return None }
    with(|app| draw::heading_at(&app.content, app.folded, y - HEAD + app.scroll)).flatten()
}

extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                BeginPaint(window, &mut paint);
                with(|app| {
                    let view = View {
                        content: &app.content,
                        folded: app.folded,
                        display: app.settings.display,
                        scroll: app.scroll,
                        pinned: app.settings.pinned,
                        hover_pin: app.hover_pin,
                    };
                    let _ = app.painter.paint(window, &view);
                });
                let _ = EndPaint(window, &paint);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_TIMER if wparam.0 == REFRESH => refresh(window),
            WM_TIMER if wparam.0 == TRAY_RETRY => add_tray(window),
            WM_LOADED => loaded(window, *Box::from_raw(lparam.0 as *mut Load)),
            WM_SHOW => show(window),
            WM_ACTIVATE if wparam.0 as u32 & 0xffff == WA_INACTIVE => {
                if with(|app| app.settings.pinned) == Some(false) {
                    hide(window);
                }
            }
            WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => hide(window),
            WM_CLOSE => hide(window),

            // the header is a title bar: Windows does the dragging
            WM_NCHITTEST => {
                let mut mouse = POINT { x: lparam.0 as i16 as i32, y: (lparam.0 >> 16) as i16 as i32 };
                let _ = ScreenToClient(window, &mut mouse);
                let scale = GetDpiForWindow(window) as f32 / 96.0;
                let at = (mouse.x as f32 / scale, mouse.y as f32 / scale);
                let part = if at.1 < HEAD && !over_pin(at) { HTCAPTION } else { HTCLIENT };
                return LRESULT(part as isize);
            }
            WM_NCLBUTTONDBLCLK => change(window, |app| app.settings.place = None),
            WM_NCRBUTTONDOWN | WM_NCRBUTTONUP => {} // no system menu
            WM_ENTERSIZEMOVE => {
                with(|app| app.moving = true);
            }
            WM_MOVING => {
                // set here rather than at the end, so a click without moving changes nothing
                let to = *(lparam.0 as *const RECT);
                with(|app| app.settings.place = Some((to.left, to.top)));
                return LRESULT(1);
            }
            WM_EXITSIZEMOVE => {
                with(|app| app.moving = false);
                change(window, |_| {});
            }
            WM_DPICHANGED => {
                // dragged onto a monitor with another scale; otherwise `place` already chose the size
                if with(|app| app.moving) == Some(true) {
                    let to = *(lparam.0 as *const RECT);
                    let (width, height) = (to.right - to.left, to.bottom - to.top);
                    let _ = SetWindowPos(window, None, to.left, to.top, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                let _ = InvalidateRect(Some(window), None, false);
            }
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                if IsWindowVisible(window).as_bool() {
                    place(window);
                }
            }

            WM_MOUSEMOVE => {
                let at = point(window, lparam);
                let hover = over_pin(at);
                if with(|app| std::mem::replace(&mut app.hover_pin, hover) != hover) == Some(true) {
                    let _ = InvalidateRect(Some(window), None, false);
                }
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut track);
                let hand = hover || over_fold(at).is_some() || with(|app| {
                    draw::card_at(&app.content, app.folded, at, app.scroll).is_some()
                }).unwrap_or(false);
                if let Ok(cursor) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                    SetCursor(Some(cursor));
                }
            }
            WM_SETCURSOR if lparam.0 as u32 & 0xffff == HTCLIENT => return LRESULT(1), // set above
            WM_MOUSELEAVE => {
                with(|app| app.hover_pin = false);
                let _ = InvalidateRect(Some(window), None, false);
            }
            WM_LBUTTONDOWN => {
                let at = point(window, lparam);
                if over_pin(at) {
                    change(window, |app| app.settings.pinned = !app.settings.pinned);
                } else if let Some(i) = over_fold(at) {
                    with(|app| app.folded[i] = !app.folded[i]);
                    place(window);
                } else if let Some(id) = with(|app| {
                    draw::card_at(&app.content, app.folded, at, app.scroll).map(str::to_owned)
                }).flatten() {
                    let opened = threads::thread_link(&id).is_some_and(|link| {
                        let url = windows::core::HSTRING::from(link);
                        ShellExecuteW(Some(window), w!("open"), &url, None, None, SW_SHOWNORMAL).0 as isize > 32
                    });
                    if !opened {
                        MessageBoxW(Some(window), w!("Could not open this thread in T3 Code."), w!("T3 Tracker"), MB_ICONWARNING);
                    }
                }
            }
            WM_RBUTTONUP => tray_menu(window),
            WM_MOUSEWHEEL => {
                let notches = (wparam.0 >> 16) as i16 as f32 / 120.0;
                with(|app| app.scroll -= notches * 60.0);
                place(window); // keeps it within the list
            }

            WM_TRAY => match lparam.0 as u32 {
                WM_LBUTTONUP => {
                    // clicking the icon has just hidden an open panel: leave it hidden
                    let just_hidden = with(|app| app.hidden.elapsed() < Duration::from_millis(400)) == Some(true);
                    if IsWindowVisible(window).as_bool() {
                        hide(window);
                    } else if !just_hidden {
                        show(window);
                    }
                }
                WM_RBUTTONUP => tray_menu(window),
                _ => {}
            },
            WM_DESTROY => PostQuitMessage(0),
            _ => {
                if with(|app| !app.demo && message == app.taskbar_created) == Some(true) {
                    add_tray(window); // Explorer restarted
                }
                return DefWindowProcW(window, message, wparam, lparam);
            }
        }
        LRESULT(0)
    }
}
