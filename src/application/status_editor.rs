//! Mini photo editor for status updates: draw, add text, emoji or stickers,
//! move, turn and resize them, rotate the photo.
//!
//! The photo, the strokes and the items are separate widgets stacked in an
//! overlay, so the editor is plain GTK. Exporting paints that stack again at
//! the photo's own size. Animated stickers are placed as their first frame
//! and stickers with sound are not offered, like the official client.

use gtk::{gdk, glib, graphene, gsk, pango};
use gtk4 as gtk;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::{cell::Cell, cell::RefCell, path::Path, path::PathBuf, rc::Rc};

use crate::i18n::gettext;

/// Brush and text colours.
const PALETTE: [[f32; 3]; 8] = [
    [1.0, 1.0, 1.0],
    [0.0, 0.0, 0.0],
    [0.90, 0.22, 0.21],
    [0.98, 0.55, 0.0],
    [0.99, 0.85, 0.21],
    [0.26, 0.63, 0.28],
    [0.12, 0.53, 0.90],
    [0.56, 0.14, 0.67],
];

/// Brush width as a share of the photo's width.
const BRUSH_WIDTH: f64 = 0.012;

/// Longest edge of an exported photo; WhatsApp scales anything larger.
const MAX_EDGE: f32 = 1920.0;

/// Smallest and largest size factor of an item.
const MIN_SCALE: f64 = 0.3;
const MAX_SCALE: f64 = 4.0;

/// Turn applied by one press of a rotate button, in degrees.
const TURN_STEP: f64 = 15.0;

/// Width a sticker starts at, in pixels.
const STICKER_SIZE: f64 = 160.0;

/// Stickers offered in the picker; more would make it slow to open.
const MAX_STICKERS: usize = 150;

struct Stroke {
    color: gdk::RGBA,
    /// Points as shares of the photo's width and height.
    points: Vec<(f64, f64)>,
}

/// The item being dragged and where the drag started.
type Grab = (Rc<Item>, f64, f64);

/// Text, an emoji or a sticker laid over the photo.
struct Item {
    widget: gtk::Widget,
    /// Top left corner before turning and resizing, in pixels.
    x: Cell<f64>,
    y: Cell<f64>,
    degrees: Cell<f64>,
    scale: Cell<f64>,
}

enum Edit {
    Stroke,
    Item(Rc<Item>),
}

pub(super) struct PhotoEditor {
    root: gtk::Box,
    frame: gtk::AspectFrame,
    picture: gtk::Picture,
    ink: gtk::DrawingArea,
    stickers: gtk::Fixed,
    colors: gtk::Box,
    item_controls: gtk::Box,
    size: gtk::Scale,
    texture: RefCell<Option<gdk::Texture>>,
    strokes: RefCell<Vec<Stroke>>,
    items: RefCell<Vec<Rc<Item>>>,
    selected: RefCell<Option<Rc<Item>>>,
    log: RefCell<Vec<Edit>>,
    color: Cell<usize>,
    /// Set while the size slider is moved by code, not by the user.
    syncing: Cell<bool>,
}

fn color_at(index: usize) -> gdk::RGBA {
    let [red, green, blue] = PALETTE[index % PALETTE.len()];
    gdk::RGBA::new(red, green, blue, 1.0)
}

/// Decodes a sticker file to RGBA, scaled down to `edge`. An animated
/// sticker yields its first frame. Runs off the UI thread.
fn decode_sticker(path: &Path, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.starts_with(b"PK\x03\x04") {
        return crate::native_media_widgets::decode_lottie_preview(&bytes);
    }
    let image = image::load_from_memory(&bytes)
        .ok()?
        .thumbnail(edge, edge)
        .to_rgba8();
    Some((image.width(), image.height(), image.into_raw()))
}

fn texture_of(width: u32, height: u32, rgba: Vec<u8>) -> gdk::Texture {
    gdk::MemoryTexture::new(
        width as i32,
        height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(rgba),
        width as usize * 4,
    )
    .upcast()
}

