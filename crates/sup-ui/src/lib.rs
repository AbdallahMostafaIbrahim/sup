use slint::{
    ComponentHandle, Image, Model, ModelRc, ModelTracker, SharedString, Timer, TimerMode, VecModel,
};
use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc, time::Duration};
use sup_core::{Chat, demo, search_key};

slint::include_modules!();

#[cfg(test)]
mod tests;

type Thread = Rc<RefCell<Chat>>;
type Photos = Rc<RefCell<HashMap<String, Image>>>;

fn photo(photos: &Photos, key: &str) -> Image {
    if let Some(image) = photos.borrow().get(key) {
        return image.clone();
    }
    macro_rules! asset {
        ($name:literal) => {
            include_bytes!(concat!("../../../assets/demo/", $name, ".jpg")).as_slice()
        };
    }
    let bytes = match key {
        "nadia" => asset!("nadia"),
        "lina" => asset!("lina"),
        "youssef" => asset!("youssef"),
        "sara" => asset!("sara"),
        "omar" => asset!("omar"),
        "city" => asset!("city"),
        "hills" => asset!("hills"),
        "sea" => asset!("sea"),
        "dune" => asset!("dune"),
        _ => return Image::default(),
    };
    let image = Image::load_from_data(bytes, Some("jpg")).expect("bundled demo image");
    photos.borrow_mut().insert(key.into(), image.clone());
    image
}

struct History {
    chat: Thread,
    photos: Photos,
    matches: Option<Vec<usize>>,
}

impl Model for History {
    type Data = Row;
    fn row_count(&self) -> usize {
        self.matches
            .as_ref()
            .map_or_else(|| self.chat.borrow().messages.len(), Vec::len)
    }
    fn row_data(&self, index: usize) -> Option<Row> {
        let id = match &self.matches {
            Some(ids) => *ids.get(index)?,
            None => index,
        };
        let chat = self.chat.borrow();
        let m = chat.messages.get(id)?;
        Some(Row {
            id: id as i32,
            body: m.text.as_str().into(),
            mine: m.mine,
            time: if m.edited {
                format!("Edited  {}", m.time).into()
            } else {
                m.time.as_str().into()
            },
            quote: m.quote.as_deref().unwrap_or_default().into(),
            liked: m.liked,
            selected: chat.selected.contains(&id),
            picture: m
                .photo
                .as_deref()
                .map(|key| photo(&self.photos, key))
                .unwrap_or_default(),
            has_photo: m.photo.is_some(),
        })
    }
    fn model_tracker(&self) -> &dyn ModelTracker {
        &()
    }
}

struct Inbox {
    chats: Vec<Thread>,
    order: Vec<usize>,
    current: usize,
    photos: Photos,
    toast: Timer,
}

fn list<T: 'static + Clone>(v: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(v)).into()
}

