fn main() {
    // Ключ с my.telegram.org лежит в telegram.key (вида «id:hash») и в репозиторий не попадает.
    println!("cargo:rerun-if-changed=telegram.key");
    println!("cargo:rerun-if-env-changed=VIBE_TELEGRAM_KEY");
    let key = std::env::var("VIBE_TELEGRAM_KEY").or_else(|_| std::fs::read_to_string("telegram.key")).unwrap_or_default();
    println!("cargo:rustc-env=VIBE_TELEGRAM_KEY={}", key.trim());
    println!("cargo:rerun-if-changed=assets/vibe.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/vibe.ico").set("ProductName", "Vibe").set("FileDescription", "Vibe, голосовой ассистент");
        r.compile().expect("иконка программы");
    }
}
