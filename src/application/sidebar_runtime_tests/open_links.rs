use super::*;

#[test]
#[ignore = "needs a display"]
fn application_open_forwards_uri_to_window_action() {
    let app = adw::Application::builder()
        .application_id("dev.luminusos.ZapTide.OpenFixture")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    install_link_open_handler(app.upcast_ref());
    app.register(None::<&gtk::gio::Cancellable>).unwrap();
    let window = gtk::ApplicationWindow::new(&app);
    let received = Rc::new(RefCell::new(None::<String>));
    let observed = received.clone();
    let action =
        gtk::gio::SimpleAction::new("open-whatsapp-link", Some(&String::static_variant_type()));
    action.connect_activate(move |_, value| {
        *observed.borrow_mut() = value.and_then(|value| value.get::<String>());
    });
    window.add_action(&action);
    window.present();
    let uri = "whatsapp://send?phone=12025550137&text=hello%20world";
    app.open(&[gtk::gio::File::for_uri(uri)], "");
    wait_until("open action", || received.borrow().is_some());
    assert_eq!(
        whatsapp_link::parse(received.borrow().as_deref().unwrap()),
        whatsapp_link::parse(uri)
    );
}

#[test]
#[ignore = "needs a display and a private session bus"]
fn application_open_reaches_primary_on_cold_and_remote_launch() {
    const TEST_NAME: &str = "application::sidebar_runtime_tests::open_links::application_open_reaches_primary_on_cold_and_remote_launch";
    const CHILD: &str = "ZAPTIDE_OPEN_TEST_CHILD";
    const OUTPUT: &str = "ZAPTIDE_OPEN_TEST_OUTPUT";
    if let Ok(uri) = std::env::var(CHILD) {
        use std::io::Write;
        let app = adw::Application::builder()
            .application_id("dev.luminusos.ZapTide.OpenProcessFixture")
            .build();
        install_link_open_handler(app.upcast_ref());
        app.connect_startup(|app| {
            let window = gtk::ApplicationWindow::new(app);
            let action = gtk::gio::SimpleAction::new(
                "open-whatsapp-link",
                Some(&String::static_variant_type()),
            );
            let app = app.downgrade();
            action.connect_activate(move |_, value| {
                let uri = value.and_then(|value| value.get::<String>()).unwrap();
                let path = std::env::var_os(OUTPUT).unwrap();
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .unwrap();
                writeln!(file, "{uri}").unwrap();
                if std::fs::read_to_string(path).unwrap().lines().count() == 2
                    && let Some(app) = app.upgrade()
                {
                    app.quit();
                }
            });
            window.add_action(&action);
            window.present();
        });
        let status = app.run_with_args(&["zaptide-open-fixture", &uri]);
        assert_eq!(status, gtk::glib::ExitCode::SUCCESS);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("received");
    let executable = std::env::current_exe().unwrap();
    let spawn = |uri: &str| {
        std::process::Command::new(&executable)
            .args(["--exact", TEST_NAME, "--ignored"])
            .env(CHILD, uri)
            .env(OUTPUT, &output)
            .spawn()
            .unwrap()
    };
    let mut primary = spawn("whatsapp://send?text=first");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !output.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !output.exists() {
        let _ = primary.kill();
        let _ = primary.wait();
        panic!("cold launch did not deliver the link");
    }
    let mut secondary = spawn("whatsapp://send?text=second");
    while Instant::now() < deadline {
        if primary.try_wait().unwrap().is_some() && secondary.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let primary_status = primary.try_wait().unwrap();
    let secondary_status = secondary.try_wait().unwrap();
    if primary_status.is_none() {
        let _ = primary.kill();
        let _ = primary.wait();
    }
    if secondary_status.is_none() {
        let _ = secondary.kill();
        let _ = secondary.wait();
    }
    assert!(primary_status.is_some_and(|status| status.success()));
    assert!(secondary_status.is_some_and(|status| status.success()));
    let received = std::fs::read_to_string(output).unwrap();
    let links: Vec<_> = received
        .lines()
        .map(|line| whatsapp_link::parse(line).unwrap().text.unwrap())
        .collect();
    assert_eq!(links, ["first", "second"]);
}
