use iced::widget::{column, container};
use iced::{Element, Length};

// Responsive layout function - currently unused as layout is handled inline in app.rs
// Kept for potential future use or refactoring
#[allow(dead_code, clippy::too_many_arguments)]
pub fn responsive_layout<'a, Message: 'static + Clone>(
    now_playing: Element<'a, Message>,
    search_bar: Element<'a, Message>,
    results_panel: Element<'a, Message>,
    waveform: Element<'a, Message>,
    timeline: Element<'a, Message>,
    transport: Element<'a, Message>,
    control_panels: Element<'a, Message>,
    stems_panel: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    // Vertical layout with proper spacing
    let mut main_col = column![
        now_playing,
        search_bar,
        results_panel,
        waveform,
        timeline,
        transport,
        control_panels,
    ]
    .spacing(12);

    if let Some(panel) = stems_panel {
        main_col = main_col.push(panel);
    }

    // Main container with padding and responsive sizing
    let main: Element<'a, Message> = container(main_col)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    main
}
