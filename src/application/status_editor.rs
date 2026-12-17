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

/// Longest exported edge for an edited chat photo, in HD.
pub(super) const CHAT_HD_MAX_EDGE: f32 = 2560.0;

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

/// A crop drag: drawing a new rectangle or moving the current one.
enum CropDrag {
    New { anchor: (f64, f64) },
    Move { rect: CropRect },
}

/// Text, an emoji or a sticker laid over the photo.
struct Item {
    widget: gtk::Widget,
    /// Top left corner before turning and resizing, in pixels.
    x: Cell<f64>,
    y: Cell<f64>,
    degrees: Cell<f64>,
    scale: Cell<f64>,
    /// Words carried by a text label, with its current styling.
    text: RefCell<Option<TextStyle>>,
}

/// Styling of a label item, kept so toggles can rebuild its attributes
/// without losing the scale, colour or weight it started with.
#[derive(Clone)]
struct TextStyle {
    large: bool,
    foreground: Option<gdk::RGBA>,
    strike: bool,
}

/// A crop rectangle in shares of the photo's width and height.
type CropRect = (f64, f64, f64, f64);

/// Pixel bounds of a crop rectangle inside a `width` by `height` image.
fn crop_pixels(width: u32, height: u32, crop: CropRect) -> (u32, u32, u32, u32) {
    let clamp01 = |value: f64| value.clamp(0.0, 1.0);
    let x0 = (clamp01(crop.0) * f64::from(width)).round() as u32;
    let y0 = (clamp01(crop.1) * f64::from(height)).round() as u32;
    let x1 = ((clamp01(crop.2) * f64::from(width)).round() as u32).clamp(x0 + 1, width);
    let y1 = ((clamp01(crop.3) * f64::from(height)).round() as u32).clamp(y0 + 1, height);
    (x0, y0, x1 - x0, y1 - y0)
}

