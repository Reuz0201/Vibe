//! Системная сторона: значок у часов, перехват клавиш, мини-окно и плашка диктовки.
//! Всё живёт в одном потоке со своей очередью сообщений Windows.

#[cfg(windows)]
pub use imp::*;
#[cfg(not(windows))]
pub use stub::*;

#[cfg(windows)]
mod imp {
    use crate::core::{self, Phase};
    use crate::dictation::{self, Badge};
    use crate::{overlay, settings, win};
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::SeqCst};
    use std::time::Instant;
    use tiny_skia::Pixmap;
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    pub const CLASS: &str = "VibeShellWindow";
    pub const MSG_SHOW: u32 = WM_APP + 1;
    const MSG_TRAY: u32 = WM_APP + 2;
    const MSG_POKE: u32 = WM_APP + 3;
    const MSG_HIDE: u32 = WM_APP + 4;
    const FAST: u32 = 33;
    const SLOW: u32 = 500;

    static MAIN: AtomicIsize = AtomicIsize::new(0);
    static HOST: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR: AtomicU32 = AtomicU32::new(0);

    struct Drag {
        from: POINT,
        origin: POINT,
        moved: bool,
    }

    struct Ui {
        mini: HWND,
        badge: HWND,
        born: Instant,
        level: f32,
        interval: u32,
        drag: Option<Drag>,
        shown: Badge,
        /// Последнее нарисованное состояние мини-окна: в покое не перерисовываем.
        still: bool,
    }

    thread_local! {
        static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    }

    fn hwnd(a: &AtomicIsize) -> Option<HWND> {
        let h = a.load(SeqCst);
        (h != 0).then_some(HWND(h as _))
    }

    fn post(msg: u32) {
        if let Some(h) = hwnd(&HOST) {
            unsafe {
                let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn poke() {
        post(MSG_POKE);
    }
    pub fn hide_window() {
        post(MSG_HIDE);
    }

    pub fn window_handle(cc: &eframe::CreationContext) -> isize {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match cc.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        }
    }

    pub fn start(main: isize) {
        MAIN.store(main, SeqCst);
        std::thread::spawn(|| unsafe {
            if let Err(e) = run() {
                crate::log::error(&format!("значок у часов: {e}"));
            }
        });
    }

    unsafe fn run() -> windows::core::Result<()> {
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(PCWSTR::null())?.into();
            let class = HSTRING::from(CLASS);
            for (name, proc) in [(PCWSTR(class.as_ptr()), host_proc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), (w!("VibeOverlay"), overlay_proc)] {
                RegisterClassW(&WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(proc),
                    hInstance: inst,
                    lpszClassName: name,
                    hCursor: LoadCursorW(None, IDC_ARROW)?,
                    ..Default::default()
                });
            }
            let host = CreateWindowExW(WS_EX_TOOLWINDOW, PCWSTR(class.as_ptr()), w!("Vibe"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None)?;
            let layer = |extra| {
                CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | extra, w!("VibeOverlay"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)
            };
            let mini = layer(WINDOW_EX_STYLE(0))?;
            let badge = layer(WS_EX_TRANSPARENT)?;
            UI.with(|u| {
                *u.borrow_mut() = Some(Ui { mini, badge, born: Instant::now(), level: 0.0, interval: SLOW, drag: None, shown: Badge::Hidden, still: false })
            });
            HOST.store(host.0 as isize, SeqCst);
            TASKBAR.store(RegisterWindowMessageW(w!("TaskbarCreated")), SeqCst);
            tray(NIM_ADD, None);
            if let Some(m) = hwnd(&MAIN) {
                // Скруглённые углы Windows 11; на десятке вызов просто ничего не сделает.
                let round = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(m, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, size_of_val(&round) as u32);
                // Система оставляет сверху полоску в один пиксель, без этого она белая.
                let dark: i32 = 1;
                let _ = DwmSetWindowAttribute(m, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
            }
            SetTimer(Some(host), 1, SLOW, None);
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), Some(inst), 0);
            if let Err(e) = &hook {
                crate::log::error(&format!("перехват клавиш: {e}"));
            }
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            if let Ok(h) = hook {
                let _ = UnhookWindowsHookEx(h);
            }
            Ok(())
        }
    }

    unsafe extern "system" fn key_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            if code == HC_ACTION as i32 {
                let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
                let own = k.flags.0 & LLKHF_INJECTED.0 != 0 || k.dwExtraInfo == win::SIGNATURE;
                let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                if !own && dictation::on_key(k.vkCode as i32, down) {
                    return LRESULT(1);
                }
            }
            CallNextHookEx(None, code, w, l)
        }
    }

    // ------------------------------------------------ значок у часов

    fn wide<const N: usize>(s: &str) -> [u16; N] {
        let mut a = [0u16; N];
        let mut v: Vec<u16> = s.encode_utf16().take(N - 1).collect();
        // Не оставляем половинку составного символа.
        if v.last().is_some_and(|c| (0xD800..0xDC00).contains(c)) {
            v.pop();
        }
        a[..v.len()].copy_from_slice(&v);
        a
    }

    fn tray(op: NOTIFY_ICON_MESSAGE, note: Option<(&str, &str)>) {
        let Some(h) = hwnd(&HOST) else { return };
        unsafe {
            let mut d = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: h, uID: 1, ..Default::default() };
            if op == NIM_ADD {
                d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                d.uCallbackMessage = MSG_TRAY;
                d.szTip = wide("Vibe");
                let inst: HINSTANCE = GetModuleHandleW(PCWSTR::null()).map(Into::into).unwrap_or_default();
                // Иконка программы лежит в ресурсах под номером 1.
                d.hIcon = LoadIconW(Some(inst), PCWSTR(1 as _)).or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default();
            }
            if let Some((title, text)) = note {
                d.uFlags = NIF_INFO;
                d.dwInfoFlags = NIIF_NONE;
                d.szInfoTitle = wide(title);
                d.szInfo = wide(text);
            }
            let _ = Shell_NotifyIconW(op, &d);
        }
    }

    pub fn balloon(title: &str, text: &str) {
        tray(NIM_MODIFY, Some((title, text)));
    }

    pub fn close() {
        tray(NIM_DELETE, None);
    }

    unsafe fn show_main() {
        unsafe {
            if let Some(h) = hwnd(&MAIN) {
                let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
                let _ = SetForegroundWindow(h);
                crate::set_visible(true);
                core::repaint();
            }
        }
    }

    unsafe fn menu(h: HWND) {
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(m, MF_STRING, 1, w!("Открыть Vibe"));
            let _ = AppendMenuW(m, MF_STRING, 2, if core::is_listening() { w!("Не слушать") } else { w!("Слушать") });
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(m, MF_STRING, 3, w!("Выйти"));
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            // Без этого меню не закрывается щелчком мимо.
            let _ = SetForegroundWindow(h);
            let pick = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, h, None);
            let _ = DestroyMenu(m);
            match pick.0 {
                1 => show_main(),
                2 => core::toggle_listening(),
                3 => core::quit(),
                _ => {}
            }
        }
    }

    unsafe extern "system" fn host_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                MSG_SHOW => show_main(),
                MSG_HIDE => {
                    if let Some(m) = hwnd(&MAIN) {
                        let _ = ShowWindow(m, SW_HIDE);
                        crate::set_visible(false);
                        tick(h);
                    }
                }
                MSG_TRAY => match l.0 as u32 {
                    WM_LBUTTONUP | NIN_BALLOONUSERCLICK => show_main(),
                    WM_RBUTTONUP => menu(h),
                    _ => {}
                },
                WM_TIMER | MSG_POKE => tick(h),
                m if m == TASKBAR.load(SeqCst) && m != 0 => tray(NIM_ADD, None), // Проводник перезапустился
                _ => return DefWindowProcW(h, msg, w, l),
            }
            LRESULT(0)
        }
    }

    // ------------------------------------------------ мини-окно и плашка

    unsafe fn tick(host: HWND) {
        unsafe {
            if let Some(m) = hwnd(&MAIN) {
                crate::set_visible(IsWindowVisible(m).as_bool() && !IsIconic(m).as_bool());
            }
            let phase = core::phase();
            let badge = dictation::badge();
            UI.with(|u| {
                let Ok(mut u) = u.try_borrow_mut() else { return };
                let Some(u) = u.as_mut() else { return };
                let t = u.born.elapsed().as_secs_f32();
                let want = match (badge, phase) {
                    (Badge::Listening, _) => dictation::level(),
                    (_, Phase::Speaking) => crate::audio::output_level() * 1.3,
                    _ => core::level(),
                };
                u.level += (want.min(1.0) - u.level) * 0.4;

                let mini = settings::with(|s| s.mini_orb_enabled) && !crate::win_visible();
                if mini {
                    let still = phase == Phase::Idle;
                    let visible = IsWindowVisible(u.mini).as_bool();
                    if !(still && u.still && visible) {
                        if !visible {
                            place_mini(u.mini);
                        }
                        let scale = scale(u.mini);
                        if let Some(p) = overlay::mini(phase, u.level, t, scale) {
                            blit(u.mini, &p);
                        }
                        if !visible {
                            let _ = ShowWindow(u.mini, SW_SHOWNOACTIVATE);
                        }
                    }
                    u.still = still;
                } else {
                    let _ = ShowWindow(u.mini, SW_HIDE);
                }

                if badge != Badge::Hidden {
                    if u.shown == Badge::Hidden {
                        // Место выбираем один раз: пока человек говорит, курсор стоит.
                        place_badge(u.badge);
                    }
                    if let Some(p) = overlay::badge(badge, u.level, t, scale(u.badge)) {
                        blit(u.badge, &p);
                    }
                    let _ = ShowWindow(u.badge, SW_SHOWNOACTIVATE);
                } else if u.shown != Badge::Hidden {
                    let _ = ShowWindow(u.badge, SW_HIDE);
                }
                u.shown = badge;

                let fast = badge != Badge::Hidden || (mini && phase != Phase::Idle);
                let interval = if fast { FAST } else { SLOW };
                if interval != u.interval {
                    u.interval = interval;
                    SetTimer(Some(host), 1, interval, None);
                }
            });
        }
    }

    unsafe fn scale(h: HWND) -> f32 {
        unsafe { GetDpiForWindow(h).max(96) as f32 / 96.0 }
    }

    unsafe fn blit(h: HWND, p: &Pixmap) {
        unsafe {
            let (w, hh) = (p.width() as i32, p.height() as i32);
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let mut bits = std::ptr::null_mut();
            if let Ok(bmp) = CreateDIBSection(Some(mem), &win::bitmap_info(w, hh), DIB_RGB_COLORS, &mut bits, None, 0) {
                let dst = std::slice::from_raw_parts_mut(bits as *mut u8, p.data().len());
                for (d, s) in dst.chunks_exact_mut(4).zip(p.data().chunks_exact(4)) {
                    d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
                }
                let old = SelectObject(mem, bmp.into());
                let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                let _ = UpdateLayeredWindow(h, Some(screen), None, Some(&SIZE { cx: w, cy: hh }), Some(mem), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
                SelectObject(mem, old);
                let _ = DeleteObject(bmp.into());
            }
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
        }
    }

    unsafe fn move_to(h: HWND, x: i32, y: i32) {
        unsafe {
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    unsafe fn place_mini(h: HWND) {
        unsafe {
            let saved = settings::with(|s| s.mini_orb_x.zip(s.mini_orb_y)).map(|(x, y)| POINT { x: x as i32, y: y as i32 });
            // Запомненный монитор могли отключить — тогда в угол основного.
            let p = saved.filter(|p| !MonitorFromPoint(POINT { x: p.x + 20, y: p.y + 20 }, MONITOR_DEFAULTTONULL).is_invalid()).unwrap_or_else(|| {
                let mut r = RECT::default();
                let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut r as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
                let k = scale(h);
                POINT { x: r.right - ((overlay::MINI.0 + 20.0) * k) as i32, y: r.bottom - ((overlay::MINI.1 + 20.0) * k) as i32 }
            });
            move_to(h, p.x, p.y);
        }
    }

    /// Плашку ставим под мигающий курсор ввода. Chrome и похожие программы
    /// Windows о нём не сообщают — тогда у нижнего края их окна.
    unsafe fn place_badge(h: HWND) {
        unsafe {
            let fg = GetForegroundWindow();
            let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
            let c = GetGUIThreadInfo(GetWindowThreadProcessId(fg, None), &mut info).is_ok().then_some(info.rcCaret);
            if let Some(c) = c.filter(|c| !info.hwndCaret.is_invalid() && c.bottom > c.top) {
                let mut p = POINT { x: c.left, y: c.bottom };
                if ClientToScreen(info.hwndCaret, &mut p).as_bool() {
                    move_to(h, p.x, p.y + 8);
                    return;
                }
            }
            let mut r = RECT::default();
            if GetWindowRect(fg, &mut r).is_ok() {
                let k = scale(h);
                move_to(h, (r.left + r.right) / 2 - (overlay::BADGE.0 * k / 2.0) as i32, r.bottom - (110.0 * k) as i32);
            }
        }
    }

    unsafe extern "system" fn overlay_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            let cursor = || {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                p
            };
            match msg {
                WM_LBUTTONDOWN => {
                    let mut r = RECT::default();
                    let _ = GetWindowRect(h, &mut r);
                    SetCapture(h);
                    UI.with(|u| if let Some(u) = u.borrow_mut().as_mut() {
                        u.drag = Some(Drag { from: cursor(), origin: POINT { x: r.left, y: r.top }, moved: false });
                    });
                }
                WM_MOUSEMOVE => {
                    let to = UI.with(|u| {
                        let mut u = u.borrow_mut();
                        let d = u.as_mut()?.drag.as_mut()?;
                        let p = cursor();
                        let (dx, dy) = (p.x - d.from.x, p.y - d.from.y);
                        d.moved |= dx.abs() + dy.abs() > 5;
                        d.moved.then_some((d.origin.x + dx, d.origin.y + dy))
                    });
                    if let Some((x, y)) = to {
                        move_to(h, x, y);
                    }
                }
                WM_LBUTTONUP => {
                    let d = UI.with(|u| u.borrow_mut().as_mut().and_then(|u| u.drag.take()));
                    let _ = ReleaseCapture();
                    match d {
                        Some(d) if d.moved => {
                            let mut r = RECT::default();
                            let _ = GetWindowRect(h, &mut r);
                            settings::update(|s| (s.mini_orb_x, s.mini_orb_y) = (Some(r.left as f64), Some(r.top as f64)));
                        }
                        Some(_) if crate::tts::is_speaking() => core::hush(),
                        Some(_) => core::toggle_listening(),
                        None => {}
                    }
                }
                WM_LBUTTONDBLCLK => {
                    // Первый щелчок уже переключил микрофон — возвращаем как было.
                    core::toggle_listening();
                    show_main();
                }
                WM_RBUTTONUP => {
                    if let Some(host) = hwnd(&HOST) {
                        menu(host);
                    }
                }
                WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                _ => return DefWindowProcW(h, msg, w, l),
            }
            LRESULT(0)
        }
    }
}

#[cfg(not(windows))]
mod stub {
    pub fn poke() {}
    pub fn close() {}
    pub fn hide_window() {}
    pub fn start(_: isize) {}
    pub fn window_handle(_: &eframe::CreationContext) -> isize {
        0
    }
    pub fn balloon(title: &str, text: &str) {
        eprintln!("[уведомление] {title}: {text}");
    }
}
