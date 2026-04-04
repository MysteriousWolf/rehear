use iced::Size;

pub fn window_settings() -> iced::window::Settings {
    iced::window::Settings {
        min_size: Some(Size::new(800.0, 500.0)),
        size: Size::new(1100.0, 700.0),
        #[cfg(target_os = "macos")]
        platform_specific: iced::window::settings::PlatformSpecific {
            title_hidden: true,
            titlebar_transparent: true,
            fullsize_content_view: true,
        },
        ..Default::default()
    }
}
