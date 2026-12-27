//! Lightweight GTK main-loop channel and embedded GResource registration.

use std::sync::Once;

use gtk4::{self as gtk, gio, glib, prelude::*};

/// Registers the compiled Blueprint UI resource bundle once per process.
pub(crate) fn ensure_resources_registered() {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(|| {
        let bytes = glib::Bytes::from_static(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/zaptide.gresource"
        )));
        let resource = gio::Resource::from_data(&bytes).expect("valid compiled gresource");
        gio::resources_register(&resource);
    });
}

/// Loads a compiled Blueprint `.ui` template from the embedded GResource bundle.
pub(crate) fn ui_builder(name: &str) -> gtk::Builder {
    ensure_resources_registered();
    gtk::Builder::from_resource(&format!("/org/luminusos/ZapTide/ui/{name}.ui"))
}

/// Extracts a typed widget or object from a Blueprint [`gtk::Builder`].
pub(crate) fn ui_object<T: IsA<glib::Object>>(builder: &gtk::Builder, id: &str) -> T {
    builder
        .object::<T>(id)
        .unwrap_or_else(|| panic!("missing Blueprint object `{id}`"))
}

/// Non-blocking, thread-safe sender for delivering messages to the GTK loop.
pub struct Sender<T>(async_channel::Sender<T>);

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> std::fmt::Debug for Sender<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sender").finish_non_exhaustive()
    }
}

impl<T> Sender<T> {
    /// Queues a message without blocking. Drops the message if the receiver has closed.
    pub fn send(&self, message: T) {
        let _ = self.0.try_send(message);
    }

    /// Alias for [`Self::send`] used by application input dispatchers.
    pub fn input(&self, message: T) {
        self.send(message);
    }
}

/// Receiver paired with [`Sender`].
pub struct Receiver<T>(async_channel::Receiver<T>);

impl<T> Receiver<T> {
    /// Awaits the next queued message, returning `None` when all senders have dropped.
    pub async fn recv(&self) -> Option<T> {
        self.0.recv().await.ok()
    }

    /// Pops the next queued message immediately if one is waiting.
    #[cfg(test)]
    pub fn try_recv(&self) -> Option<T> {
        self.0.try_recv().ok()
    }
}

/// Creates an unbounded channel that wakes the GTK main loop from any thread.
pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let (tx, rx) = async_channel::unbounded();
    (Sender(tx), Receiver(rx))
}
