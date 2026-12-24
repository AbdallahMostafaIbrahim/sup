//! Windows toast notifications through WinRT `Windows.UI.Notifications`.
//!
//! An unpackaged app needs an AppUserModelID that Windows knows. Sup
//! registers one under `HKCU\Software\Classes\AppUserModelId`, with a
//! display name and icon, the way the Windows App SDK does for unpackaged
//! apps. Clicks arrive through the toast's `Activated` event while Sup runs.
//! Sup registers no COM activator, so a toast clicked after Sup quit only
//! opens Action Center.
//!
//! All WinRT work runs on one background thread.

/// One toast. A toast with the same `tag` replaces the earlier one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toast {
    pub tag: String,
    pub title: String,
    pub lines: Vec<String>,
    /// Passed back when the body is clicked.
    pub launch: String,
    /// Arguments for a reply box with a send button.
    pub reply: Option<String>,
    /// Buttons as (label, arguments).
    pub buttons: Vec<(String, String)>,
    /// Show without a sound.
    pub silent: bool,
}

/// A click on a toast or one of its buttons.
#[derive(Clone, Debug, PartialEq)]
pub struct Activation {
    pub arguments: String,
    /// Text typed into the reply box.
    pub reply: Option<String>,
}

pub use imp::Notifier;

/// Escape text for an XML attribute or element.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 forbids most control characters.
            c if (c as u32) < 0x20 && !matches!(c, '\n' | '\t') => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The toast XML for `toast`.
pub fn xml(toast: &Toast) -> String {
    let mut x = format!(
        "<toast launch=\"{}\" activationType=\"foreground\"><visual><binding template=\"ToastGeneric\"><text hint-maxLines=\"1\">{}</text>",
        escape(&toast.launch),
        escape(&toast.title)
    );
    for line in &toast.lines {
        x.push_str(&format!("<text>{}</text>", escape(line)));
    }
    x.push_str("</binding></visual>");
    if toast.reply.is_some() || !toast.buttons.is_empty() {
        x.push_str("<actions>");
        if let Some(args) = &toast.reply {
            x.push_str(&format!(
                "<input id=\"reply\" type=\"text\" placeHolderContent=\"Reply\"/><action content=\"Send\" arguments=\"{}\" hint-inputId=\"reply\" activationType=\"foreground\"/>",
                escape(args)
            ));
        }
        for (label, args) in &toast.buttons {
            x.push_str(&format!(
                "<action content=\"{}\" arguments=\"{}\" activationType=\"foreground\"/>",
                escape(label),
                escape(args)
            ));
        }
        x.push_str("</actions>");
    }
    if toast.silent {
        x.push_str("<audio silent=\"true\"/></toast>");
    } else {
        x.push_str("<audio src=\"ms-winsoundevent:Notification.IM\"/></toast>");
    }
    x
}

#[allow(dead_code)]
enum Command {
    Show(Toast),
    Remove(String),
    Clear,
}

#[cfg(windows)]
mod imp {
    use super::{Activation, Command, Toast, xml};
    use std::{collections::HashMap, io, sync::Arc, sync::mpsc};
    use windows::{
        Data::Xml::Dom::XmlDocument,
        Foundation::{IPropertyValue, TypedEventHandler},
        UI::Notifications::{
            ToastActivatedEventArgs, ToastNotification, ToastNotificationManager, ToastNotifier,
        },
        Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
        core::{HSTRING, IInspectable, Interface},
    };

    const GROUP: &str = "sup";

    pub struct Notifier {
        tx: mpsc::Sender<Command>,
    }

    impl Notifier {
        /// Register `app_id` with Windows and start the toast thread.
        /// `icon_png` is written next to Sup's data for the toast header.
        pub fn start(
            app_id: &str,
            display_name: &str,
            icon_png: &[u8],
            on_activate: impl Fn(Activation) + Send + Sync + 'static,
        ) -> io::Result<Self> {
            let icon = crate::data_dir().join("sup-icon.png");
            if !icon_png.is_empty() {
                std::fs::create_dir_all(crate::data_dir())?;
                std::fs::write(&icon, icon_png)?;
            }
            crate::startup::register_app_id(app_id, display_name, &icon)?;
            let on_activate: Arc<dyn Fn(Activation) + Send + Sync> = Arc::new(on_activate);
            let (tx, rx) = mpsc::channel();
            let id = HSTRING::from(app_id);
            std::thread::Builder::new()
                .name("sup-toasts".into())
                .spawn(move || run(id, rx, on_activate))?;
            Ok(Self { tx })
        }

