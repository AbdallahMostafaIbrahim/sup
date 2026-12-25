//! Bundled demo photos and icons. Decoded images are cached by key.

use slint::Image;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Clone, Default)]
pub struct Photos(Rc<RefCell<HashMap<String, Image>>>);

impl Photos {
    /// The picture for `key`. Privacy mode veils it.
    pub fn get(&self, key: &str) -> Image {
        crate::privacy::picture(key, || self.load(key))
    }

    fn load(&self, key: &str) -> Image {
        if let Some(image) = self.0.borrow().get(key) {
            return image.clone();
        }
        macro_rules! jpg {
            ($name:literal) => {
                (
                    include_bytes!(concat!("../../../assets/demo/", $name, ".jpg")).as_slice(),
                    "jpg",
                )
            };
        }
        let (bytes, format) = match key {
            "nadia" => jpg!("nadia"),
            "lina" => jpg!("lina"),
            "youssef" => jpg!("youssef"),
            "sara" => jpg!("sara"),
            "omar" => jpg!("omar"),
            "city" => jpg!("city"),
            "hills" => jpg!("hills"),
            "sea" => jpg!("sea"),
            "dune" => jpg!("dune"),
            "sticker" => (
                include_bytes!("../../../assets/demo/sticker.svg").as_slice(),
                "svg",
            ),
            _ => return Image::default(),
        };
        let image = if format == "svg" {
            Image::load_from_svg_data(bytes).expect("bundled sticker")
        } else {
            Image::load_from_data(bytes, Some(format)).expect("bundled demo image")
        };
        self.0.borrow_mut().insert(key.into(), image.clone());
        image
    }

    pub fn insert(&self, key: String, image: Image) {
        self.0.borrow_mut().insert(key, image);
    }

    pub fn remove(&self, key: &str) {
        self.0.borrow_mut().remove(key);
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.borrow().contains_key(key) || !self.get(key).size().is_empty()
    }
}

/// Whether `name` has its own icon. Unknown names draw an x.
#[cfg(test)]
pub fn has_icon(name: &str) -> bool {
    icon_bytes(name).is_some()
}

pub fn icon(name: &str) -> Image {
    thread_local! {
        static ICONS: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
    }
    if let Some(found) = ICONS.with(|c| c.borrow().get(name).cloned()) {
        return found;
    }
    let image = load_icon(name);
    ICONS.with(|c| c.borrow_mut().insert(name.to_owned(), image.clone()));
    image
}

fn load_icon(name: &str) -> Image {
    let x: &[u8] = include_bytes!("../../../assets/icons/x.svg");
    Image::load_from_svg_data(icon_bytes(name).unwrap_or(x)).unwrap_or_default()
}

fn icon_bytes(name: &str) -> Option<&'static [u8]> {
    macro_rules! svg {
        ($name:literal) => {
            include_bytes!(concat!("../../../assets/icons/", $name, ".svg")).as_slice()
        };
    }
    Some(match name {
        "reply" => svg!("reply"),
        "copy" => svg!("copy"),
        "check" => svg!("check"),
        "pencil" => svg!("pencil"),
        "download" => svg!("download"),
        "floppy-disk" => svg!("floppy-disk"),
        "forward" => svg!("forward"),
        "smile-plus" => svg!("smile-plus"),
        "search" => svg!("search"),
        "star" => svg!("star"),
        "sticker" => svg!("sticker"),
        "pin" => svg!("pin"),
        "bell" => svg!("bell"),
        "bell-off" => svg!("bell-off"),
        "bell-ring" => svg!("bell-ring"),
        "archive" => svg!("archive"),
        "trash" => svg!("trash-2"),
        "mail" => svg!("mail"),
        "play" => svg!("play"),
        "external-link" => svg!("external-link"),
        "paperclip" => svg!("paperclip"),
        "smartphone" => svg!("smartphone"),
        "calendar" => svg!("calendar"),
        "shopping-bag" => svg!("shopping-bag"),
        "list" => svg!("list"),
        "users" => svg!("users"),
        "message-circle" => svg!("message-circle"),
        "video" => svg!("video"),
        "phone" => svg!("phone"),
        "phone-missed" => svg!("phone-missed"),
        "phone-incoming" => svg!("phone-incoming"),
        "phone-outgoing" => svg!("phone-outgoing"),
        "lock" => svg!("lock"),
        "timer" => svg!("timer"),
        "info" => svg!("info"),
        "map-pin" => svg!("map-pin"),
        "chart-bar" => svg!("chart-bar"),
        "plus" => svg!("plus"),
        "copy-simple" => svg!("copy-simple"),
        "type" => svg!("type"),
        "undo" => svg!("undo"),
        "redo" => svg!("redo"),
        "link" => svg!("link"),
        "file" => svg!("file"),
        "file-text" => svg!("file-text"),
        "file-zip" => svg!("file-zip"),
        "funnel" => svg!("funnel"),
        "selection-inverse" => svg!("selection-inverse"),
        "image" => svg!("image"),
        "user" => svg!("user"),
        "microphone" => svg!("microphone"),
        "x" => svg!("x"),
        "heart" => svg!("heart"),
        "heart-off" => svg!("heart-off"),
        "folder" => svg!("folder"),
        "folder-plus" => svg!("folder-plus"),
        "chevron-left" => svg!("chevron-left"),
        "chevron-right" => svg!("chevron-right"),
        "tab-new" => svg!("tab-new"),
        "columns" => svg!("columns"),
        "app-window" => svg!("app-window"),
        "pin-off" => svg!("pin-off"),
        "unarchive" => svg!("unarchive"),
        "check-check" => svg!("check-check"),
        "clock-countdown" => svg!("clock-countdown"),
        "calendar-x" => svg!("calendar-x"),
        "cloud-download" => svg!("cloud-download"),
        "send" => svg!("send-horizontal"),
        "x-circle" => svg!("x-circle"),
        "eraser" => svg!("eraser"),
        "star-half" => svg!("star-half"),
        "check-circle" => svg!("check-circle"),
        "selection-off" => svg!("selection-off"),
        "palette" => svg!("palette"),
        "settings" => svg!("settings"),
        "eye-off" => svg!("eye-off"),
        "keyboard" => svg!("keyboard"),
        "arrow-clockwise" => svg!("arrow-clockwise"),
        "panel-right" => svg!("panel-right"),
        "zoom-in" => svg!("zoom-in"),
        "zoom-out" => svg!("zoom-out"),
        "text-aa" => svg!("text-aa"),
        "sun" => svg!("sun"),
        "chats" => svg!("chats"),
        "square" => svg!("square"),
        "sidebar" => svg!("sidebar"),
        "maximize" => svg!("maximize"),
        "smile" => svg!("smile"),
        "storage" => svg!("storage"),
        "pulse" => svg!("pulse"),
        "sparkle" => svg!("sparkle"),
        _ => return None,
    })
}

/// A bundled demo photo's JPEG bytes, for editor screenshots.
pub fn demo_jpg(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "city" => include_bytes!("../../../assets/demo/city.jpg").as_slice(),
        "dune" => include_bytes!("../../../assets/demo/dune.jpg").as_slice(),
        "hills" => include_bytes!("../../../assets/demo/hills.jpg").as_slice(),
        _ => return None,
    })
}