impl Inbox {
    fn new(stress: bool) -> Self {
        let mut chats = demo::chats();
        if stress {
            let earlier = (0..100_000 - chats[0].messages.len()).map(demo::history_row);
            chats[0].messages.splice(..0, earlier);
        }
        Self {
            order: (0..chats.len()).collect(),
            chats: chats
                .into_iter()
                .map(|c| Rc::new(RefCell::new(c)))
                .collect(),
            current: 0,
            photos: Default::default(),
            toast: Timer::default(),
        }
    }
    fn entry(&self, id: usize) -> Entry {
        let chat = self.chats[id].borrow();
        let last = chat.messages.last().unwrap();
        Entry {
            id: id as i32,
            name: chat.name.into(),
            preview: last.preview().into(),
            photo: photo(&self.photos, chat.avatar),
            time: last.time.as_str().into(),
            unread: chat.unread as i32,
        }
    }
    fn render(&self, app: &App) {
        let key = search_key(&app.get_filter_query());
        let entries = self
            .order
            .iter()
            .copied()
            .filter(|&i| {
                self.chats[i]
                    .borrow()
                    .matches(app.get_filter() as usize, &key)
            })
            .map(|i| self.entry(i))
            .collect();
        app.set_chats(list(entries));
        app.set_person(self.entry(self.current));
        let thread = &self.chats[self.current];
        let chat = thread.borrow();
        app.set_members(list(
            chat.members
                .iter()
                .map(|name| SharedString::from(*name))
                .collect(),
        ));
        app.set_detail(if chat.members.is_empty() {
            format!("{} messages", chat.messages.len()).into()
        } else {
            format!("{} members", chat.members.len()).into()
        });
        let query = search_key(&app.get_query());
        let matches = (!query.is_empty()).then(|| {
            chat.messages
                .iter()
                .enumerate()
                .filter(|(_, m)| search_key(&m.text).contains(&query))
                .map(|(i, _)| i)
                .collect()
        });
        app.set_messages(ModelRc::new(History {
            chat: thread.clone(),
            photos: self.photos.clone(),
            matches,
        }));
        app.set_selected(chat.selected.len() as i32);
        app.set_copy_count(
            chat.selected
                .iter()
                .filter(|&&id| !chat.messages[id].text.is_empty())
                .count() as i32,
        );
        app.set_save_count(
            chat.selected
                .iter()
                .filter(|&&id| chat.messages[id].photo.is_some())
                .count() as i32,
        );
        app.set_attached(chat.photo.is_some());
        app.set_attachment(
            chat.photo
                .as_deref()
                .map(|k| photo(&self.photos, k))
                .unwrap_or_default(),
        );
        app.set_context(if chat.editing.is_some() {
            "Editing message".into()
        } else if let Some(id) = chat.reply {
            format!(
                "Reply to {}  ·  {}",
                if chat.messages[id].mine {
                    "you"
                } else {
                    chat.name
                },
                chat.messages[id].preview()
            )
            .into()
        } else if chat.photo.is_some() {
            "Photo attached".into()
        } else {
            SharedString::default()
        });
    }
    fn notify(&self, app: &App, text: &str) {
        app.set_notice(text.into());
        let weak = app.as_weak();
        self.toast
            .start(TimerMode::SingleShot, Duration::from_secs(2), move || {
                if let Some(window) = weak.upgrade() {
                    window.set_notice("".into());
                }
            });
    }
    fn open(&mut self, app: &App, id: usize) {
        let mut old = self.chats[self.current].borrow_mut();
        if old.editing.take().is_none() {
            old.draft = app.get_draft().to_string();
        }
        old.selected.clear();
        old.anchor = None;
        drop(old);
        self.current = id;
        self.chats[id].borrow_mut().unread = 0;
        app.set_draft(self.chats[id].borrow().draft.as_str().into());
        app.set_query("".into());
        app.set_is_search(false);
        self.render(app);
        app.invoke_type_here();
        scroll_bottom(app);
    }
    fn send(&mut self, app: &App) {
        let mut chat = self.chats[self.current].borrow_mut();
        if !chat.selected.is_empty() || !app.get_modal().is_empty() {
            return;
        }
        let editing = chat.editing.is_some();
        let time = chrono::Local::now().format("%H:%M").to_string();
        if !chat.submit(&app.get_draft(), &time) {
            return;
        }
        app.set_draft(chat.draft.as_str().into());
        drop(chat);
        if !editing {
            self.order.retain(|&id| id != self.current);
            self.order.insert(0, self.current);
            app.set_query("".into());
            app.set_is_search(false);
        }
        self.render(app);
        app.invoke_type_here();
        if !editing {
            scroll_bottom(app);
        }
    }
    fn act(&self, app: &App, action: &str, id: usize) {
        app.set_modal("".into());
        let mut chat = self.chats[self.current].borrow_mut();
        match action {
            "open" => {
                if let Some(key) = &chat.messages[id].photo {
                    app.set_preview(photo(&self.photos, key));
                    app.set_modal("photo".into());
                    return;
                }
            }
            "like" => chat.messages[id].liked = !chat.messages[id].liked,
            "select" | "range" => chat.select(id, action == "range"),
            "save" | "save-selection" => {
                let ids = if action == "save" {
                    vec![id]
                } else {
                    chat.selected.iter().copied().collect()
                };
                let pictures: Vec<_> = ids
                    .into_iter()
                    .filter_map(|i| {
                        chat.messages[i]
                            .photo
                            .as_deref()
                            .map(|key| (i + 1, photo(&self.photos, key)))
                    })
                    .collect();
                drop(chat);
                let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                    return;
                };
                let mut failed = vec![];
                for (number, image) in &pictures {
                    if save_photo(&folder, *number, image).is_err() {
                        failed.push(number.to_string());
                    }
                }
                self.notify(
                    app,
                    &if failed.is_empty() {
                        format!("Saved {} PNG files", pictures.len())
                    } else {
                        format!("Could not save photos {}", failed.join(", "))
                    },
                );
                return;
            }
            "clear" => {
                chat.selected.clear();
                chat.anchor = None;
            }
            "copy" | "copy-selection" => {
                let text = if action == "copy" {
                    chat.messages[id].text.clone()
                } else {
                    chat.selected
                        .iter()
                        .map(|&i| chat.messages[i].text.as_str())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let result = if text.is_empty() {
                    "No text selected"
                } else if arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(text))
                    .is_ok()
                {
                    "Text copied"
                } else {
                    "Clipboard unavailable"
                };
                self.notify(app, result);
                return;
            }
            "edit" if chat.messages[id].mine => {
                if chat.editing.is_none() {
                    chat.draft = app.get_draft().to_string();
                }
                chat.editing = Some(id);
                app.set_draft(chat.messages[id].text.as_str().into());
                chat.selected.clear();
                chat.anchor = None;
            }
            "reply" | "cancel" => {
                if chat.editing.take().is_some() {
                    app.set_draft(chat.draft.as_str().into());
                } else if action == "cancel" {
                    if let Some(key) = chat.photo.take() {
                        self.photos.borrow_mut().remove(&key);
                    }
                    chat.reply = None;
                }
                if action == "reply" {
                    chat.reply = Some(id);
                    chat.selected.clear();
                    chat.anchor = None;
                }
            }
            "attach" => {
                if chat.editing.is_some() {
                    self.notify(app, "Finish editing first");
                    return;
                }
                drop(chat);
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("Images", &["jpg", "jpeg", "png"])
                    .pick_file()
                else {
                    return;
                };
                let Ok(img) = Image::load_from_path(Path::new(&path)) else {
                    self.notify(app, "Could not open this image");
                    return;
                };
                chat = self.chats[self.current].borrow_mut();
                if let Some(old) = chat.photo.take() {
                    self.photos.borrow_mut().remove(&old);
                }
                let key = format!("attachment-{}-{}", self.current, chat.messages.len());
                self.photos.borrow_mut().insert(key.clone(), img);
                chat.photo = Some(key);
            }
            _ => return,
        }
        drop(chat);
        self.render(app);
        app.invoke_type_here();
    }
}