        pub fn show(&self, toast: Toast) {
            let _ = self.tx.send(Command::Show(toast));
        }

        pub fn remove(&self, tag: &str) {
            let _ = self.tx.send(Command::Remove(tag.into()));
        }

        /// Remove every toast Sup shows.
        pub fn clear(&self) {
            let _ = self.tx.send(Command::Clear);
        }
    }

    fn run(
        id: HSTRING,
        rx: mpsc::Receiver<Command>,
        on_activate: Arc<dyn Fn(Activation) + Send + Sync>,
    ) {
        // SAFETY: initializes WinRT for this thread only.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let Ok(notifier) = ToastNotificationManager::CreateToastNotifierWithId(&id) else {
            return;
        };
        // Toasts stay referenced so their Activated handlers live.
        let mut live: HashMap<String, ToastNotification> = HashMap::new();
        while let Ok(command) = rx.recv() {
            match command {
                Command::Show(toast) => {
                    if let Ok(t) = show(&notifier, &toast, on_activate.clone()) {
                        live.insert(toast.tag, t);
                    }
                }
                Command::Remove(tag) => {
                    live.remove(&tag);
                    if let Ok(history) = ToastNotificationManager::History() {
                        let _ = history.RemoveGroupedTagWithId(
                            &HSTRING::from(tag),
                            &HSTRING::from(GROUP),
                            &id,
                        );
                    }
                }
                Command::Clear => {
                    live.clear();
                    if let Ok(history) = ToastNotificationManager::History() {
                        let _ = history.ClearWithId(&id);
                    }
                }
            }
        }
    }

    fn show(
        notifier: &ToastNotifier,
        toast: &Toast,
        on_activate: Arc<dyn Fn(Activation) + Send + Sync>,
    ) -> windows::core::Result<ToastNotification> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml(toast)))?;
        let t = ToastNotification::CreateToastNotification(&doc)?;
        t.SetTag(&HSTRING::from(toast.tag.as_str()))?;
        t.SetGroup(&HSTRING::from(GROUP))?;
        t.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, args| {
                let Some(args) = args.as_ref() else {
                    return Ok(());
                };
                let args: ToastActivatedEventArgs = args.cast()?;
                let arguments = args.Arguments()?.to_string();
                let reply = args
                    .UserInput()
                    .and_then(|input| input.Lookup(&HSTRING::from("reply")))
                    .and_then(|value| value.cast::<IPropertyValue>()?.GetString())
                    .map(|s| s.to_string())
                    .ok()
                    .filter(|s| !s.trim().is_empty());
                on_activate(Activation { arguments, reply });
                Ok(())
            },
        ))?;
        notifier.Show(&t)?;
        Ok(t)
    }
}

#[cfg(target_os = "macos")]
use crate::mac::toast as imp;

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::{Activation, Toast};
    use std::io;

    pub struct Notifier;

    impl Notifier {
        pub fn start(
            _app_id: &str,
            _display_name: &str,
            _icon_png: &[u8],
            _on_activate: impl Fn(Activation) + Send + Sync + 'static,
        ) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "notifications need Windows",
            ))
        }
        pub fn show(&self, _toast: Toast) {}
        pub fn remove(&self, _tag: &str) {}
        pub fn clear(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escapes_text_and_adds_actions() {
        let toast = Toast {
            tag: "t".into(),
            title: "Mira & Sam <group>".into(),
            lines: vec!["\"hi\" مرحبا\u{1}".into()],
            launch: "open:a@g.us".into(),
            reply: Some("reply:a@g.us".into()),
            buttons: vec![("Mark as read".into(), "read:a@g.us".into())],
            silent: false,
        };
        let x = xml(&toast);
        assert!(x.contains("Mira &amp; Sam &lt;group&gt;"));
        assert!(x.contains("&quot;hi&quot; مرحبا "));
        assert!(x.contains("hint-inputId=\"reply\""));
        assert!(x.contains("arguments=\"read:a@g.us\""));
        let plain = xml(&Toast {
            title: "Sup".into(),
            ..Default::default()
        });
        assert!(!plain.contains("<actions>"));
        assert!(plain.contains("Notification.IM"));
        let quiet = xml(&Toast {
            silent: true,
            ..Default::default()
        });
        assert!(quiet.contains("<audio silent=\"true\"/>") && !quiet.contains("Notification.IM"));
    }
}
