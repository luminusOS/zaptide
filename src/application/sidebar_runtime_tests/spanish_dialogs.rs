use super::support::widgets_of;
use super::*;
use crate::model::{Chat, Contact};

#[test]
#[ignore = "needs a display and compiled translations"]
fn contact_details_and_forward_counts_use_spanish() {
    let locale = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/locale");
    crate::i18n::select_catalog_for_test(&locale, crate::settings::Language::Spanish);
    let _relm: RelmApp<Input> = RelmApp::new("dev.luminusos.ZapTide.SpanishDialogs");
    let app = relm4::main_application();
    app.register(None::<&gtk::gio::Cancellable>).unwrap();
    let window = adw::ApplicationWindow::builder().application(&app).build();
    window.present();
    let callback: dialogs::DialogActionCallback = Rc::new(|_| panic!("unexpected action"));
    let mut chat = Chat::new("12025550137@s.whatsapp.net".into(), "A & B".into());
    chat.archived = true;
    chat.pinned = true;
    chat.muted_until = Some(crate::util::now() + 86400);
    let contacts = [(
        chat.id.clone(),
        Contact {
            id: chat.id.clone(),
            full_name: Some(chat.name.clone()),
            push_name: Some("Ana".into()),
        },
    )]
    .into();
    let mut group = Chat::new("123@g.us".into(), "Grupo".into());
    group.participants = [chat.id.clone(), "12025550138@s.whatsapp.net".into()].into();
    let group = Rc::new(group);
    let avatars = Default::default();
    let noon = crate::util::noon_today();
    assert_eq!(crate::util::day_label(noon), "Hoy");
    assert_eq!(crate::util::day_label(noon - 86400), "Ayer");
    assert!(crate::util::moment_stamp(noon - 86400).starts_with("Ayer a las "));
    for presence in [(true, None), (false, Some(noon - 3 * 86400))] {
        chat_info::show_chat_info_dialog(
            &window,
            (crate::account::AccountId::FIRST, &chat),
            &contacts,
            None,
            Some(presence),
            (std::slice::from_ref(&group), &avatars),
            &callback,
        );
        let dialog = window.visible_dialog().unwrap();
        assert_eq!(dialog.title(), "Información del contacto");
        let rows = widgets_of::<adw::ActionRow>(&dialog);
        let value = |name: &str| {
            rows.iter()
                .find(|row| row.title() == name)
                .unwrap_or_else(|| panic!("missing {name}"))
                .subtitle()
                .unwrap()
        };
        assert_eq!(value("Guardado como"), "A & B");
        assert_eq!(value("Nombre en WhatsApp"), "~Ana");
        assert_eq!(value("Chat"), "Fijados · Archivados");
        assert!(value("Notificaciones").starts_with("Silenciado hasta "));
        assert_eq!(value("Grupo"), "2 participantes");
        if presence.0 {
            assert_eq!(value("Estado"), "En línea");
        } else {
            assert!(value("Última vez").contains(" a las "));
        }
        dialog.force_close();
        wait_until("details closed", || window.visible_dialog().is_none());
    }
    show_forward_dialog(
        &window,
        &callback,
        "Hola",
        vec![Rc::new(chat), group],
        &avatars,
    );
    let dialog = window.visible_dialog().unwrap();
    let checks = widgets_of::<gtk::CheckButton>(&dialog);
    let send = widgets_of::<gtk::Button>(&dialog)
        .into_iter()
        .find(|button| button.label().as_deref() == Some("Reenviar"))
        .unwrap();
    checks[0].set_active(true);
    assert_eq!(send.label().as_deref(), Some("Reenviar a 1 chat"));
    checks[1].set_active(true);
    assert_eq!(send.label().as_deref(), Some("Reenviar a 2 chats"));
    checks[0].set_active(false);
    checks[1].set_active(false);
    assert_eq!(send.label().as_deref(), Some("Reenviar"));
    assert!(!send.is_sensitive());
    dialog.force_close();
    window.destroy();
}