fn save_photo(
    folder: &Path,
    number: usize,
    image: &Image,
) -> Result<(), Box<dyn std::error::Error>> {
    let pixels = image.to_rgba8().ok_or("Cannot decode image")?;
    let mut data = vec![];
    {
        let mut encoder = png::Encoder::new(&mut data, pixels.width(), pixels.height());
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(pixels.as_bytes())?;
        writer.finish()?;
    }
    save_unique(folder, number, &data)?;
    Ok(())
}

fn save_unique(folder: &Path, number: usize, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write};
    for copy in 0..1000 {
        let name = if copy == 0 {
            format!("Sup-{number}.png")
        } else {
            format!("Sup-{number}-{copy}.png")
        };
        let path = folder.join(name);
        match std::fs::File::create_new(&path) {
            Ok(mut file) => return file.write_all(bytes),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

fn scroll_bottom(app: &App) {
    let weak = app.as_weak();
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(app) = weak.upgrade() {
            app.invoke_bottom();
        }
    });
}

fn bind(app: &App, stress: bool) {
    let state = Rc::new(RefCell::new(Inbox::new(stress)));
    state.borrow().render(app);
    let weak = app.as_weak();
    let data = state.clone();
    app.on_refresh(move || data.borrow().render(&weak.unwrap()));
    let weak = app.as_weak();
    let data = state.clone();
    app.on_open_chat(move |id| data.borrow_mut().open(&weak.unwrap(), id as usize));
    let weak = app.as_weak();
    let data = state.clone();
    app.on_send(move || data.borrow_mut().send(&weak.unwrap()));
    let weak = app.as_weak();
    app.on_action(move |a, id| state.borrow().act(&weak.unwrap(), &a, id as usize));
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let start = std::time::Instant::now();
    let app = App::new()?;
    bind(&app, std::env::args().any(|s| s == "--stress"));
    app.show()?;
    scroll_bottom(&app);
    if let Some(file) = std::env::var_os("SUP_SNAPSHOT") {
        let weak = app.as_weak();
        Timer::single_shot(Duration::from_millis(750), move || {
            let img = weak.unwrap().window().take_snapshot().unwrap();
            let mut out = png::Encoder::new(
                std::fs::File::create(&file).unwrap(),
                img.width(),
                img.height(),
            );
            out.set_color(png::ColorType::Rgba);
            out.write_header()
                .unwrap()
                .write_image_data(img.as_bytes())
                .unwrap();
            slint::quit_event_loop().unwrap();
        });
    }
    eprintln!("Window shown in {:?}", start.elapsed());
    slint::run_event_loop()?;
    Ok(())
}
