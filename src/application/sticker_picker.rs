use super::dialogs::{DialogAction, DialogActionCallback};
use super::*;

thread_local! {
    /// Small sticker previews by file, so picker rebuilds draw instantly.
    static STICKER_TEXTURES: std::cell::RefCell<
        std::collections::HashMap<std::path::PathBuf, gtk::gdk::Texture>,
    > = std::cell::RefCell::default();
}

/// Loads a sticker preview into `button` off the main thread, once mapped.
pub(super) fn load_sticker_preview(button: &gtk::Button, path: &std::path::Path, size: i32) {
    let show = move |button: &gtk::Button, texture: Option<&gtk::gdk::Texture>| {
        let image = match texture {
            Some(texture) => gtk::Image::from_paintable(Some(texture)),
            None => gtk::Image::from_icon_name("image-missing-symbolic"),
        };
        image.set_pixel_size(size);
        button.set_child(Some(&image));
    };
    if let Some(texture) = STICKER_TEXTURES.with_borrow(|cache| cache.get(path).cloned()) {
        show(button, Some(&texture));
        return;
    }
    button.set_child(Some(&adw::Spinner::new()));
    let path = path.to_path_buf();
    let started = std::cell::Cell::new(false);
    button.connect_map(move |button| {
        if started.replace(true) {
            return;
        }
        let path = path.clone();
        let button = button.downgrade();
        gtk::glib::spawn_future_local(async move {
            let source = path.clone();
            // Decoded to a small RGBA preview; full-size WebP textures made the
            // picker slow and heavy.
            let decoded = gtk::gio::spawn_blocking(move || {
                let bytes = std::fs::read(&source).ok()?;
                if bytes.starts_with(b"PK\x03\x04") {
                    return crate::native_media_widgets::decode_lottie_preview(&bytes);
                }
                let image = image::load_from_memory(&bytes)
                    .ok()?
                    .thumbnail(144, 144)
                    .to_rgba8();
                Some((image.width(), image.height(), image.into_raw()))
            })
            .await
            .ok()
            .flatten();
            let texture = decoded.map(|(width, height, rgba)| {
                gtk::gdk::MemoryTexture::new(
                    width as i32,
                    height as i32,
                    gtk::gdk::MemoryFormat::R8g8b8a8,
                    &gtk::glib::Bytes::from_owned(rgba),
                    width as usize * 4,
                )
                .upcast::<gtk::gdk::Texture>()
            });
            if let Some(texture) = &texture {
                STICKER_TEXTURES.with_borrow_mut(|cache| {
                    if cache.len() >= 500 {
                        cache.clear();
                    }
                    cache.insert(path, texture.clone());
                });
            }
            if let Some(button) = button.upgrade() {
                show(&button, texture.as_ref());
            }
        });
    });
}

type StickerAnimationCallback = std::rc::Rc<dyn Fn()>;