impl PhotoEditor {
    /// `stickers` are the user's sticker files; those with a sound are
    /// skipped by the caller.
    pub(super) fn new(stickers: Vec<PathBuf>) -> Rc<Self> {
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Fill);
        picture.set_can_shrink(true);
        let ink = gtk::DrawingArea::new();
        ink.set_can_target(false);
        let layer = gtk::Fixed::new();
        let canvas = gtk::Overlay::new();
        canvas.set_child(Some(&picture));
        canvas.add_overlay(&ink);
        canvas.add_overlay(&layer);
        canvas.set_overflow(gtk::Overflow::Hidden);
        let frame = gtk::AspectFrame::new(0.5, 0.5, 1.0, false);
        frame.set_child(Some(&canvas));
        frame.set_halign(gtk::Align::Center);
        frame.set_valign(gtk::Align::Center);
        frame.set_hexpand(true);
        frame.set_vexpand(true);
        frame.add_css_class("zaptide-editor-canvas");

        let colors = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        colors.set_halign(gtk::Align::Center);
        colors.set_visible(false);

        let item_controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        item_controls.set_halign(gtk::Align::Center);
        item_controls.set_visible(false);
        let size = gtk::Scale::with_range(gtk::Orientation::Horizontal, MIN_SCALE, MAX_SCALE, 0.05);
        size.set_width_request(160);
        size.set_draw_value(false);
        size.set_tooltip_text(Some(&gettext("Size")));
        size.update_property(&[gtk::accessible::Property::Label(&gettext("Size"))]);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.append(&frame);

