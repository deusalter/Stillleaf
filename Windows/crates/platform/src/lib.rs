//! The system signals that decide whether reading time can be credited on Windows, standing in for the
//! Mac's `SystemEligibility`:
//!
//! - the session is unlocked (`WTSRegisterSessionNotification`: lock, unlock, remote/console disconnect);
//! - the machine is awake (`WM_POWERBROADCAST` suspend/resume, including Modern Standby);
//! - the display is on (`GUID_CONSOLE_DISPLAY_STATE`), the Mac's "display asleep";
//! - the reader window is in front, visible and not minimised;
//! - uptime that stops during sleep (`QueryUnbiasedInterruptTime`), like the Mac's `systemUptime`, so a
//!   sleep shows up to the tracking engine as a clock discontinuity, exactly as on the Mac.
//!
//! Idle input (`idle_seconds`) is for Discord's inactivity expiry only, never for crediting time.
//! Other platforms get stand-ins so the crates that use this one still build and test anywhere.

use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemState {
    pub locked: bool,
    pub suspended: bool,
    pub display_on: bool,
}

impl Default for SystemState {
    fn default() -> Self {
        SystemState {
            locked: false,
            suspended: false,
            display_on: true,
        }
    }
}

impl SystemState {
    /// Whether the system itself allows crediting reading right now.
    pub fn allows_reading(&self) -> bool {
        !self.locked && !self.suspended && self.display_on
    }
}

/// Watches lock, power and display changes on its own thread and calls `on_change` after each.
pub struct SystemMonitor {
    state: Arc<Mutex<SystemState>>,
    #[cfg(windows)]
    _thread: std::thread::JoinHandle<()>,
}