/// Plays an animated sticker while the pointer is over its picker button,
/// and puts the still preview back when it leaves.
fn animate_sticker_on_hover(
    button: &gtk::Button,
    path: &std::path::Path,
) -> (StickerAnimationCallback, StickerAnimationCallback) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let hovering = std::sync::Arc::new(AtomicBool::new(false));
    // Known after the first decode; still stickers are not decoded again.
    let still = std::rc::Rc::new(std::cell::Cell::new(false));
    let playing: std::rc::Rc<
        std::cell::RefCell<
            Option<(
                crate::native_media_widgets::StickerAnimation,
                gtk::gdk::Paintable,
            )>,
        >,
    > = Default::default();
    // Restart from frame 0 for sound previews; a no-op for still stickers.
    let replay: std::rc::Rc<dyn Fn()> = {
        let (hovering, playing, still, path) = (
            hovering.clone(),
            playing.clone(),
            still.clone(),
            path.to_path_buf(),
        );
        let button = button.downgrade();
        std::rc::Rc::new(move || {
            if still.get() {
                return;
            }
            // Keep hover state true while the manual replay decodes, so a
            // concurrent hover enter does not start a second decode.
            hovering.store(true, Ordering::Release);
            let (hovering, playing, still, path) = (
                hovering.clone(),
                playing.clone(),
                still.clone(),
                path.clone(),
            );
            let button = button.clone();
            gtk::glib::spawn_future_local(async move {
                let current = hovering.clone();
                let frames = gtk::gio::spawn_blocking(move || {
                    crate::native_media_widgets::decode_sticker_file(&path, || {
                        current.load(Ordering::Acquire)
                    })
                })
                .await
                .ok()
                .flatten();
                let Some(frames) = frames else {
                    still.set(hovering.load(Ordering::Acquire));
                    return;
                };
                if frames.len() < 2 {
                    still.set(true);
                    return;
                }
                let Some(image) = button
                    .upgrade()
                    .and_then(|button| button.child())
                    .and_downcast::<gtk::Image>()
                else {
                    return;
                };
                if !hovering.load(Ordering::Acquire) {
                    return;
                }
                let Some(preview) = image.paintable() else {
                    return;
                };
                let animation = crate::native_media_widgets::StickerAnimation::new(&image, frames);
                // Restart in sync with the sound instead of resuming mid-loop.
                if let Some((old, _)) = playing.borrow().as_ref() {
                    old.stop();
                }
                animation.play(None);
                *playing.borrow_mut() = Some((animation, preview));
            });
        })
    };
    let hover = gtk::EventControllerMotion::new();
    {
        let (hovering, playing, path) = (hovering.clone(), playing.clone(), path.to_path_buf());
        let button = button.downgrade();
        hover.connect_enter(move |_, _, _| {
            if still.get() || hovering.swap(true, Ordering::AcqRel) {
                return;
            }
            let (hovering, playing, still, path) = (
                hovering.clone(),
                playing.clone(),
                still.clone(),
                path.clone(),
            );
            let button = button.clone();
            gtk::glib::spawn_future_local(async move {
                let current = hovering.clone();
                let frames = gtk::gio::spawn_blocking(move || {
                    crate::native_media_widgets::decode_sticker_file(&path, || {
                        current.load(Ordering::Acquire)
                    })
                })
                .await
                .ok()
                .flatten();
                // Undecodable while still pointed at, not cancelled: treat as still.
                let Some(frames) = frames else {
                    still.set(hovering.load(Ordering::Acquire));
                    return;
                };
                if frames.len() < 2 {
                    still.set(true);
                    return;
                }
                let Some(image) = button
                    .upgrade()
                    .and_then(|button| button.child())
                    .and_downcast::<gtk::Image>()
                else {
                    return;
                };
                // A quick leave and return starts a second decode; the first
                // to finish plays.
                if !hovering.load(Ordering::Acquire) || playing.borrow().is_some() {
                    return;
                }
                let Some(preview) = image.paintable() else {
                    return;
                };
                let animation = crate::native_media_widgets::StickerAnimation::new(&image, frames);
                animation.play(None);
                *playing.borrow_mut() = Some((animation, preview));
            });
        });
    }
    // Closing the picker under the pointer sends no leave; stop there too.
    let rest = std::rc::Rc::new(move |button: &gtk::Button| {
        hovering.store(false, Ordering::Release);
        if let Some((animation, preview)) = playing.borrow_mut().take() {
            animation.stop();
            if let Some(image) = button.child().and_downcast::<gtk::Image>() {
                image.set_paintable(Some(&preview));
            }
        }
    });
    {
        let rest = rest.clone();
        hover.connect_leave(move |controller| {
            if let Some(button) = controller.widget().and_downcast::<gtk::Button>() {
                rest(&button);
            }
        });
    }
    let tile = button.downgrade();
    let stop: std::rc::Rc<dyn Fn()> = {
        let rest = rest.clone();
        std::rc::Rc::new(move || {
            if let Some(button) = tile.upgrade() {
                rest(&button);
            }
        })
    };
    let stop_hover = stop.clone();
    button.connect_unmap(move |button| rest(button));
    button.add_controller(hover);
    (replay, stop_hover)
}

