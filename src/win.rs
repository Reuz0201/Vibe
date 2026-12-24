//! Всё, что ассистент просит у Windows. На других системах — заглушки,
//! чтобы логику можно было собирать и проверять где угодно.

/// Код клавиш, которыми пользуемся.
pub mod vk {
    pub const BACK: u16 = 0x08;
    pub const RETURN: u16 = 0x0D;
    pub const ESCAPE: u16 = 0x1B;
    pub const D: u16 = 0x44;
    pub const LWIN: u16 = 0x5B;
    pub const MUTE: u16 = 0xAD;
    pub const MEDIA_NEXT: u16 = 0xB0;
    pub const MEDIA_PREV: u16 = 0xB1;
    pub const MEDIA_PLAY: u16 = 0xB3;
}

/// Метка на наших собственных нажатиях ("VIBE"), чтобы хук не принял их за живые.
#[cfg(windows)]
pub const SIGNATURE: usize = 0x56494245;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Media {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
}

#[derive(Clone, Debug, Default)]
pub struct Playing {
    pub title: String,
    pub artist: String,
    pub app: String,
    pub position: i64,
    pub duration: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Folder {
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
}

/// Нажимает сочетание: все клавиши вниз, потом в обратном порядке вверх.
pub fn press(keys: &[u16]) -> bool {
    let mut ev: Vec<(u16, u16, bool)> = keys.iter().map(|k| (*k, 0, false)).collect();
    ev.extend(keys.iter().rev().map(|k| (*k, 0, true)));
    send(&ev)
}

pub fn release(key: u16) {
    send(&[(key, 0, true)]);
}

/// Печатает текст в активное приложение посимвольно, независимо от раскладки.
pub fn type_text(text: &str) -> bool {
    let ev: Vec<_> = text
        .encode_utf16()
        .filter(|c| *c != 13)
        .flat_map(|c| {
            let (vk, scan) = if c == 10 { (vk::RETURN, 0) } else { (0, c) };
            [(vk, scan, false), (vk, scan, true)]
        })
        .collect();
    send_slowly(&ev)
}

pub fn backspace(count: usize) -> bool {
    send_slowly(&[(vk::BACK, 0, false), (vk::BACK, 0, true)].repeat(count))
}

fn send_slowly(ev: &[(u16, u16, bool)]) -> bool {
    let mut ok = true;
    // Порциями и с паузой: редакторы с автодополнением иначе теряют символы.
    for c in ev.chunks(48) {
        ok &= send(c);
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    ok
}

pub use imp::*;

#[cfg(windows)]
mod imp {
    use super::*;
    use super::Folder;
    use anyhow::{anyhow, Result};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Child, Command};
    use std::sync::OnceLock;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    };
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};
    use windows::Win32::System::JobObjects::*;
    use windows::Win32::System::Power::SetSuspendState;
    use windows::Win32::System::Shutdown::LockWorkStation;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const ENTROPY: &[u8] = b"Vibe.VoiceAssistant.v1";
    const NO_WINDOW: u32 = 0x0800_0000;

    fn blob(d: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: d.len() as u32, pbData: d.as_ptr() as *mut u8 }
    }

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        unsafe {
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(Some(HLOCAL(out.pbData as _)));
            v
        }
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptProtectData(&blob(data), PCWSTR::null(), Some(&blob(ENTROPY)), None, None, 1, &mut out) }.ok()?;
        Some(take(out))
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptUnprotectData(&blob(data), None, Some(&blob(ENTROPY)), None, None, 1, &mut out) }.ok()?;
        Some(take(out))
    }

    pub fn quiet(cmd: &mut Command) {
        cmd.creation_flags(NO_WINDOW);
    }

    /// Привязывает процесс к нам: умрёт Vibe — умрёт и он, даже после сбоя.
    pub fn die_with_us(child: &Child) {
        static JOB: OnceLock<usize> = OnceLock::new();
        unsafe {
            let job = *JOB.get_or_init(|| {
                let Ok(j) = CreateJobObjectW(None, PCWSTR::null()) else { return 0 };
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let _ = SetInformationJobObject(j, JobObjectExtendedLimitInformation, &info as *const _ as _, size_of_val(&info) as u32);
                j.0 as usize
            });
            if job != 0 {
                let _ = AssignProcessToJobObject(HANDLE(job as _), HANDLE(child.as_raw_handle()));
            }
        }
    }

    /// Открывает ссылку, программу, файл или папку так, как это сделал бы Проводник.
    pub fn open(target: &str) -> bool {
        com();
        unsafe { ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL).0 as usize > 32 }
    }

    pub(super) fn send(ev: &[(u16, u16, bool)]) -> bool {
        let inputs: Vec<INPUT> = ev
            .iter()
            .map(|(vk, scan, up)| {
                let mut f = KEYBD_EVENT_FLAGS(0);
                if *up {
                    f |= KEYEVENTF_KEYUP;
                }
                if *vk == 0 {
                    f |= KEYEVENTF_UNICODE;
                }
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(*vk), wScan: *scan, dwFlags: f, time: 0, dwExtraInfo: SIGNATURE } },
                }
            })
            .collect();
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
    }

    fn com() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }

    fn endpoint() -> Result<IAudioEndpointVolume> {
        com();
        unsafe {
            let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            Ok(e.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?)
        }
    }

    /// Меняет громкость системы; `f` получает нынешнюю (0–100) и возвращает новую.
    pub fn volume(f: impl FnOnce(i32) -> i32) -> Result<i32> {
        let v = endpoint()?;
        unsafe {
            let now = (v.GetMasterVolumeLevelScalar()? * 100.0).round() as i32;
            let new = f(now).clamp(0, 100);
            v.SetMasterVolumeLevelScalar(new as f32 / 100.0, std::ptr::null())?;
            if new > 0 {
                v.SetMute(false, std::ptr::null())?;
            }
            Ok(new)
        }
    }

    pub fn folder(f: Folder) -> Option<PathBuf> {
        let id = match f {
            Folder::Desktop => &FOLDERID_Desktop,
            Folder::Documents => &FOLDERID_Documents,
            Folder::Downloads => &FOLDERID_Downloads,
            Folder::Music => &FOLDERID_Music,
            Folder::Pictures => &FOLDERID_Pictures,
            Folder::Videos => &FOLDERID_Videos,
        };
        unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as _));
            s.map(PathBuf::from)
        }
    }

    pub fn screenshot() -> Result<PathBuf> {
        let dir = folder(Folder::Desktop).ok_or_else(|| anyhow!("нет папки рабочего стола"))?;
        let path = dir.join(format!("screen_{}.png", chrono::Local::now().format("%Y%m%d_%H%M%S")));
        unsafe {
            let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let copied = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
            SelectObject(mem, old);
            let mut info = bitmap_info(w, h);
            let mut px = vec![0u8; (w * h * 4) as usize];
            let lines = GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut info, DIB_RGB_COLORS);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            copied?;
            if lines == 0 {
                return Err(anyhow!("экран не прочитался"));
            }
            for p in px.chunks_exact_mut(4) {
                p.swap(0, 2);
                p[3] = 255;
            }
            image::save_buffer(&path, &px, w as u32, h as u32, image::ColorType::Rgba8)?;
        }
        Ok(path)
    }

    /// 32 бита, строки сверху вниз.
    pub fn bitmap_info(w: i32, h: i32) -> BITMAPINFO {
        BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn lock() {
        unsafe {
            let _ = LockWorkStation();
        }
    }

    pub fn sleep() {
        unsafe {
            SetSuspendState(false as _, false as _, false as _);
        }
    }

    pub fn shutdown(args: &[&str]) -> bool {
        Command::new("shutdown.exe").args(args).creation_flags(NO_WINDOW).spawn().is_ok()
    }

    // ------------------------------------------------ системный медиасеанс

    fn session() -> Option<Session> {
        com();
        Manager::RequestAsync().ok()?.join().ok()?.GetCurrentSession().ok()
    }

    pub fn media(m: Media) -> bool {
        let Some(s) = session() else { return false };
        let op = match m {
            Media::Play => s.TryPlayAsync(),
            Media::Pause => s.TryPauseAsync(),
            Media::Toggle => s.TryTogglePlayPauseAsync(),
            Media::Next => s.TrySkipNextAsync(),
            Media::Previous => s.TrySkipPreviousAsync(),
        };
        op.and_then(|o| o.join()).unwrap_or(false)
    }

    pub fn now_playing() -> Option<Playing> {
        let s = session()?;
        let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let title = p.Title().ok()?.to_string_lossy();
        if title.trim().is_empty() {
            return None;
        }
        let id = s.SourceAppUserModelId().map(|a| a.to_string_lossy()).unwrap_or_default();
        let low = id.to_lowercase();
        let app = [("yandex", "Яндекс Музыка"), ("spotify", "Spotify"), ("chrome", "Chrome"), ("msedge", "Edge"), ("firefox", "Firefox")]
            .iter()
            .find(|(k, _)| low.contains(k))
            .map(|(_, v)| v.to_string())
            .unwrap_or_else(|| id.split('!').next().unwrap_or("").trim_end_matches(".exe").to_string());
        let (mut position, mut duration) = (0, 0);
        if let Ok(t) = s.GetTimelineProperties() {
            position = t.Position().map_or(0, |v| v.duration / 10_000_000);
            duration = t.EndTime().map_or(0, |v| v.duration / 10_000_000);
        }
        Some(Playing { title, artist: p.Artist().map(|a| a.to_string_lossy()).unwrap_or_default(), app, position, duration })
    }

    // ------------------------------------------------ автозапуск, один экземпляр

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn autostart() -> bool {
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(RUN)
            .and_then(|k| k.get_value::<String, _>("Vibe"))
            .is_ok()
    }

    pub fn set_autostart(on: bool) -> Result<()> {
        let (k, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(RUN)?;
        if on {
            k.set_value("Vibe", &format!("\"{}\" --tray", std::env::current_exe()?.display()))?;
        } else if autostart() {
            k.delete_value("Vibe")?;
        }
        Ok(())
    }

    pub fn alert(text: &str) {
        unsafe {
            MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Vibe"), MB_ICONINFORMATION);
        }
    }

    /// false — Vibe уже запущен; его окно просим показаться.
    pub fn single_instance() -> bool {
        unsafe {
            let h = CreateMutexW(None, true, &HSTRING::from(r"Local\Vibe.VoiceAssistant.SingleInstance"));
            let first = h.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS;
            if !first {
                match FindWindowW(&HSTRING::from(crate::shell::CLASS), PCWSTR::null()) {
                    Ok(w) => {
                        let _ = PostMessageW(Some(w), crate::shell::MSG_SHOW, WPARAM(0), LPARAM(0));
                    }
                    // Держит замок прежняя версия на C# — у неё нашего окна нет.
                    Err(_) => {
                        alert("Старая версия Vibe ещё работает. Закрой её через значок возле часов и запусти меня снова.");
                    }
                }
            }
            first
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use anyhow::{bail, Result};
    use std::path::PathBuf;
    use std::process::{Child, Command};

    // Не шифрование: сборка для Linux нужна только разработчику.
    pub fn protect(d: &[u8]) -> Option<Vec<u8>> {
        Some(d.to_vec())
    }
    pub fn unprotect(d: &[u8]) -> Option<Vec<u8>> {
        Some(d.to_vec())
    }
    pub fn quiet(_: &mut Command) {}
    pub fn die_with_us(_: &Child) {}
    pub fn open(target: &str) -> bool {
        eprintln!("[открыть] {target}");
        true
    }
    pub(super) fn send(_: &[(u16, u16, bool)]) -> bool {
        true
    }
    pub fn volume(f: impl FnOnce(i32) -> i32) -> Result<i32> {
        Ok(f(50).clamp(0, 100))
    }
    pub fn folder(_: Folder) -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from)
    }
    pub fn screenshot() -> Result<PathBuf> {
        bail!("только в Windows")
    }
    pub fn lock() {}
    pub fn sleep() {}
    pub fn shutdown(_: &[&str]) -> bool {
        true
    }
    pub fn media(_: Media) -> bool {
        false
    }
    pub fn now_playing() -> Option<Playing> {
        None
    }
    pub fn autostart() -> bool {
        false
    }
    pub fn set_autostart(_: bool) -> Result<()> {
        Ok(())
    }
    pub fn alert(_: &str) {}
    pub fn single_instance() -> bool {
        true
    }
}

/// Официальный установщик библиотек Visual C++ от Microsoft.
pub const VC_REDIST: &str = "https://aka.ms/vs/17/release/vc_redist.x64.exe";

/// Встроенной нейронке нужны библиотеки Visual C++. Почти всегда их уже поставила какая-нибудь игра.
pub fn has_vc_runtime() -> bool {
    if !cfg!(windows) {
        return true;
    }
    let dir = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32");
    ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"].iter().all(|f| dir.join(f).exists())
}
