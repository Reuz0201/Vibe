//! commands.log — «что услышал → что сделал», crash.log — сбои. Ротация после 1 МБ.

use crate::settings::data_dir;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

pub fn commands_path() -> PathBuf {
    data_dir().join("commands.log")
}
pub fn crash_path() -> PathBuf {
    data_dir().join("crash.log")
}

fn append(path: PathBuf, line: &str) {
    static L: Mutex<()> = Mutex::new(());
    let _g = L.lock();
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {line}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

pub fn command(line: &str) {
    if cfg!(debug_assertions) {
        eprintln!("{line}");
    }
    append(commands_path(), line);
}

pub fn error(line: &str) {
    eprintln!("⚠ {line}");
    append(crash_path(), line);
}

pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|p| {
        error(&format!("СБОЙ: {p}\n{}", std::backtrace::Backtrace::force_capture()));
    }));
}