/// Right-click or long-press menu on a picker sticker that can be removed.
fn attach_sticker_menu(
    button: &gtk::Button,
    label: String,
    path: std::path::PathBuf,
    action: fn(std::path::PathBuf) -> DialogAction,
    on_action: &DialogActionCallback,
) {
    let show = {
        let on_action = on_action.clone();
        std::rc::Rc::new(move |button: &gtk::Button| {
            let popover = gtk::Popover::new();
            let item = gtk::Button::builder()
                .label(&label)
                .css_classes(["flat"])
                .build();
            popover.set_child(Some(&item));
            popover.set_parent(button);
            {
                let popover = popover.downgrade();
                let path = path.clone();
                let on_action = on_action.clone();
                item.connect_clicked(move |_| {
                    if let Some(popover) = popover.upgrade() {
                        popover.popdown();
                    }
                    on_action(action(path.clone()));
                });
            }
            popover.connect_closed(|popover| {
                let popover = popover.clone();
                gtk::glib::idle_add_local_once(move || popover.unparent());
            });
            popover.popup();
        })
    };
    let click = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_SECONDARY)
        .build();
    {
        let show = show.clone();
        click.connect_pressed(move |gesture, _, _, _| {
            if let Some(button) = gesture.widget().and_downcast::<gtk::Button>() {
                show(&button);
            }
        });
    }
    button.add_controller(click);
    let press = gtk::GestureLongPress::new();
    press.connect_pressed(move |gesture, _, _| {
        if let Some(button) = gesture.widget().and_downcast::<gtk::Button>() {
            show(&button);
        }
    });
    button.add_controller(press);
}

