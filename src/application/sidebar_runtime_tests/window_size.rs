use super::*;
use crate::settings::{Settings, WindowSize};

#[test]
#[ignore = "requires a private Wayland test session"]
fn window_size_and_maximized_state_survive_a_restart() {
    const TITLE: &str = "ZapTide Window Size Fixture";
    let data = tempfile::tempdir().unwrap();
    let dirs = AppDirs::under(data.path());
    let gtk_app = test_app("dev.luminusos.ZapTide.WindowSizeFixture");
    let launch = || {
        let (backend, _events) = Backend::detached();
        TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
        let app = NativeApplication::launch(&gtk_app, Init { dirs: dirs.clone() });
        let window = app.widget().clone();
        window.set_title(Some(TITLE));
        window.present();
        wait_until("mapped window", || window.is_mapped() && window.width() > 0);
        wait_for_frames(&window, 3);
        (app, window)
    };
    let size = |window: &adw::ApplicationWindow| (window.width(), window.height());
    let saved = || Settings::load(&dirs.settings_file()).window_size;

    let (app, window) = launch();
    assert_eq!(size(&window), (960, 640));
    crate::wayland_input(&["resize", TITLE, "1100", "720"]);
    wait_until("resized window", || size(&window) == (1100, 720));
    app.emit(Input::Quit);
    let floating = WindowSize {
        width: 1100,
        height: 720,
        maximized: false,
    };
    wait_until("size saved on quit", || saved() == floating);
    window.destroy();
    drop(app);

    let (app, window) = launch();
    assert_eq!(size(&window), (1100, 720));
    window.maximize();
    wait_until("maximized window", || window.is_maximized());
    wait_for_frames(&window, 3);
    let maximized = WindowSize {
        maximized: true,
        ..floating
    };
    {
        let mut state = app.state().get_mut();
        state.model.settings.last_chat = Some("fixture".into());
        state.model.hide_window();
        assert_eq!(saved(), maximized);
        assert_eq!(
            Settings::load(&dirs.settings_file()).last_chat.as_deref(),
            Some("fixture"),
            "hiding keeps the last chat"
        );
        // Quitting while hidden cannot see that the window was maximized.
        state.model.remember_window_size();
        assert_eq!(state.model.settings.window_size, maximized);
    }
    window.destroy();
    drop(app);

    let (_app, window) = launch();
    wait_until("window maximized again", || window.is_maximized());
    // Not checked by unmaximizing: the compositor used with `run-wayland
    // --input` then keeps the maximized size instead of asking for this one.
    assert_eq!(window.default_size(), (1100, 720));
    window.destroy();
}
