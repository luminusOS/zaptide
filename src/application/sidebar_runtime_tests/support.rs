use super::*;

pub(super) fn widgets_of<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
    fn find_all<T: IsA<gtk::Widget>>(root: &gtk::Widget, found: &mut Vec<T>) {
        if let Ok(widget) = root.clone().downcast::<T>() {
            found.push(widget);
        }
        let mut child = root.first_child();
        while let Some(current) = child {
            find_all(&current, found);
            child = current.next_sibling();
        }
    }
    let mut found = Vec::new();
    find_all(root.upcast_ref(), &mut found);
    found
}

pub(super) fn wait_until(description: &str, mut ready: impl FnMut() -> bool) {
    let context = gtk::glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        context.iteration(false);
    }
}

pub(in crate::application) fn wait_for_frames(widget: &impl IsA<gtk::Widget>, count: u32) {
    let frames = Rc::new(Cell::new(0));
    let observed = frames.clone();
    widget.add_tick_callback(move |_, _| {
        let next = observed.get() + 1;
        observed.set(next);
        if next >= count {
            gtk::glib::ControlFlow::Break
        } else {
            gtk::glib::ControlFlow::Continue
        }
    });
    widget.queue_draw();
    wait_until("frame clock", || frames.get() >= count);
}

pub(super) fn assert_in_view(
    window: &adw::ApplicationWindow,
    name: &str,
    widget: &impl IsA<gtk::Widget>,
) {
    let bounds = widget.compute_bounds(window).unwrap();
    let (start, end) = (bounds.x(), bounds.x() + bounds.width());
    let width = window.width();
    assert!(
        widget.is_mapped() && start >= 0.0 && end <= width as f32,
        "{name} spans {start}..{end} in a {width}px window"
    );
}

pub(super) fn window_controls(header: &impl IsA<gtk::Widget>) -> gtk::WindowControls {
    widgets_of::<gtk::WindowControls>(header)
        .into_iter()
        .find(|controls| controls.is_mapped() && !controls.is_empty())
        .expect("window controls")
}

pub(super) fn fixture_chats() -> Vec<crate::model::Chat> {
    (0..300)
        .map(|index| {
            let mut chat = crate::model::Chat::new(
                format!("fixture-{index:03}@s.whatsapp.net"),
                format!("Fixture {index:03}"),
            );
            chat.last_activity = 300 - i64::from(index);
            chat
        })
        .collect()
}

pub(super) fn send_event(events: &mpsc::Sender<Event>, notifier: &EventNotifier, event: Event) {
    events.send(event).expect("detached backend event receiver");
    crate::backend::Wake::wake(notifier);
}

pub(super) fn row_ids(model: &NativeApplication) -> Vec<String> {
    (0..model.chats.len())
        .map(|position| {
            model
                .chats
                .get_visible(position)
                .expect("chat model row")
                .borrow()
                .id
                .clone()
        })
        .collect()
}

pub(super) fn list_filter_buttons(wrap: &adw::WrapBox) -> Vec<gtk::ToggleButton> {
    let mut result = Vec::new();
    let mut child = wrap.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(button) = widget.downcast::<gtk::ToggleButton>() {
            result.push(button);
        }
    }
    result
}