/// Keeps phone favorites separate from starred messages and local packs.
pub(super) fn sticker_picker_content(
    recent: &[std::path::PathBuf],
    favorites: &[std::path::PathBuf],
    phone_favorites: &[std::path::PathBuf],
    packs: &[crate::model::StickerPack],
    saved_dir: &std::path::Path,
    page: &str,
    on_action: &DialogActionCallback,
) -> (adw::Bin, gtk::Stack) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let stack = gtk::Stack::builder()
        .vexpand(true)
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();
    let starred: std::collections::HashSet<_> = favorites.iter().collect();
    let mut seen = std::collections::HashSet::new();
    let all: Vec<_> = recent
        .iter()
        .chain(favorites)
        .chain(phone_favorites)
        .filter(|path| seen.insert(*path))
        .cloned()
        .collect();
    let playing: std::rc::Rc<std::cell::RefCell<Option<gtk::Button>>> = std::rc::Rc::default();
    let build_page = |stickers: &[std::path::PathBuf], title: String, text: String| {
        if stickers.is_empty() {
            let empty = adw::StatusPage::builder()
                .icon_name("emoji-nature-symbolic")
                .title(title)
                .description(text)
                .vexpand(true)
                .build();
            empty.add_css_class("compact");
            return empty.upcast::<gtk::Widget>();
        }
        let grid = gtk::FlowBox::builder()
            .css_classes(["zaptide-sticker-grid"])
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(3)
            .max_children_per_line(4)
            .column_spacing(4)
            .row_spacing(4)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .valign(gtk::Align::Start)
            .build();
        for (index, path) in stickers.iter().enumerate() {
            let accessible_name =
                gettext("Sticker {number}").replace("{number}", &(index + 1).to_string());
            let button = gtk::Button::builder()
                .css_classes(["flat", "zaptide-sticker"])
                .tooltip_text(&accessible_name)
                .build();
            button.update_property(&[gtk::accessible::Property::Label(&accessible_name)]);
            load_sticker_preview(&button, path, 72);
            let (replay_sticker, stop_sticker) = animate_sticker_on_hover(&button, path);
            if path.parent() == Some(saved_dir) {
                attach_sticker_menu(
                    &button,
                    gettext("Remove"),
                    path.clone(),
                    DialogAction::RemoveSticker,
                    on_action,
                );
            } else if starred.contains(path) {
                attach_sticker_menu(
                    &button,
                    gettext("Unstar"),
                    path.clone(),
                    DialogAction::UnstarSticker,
                    on_action,
                );
            }
            let path = path.clone();
            let on_action = on_action.clone();
            let send_path = path.clone();
            let send_action = on_action.clone();
            button.connect_clicked(move |_| {
                send_action(DialogAction::SendSticker(send_path.clone()))
            });
            let tile: gtk::Widget = if picker_sound_sidecar(&path).is_some() {
                let overlay = gtk::Overlay::new();
                overlay.set_child(Some(&button));
                let sound = gtk::Button::builder()
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Start)
                    .css_classes(["osd", "circular", "zaptide-sticker-sound"])
                    .tooltip_text(gettext("Play sticker sound"))
                    .icon_name("audio-volume-muted-symbolic")
                    .build();
                sound.update_property(&[gtk::accessible::Property::Label(&gettext(
                    "Play sticker sound",
                ))]);
                sound.set_margin_top(2);
                sound.set_margin_end(2);
                sound.set_can_target(true);
                sound.set_focusable(true);
                let playing = playing.clone();
                let preview_path = path.clone();
                let preview_action = on_action.clone();
                sound.connect_clicked(move |sound| {
                    // Second press on the playing tile mutes immediately,
                    // like chat stickers. A new tile restarts from frame 0.
                    let is_current = playing.borrow().as_ref().is_some_and(|prev| prev == sound);
                    if is_current {
                        sound.set_icon_name("audio-volume-muted-symbolic");
                        *playing.borrow_mut() = None;
                        stop_sticker();
                    } else {
                        if let Some(previous) = playing.borrow().as_ref() {
                            previous.set_icon_name("audio-volume-muted-symbolic");
                        }
                        sound.set_icon_name("audio-volume-high-symbolic");
                        *playing.borrow_mut() = Some(sound.clone());
                        replay_sticker();
                    }
                    preview_action(DialogAction::PreviewStickerSound(preview_path.clone()));
                });
                overlay.add_overlay(&sound);
                overlay.upcast()
            } else {
                button.upcast()
            };
            let tile = gtk::FlowBoxChild::builder()
                .focusable(false)
                .child(&tile)
                .build();
            grid.append(&tile);
        }
        gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&grid)
            .build()
            .upcast::<gtk::Widget>()
    };
    let folder = gtk::glib::markup_escape_text(&saved_dir.display().to_string());
    let pack_folder = gtk::glib::markup_escape_text(&saved_dir.join("packs").display().to_string());
    let all_text = format!(
        "{}\n\n{}\n{}\n\n{}\n{}",
        gettext("Your recently used stickers appear here."),
        gettext("To add your own, copy .webp files into:"),
        folder,
        gettext("Put pack folders in:"),
        pack_folder
    );
    stack.add_titled(
        &build_page(&all, gettext("No Stickers Yet"), all_text.clone()),
        Some("all"),
        &gettext("All"),
    );
    stack.add_titled(
        &build_page(
            favorites,
            gettext("No Starred Stickers"),
            gettext("Star a sticker in a chat to keep it here."),
        ),
        Some("starred"),
        &crate::i18n::pgettext("sticker collection", "Starred"),
    );
    stack.add_titled(
        &build_page(
            phone_favorites,
            gettext("No Favorite Stickers"),
            gettext("Stickers you favorite on WhatsApp appear here."),
        ),
        Some("favorites"),
        &gettext("Favorites"),
    );
    for pack in packs {
        stack.add_titled(
            &build_page(&pack.stickers, pack.name.clone(), all_text.clone()),
            Some(&format!(
                "pack-{}",
                hex::encode(pack.dir.as_os_str().as_encoded_bytes())
            )),
            &pack.name,
        );
    }
    let initial = if stack.child_by_name(page).is_some() {
        page
    } else {
        "all"
    };
    stack.set_visible_child_name(initial);
    let switcher = gtk::StackSwitcher::builder()
        .stack(&stack)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    content.append(&stack);
    let tabs = gtk::ScrolledWindow::builder()
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&switcher)
        .build();
    content.append(&tabs);
    (crate::native_popover::sized(&content, 380, 440), stack)
}

