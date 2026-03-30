fn main() {
    // On macOS with Homebrew, pkg-config may not find rubberband without
    // extra search paths.
    #[cfg(target_os = "macos")]
    {
        let extra = "/opt/homebrew/lib/pkgconfig:/usr/local/lib/pkgconfig";
        let path = std::env::var("PKG_CONFIG_PATH")
            .map(|p| format!("{p}:{extra}"))
            .unwrap_or_else(|_| extra.to_string());
        // SAFETY: build scripts are single-threaded.
        unsafe { std::env::set_var("PKG_CONFIG_PATH", path) };
    }

    match pkg_config::Config::new()
        .atleast_version("3.0")
        .probe("rubberband")
    {
        Ok(_) => {
            // pkg-config emitted all necessary cargo: directives.
        }
        Err(e) => {
            // Fall back to a direct link -- the user must have librubberband on
            // their link path (e.g. LIBRARY_PATH or LD_LIBRARY_PATH).
            eprintln!("cargo:warning=pkg-config failed for rubberband: {e}");
            eprintln!(
                "cargo:warning=Falling back to -lrubberband. \
                 Install with: brew install rubberband (macOS) \
                 or apt install librubberband-dev (Linux)"
            );
            println!("cargo:rustc-link-lib=rubberband");
            #[cfg(target_os = "macos")]
            println!("cargo:rustc-link-search=/opt/homebrew/lib");
        }
    }
}