impl SystemMonitor {
    pub fn start(on_change: impl Fn(SystemState) + Send + 'static) -> std::io::Result<Self> {
        let state = Arc::new(Mutex::new(SystemState::default()));
        #[cfg(windows)]
        {
            let thread = win::spawn(state.clone(), Box::new(on_change))?;
            Ok(SystemMonitor {
                state,
                _thread: thread,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = on_change;
            Ok(SystemMonitor { state })
        }
    }

    pub fn state(&self) -> SystemState {
        *self.state.lock().unwrap()
    }
}

/// Seconds of uptime that do not advance while the machine sleeps.
pub fn uptime() -> f64 {
    #[cfg(windows)]
    {
        win::unbiased_uptime()
    }
    #[cfg(not(windows))]
    {
        use std::sync::OnceLock;
        use std::time::Instant;
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
}

/// Seconds since the last keyboard or mouse input in this session.
pub fn idle_seconds() -> f64 {
    #[cfg(windows)]
    {
        win::idle_seconds()
    }
    #[cfg(not(windows))]
    {
        0.0
    }
}

/// This PC's Windows version as (major, minor, build), e.g. (10, 0, 26100) for Windows 11 24H2.
/// Read with RtlGetVersion, which is not subject to the compatibility shims GetVersionEx has.
pub fn system_version() -> (i64, i64, i64) {
    #[cfg(windows)]
    {
        win::system_version()
    }
    #[cfg(not(windows))]
    {
        (0, 0, 0)
    }
}

/// Tells the person why Stillleaf cannot start, when there is no window yet to say it in.
pub fn show_startup_error(message: &str) {
    #[cfg(windows)]
    win::message_box("Stillleaf could not start", message);
    #[cfg(not(windows))]
    eprintln!("Stillleaf could not start: {message}");
}

/// Whether the window with this native handle is the foreground window (or owns it, such as an open
/// dialog), is visible, and is not minimised.
pub fn is_in_front(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        win::is_in_front(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        true
    }
}

#[cfg(windows)]
mod win {
    use super::SystemState;
    use std::sync::{Arc, Mutex};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{
        RegisterPowerSettingNotification, RegisterSuspendResumeNotification, POWERBROADCAST_SETTING,
    };
    use windows::Win32::System::RemoteDesktop::{
        WTSFreeMemory, WTSQuerySessionInformationW, WTSRegisterSessionNotification,
        WTSSessionInfoEx, NOTIFY_FOR_THIS_SESSION, WTSINFOEXW, WTS_CURRENT_SERVER_HANDLE,
        WTS_CURRENT_SESSION,
    };
    use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
    use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetAncestor, GetForegroundWindow,
        GetMessageW, GetWindowLongPtrW, IsIconic, IsWindowVisible, RegisterClassW,
        SetWindowLongPtrW, TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, GA_ROOTOWNER,
        GWLP_USERDATA, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND,
        PBT_POWERSETTINGCHANGE, WINDOW_EX_STYLE, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
        WNDCLASSW, WS_OVERLAPPED,
    };

    // WM_WTSSESSION_CHANGE codes (winuser.h).
    const WTS_CONSOLE_CONNECT: usize = 0x1;
    const WTS_CONSOLE_DISCONNECT: usize = 0x2;
    const WTS_REMOTE_CONNECT: usize = 0x3;
    const WTS_REMOTE_DISCONNECT: usize = 0x4;
    const WTS_SESSION_LOCK: usize = 0x7;
    const WTS_SESSION_UNLOCK: usize = 0x8;
    // WTSINFOEX_LEVEL1.SessionFlags (Windows 8 and later).
    const WTS_SESSIONSTATE_LOCK: i32 = 0;

    struct Context {
        state: Arc<Mutex<SystemState>>,
        on_change: Box<dyn Fn(SystemState) + Send>,
    }

    pub fn spawn(
        state: Arc<Mutex<SystemState>>,
        on_change: Box<dyn Fn(SystemState) + Send>,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        if session_locked() {
            state.lock().unwrap().locked = true;
        }
        let (ready, started) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("stillleaf-system-signals".into())
            .spawn(move || {
                // The context lives as long as this thread's message loop, which lasts for the process.
                let context = Box::into_raw(Box::new(Context { state, on_change }));
                match unsafe { create_listener(context) } {
                    Ok(()) => {
                        let _ = ready.send(Ok(()));
                        unsafe { pump() };
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        drop(unsafe { Box::from_raw(context) });
                    }
                }
            })?;
        started
            .recv()
            .map_err(std::io::Error::other)?
            .map(|()| thread)
    }

    /// A hidden top-level window: message-only windows do not receive power broadcasts.
    unsafe fn create_listener(context: *mut Context) -> std::io::Result<()> {
        let instance = GetModuleHandleW(None).map_err(std::io::Error::other)?;
        let class = w!("StillleafSystemSignals");
        let definition = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&definition);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(std::io::Error::other)?;
        SetWindowLongPtrW(window, GWLP_USERDATA, context as isize);
        WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION)
            .map_err(std::io::Error::other)?;
        RegisterPowerSettingNotification(
            HANDLE(window.0),
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
        .map_err(std::io::Error::other)?;
        // Modern Standby machines report suspend and resume here rather than only by broadcast.
        RegisterSuspendResumeNotification(HANDLE(window.0), DEVICE_NOTIFY_WINDOW_HANDLE)
            .map_err(std::io::Error::other)?;
        Ok(())
    }

    unsafe fn pump() {
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    unsafe extern "system" fn window_procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let context = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Context;
        if !context.is_null() {
            let context = &*context;
            let change: Option<fn(&mut SystemState, usize, isize)> = match message {
                WM_WTSSESSION_CHANGE => Some(|state, code, _| match code {
                    WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => {
                        state.locked = true
                    }
                    WTS_SESSION_UNLOCK => state.locked = false,
                    WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => {
                        state.locked = super::win::session_locked()
                    }
                    _ => {}
                }),
                WM_POWERBROADCAST => Some(|state, code, lparam| match code as u32 {
                    PBT_APMSUSPEND => state.suspended = true,
                    PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => state.suspended = false,
                    PBT_POWERSETTINGCHANGE if lparam != 0 => {
                        // SAFETY: Windows passes a POWERBROADCAST_SETTING for PBT_POWERSETTINGCHANGE.
                        let setting = unsafe { &*(lparam as *const POWERBROADCAST_SETTING) };
                        if setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE
                            && setting.DataLength >= 1
                        {
                            // 0 off, 1 on, 2 dimmed: a dimmed display is still showing the page.
                            state.display_on = setting.Data[0] != 0;
                        }
                    }
                    _ => {}
                }),
                _ => None,
            };
            if let Some(apply) = change {
                let snapshot = {
                    let mut state = context.state.lock().unwrap();
                    let before = *state;
                    apply(&mut state, wparam.0, lparam.0);
                    (*state != before).then_some(*state)
                };
                if let Some(state) = snapshot {
                    (context.on_change)(state);
                }
                if message == WM_POWERBROADCAST {
                    return LRESULT(1);
                }
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }

    pub fn session_locked() -> bool {
        unsafe {
            let mut buffer = windows::core::PWSTR::null();
            let mut bytes = 0u32;
            if WTSQuerySessionInformationW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                WTS_CURRENT_SESSION,
                WTSSessionInfoEx,
                &mut buffer,
                &mut bytes,
            )
            .is_err()
                || buffer.is_null()
            {
                return false;
            }
            let info = &*(buffer.0 as *const WTSINFOEXW);
            let locked =
                info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK;
            WTSFreeMemory(buffer.0 as *mut _);
            locked
        }
    }

    pub fn system_version() -> (i64, i64, i64) {
        use windows::Wdk::System::SystemServices::RtlGetVersion;
        use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: RtlGetVersion fills the structure whose size it is given.
        let status = unsafe { RtlGetVersion(&mut info) };
        if status.is_err() {
            return (0, 0, 0);
        }
        (
            info.dwMajorVersion as i64,
            info.dwMinorVersion as i64,
            info.dwBuildNumber as i64,
        )
    }

    pub fn message_box(title: &str, message: &str) {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (title, message) = (wide(title), wide(message));
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(message.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    pub fn unbiased_uptime() -> f64 {
        let mut ticks = 0u64;
        // 100-nanosecond units, excluding time asleep or hibernating.
        unsafe {
            let _ = QueryUnbiasedInterruptTime(&mut ticks);
        }
        ticks as f64 / 10_000_000.0
    }

    pub fn idle_seconds() -> f64 {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        unsafe {
            if !GetLastInputInfo(&mut info).as_bool() {
                return 0.0;
            }
            let now = windows::Win32::System::SystemInformation::GetTickCount();
            now.wrapping_sub(info.dwTime) as f64 / 1000.0
        }
    }

    pub fn is_in_front(hwnd: isize) -> bool {
        unsafe {
            let window = HWND(hwnd as *mut _);
            if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
                return false;
            }
            let foreground = GetForegroundWindow();
            if foreground.0.is_null() {
                return false;
            }
            foreground == window || GetAncestor(foreground, GA_ROOTOWNER) == window
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn reads_a_windows_10_or_later_version() {
        let (major, _, build) = system_version();
        assert_eq!(major, 10, "Windows 10 and 11 both report major version 10");
        assert!(build >= 10_240, "build {build}");
    }

    #[test]
    fn uptime_moves_forward() {
        let first = uptime();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let second = uptime();
        assert!(second > first, "{first} then {second}");
    }

    #[test]
    fn default_state_allows_reading_and_each_signal_blocks_it() {
        let open = SystemState::default();
        assert!(open.allows_reading());
        assert!(!SystemState {
            locked: true,
            ..open
        }
        .allows_reading());
        assert!(!SystemState {
            suspended: true,
            ..open
        }
        .allows_reading());
        assert!(!SystemState {
            display_on: false,
            ..open
        }
        .allows_reading());
    }

    #[test]
    fn monitor_starts_and_reports_an_unlocked_test_session() {
        let monitor = SystemMonitor::start(|_| {}).expect("monitor starts");
        // Tests run in an unlocked, awake session with the display on.
        assert!(monitor.state().allows_reading());
    }
}