/// Audio sidecar next to a picker `.webp`, if any. Mirrors the worker's saved
/// sticker convention so the menu can offer a listen button without backend
/// round-trips: same stem with an audio extension in the same folder.
pub(super) fn picker_sound_sidecar(image: &std::path::Path) -> Option<std::path::PathBuf> {
    let stem = image.file_stem()?.to_str()?;
    let dir = image.parent()?;
    ["ogg", "opus", "m4a", "mp3", "wav"]
        .into_iter()
        .map(|extension| dir.join(format!("{stem}.{extension}")))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod sticker_menu_tests {
    use super::*;

    #[test]
    #[ignore = "needs a display"]
    fn sticker_picker_has_one_interactive_target_per_tile() {
        adw::init().unwrap();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("../../data/style.css"));
        gtk::style_context_add_provider_for_display(
            &gtk::gdk::Display::default().unwrap(),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.webp");
        let actions = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = actions.clone();
        let callback: DialogActionCallback = std::rc::Rc::new(move |action| {
            if matches!(action, DialogAction::SendSticker(_)) {
                observed.set(observed.get() + 1);
            }
        });
        let (content, stack) =
            sticker_picker_content(&[path], &[], &[], &[], dir.path(), "all", &callback);
        let window = gtk::Window::builder().child(&content).build();
        window.present();
        let scroller = stack
            .child_by_name("all")
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let viewport = scroller
            .child()
            .unwrap()
            .downcast::<gtk::Viewport>()
            .unwrap();
        let grid = viewport
            .child()
            .unwrap()
            .downcast::<gtk::FlowBox>()
            .unwrap();
        let tile = grid.child_at_index(0).unwrap();
        let button = tile.child().unwrap().downcast::<gtk::Button>().unwrap();
        assert!(
            !tile.is_focusable(),
            "only the sticker button should take focus"
        );
        assert!(button.is_focusable());
        let context = gtk::glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while tile.width() == 0 && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        assert!(tile.width() > 0);
        let bounds = button.compute_bounds(&tile).unwrap();
        assert_eq!(
            tile.width() as f32,
            bounds.width(),
            "no second hover area outside the button"
        );
        assert_eq!(tile.height() as f32, bounds.height());
        assert_eq!(bounds.x(), 0.0);
        assert_eq!(bounds.y(), 0.0);
        button.emit_clicked();
        assert_eq!(actions.get(), 1);
        window.destroy();
    }

    #[test]
    #[ignore = "needs a display"]
    fn sticker_picker_shows_favorite_page() {
        adw::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("favorite.webp");
        std::fs::write(&path, b"synthetic").unwrap();
        let actions = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = actions.clone();
        let callback: DialogActionCallback = std::rc::Rc::new(move |action| {
            if matches!(action, DialogAction::SendSticker(_)) {
                observed.set(observed.get() + 1);
            }
        });
        let (content, stack) =
            sticker_picker_content(&[], &[], &[path], &[], dir.path(), "favorites", &callback);
        assert_eq!(stack.visible_child_name().as_deref(), Some("favorites"));
        let all_scroller = stack
            .child_by_name("all")
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let all_viewport = all_scroller
            .child()
            .unwrap()
            .downcast::<gtk::Viewport>()
            .unwrap();
        let all_grid = all_viewport
            .child()
            .unwrap()
            .downcast::<gtk::FlowBox>()
            .unwrap();
        assert!(all_grid.child_at_index(0).is_some());
        let window = gtk::Window::builder().child(&content).build();
        window.present();
        let scroller = stack
            .child_by_name("favorites")
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let viewport = scroller
            .child()
            .unwrap()
            .downcast::<gtk::Viewport>()
            .unwrap();
        let grid = viewport
            .child()
            .unwrap()
            .downcast::<gtk::FlowBox>()
            .unwrap();
        let tile = grid.child_at_index(0).unwrap();
        let button = tile.child().unwrap().downcast::<gtk::Button>().unwrap();
        let context = gtk::glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while tile.width() == 0 && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        button.emit_clicked();
        assert_eq!(actions.get(), 1);
        window.destroy();
    }

    #[test]
    #[ignore = "needs a display"]
    fn sticker_picker_shows_local_pack_pages() {
        adw::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let pack_dir = dir.path().join("packs").join("testpack");
        std::fs::create_dir_all(&pack_dir).unwrap();
        let path = pack_dir.join("synthetic.webp");
        std::fs::write(&path, b"synthetic").unwrap();
        let pack = crate::model::StickerPack {
            name: "Test Pack".into(),
            dir: pack_dir,
            stickers: vec![path.clone()],
            local: true,
        };
        let actions = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = actions.clone();
        let callback: DialogActionCallback = std::rc::Rc::new(move |action| {
            if matches!(action, DialogAction::SendSticker(_)) {
                observed.set(observed.get() + 1);
            }
        });
        let (_, initial) = sticker_picker_content(
            &[],
            &[],
            &[],
            std::slice::from_ref(&pack),
            dir.path(),
            "all",
            &callback,
        );
        let selected = initial
            .pages()
            .item(3)
            .unwrap()
            .downcast::<gtk::StackPage>()
            .unwrap()
            .name()
            .unwrap();
        let newer = crate::model::StickerPack {
            dir: dir.path().join("packs/newer"),
            name: "Another pack with a long folder name".repeat(4),
            stickers: vec![path.clone()],
            local: true,
        };
        let (content, stack) = sticker_picker_content(
            &[],
            &[],
            &[],
            &[newer, pack],
            dir.path(),
            &selected,
            &callback,
        );
        assert_eq!(
            stack.visible_child_name().as_deref(),
            Some(selected.as_str())
        );
        assert_eq!(
            stack
                .page(&stack.visible_child().unwrap())
                .title()
                .as_deref(),
            Some("Test Pack")
        );
        assert!(content.measure(gtk::Orientation::Horizontal, -1).0 <= 400);
        let window = gtk::Window::builder().child(&content).build();
        window.present();
        let scroller = stack
            .child_by_name(&selected)
            .unwrap()
            .downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let viewport = scroller
            .child()
            .unwrap()
            .downcast::<gtk::Viewport>()
            .unwrap();
        let grid = viewport
            .child()
            .unwrap()
            .downcast::<gtk::FlowBox>()
            .unwrap();
        let tile = grid.child_at_index(0).unwrap();
        let button = tile.child().unwrap().downcast::<gtk::Button>().unwrap();
        let context = gtk::glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while tile.width() == 0 && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        button.emit_clicked();
        assert_eq!(actions.get(), 1);
        window.destroy();
    }

    #[test]
    #[ignore = "needs a display"]
    fn lottie_picker_preview_displays_a_texture() {
        use std::io::Write;
        gtk::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sticker.webp");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        archive
            .start_file("animation.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(br#"{"v":"5.7.6","fr":10,"ip":0,"op":3,"w":64,"h":64,"layers":[{"ty":4,"ind":1,"ip":0,"op":3,"shapes":[{"ty":"rc","p":{"a":0,"k":[32,32]},"s":{"a":0,"k":[30,30]},"r":{"a":0,"k":0}},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}}]}]}"#).unwrap();
        archive.finish().unwrap();
        let window = gtk::Window::new();
        let button = gtk::Button::new();
        load_sticker_preview(&button, &path, 72);
        window.set_child(Some(&button));
        window.present();
        let context = gtk::glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while button
            .child()
            .is_some_and(|child| child.is::<adw::Spinner>())
            && std::time::Instant::now() < deadline
        {
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let image = button.child().unwrap().downcast::<gtk::Image>().unwrap();
        assert!(
            image
                .paintable()
                .is_some_and(|paintable| paintable.is::<gtk::gdk::Texture>())
        );
        window.destroy();
    }

    #[test]
    #[ignore = "needs a display"]
    fn closing_sticker_menu_releases_popover() {
        gtk::init().unwrap();
        let window = gtk::Window::new();
        let button = gtk::Button::new();
        window.set_child(Some(&button));
        window.present();
        let callback: DialogActionCallback = std::rc::Rc::new(|_| {});
        attach_sticker_menu(
            &button,
            "Remove".into(),
            "/synthetic/sticker.webp".into(),
            DialogAction::RemoveSticker,
            &callback,
        );
        let controllers = button.observe_controllers();
        for index in 0..controllers.n_items() {
            if let Ok(gesture) = controllers
                .item(index)
                .unwrap()
                .downcast::<gtk::GestureClick>()
                && gesture.button() == gtk::gdk::BUTTON_SECONDARY
            {
                gesture.emit_by_name::<()>("pressed", &[&1i32, &0.0f64, &0.0f64]);
            }
        }
        let popover = button
            .last_child()
            .unwrap()
            .downcast::<gtk::Popover>()
            .unwrap();
        let weak = popover.downgrade();
        popover.popdown();
        let context = gtk::glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        assert!(popover.parent().is_none());
        drop(popover);
        assert!(weak.upgrade().is_none(), "closed menu must be released");
        window.destroy();
    }
}
