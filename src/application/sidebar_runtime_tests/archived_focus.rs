use super::*;

fn verify_atspi_back_button() {
    let script = r#"
import gi
gi.require_version('Atspi', '2.0')
from gi.repository import Atspi
Atspi.init()
def visit(node):
    name = node.get_name()
    role = node.get_role_name()
    print(f'{role}: {name}', flush=True)
    if name == 'Back to Chats' and role == 'button':
        print(f'{role}: {name}')
        return True
    return any(visit(node.get_child_at_index(i)) for i in range(node.get_child_count()))
assert visit(Atspi.get_desktop(0)), 'Back to Chats button absent from AT-SPI'
"#;
    let mut child = std::process::Command::new("python3")
        .args(["-c", script])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start AT-SPI probe");
    wait_until("AT-SPI probe", || child.try_wait().unwrap().is_some());
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "AT-SPI probe failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("{}", String::from_utf8_lossy(&output.stdout));
}

fn mapped_back_button(widget: &gtk::Widget) -> Option<gtk::Button> {
    if let Ok(button) = widget.clone().downcast::<gtk::Button>()
        && button.is_mapped()
        && button.icon_name().as_deref() == Some("go-previous-symbolic")
    {
        return Some(button);
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(button) = mapped_back_button(&current) {
            return Some(button);
        }
        child = current.next_sibling();
    }
    None
}

#[test]
#[ignore = "requires a private Wayland display"]
fn archived_keyboard_focus_survives_entering_and_returning() {
    assert_eq!(
        std::env::var("ZAPTIDE_TEST_PRIVATE_WAYLAND").as_deref(),
        Ok("1")
    );
    let data = tempfile::tempdir().unwrap();
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.ArchivedFocusFixture");
    relm4::main_application()
        .register(None::<&gtk::gio::Cancellable>)
        .unwrap();
    gtk::Settings::default()
        .unwrap()
        .set_gtk_enable_animations(false);
    let (backend, events) = Backend::detached();
    TEST_BACKEND.with_borrow_mut(|slot| assert!(slot.replace(backend).is_none()));
    let app = NativeApplication::builder().launch(Init {
        dirs: AppDirs::under(data.path()),
    });
    let window = app.widget().clone();
    window.set_default_size(360, 640);
    window.set_title(Some("ZapTide Archived Focus Fixture"));
    window.present();
    let notifier = app.model().notifier.clone();
    let list = app.model().chats.view.clone();
    let mut archived =
        crate::model::Chat::new("archived@s.whatsapp.net".into(), "Archived fixture".into());
    archived.archived = true;
    events.send(Event::Link(LinkStatus::Connected)).unwrap();
    events.send(Event::Chats(vec![archived])).unwrap();
    crate::backend::Wake::wake(&notifier);
    wait_until("archived entry", || {
        row_wrapper(&list, ARCHIVED_ENTRY_ID).is_some()
    });
    wait_for_frames(&window, 3);
    assert_eq!(window.width(), 360);
    assert!(list.grab_focus());
    native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Down");
    wait_until("archived entry selected", || {
        app.model().chats.selection_model.selected() == 0
    });
    native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Return");
    wait_until("archive opens", || app.model().showing_archived());
    wait_for_frames(&window, 3);
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    eprintln!("focus after entering archive: {focus:?}");
    assert!(focus.as_ref().is_some_and(|focus| focus.is_mapped()));
    let back = mapped_back_button(window.upcast_ref()).expect("archive back button");
    if std::env::var("ZAPTIDE_TEST_ATSPI").as_deref() == Ok("1") {
        verify_atspi_back_button();
    }
    for _ in 0..12 {
        if back.has_focus() {
            break;
        }
        native_wayland_input_on(window.upcast_ref(), list.upcast_ref(), "Shift+Tab");
        wait_for_frames(&window, 1);
    }
    assert!(back.has_focus(), "back button is reachable from the list");
    native_wayland_input_on(window.upcast_ref(), back.upcast_ref(), "Return");
    wait_until("archive closes", || !app.model().showing_archived());
    wait_for_frames(&window, 3);
    let focus = gtk::prelude::GtkWindowExt::focus(&window);
    eprintln!("focus after returning to chats: {focus:?}");
    assert!(focus.as_ref().is_some_and(|focus| focus.is_mapped()));
    window.destroy();
}