        let editor = Rc::new(Self {
            root,
            frame,
            picture,
            ink,
            stickers: layer,
            colors,
            item_controls,
            size,
            texture: RefCell::new(None),
            strokes: RefCell::default(),
            items: RefCell::default(),
            selected: RefCell::new(None),
            log: RefCell::default(),
            color: Cell::new(0),
            syncing: Cell::new(false),
        });
        editor.build_swatches();
        editor.build_item_controls();
        editor.build_toolbar(stickers);
        editor.bind_ink();
        editor.bind_items();
        editor
    }

    pub(super) fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// Shows a fresh photo and forgets every edit.
    pub(super) fn load(&self, texture: gdk::Texture) {
        self.set_base(texture);
    }

    fn set_base(&self, texture: gdk::Texture) {
        let ratio = texture.width() as f32 / texture.height().max(1) as f32;
        self.frame.set_ratio(ratio);
        self.picture.set_paintable(Some(&texture));
        *self.texture.borrow_mut() = Some(texture);
        self.strokes.borrow_mut().clear();
        self.log.borrow_mut().clear();
        self.select(None);
        for item in self.items.borrow_mut().drain(..) {
            self.stickers.remove(&item.widget);
        }
        self.ink.queue_draw();
    }

    /// Paints the photo with its strokes and items into a texture. Writing
    /// it to a file is slow and can be done on another thread.
    pub(super) fn render(&self) -> Option<gdk::Texture> {
        // The selection outline is for the editor only.
        self.select(None);
        let texture = self.texture.borrow().clone()?;
        let (source_width, source_height) = (texture.width() as f32, texture.height() as f32);
        let scale = (MAX_EDGE / source_width.max(source_height)).min(1.0);
        let width = (source_width * scale).round().max(1.0);
        let height = (source_height * scale).round().max(1.0);
        let paintable = gtk::WidgetPaintable::new(Some(&self.frame));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
        let node = snapshot.to_node()?;
        let renderer = self.root.native()?.renderer()?;
        Some(renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height))))
    }

    /// Turns the photo a quarter turn, keeping what was drawn so far.
    fn rotate(&self, clockwise: bool) {
        let Some(flat) = self.render() else {
            return;
        };
        let (width, height) = (flat.width() as f32, flat.height() as f32);
        let snapshot = gtk::Snapshot::new();
        if clockwise {
            snapshot.translate(&graphene::Point::new(height, 0.0));
            snapshot.rotate(90.0);
        } else {
            snapshot.translate(&graphene::Point::new(0.0, width));
            snapshot.rotate(-90.0);
        }
        snapshot.append_texture(&flat, &graphene::Rect::new(0.0, 0.0, width, height));
        let Some(node) = snapshot.to_node() else {
            return;
        };
        let Some(renderer) = self.root.native().and_then(|native| native.renderer()) else {
            return;
        };
        let rotated =
            renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, height, width)));
        self.set_base(rotated);
    }

    fn undo(&self) {
        loop {
            let last = self.log.borrow_mut().pop();
            match last {
                Some(Edit::Stroke) => {
                    self.strokes.borrow_mut().pop();
                    self.ink.queue_draw();
                    return;
                }
                Some(Edit::Item(item)) => {
                    // An item deleted by hand is already gone: undo the one before.
                    if self.remove(&item) {
                        return;
                    }
                }
                None => return,
            }
        }
    }

    fn build_swatches(self: &Rc<Self>) {
        // In the order of `PALETTE`.
        let names: [String; PALETTE.len()] = [
            gettext("White"),
            gettext("Black"),
            gettext("Red"),
            gettext("Orange"),
            gettext("Yellow"),
            gettext("Green"),
            gettext("Blue"),
            gettext("Purple"),
        ];
        let mut first: Option<gtk::ToggleButton> = None;
        for (index, name) in names.iter().enumerate() {
            let swatch = gtk::ToggleButton::new();
            swatch.set_tooltip_text(Some(name));
            swatch.update_property(&[gtk::accessible::Property::Label(name)]);
            swatch.add_css_class("circular");
            swatch.add_css_class("zaptide-swatch");
            let dot = gtk::DrawingArea::new();
            dot.set_content_width(18);
            dot.set_content_height(18);
            let color = color_at(index);
            dot.set_draw_func(move |_, cairo, width, height| {
                let (x, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
                let radius = f64::from(width.min(height)) / 2.0 - 1.0;
                cairo.set_source_rgba(
                    f64::from(color.red()),
                    f64::from(color.green()),
                    f64::from(color.blue()),
                    1.0,
                );
                cairo.arc(x, y, radius, 0.0, std::f64::consts::TAU);
                let _ = cairo.fill();
                cairo.set_source_rgba(0.5, 0.5, 0.5, 0.6);
                cairo.set_line_width(1.0);
                cairo.arc(x, y, radius, 0.0, std::f64::consts::TAU);
                let _ = cairo.stroke();
            });
            swatch.set_child(Some(&dot));
            match &first {
                Some(group) => swatch.set_group(Some(group)),
                None => {
                    swatch.set_active(true);
                    first = Some(swatch.clone());
                }
            }
            let weak = Rc::downgrade(self);
            swatch.connect_toggled(move |swatch| {
                if swatch.is_active()
                    && let Some(editor) = weak.upgrade()
                {
                    editor.color.set(index);
                }
            });
            self.colors.append(&swatch);
        }
    }

    /// Size, turn and delete for the selected item.
    fn build_item_controls(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.size.connect_value_changed(move |scale| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            if editor.syncing.get() {
                return;
            }
            if let Some(item) = editor.selected.borrow().clone() {
                item.scale.set(scale.value());
                editor.place(&item);
            }
        });

        let turn = |icon: &str, label: String, degrees: f64| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(label.as_str())
                .css_classes(["flat"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(&label)]);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade()
                    && let Some(item) = editor.selected.borrow().clone()
                {
                    item.degrees.set(item.degrees.get() + degrees);
                    editor.place(&item);
                }
            });
            button
        };
        let left = turn(
            "object-rotate-left-symbolic",
            gettext("Turn left"),
            -TURN_STEP,
        );
        let right = turn(
            "object-rotate-right-symbolic",
            gettext("Turn right"),
            TURN_STEP,
        );
        let delete = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(gettext("Remove"))
            .css_classes(["flat"])
            .build();
        delete.update_property(&[gtk::accessible::Property::Label(&gettext("Remove"))]);
        let weak = Rc::downgrade(self);
        delete.connect_clicked(move |_| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            // Removing reselects: the borrow must be over by then.
            let selected = editor.selected.borrow().clone();
            if let Some(item) = selected {
                editor.remove(&item);
            }
        });
        self.item_controls.append(&left);
        self.item_controls.append(&self.size);
        self.item_controls.append(&right);
        self.item_controls.append(&delete);
    }

    fn build_toolbar(self: &Rc<Self>, stickers: Vec<PathBuf>) {
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        tools.set_halign(gtk::Align::Center);

        let draw = gtk::ToggleButton::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(gettext("Draw"))
            .css_classes(["flat"])
            .build();
        draw.update_property(&[gtk::accessible::Property::Label(&gettext("Draw"))]);
        let weak = Rc::downgrade(self);
        draw.connect_toggled(move |button| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            let on = button.is_active();
            editor.ink.set_can_target(on);
            editor.stickers.set_can_target(!on);
            editor.colors.set_visible(on);
            if on {
                editor.select(None);
            }
        });

        let text = gtk::Button::builder()
            .icon_name("insert-text-symbolic")
            .tooltip_text(gettext("Add text"))
            .css_classes(["flat"])
            .build();
        text.update_property(&[gtk::accessible::Property::Label(&gettext("Add text"))]);
        let weak = Rc::downgrade(self);
        text.connect_clicked(move |button| {
            if let Some(editor) = weak.upgrade() {
                editor.ask_text(button);
            }
        });

        let emoji = gtk::MenuButton::builder()
            .icon_name("face-smile-symbolic")
            .tooltip_text(gettext("Add emoji"))
            .css_classes(["flat"])
            .build();
        emoji.update_property(&[gtk::accessible::Property::Label(&gettext("Add emoji"))]);
        let weak = Rc::downgrade(self);
        emoji.set_popover(Some(&crate::native_emoji::picker(move |picked| {
            if let Some(editor) = weak.upgrade() {
                editor.add_label(picked, true);
            }
        })));

        let sticker = gtk::MenuButton::builder()
            .icon_name("emoji-nature-symbolic")
            .tooltip_text(gettext("Add sticker"))
            .css_classes(["flat"])
            .build();
        sticker.update_property(&[gtk::accessible::Property::Label(&gettext("Add sticker"))]);
        sticker.set_popover(Some(&self.sticker_popover(stickers)));

        let left = self.rotate_button(
            "object-rotate-left-symbolic",
            &gettext("Rotate photo left"),
            false,
        );
        let right = self.rotate_button(
            "object-rotate-right-symbolic",
            &gettext("Rotate photo right"),
            true,
        );

        let undo = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(gettext("Undo"))
            .css_classes(["flat"])
            .build();
        undo.update_property(&[gtk::accessible::Property::Label(&gettext("Undo"))]);
        let weak = Rc::downgrade(self);
        undo.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.undo();
            }
        });

        for button in [
            draw.upcast_ref::<gtk::Widget>(),
            text.upcast_ref(),
            emoji.upcast_ref(),
            sticker.upcast_ref(),
            left.upcast_ref(),
            right.upcast_ref(),
            undo.upcast_ref(),
        ] {
            tools.append(button);
        }
        self.root.append(&self.colors);
        self.root.append(&self.item_controls);
        self.root.append(&tools);
    }

    fn rotate_button(self: &Rc<Self>, icon: &str, label: &str, clockwise: bool) -> gtk::Button {
        let button = gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(label)
            .css_classes(["flat"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.rotate(clockwise);
            }
        });
        button
    }

    /// A grid of the user's stickers; choosing one lays it on the photo.
    fn sticker_popover(self: &Rc<Self>, stickers: Vec<PathBuf>) -> gtk::Popover {
        let popover = gtk::Popover::new();
        if stickers.is_empty() {
            let empty = gtk::Label::new(Some(&gettext("Your recently used stickers appear here.")));
            empty.set_wrap(true);
            empty.set_max_width_chars(28);
            empty.set_margin_top(12);
            empty.set_margin_bottom(12);
            empty.set_margin_start(12);
            empty.set_margin_end(12);
            popover.set_child(Some(&empty));
            return popover;
        }
        let grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(4)
            .max_children_per_line(4)
            .column_spacing(4)
            .row_spacing(4)
            .margin_start(8)
            .margin_end(8)
            .margin_top(8)
            .margin_bottom(8)
            .valign(gtk::Align::Start)
            .build();
        for (index, path) in stickers.into_iter().take(MAX_STICKERS).enumerate() {
            let button = gtk::Button::builder().css_classes(["flat"]).build();
            let name = gettext("Sticker {number}").replace("{number}", &(index + 1).to_string());
            button.update_property(&[gtk::accessible::Property::Label(&name)]);
            button.set_size_request(72, 72);
            super::sticker_picker::load_sticker_preview(&button, &path, 64);
            let weak = Rc::downgrade(self);
            let popover_weak = popover.downgrade();
            button.connect_clicked(move |_| {
                if let Some(popover) = popover_weak.upgrade() {
                    popover.popdown();
                }
                if let Some(editor) = weak.upgrade() {
                    editor.add_sticker(path.clone());
                }
            });
            grid.append(&button);
        }
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_width(340)
            .min_content_height(320)
            .child(&grid)
            .build();
        popover.set_child(Some(&scroller));
        popover
    }

    /// Asks for a line of text and drops it on the photo.
    fn ask_text(self: &Rc<Self>, anchor: &gtk::Button) {
        let entry = gtk::Entry::new();
        entry.set_activates_default(true);
        entry.set_placeholder_text(Some(&gettext("Type your text")));
        let dialog = adw::AlertDialog::new(Some(&gettext("Add text")), None);
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", &gettext("Cancel")), ("add", &gettext("Add"))]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            if response != "add" {
                return;
            }
            let text = entry.text();
            let text = text.trim();
            if !text.is_empty()
                && let Some(editor) = weak.upgrade()
            {
                editor.add_label(text, false);
            }
        });
        dialog.present(Some(anchor));
    }

    /// Puts text, or a large emoji, on the photo.
    fn add_label(self: &Rc<Self>, text: &str, large: bool) {
        let label = gtk::Label::new(Some(text));
        label.add_css_class("zaptide-sticker");
        label.set_wrap(true);
        label.set_max_width_chars(18);
        label.set_justify(gtk::Justification::Center);
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrFloat::new_scale(if large { 4.0 } else { 2.0 }));
        if !large {
            let color = color_at(self.color.get());
            let channel = |value: f32| (value * 65535.0) as u16;
            attributes.insert(pango::AttrColor::new_foreground(
                channel(color.red()),
                channel(color.green()),
                channel(color.blue()),
            ));
            attributes.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
        }
        label.set_attributes(Some(&attributes));
        self.add_item(label.upcast());
    }

    /// Lays a sticker on the photo, as its first frame.
    fn add_sticker(self: &Rc<Self>, path: PathBuf) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let decoded = gtk::gio::spawn_blocking(move || decode_sticker(&path, 512))
                .await
                .ok()
                .flatten();
            let (Some(editor), Some((width, height, rgba))) = (weak.upgrade(), decoded) else {
                return;
            };
            let picture = gtk::Picture::for_paintable(&texture_of(width, height, rgba));
            picture.set_can_shrink(false);
            let ratio = f64::from(height) / f64::from(width.max(1));
            let (shown_width, shown_height) = if ratio > 1.0 {
                (STICKER_SIZE / ratio, STICKER_SIZE)
            } else {
                (STICKER_SIZE, STICKER_SIZE * ratio)
            };
            picture.set_size_request(shown_width.round() as i32, shown_height.round() as i32);
            editor.add_item(picture.upcast());
        });
    }

    fn add_item(self: &Rc<Self>, widget: gtk::Widget) {
        widget.add_css_class("zaptide-item");
        self.stickers.put(&widget, 0.0, 0.0);
        let (width, height) = Self::natural_size(&widget);
        let item = Rc::new(Item {
            x: Cell::new(((f64::from(self.frame.width()) - width) / 2.0).max(8.0)),
            y: Cell::new(((f64::from(self.frame.height()) - height) / 2.0).max(8.0)),
            widget,
            degrees: Cell::new(0.0),
            scale: Cell::new(1.0),
        });
        self.place(&item);
        self.items.borrow_mut().push(Rc::clone(&item));
        self.log.borrow_mut().push(Edit::Item(Rc::clone(&item)));
        self.select(Some(item));
    }

    fn natural_size(widget: &gtk::Widget) -> (f64, f64) {
        let (_, natural) = widget.preferred_size();
        (f64::from(natural.width()), f64::from(natural.height()))
    }

    /// Applies an item's position, turn and size.
    fn place(&self, item: &Item) {
        let (width, height) = Self::natural_size(&item.widget);
        let scale = item.scale.get() as f32;
        let transform = gsk::Transform::new()
            .translate(&graphene::Point::new(
                item.x.get() as f32,
                item.y.get() as f32,
            ))
            .translate(&graphene::Point::new(
                width as f32 / 2.0,
                height as f32 / 2.0,
            ))
            .rotate(item.degrees.get() as f32)
            .scale(scale, scale)
            .translate(&graphene::Point::new(
                -(width as f32) / 2.0,
                -(height as f32) / 2.0,
            ));
        self.stickers
            .set_child_transform(&item.widget, Some(&transform));
    }

    /// Takes an item off the photo; false when it was not on it any more.
    fn remove(&self, item: &Rc<Item>) -> bool {
        let position = self
            .items
            .borrow()
            .iter()
            .position(|other| Rc::ptr_eq(other, item));
        let Some(position) = position else {
            return false;
        };
        self.items.borrow_mut().remove(position);
        self.stickers.remove(&item.widget);
        let was_selected = self
            .selected
            .borrow()
            .as_ref()
            .is_some_and(|selected| Rc::ptr_eq(selected, item));
        if was_selected {
            self.select(None);
        }
        true
    }

    /// Marks one item as the one the controls act on.
    fn select(&self, item: Option<Rc<Item>>) {
        if let Some(previous) = self.selected.borrow_mut().take() {
            previous.widget.remove_css_class("zaptide-item-selected");
        }
        if let Some(item) = &item {
            item.widget.add_css_class("zaptide-item-selected");
            self.syncing.set(true);
            self.size.set_value(item.scale.get());
            self.syncing.set(false);
        }
        self.item_controls.set_visible(item.is_some());
        *self.selected.borrow_mut() = item;
    }

    /// The item under a point of the item layer.
    fn item_at(&self, x: f64, y: f64) -> Option<Rc<Item>> {
        let hit = self.stickers.pick(x, y, gtk::PickFlags::DEFAULT)?;
        self.items
            .borrow()
            .iter()
            .find(|item| hit == item.widget || hit.is_ancestor(&item.widget))
            .cloned()
    }

    /// Moves, resizes and turns items with the pointer, the wheel and the
    /// touchpad or touch screen.
    fn bind_items(self: &Rc<Self>) {
        let grabbed: Rc<RefCell<Option<Grab>>> = Rc::default();
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin({
            let (weak, grabbed) = (Rc::downgrade(self), Rc::clone(&grabbed));
            move |_, x, y| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                let item = editor.item_at(x, y);
                *grabbed.borrow_mut() = item
                    .as_ref()
                    .map(|item| (Rc::clone(item), item.x.get(), item.y.get()));
                editor.select(item);
            }
        });
        drag.connect_drag_update({
            let (weak, grabbed) = (Rc::downgrade(self), Rc::clone(&grabbed));
            move |_, dx, dy| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                let Some((item, x, y)) = grabbed.borrow().clone() else {
                    return;
                };
                let (width, height) = Self::natural_size(&item.widget);
                let limit_x = f64::from(editor.stickers.width()) - width / 2.0;
                let limit_y = f64::from(editor.stickers.height()) - height / 2.0;
                item.x.set((x + dx).clamp(-width / 2.0, limit_x.max(0.0)));
                item.y.set((y + dy).clamp(-height / 2.0, limit_y.max(0.0)));
                editor.place(&item);
            }
        });
        self.stickers.add_controller(drag);

        // The wheel resizes the selected item; with Shift it turns it.
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll({
            let weak = Rc::downgrade(self);
            move |controller, _, dy| {
                let Some(editor) = weak.upgrade() else {
                    return gtk::glib::Propagation::Proceed;
                };
                let Some(item) = editor.selected.borrow().clone() else {
                    return gtk::glib::Propagation::Proceed;
                };
                if controller
                    .current_event_state()
                    .contains(gtk::gdk::ModifierType::SHIFT_MASK)
                {
                    item.degrees.set(item.degrees.get() + dy * 5.0);
                } else {
                    item.scale
                        .set((item.scale.get() * (1.0 - dy * 0.05)).clamp(MIN_SCALE, MAX_SCALE));
                    editor.syncing.set(true);
                    editor.size.set_value(item.scale.get());
                    editor.syncing.set(false);
                }
                editor.place(&item);
                gtk::glib::Propagation::Stop
            }
        });
        self.stickers.add_controller(scroll);

        // Pinch and twist with two fingers or on a touchpad.
        let base_scale = Rc::new(Cell::new(1.0));
        let zoom = gtk::GestureZoom::new();
        zoom.connect_begin({
            let (weak, base) = (Rc::downgrade(self), Rc::clone(&base_scale));
            move |_, _| {
                if let Some(editor) = weak.upgrade()
                    && let Some(item) = editor.selected.borrow().as_ref()
                {
                    base.set(item.scale.get());
                }
            }
        });
        zoom.connect_scale_changed({
            let (weak, base) = (Rc::downgrade(self), Rc::clone(&base_scale));
            move |_, factor| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                let Some(item) = editor.selected.borrow().clone() else {
                    return;
                };
                item.scale
                    .set((base.get() * factor).clamp(MIN_SCALE, MAX_SCALE));
                editor.syncing.set(true);
                editor.size.set_value(item.scale.get());
                editor.syncing.set(false);
                editor.place(&item);
            }
        });
        self.stickers.add_controller(zoom);

        let base_angle = Rc::new(Cell::new(0.0));
        let twist = gtk::GestureRotate::new();
        twist.connect_begin({
            let (weak, base) = (Rc::downgrade(self), Rc::clone(&base_angle));
            move |_, _| {
                if let Some(editor) = weak.upgrade()
                    && let Some(item) = editor.selected.borrow().as_ref()
                {
                    base.set(item.degrees.get());
                }
            }
        });
        twist.connect_angle_changed({
            let (weak, base) = (Rc::downgrade(self), Rc::clone(&base_angle));
            move |_, angle, _| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                if let Some(item) = editor.selected.borrow().clone() {
                    item.degrees.set(base.get() + angle.to_degrees());
                    editor.place(&item);
                }
            }
        });
        self.stickers.add_controller(twist);
    }

    /// Lets a finger or pointer draw on the photo while the brush is on.
    fn bind_ink(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.ink.set_draw_func(move |_, cairo, width, height| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            let (width, height) = (f64::from(width), f64::from(height));
            cairo.set_line_cap(gtk::cairo::LineCap::Round);
            cairo.set_line_join(gtk::cairo::LineJoin::Round);
            cairo.set_line_width(BRUSH_WIDTH * width);
            for stroke in editor.strokes.borrow().iter() {
                cairo.set_source_rgba(
                    f64::from(stroke.color.red()),
                    f64::from(stroke.color.green()),
                    f64::from(stroke.color.blue()),
                    1.0,
                );
                let mut points = stroke.points.iter();
                let Some(&(x, y)) = points.next() else {
                    continue;
                };
                cairo.move_to(x * width, y * height);
                // A tap leaves a dot.
                cairo.line_to(x * width, y * height);
                for &(x, y) in points {
                    cairo.line_to(x * width, y * height);
                }
                let _ = cairo.stroke();
            }
        });

        let drag = gtk::GestureDrag::new();
        let origin = Rc::new(Cell::new((0.0, 0.0)));
        drag.connect_drag_begin({
            let (weak, origin) = (Rc::downgrade(self), Rc::clone(&origin));
            move |_, x, y| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                origin.set((x, y));
                let (width, height) = Self::size_of(&editor.ink);
                editor.strokes.borrow_mut().push(Stroke {
                    color: color_at(editor.color.get()),
                    points: vec![(x / width, y / height)],
                });
                editor.log.borrow_mut().push(Edit::Stroke);
                editor.ink.queue_draw();
            }
        });
        drag.connect_drag_update({
            let weak = Rc::downgrade(self);
            move |_, dx, dy| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                let (width, height) = Self::size_of(&editor.ink);
                let (x, y) = origin.get();
                if let Some(stroke) = editor.strokes.borrow_mut().last_mut() {
                    stroke.points.push((
                        ((x + dx) / width).clamp(0.0, 1.0),
                        ((y + dy) / height).clamp(0.0, 1.0),
                    ));
                }
                editor.ink.queue_draw();
            }
        });
        self.ink.add_controller(drag);
    }

    fn size_of(widget: &gtk::DrawingArea) -> (f64, f64) {
        (
            f64::from(widget.width()).max(1.0),
            f64::from(widget.height()).max(1.0),
        )
    }
}