/// Crops a texture to `crop` and scales it down to `max_edge`.
fn crop_texture(texture: &gdk::Texture, crop: CropRect, max_edge: f32) -> Option<gdk::Texture> {
    let (width, height) = (
        texture.width().max(0) as u32,
        texture.height().max(0) as u32,
    );
    if width == 0 || height == 0 {
        return Some(texture.clone());
    }
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    texture.download(&mut rgba, width as usize * 4);
    let image = image::RgbaImage::from_raw(width, height, rgba)?;
    let (x, y, cropped_width, cropped_height) = crop_pixels(width, height, crop);
    let edge = f64::from(max_edge.max(1.0));
    let cropped =
        image::DynamicImage::ImageRgba8(image).crop_imm(x, y, cropped_width, cropped_height);
    // `thumbnail` would upscale a small crop to the edge; only shrink.
    let scale = (edge / f64::from(cropped_width.max(cropped_height))).min(1.0);
    let scaled = if scale >= 1.0 {
        cropped.to_rgba8()
    } else {
        let (nw, nh) = (
            ((f64::from(cropped_width) * scale).round() as u32).max(1),
            ((f64::from(cropped_height) * scale).round() as u32).max(1),
        );
        cropped
            .resize(nw, nh, image::imageops::FilterType::Lanczos3)
            .to_rgba8()
    };
    Some(texture_of(
        scaled.width(),
        scaled.height(),
        scaled.into_raw(),
    ))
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
    crop_layer: gtk::DrawingArea,
    crop_presets: gtk::Box,
    crop_button: gtk::ToggleButton,
    strike: gtk::ToggleButton,
    colors: gtk::Box,
    item_controls: gtk::Box,
    size: gtk::Scale,
    max_edge: Cell<f32>,
    crop: Cell<Option<CropRect>>,
    crop_ratio: Cell<Option<f64>>,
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
        let crop_layer = gtk::DrawingArea::new();
        crop_layer.set_can_target(false);
        let canvas = gtk::Overlay::new();
        canvas.set_child(Some(&picture));
        canvas.add_overlay(&ink);
        canvas.add_overlay(&layer);
        canvas.add_overlay(&crop_layer);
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

        let crop_presets = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        crop_presets.set_halign(gtk::Align::Center);
        crop_presets.set_visible(false);
        let crop_button = gtk::ToggleButton::builder()
            .icon_name("edit-select-symbolic")
            .tooltip_text(gettext("Crop"))
            .css_classes(["flat"])
            .build();
        crop_button.update_property(&[gtk::accessible::Property::Label(&gettext("Crop"))]);
        let strike = gtk::ToggleButton::builder()
            .icon_name("format-text-strikethrough-symbolic")
            .tooltip_text(gettext("Strikethrough"))
            .css_classes(["flat"])
            .build();
        strike.update_property(&[gtk::accessible::Property::Label(&gettext("Strikethrough"))]);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.append(&frame);

        let editor = Rc::new(Self {
            root,
            frame,
            picture,
            ink,
            stickers: layer,
            crop_layer,
            crop_presets,
            crop_button,
            strike,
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
            max_edge: Cell::new(MAX_EDGE),
            crop: Cell::new(None),
            crop_ratio: Cell::new(None),
        });
        editor.build_swatches();
        editor.build_item_controls();
        editor.build_crop_presets();
        editor.build_toolbar(stickers);
        editor.bind_ink();
        editor.bind_items();
        editor.bind_crop();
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
        self.crop.set(None);
        self.crop_ratio.set(None);
        self.crop_layer.queue_draw();
        if self.crop_button.is_active() {
            self.crop_button.set_active(false);
        }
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
        let scale = (self.max_edge.get() / source_width.max(source_height)).min(1.0);
        let width = (source_width * scale).round().max(1.0);
        let height = (source_height * scale).round().max(1.0);
        let paintable = gtk::WidgetPaintable::new(Some(&self.frame));
        let snapshot = gtk::Snapshot::new();
        paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
        let node = snapshot.to_node()?;
        let renderer = self.root.native()?.renderer()?;
        let rendered =
            renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height)));
        if let Some(crop) = self.crop.get()
            && let Some(cropped) = crop_texture(&rendered, crop, self.max_edge.get())
        {
            return Some(cropped);
        }
        Some(rendered)
    }

    /// Longest exported edge for `render`, in pixels.
    pub(super) fn set_max_edge(&self, edge: f32) {
        self.max_edge.set(edge.max(1.0));
    }

    /// Whether the crop tool is offered; video overlays have no spatial crop.
    pub(super) fn set_crop_available(&self, available: bool) {
        self.crop_button.set_visible(available);
        if !available && self.crop_button.is_active() {
            self.crop_button.set_active(false);
        }
    }

    /// Paints only strokes and items, without the photo underneath.
    pub(super) fn render_overlay(&self) -> Option<gdk::Texture> {
        self.picture.set_visible(false);
        let rendered = self.render();
        self.picture.set_visible(true);
        rendered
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

        let strike_weak = Rc::downgrade(self);
        self.strike.connect_toggled(move |button| {
            let Some(editor) = strike_weak.upgrade() else {
                return;
            };
            if editor.syncing.get() {
                return;
            }
            let Some(item) = editor.selected.borrow().clone() else {
                return;
            };
            let on = button.is_active();
            {
                let mut text = item.text.borrow_mut();
                let Some(style) = text.as_mut() else { return };
                style.strike = on;
            }
            editor.apply_text_style(&item);
            editor.place(&item);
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
        self.item_controls.append(&self.strike);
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
            let on = button.is_active() && !editor.crop_button.is_active();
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

        let crop_weak = Rc::downgrade(self);
        self.crop_button.connect_toggled(move |button| {
            if let Some(editor) = crop_weak.upgrade() {
                editor.set_crop_mode(button.is_active());
            }
        });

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
            self.crop_button.upcast_ref(),
            text.upcast_ref(),
            emoji.upcast_ref(),
            sticker.upcast_ref(),
            left.upcast_ref(),
            right.upcast_ref(),
            undo.upcast_ref(),
        ] {
            tools.append(button);
        }
        self.root.append(&self.crop_presets);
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
        let style = TextStyle {
            large,
            foreground: (!large).then(|| color_at(self.color.get())),
            strike: false,
        };
        self.add_item(label.upcast(), Some(style));
    }

    /// Rebuilds a text label's attributes from its stored style, so the
    /// strikethrough toggle joins the scale, colour and weight it has.
    fn apply_text_style(&self, item: &Item) {
        let Some(style) = item.text.borrow().clone() else {
            return;
        };
        let Some(label) = item.widget.downcast_ref::<gtk::Label>() else {
            return;
        };
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrFloat::new_scale(if style.large {
            4.0
        } else {
            2.0
        }));
        if !style.large {
            if let Some(color) = style.foreground {
                let channel = |value: f32| (value * 65535.0) as u16;
                attributes.insert(pango::AttrColor::new_foreground(
                    channel(color.red()),
                    channel(color.green()),
                    channel(color.blue()),
                ));
            }
            attributes.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
        }
        if style.strike {
            attributes.insert(pango::AttrInt::new_strikethrough(true));
        }
        label.set_attributes(Some(&attributes));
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
            editor.add_item(picture.upcast(), None);
        });
    }

    fn add_item(self: &Rc<Self>, widget: gtk::Widget, text: Option<TextStyle>) {
        widget.add_css_class("zaptide-item");
        self.stickers.put(&widget, 0.0, 0.0);
        let (width, height) = Self::natural_size(&widget);
        let item = Rc::new(Item {
            x: Cell::new(((f64::from(self.frame.width()) - width) / 2.0).max(8.0)),
            y: Cell::new(((f64::from(self.frame.height()) - height) / 2.0).max(8.0)),
            widget,
            degrees: Cell::new(0.0),
            scale: Cell::new(1.0),
            text: RefCell::new(text),
        });
        self.apply_text_style(&item);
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
            let style = item.text.borrow();
            self.strike
                .set_visible(style.as_ref().is_some_and(|style| !style.large));
            if let Some(style) = style.as_ref() {
                self.strike.set_active(style.strike);
            }
            self.syncing.set(false);
        } else {
            self.strike.set_visible(false);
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

    /// Fits the crop rectangle to a width-to-height ratio, keeping its
    /// centre (or the whole photo's, when there is no rectangle yet).
    fn apply_crop_ratio(&self, ratio: f64) {
        let (frame_w, frame_h) = Self::size_of(&self.crop_layer);
        let rect = self.crop.get().unwrap_or((0.0, 0.0, 1.0, 1.0));
        let center = ((rect.0 + rect.2) / 2.0, (rect.1 + rect.3) / 2.0);
        let mut width_px = (rect.2 - rect.0) * frame_w;
        let mut height_px = width_px / ratio;
        if height_px > frame_h {
            height_px = frame_h;
            width_px = height_px * ratio;
        }
        if width_px > frame_w {
            width_px = frame_w;
            height_px = width_px / ratio;
        }
        let (width_frac, height_frac) = (width_px / frame_w, height_px / frame_h);
        let x0 = (center.0 - width_frac / 2.0).clamp(0.0, 1.0 - width_frac);
        let y0 = (center.1 - height_frac / 2.0).clamp(0.0, 1.0 - height_frac);
        self.crop
            .set(Some((x0, y0, x0 + width_frac, y0 + height_frac)));
        self.crop_layer.queue_draw();
    }

    /// Turns the crop tool on or off; other tools stand down while it runs.
    fn set_crop_mode(&self, on: bool) {
        self.crop_layer.set_can_target(on);
        self.ink.set_can_target(false);
        self.stickers.set_can_target(!on);
        self.colors.set_visible(false);
        self.crop_presets.set_visible(on);
        if on {
            self.select(None);
        }
        self.crop_layer.queue_draw();
    }

    /// Builds the aspect-ratio choices shown while cropping.
    fn build_crop_presets(self: &Rc<Self>) {
        let choices: [(String, Option<f64>); 6] = [
            (gettext("Free"), None),
            ("1:1".to_owned(), Some(1.0)),
            ("4:3".to_owned(), Some(4.0 / 3.0)),
            ("3:4".to_owned(), Some(3.0 / 4.0)),
            ("16:9".to_owned(), Some(16.0 / 9.0)),
            ("9:16".to_owned(), Some(9.0 / 16.0)),
        ];
        let mut first: Option<gtk::ToggleButton> = None;
        for (label, ratio) in choices {
            let button = gtk::ToggleButton::builder()
                .label(label.as_str())
                .css_classes(["flat"])
                .build();
            button.update_property(&[gtk::accessible::Property::Label(&label)]);
            match &first {
                Some(group) => button.set_group(Some(group)),
                None => {
                    button.set_active(true);
                    first = Some(button.clone());
                }
            }
            let weak = Rc::downgrade(self);
            button.connect_toggled(move |button| {
                if !button.is_active() {
                    return;
                }
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                editor.crop_ratio.set(ratio);
                if let Some(ratio) = ratio {
                    editor.apply_crop_ratio(ratio);
                }
            });
            self.crop_presets.append(&button);
        }
    }

    /// Draws and drags the crop rectangle over the photo.
    fn bind_crop(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.crop_layer
            .set_draw_func(move |_, cairo, width, height| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                let Some((x0, y0, x1, y1)) = editor.crop.get() else {
                    return;
                };
                let (w, h) = (f64::from(width), f64::from(height));
                let (rx0, ry0, rx1, ry1) = (x0 * w, y0 * h, x1 * w, y1 * h);
                cairo.set_source_rgba(0.0, 0.0, 0.0, 0.45);
                let _ = cairo.rectangle(0.0, 0.0, w, ry0);
                let _ = cairo.rectangle(0.0, ry1, w, h - ry1);
                let _ = cairo.rectangle(0.0, ry0, rx0, ry1 - ry0);
                let _ = cairo.rectangle(rx1, ry0, w - rx1, ry1 - ry0);
                let _ = cairo.fill();
                cairo.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                cairo.set_line_width(2.0);
                let _ = cairo.rectangle(rx0, ry0, rx1 - rx0, ry1 - ry0);
                let _ = cairo.stroke();
                for (hx, hy) in [(rx0, ry0), (rx1, ry0), (rx0, ry1), (rx1, ry1)] {
                    let _ = cairo.rectangle(hx - 5.0, hy - 5.0, 10.0, 10.0);
                    let _ = cairo.fill();
                    cairo.set_source_rgba(0.0, 0.0, 0.0, 0.7);
                    let _ = cairo.stroke();
                    cairo.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                }
            });

        let grabbed: Rc<RefCell<Option<CropDrag>>> = Rc::default();
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin({
            let (weak, grabbed) = (Rc::downgrade(self), Rc::clone(&grabbed));
            move |_, x, y| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                let (w, h) = Self::size_of(&editor.crop_layer);
                let point = ((x / w).clamp(0.0, 1.0), (y / h).clamp(0.0, 1.0));
                let inside = editor.crop.get().is_some_and(|rect| {
                    point.0 >= rect.0 - 0.02
                        && point.0 <= rect.2 + 0.02
                        && point.1 >= rect.1 - 0.02
                        && point.1 <= rect.3 + 0.02
                });
                *grabbed.borrow_mut() = Some(if inside {
                    CropDrag::Move {
                        rect: editor.crop.get().expect("inside implies a rect"),
                    }
                } else {
                    editor.crop.set(Some((point.0, point.1, point.0, point.1)));
                    CropDrag::New { anchor: point }
                });
                editor.crop_layer.queue_draw();
            }
        });
        drag.connect_drag_update({
            let (weak, grabbed) = (Rc::downgrade(self), Rc::clone(&grabbed));
            move |_, dx, dy| {
                let Some(editor) = weak.upgrade() else {
                    return;
                };
                let (w, h) = Self::size_of(&editor.crop_layer);
                let rect = match *grabbed.borrow() {
                    Some(CropDrag::New { anchor }) => {
                        let current = (
                            (anchor.0 + dx / w).clamp(0.0, 1.0),
                            (anchor.1 + dy / h).clamp(0.0, 1.0),
                        );
                        let mut rect = (
                            anchor.0.min(current.0),
                            anchor.1.min(current.1),
                            anchor.0.max(current.0),
                            anchor.1.max(current.1),
                        );
                        if let Some(ratio) = editor.crop_ratio.get() {
                            let center = ((rect.0 + rect.2) / 2.0, (rect.1 + rect.3) / 2.0);
                            let mut width_px = (rect.2 - rect.0) * w;
                            let mut height_px = width_px / ratio;
                            if height_px > h {
                                height_px = h;
                                width_px = height_px * ratio;
                            }
                            if width_px > w {
                                width_px = w;
                                height_px = width_px / ratio;
                            }
                            let (wf, hf) = (width_px / w, height_px / h);
                            let x0 = (center.0 - wf / 2.0).clamp(0.0, 1.0 - wf);
                            let y0 = (center.1 - hf / 2.0).clamp(0.0, 1.0 - hf);
                            rect = (x0, y0, x0 + wf, y0 + hf);
                        }
                        rect
                    }
                    Some(CropDrag::Move { rect }) => {
                        // The drag delta is measured from the gesture start,
                        // so it applies directly to the rectangle origin.
                        let (width_frac, height_frac) = (rect.2 - rect.0, rect.3 - rect.1);
                        let x0 = (rect.0 + dx / w).clamp(0.0, 1.0 - width_frac);
                        let y0 = (rect.1 + dy / h).clamp(0.0, 1.0 - height_frac);
                        (x0, y0, x0 + width_frac, y0 + height_frac)
                    }
                    None => return,
                };
                editor.crop.set(Some(rect));
                editor.crop_layer.queue_draw();
            }
        });
        drag.connect_drag_end({
            let (weak, grabbed) = (Rc::downgrade(self), Rc::clone(&grabbed));
            move |_, _, _| {
                grabbed.borrow_mut().take();
                if let Some(editor) = weak.upgrade() {
                    if let Some(rect) = editor.crop.get()
                        && (rect.2 - rect.0 < 0.02 || rect.3 - rect.1 < 0.02)
                    {
                        editor.crop.set(None);
                    }
                    editor.crop_layer.queue_draw();
                }
            }
        });
        self.crop_layer.add_controller(drag);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_pixels_clamps_to_the_image() {
        assert_eq!(
            crop_pixels(200, 100, (0.25, 0.0, 0.75, 1.0)),
            (50, 0, 100, 100)
        );
        assert_eq!(
            crop_pixels(200, 100, (-1.0, -1.0, 2.0, 2.0)),
            (0, 0, 200, 100)
        );
        assert_eq!(
            crop_pixels(200, 100, (0.9, 0.9, 0.95, 0.95)),
            (180, 90, 10, 5)
        );
    }

    #[test]
    #[ignore = "needs a display"]
    fn render_applies_the_crop_rectangle() {
        let _ = adw::init();
        let editor = PhotoEditor::new(Vec::new());
        editor.load(texture_of(200, 100, vec![255, 0, 0, 255].repeat(200 * 100)));
        editor.crop.set(Some((0.25, 0.0, 0.75, 1.0)));
        let window = gtk::Window::builder()
            .child(editor.widget())
            .default_width(400)
            .default_height(300)
            .build();
        window.present();
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while editor.frame.width() == 0 && std::time::Instant::now() < deadline {
            context.iteration(false);
        }
        let rendered = editor.render().expect("rendered texture");
        assert_eq!((rendered.width(), rendered.height()), (100, 100));
        window.destroy();
    }
}
