//! Pure mapping from whatsapp-rust types to Sup's protocol types. Nothing
//! here touches the network or disk, so every function is tested offline
//! with hand-built protobuf messages.

use std::time::Duration;
use sup_protocol::rich::{
    Call, CallOutcome, Card, ContactCard, Forward, Header, LinkPreview, Location, Notice,
    NoticeKind, Poll,
};
use sup_protocol::{
    ChatChange, Contact, Event, Extra, Incoming, ListKind, MediaInfo, MediaKind, PollKey, Rich,
};
use wacore::proto_helpers::MessageExt;
use wacore::types::events::{ConnectFailureReason, Event as WaEvent};
use whatsapp_rust::download::{DownloadParams, Downloadable, MediaType};
use whatsapp_rust::waproto::whatsapp as wa;

/// Messages per `Event::History` page.
pub(crate) const PAGE: usize = 500;

/// The addressing and metadata of one message, already reduced to strings.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Origin {
    pub id: String,
    pub chat: String,
    pub chat_name: String,
    pub sender: String,
    pub sender_name: String,
    pub from_me: bool,
    /// Milliseconds since the Unix epoch.
    pub ts: i64,
    /// Disappearing-message timer in seconds, when the chat has one.
    pub expiration: Option<u32>,
}

/// Drops the device and agent parts: `123:4@s.whatsapp.net` becomes
/// `123@s.whatsapp.net`.
pub(crate) fn bare(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, server)) => {
            let user = user.split(':').next().unwrap_or(user);
            let user = user.split('.').next().unwrap_or(user);
            format!("{user}@{server}")
        }
        None => jid.to_owned(),
    }
}

/// The user part of a JID, without device or server.
pub(crate) fn user(jid: &str) -> &str {
    let user = jid.split('@').next().unwrap_or(jid);
    let user = user.split(':').next().unwrap_or(user);
    user.split('.').next().unwrap_or(user)
}

/// Prefers the phone-number JID when WhatsApp addressed a message by its
/// anonymous LID and also sent the phone number. One contact then keeps
/// one chat, whichever form a message used.
pub(crate) fn prefer_pn(jid: &str, alt: Option<&str>) -> String {
    match alt {
        Some(alt) if jid.ends_with("@lid") && alt.ends_with("@s.whatsapp.net") => bare(alt),
        _ => bare(jid),
    }
}

/// Status updates, channels and broadcast lists are not chats in Sup.
pub(crate) fn skipped_chat(jid: &str) -> bool {
    jid == "status@broadcast" || jid.ends_with("@broadcast") || jid.ends_with("@newsletter")
}

/// A short label for content Sup cannot open yet, so a conversation keeps
/// no gaps. Captions follow the label.
pub(crate) fn placeholder(message: &wa::Message) -> Option<String> {
    let base = message.get_base_message();
    let caption = message
        .get_caption()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let label = if base.image_message.is_set() {
        "Photo"
    } else if let Some(video) = base.video_message.as_option() {
        if video.gif_playback == Some(true) {
            "GIF"
        } else {
            "Video"
        }
    } else if base.ptv_message.is_set() {
        "Video message"
    } else if let Some(audio) = base.audio_message.as_option() {
        if audio.ptt == Some(true) {
            "Voice message"
        } else {
            "Audio"
        }
    } else if let Some(doc) = base.document_message.as_option() {
        let name = caption.or(doc.file_name.as_deref().filter(|n| !n.is_empty()));
        return Some(match name {
            Some(name) => format!("Document: {name}"),
            None => "Document".into(),
        });
    } else if base.sticker_message.is_set() || base.lottie_sticker_message.is_set() {
        "Sticker"
    } else if base.location_message.is_set() {
        "Location"
    } else if base.live_location_message.is_set() {
        "Live location"
    } else if base.contact_message.is_set() {
        "Contact"
    } else if base.contacts_array_message.is_set() {
        "Contacts"
    } else if base.poll_creation_message.is_set()
        || base.poll_creation_message_v2.is_set()
        || base.poll_creation_message_v3.is_set()
        || base.poll_creation_message_v4.is_set()
        || base.poll_creation_message_v5.is_set()
        || base.poll_creation_message_v6.is_set()
    {
        "Poll"
    } else if base.event_message.is_set() {
        "Event"
    } else if base.group_invite_message.is_set() {
        "Group invite"
    } else {
        return None;
    };
    Some(match caption {
        Some(caption) => format!("{label}: {caption}"),
        None => label.into(),
    })
}

/// The version tag of Sup's download handles.
const HANDLE_V1: &str = "wa1";

/// A download handle: everything needed to fetch and decrypt the file
/// later, without the original message. Empty when the message lacks its
/// key or plaintext hash, so the file cannot be fetched. Old messages from
/// a history sync may lack the server path or the encrypted hash: the
/// handle keeps them empty and the file comes back through a re-upload
/// from the phone.
pub(crate) fn handle(tag: &str, file: &dyn Downloadable) -> String {
    let (Some(key), Some(sha)) = (file.media_key(), file.file_sha256()) else {
        return String::new();
    };
    let path = file
        .direct_path()
        .filter(|p| !p.contains('|'))
        .unwrap_or_default();
    format!(
        "{HANDLE_V1}|{tag}|{path}|{}|{}|{}|{}",
        hex(key),
        hex(sha),
        hex(file.file_enc_sha256().unwrap_or_default()),
        file.file_length().unwrap_or_default()
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

fn media_type(tag: &str) -> Option<MediaType> {
    Some(match tag {
        "image" => MediaType::Image,
        "video" => MediaType::Video,
        "audio" => MediaType::Audio,
        "document" => MediaType::Document,
        "sticker" => MediaType::Sticker,
        _ => return None,
    })
}

/// A parsed download handle.
pub(crate) struct FileRef {
    pub kind: MediaType,
    /// Empty when the message carried no server path.
    pub path: String,
    pub key: Vec<u8>,
    pub sha: Vec<u8>,
    /// Empty when the message carried no encrypted hash.
    pub enc: Vec<u8>,
    pub len: u64,
}

impl FileRef {
    /// Whether the server copy can be fetched without asking the phone.
    pub fn direct(&self) -> bool {
        !self.path.is_empty() && !self.enc.is_empty()
    }

    /// Parameters to fetch the original upload.
    pub fn params(&self) -> Result<DownloadParams, String> {
        DownloadParams::encrypted(
            self.path.as_str(),
            &self.key,
            &self.sha,
            &self.enc,
            self.len,
            self.kind,
        )
        .map_err(|_| DAMAGED.to_string())
    }

    /// Parameters to fetch the phone's re-upload at `path`.
    pub fn reupload(&self, path: String) -> Result<DownloadParams, String> {
        DownloadParams::reupload(path, &self.key, &self.sha, self.len, self.kind)
            .map_err(|_| DAMAGED.to_string())
    }

    /// The media key, for a re-upload request.
    pub fn media_key(&self) -> Option<[u8; 32]> {
        self.key.as_slice().try_into().ok()
    }
}

const DAMAGED: &str = "This file reference is damaged";

/// Reads a handle made by [`handle`].
pub(crate) fn file_ref(handle: &str) -> Result<FileRef, String> {
    let bad = || DAMAGED.to_string();
    let parts: Vec<&str> = handle.split('|').collect();
    let [HANDLE_V1, tag, path, key, sha, enc, len] = parts[..] else {
        return Err(bad());
    };
    let file = FileRef {
        kind: media_type(tag).ok_or_else(bad)?,
        path: path.to_owned(),
        key: unhex(key).ok_or_else(bad)?,
        sha: unhex(sha).ok_or_else(bad)?,
        enc: unhex(enc).ok_or_else(bad)?,
        len: len.parse().map_err(|_| bad())?,
    };
    if file.media_key().is_none() || file.sha.len() != 32 {
        return Err(bad());
    }
    Ok(file)
}

/// Download parameters for a handle whose server copy can be fetched.
#[cfg(test)]
pub(crate) fn params(handle: &str) -> Result<DownloadParams, String> {
    file_ref(handle)?.params()
}

/// The library's upload type for a Sup media kind.
pub(crate) fn upload_type(kind: MediaKind) -> MediaType {
    match kind {
        MediaKind::Photo => MediaType::Image,
        MediaKind::Video => MediaType::Video,
        MediaKind::Audio => MediaType::Audio,
        MediaKind::Voice => MediaType::Ptt,
        MediaKind::Document => MediaType::Document,
        MediaKind::Sticker => MediaType::Sticker,
    }
}

/// Media details of a photo, video, audio, voice note, document or sticker.
/// Other content returns `None`. The caption is not included: it travels
/// as the message text.
pub(crate) fn media(message: &wa::Message) -> Option<MediaInfo> {
    let base = message.get_base_message();
    let text = |s: &Option<String>| s.clone().unwrap_or_default();
    let thumb = |t: &Option<Vec<u8>>| t.clone().unwrap_or_default();
    if let Some(m) = base.image_message.as_option() {
        return Some(MediaInfo {
            kind: MediaKind::Photo,
            mime: text(&m.mimetype),
            size: m.file_length.unwrap_or_default(),
            width: m.width.unwrap_or_default(),
            height: m.height.unwrap_or_default(),
            thumbnail: thumb(&m.jpeg_thumbnail),
            handle: handle("image", m),
            ..Default::default()
        });
    }
    // A round video (`ptvMessage`) is a video message in its own field.
    let round = base.video_message.is_unset() && base.ptv_message.is_set();
    if let Some(m) = base
        .video_message
        .as_option()
        .or(base.ptv_message.as_option())
    {
        return Some(MediaInfo {
            kind: MediaKind::Video,
            mime: text(&m.mimetype),
            size: m.file_length.unwrap_or_default(),
            duration: m.seconds.unwrap_or_default(),
            width: m.width.unwrap_or_default(),
            height: m.height.unwrap_or_default(),
            thumbnail: thumb(&m.jpeg_thumbnail),
            handle: handle("video", m),
            gif: m.gif_playback == Some(true),
            round,
            ..Default::default()
        });
    }
    if let Some(m) = base.audio_message.as_option() {
        return Some(MediaInfo {
            kind: if m.ptt == Some(true) {
                MediaKind::Voice
            } else {
                MediaKind::Audio
            },
            mime: text(&m.mimetype),
            size: m.file_length.unwrap_or_default(),
            duration: m.seconds.unwrap_or_default(),
            handle: handle("audio", m),
            waveform: m.waveform.clone().unwrap_or_default(),
            ..Default::default()
        });
    }
    if let Some(m) = base.document_message.as_option() {
        return Some(MediaInfo {
            kind: MediaKind::Document,
            mime: text(&m.mimetype),
            size: m.file_length.unwrap_or_default(),
            file_name: m
                .file_name
                .clone()
                .or_else(|| m.title.clone())
                .unwrap_or_default(),
            thumbnail: thumb(&m.jpeg_thumbnail),
            handle: handle("document", m),
            pages: m.page_count.unwrap_or_default(),
            ..Default::default()
        });
    }
    if let Some(m) = base.sticker_message.as_option() {
        return Some(MediaInfo {
            kind: MediaKind::Sticker,
            mime: text(&m.mimetype),
            size: m.file_length.unwrap_or_default(),
            width: m.width.unwrap_or_default(),
            height: m.height.unwrap_or_default(),
            thumbnail: thumb(&m.png_thumbnail),
            handle: handle("sticker", m),
            animated: m.is_animated == Some(true),
            lottie: m.is_lottie == Some(true),
            sound: sticker_sound(m),
            ..Default::default()
        });
    }
    None
}

/// The handle of a sticker's sound. Some sticker packs play a short audio
/// file with the sticker; WhatsApp sends it as an `AudioMessage` inside the
/// `StickerMessage` (field 26). Empty for a silent sticker.
fn sticker_sound(m: &wa::message::StickerMessage) -> String {
    match &m.audio {
        Some(wa::message::sticker_message::Audio::AudioMessage(audio)) => {
            handle("audio", audio.as_ref())
        }
        _ => String::new(),
    }
}

/// What an upload returned, reduced to the fields a message carries.
#[derive(Clone, Debug, Default)]
pub(crate) struct Uploaded {
    pub url: String,
    pub direct_path: String,
    pub media_key: Vec<u8>,
    pub file_sha256: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub file_length: u64,
    pub media_key_timestamp: i64,
    pub streaming_sidecar: Option<Vec<u8>>,
}

/// The fields of a file already on WhatsApp's servers, from its download
/// handle, so a forward sends it again without an upload. The handle
/// holds no URL, so the URL is built from the direct path on WhatsApp's
/// media host, which recipients also accept.
pub(crate) fn forwarded(handle: &str, now_secs: i64) -> Result<Uploaded, String> {
    let bad = || "This file reference is damaged".to_string();
    let parts: Vec<&str> = handle.split('|').collect();
    let [HANDLE_V1, _tag, path, key, sha, enc, len] = parts[..] else {
        return Err(bad());
    };
    if path.is_empty() || enc.is_empty() {
        return Err("Open this file once before forwarding it".into());
    }
    Ok(Uploaded {
        url: format!("https://mmg.whatsapp.net{path}"),
        direct_path: path.to_owned(),
        media_key: unhex(key).ok_or_else(bad)?,
        file_sha256: unhex(sha).ok_or_else(bad)?,
        file_enc_sha256: unhex(enc).ok_or_else(bad)?,
        file_length: len.parse().map_err(|_| bad())?,
        media_key_timestamp: now_secs,
        streaming_sidecar: None,
    })
}

/// The download handle of a file Sup uploaded, as [`handle`] writes one
/// for a received file, so [`forwarded`] reads it back.
pub(crate) fn uploaded_handle(kind: MediaKind, up: &Uploaded) -> String {
    let tag = match kind {
        MediaKind::Photo => "image",
        MediaKind::Video => "video",
        MediaKind::Audio | MediaKind::Voice => "audio",
        MediaKind::Document => "document",
        MediaKind::Sticker => "sticker",
    };
    let path = if up.direct_path.contains('|') {
        ""
    } else {
        up.direct_path.as_str()
    };
    format!(
        "{HANDLE_V1}|{tag}|{path}|{}|{}|{}|{}",
        hex(&up.media_key),
        hex(&up.file_sha256),
        hex(&up.file_enc_sha256),
        up.file_length
    )
}

/// The new content of an edit, as WhatsApp Web sends it in a
/// `MESSAGE_EDIT` protocol message: whole and of the original's kind. A
/// caption edit sends the media message again with the new caption, as
/// whatsapp-rust's `media_with_caption` does, naming the file by `file`
/// when known. Without it the message carries the file's details but no
/// server reference. A text edit keeps its mentions and link preview.
pub(crate) fn edited(
    text: String,
    media: Option<&MediaInfo>,
    file: Option<Uploaded>,
    mentions: &[String],
    preview: Option<&sup_protocol::LinkPreview>,
) -> wa::Message {
    let context = send_context(None, mentions, 0, 0);
    match media {
        Some(media) => outgoing(media, file.unwrap_or_default(), &text, context),
        None => outgoing_text(text, context, preview),
    }
}

/// The context of a send: the quote, if any, plus mentions, the forward
/// label and the chat's disappearing-message timer. `forward` is
/// [`Forward`]'s value: the score WhatsApp sends plus one, 0 for a new
/// message. `expiration` is the timer in seconds, 0 for none; WhatsApp
/// Web sends it in `contextInfo.expiration`, as whatsapp-rust's
/// `SendOptions::ephemeral_expiration` sets it. None when there is
/// nothing to say.
pub(crate) fn send_context(
    quote: Option<wa::ContextInfo>,
    mentions: &[String],
    forward: u32,
    expiration: u32,
) -> Option<wa::ContextInfo> {
    if quote.is_none() && mentions.is_empty() && forward == 0 && expiration == 0 {
        return None;
    }
    let mut context = quote.unwrap_or_default();
    context.mentioned_jid = mentions.to_vec();
    if let Some(score) = Forward(forward).score() {
        context.is_forwarded = Some(true);
        context.forwarding_score = Some(score);
    }
    if expiration > 0 {
        context.expiration = Some(expiration);
    }
    Some(context)
}

/// A text message as WhatsApp Web builds it: a plain conversation, or an
/// extended text when it quotes, mentions, forwards or carries a link
/// preview. The preview fields are the ones [`rich`] reads back.
pub(crate) fn outgoing_text(
    text: String,
    context: Option<wa::ContextInfo>,
    preview: Option<&sup_protocol::LinkPreview>,
) -> wa::Message {
    use whatsapp_rust::protobuf::MessageField;
    let mut msg = wa::Message::default();
    if context.is_none() && preview.is_none() {
        msg.conversation = Some(text);
        return msg;
    }
    let mut x = wa::message::ExtendedTextMessage::default();
    x.text = Some(text);
    if let Some(p) = preview {
        let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        x.matched_text = some(&p.url);
        x.title = some(&p.title);
        x.description = some(&p.description);
        x.jpeg_thumbnail = (!p.thumbnail.is_empty()).then(|| p.thumbnail.clone());
        x.preview_type = Some(wa::message::extended_text_message::PreviewType::NONE);
    }
    x.context_info = context.map(MessageField::some).unwrap_or_default();
    msg.extended_text_message = MessageField::some(x);
    msg
}

/// The message for an uploaded file, as WhatsApp Web builds it.
pub(crate) fn outgoing(
    media: &MediaInfo,
    up: Uploaded,
    caption: &str,
    context: Option<wa::ContextInfo>,
) -> wa::Message {
    use whatsapp_rust::protobuf::MessageField;
    let caption = (!caption.trim().is_empty()).then(|| caption.to_owned());
    let mime = |default: &str| {
        Some(if media.mime.is_empty() {
            default.to_owned()
        } else {
            media.mime.clone()
        })
    };
    let thumb = (!media.thumbnail.is_empty()).then(|| media.thumbnail.clone());
    let dims = |n: u32| (n > 0).then_some(n);
    let context = context.map(MessageField::some).unwrap_or_default();
    // A caption edit of a file Sup cannot name sends no empty server fields.
    let text = |s: String| (!s.is_empty()).then_some(s);
    let bytes = |b: Vec<u8>| (!b.is_empty()).then_some(b);
    let mut msg = wa::Message::default();
    match media.kind {
        MediaKind::Photo => {
            let mut m = wa::message::ImageMessage::default();
            m.url = text(up.url);
            m.direct_path = text(up.direct_path);
            m.media_key = bytes(up.media_key);
            m.file_sha256 = bytes(up.file_sha256);
            m.file_enc_sha256 = bytes(up.file_enc_sha256);
            m.file_length = (up.file_length > 0).then_some(up.file_length);
            m.media_key_timestamp = (up.media_key_timestamp > 0).then_some(up.media_key_timestamp);
            m.mimetype = mime("image/jpeg");
            m.caption = caption;
            m.jpeg_thumbnail = thumb;
            m.width = dims(media.width);
            m.height = dims(media.height);
            m.context_info = context;
            msg.image_message = MessageField::some(m);
        }
        MediaKind::Video => {
            let mut m = wa::message::VideoMessage::default();
            m.url = text(up.url);
            m.direct_path = text(up.direct_path);
            m.media_key = bytes(up.media_key);
            m.file_sha256 = bytes(up.file_sha256);
            m.file_enc_sha256 = bytes(up.file_enc_sha256);
            m.file_length = (up.file_length > 0).then_some(up.file_length);
            m.media_key_timestamp = (up.media_key_timestamp > 0).then_some(up.media_key_timestamp);
            m.streaming_sidecar = up.streaming_sidecar;
            m.mimetype = mime("video/mp4");
            m.caption = caption;
            m.jpeg_thumbnail = thumb;
            m.seconds = dims(media.duration);
            m.width = dims(media.width);
            m.height = dims(media.height);
            // A GIF loops muted and a round video plays in a circle, as
            // WhatsApp Web sends them.
            m.gif_playback = media.gif.then_some(true);
            m.context_info = context;
            if media.round {
                msg.ptv_message = MessageField::some(m);
            } else {
                msg.video_message = MessageField::some(m);
            }
        }
        MediaKind::Audio | MediaKind::Voice => {
            let mut m = wa::message::AudioMessage::default();
            m.url = text(up.url);
            m.direct_path = text(up.direct_path);
            m.media_key = bytes(up.media_key);
            m.file_sha256 = bytes(up.file_sha256);
            m.file_enc_sha256 = bytes(up.file_enc_sha256);
            m.file_length = (up.file_length > 0).then_some(up.file_length);
            m.media_key_timestamp = (up.media_key_timestamp > 0).then_some(up.media_key_timestamp);
            m.streaming_sidecar = up.streaming_sidecar;
            m.mimetype = mime("audio/ogg; codecs=opus");
            m.seconds = dims(media.duration);
            m.ptt = Some(media.kind == MediaKind::Voice);
            m.waveform = (!media.waveform.is_empty()).then(|| media.waveform.clone());
            m.context_info = context;
            msg.audio_message = MessageField::some(m);
        }
        MediaKind::Document => {
            let mut m = wa::message::DocumentMessage::default();
            m.url = text(up.url);
            m.direct_path = text(up.direct_path);
            m.media_key = bytes(up.media_key);
            m.file_sha256 = bytes(up.file_sha256);
            m.file_enc_sha256 = bytes(up.file_enc_sha256);
            m.file_length = (up.file_length > 0).then_some(up.file_length);
            m.media_key_timestamp = (up.media_key_timestamp > 0).then_some(up.media_key_timestamp);
            m.mimetype = mime("application/octet-stream");
            let name = (!media.file_name.is_empty()).then(|| media.file_name.clone());
            m.title = name.clone();
            m.file_name = name;
            m.caption = caption;
            m.jpeg_thumbnail = thumb;
            m.context_info = context;
            msg.document_message = MessageField::some(m);
        }
        MediaKind::Sticker => {
            let mut m = wa::message::StickerMessage::default();
            m.url = text(up.url);
            m.direct_path = text(up.direct_path);
            m.media_key = bytes(up.media_key);
            m.file_sha256 = bytes(up.file_sha256);
            m.file_enc_sha256 = bytes(up.file_enc_sha256);
            m.file_length = (up.file_length > 0).then_some(up.file_length);
            m.media_key_timestamp = (up.media_key_timestamp > 0).then_some(up.media_key_timestamp);
            m.mimetype = mime("image/webp");
            m.width = dims(media.width);
            m.height = dims(media.height);
            m.is_animated = Some(media.animated);
            m.png_thumbnail = thumb;
            m.sticker_sent_ts = Some(up.media_key_timestamp.saturating_mul(1000));
            m.context_info = context;
            msg.sticker_message = MessageField::some(m);
        }
    }
    msg
}

/// Our own addresses, so notices can say "You".
#[derive(Clone, Debug, Default)]
pub(crate) struct Own {
    pub pn: String,
    pub lid: String,
}

impl Own {
    pub fn new(pn: &str, lid: &str) -> Self {
        Self {
            pn: if pn.is_empty() {
                String::new()
            } else {
                bare(pn)
            },
            lid: if lid.is_empty() {
                String::new()
            } else {
                bare(lid)
            },
        }
    }

    /// `me` for one of our addresses, else the bare address.
    pub fn person(&self, jid: &str) -> String {
        let jid = bare(jid);
        let ours = |own: &str| !own.is_empty() && own == jid;
        if ours(&self.pn) || ours(&self.lid) {
            sup_protocol::ME.into()
        } else {
            jid
        }
    }
}

fn trimmed(text: &Option<String>) -> String {
    text.as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

/// "EGP 50.00" from WhatsApp's thousandths.
fn money(amount1000: Option<i64>, currency: &Option<String>) -> String {
    match amount1000 {
        Some(a) if a > 0 => format!("{} {}.{:02}", trimmed(currency), a / 1000, (a % 1000) / 10)
            .trim()
            .to_owned(),
        _ => String::new(),
    }
}

/// Contact cards from one contact message. A card without a vCard keeps
/// its display name.
fn contact_cards(c: &wa::message::ContactMessage) -> Vec<ContactCard> {
    let name = trimmed(&c.display_name);
    let cards = sup_protocol::rich::parse_vcards(c.vcard.as_deref().unwrap_or_default(), &name);
    if cards.is_empty() {
        vec![ContactCard {
            name: if name.is_empty() {
                "Contact".into()
            } else {
                name
            },
            phones: vec![],
        }]
    } else {
        cards
    }
}

/// The poll inside a message, whichever version created it.
fn poll_creation(base: &wa::Message) -> Option<&wa::message::PollCreationMessage> {
    base.poll_creation_message
        .as_option()
        .or(base.poll_creation_message_v2.as_option())
        .or(base.poll_creation_message_v3.as_option())
        .or(base.poll_creation_message_v5.as_option())
        .or(base.poll_creation_message_v6.as_option())
        .or_else(|| {
            base.poll_creation_message_v4
                .as_option()
                .and_then(|f| f.message.as_option())
                .and_then(|m| poll_creation(m.get_base_message()))
        })
}

fn poll_options(p: &wa::message::PollCreationMessage) -> Vec<String> {
    p.options
        .iter()
        .filter_map(|o| o.option_name.clone())
        .collect()
}

/// The secret that encrypts a poll's votes or an event's answers, and the
/// poll's options, so later votes and answers can be read. An event has no
/// options.
pub(crate) fn poll_secret(
    message: &wa::Message,
    stored: Option<&[u8]>,
) -> Option<(Vec<u8>, Vec<String>)> {
    let base = message.get_base_message();
    let options = match poll_creation(base) {
        Some(poll) => poll_options(poll),
        None if base.event_message.is_set() => vec![],
        None => return None,
    };
    let secret = message
        .message_context_info
        .as_option()
        .and_then(|c| c.message_secret.clone())
        .or_else(|| stored.map(<[u8]>::to_vec))
        .filter(|s| s.len() == 32)?;
    Some((secret, options))
}

/// Option names for the hashes a vote carries. Unknown hashes drop.
pub(crate) fn vote_names(hashes: &[Vec<u8>], options: &[String]) -> Vec<String> {
    options
        .iter()
        .filter(|o| {
            let hash = wacore::poll::compute_option_hash(o);
            hashes.iter().any(|h| h.as_slice() == hash.as_slice())
        })
        .cloned()
        .collect()
}

/// The address we vote as. A vote's key mixes in the poll author's and
/// the voter's addresses, so ours follows the author's namespace: our LID
/// in a LID poll, our phone number otherwise, or when our LID is unknown.
/// whatsapp-rust and WhatsApp Web choose the same way.
pub(crate) fn voter_for(creator: &str, own: &Own) -> Option<String> {
    if sup_protocol::is_lid(creator) && !own.lid.is_empty() {
        Some(own.lid.clone())
    } else if own.pn.is_empty() {
        None
    } else {
        Some(own.pn.clone())
    }
}

/// Our vote as WhatsApp sends it: a `pollUpdateMessage` naming the poll,
/// with the SHA-256 hashes of the chosen option names encrypted under a
/// key derived from the poll's secret, its ID, its author and our address.
/// No options withdraws the vote. Mirrors `Polls::vote` in whatsapp-rust
/// at the pinned revision, so Sup can send it with its own message ID.
pub(crate) fn vote_message(
    key: &PollKey,
    chat: &str,
    own: &Own,
    options: &[String],
    ts: i64,
) -> Result<wa::Message, String> {
    use whatsapp_rust::protobuf::MessageField;
    let creator = bare(&key.creator);
    let voter = voter_for(&creator, own).ok_or("Not logged in")?;
    let hashes: Vec<Vec<u8>> = options
        .iter()
        .map(|o| wacore::poll::compute_option_hash(o).to_vec())
        .collect();
    let (payload, iv) = wacore::poll::encrypt_poll_vote_with_secret(
        &hashes,
        &key.secret,
        &key.id,
        &creator,
        &voter,
    )
    .map_err(|e| e.to_string())?;
    let mut target = wa::MessageKey::default();
    target.remote_jid = Some(chat.to_owned());
    target.from_me = Some(own.person(&creator) == sup_protocol::ME);
    target.id = Some(key.id.clone());
    target.participant = sup_protocol::is_group(chat).then(|| creator.clone());
    let mut vote = wa::message::PollEncValue::default();
    vote.enc_payload = Some(payload);
    vote.enc_iv = Some(iv.to_vec());
    let mut update = wa::message::PollUpdateMessage::default();
    update.poll_creation_message_key = MessageField::some(target);
    update.vote = MessageField::some(vote);
    update.sender_timestamp_ms = Some(ts);
    let mut message = wa::Message::default();
    message.poll_update_message = MessageField::some(update);
    Ok(message)
}

/// An encrypted vote: the poll's ID and the ciphertext with its IV.
pub(crate) struct EncryptedVote {
    pub poll_id: String,
    pub payload: Vec<u8>,
    pub iv: Vec<u8>,
    pub ts: Option<i64>,
}

pub(crate) fn encrypted_vote(message: &wa::Message) -> Option<EncryptedVote> {
    let update = message.get_base_message().poll_update_message.as_option()?;
    let poll_id = update
        .poll_creation_message_key
        .as_option()?
        .id
        .clone()
        .filter(|id| !id.is_empty())?;
    let vote = update.vote.as_option()?;
    Some(EncryptedVote {
        poll_id,
        payload: vote.enc_payload.clone()?,
        iv: vote.enc_iv.clone()?,
        ts: update.sender_timestamp_ms,
    })
}

/// Created content as WhatsApp sends it. A poll goes as
/// `pollCreationMessageV3` when it takes one answer and as
/// `pollCreationMessage` otherwise, with `pollContentType` TEXT, as
/// whatsapp-rust's `Polls::create` builds it. An event goes as
/// `eventMessage` without a call link. A poll or an event carries its
/// secret in `messageContextInfo.messageSecret`; WhatsApp Web refuses an
/// event without one. One contact goes as `contactMessage`, several as
/// `contactsArrayMessage`, each with a vCard. A place goes as a static
/// `locationMessage`.
pub(crate) fn outgoing_rich(
    rich: &Rich,
    secret: &[u8],
    context: Option<wa::ContextInfo>,
) -> Result<wa::Message, String> {
    use whatsapp_rust::protobuf::MessageField;
    let some = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
    let context = || context.clone().map(MessageField::some).unwrap_or_default();
    let mut msg = wa::Message::default();
    let keyed = match rich {
        Rich::Poll(p) => {
            let mut poll = wa::message::PollCreationMessage::default();
            poll.name = Some(p.question.clone());
            poll.options = p
                .options
                .iter()
                .map(|name| {
                    let mut o = wa::message::poll_creation_message::Option::default();
                    o.option_name = Some(name.clone());
                    o
                })
                .collect();
            poll.selectable_options_count = Some(p.selectable);
            poll.poll_content_type = Some(wa::message::PollContentType::TEXT);
            poll.context_info = context();
            if p.selectable == 1 {
                msg.poll_creation_message_v3 = MessageField::some(poll);
            } else {
                msg.poll_creation_message = MessageField::some(poll);
            }
            true
        }
        Rich::Card(c) if c.is_event() => {
            let mut e = wa::message::EventMessage::default();
            e.name = Some(c.title.clone());
            e.description = some(&c.body);
            e.start_time = Some(c.time / 1000);
            e.end_time = (c.end > 0).then_some(c.end / 1000);
            e.location = some(&c.footer)
                .map(|name| {
                    let mut l = wa::message::LocationMessage::default();
                    l.name = Some(name);
                    MessageField::some(l)
                })
                .unwrap_or_default();
            e.context_info = context();
            msg.event_message = MessageField::some(e);
            true
        }
        Rich::Contacts(cards) => {
            let one = |card: &ContactCard| {
                let mut c = wa::message::ContactMessage::default();
                c.display_name = Some(card.name.clone());
                c.vcard = Some(sup_protocol::create::vcard(card));
                c
            };
            match cards.as_slice() {
                [] => return Err("No contact to share".into()),
                [card] => {
                    let mut c = one(card);
                    c.context_info = context();
                    msg.contact_message = MessageField::some(c);
                }
                many => {
                    let mut a = wa::message::ContactsArrayMessage::default();
                    a.display_name = Some(format!("{} contacts", many.len()));
                    a.contacts = many.iter().map(one).collect();
                    a.context_info = context();
                    msg.contacts_array_message = MessageField::some(a);
                }
            }
            false
        }
        Rich::Location(l) if !l.live => {
            let mut m = wa::message::LocationMessage::default();
            m.degrees_latitude = Some(l.lat);
            m.degrees_longitude = Some(l.lon);
            m.name = some(&l.name);
            m.address = some(&l.address);
            m.context_info = context();
            msg.location_message = MessageField::some(m);
            false
        }
        _ => return Err("Sup cannot send this kind of message".into()),
    };
    if keyed {
        if secret.len() != 32 {
            return Err("The message secret is missing".into());
        }
        let mut info = wa::MessageContextInfo::default();
        info.message_secret = Some(secret.to_vec());
        msg.message_context_info = MessageField::some(info);
    }
    Ok(msg)
}

/// Our answer to an event as WhatsApp sends it: an
/// `encEventResponseMessage` naming the event, with an
/// `eventResponseMessage` encrypted under a key derived from the event's
/// secret, its ID, its author and our address. Mirrors whatsapp-rust's
/// `Events::respond` at the pinned revision, so Sup can send it with its
/// own message ID. We answer as our LID in a LID event and as our phone
/// number otherwise, as for votes.
pub(crate) fn response_message(
    key: &PollKey,
    chat: &str,
    own: &Own,
    response: sup_protocol::Rsvp,
    ts: i64,
) -> Result<wa::Message, String> {
    use wa::message::event_response_message::EventResponseType as Type;
    use whatsapp_rust::protobuf::MessageField;
    let creator = bare(&key.creator);
    let responder = voter_for(&creator, own).ok_or("Not logged in")?;
    let mut answer = wa::message::EventResponseMessage::default();
    answer.response = Some(match response {
        sup_protocol::Rsvp::Going => Type::GOING,
        sup_protocol::Rsvp::Maybe => Type::MAYBE,
        sup_protocol::Rsvp::NotGoing => Type::NOT_GOING,
    });
    answer.timestamp_ms = Some(ts);
    let (payload, iv) = wacore::event::encrypt_event_response_with_secret(
        &answer,
        &key.secret,
        &key.id,
        &creator,
        &responder,
    )
    .map_err(|e| e.to_string())?;
    let mut target = wa::MessageKey::default();
    target.remote_jid = Some(chat.to_owned());
    target.from_me = Some(own.person(&creator) == sup_protocol::ME);
    target.id = Some(key.id.clone());
    target.participant = sup_protocol::is_group(chat).then(|| creator.clone());
    let mut enc = wa::message::EncEventResponseMessage::default();
    enc.event_creation_message_key = MessageField::some(target);
    enc.enc_payload = Some(payload);
    enc.enc_iv = Some(iv.to_vec());
    let mut message = wa::Message::default();
    message.enc_event_response_message = MessageField::some(enc);
    Ok(message)
}

/// An encrypted event answer: the event's ID and the ciphertext with its
/// IV.
pub(crate) struct EncryptedAnswer {
    pub event_id: String,
    pub payload: Vec<u8>,
    pub iv: Vec<u8>,
}

pub(crate) fn encrypted_answer(message: &wa::Message) -> Option<EncryptedAnswer> {
    let enc = message
        .get_base_message()
        .enc_event_response_message
        .as_option()?;
    let event_id = enc
        .event_creation_message_key
        .as_option()?
        .id
        .clone()
        .filter(|id| !id.is_empty())?;
    Some(EncryptedAnswer {
        event_id,
        payload: enc.enc_payload.clone()?,
        iv: enc.enc_iv.clone()?,
    })
}

/// Sup's answer for WhatsApp's. "Unknown" carries no answer.
pub(crate) fn rsvp(
    kind: Option<wa::message::event_response_message::EventResponseType>,
) -> Option<sup_protocol::Rsvp> {
    use wa::message::event_response_message::EventResponseType as Type;
    match kind? {
        Type::GOING => Some(sup_protocol::Rsvp::Going),
        Type::MAYBE => Some(sup_protocol::Rsvp::Maybe),
        Type::NOT_GOING => Some(sup_protocol::Rsvp::NotGoing),
        _ => None,
    }
}

/// Opens an event answer with the event's secret, trying each pair of
/// author and responder addresses: WhatsApp keys it with whichever forms
/// the responder used. Returns the answer and its time.
pub(crate) fn open_answer(
    answer: &EncryptedAnswer,
    secret: &[u8],
    creators: &[String],
    responders: &[String],
) -> Option<(sup_protocol::Rsvp, Option<i64>)> {
    for creator in creators {
        for responder in responders {
            if let Ok(opened) = wacore::event::decrypt_event_response_with_secret(
                &answer.payload,
                &answer.iv,
                secret,
                &answer.event_id,
                creator,
                responder,
            ) {
                return rsvp(opened.response).map(|r| (r, opened.timestamp_ms));
            }
        }
    }
    None
}

/// How a call that rang on this device ended, from the `<terminate>`
/// reason: answered or declined on another of our devices, or missed. WA
/// Web reads the reasons the same way.
pub(crate) fn call_outcome(reason: Option<&str>) -> CallOutcome {
    match reason {
        Some("accepted_elsewhere") => CallOutcome::Answered,
        Some("rejected_elsewhere") => CallOutcome::Declined,
        _ => CallOutcome::Missed,
    }
}

/// A call record for a call that rang while Sup ran. Sup never answers:
/// calling is off. The record takes the call's ID, so a repeated signal
/// stores once. A group call shows in its group.
pub(crate) fn call_record(
    call_id: &str,
    caller: &str,
    caller_pn: Option<&str>,
    group: Option<&str>,
    video: bool,
    outcome: CallOutcome,
    ts: i64,
) -> Option<Incoming> {
    if call_id.is_empty() {
        return None;
    }
    let sender = prefer_pn(caller, caller_pn);
    let chat = group.map(bare).unwrap_or_else(|| sender.clone());
    if skipped_chat(&chat) {
        return None;
    }
    Some(Incoming {
        id: format!("call-{call_id}"),
        chat,
        sender,
        ts,
        extra: Extra {
            rich: Some(Rich::Call(Call {
                video,
                outcome,
                seconds: 0,
                group: group.is_some(),
            })),
            ..Default::default()
        },
        ..Default::default()
    })
}

fn card(kind: &str) -> Card {
    Card {
        kind: kind.into(),
        ..Default::default()
    }
}

fn note_text(message: &whatsapp_rust::protobuf::MessageField<wa::Message>) -> String {
    message
        .as_option()
        .and_then(|m| m.text_content().map(str::to_owned))
        .unwrap_or_default()
}

/// Structured content and its caption or readable text. `None` for plain
/// text and media, which other paths handle.
pub(crate) fn rich(message: &wa::Message) -> Option<(Rich, String)> {
    let base = message.get_base_message();
    let none = String::new;
    if let Some(l) = base.location_message.as_option() {
        return Some((
            Rich::Location(Location {
                lat: l.degrees_latitude.unwrap_or_default(),
                lon: l.degrees_longitude.unwrap_or_default(),
                name: trimmed(&l.name),
                address: trimmed(&l.address),
                url: trimmed(&l.url),
                live: l.is_live == Some(true),
                thumbnail: l.jpeg_thumbnail.clone().unwrap_or_default(),
            }),
            trimmed(&l.comment),
        ));
    }
    if let Some(l) = base.live_location_message.as_option() {
        return Some((
            Rich::Location(Location {
                lat: l.degrees_latitude.unwrap_or_default(),
                lon: l.degrees_longitude.unwrap_or_default(),
                live: true,
                thumbnail: l.jpeg_thumbnail.clone().unwrap_or_default(),
                ..Default::default()
            }),
            trimmed(&l.caption),
        ));
    }
    if let Some(c) = base.contact_message.as_option() {
        return Some((Rich::Contacts(contact_cards(c)), none()));
    }
    if let Some(a) = base.contacts_array_message.as_option() {
        let cards: Vec<ContactCard> = a.contacts.iter().flat_map(contact_cards).collect();
        return Some((Rich::Contacts(cards), none()));
    }
    if let Some(p) = poll_creation(base) {
        return Some((
            Rich::Poll(Poll {
                question: trimmed(&p.name),
                options: poll_options(p),
                selectable: p.selectable_options_count.unwrap_or_default(),
            }),
            none(),
        ));
    }
    if let Some(e) = base.event_message.as_option() {
        let place = e
            .location
            .as_option()
            .map(|l| {
                let name = trimmed(&l.name);
                if name.is_empty() {
                    trimmed(&l.address)
                } else {
                    name
                }
            })
            .unwrap_or_default();
        return Some((
            Rich::Card(Card {
                title: trimmed(&e.name),
                body: trimmed(&e.description),
                footer: place,
                note: if e.is_canceled == Some(true) {
                    "Cancelled".into()
                } else {
                    String::new()
                },
                time: e.start_time.unwrap_or_default().max(0) * 1000,
                end: e.end_time.unwrap_or_default().max(0) * 1000,
                ..card("Event")
            }),
            none(),
        ));
    }
    if let Some(o) = base.order_message.as_option() {
        let items = o.item_count.unwrap_or_default();
        let total = money(o.total_amount1000, &o.total_currency_code);
        let footer = match (items, total.is_empty()) {
            (n, _) if n <= 0 => total,
            (1, true) => "1 item".into(),
            (n, true) => format!("{n} items"),
            (1, false) => format!("1 item · {total}"),
            (n, false) => format!("{n} items · {total}"),
        };
        return Some((
            Rich::Card(Card {
                title: trimmed(&o.order_title),
                body: trimmed(&o.message),
                footer,
                ..card("Order")
            }),
            none(),
        ));
    }
    if let Some(p) = base.product_message.as_option() {
        let product = p.product.as_option();
        return Some((
            Rich::Card(Card {
                title: product.map(|x| trimmed(&x.title)).unwrap_or_default(),
                body: product
                    .map(|x| trimmed(&x.description))
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| trimmed(&p.body)),
                footer: product
                    .map(|x| money(x.price_amount1000, &x.currency_code))
                    .unwrap_or_default(),
                note: trimmed(&p.footer),
                ..card("Product")
            }),
            none(),
        ));
    }
    if let Some(b) = base.buttons_message.as_option() {
        return Some((
            Rich::Card(Card {
                body: trimmed(&b.content_text),
                footer: trimmed(&b.footer_text),
                options: b
                    .buttons
                    .iter()
                    .filter_map(|x| x.button_text.as_option())
                    .map(|t| trimmed(&t.display_text))
                    .filter(|t| !t.is_empty())
                    .collect(),
                ..card("Message with buttons")
            }),
            none(),
        ));
    }
    if let Some(l) = base.list_message.as_option() {
        return Some((
            Rich::Card(Card {
                title: trimmed(&l.title),
                body: trimmed(&l.description),
                footer: trimmed(&l.footer_text),
                note: trimmed(&l.button_text),
                options: l
                    .sections
                    .iter()
                    .flat_map(|s| s.rows.iter())
                    .map(|r| trimmed(&r.title))
                    .filter(|t| !t.is_empty())
                    .collect(),
                ..card("List")
            }),
            none(),
        ));
    }
    if let Some(t) = base.template_message.as_option() {
        let h = t.hydrated_template.as_option();
        return Some((
            Rich::Card(Card {
                body: h
                    .map(|h| trimmed(&h.hydrated_content_text))
                    .unwrap_or_default(),
                footer: h
                    .map(|h| trimmed(&h.hydrated_footer_text))
                    .unwrap_or_default(),
                ..card("Business message")
            }),
            none(),
        ));
    }
    if let Some(i) = base.interactive_message.as_option() {
        return Some((
            Rich::Card(Card {
                title: i
                    .header
                    .as_option()
                    .map(|h| trimmed(&h.title))
                    .unwrap_or_default(),
                body: i
                    .body
                    .as_option()
                    .map(|b| trimmed(&b.text))
                    .unwrap_or_default(),
                footer: i
                    .footer
                    .as_option()
                    .map(|f| trimmed(&f.text))
                    .unwrap_or_default(),
                ..card("Business message")
            }),
            none(),
        ));
    }
    if let Some(r) = base.list_response_message.as_option() {
        return Some((
            Rich::Card(Card {
                title: trimmed(&r.title),
                body: trimmed(&r.description),
                ..card("List reply")
            }),
            none(),
        ));
    }
    if let Some(r) = base.template_button_reply_message.as_option() {
        return Some((
            Rich::Card(Card {
                title: trimmed(&r.selected_display_text),
                ..card("Button reply")
            }),
            none(),
        ));
    }
    if let Some(g) = base.group_invite_message.as_option() {
        return Some((
            Rich::Card(Card {
                title: trimmed(&g.group_name),
                body: trimmed(&g.caption),
                note: "Open on your phone to join".into(),
                ..card("Group invite")
            }),
            none(),
        ));
    }
    if let Some(r) = base.request_payment_message.as_option() {
        return Some((
            Rich::Card(Card {
                title: money(
                    r.amount1000.and_then(|a| i64::try_from(a).ok()),
                    &r.currency_code_iso4217,
                ),
                body: note_text(&r.note_message),
                note: "Open on your phone to pay".into(),
                ..card("Payment request")
            }),
            none(),
        ));
    }
    if let Some(p) = base.send_payment_message.as_option() {
        return Some((
            Rich::Card(Card {
                body: note_text(&p.note_message),
                note: "Open on your phone to see the payment".into(),
                ..card("Payment")
            }),
            none(),
        ));
    }
    if let Some(c) = base.call_log_messsage.as_option() {
        use wa::message::call_log_message::{CallOutcome as Out, CallType};
        let outcome = match c.call_outcome {
            Some(Out::CONNECTED) | Some(Out::ACCEPTED_ELSEWHERE) | Some(Out::ONGOING) => {
                CallOutcome::Answered
            }
            Some(Out::REJECTED) => CallOutcome::Declined,
            _ => CallOutcome::Missed,
        };
        return Some((
            Rich::Call(Call {
                video: c.is_video == Some(true),
                outcome,
                seconds: c
                    .duration_secs
                    .unwrap_or_default()
                    .clamp(0, u32::MAX as i64) as u32,
                group: c.participants.len() > 1 || c.call_type == Some(CallType::VOICE_CHAT),
            }),
            none(),
        ));
    }
    if let Some(kind) = unsupported(base) {
        return Some((Rich::Unsupported(kind.into()), none()));
    }
    if let Some(x) = base.extended_text_message.as_option() {
        let title = trimmed(&x.title);
        let description = trimmed(&x.description);
        if !title.is_empty() || !description.is_empty() {
            let text = trimmed(&x.text);
            let url = Some(trimmed(&x.matched_text))
                .filter(|u| !u.is_empty())
                .or_else(|| first_url(&text))
                .unwrap_or_default();
            return Some((
                Rich::Link(LinkPreview {
                    url,
                    title,
                    description,
                    thumbnail: x.jpeg_thumbnail.clone().unwrap_or_default(),
                }),
                text,
            ));
        }
    }
    None
}

fn first_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|w| w.starts_with("https://") || w.starts_with("http://"))
        .map(str::to_owned)
}

/// Visible content Sup cannot draw. The card names its type. Everything
/// not listed here is protocol traffic and stays hidden.
fn unsupported(base: &wa::Message) -> Option<&'static str> {
    Some(if base.highly_structured_message.is_set() {
        "Business message"
    } else if base.decline_payment_request_message.is_set()
        || base.cancel_payment_request_message.is_set()
        || base.payment_invite_message.is_set()
    {
        "Payment"
    } else if base.invoice_message.is_set() {
        "Invoice"
    } else if base.scheduled_call_creation_message.is_set() {
        "Scheduled call"
    } else if base.sticker_pack_message.is_set() {
        "Sticker pack"
    } else if base.newsletter_admin_invite_message.is_set() {
        "Channel invite"
    } else if base.request_phone_number_message.is_set() {
        "Phone number request"
    } else if base.buttons_response_message.is_set() {
        "Button reply"
    } else if base.event_invite_message.is_set() {
        "Event invite"
    } else if base.music_message.is_set() {
        "Music"
    } else {
        return None;
    })
}

/// Forward labels and the quote-style header of status replies and
/// channel forwards.
pub(crate) fn extra(message: &wa::Message) -> Extra {
    let Some(ctx) = message.context_info() else {
        return Extra::default();
    };
    let forward = Forward::from_wire(
        ctx.is_forwarded == Some(true),
        ctx.forwarding_score.unwrap_or_default(),
    );
    let header = if ctx.remote_jid.as_deref() == Some("status@broadcast") {
        let text = ctx
            .quoted_message
            .as_option()
            .and_then(readable)
            .unwrap_or_default();
        Some(Header {
            channel: false,
            title: "Status".into(),
            text: text.chars().take(120).collect(),
        })
    } else {
        ctx.forwarded_newsletter_message_info
            .as_option()
            .map(|n| Header {
                channel: true,
                title: Some(trimmed(&n.newsletter_name))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "Channel".into()),
                text: String::new(),
            })
    };
    Extra {
        rich: None,
        forward,
        header,
    }
}

fn notice(kind: NoticeKind, actor: String, targets: Vec<String>, value: impl Into<String>) -> Rich {
    Rich::Notice(Notice {
        kind,
        actor,
        targets,
        value: value.into(),
    })
}

/// The first address in a stub parameter. Newer phones send a JSON
/// object with a LID and a phone number; older ones send the address.
fn address_in(param: &str) -> Option<String> {
    let mut lid: Option<String> = None;
    let words = param
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | ':' | '_' | '-')));
    for word in words {
        if word.ends_with("@s.whatsapp.net") {
            return Some(bare(word));
        }
        if lid.is_none() && word.ends_with("@lid") {
            lid = Some(bare(word));
        }
    }
    lid
}

const ADMINS_SEND: &str =
    "changed this group's settings to allow only admins to send messages to this group";
const ALL_SEND: &str =
    "changed this group's settings to allow all members to send messages to this group";
const ADMINS_EDIT: &str =
    "changed this group's settings to allow only admins to edit this group's info";
const ALL_EDIT: &str =
    "changed this group's settings to allow all members to edit this group's info";
const INVITE_RESET: &str = "reset this group's invite link";

/// A system stub from history: group changes, the encryption notice,
/// security code changes, number changes, disappearing-message changes
/// and missed calls. Stubs Sup does not show return `None`.
pub(crate) fn stub(info: &wa::WebMessageInfo, actor: &str, own: &Own) -> Option<Rich> {
    use wa::web_message_info::StubType as S;
    let kind = info.message_stub_type?;
    let params = &info.message_stub_parameters;
    let first = params
        .first()
        .map(|p| p.trim().to_owned())
        .unwrap_or_default();
    let people = || -> Vec<String> {
        params
            .iter()
            .filter_map(|p| address_in(p))
            .map(|j| own.person(&j))
            .collect()
    };
    let actor = if actor.is_empty() {
        String::new()
    } else {
        own.person(actor)
    };
    let call = |video: bool, group: bool| {
        Rich::Call(Call {
            video,
            outcome: CallOutcome::Missed,
            seconds: 0,
            group,
        })
    };
    let on = first == "on" || first == "true";
    let other = |text: &str| notice(NoticeKind::Other, actor.clone(), vec![], text);
    Some(match kind {
        S::GROUP_CREATE => notice(NoticeKind::Created, actor, vec![], first),
        S::GROUP_CHANGE_SUBJECT => notice(NoticeKind::Subject, actor, vec![], first),
        S::GROUP_CHANGE_DESCRIPTION => notice(
            NoticeKind::Description,
            actor,
            vec![],
            if first.is_empty() { "" } else { "changed" },
        ),
        S::GROUP_CHANGE_ICON => notice(
            NoticeKind::Icon,
            actor,
            vec![],
            if first == "remove" || first == "delete" {
                "deleted"
            } else {
                ""
            },
        ),
        S::GROUP_CHANGE_INVITE_LINK => other(INVITE_RESET),
        S::GROUP_CHANGE_ANNOUNCE => other(if on { ADMINS_SEND } else { ALL_SEND }),
        S::GROUP_CHANGE_RESTRICT => other(if on { ADMINS_EDIT } else { ALL_EDIT }),
        S::GROUP_PARTICIPANT_ADD | S::GROUP_PARTICIPANT_ADD_REQUEST_JOIN => {
            let targets = people();
            if actor.is_empty() || targets == [actor.clone()] {
                notice(NoticeKind::Added, String::new(), targets, "")
            } else {
                notice(NoticeKind::Added, actor, targets, "")
            }
        }
        S::GROUP_PARTICIPANT_REMOVE => {
            let targets = people();
            if actor.is_empty() || targets == [actor.clone()] {
                notice(NoticeKind::Left, String::new(), targets, "")
            } else {
                notice(NoticeKind::Removed, actor, targets, "")
            }
        }
        S::GROUP_PARTICIPANT_LEAVE => notice(NoticeKind::Left, String::new(), people(), ""),
        S::GROUP_PARTICIPANT_INVITE => {
            notice(NoticeKind::JoinedByLink, String::new(), people(), "")
        }
        S::GROUP_PARTICIPANT_PROMOTE => notice(NoticeKind::Promoted, actor, people(), ""),
        S::GROUP_PARTICIPANT_DEMOTE => notice(NoticeKind::Demoted, actor, people(), ""),
        S::GROUP_PARTICIPANT_CHANGE_NUMBER | S::INDIVIDUAL_CHANGE_NUMBER => {
            let who = people().into_iter().next().unwrap_or(actor);
            notice(NoticeKind::NumberChanged, who, vec![], "")
        }
        S::E2E_IDENTITY_CHANGED => {
            let who = people().into_iter().next().unwrap_or(actor);
            notice(NoticeKind::SecurityCode, who, vec![], "")
        }
        S::E2E_ENCRYPTED | S::E2E_ENCRYPTED_NOW => {
            notice(NoticeKind::Encrypted, String::new(), vec![], "")
        }
        S::CHANGE_EPHEMERAL_SETTING => notice(
            NoticeKind::Ephemeral,
            actor,
            vec![],
            first.parse::<u64>().unwrap_or(0).to_string(),
        ),
        S::CALL_MISSED_VOICE => call(false, false),
        S::CALL_MISSED_VIDEO => call(true, false),
        S::CALL_MISSED_GROUP_VOICE => call(false, true),
        S::CALL_MISSED_GROUP_VIDEO => call(true, true),
        _ => return None,
    })
}

/// A system message for a live change. The ID keeps it from being stored
/// twice.
fn system_message(
    id: String,
    chat: String,
    actor_jid: String,
    actor: &str,
    ts: i64,
    rich: Rich,
) -> Incoming {
    Incoming {
        id,
        sender: if actor_jid.is_empty() {
            chat.clone()
        } else {
            actor_jid
        },
        chat,
        from_me: actor == sup_protocol::ME,
        ts,
        extra: Extra {
            rich: Some(rich),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A live group change as a system message.
pub(crate) fn group_notice(
    update: &wacore::types::events::GroupUpdate,
    own: &Own,
) -> Option<Incoming> {
    use wacore::stanza::groups::GroupNotificationAction as A;
    let chat = bare(&update.group_jid.to_string());
    let actor_jid = update
        .participant_pn
        .as_ref()
        .or(update.participant.as_ref())
        .map(|j| bare(&j.to_string()))
        .unwrap_or_default();
    let actor = if actor_jid.is_empty() {
        String::new()
    } else {
        own.person(&actor_jid)
    };
    let people = |list: &[wacore::stanza::groups::GroupParticipantInfo]| -> Vec<String> {
        list.iter()
            .map(|p| own.person(&p.phone_number.as_ref().unwrap_or(&p.jid).to_string()))
            .collect()
    };
    let by = |kind, targets, value: &str| notice(kind, actor.clone(), targets, value);
    let alone = |targets: &[String]| actor.is_empty() || targets == [actor.clone()];
    let rich = match &*update.action {
        A::Add {
            participants,
            reason,
            ..
        } => {
            let targets = people(participants);
            if reason.as_deref() == Some("invite") {
                notice(NoticeKind::JoinedByLink, String::new(), targets, "")
            } else if alone(&targets) {
                notice(NoticeKind::Added, String::new(), targets, "")
            } else {
                by(NoticeKind::Added, targets, "")
            }
        }
        A::Remove { participants, .. } => {
            let targets = people(participants);
            if alone(&targets) {
                notice(NoticeKind::Left, String::new(), targets, "")
            } else {
                by(NoticeKind::Removed, targets, "")
            }
        }
        A::Promote { participants, .. } => by(NoticeKind::Promoted, people(participants), ""),
        A::Demote { participants, .. } => by(NoticeKind::Demoted, people(participants), ""),
        A::Modify { participants, .. } => {
            let who = people(participants)
                .into_iter()
                .next()
                .unwrap_or(actor.clone());
            notice(NoticeKind::NumberChanged, who, vec![], "")
        }
        A::Subject { subject, .. } => by(NoticeKind::Subject, vec![], subject.trim()),
        A::Description { description, .. } => by(
            NoticeKind::Description,
            vec![],
            if description.as_deref().is_some_and(|d| !d.trim().is_empty()) {
                "changed"
            } else {
                ""
            },
        ),
        A::Locked { .. } => by(NoticeKind::Other, vec![], ADMINS_EDIT),
        A::Unlocked => by(NoticeKind::Other, vec![], ALL_EDIT),
        A::Announce => by(NoticeKind::Other, vec![], ADMINS_SEND),
        A::NotAnnounce => by(NoticeKind::Other, vec![], ALL_SEND),
        A::Ephemeral { expiration, .. } => {
            by(NoticeKind::Ephemeral, vec![], &expiration.to_string())
        }
        A::Invite { .. } | A::RevokeInvite => by(NoticeKind::Other, vec![], INVITE_RESET),
        A::Create { .. } => by(NoticeKind::Created, vec![], ""),
        _ => return None,
    };
    let ts = update.timestamp.as_millis();
    let id = format!(
        "gn-{}-{}",
        update
            .notification_id
            .clone()
            .unwrap_or_else(|| ts.to_string()),
        update.action_index
    );
    Some(system_message(id, chat, actor_jid, &actor, ts, rich))
}

/// A group icon change as a system message.
pub(crate) fn icon_notice(
    update: &wacore::types::events::PictureUpdate,
    own: &Own,
) -> Option<Incoming> {
    let chat = bare(&update.jid.to_string());
    if !sup_protocol::is_group(&chat) {
        return None;
    }
    let actor_jid = update
        .author
        .as_ref()
        .map(|j| bare(&j.to_string()))
        .unwrap_or_default();
    let actor = if actor_jid.is_empty() {
        String::new()
    } else {
        own.person(&actor_jid)
    };
    let ts = update.timestamp.as_millis();
    let id = format!(
        "icon-{}",
        update.picture_id.clone().unwrap_or_else(|| ts.to_string())
    );
    let rich = notice(
        NoticeKind::Icon,
        actor.clone(),
        vec![],
        if update.removed { "deleted" } else { "" },
    );
    Some(system_message(id, chat, actor_jid, &actor, ts, rich))
}

/// The readable text of a message: its text, or a placeholder for media.
fn readable(message: &wa::Message) -> Option<String> {
    match message.text_content() {
        Some(text) if !text.is_empty() => Some(text.to_owned()),
        _ => placeholder(message),
    }
}

/// Whether a protocol message's target key names `sender` as its author.
/// A DM key comes from the sender's point of view, so `from_me` is true
/// when the sender wrote the target.
fn sender_wrote(key: &wa::MessageKey, origin: &Origin, group: bool) -> bool {
    if group {
        key.participant
            .as_deref()
            .is_none_or(|p| user(p) == user(&origin.sender))
    } else {
        key.from_me != Some(false)
    }
}

/// Maps one decrypted message. Reactions, deletes and edits become their
/// own events; content Sup cannot show is skipped. View-once content never
/// leaves this function: only the notice does.
pub(crate) fn classify(origin: Origin, message: &wa::Message) -> Option<Event> {
    let base = message.get_base_message();
    let group = sup_protocol::is_group(&origin.chat);
    if let Some(reaction) = base.reaction_message.as_option() {
        let id = reaction.key.as_option()?.id.clone()?;
        return Some(Event::Reaction {
            chat: origin.chat,
            id,
            sender: origin.sender,
            sender_name: origin.sender_name,
            emoji: reaction.text.clone().unwrap_or_default(),
        });
    }
    if let Some(pin) = base.pin_in_chat_message.as_option() {
        use wa::message::pin_in_chat_message::Type;
        let id = pin
            .key
            .as_option()?
            .id
            .clone()
            .filter(|id| !id.is_empty())?;
        let pinned = match pin.r#type {
            Some(Type::PIN_FOR_ALL) => true,
            Some(Type::UNPIN_FOR_ALL) => false,
            _ => return None,
        };
        return Some(Event::Pinned {
            chat: origin.chat,
            id,
            pinned,
            ts: pin.sender_timestamp_ms.unwrap_or(origin.ts),
        });
    }
    if let Some(protocol) = base.protocol_message.as_option() {
        use wa::message::protocol_message::Type;
        if protocol.r#type == Some(Type::EPHEMERAL_SETTING) {
            let actor = if origin.from_me {
                sup_protocol::ME.to_owned()
            } else {
                origin.sender.clone()
            };
            let timer = protocol.ephemeral_expiration.unwrap_or_default();
            return Some(Event::Message(Incoming {
                id: origin.id,
                chat: origin.chat,
                chat_name: origin.chat_name,
                sender: origin.sender,
                sender_name: origin.sender_name,
                from_me: origin.from_me,
                ts: origin.ts,
                extra: Extra {
                    rich: Some(notice(
                        NoticeKind::Ephemeral,
                        actor,
                        vec![],
                        timer.to_string(),
                    )),
                    ..Default::default()
                },
                ..Default::default()
            }));
        }
        let key = protocol.key.as_option()?;
        let id = key.id.clone().filter(|id| !id.is_empty())?;
        return match protocol.r#type {
            // A group admin may delete anyone's message. In a DM only the
            // author may.
            Some(Type::REVOKE) if group || sender_wrote(key, &origin, group) => {
                Some(Event::Revoked {
                    chat: origin.chat,
                    id,
                })
            }
            Some(Type::MESSAGE_EDIT) if sender_wrote(key, &origin, group) => {
                // A caption edit sends the media message again; its new
                // text is the caption.
                let edited = protocol.edited_message.as_option()?;
                let text = if media(edited).is_some() {
                    edited
                        .get_caption()
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_owned()
                } else {
                    readable(edited)?
                };
                Some(Event::Edited {
                    chat: origin.chat,
                    id,
                    text,
                })
            }
            _ => None,
        };
    }
    let mut extra = extra(message);
    // A status reply quotes the status, which is in no chat. The header
    // shows it instead.
    let status_reply = extra.header.as_ref().is_some_and(|h| !h.channel);
    let quote = message
        .context_info()
        .and_then(|c| c.stanza_id.clone())
        .filter(|id| !id.is_empty() && !status_reply);
    let expires_at = origin
        .expiration
        .filter(|e| *e > 0)
        .map(|e| origin.ts + i64::from(e) * 1000);
    let view_once = message.is_view_once();
    // View-once files never leave this function: no handle, no thumbnail.
    let media = (!view_once).then(|| media(message)).flatten();
    let rich = (!view_once && media.is_none())
        .then(|| rich(message))
        .flatten();
    let text = if view_once {
        extra = Extra::default();
        String::new()
    } else if media.is_some() {
        message
            .get_caption()
            .map(str::trim)
            .unwrap_or_default()
            .to_owned()
    } else if let Some((rich, text)) = rich {
        extra.rich = Some(rich);
        text
    } else {
        readable(message)?
    };
    let incoming = Incoming {
        id: origin.id,
        chat: origin.chat,
        chat_name: origin.chat_name,
        sender: origin.sender,
        sender_name: origin.sender_name,
        from_me: origin.from_me,
        text,
        ts: origin.ts,
        quote,
        expires_at,
        view_once,
        media,
        extra,
    };
    Some(match hd_parent(message) {
        Some(of) if incoming.media.is_some() => Event::HdCopy {
            of,
            message: incoming,
        },
        _ => Event::Message(incoming),
    })
}

/// The standard copy an HD photo or video upgrades. WhatsApp links the
/// HD copy to it through the message's association.
pub(crate) fn hd_parent(message: &wa::Message) -> Option<String> {
    use wa::message_association::AssociationType as Kind;
    [message, message.get_base_message()]
        .into_iter()
        .filter_map(|m| m.message_context_info.as_option())
        .filter_map(|c| c.message_association.as_option())
        .find(|a| {
            matches!(
                a.association_type,
                Some(
                    Kind::HD_IMAGE_DUAL_UPLOAD
                        | Kind::HD_VIDEO_DUAL_UPLOAD
                        | Kind::HEVC_VIDEO_DUAL_UPLOAD
                )
            )
        })
        .and_then(|a| a.parent_message_key.as_option())
        .and_then(|k| k.id.clone())
        .filter(|id| !id.is_empty())
}

/// What the adapter keeps in memory to read later votes on a poll. The
/// engine keeps the same as a [`PollKey`] in the encrypted archive.
#[derive(Clone, Default)]
pub(crate) struct PollSecret {
    /// The poll's author as WhatsApp addressed them.
    pub creator: String,
    pub secret: Vec<u8>,
    pub options: Vec<String>,
}

impl PollSecret {
    pub fn of(message: &wa::Message, stored: Option<&[u8]>, creator: &str) -> Option<Self> {
        let (secret, options) = poll_secret(message, stored)?;
        Some(Self {
            creator: bare(creator),
            secret,
            options,
        })
    }

    /// The archive's form, for poll `id` in Sup's chat `chat`.
    pub fn key(&self, chat: &str, id: &str) -> PollKey {
        PollKey {
            chat: chat.to_owned(),
            id: id.to_owned(),
            creator: self.creator.clone(),
            secret: self.secret.clone(),
            options: self.options.clone(),
        }
    }
}

impl From<PollKey> for PollSecret {
    fn from(key: PollKey) -> Self {
        Self {
            creator: bare(&key.creator),
            secret: key.secret,
            options: key.options,
        }
    }
}

/// What a history sync chunk carries for Sup.
#[derive(Debug, Default)]
pub(crate) struct History {
    pub messages: Vec<Incoming>,
    pub push_names: Vec<Contact>,
    /// `(lid, pn)` pairs.
    pub aliases: Vec<(String, String)>,
    /// Poll votes and pins. They follow the messages they name.
    pub events: Vec<Event>,
    /// Poll keys, so votes on these polls can be read and cast.
    pub polls: Vec<PollKey>,
    /// Conversations in the chunk, for sync progress.
    pub chats: usize,
    /// The phone's unread count for each chat that has unread messages.
    pub unread: Vec<(String, u32)>,
    /// Chats the phone finished sending, with nothing older left on it.
    pub complete: Vec<String>,
}

/// Maps a history sync chunk to text messages, push names and aliases. `own` is our
/// phone-number JID, the sender of our own messages.
#[cfg(test)]
pub(crate) fn history(sync: &wa::HistorySync, own: &str) -> History {
    history_with(sync, &Own::new(own, ""))
}

/// [`history`] with both of our addresses, so notices about us say "You".
pub(crate) fn history_with(sync: &wa::HistorySync, me: &Own) -> History {
    let own = me.pn.as_str();
    let mut out = History::default();
    for conversation in &sync.conversations {
        let chat = prefer_pn(&conversation.id, conversation.pn_jid.as_deref());
        if skipped_chat(&chat) {
            continue;
        }
        let group = sup_protocol::is_group(&chat);
        let chat_name = conversation
            .name
            .clone()
            .or_else(|| conversation.display_name.clone())
            .unwrap_or_default();
        out.chats += 1;
        if let Some(count) = conversation.unread_count.filter(|&n| n > 0) {
            out.unread.push((chat.clone(), count));
        }
        // The chat's timer as the phone keeps it. A conversation that names
        // neither the timer nor when it was set says nothing.
        if conversation.ephemeral_expiration.is_some()
            || conversation.ephemeral_setting_timestamp.is_some()
        {
            out.events.push(Event::Timer {
                chat: chat.clone(),
                seconds: conversation.ephemeral_expiration.unwrap_or(0),
                ts: conversation
                    .ephemeral_setting_timestamp
                    .unwrap_or(0)
                    .saturating_mul(1000),
            });
        }
        if conversation.marked_as_unread == Some(true) {
            out.events.push(Event::ChatState {
                chat: chat.clone(),
                change: ChatChange::Read(false),
                ts: 0,
            });
        }
        {
            use wa::conversation::EndOfHistoryTransferType as End;
            if conversation.end_of_history_transfer == Some(true)
                && conversation.end_of_history_transfer_type
                    == Some(End::COMPLETE_AND_NO_MORE_MESSAGE_REMAIN_ON_PRIMARY)
            {
                out.complete.push(chat.clone());
            }
        }
        for item in &conversation.messages {
            let Some(info) = item.message.as_option() else {
                continue;
            };
            let Some(key) = info.key.as_option() else {
                continue;
            };
            let Some(id) = key.id.clone().filter(|id| !id.is_empty()) else {
                continue;
            };
            let from_me = key.from_me.unwrap_or(false);
            let author = info.participant.as_deref().or(key.participant.as_deref());
            let body = info.message.as_option();
            let sender = if from_me {
                bare(own)
            } else if group {
                match author {
                    Some(author) => bare(author),
                    None if body.is_none() => chat.clone(),
                    None => continue,
                }
            } else {
                chat.clone()
            };
            let ts = info
                .message_timestamp
                .and_then(|s| i64::try_from(s).ok())
                .unwrap_or_default()
                * 1000;
            let sender_name = if from_me {
                String::new()
            } else {
                info.push_name.clone().unwrap_or_default()
            };
            // A history item can carry a pin without a message body.
            if let Some(pin) = info.pin_in_chat.as_option()
                && let Some(target) = pin.key.as_option().and_then(|k| k.id.clone())
            {
                use wa::pin_in_chat::Type;
                let pinned = match pin.r#type {
                    Some(Type::PIN_FOR_ALL) => Some(true),
                    Some(Type::UNPIN_FOR_ALL) => Some(false),
                    _ => None,
                };
                if let Some(pinned) = pinned {
                    out.events.push(Event::Pinned {
                        chat: chat.clone(),
                        id: target,
                        pinned,
                        ts: pin.sender_timestamp_ms.unwrap_or(ts),
                    });
                }
            }
            let Some(message) = body else {
                let actor = match (from_me, author) {
                    (true, _) => own.to_owned(),
                    (false, Some(a)) => bare(a),
                    (false, None) if !group => chat.clone(),
                    _ => String::new(),
                };
                if let Some(rich) = stub(info, &actor, me) {
                    out.messages.push(Incoming {
                        id,
                        chat: chat.clone(),
                        chat_name: chat_name.clone(),
                        sender,
                        sender_name,
                        from_me,
                        ts,
                        extra: Extra {
                            rich: Some(rich),
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                }
                continue;
            };
            for update in &info.poll_updates {
                let Some(vote_key) = update.poll_update_message_key.as_option() else {
                    continue;
                };
                let Some(options) = poll_creation(message.get_base_message()).map(poll_options)
                else {
                    continue;
                };
                let voter = if vote_key.from_me == Some(true) {
                    sup_protocol::ME.to_owned()
                } else if group {
                    match vote_key.participant.as_deref() {
                        Some(p) => me.person(p),
                        None => continue,
                    }
                } else {
                    chat.clone()
                };
                let hashes = update
                    .vote
                    .as_option()
                    .map(|v| v.selected_options.clone())
                    .unwrap_or_default();
                out.events.push(Event::PollVote {
                    chat: chat.clone(),
                    id: id.clone(),
                    voter,
                    options: vote_names(&hashes, &options),
                    ts: update.sender_timestamp_ms.unwrap_or(ts),
                });
            }
            // History carries event answers already opened, like votes.
            for answer in &info.event_responses {
                let Some(answer_key) = answer.event_response_message_key.as_option() else {
                    continue;
                };
                let Some(response) = answer
                    .event_response_message
                    .as_option()
                    .and_then(|a| rsvp(a.response))
                else {
                    continue;
                };
                let responder = if answer_key.from_me == Some(true) {
                    sup_protocol::ME.to_owned()
                } else if group {
                    match answer_key.participant.as_deref() {
                        Some(p) => me.person(p),
                        None => continue,
                    }
                } else {
                    chat.clone()
                };
                out.events.push(Event::EventResponse {
                    chat: chat.clone(),
                    id: id.clone(),
                    responder,
                    response,
                    ts: answer.timestamp_ms.unwrap_or(ts),
                });
            }
            let creator = if from_me {
                own.to_owned()
            } else {
                author.map(bare).unwrap_or_else(|| chat.clone())
            };
            if let Some(secret) = PollSecret::of(message, info.message_secret.as_deref(), &creator)
            {
                out.polls.push(secret.key(&chat, &id));
            }
            let expiration = message
                .get_ephemeral_expiration()
                .or(info.ephemeral_duration)
                .or(conversation.ephemeral_expiration);
            let origin = Origin {
                id,
                chat: chat.clone(),
                chat_name: chat_name.clone(),
                sender,
                sender_name,
                from_me,
                ts,
                expiration,
            };
            match classify(origin, message) {
                Some(Event::Message(m)) => out.messages.push(m),
                // After the pages, so the standard copy is stored first.
                Some(event @ (Event::Pinned { .. } | Event::HdCopy { .. })) => {
                    out.events.push(event)
                }
                _ => {}
            }
        }
    }
    out.push_names = history_push_names(sync);
    out.aliases = history_aliases(sync);
    out
}

/// Splits messages into history pages. Only the final page of the final
/// chunk carries `last`.
pub(crate) fn pages(messages: Vec<Incoming>, final_chunk: bool) -> Vec<Event> {
    if messages.is_empty() {
        return if final_chunk {
            vec![Event::History {
                messages,
                last: true,
            }]
        } else {
            vec![]
        };
    }
    let count = messages.len().div_ceil(PAGE);
    let mut iter = messages.into_iter();
    (0..count)
        .map(|i| Event::History {
            messages: iter.by_ref().take(PAGE).collect(),
            last: final_chunk && i + 1 == count,
        })
        .collect()
}

/// An address-book name from app state. A LID-keyed contact uses its phone
/// number when the action carries one.
pub(crate) fn contact(jid: &str, action: &wa::sync_action_value::ContactAction) -> Option<Contact> {
    let name = action
        .full_name
        .as_deref()
        .or(action.first_name.as_deref())
        .map(str::trim)
        .filter(|n| !n.is_empty())?;
    let jid = prefer_pn(jid, action.pn_jid.as_deref());
    (!skipped_chat(&jid)).then(|| Contact {
        jid,
        name: name.to_owned(),
    })
}

/// An `(lid, pn)` pair when one address is an LID and the other a phone
/// number, in either order. Devices and agents are dropped.
pub(crate) fn alias(a: &str, b: &str) -> Option<(String, String)> {
    let (a, b) = (bare(a), bare(b));
    let pn = |j: &str| j.ends_with("@s.whatsapp.net") && !user(j).is_empty();
    let lid = |j: &str| j.ends_with("@lid") && !user(j).is_empty();
    if lid(&a) && pn(&b) {
        Some((a, b))
    } else if pn(&a) && lid(&b) {
        Some((b, a))
    } else {
        None
    }
}

/// Every LID and phone-number pair a history sync chunk names: the bulk
/// mapping list and each conversation's two addresses.
pub(crate) fn history_aliases(sync: &wa::HistorySync) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = sync
        .phone_number_to_lid_mappings
        .iter()
        .filter_map(|m| alias(m.lid_jid.as_deref()?, m.pn_jid.as_deref()?))
        .collect();
    for c in &sync.conversations {
        for other in [c.pn_jid.as_deref(), c.lid_jid.as_deref()]
            .into_iter()
            .flatten()
        {
            if let Some(pair) = alias(&c.id, other) {
                out.push(pair);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Push names from a history sync chunk. They are kept apart from address
/// book names, which they never replace.
pub(crate) fn history_push_names(sync: &wa::HistorySync) -> Vec<Contact> {
    sync.pushnames
        .iter()
        .filter_map(|push| {
            let jid = push.id.as_deref()?;
            let name = push.pushname.as_deref()?.trim();
            (!name.is_empty() && !skipped_chat(jid)).then(|| Contact {
                jid: bare(jid),
                name: name.to_owned(),
            })
        })
        .collect()
}

/// A chat address from app state, or `None` for chats Sup skips.
fn state_chat(jid: &str) -> Option<String> {
    let chat = bare(jid);
    (!skipped_chat(&chat) && chat.contains('@')).then_some(chat)
}

/// Milliseconds from a timestamp that WhatsApp sends in seconds or
/// milliseconds, depending on the field.
fn millis(value: i64) -> i64 {
    if value.abs() < 100_000_000_000 {
        value * 1000
    } else {
        value
    }
}

/// The end of a message range: messages up to this time are affected.
fn range_end(range: Option<&wa::sync_action_value::SyncActionMessageRange>) -> Option<i64> {
    range
        .and_then(|r| r.last_message_timestamp)
        .filter(|t| *t > 0)
        .map(millis)
}

fn chat_state(jid: &str, change: ChatChange, ts: i64) -> Option<Event> {
    Some(Event::ChatState {
        chat: state_chat(jid)?,
        change,
        ts,
    })
}

/// Standard base64 with padding, as WhatsApp writes sticker file hashes.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Base64 back to bytes. Accepts the URL-safe alphabet too.
fn unbase64(text: &str) -> Option<Vec<u8>> {
    let value = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let symbols: Vec<u8> = text.trim_end_matches('=').bytes().collect();
    if symbols.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(symbols.len() * 3 / 4);
    for chunk in symbols.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        for i in 0..chunk.len() - 1 {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
}

/// A favorite sticker change synced from another device. WhatsApp names
/// the sticker by the base64 SHA-256 of its file; Sup uses lowercase hex.
/// The action carries what the download needs.
pub(crate) fn favorite_sticker(
    filehash: &str,
    action: &wa::sync_action_value::StickerAction,
    ts: i64,
) -> Option<Event> {
    let sha = unbase64(filehash).filter(|s| s.len() == 32)?;
    let favorite = action.is_favorite?;
    let handle = match action.media_key.as_deref() {
        Some(key) if key.len() == 32 => format!(
            "{HANDLE_V1}|sticker|{}|{}|{}|{}|{}",
            action
                .direct_path
                .as_deref()
                .filter(|p| !p.contains('|'))
                .unwrap_or_default(),
            hex(key),
            hex(&sha),
            hex(action.file_enc_sha256.as_deref().unwrap_or_default()),
            action.file_length.unwrap_or_default()
        ),
        _ => String::new(),
    };
    Some(Event::StickerFavorite {
        hash: hex(&sha),
        media: MediaInfo {
            kind: MediaKind::Sticker,
            mime: action
                .mimetype
                .clone()
                .unwrap_or_else(|| "image/webp".into()),
            size: action.file_length.unwrap_or_default(),
            width: action.width.unwrap_or_default(),
            height: action.height.unwrap_or_default(),
            handle,
            ..Default::default()
        },
        favorite,
        ts,
    })
}

/// The `favoriteSticker` action for a change made on this PC, with its
/// index argument: the base64 file hash. WhatsApp Web sends a `Set` either
/// way; `isFavorite` says which. The media fields let other devices fetch
/// a new favorite.
pub(crate) fn sticker_action(
    hash: &str,
    media: &MediaInfo,
    favorite: bool,
    now_ms: i64,
) -> Result<(String, wa::SyncActionValue), String> {
    let sha = unhex(hash)
        .filter(|s| s.len() == 32)
        .ok_or_else(|| DAMAGED.to_string())?;
    let mut action = wa::sync_action_value::StickerAction::default();
    if let Ok(file) = file_ref(&media.handle) {
        if file.sha != sha {
            return Err(DAMAGED.to_string());
        }
        action.direct_path = (!file.path.is_empty()).then(|| file.path.clone());
        action.media_key = Some(file.key.clone());
        action.file_enc_sha256 = (!file.enc.is_empty()).then(|| file.enc.clone());
        action.file_length = Some(if file.len > 0 { file.len } else { media.size });
    } else if favorite {
        // Other devices could not fetch the file.
        return Err(DAMAGED.to_string());
    }
    action.mimetype = Some(if media.mime.is_empty() {
        "image/webp".into()
    } else {
        media.mime.clone()
    });
    action.width = (media.width > 0).then_some(media.width);
    action.height = (media.height > 0).then_some(media.height);
    action.is_favorite = Some(favorite);
    let mut value = wa::SyncActionValue::default();
    value.sticker_action = whatsapp_rust::waproto::protobuf::MessageField::some(action);
    value.timestamp = Some(now_ms);
    Ok((base64(&sha), value))
}

/// WhatsApp's `ListType` numbers Sup reads.
const LIST_NONE: i32 = 0;
const LIST_PREDEFINED: i32 = 4;
const LIST_CUSTOM: i32 = 5;
/// The ID whatsapp-rust gives its own Meta AI list.
const META_AI_LIST: &str = "__meta_ai_list__";

/// A chat list's definition from another device (`label_edit`). User lists
/// and legacy labels without a type show; WhatsApp Business's predefined
/// labels show as business labels; Unread, Groups, Favorites, inactive and
/// system lists are kept but hidden.
pub(crate) fn list_edit(
    id: &str,
    action: &wa::sync_action_value::LabelEditAction,
    ts: i64,
) -> Option<Event> {
    use whatsapp_rust::waproto::protobuf::Enumeration as _;
    if id.is_empty() {
        return None;
    }
    let list_type = action.r#type.map(|t| t.to_i32());
    let predefined = action.predefined_id;
    let kind = match (list_type, predefined) {
        _ if id == META_AI_LIST || action.is_active == Some(false) => ListKind::Hidden,
        (Some(LIST_CUSTOM), _) => ListKind::Custom,
        (None | Some(LIST_NONE), None) => ListKind::Custom,
        (None | Some(LIST_NONE) | Some(LIST_PREDEFINED), Some(_)) => ListKind::Business,
        _ => ListKind::Hidden,
    };
    Some(Event::List {
        id: id.to_owned(),
        name: action.name.clone().unwrap_or_default(),
        color: action.color.unwrap_or_default(),
        kind,
        predefined: predefined.unwrap_or(-1),
        list_type: list_type.unwrap_or(-1),
        order: action.order_index.unwrap_or_default(),
        deleted: action.deleted.unwrap_or(false),
        ts,
    })
}

/// A chat put in a list or taken out on another device (`label_jid`).
pub(crate) fn list_chat(
    id: &str,
    chat: &str,
    action: &wa::sync_action_value::LabelAssociationAction,
    ts: i64,
) -> Option<Event> {
    let chat = bare(chat);
    if id.is_empty() || skipped_chat(&chat) {
        return None;
    }
    Some(Event::ListChat {
        id: id.to_owned(),
        chat,
        on: action.labeled?,
        ts,
    })
}

/// The whole list of favorite chats from another device (`favorites`).
pub(crate) fn favorites(action: &wa::sync_action_value::FavoritesAction, ts: i64) -> Event {
    let chats = action
        .favorites
        .iter()
        .filter_map(|f| f.id.as_deref())
        .map(bare)
        .filter(|c| !skipped_chat(c))
        .collect();
    Event::Favorites { chats, ts }
}

/// A quick reply from another device (`quick_reply`). A deletion is a set
/// with `deleted`; anything else needs a shortcut and a message, as WhatsApp
/// Web requires.
pub(crate) fn quick_reply(
    id: &str,
    action: &wa::sync_action_value::QuickReplyAction,
    ts: i64,
) -> Option<Event> {
    let deleted = action.deleted.unwrap_or(false);
    let shortcut = action.shortcut.clone().unwrap_or_default();
    let message = action.message.clone().unwrap_or_default();
    if id.is_empty() || (!deleted && (shortcut.is_empty() || message.is_empty())) {
        return None;
    }
    Some(Event::QuickReply {
        reply: sup_protocol::QuickReply {
            id: id.to_owned(),
            shortcut,
            message,
            keywords: action.keywords.clone(),
            count: action.count.unwrap_or_default().max(0),
            deleted,
        },
        ts,
    })
}

/// A sticker removed from the recent list on another device
/// (`removeRecentSticker`). Entries sent up to `lastStickerSentTs` go; WhatsApp
/// Web drops the entry whatever its time when the field is missing, so Sup
/// takes the change's own time then. whatsapp-rust's tests carry
/// milliseconds; a value that reads as seconds is scaled.
pub(crate) fn recent_removed(
    filehash: &str,
    action: &wa::sync_action_value::RemoveRecentStickerAction,
    ts: i64,
) -> Option<Event> {
    let sha = unbase64(filehash).filter(|s| s.len() == 32)?;
    let until = match action.last_sticker_sent_ts {
        Some(t) if t > 0 && t < 100_000_000_000 => t * 1000,
        Some(t) if t > 0 => t,
        _ => ts,
    };
    Some(Event::RecentStickerRemoved {
        hash: hex(&sha),
        until,
    })
}

/// The definition `label_edit` carries for a list made or changed in Sup,
/// as whatsapp-rust's `Labels::write_label` builds it. A list Sup made is a
/// custom list.
pub(crate) fn chat_label(
    id: &str,
    name: &str,
    color: i32,
    predefined: i32,
    list_type: i32,
    order: i32,
) -> whatsapp_rust::ChatLabel {
    let mut label = if list_type < 0 && predefined < 0 {
        whatsapp_rust::ChatLabel::custom(id, name)
    } else {
        let mut l = whatsapp_rust::ChatLabel::new(id, name);
        l.list_type = (list_type >= 0).then_some(list_type);
        l.predefined_id = (predefined >= 0).then_some(predefined);
        l.is_active = Some(true);
        l
    };
    label.color = Some(color);
    label.order_index = Some(order);
    label
}

/// The `favorites` value for the whole list, as WhatsApp Web sends it.
pub(crate) fn favorites_value(chats: &[String], now_ms: i64) -> wa::SyncActionValue {
    let mut action = wa::sync_action_value::FavoritesAction::default();
    action.favorites = chats
        .iter()
        .map(|c| {
            let mut f = wa::sync_action_value::favorites_action::Favorite::default();
            f.id = Some(c.clone());
            f
        })
        .collect();
    let mut value = wa::SyncActionValue::default();
    value.favorites_action = whatsapp_rust::waproto::protobuf::MessageField::some(action);
    value.timestamp = Some(now_ms);
    value
}

/// The `removeRecentSticker` index part and value for file `hash`, in
/// lowercase hex. `last_sent` is in Unix milliseconds.
pub(crate) fn unrecent_value(
    hash: &str,
    last_sent: i64,
    now_ms: i64,
) -> Result<(String, wa::SyncActionValue), String> {
    let sha = unhex(hash)
        .filter(|s| s.len() == 32)
        .ok_or_else(|| DAMAGED.to_string())?;
    let mut action = wa::sync_action_value::RemoveRecentStickerAction::default();
    action.last_sticker_sent_ts = Some(last_sent);
    let mut value = wa::SyncActionValue::default();
    value.remove_recent_sticker_action =
        whatsapp_rust::waproto::protobuf::MessageField::some(action);
    value.timestamp = Some(now_ms);
    Ok((base64(&sha), value))
}

pub(crate) fn archived(
    jid: &str,
    action: &wa::sync_action_value::ArchiveChatAction,
    ts: i64,
) -> Option<Event> {
    chat_state(jid, ChatChange::Archive(action.archived?), ts)
}

pub(crate) fn pinned(
    jid: &str,
    action: &wa::sync_action_value::PinAction,
    ts: i64,
) -> Option<Event> {
    chat_state(jid, ChatChange::Pin(action.pinned?), ts)
}

/// Muted until a time, until changed (-1), or unmuted (0).
pub(crate) fn muted(
    jid: &str,
    action: &wa::sync_action_value::MuteAction,
    ts: i64,
) -> Option<Event> {
    let until = match (action.muted?, action.mute_end_timestamp) {
        (false, _) => 0,
        (true, Some(end)) if end > 0 => millis(end),
        (true, _) => -1,
    };
    chat_state(jid, ChatChange::Mute(until), ts)
}

pub(crate) fn marked_read(
    jid: &str,
    action: &wa::sync_action_value::MarkChatAsReadAction,
    ts: i64,
) -> Option<Event> {
    chat_state(jid, ChatChange::Read(action.read?), ts)
}

pub(crate) fn cleared(
    jid: &str,
    action: &wa::sync_action_value::ClearChatAction,
    ts: i64,
) -> Option<Event> {
    let until = range_end(action.message_range.as_option());
    chat_state(jid, ChatChange::Clear { until }, ts)
}

pub(crate) fn deleted(
    jid: &str,
    action: &wa::sync_action_value::DeleteChatAction,
    ts: i64,
) -> Option<Event> {
    let until = range_end(action.message_range.as_option());
    chat_state(jid, ChatChange::Delete { until }, ts)
}

pub(crate) fn starred(
    chat: &str,
    id: &str,
    action: &wa::sync_action_value::StarAction,
) -> Option<Event> {
    Some(Event::Starred {
        chat: state_chat(chat)?,
        id: Some(id).filter(|i| !i.is_empty())?.to_owned(),
        starred: action.starred?,
    })
}

pub(crate) fn deleted_for_me(chat: &str, id: &str) -> Option<Event> {
    Some(Event::DeletedForMe {
        chat: state_chat(chat)?,
        id: Some(id).filter(|i| !i.is_empty())?.to_owned(),
    })
}

/// Sup's role name for a group participant.
pub(crate) fn role(admin: bool) -> &'static str {
    if admin { "admin" } else { "member" }
}

/// How a library event ends the connection, if it does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum End {
    /// The server will not serve this session now. Sup stops reconnecting.
    Blocked(String),
    /// The phone removed this device.
    LoggedOut,
    /// The connection dropped. Sup's engine reconnects with its own backoff.
    Dropped,
}

fn span(d: Duration) -> String {
    let mins = d.as_secs().div_ceil(60);
    match mins {
        0..=1 => "a minute".into(),
        2..=59 => format!("{mins} minutes"),
        60..=1439 => {
            let hours = mins.div_ceil(60);
            if hours == 1 {
                "an hour".into()
            } else {
                format!("{hours} hours")
            }
        }
        _ => {
            let days = mins.div_ceil(1440);
            if days == 1 {
                "a day".into()
            } else {
                format!("{days} days")
            }
        }
    }
}

/// Maps terminal library events. Everything else returns `None`.
/// `Disconnected` is not here: whether it ends the link depends on state.
pub(crate) fn terminal(event: &WaEvent) -> Option<End> {
    Some(match event {
        WaEvent::LoggedOut(_) => End::LoggedOut,
        WaEvent::TemporaryBan(ban) => End::Blocked(format!(
            "WhatsApp banned this account for {}: {}. Sup will not reconnect.",
            span(ban.expire),
            ban.code
        )),
        WaEvent::StreamReplaced(_) => End::Blocked(
            "Another WhatsApp Web session replaced this one. Sup will not reconnect.".into(),
        ),
        WaEvent::ClientOutdated(_) => End::Blocked(
            "WhatsApp says this client version is outdated. Update Sup before linking again."
                .into(),
        ),
        WaEvent::PairingQrCodesExhausted(_) => {
            End::Blocked("The QR codes expired before a phone scanned one. Link again.".into())
        }
        WaEvent::QrScannedWithoutMultidevice(_) => End::Blocked(
            "The phone does not support linked devices. Update WhatsApp on the phone.".into(),
        ),
        WaEvent::PairError(e) => End::Blocked(format!("Linking failed: {}.", e.error)),
        WaEvent::ConnectFailure(f) => connect_failure(f.reason),
        // The server rate limited this session. Reconnecting on Sup's short
        // backoff would add to it, so stop and let the user retry later.
        WaEvent::StreamError(e) if e.code == "429" => End::Blocked(
            "WhatsApp is rate limiting this session. Wait a while, then reconnect.".into(),
        ),
        _ => return None,
    })
}

/// A `<failure>` at connect. Only server trouble is worth a reconnect.
pub(crate) fn connect_failure(reason: ConnectFailureReason) -> End {
    match reason {
        r if r.is_logged_out() => End::LoggedOut,
        r if r.should_reconnect() => End::Dropped,
        ConnectFailureReason::TempBanned => {
            End::Blocked("WhatsApp temporarily banned this account. Sup will not reconnect.".into())
        }
        ConnectFailureReason::ClientOutdated | ConnectFailureReason::BadUserAgent => End::Blocked(
            "WhatsApp says this client version is outdated. Update Sup before linking again."
                .into(),
        ),
        other => End::Blocked(format!(
            "WhatsApp refused the connection ({}). Sup will not reconnect.",
            failure_code(other)
        )),
    }
}

fn failure_code(reason: ConnectFailureReason) -> String {
    match reason {
        ConnectFailureReason::Generic => "400".into(),
        ConnectFailureReason::CatExpired => "413".into(),
        ConnectFailureReason::CatInvalid => "414".into(),
        ConnectFailureReason::NotFound => "415".into(),
        ConnectFailureReason::ClientUnknown => "418".into(),
        ConnectFailureReason::Experimental => "501".into(),
        ConnectFailureReason::Unknown(code) => code.to_string(),
        other => format!("{other:?}"),
    }
}

/// Receipts for our messages, one event per message. A direct chat's
/// receipt comes from the other person; a group's names the member as its
/// participant. A phone number wins over a LID, as for senders.
///
/// `read-self` and `played-self` come from this account's other devices.
/// A play there marks the voice note played here; a read is already
/// covered by synced chat state. Deliveries to our own devices say nothing
/// about the recipient, so they are dropped. `inactive` is a delivery to a
/// phone in the background and counts as delivered.
pub(crate) fn receipt(r: &wacore::types::events::Receipt, own: &Own) -> Vec<Event> {
    use wacore::types::presence::ReceiptType as T;
    let source = &r.source;
    let raw_chat = source.chat.to_non_ad_string();
    if skipped_chat(&raw_chat) {
        return vec![];
    }
    let group = sup_protocol::is_group(&raw_chat);
    let alt = source.sender_alt.as_ref().map(|j| j.to_non_ad_string());
    let from = prefer_pn(&source.sender.to_non_ad_string(), alt.as_deref());
    let chat = if group {
        bare(&raw_chat)
    } else {
        prefer_pn(&raw_chat, alt.as_deref())
    };
    let ids = r.message_ids.iter().map(|id| id.as_str().to_owned());
    // Our own device read or played messages. The library names the peer's
    // thread as the chat, and `sender_alt` is our own number, so it must not
    // pick the chat.
    let own_chat = if group { chat.clone() } else { bare(&raw_chat) };
    let status = match r.r#type {
        T::PlayedSelf => {
            return vec![Event::Played {
                chat: own_chat,
                ids: ids.collect(),
            }];
        }
        T::ReadSelf => {
            return vec![Event::ReadElsewhere {
                chat: own_chat,
                ids: ids.collect(),
                ts: r.timestamp.as_millis(),
            }];
        }
        T::Delivered | T::Inactive => sup_protocol::Receipt::Delivered,
        T::Read => sup_protocol::Receipt::Read,
        T::Played => sup_protocol::Receipt::Played,
        _ => return vec![],
    };
    if source.is_from_me || own.person(&from) == sup_protocol::ME {
        return vec![];
    }
    let ts = r.timestamp.as_millis();
    ids.map(|id| Event::Receipt {
        chat: chat.clone(),
        id,
        from: from.clone(),
        status,
        ts,
    })
    .collect()
}

/// A subscribed person's presence. Their LID or number stays as sent; the
/// engine finds the chat it belongs to.
pub(crate) fn presence(update: &wacore::types::events::PresenceUpdate) -> Event {
    use whatsapp_rust::PresenceStatus;
    Event::Presence {
        jid: update.from.to_non_ad_string(),
        online: update.status == PresenceStatus::Available,
        last_seen: update.last_seen.map(|t| t.as_millis()),
    }
}

/// Someone typing, recording or stopping in a chat. Status and broadcast
/// chats are skipped, as for messages.
pub(crate) fn typing(update: &wacore::types::events::ChatPresenceUpdate) -> Option<Event> {
    let source = &update.source;
    let chat = source.chat.to_non_ad_string();
    if skipped_chat(&chat) || source.is_from_me {
        return None;
    }
    Some(Event::Typing {
        chat,
        sender: source.sender.to_non_ad_string(),
        activity: activity(update.state),
    })
}

pub(crate) fn activity(state: whatsapp_rust::ChatActivity) -> sup_protocol::Activity {
    use sup_protocol::Activity;
    use whatsapp_rust::ChatActivity;
    match state {
        ChatActivity::Typing => Activity::Typing,
        ChatActivity::RecordingAudio => Activity::Recording,
        _ => Activity::Idle,
    }
}

pub(crate) fn chat_activity(activity: sup_protocol::Activity) -> whatsapp_rust::ChatActivity {
    use sup_protocol::Activity;
    use whatsapp_rust::ChatActivity;
    match activity {
        Activity::Typing => ChatActivity::Typing,
        Activity::Recording => ChatActivity::RecordingAudio,
        Activity::Idle => ChatActivity::Idle,
    }
}

#[cfg(test)]
mod tests {

    fn wa_receipt(
        chat: &str,
        sender: &str,
        alt: Option<&str>,
        kind: wacore::types::presence::ReceiptType,
        ids: &[&str],
    ) -> wacore::types::events::Receipt {
        use wacore::types::message::MessageSource;
        wacore::types::events::Receipt::builder()
            .message_ids(ids.iter().map(|i| (*i).into()).collect())
            .source(MessageSource {
                chat: chat.parse().unwrap(),
                sender: sender.parse().unwrap(),
                sender_alt: alt.map(|a| a.parse().unwrap()),
                ..Default::default()
            })
            .timestamp(wacore::time::from_secs(1_700_000_000).unwrap())
            .r#type(kind)
            .offline(false)
            .build()
    }

    #[test]
    fn receipts_name_each_recipient_and_drop_our_own_devices() {
        use sup_protocol::Receipt as R;
        use wacore::types::presence::ReceiptType as T;
        let own = Own::new("15550001@s.whatsapp.net", "900001@lid");
        let one = |e: &Event| match e {
            Event::Receipt {
                chat,
                id,
                from,
                status,
                ts,
            } => (chat.clone(), id.clone(), from.clone(), *status, *ts),
            other => panic!("expected a receipt, got {other:?}"),
        };
        // A direct chat: the other person, by phone number over LID.
        let dm = receipt(
            &wa_receipt(
                "900002@lid",
                "900002:3@lid",
                Some("15550002@s.whatsapp.net"),
                T::Read,
                &["3EB0A", "3EB0B"],
            ),
            &own,
        );
        assert_eq!(dm.len(), 2, "one event per message in the list");
        assert_eq!(
            one(&dm[1]),
            (
                "15550002@s.whatsapp.net".into(),
                "3EB0B".into(),
                "15550002@s.whatsapp.net".into(),
                R::Read,
                1_700_000_000_000
            )
        );
        // A group: the member who played it, the group as the chat.
        let played = receipt(
            &wa_receipt("120363@g.us", "900003@lid", None, T::Played, &["3EB0C"]),
            &own,
        );
        assert_eq!(
            one(&played[0]),
            (
                "120363@g.us".into(),
                "3EB0C".into(),
                "900003@lid".into(),
                R::Played,
                1_700_000_000_000
            )
        );
        let delivered = receipt(
            &wa_receipt(
                "120363@g.us",
                "15550004:2@s.whatsapp.net",
                None,
                T::Inactive,
                &["3EB0D"],
            ),
            &own,
        );
        assert_eq!(one(&delivered[0]).3, R::Delivered);
        assert_eq!(one(&delivered[0]).2, "15550004@s.whatsapp.net");
        // Our own devices' deliveries, retries and server errors say
        // nothing about the recipient.
        for (sender, kind) in [
            ("15550001:4@s.whatsapp.net", T::Delivered),
            ("900001:4@lid", T::Read),
            ("15550002@s.whatsapp.net", T::Retry),
            ("15550002@s.whatsapp.net", T::Sender),
        ] {
            let events = receipt(
                &wa_receipt(
                    "15550002@s.whatsapp.net",
                    sender,
                    None,
                    kind.clone(),
                    &["x"],
                ),
                &own,
            );
            assert!(events.is_empty(), "{kind:?} from {sender} maps to nothing");
        }
        // Status updates are not chats.
        assert!(
            receipt(
                &wa_receipt(
                    "status@broadcast",
                    "15550002@s.whatsapp.net",
                    None,
                    T::Read,
                    &["s"]
                ),
                &own
            )
            .is_empty()
        );
    }

    #[test]
    fn a_play_on_another_device_marks_the_voice_note_played() {
        use wacore::types::presence::ReceiptType as T;
        let own = Own::new("15550001@s.whatsapp.net", "");
        assert_eq!(
            receipt(
                &wa_receipt(
                    "15550002@s.whatsapp.net",
                    "15550001:2@s.whatsapp.net",
                    None,
                    T::PlayedSelf,
                    &["3EB0E"]
                ),
                &own
            ),
            [Event::Played {
                chat: "15550002@s.whatsapp.net".into(),
                ids: vec!["3EB0E".into()]
            }]
        );
    }

    #[test]
    fn a_read_on_another_device_names_the_peer_chat() {
        use wacore::types::presence::ReceiptType as T;
        let own = Own::new("15550001@s.whatsapp.net", "900001@lid");
        // The chat is the peer's LID. Our own number as the alternate must
        // not become the chat.
        assert_eq!(
            receipt(
                &wa_receipt(
                    "900002@lid",
                    "900001:2@lid",
                    Some("15550001@s.whatsapp.net"),
                    T::ReadSelf,
                    &["3EB0F", "3EB10"]
                ),
                &own
            ),
            [Event::ReadElsewhere {
                chat: "900002@lid".into(),
                ids: vec!["3EB0F".into(), "3EB10".into()],
                ts: 1_700_000_000_000,
            }]
        );
        let played = receipt(
            &wa_receipt(
                "900002@lid",
                "900001:2@lid",
                Some("15550001@s.whatsapp.net"),
                T::PlayedSelf,
                &["3EB11"],
            ),
            &own,
        );
        assert_eq!(
            played,
            [Event::Played {
                chat: "900002@lid".into(),
                ids: vec!["3EB11".into()]
            }]
        );
        // In a group the group is the chat.
        assert_eq!(
            receipt(
                &wa_receipt("120363@g.us", "900001:2@lid", None, T::ReadSelf, &["3EB12"]),
                &own
            ),
            [Event::ReadElsewhere {
                chat: "120363@g.us".into(),
                ids: vec!["3EB12".into()],
                ts: 1_700_000_000_000,
            }]
        );
    }

    #[test]
    fn favorite_stickers_map_both_ways() {
        use super::*;
        let sha: Vec<u8> = (0..32).collect();
        let b64 = base64(&sha);
        assert_eq!(b64, "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=");
        assert_eq!(unbase64(&b64), Some(sha.clone()));
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(unbase64("YWI="), Some(b"ab".to_vec()));
        assert_eq!(unbase64("Y"), None);
        // In from the phone.
        let mut action = wa::sync_action_value::StickerAction::default();
        action.direct_path = Some("/v/t62.15575-24/sticker.enc".into());
        action.media_key = Some(vec![7; 32]);
        action.file_enc_sha256 = Some(vec![9; 32]);
        action.file_length = Some(4321);
        action.width = Some(512);
        action.height = Some(512);
        action.is_favorite = Some(true);
        let Some(Event::StickerFavorite {
            hash,
            media,
            favorite,
            ts,
        }) = favorite_sticker(&b64, &action, 77)
        else {
            panic!("a favorite");
        };
        assert_eq!(hash, hex(&sha));
        assert!(favorite);
        assert_eq!(ts, 77);
        assert_eq!((media.width, media.height, media.size), (512, 512, 4321));
        assert_eq!(media.mime, "image/webp");
        let file = file_ref(&media.handle).unwrap();
        assert_eq!(file.sha, sha);
        assert!(file.direct());
        // Without isFavorite the direction is unknown, as WhatsApp Web says.
        action.is_favorite = None;
        assert!(favorite_sticker(&b64, &action, 77).is_none());
        assert!(favorite_sticker("short", &action, 77).is_none());
        // Out again: the same fields and the base64 index.
        let (index, value) = sticker_action(&hash, &media, true, 1_000).unwrap();
        assert_eq!(index, b64);
        assert_eq!(value.timestamp, Some(1_000));
        let out = value.sticker_action.as_option().unwrap();
        assert_eq!(out.is_favorite, Some(true));
        assert_eq!(out.media_key.as_deref(), Some(&[7u8; 32][..]));
        assert_eq!(
            out.direct_path.as_deref(),
            Some("/v/t62.15575-24/sticker.enc")
        );
        assert_eq!(out.file_length, Some(4321));
        // An unfavorite needs no handle; a favorite does.
        let bare = MediaInfo::default();
        assert!(sticker_action(&hash, &bare, false, 1).is_ok());
        assert!(sticker_action(&hash, &bare, true, 1).is_err());
        // A handle for another file is refused.
        assert!(sticker_action(&"0".repeat(64), &media, true, 1).is_err());
    }

    #[test]
    fn presence_and_chat_states_map_both_ways() {
        use sup_protocol::Activity;
        use wacore::types::events::PresenceUpdate;
        use whatsapp_rust::{ChatActivity, PresenceStatus};
        let from: whatsapp_rust::Jid = "15550100@s.whatsapp.net".parse().unwrap();
        let online = PresenceUpdate::builder()
            .from(from.clone())
            .status(PresenceStatus::Available)
            .build();
        assert_eq!(
            presence(&online),
            Event::Presence {
                jid: "15550100@s.whatsapp.net".into(),
                online: true,
                last_seen: None
            }
        );
        let away = PresenceUpdate::builder()
            .from(from)
            .status(PresenceStatus::Unavailable)
            .maybe_last_seen(wacore::time::from_secs(1_700_000_000))
            .build();
        assert!(matches!(
            presence(&away),
            Event::Presence {
                online: false,
                last_seen: Some(1_700_000_000_000),
                ..
            }
        ));
        for a in [Activity::Typing, Activity::Recording, Activity::Idle] {
            assert_eq!(activity(chat_activity(a)), a);
        }
        assert_eq!(activity(ChatActivity::RecordingAudio), Activity::Recording);
    }
    use super::*;
    use wacore::proto_helpers::MessageBuilderExt;
    use wacore::types::events::{
        ClientOutdated, ConnectFailure, PairingQrCodesExhausted, StreamError, StreamReplaced,
        TempBanReason, TemporaryBan,
    };
    use whatsapp_rust::protobuf::MessageField;

    const ALICE: &str = "15550001111@s.whatsapp.net";
    const BOB: &str = "15550002222@s.whatsapp.net";
    const ME: &str = "15550009999@s.whatsapp.net";
    const GROUP: &str = "120363000000000001@g.us";

    fn origin(chat: &str, sender: &str) -> Origin {
        Origin {
            id: "3EB0AAAA".into(),
            chat: chat.into(),
            sender: sender.into(),
            sender_name: "Alice".into(),
            ts: 1_700_000_000_000,
            ..Default::default()
        }
    }

    fn key(id: &str, from_me: Option<bool>, participant: Option<&str>) -> wa::MessageKey {
        let mut key = wa::MessageKey::default();
        key.id = Some(id.into());
        key.from_me = from_me;
        key.participant = participant.map(str::to_owned);
        key
    }

    fn message(event: Option<Event>) -> Incoming {
        match event {
            Some(Event::Message(m)) => m,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn plain_text_becomes_a_message() {
        let m = message(classify(
            origin(ALICE, ALICE),
            &wa::Message::text("مرحبا hi"),
        ));
        assert_eq!(m.text, "مرحبا hi");
        assert_eq!(m.id, "3EB0AAAA");
        assert_eq!(m.chat, ALICE);
        assert_eq!(m.sender_name, "Alice");
        assert_eq!(m.ts, 1_700_000_000_000);
        assert_eq!(m.quote, None);
        assert!(!m.view_once);
    }

    #[test]
    fn extended_text_with_a_quote_keeps_the_quoted_id() {
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("3EB0QUOTED".into());
        context.participant = Some(BOB.into());
        let reply = wa::Message::text_with_context("yes", context);
        let m = message(classify(origin(GROUP, ALICE), &reply));
        assert_eq!(m.text, "yes");
        assert_eq!(m.quote.as_deref(), Some("3EB0QUOTED"));
    }

    #[test]
    fn disappearing_messages_carry_an_expiry() {
        let mut o = origin(ALICE, ALICE);
        o.expiration = Some(86_400);
        let m = message(classify(o, &wa::Message::text("brb")));
        assert_eq!(m.expires_at, Some(1_700_000_000_000 + 86_400_000));
    }

    #[test]
    fn reaction_becomes_a_reaction_event() {
        let mut reaction = wa::message::ReactionMessage::default();
        reaction.key = MessageField::some(key("3EB0TARGET", Some(false), None));
        reaction.text = Some("👍".into());
        let mut msg = wa::Message::default();
        msg.reaction_message = MessageField::some(reaction);
        assert_eq!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Reaction {
                chat: ALICE.into(),
                id: "3EB0TARGET".into(),
                sender: ALICE.into(),
                sender_name: "Alice".into(),
                emoji: "👍".into(),
            })
        );
    }

    #[test]
    fn empty_reaction_removes_it() {
        let mut reaction = wa::message::ReactionMessage::default();
        reaction.key = MessageField::some(key("3EB0TARGET", Some(false), None));
        reaction.text = Some(String::new());
        let mut msg = wa::Message::default();
        msg.reaction_message = MessageField::some(reaction);
        assert!(matches!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Reaction { emoji, .. }) if emoji.is_empty()
        ));
    }

    fn protocol(kind: wa::message::protocol_message::Type, key: wa::MessageKey) -> wa::Message {
        let mut p = wa::message::ProtocolMessage::default();
        p.r#type = Some(kind);
        p.key = MessageField::some(key);
        let mut msg = wa::Message::default();
        msg.protocol_message = MessageField::some(p);
        msg
    }

    #[test]
    fn revoke_becomes_a_revoked_event() {
        use wa::message::protocol_message::Type;
        let msg = protocol(Type::REVOKE, key("3EB0GONE", Some(true), None));
        assert_eq!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Revoked {
                chat: ALICE.into(),
                id: "3EB0GONE".into()
            })
        );
    }

    #[test]
    fn a_dm_peer_cannot_revoke_our_message() {
        use wa::message::protocol_message::Type;
        let msg = protocol(Type::REVOKE, key("3EB0MINE", Some(false), None));
        assert_eq!(classify(origin(ALICE, ALICE), &msg), None);
    }

    #[test]
    fn edit_becomes_an_edited_event() {
        use wa::message::protocol_message::Type;
        let mut msg = protocol(Type::MESSAGE_EDIT, key("3EB0OLD", Some(true), None));
        msg.protocol_message.as_option_mut().unwrap().edited_message =
            MessageField::some(wa::Message::text("fixed typo"));
        assert_eq!(
            classify(origin(ALICE, ALICE), &msg),
            Some(Event::Edited {
                chat: ALICE.into(),
                id: "3EB0OLD".into(),
                text: "fixed typo".into()
            })
        );
    }

    #[test]
    fn a_group_member_cannot_edit_someone_elses_message() {
        use wa::message::protocol_message::Type;
        let mut msg = protocol(Type::MESSAGE_EDIT, key("3EB0BOBS", Some(false), Some(BOB)));
        msg.protocol_message.as_option_mut().unwrap().edited_message =
            MessageField::some(wa::Message::text("forged"));
        assert_eq!(classify(origin(GROUP, ALICE), &msg), None);
    }

    #[test]
    fn other_protocol_messages_are_skipped() {
        use wa::message::protocol_message::Type;
        let msg = protocol(
            Type::HISTORY_SYNC_NOTIFICATION,
            key("3EB0X", Some(true), None),
        );
        assert_eq!(classify(origin(ALICE, ALICE), &msg), None);
    }

    fn cdn<T: Default>(build: impl FnOnce(&mut T)) -> T {
        let mut m = T::default();
        build(&mut m);
        m
    }

    #[test]
    fn photos_carry_details_thumbnail_and_a_working_handle() {
        let image = cdn(|m: &mut wa::message::ImageMessage| {
            m.caption = Some("  غروب sunset ".into());
            m.mimetype = Some("image/jpeg".into());
            m.file_length = Some(123_456);
            m.width = Some(1280);
            m.height = Some(960);
            m.jpeg_thumbnail = Some(vec![0xFF, 0xD8, 9]);
            m.direct_path = Some("/v/t62.7118-24/abc?ccb=11-4".into());
            m.media_key = Some(vec![1; 32]);
            m.file_sha256 = Some(vec![2; 32]);
            m.file_enc_sha256 = Some(vec![3; 32]);
        });
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(image);
        let m = message(classify(origin(ALICE, ALICE), &msg));
        assert_eq!(m.text, "غروب sunset", "the caption is the text");
        let media = m.media.expect("media");
        assert_eq!(media.kind, MediaKind::Photo);
        assert_eq!(
            (media.width, media.height, media.size),
            (1280, 960, 123_456)
        );
        assert_eq!(media.thumbnail, [0xFF, 0xD8, 9]);
        assert!(media.handle.starts_with("wa1|image|/v/t62"));
        let params = params(&media.handle).expect("the handle reads back");
        assert_eq!(params.direct_path(), Some("/v/t62.7118-24/abc?ccb=11-4"));
        assert_eq!(params.media_key(), Some(&[1u8; 32][..]));
        assert_eq!(params.file_length(), Some(123_456));
        assert_eq!(params.app_info(), MediaType::Image);
        assert!(
            !format!("{media:?}").contains("0101"),
            "the key stays out of logs"
        );
    }

    #[test]
    fn voice_audio_video_documents_and_stickers_map() {
        let audio = |ptt| {
            let mut msg = wa::Message::default();
            msg.audio_message = MessageField::some(cdn(|m: &mut wa::message::AudioMessage| {
                m.ptt = Some(ptt);
                m.seconds = Some(42);
                m.mimetype = Some("audio/ogg; codecs=opus".into());
            }));
            message(classify(origin(ALICE, ALICE), &msg)).media.unwrap()
        };
        let voice = audio(true);
        assert_eq!((voice.kind, voice.duration), (MediaKind::Voice, 42));
        assert!(voice.handle.is_empty(), "no CDN fields, no handle");
        assert_eq!(audio(false).kind, MediaKind::Audio);

        let mut msg = wa::Message::default();
        msg.video_message = MessageField::some(cdn(|m: &mut wa::message::VideoMessage| {
            m.seconds = Some(9);
            m.gif_playback = Some(true);
            m.jpeg_thumbnail = Some(vec![7]);
        }));
        let video = message(classify(origin(ALICE, ALICE), &msg)).media.unwrap();
        assert_eq!((video.kind, video.duration), (MediaKind::Video, 9));
        let mut msg = wa::Message::default();
        msg.ptv_message = MessageField::some(wa::message::VideoMessage::default());
        assert_eq!(
            message(classify(origin(ALICE, ALICE), &msg))
                .media
                .unwrap()
                .kind,
            MediaKind::Video
        );

        let mut msg = wa::Message::default();
        msg.document_message = MessageField::some(cdn(|m: &mut wa::message::DocumentMessage| {
            m.file_name = Some("plan.pdf".into());
            m.file_length = Some(2048);
            m.mimetype = Some("application/pdf".into());
        }));
        let doc = message(classify(origin(ALICE, ALICE), &msg));
        assert_eq!(doc.text, "", "a document without a caption has no text");
        let media = doc.media.unwrap();
        assert_eq!(
            (media.kind, media.file_name.as_str()),
            (MediaKind::Document, "plan.pdf")
        );

        let mut msg = wa::Message::default();
        msg.sticker_message = MessageField::some(cdn(|m: &mut wa::message::StickerMessage| {
            m.mimetype = Some("image/webp".into());
            m.png_thumbnail = Some(vec![0x89]);
        }));
        let sticker = message(classify(origin(ALICE, ALICE), &msg)).media.unwrap();
        assert_eq!(
            (sticker.kind, sticker.thumbnail.as_slice()),
            (MediaKind::Sticker, &[0x89][..])
        );
        assert!(sticker.sound.is_empty() && !sticker.lottie);

        // A sticker with sound carries an audio file of its own.
        let mut msg = wa::Message::default();
        msg.sticker_message = MessageField::some(cdn(|m: &mut wa::message::StickerMessage| {
            m.mimetype = Some("image/webp".into());
            m.is_lottie = Some(true);
            m.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
                cdn(|a: &mut wa::message::AudioMessage| {
                    a.mimetype = Some("audio/ogg; codecs=opus".into());
                    a.direct_path = Some("/v/t62.7114-24/snd".into());
                    a.media_key = Some(vec![4; 32]);
                    a.file_sha256 = Some(vec![5; 32]);
                    a.file_enc_sha256 = Some(vec![6; 32]);
                    a.file_length = Some(900);
                }),
            )));
        }));
        let loud = message(classify(origin(ALICE, ALICE), &msg)).media.unwrap();
        assert!(loud.lottie);
        let sound = file_ref(&loud.sound).unwrap();
        assert_eq!(sound.path, "/v/t62.7114-24/snd");
        assert_eq!(sound.key, vec![4; 32]);

        // A location is a card, not media.
        let mut msg = wa::Message::default();
        msg.location_message = MessageField::some(wa::message::LocationMessage::default());
        let location = message(classify(origin(ALICE, ALICE), &msg));
        assert_eq!((location.text.as_str(), location.media), ("", None));
        assert!(matches!(location.extra.rich, Some(Rich::Location(_))));
    }

    #[test]
    fn a_handle_without_a_server_path_waits_for_a_reupload() {
        let handle = format!("wa1|image||{}|{}||5", "01".repeat(32), "02".repeat(32));
        let file = file_ref(&handle).expect("the handle reads back");
        assert!(!file.direct());
        assert!(file.reupload("/v/t62/new".into()).is_ok());
        assert!(params(&handle).is_err());
        assert!(forwarded(&handle, 0).is_err());
    }

    #[test]
    fn damaged_handles_fail_cleanly() {
        for bad in [
            "",
            "wa1|image|/p|zz|00|00|1",
            "wa2|image|/p|00|00|00|1",
            "wa1|movie|/p|00|00|00|1",
        ] {
            assert!(params(bad).is_err(), "{bad}");
        }
        // A key of the wrong length is refused before any request.
        let short = format!(
            "wa1|image|/p|{}|{}|{}|5",
            "01".repeat(16),
            "02".repeat(32),
            "03".repeat(32)
        );
        assert!(params(&short).is_err());
    }

    #[test]
    fn outgoing_media_carries_upload_fields_caption_and_quote() {
        let up = Uploaded {
            url: "https://mmg.whatsapp.net/x".into(),
            direct_path: "/v/x".into(),
            media_key: vec![4; 32],
            file_sha256: vec![5; 32],
            file_enc_sha256: vec![6; 32],
            file_length: 77,
            media_key_timestamp: 1_700_000_000,
            streaming_sidecar: Some(vec![8]),
        };
        let mut quote = wa::ContextInfo::default();
        quote.stanza_id = Some("3EB0Q".into());
        let photo = MediaInfo {
            kind: MediaKind::Photo,
            mime: "image/png".into(),
            width: 10,
            height: 20,
            thumbnail: vec![1, 2],
            ..Default::default()
        };
        let msg = outgoing(&photo, up.clone(), "hi مرحبا", Some(quote));
        let image = msg.image_message.as_option().unwrap();
        assert_eq!(image.caption.as_deref(), Some("hi مرحبا"));
        assert_eq!(image.mimetype.as_deref(), Some("image/png"));
        assert_eq!((image.width, image.height), (Some(10), Some(20)));
        assert_eq!(image.jpeg_thumbnail.as_deref(), Some(&[1u8, 2][..]));
        assert_eq!(image.direct_path.as_deref(), Some("/v/x"));
        assert_eq!(image.file_length, Some(77));
        assert_eq!(
            image
                .context_info
                .as_option()
                .and_then(|c| c.stanza_id.as_deref()),
            Some("3EB0Q")
        );
        // What we send maps back to the same details.
        let back = media(&msg).unwrap();
        assert_eq!(
            (back.kind, back.width, back.size),
            (MediaKind::Photo, 10, 77)
        );
        assert!(params(&back.handle).is_ok());

        let voice = MediaInfo {
            kind: MediaKind::Voice,
            duration: 5,
            waveform: vec![7; 64],
            ..Default::default()
        };
        let msg = outgoing(&voice, up.clone(), "", None);
        let audio = msg.audio_message.as_option().unwrap();
        assert_eq!((audio.ptt, audio.seconds), (Some(true), Some(5)));
        assert_eq!(audio.mimetype.as_deref(), Some("audio/ogg; codecs=opus"));
        assert_eq!(audio.streaming_sidecar.as_deref(), Some(&[8u8][..]));
        assert_eq!(audio.waveform.as_deref(), Some(&[7u8; 64][..]));
        assert_eq!(media(&msg).unwrap().waveform, [7u8; 64]);

        let sticker = MediaInfo {
            kind: MediaKind::Sticker,
            width: 512,
            height: 512,
            animated: true,
            ..Default::default()
        };
        let msg = outgoing(&sticker, up.clone(), "", None);
        let st = msg.sticker_message.as_option().unwrap();
        assert_eq!(st.mimetype.as_deref(), Some("image/webp"));
        assert_eq!((st.width, st.is_animated), (Some(512), Some(true)));
        assert!(st.sticker_sent_ts.is_some_and(|t| t > 0));
        let back = media(&msg).unwrap();
        assert_eq!((back.kind, back.animated), (MediaKind::Sticker, true));

        let doc = MediaInfo {
            kind: MediaKind::Document,
            file_name: "تقرير.pdf".into(),
            ..Default::default()
        };
        let msg = outgoing(&doc, up.clone(), " ", None);
        let d = msg.document_message.as_option().unwrap();
        assert_eq!(d.file_name.as_deref(), Some("تقرير.pdf"));
        assert_eq!(d.caption, None, "a blank caption is left out");
        assert_eq!(d.mimetype.as_deref(), Some("application/octet-stream"));

        // A photo picked as a document goes as a document with its own
        // type and name, not as an image.
        let scan = MediaInfo {
            kind: MediaKind::Document,
            mime: "image/png".into(),
            file_name: "scan مسح.png".into(),
            thumbnail: vec![0xFF, 0xD8],
            ..Default::default()
        };
        let msg = outgoing(&scan, up, "", None);
        assert!(msg.image_message.as_option().is_none());
        let d = msg.document_message.as_option().unwrap();
        assert_eq!(d.mimetype.as_deref(), Some("image/png"));
        assert_eq!(d.file_name.as_deref(), Some("scan مسح.png"));
        assert_eq!(d.jpeg_thumbnail.as_deref(), Some(&[0xFF, 0xD8][..]));
        assert_eq!(upload_type(scan.kind), MediaType::Document);

        assert_eq!(upload_type(MediaKind::Voice), MediaType::Ptt);
        assert_eq!(upload_type(MediaKind::Photo), MediaType::Image);
        assert_eq!(upload_type(MediaKind::Document), MediaType::Document);
    }

    #[test]
    fn outgoing_videos_and_audio_files_read_back() {
        let up = Uploaded {
            url: "https://mmg.whatsapp.net/x".into(),
            direct_path: "/v/x".into(),
            media_key: vec![4; 32],
            file_sha256: vec![5; 32],
            file_enc_sha256: vec![6; 32],
            file_length: 900,
            media_key_timestamp: 1_700_000_000,
            streaming_sidecar: None,
        };
        let video = MediaInfo {
            kind: MediaKind::Video,
            duration: 12,
            width: 640,
            height: 360,
            thumbnail: vec![3],
            ..Default::default()
        };
        let msg = outgoing(&video, up.clone(), "رحلة trip", None);
        let v = msg.video_message.as_option().unwrap();
        assert_eq!(v.mimetype.as_deref(), Some("video/mp4"));
        assert_eq!(v.caption.as_deref(), Some("رحلة trip"));
        assert_eq!(
            (v.seconds, v.width, v.height),
            (Some(12), Some(640), Some(360))
        );
        let back = media(&msg).unwrap();
        assert_eq!(
            (back.kind, back.duration, back.size, back.gif),
            (MediaKind::Video, 12, 900, false)
        );
        assert!(params(&back.handle).is_ok());

        let song = MediaInfo {
            kind: MediaKind::Audio,
            mime: "audio/mpeg".into(),
            duration: 200,
            ..Default::default()
        };
        let msg = outgoing(&song, up, "", None);
        let a = msg.audio_message.as_option().unwrap();
        assert_eq!(a.ptt, Some(false), "an audio file is not a voice note");
        assert_eq!(a.mimetype.as_deref(), Some("audio/mpeg"));
        let back = media(&msg).unwrap();
        assert_eq!((back.kind, back.duration), (MediaKind::Audio, 200));
        assert_eq!(upload_type(MediaKind::Video), MediaType::Video);
        assert_eq!(upload_type(MediaKind::Audio), MediaType::Audio);
    }

    #[test]
    fn unknown_content_is_skipped() {
        assert_eq!(
            classify(origin(ALICE, ALICE), &wa::Message::default()),
            None
        );
    }

    #[test]
    fn view_once_keeps_only_the_notice() {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("secret caption".into());
        let mut inner = wa::Message::default();
        inner.image_message = MessageField::some(image);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut msg = wa::Message::default();
        msg.view_once_message_v2 = MessageField::some(wrapper);
        let m = message(classify(origin(ALICE, ALICE), &msg));
        assert!(m.view_once);
        assert_eq!(m.text, "");
        assert_eq!(m.media, None, "no handle or thumbnail for view-once");

        let mut image = wa::message::ImageMessage::default();
        image.view_once = Some(true);
        image.caption = Some("inline secret".into());
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(image);
        let m = message(classify(origin(ALICE, ALICE), &msg));
        assert!(m.view_once);
        assert_eq!(m.text, "");
    }

    #[test]
    fn jids_lose_devices_and_prefer_phone_numbers() {
        assert_eq!(bare("15550001111:12@s.whatsapp.net"), ALICE);
        assert_eq!(bare(GROUP), GROUP);
        assert_eq!(user("15550001111:3@s.whatsapp.net"), "15550001111");
        assert_eq!(prefer_pn("99887766@lid", Some(ALICE)), ALICE);
        assert_eq!(prefer_pn("99887766:2@lid", None), "99887766@lid");
        assert_eq!(prefer_pn(BOB, Some("99887766@lid")), BOB);
        assert!(skipped_chat("status@broadcast"));
        assert!(skipped_chat("123@newsletter"));
        assert!(!skipped_chat(GROUP));
    }

    fn web_message(id: &str, from_me: bool, ts: u64, body: wa::Message) -> wa::HistorySyncMsg {
        let mut info = wa::WebMessageInfo::default();
        info.key = MessageField::some(key(id, Some(from_me), None));
        info.message = MessageField::some(body);
        info.message_timestamp = Some(ts);
        info.push_name = Some("Alice".into());
        let mut item = wa::HistorySyncMsg::default();
        item.message = MessageField::some(info);
        item
    }

    #[test]
    fn an_hd_copy_names_the_standard_copy_it_upgrades() {
        use wa::message_association::AssociationType as Kind;
        let photo = |kind: Kind| {
            let mut m = wa::Message::default();
            m.image_message = MessageField::some(wa::message::ImageMessage::default());
            let mut association = wa::MessageAssociation::default();
            association.association_type = Some(kind);
            association.parent_message_key = MessageField::some(key("3EBSTD", Some(false), None));
            let mut ctx = wa::MessageContextInfo::default();
            ctx.message_association = MessageField::some(association);
            m.message_context_info = MessageField::some(ctx);
            m
        };
        assert_eq!(
            hd_parent(&photo(Kind::HD_IMAGE_DUAL_UPLOAD)).as_deref(),
            Some("3EBSTD")
        );
        assert_eq!(
            hd_parent(&photo(Kind::HD_VIDEO_DUAL_UPLOAD)).as_deref(),
            Some("3EBSTD")
        );
        assert_eq!(
            hd_parent(&photo(Kind::MEDIA_ALBUM)),
            None,
            "albums keep every photo"
        );
        // Wrapped as WhatsApp sends it.
        let mut wrapped = wa::Message::default();
        let mut child = wa::message::FutureProofMessage::default();
        child.message = MessageField::some(photo(Kind::HD_IMAGE_DUAL_UPLOAD));
        wrapped.associated_child_message = MessageField::some(child);
        assert_eq!(hd_parent(&wrapped).as_deref(), Some("3EBSTD"));
    }

    #[test]
    fn history_carries_unread_counts_and_the_end_of_each_chat() {
        use wa::conversation::EndOfHistoryTransferType as End;
        let mut done = wa::Conversation::default();
        done.id = ALICE.into();
        done.unread_count = Some(3);
        done.end_of_history_transfer = Some(true);
        done.end_of_history_transfer_type =
            Some(End::COMPLETE_AND_NO_MORE_MESSAGE_REMAIN_ON_PRIMARY);
        let mut more = wa::Conversation::default();
        more.id = GROUP.into();
        more.unread_count = Some(0);
        more.marked_as_unread = Some(true);
        more.end_of_history_transfer = Some(true);
        more.end_of_history_transfer_type = Some(End::COMPLETE_BUT_MORE_MESSAGES_REMAIN_ON_PRIMARY);
        let mut sync = wa::HistorySync::default();
        sync.conversations = vec![done, more];

        let out = history(&sync, ME);
        assert_eq!(
            out.unread,
            vec![(ALICE.to_owned(), 3)],
            "zero counts stay out"
        );
        assert_eq!(
            out.complete,
            vec![ALICE.to_owned()],
            "more on the phone is not the end"
        );
        assert!(out.events.iter().any(|e| matches!(
            e,
            Event::ChatState { chat, change: ChatChange::Read(false), .. } if chat == GROUP
        )));
    }

    #[test]
    fn history_maps_conversations_and_push_names() {
        let mut dm = wa::Conversation::default();
        dm.id = "99887766@lid".into();
        dm.pn_jid = Some(ALICE.into());
        dm.name = Some("Alice Doe".into());
        dm.messages.push(web_message(
            "3EB01",
            false,
            1_700_000_000,
            wa::Message::text("hi"),
        ));
        dm.messages.push(web_message(
            "3EB02",
            true,
            1_700_000_060,
            wa::Message::text("hey"),
        ));
        let mut sticker = wa::Message::default();
        sticker.sticker_message = MessageField::some(wa::message::StickerMessage::default());
        dm.messages
            .push(web_message("3EB03", false, 1_700_000_120, sticker));
        let mut reaction = wa::Message::default();
        let mut r = wa::message::ReactionMessage::default();
        r.key = MessageField::some(key("3EB01", Some(false), None));
        r.text = Some("❤".into());
        reaction.reaction_message = MessageField::some(r);
        dm.messages
            .push(web_message("3EB04", false, 1_700_000_180, reaction));

        let mut group = wa::Conversation::default();
        group.id = GROUP.into();
        group.name = Some("Team".into());
        let mut from_bob = web_message("3EB05", false, 1_700_000_240, wa::Message::text("yo"));
        from_bob.message.as_option_mut().unwrap().participant = Some(BOB.into());
        group.messages.push(from_bob);

        let mut status = wa::Conversation::default();
        status.id = "status@broadcast".into();
        status
            .messages
            .push(web_message("3EB06", false, 1, wa::Message::text("story")));

        let mut sync = wa::HistorySync::default();
        sync.conversations = vec![dm, group, status];
        let mut push = wa::Pushname::default();
        push.id = Some(BOB.into());
        push.pushname = Some(" Bob ".into());
        sync.pushnames.push(push);
        let mut mapping = wa::PhoneNumberToLIDMapping::default();
        mapping.pn_jid = Some(BOB.into());
        mapping.lid_jid = Some("55443322:3@lid".into());
        sync.phone_number_to_lid_mappings.push(mapping);
        let mut broken = wa::PhoneNumberToLIDMapping::default();
        broken.pn_jid = Some(BOB.into());
        sync.phone_number_to_lid_mappings.push(broken);

        let out = history(&sync, ME);
        assert_eq!(
            out.aliases,
            [
                ("55443322@lid".to_string(), BOB.to_string()),
                ("99887766@lid".to_string(), ALICE.to_string()),
            ],
            "the mapping list and each conversation's two addresses"
        );
        let ids: Vec<_> = out.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["3EB01", "3EB02", "3EB03", "3EB05"]);
        let first = &out.messages[0];
        assert_eq!(first.chat, ALICE);
        assert_eq!(first.chat_name, "Alice Doe");
        assert_eq!(first.sender, ALICE);
        assert_eq!(first.ts, 1_700_000_000_000);
        let mine = &out.messages[1];
        assert!(mine.from_me);
        assert_eq!(mine.sender, ME);
        assert_eq!(mine.sender_name, "");
        assert_eq!(out.messages[2].text, "");
        assert_eq!(
            out.messages[2].media.as_ref().map(|m| m.kind),
            Some(MediaKind::Sticker)
        );
        assert_eq!(out.messages[3].sender, BOB);
        assert_eq!(out.messages[3].chat, GROUP);
        assert_eq!(
            out.push_names,
            [Contact {
                jid: BOB.into(),
                name: "Bob".into()
            }]
        );
    }

    #[test]
    fn pages_split_and_mark_the_last() {
        let messages: Vec<Incoming> = (0..PAGE + 1)
            .map(|i| Incoming {
                id: i.to_string(),
                ..Default::default()
            })
            .collect();
        let pages = pages(messages, true);
        assert_eq!(pages.len(), 2);
        assert!(
            matches!(&pages[0], Event::History { messages, last: false } if messages.len() == PAGE)
        );
        assert!(
            matches!(&pages[1], Event::History { messages, last: true } if messages.len() == 1)
        );
        assert!(super::pages(vec![], false).is_empty());
        assert!(matches!(
            &super::pages(vec![], true)[..],
            [Event::History { last: true, .. }]
        ));
    }

    #[test]
    fn contact_names_come_from_app_state() {
        let mut action = wa::sync_action_value::ContactAction::default();
        action.full_name = Some("Alice Doe".into());
        action.first_name = Some("Alice".into());
        assert_eq!(
            contact(ALICE, &action),
            Some(Contact {
                jid: ALICE.into(),
                name: "Alice Doe".into()
            })
        );
        action.full_name = None;
        action.pn_jid = Some(ALICE.into());
        assert_eq!(contact("99887766@lid", &action).unwrap().jid, ALICE);
        assert_eq!(
            contact(ALICE, &wa::sync_action_value::ContactAction::default()),
            None
        );
        assert_eq!(role(true), "admin");
        assert_eq!(role(false), "member");
    }

    #[test]
    fn aliases_pair_an_lid_with_a_phone_number_in_either_order() {
        let pair = Some(("99887766@lid".to_string(), ALICE.to_string()));
        assert_eq!(alias("99887766:2@lid", ALICE), pair);
        assert_eq!(alias("15550001111:4@s.whatsapp.net", "99887766@lid"), pair);
        assert_eq!(alias(ALICE, BOB), None);
        assert_eq!(alias("99887766@lid", GROUP), None);
        assert_eq!(alias("@lid", ALICE), None);
    }

    #[test]
    fn app_state_becomes_chat_state() {
        use wa::sync_action_value as sa;
        let state = |e: Option<Event>| match e {
            Some(Event::ChatState { chat, change, ts }) => (chat, change, ts),
            other => panic!("expected chat state, got {other:?}"),
        };
        let mut archive = sa::ArchiveChatAction::default();
        archive.archived = Some(true);
        assert_eq!(
            state(archived("120363000000000001:3@g.us", &archive, 7)),
            (GROUP.to_string(), ChatChange::Archive(true), 7)
        );
        assert!(archived("status@broadcast", &archive, 7).is_none());
        assert!(archived(ALICE, &sa::ArchiveChatAction::default(), 7).is_none());

        let mut pin = sa::PinAction::default();
        pin.pinned = Some(false);
        assert_eq!(state(pinned(ALICE, &pin, 1)).1, ChatChange::Pin(false));

        let mut mute = sa::MuteAction::default();
        mute.muted = Some(true);
        mute.mute_end_timestamp = Some(-1);
        assert_eq!(state(muted(ALICE, &mute, 1)).1, ChatChange::Mute(-1));
        mute.mute_end_timestamp = Some(1_800_000_000_000);
        assert_eq!(
            state(muted(ALICE, &mute, 1)).1,
            ChatChange::Mute(1_800_000_000_000)
        );
        mute.mute_end_timestamp = Some(1_800_000_000);
        assert_eq!(
            state(muted(ALICE, &mute, 1)).1,
            ChatChange::Mute(1_800_000_000_000),
            "seconds become milliseconds"
        );
        mute.muted = Some(false);
        assert_eq!(state(muted(ALICE, &mute, 1)).1, ChatChange::Mute(0));

        let mut read = sa::MarkChatAsReadAction::default();
        read.read = Some(false);
        assert_eq!(
            state(marked_read(ALICE, &read, 1)).1,
            ChatChange::Read(false)
        );

        let mut range = sa::SyncActionMessageRange::default();
        range.last_message_timestamp = Some(1_700_000_000);
        let mut clear = sa::ClearChatAction::default();
        clear.message_range = MessageField::some(range.clone());
        assert_eq!(
            state(cleared(ALICE, &clear, 1)).1,
            ChatChange::Clear {
                until: Some(1_700_000_000_000)
            }
        );
        let delete = sa::DeleteChatAction::default();
        assert_eq!(
            state(deleted(ALICE, &delete, 1)).1,
            ChatChange::Delete { until: None }
        );

        let mut star = sa::StarAction::default();
        star.starred = Some(true);
        assert_eq!(
            starred(ALICE, "3EB0AA", &star),
            Some(Event::Starred {
                chat: ALICE.into(),
                id: "3EB0AA".into(),
                starred: true
            })
        );
        assert!(starred(ALICE, "", &star).is_none());
        assert_eq!(
            deleted_for_me(ALICE, "3EB0AA"),
            Some(Event::DeletedForMe {
                chat: ALICE.into(),
                id: "3EB0AA".into()
            })
        );
    }

    #[test]
    fn terminal_states_block_or_log_out() {
        let ban = WaEvent::TemporaryBan(Box::new(
            TemporaryBan::builder()
                .code(TempBanReason::BlockedByUsers)
                .expire(Duration::from_secs(3 * 3600))
                .build(),
        ));
        assert!(matches!(terminal(&ban), Some(End::Blocked(r)) if r.contains("3 hours")));
        let replaced = WaEvent::StreamReplaced(StreamReplaced::builder().build());
        assert!(matches!(terminal(&replaced), Some(End::Blocked(_))));
        let outdated = WaEvent::ClientOutdated(ClientOutdated::builder().build());
        assert!(matches!(terminal(&outdated), Some(End::Blocked(_))));
        let exhausted = WaEvent::PairingQrCodesExhausted(
            PairingQrCodesExhausted::builder()
                .disconnected(true)
                .build(),
        );
        assert!(matches!(terminal(&exhausted), Some(End::Blocked(_))));
        let limited = WaEvent::StreamError(StreamError::builder().code("429".into()).build());
        assert!(matches!(terminal(&limited), Some(End::Blocked(_))));
        let other = WaEvent::StreamError(StreamError::builder().code(String::new()).build());
        assert_eq!(terminal(&other), None);

        let failure = |reason| {
            terminal(&WaEvent::ConnectFailure(
                ConnectFailure::builder().reason(reason).build(),
            ))
        };
        assert_eq!(
            failure(ConnectFailureReason::LoggedOut),
            Some(End::LoggedOut)
        );
        assert_eq!(
            failure(ConnectFailureReason::AccountLocked),
            Some(End::LoggedOut)
        );
        assert_eq!(
            failure(ConnectFailureReason::ServiceUnavailable),
            Some(End::Dropped)
        );
        assert!(matches!(
            failure(ConnectFailureReason::TempBanned),
            Some(End::Blocked(_))
        ));
        assert!(matches!(
            failure(ConnectFailureReason::Unknown(499)),
            Some(End::Blocked(r)) if r.contains("499")
        ));
    }

    fn rich_of(msg: &wa::Message) -> (Rich, String) {
        let m = message(classify(origin(ALICE, ALICE), msg));
        (m.extra.rich.expect("rich content"), m.text)
    }

    #[test]
    fn locations_and_live_locations_become_cards() {
        let mut loc = wa::message::LocationMessage::default();
        loc.degrees_latitude = Some(30.0444);
        loc.degrees_longitude = Some(31.2357);
        loc.name = Some("Cairo Tower".into());
        loc.address = Some("زمالك، القاهرة".into());
        loc.comment = Some("Meet here".into());
        loc.jpeg_thumbnail = Some(vec![1, 2, 3]);
        let mut msg = wa::Message::default();
        msg.location_message = MessageField::some(loc);
        let (rich, text) = rich_of(&msg);
        assert_eq!(text, "Meet here");
        let Rich::Location(l) = rich else { panic!() };
        assert_eq!((l.lat, l.lon), (30.0444, 31.2357));
        assert_eq!(l.name, "Cairo Tower");
        assert_eq!(l.address, "زمالك، القاهرة");
        assert_eq!(l.thumbnail, [1, 2, 3]);
        assert!(!l.live);

        let mut live = wa::message::LiveLocationMessage::default();
        live.degrees_latitude = Some(-1.5);
        live.degrees_longitude = Some(2.5);
        live.caption = Some("On my way".into());
        let mut msg = wa::Message::default();
        msg.live_location_message = MessageField::some(live);
        let (rich, text) = rich_of(&msg);
        assert_eq!(text, "On my way");
        assert!(matches!(rich, Rich::Location(l) if l.live && l.lat == -1.5));
    }

    #[test]
    fn contact_cards_read_vcards() {
        let mut c = wa::message::ContactMessage::default();
        c.display_name = Some("Nadia".into());
        c.vcard = Some(
            "BEGIN:VCARD\nVERSION:3.0\nFN:Nadia Hassan\nTEL;type=CELL;waid=15550001111:+1 555 000 1111\nEND:VCARD"
                .into(),
        );
        let mut msg = wa::Message::default();
        msg.contact_message = MessageField::some(c.clone());
        let (rich, text) = rich_of(&msg);
        assert_eq!(text, "");
        let Rich::Contacts(cards) = rich else {
            panic!()
        };
        assert_eq!(cards[0].name, "Nadia Hassan");
        assert_eq!(cards[0].phones[0].wa, "15550001111");

        let mut bare_card = wa::message::ContactMessage::default();
        bare_card.display_name = Some("Omar".into());
        let mut array = wa::message::ContactsArrayMessage::default();
        array.contacts = vec![c, bare_card];
        let mut msg = wa::Message::default();
        msg.contacts_array_message = MessageField::some(array);
        let (rich, _) = rich_of(&msg);
        let Rich::Contacts(cards) = rich else {
            panic!()
        };
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[1].name, "Omar");
        assert!(cards[1].phones.is_empty());
    }

    fn poll_message(question: &str, options: &[&str], secret: Option<Vec<u8>>) -> wa::Message {
        let mut poll = wa::message::PollCreationMessage::default();
        poll.name = Some(question.into());
        poll.selectable_options_count = Some(1);
        poll.options = options
            .iter()
            .map(|o| {
                let mut option = wa::message::poll_creation_message::Option::default();
                option.option_name = Some(o.to_string());
                option
            })
            .collect();
        let mut msg = wa::Message::default();
        msg.poll_creation_message_v3 = MessageField::some(poll);
        if let Some(secret) = secret {
            let mut ctx = wa::MessageContextInfo::default();
            ctx.message_secret = Some(secret);
            msg.message_context_info = MessageField::some(ctx);
        }
        msg
    }

    #[test]
    fn polls_keep_options_and_their_secret_stays_in_memory() {
        let msg = poll_message("Lunch?", &["Pizza", "كشري"], Some(vec![7; 32]));
        let m = message(classify(origin(GROUP, ALICE), &msg));
        let Some(Rich::Poll(p)) = &m.extra.rich else {
            panic!()
        };
        assert_eq!(p.question, "Lunch?");
        assert_eq!(p.options, ["Pizza", "كشري"]);
        assert_eq!(p.selectable, 1);
        assert!(
            !format!("{m:?}").contains("[7, 7"),
            "the secret never reaches Sup"
        );
        let secret = PollSecret::of(&msg, None, "15550001111:3@s.whatsapp.net").unwrap();
        assert_eq!(secret.secret, vec![7; 32]);
        assert_eq!(secret.creator, ALICE);
        let pizza = wacore::poll::compute_option_hash("Pizza").to_vec();
        assert_eq!(
            vote_names(&[pizza, vec![0; 32]], &secret.options),
            ["Pizza"]
        );
        assert!(PollSecret::of(&poll_message("Q", &["A"], None), None, ALICE).is_none());
    }

    #[test]
    fn link_previews_keep_text_title_and_thumbnail() {
        let mut x = wa::message::ExtendedTextMessage::default();
        x.text = Some("Look https://example.com/a".into());
        x.matched_text = Some("https://example.com/a".into());
        x.title = Some("Example".into());
        x.description = Some("A page".into());
        x.jpeg_thumbnail = Some(vec![9]);
        let mut msg = wa::Message::default();
        msg.extended_text_message = MessageField::some(x);
        let (rich, text) = rich_of(&msg);
        assert_eq!(text, "Look https://example.com/a");
        assert_eq!(
            rich,
            Rich::Link(LinkPreview {
                url: "https://example.com/a".into(),
                title: "Example".into(),
                description: "A page".into(),
                thumbnail: vec![9],
            })
        );
    }

    #[test]
    fn business_and_event_messages_become_read_only_cards() {
        let mut e = wa::message::EventMessage::default();
        e.name = Some("Launch".into());
        e.description = Some("Doors at 7".into());
        e.start_time = Some(1_700_000_000);
        e.is_canceled = Some(true);
        let mut msg = wa::Message::default();
        msg.event_message = MessageField::some(e);
        let (rich, _) = rich_of(&msg);
        let Rich::Card(c) = rich else { panic!() };
        assert_eq!((c.kind.as_str(), c.title.as_str()), ("Event", "Launch"));
        assert_eq!(c.note, "Cancelled");
        assert_eq!(c.time, 1_700_000_000_000);

        let mut b = wa::message::ButtonsMessage::default();
        b.content_text = Some("Pick one".into());
        b.footer_text = Some("Shop".into());
        let mut button = wa::message::buttons_message::Button::default();
        let mut label = wa::message::buttons_message::button::ButtonText::default();
        label.display_text = Some("Yes".into());
        button.button_text = MessageField::some(label);
        b.buttons = vec![button];
        let mut msg = wa::Message::default();
        msg.buttons_message = MessageField::some(b);
        let (rich, _) = rich_of(&msg);
        assert!(matches!(rich, Rich::Card(c) if c.options == ["Yes"] && c.body == "Pick one"));

        let mut o = wa::message::OrderMessage::default();
        o.order_title = Some("Cart".into());
        o.item_count = Some(3);
        o.total_amount1000 = Some(50_500);
        o.total_currency_code = Some("EGP".into());
        let mut msg = wa::Message::default();
        msg.order_message = MessageField::some(o);
        let (rich, _) = rich_of(&msg);
        assert!(matches!(rich, Rich::Card(c) if c.footer == "3 items · EGP 50.50"));

        let mut msg = wa::Message::default();
        msg.invoice_message = MessageField::some(Default::default());
        let (rich, _) = rich_of(&msg);
        assert_eq!(rich, Rich::Unsupported("Invoice".into()));
    }

    #[test]
    fn call_logs_become_call_rows() {
        let mut c = wa::message::CallLogMessage::default();
        c.is_video = Some(true);
        c.call_outcome = Some(wa::message::call_log_message::CallOutcome::MISSED);
        let mut msg = wa::Message::default();
        msg.call_log_messsage = MessageField::some(c);
        let (rich, _) = rich_of(&msg);
        assert!(matches!(rich, Rich::Call(c) if c.video && c.outcome == CallOutcome::Missed));
    }

    /// Decrypts a vote the way the adapter reads live votes.
    fn open_vote(msg: &wa::Message, key: &PollKey, creator: &str, voter: &str) -> Vec<String> {
        let vote = encrypted_vote(msg).expect("a poll update");
        assert_eq!(vote.poll_id, key.id);
        let hashes = wacore::poll::decrypt_poll_vote_with_secret(
            wacore::poll::PollVoteCiphertext {
                enc_payload: &vote.payload,
                enc_iv: &vote.iv,
            },
            &key.secret,
            &vote.poll_id,
            creator,
            voter,
        )
        .expect("the vote opens");
        vote_names(&hashes, &key.options)
    }

    #[test]
    fn our_votes_encrypt_and_open_with_the_poll_key() {
        let key = PollKey {
            chat: GROUP.into(),
            id: "3EB0POLL".into(),
            creator: "15550001111:7@s.whatsapp.net".into(),
            secret: vec![0x5a; 32],
            options: vec!["Pizza".into(), "كشري".into(), "Salad".into()],
        };
        let own = Own::new("15550009999:3@s.whatsapp.net", "99990000@lid");
        let picked = vec!["كشري".to_string(), "Salad".to_string()];
        let msg = vote_message(&key, GROUP, &own, &picked, 1_700_000_000_000).unwrap();
        // A phone-number poll takes our phone number, in a homogeneous pair.
        assert_eq!(open_vote(&msg, &key, ALICE, ME), picked);
        let update = msg.poll_update_message.as_option().unwrap();
        let target = update.poll_creation_message_key.as_option().unwrap();
        assert_eq!(target.remote_jid.as_deref(), Some(GROUP));
        assert_eq!(target.participant.as_deref(), Some(ALICE));
        assert_eq!(target.from_me, Some(false));
        assert_eq!(update.sender_timestamp_ms, Some(1_700_000_000_000));
        assert!(update.metadata.is_unset(), "WhatsApp Web sends no metadata");
        // The wrong voter or secret never opens it.
        let vote = encrypted_vote(&msg).unwrap();
        let ciphertext = wacore::poll::PollVoteCiphertext {
            enc_payload: &vote.payload,
            enc_iv: &vote.iv,
        };
        assert!(
            wacore::poll::decrypt_poll_vote_with_secret(
                ciphertext,
                &key.secret,
                &key.id,
                ALICE,
                BOB
            )
            .is_err()
        );
        assert!(
            wacore::poll::decrypt_poll_vote_with_secret(ciphertext, &[1; 32], &key.id, ALICE, ME)
                .is_err()
        );

        // A LID poll takes our LID. An empty vote withdraws.
        let lid_key = PollKey {
            creator: "11110000@lid".into(),
            ..key.clone()
        };
        let msg = vote_message(&lid_key, GROUP, &own, &[], 1).unwrap();
        assert!(open_vote(&msg, &lid_key, "11110000@lid", "99990000@lid").is_empty());
        // Without our LID, the phone number stands in, as in whatsapp-rust.
        let pn_only = Own::new(ME, "");
        assert_eq!(voter_for("11110000@lid", &pn_only).as_deref(), Some(ME));
        assert_eq!(voter_for(ALICE, &Own::new("", "")), None);
        assert!(vote_message(&key, GROUP, &Own::new("", ""), &picked, 1).is_err());

        // Our own poll in a direct chat: from_me and no participant.
        let mine = PollKey {
            chat: ALICE.into(),
            creator: ME.into(),
            ..key.clone()
        };
        let msg = vote_message(&mine, ALICE, &own, &picked[..1], 1).unwrap();
        let target = msg
            .poll_update_message
            .as_option()
            .unwrap()
            .poll_creation_message_key
            .as_option()
            .unwrap()
            .clone();
        assert_eq!(target.from_me, Some(true));
        assert_eq!(target.participant, None);
        assert_eq!(open_vote(&msg, &mine, ME, ME), ["كشري"]);
        // A bad secret fails before anything is built.
        let broken = PollKey {
            secret: vec![1; 8],
            ..key
        };
        assert!(vote_message(&broken, GROUP, &own, &picked, 1).is_err());
    }

    #[test]
    fn protocol_traffic_never_shows_as_a_bubble() {
        let mut update = wa::message::PollUpdateMessage::default();
        update.poll_creation_message_key = MessageField::some(key("3EB0POLL", Some(false), None));
        let mut enc = wa::message::PollEncValue::default();
        enc.enc_payload = Some(vec![1; 20]);
        enc.enc_iv = Some(vec![2; 12]);
        update.vote = MessageField::some(enc);
        let mut msg = wa::Message::default();
        msg.poll_update_message = MessageField::some(update);
        assert_eq!(classify(origin(ALICE, ALICE), &msg), None);
        let vote = encrypted_vote(&msg).unwrap();
        assert_eq!(vote.poll_id, "3EB0POLL");
        assert_eq!(vote.iv, [2; 12]);
        let mut msg = wa::Message::default();
        msg.keep_in_chat_message = MessageField::some(Default::default());
        assert_eq!(classify(origin(ALICE, ALICE), &msg), None);
    }

    #[test]
    fn pins_and_disappearing_settings_map() {
        let mut pin = wa::message::PinInChatMessage::default();
        pin.key = MessageField::some(key("3EB0TARGET", Some(false), None));
        pin.r#type = Some(wa::message::pin_in_chat_message::Type::PIN_FOR_ALL);
        pin.sender_timestamp_ms = Some(5);
        let mut msg = wa::Message::default();
        msg.pin_in_chat_message = MessageField::some(pin);
        assert_eq!(
            classify(origin(GROUP, ALICE), &msg),
            Some(Event::Pinned {
                chat: GROUP.into(),
                id: "3EB0TARGET".into(),
                pinned: true,
                ts: 5,
            })
        );

        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.r#type = Some(wa::message::protocol_message::Type::EPHEMERAL_SETTING);
        protocol.ephemeral_expiration = Some(86_400);
        let mut msg = wa::Message::default();
        msg.protocol_message = MessageField::some(protocol);
        let (rich, _) = rich_of(&msg);
        let Rich::Notice(n) = rich else { panic!() };
        assert_eq!(n.kind, NoticeKind::Ephemeral);
        assert_eq!(n.actor, ALICE);
        assert_eq!(n.value, "86400");
    }

    #[test]
    fn forwards_channels_and_status_replies_get_labels() {
        let mut ctx = wa::ContextInfo::default();
        ctx.is_forwarded = Some(true);
        ctx.forwarding_score = Some(7);
        let m = message(classify(
            origin(ALICE, ALICE),
            &wa::Message::text_with_context("fwd", ctx),
        ));
        // The score plus one, so a further forward counts on from it.
        assert_eq!(m.extra.forward, Forward(8));
        assert!(m.extra.forward.is_many());

        let mut ctx = wa::ContextInfo::default();
        ctx.is_forwarded = Some(true);
        let mut news = wa::context_info::ForwardedNewsletterMessageInfo::default();
        news.newsletter_name = Some("Daily news".into());
        ctx.forwarded_newsletter_message_info = MessageField::some(news);
        let m = message(classify(
            origin(ALICE, ALICE),
            &wa::Message::text_with_context("story", ctx),
        ));
        assert_eq!(m.extra.forward, Forward::ONCE);
        assert_eq!(
            m.extra.header,
            Some(Header {
                channel: true,
                title: "Daily news".into(),
                text: String::new()
            })
        );

        let mut ctx = wa::ContextInfo::default();
        ctx.stanza_id = Some("3EB0STATUS".into());
        ctx.remote_jid = Some("status@broadcast".into());
        ctx.quoted_message = MessageField::some(wa::Message::text("At the beach"));
        let m = message(classify(
            origin(ALICE, ALICE),
            &wa::Message::text_with_context("nice", ctx),
        ));
        assert_eq!(m.quote, None, "a status is in no chat");
        assert_eq!(m.extra.header.unwrap().text, "At the beach");
    }

    #[test]
    fn gifs_animated_stickers_and_page_counts_map() {
        let mut v = wa::message::VideoMessage::default();
        v.gif_playback = Some(true);
        let mut msg = wa::Message::default();
        msg.video_message = MessageField::some(v);
        assert!(media(&msg).unwrap().gif);
        let mut st = wa::message::StickerMessage::default();
        st.is_animated = Some(true);
        let mut msg = wa::Message::default();
        msg.sticker_message = MessageField::some(st);
        assert!(media(&msg).unwrap().animated);
        let mut d = wa::message::DocumentMessage::default();
        d.page_count = Some(12);
        let mut msg = wa::Message::default();
        msg.document_message = MessageField::some(d);
        assert_eq!(media(&msg).unwrap().pages, 12);
    }

    fn stub_message(
        id: &str,
        kind: wa::web_message_info::StubType,
        participant: Option<&str>,
        params: &[&str],
    ) -> wa::HistorySyncMsg {
        let mut info = wa::WebMessageInfo::default();
        info.key = MessageField::some(key(id, Some(false), None));
        info.message_timestamp = Some(1_700_000_000);
        info.participant = participant.map(str::to_owned);
        info.message_stub_type = Some(kind);
        info.message_stub_parameters = params.iter().map(|p| p.to_string()).collect();
        let mut item = wa::HistorySyncMsg::default();
        item.message = MessageField::some(info);
        item
    }

    #[test]
    fn history_stubs_become_notices_and_calls() {
        use wa::web_message_info::StubType as S;
        let mut group = wa::Conversation::default();
        group.id = GROUP.into();
        group.messages = vec![
            stub_message("s1", S::GROUP_CREATE, Some(ALICE), &["Trip"]),
            stub_message("s2", S::GROUP_PARTICIPANT_ADD, Some(ALICE), &[BOB, ME]),
            stub_message(
                "s3",
                S::GROUP_PARTICIPANT_LEAVE,
                Some(BOB),
                &[r#"{"lid":"5@lid","phone_number":"15550002222@s.whatsapp.net"}"#],
            ),
            stub_message("s4", S::GROUP_PARTICIPANT_INVITE, None, &["9@lid"]),
            stub_message("s5", S::GROUP_PARTICIPANT_PROMOTE, Some(ALICE), &[ME]),
            stub_message("s6", S::E2E_ENCRYPTED, None, &[]),
            stub_message("s7", S::CHANGE_EPHEMERAL_SETTING, Some(ALICE), &["604800"]),
            stub_message("s8", S::CALL_MISSED_GROUP_VIDEO, Some(BOB), &[]),
            stub_message("s9", S::BLOCK_CONTACT, None, &["true"]),
        ];
        let mut dm = wa::Conversation::default();
        dm.id = BOB.into();
        dm.messages = vec![stub_message("d1", S::E2E_IDENTITY_CHANGED, None, &[])];
        let mut sync = wa::HistorySync::default();
        sync.conversations = vec![group, dm];
        let out = history(&sync, ME);
        assert_eq!(out.chats, 2);
        let names = |jid: &str| match jid {
            ALICE => "Alice".to_string(),
            BOB => "Bob".to_string(),
            other => other.to_string(),
        };
        let texts: Vec<String> = out
            .messages
            .iter()
            .map(|m| m.extra.rich.as_ref().unwrap().label(m.from_me, &names))
            .collect();
        assert_eq!(
            texts,
            [
                "Alice created group \u{201c}Trip\u{201d}",
                "Alice added Bob and you",
                "Bob left",
                "9@lid joined using this group's invite link",
                "You are now an admin",
                sup_protocol::rich::ENCRYPTED_TEXT,
                "Alice turned on disappearing messages. New messages will disappear 7 days after they're sent",
                "Missed group video call",
                "Your security code with Bob changed",
            ]
        );
        assert_eq!(out.messages[5].sender, GROUP, "a notice without an author");
    }

    #[test]
    fn history_carries_poll_votes_pins_and_secrets() {
        let mut info = web_message(
            "3EB0POLL",
            false,
            1_700_000_000,
            poll_message("Lunch?", &["Pizza", "Salad"], Some(vec![3; 32])),
        );
        let web = info.message.as_option_mut().unwrap();
        web.participant = Some(ALICE.into());
        let mut update = wa::PollUpdate::default();
        update.poll_update_message_key = MessageField::some(key("v1", Some(false), Some(BOB)));
        let mut vote = wa::message::PollVoteMessage::default();
        vote.selected_options = vec![wacore::poll::compute_option_hash("Salad").to_vec()];
        update.vote = MessageField::some(vote);
        update.sender_timestamp_ms = Some(1_700_000_100_000);
        let mut mine = wa::PollUpdate::default();
        mine.poll_update_message_key = MessageField::some(key("v2", Some(true), None));
        mine.vote = MessageField::some(wa::message::PollVoteMessage::default());
        web.poll_updates = vec![update, mine];
        let mut pin = wa::PinInChat::default();
        pin.r#type = Some(wa::pin_in_chat::Type::PIN_FOR_ALL);
        pin.key = MessageField::some(key("3EB0POLL", Some(false), None));
        web.pin_in_chat = MessageField::some(pin);
        let mut group = wa::Conversation::default();
        group.id = GROUP.into();
        group.messages = vec![info];
        let mut sync = wa::HistorySync::default();
        sync.conversations = vec![group];
        let out = history(&sync, ME);
        assert_eq!(out.messages.len(), 1);
        assert!(
            matches!(&out.events[0], Event::Pinned { id, pinned: true, .. } if id == "3EB0POLL")
        );
        assert_eq!(
            out.events[1],
            Event::PollVote {
                chat: GROUP.into(),
                id: "3EB0POLL".into(),
                voter: BOB.into(),
                options: vec!["Salad".into()],
                ts: 1_700_000_100_000,
            }
        );
        assert!(
            matches!(&out.events[2], Event::PollVote { voter, options, .. } if voter == "me" && options.is_empty())
        );
        assert_eq!(out.polls[0].id, "3EB0POLL");
        assert_eq!(out.polls[0].chat, GROUP);
        assert_eq!(out.polls[0].creator, ALICE);

        let item = &mut sync.conversations[0].messages[0];
        item.message.as_option_mut().unwrap().message = Default::default();
        assert_eq!(history(&sync, ME).events, [out.events[0].clone()]);
    }

    #[test]
    fn mentions_forwards_and_previews_build_extended_text() {
        let plain = outgoing_text("hi".into(), None, None);
        assert_eq!(plain.conversation.as_deref(), Some("hi"));
        let context = send_context(None, &["201000000001@s.whatsapp.net".into()], 0, 0);
        let mention = outgoing_text("@201000000001 hi".into(), context, None);
        let x = mention.extended_text_message.as_option().unwrap();
        let ctx = x.context_info.as_option().unwrap();
        assert_eq!(ctx.mentioned_jid, vec!["201000000001@s.whatsapp.net"]);
        assert_eq!(ctx.is_forwarded, None);
        let mut quote = wa::ContextInfo::default();
        quote.stanza_id = Some("Q1".into());
        // A second hop: WhatsApp's score 1.
        let ctx = send_context(Some(quote), &[], 2, 0).unwrap();
        assert_eq!(ctx.stanza_id.as_deref(), Some("Q1"));
        assert_eq!(
            (ctx.is_forwarded, ctx.forwarding_score),
            (Some(true), Some(1))
        );
        assert!(send_context(None, &[], 0, 0).is_none());
        let preview = sup_protocol::LinkPreview {
            url: "https://example.com/trail".into(),
            title: "Coastal trail".into(),
            description: "Day 2".into(),
            thumbnail: vec![0xFF, 0xD8],
        };
        let sent = outgoing_text("see https://example.com/trail".into(), None, Some(&preview));
        // What Sup sends reads back as the same card.
        let (rich, text) = rich_of(&sent);
        assert_eq!(rich, Rich::Link(preview));
        assert_eq!(text, "see https://example.com/trail");
        let forwarded = outgoing_text(
            "hey".into(),
            send_context(None, &[], Forward::MANY.0, 0),
            None,
        );
        assert_eq!(extra(&forwarded).forward, Forward::MANY);
    }

    #[test]
    fn a_forward_reuses_the_file_on_the_server() {
        let image = cdn(|m: &mut wa::message::ImageMessage| {
            m.mimetype = Some("image/jpeg".into());
            m.direct_path = Some("/v/t62.7118-24/abc?ccb=11-4".into());
            m.media_key = Some(vec![1; 32]);
            m.file_sha256 = Some(vec![2; 32]);
            m.file_enc_sha256 = Some(vec![3; 32]);
        });
        let mut msg = wa::Message::default();
        msg.image_message = MessageField::some(image);
        let info = media(&msg).unwrap();
        let up = forwarded(&info.handle, 1_700_000_000).unwrap();
        assert!(up.url.starts_with("https://mmg.whatsapp.net/"));
        assert_eq!(
            up.url,
            format!("https://mmg.whatsapp.net{}", up.direct_path)
        );
        let again = outgoing(&info, up, "caption", send_context(None, &[], 1, 0));
        let image = again.image_message.as_option().unwrap();
        assert_eq!(image.caption.as_deref(), Some("caption"));
        assert_eq!(
            image.context_info.as_option().unwrap().is_forwarded,
            Some(true)
        );
        assert!(forwarded("wa1|image|broken", 0).is_err());
    }

    #[test]
    fn created_content_builds_as_whatsapp_sends_it_and_reads_back() {
        use sup_protocol::create;
        let secret = [0x42; 32];
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let read_back = |msg: &wa::Message| rich(msg).map(|(r, _)| r);

        // One answer: v3, with the secret beside it.
        let one = create::poll("Lunch? غداء؟", &names(&["Pizza", "كشري"]), false).unwrap();
        let msg = outgoing_rich(&Rich::Poll(one.clone()), &secret, None).unwrap();
        let p = msg.poll_creation_message_v3.as_option().unwrap();
        assert_eq!(p.selectable_options_count, Some(1));
        assert_eq!(
            p.poll_content_type,
            Some(wa::message::PollContentType::TEXT)
        );
        assert!(p.options.iter().all(|o| o.option_hash.is_none()));
        assert!(msg.poll_creation_message.is_unset());
        assert_eq!(
            msg.message_context_info
                .as_option()
                .and_then(|c| c.message_secret.as_deref()),
            Some(&secret[..])
        );
        assert_eq!(read_back(&msg), Some(Rich::Poll(one.clone())));
        let key = PollSecret::of(&msg, None, ME).unwrap();
        assert_eq!(key.options, one.options);
        // Several answers: v1, counting every option.
        let many = create::poll("Q", &names(&["A", "B", "C"]), true).unwrap();
        let msg = outgoing_rich(&Rich::Poll(many.clone()), &secret, None).unwrap();
        let p = msg.poll_creation_message.as_option().unwrap();
        assert_eq!(p.selectable_options_count, Some(3));
        assert_eq!(read_back(&msg), Some(Rich::Poll(many)));
        assert!(outgoing_rich(&Rich::Poll(one), &[1; 31], None).is_err());

        // An event: seconds on the wire, a place name, no call link.
        let now = 1_800_000_000_000;
        let event = create::event(
            "Iftar",
            "Bring dates",
            now + 3_600_000,
            now + 7_200_000,
            "بيتنا",
            now,
        )
        .unwrap();
        let msg = outgoing_rich(&Rich::Card(event.clone()), &secret, None).unwrap();
        let e = msg.event_message.as_option().unwrap();
        assert_eq!(e.start_time, Some(1_800_003_600));
        assert_eq!(e.end_time, Some(1_800_007_200));
        assert_eq!(
            e.location.as_option().and_then(|l| l.name.as_deref()),
            Some("بيتنا")
        );
        assert!(e.join_link.is_none() && e.is_canceled.is_none());
        assert_eq!(read_back(&msg), Some(Rich::Card(event.clone())));
        let key = PollSecret::of(&msg, None, ME).unwrap();
        assert!(key.options.is_empty());
        assert_eq!(key.secret, secret);
        assert!(outgoing_rich(&Rich::Card(event), &[], None).is_err());

        // Contacts: one card, then an array, each with a vCard and waid.
        let mona = create::contact("Mona منى", "201001234567@s.whatsapp.net").unwrap();
        let omar = create::contact("Omar", "201007654321@s.whatsapp.net").unwrap();
        let msg = outgoing_rich(&Rich::Contacts(vec![mona.clone()]), &[], None).unwrap();
        let c = msg.contact_message.as_option().unwrap();
        assert!(c.vcard.as_deref().unwrap().contains("waid=201001234567"));
        assert!(
            msg.message_context_info.is_unset(),
            "no secret for contacts"
        );
        assert_eq!(read_back(&msg), Some(Rich::Contacts(vec![mona.clone()])));
        let both = Rich::Contacts(vec![mona, omar]);
        let msg = outgoing_rich(&both, &[], None).unwrap();
        let a = msg.contacts_array_message.as_option().unwrap();
        assert_eq!(a.display_name.as_deref(), Some("2 contacts"));
        assert_eq!(read_back(&msg), Some(both));

        // A place, with a quote's context.
        let place =
            Rich::Location(create::location(30.0459, 31.2243, "Cairo Tower", "Zamalek").unwrap());
        let mut quote = wa::ContextInfo::default();
        quote.stanza_id = Some("3EB0Q".into());
        let msg = outgoing_rich(&place, &[], Some(quote)).unwrap();
        let l = msg.location_message.as_option().unwrap();
        assert_eq!(l.degrees_latitude, Some(30.0459));
        assert!(l.context_info.is_set());
        assert!(l.is_live.is_none());
        assert_eq!(read_back(&msg), Some(place));
        // Live locations and other content are not Sup's to send.
        let live = Rich::Location(sup_protocol::rich::Location {
            live: true,
            ..Default::default()
        });
        assert!(outgoing_rich(&live, &[], None).is_err());
        assert!(outgoing_rich(&Rich::Unsupported("x".into()), &[], None).is_err());
    }

    #[test]
    fn event_answers_encrypt_and_open_with_the_event_key() {
        use sup_protocol::Rsvp;
        let key = PollKey {
            chat: GROUP.into(),
            id: "3EB0EVENT".into(),
            creator: "15550001111:7@s.whatsapp.net".into(),
            secret: vec![0x3c; 32],
            options: vec![],
        };
        let own = Own::new("15550009999:3@s.whatsapp.net", "99990000@lid");
        let msg = response_message(&key, GROUP, &own, Rsvp::Maybe, 1_700_000_000_000).unwrap();
        let enc = msg.enc_event_response_message.as_option().unwrap();
        let target = enc.event_creation_message_key.as_option().unwrap();
        assert_eq!(target.remote_jid.as_deref(), Some(GROUP));
        assert_eq!(target.participant.as_deref(), Some(ALICE));
        assert_eq!(target.from_me, Some(false));
        let answer = encrypted_answer(&msg).unwrap();
        assert_eq!(answer.event_id, "3EB0EVENT");
        // It opens with the author and our phone number, as the event is
        // a phone-number one, and with nothing else.
        let opened = open_answer(&answer, &key.secret, &[ALICE.into()], &[ME.into()]);
        assert_eq!(opened, Some((Rsvp::Maybe, Some(1_700_000_000_000))));
        assert_eq!(
            open_answer(&answer, &key.secret, &[ALICE.into()], &[BOB.into()]),
            None
        );
        assert_eq!(
            open_answer(&answer, &[9; 32], &[ALICE.into()], &[ME.into()]),
            None
        );
        // A LID event takes our LID, with the fallback pair tried too.
        let lid_key = PollKey {
            creator: "11110000@lid".into(),
            ..key.clone()
        };
        let msg = response_message(&lid_key, GROUP, &own, Rsvp::Going, 5).unwrap();
        let answer = encrypted_answer(&msg).unwrap();
        assert_eq!(
            open_answer(
                &answer,
                &key.secret,
                &["11110000@lid".into()],
                &[ME.into(), "99990000@lid".into()]
            ),
            Some((Rsvp::Going, Some(5)))
        );
        // Our own event in a direct chat names us as the author.
        let mine = PollKey {
            chat: ALICE.into(),
            creator: ME.into(),
            ..key.clone()
        };
        let msg = response_message(&mine, ALICE, &own, Rsvp::NotGoing, 1).unwrap();
        let target = msg
            .enc_event_response_message
            .as_option()
            .and_then(|e| e.event_creation_message_key.as_option())
            .unwrap();
        assert_eq!(target.from_me, Some(true));
        assert!(target.participant.is_none());
        // The answer never shows as a bubble.
        assert_eq!(classify(origin(GROUP, BOB), &msg), None);
        assert!(response_message(&key, GROUP, &Own::default(), Rsvp::Going, 1).is_err());
    }

    #[test]
    fn history_carries_event_answers_and_event_keys() {
        let now = 1_800_000_000_000;
        let event = sup_protocol::create::event("Iftar", "", now + 3_600_000, 0, "", now).unwrap();
        let body = outgoing_rich(&Rich::Card(event.clone()), &[0x11; 32], None).unwrap();
        let mut item = web_message("3EB0EV", false, 1_700_000_000, body);
        let info = item.message.as_option_mut().unwrap();
        info.participant = Some(BOB.into());
        let answer = |id: &str, from_me: bool, who: Option<&str>, kind, ts| {
            use wa::message::event_response_message::EventResponseType;
            let mut r = wa::EventResponse::default();
            r.event_response_message_key = MessageField::some(key(id, Some(from_me), who));
            let mut m = wa::message::EventResponseMessage::default();
            m.response = Some::<EventResponseType>(kind);
            r.event_response_message = MessageField::some(m);
            r.timestamp_ms = Some(ts);
            r
        };
        use wa::message::event_response_message::EventResponseType as Type;
        info.event_responses = vec![
            answer("r1", false, Some(ALICE), Type::GOING, 10),
            answer("r2", true, None, Type::NOT_GOING, 11),
            answer("r3", false, Some(BOB), Type::UNKNOWN, 12),
        ];
        let mut group = wa::Conversation::default();
        group.id = GROUP.into();
        group.messages.push(item);
        let mut sync = wa::HistorySync::default();
        sync.conversations.push(group);
        let out = history(&sync, ME);
        assert_eq!(out.messages.len(), 1);
        assert_eq!(out.messages[0].extra.rich, Some(Rich::Card(event)));
        let answers: Vec<(String, sup_protocol::Rsvp)> = out
            .events
            .iter()
            .filter_map(|e| match e {
                Event::EventResponse {
                    responder,
                    response,
                    ..
                } => Some((responder.clone(), *response)),
                _ => None,
            })
            .collect();
        assert_eq!(
            answers,
            [
                (ALICE.to_string(), sup_protocol::Rsvp::Going),
                ("me".to_string(), sup_protocol::Rsvp::NotGoing)
            ]
        );
        assert_eq!(out.polls.len(), 1, "the event's key comes with it");
        assert_eq!(out.polls[0].creator, BOB);
    }

    #[test]
    fn calls_that_ring_here_become_call_records() {
        assert_eq!(call_outcome(None), CallOutcome::Missed);
        assert_eq!(call_outcome(Some("timeout")), CallOutcome::Missed);
        assert_eq!(
            call_outcome(Some("accepted_elsewhere")),
            CallOutcome::Answered
        );
        assert_eq!(
            call_outcome(Some("rejected_elsewhere")),
            CallOutcome::Declined
        );
        let m = call_record(
            "CALL1",
            "99887766@lid",
            Some("15550001111:4@s.whatsapp.net"),
            None,
            true,
            CallOutcome::Missed,
            1_700_000_000_000,
        )
        .unwrap();
        assert_eq!((m.chat.as_str(), m.sender.as_str()), (ALICE, ALICE));
        assert_eq!(m.id, "call-CALL1");
        assert!(!m.from_me);
        let Some(Rich::Call(c)) = &m.extra.rich else {
            panic!("expected a call");
        };
        assert!(c.video && c.missed(false) && !c.group);
        assert_eq!(c.text(false), "Missed video call");
        let g = call_record(
            "CALL2",
            BOB,
            None,
            Some(GROUP),
            false,
            CallOutcome::Missed,
            1,
        )
        .unwrap();
        assert_eq!((g.chat.as_str(), g.sender.as_str()), (GROUP, BOB));
        assert!(matches!(&g.extra.rich, Some(Rich::Call(c)) if c.group));
        assert!(call_record("", BOB, None, None, false, CallOutcome::Missed, 1).is_none());
    }

    /// Read a message we built as a recipient's adapter does: the timer
    /// from `contextInfo.expiration`, as whatsapp-rust's dispatch reads it.
    fn received(msg: &wa::Message) -> Incoming {
        let o = Origin {
            expiration: msg.get_ephemeral_expiration(),
            ..origin(ALICE, ALICE)
        };
        message(classify(o, msg))
    }

    #[test]
    fn disappearing_sends_carry_the_timer_and_read_back() {
        const WEEK: u32 = 604_800;
        let ts = origin(ALICE, ALICE).ts;
        let text = outgoing_text("gone soon".into(), send_context(None, &[], 0, WEEK), None);
        assert_eq!(text.get_ephemeral_expiration(), Some(WEEK));
        let got = received(&text);
        assert_eq!(got.text, "gone soon");
        assert_eq!(got.expires_at, Some(ts + i64::from(WEEK) * 1000));
        // Without a timer the text stays a plain conversation.
        let plain = outgoing_text("stays".into(), send_context(None, &[], 0, 0), None);
        assert_eq!(plain.conversation.as_deref(), Some("stays"));
        assert_eq!(received(&plain).expires_at, None);

        let photo = MediaInfo {
            kind: MediaKind::Photo,
            mime: "image/jpeg".into(),
            ..Default::default()
        };
        let up = Uploaded {
            direct_path: "/v/t62/p".into(),
            media_key: vec![1; 32],
            file_sha256: vec![2; 32],
            file_enc_sha256: vec![3; 32],
            file_length: 9,
            ..Default::default()
        };
        let file = outgoing(&photo, up, "timed", send_context(None, &[], 1, WEEK));
        let got = received(&file);
        assert_eq!(got.text, "timed");
        assert!(got.expires_at.is_some());
        assert!(
            got.extra.forward.is_forwarded(),
            "the label stays beside it"
        );

        let place = Rich::Location(Location {
            lat: 30.0,
            lon: 31.0,
            ..Default::default()
        });
        let card = outgoing_rich(&place, &[], send_context(None, &[], 0, WEEK)).unwrap();
        assert_eq!(card.get_ephemeral_expiration(), Some(WEEK));
        assert!(received(&card).expires_at.is_some());
    }

    #[test]
    fn history_names_each_chats_timer() {
        let mut timed = wa::Conversation::default();
        timed.id = ALICE.into();
        timed.ephemeral_expiration = Some(86_400);
        timed.ephemeral_setting_timestamp = Some(1_700_000_000);
        let mut off = wa::Conversation::default();
        off.id = BOB.into();
        off.ephemeral_setting_timestamp = Some(1_700_000_500);
        let mut silent = wa::Conversation::default();
        silent.id = GROUP.into();
        let mut sync = wa::HistorySync::default();
        sync.conversations = vec![timed, off, silent];
        let timers: Vec<(String, u32, i64)> = history(&sync, ME)
            .events
            .into_iter()
            .filter_map(|e| match e {
                Event::Timer { chat, seconds, ts } => Some((chat, seconds, ts)),
                _ => None,
            })
            .collect();
        assert_eq!(
            timers,
            [
                (ALICE.to_owned(), 86_400, 1_700_000_000_000),
                (BOB.to_owned(), 0, 1_700_000_500_000),
            ],
            "a chat that names neither says nothing"
        );
    }

    #[test]
    fn gifs_and_round_videos_send_as_themselves() {
        let clip = |gif: bool, round: bool| MediaInfo {
            kind: MediaKind::Video,
            mime: "video/mp4".into(),
            duration: 3,
            gif,
            round,
            ..Default::default()
        };
        let gif = outgoing(&clip(true, false), Uploaded::default(), "", None);
        assert_eq!(
            gif.video_message.as_option().unwrap().gif_playback,
            Some(true)
        );
        let back = media(&gif).unwrap();
        assert!(back.gif && !back.round);

        let round = outgoing(&clip(false, true), Uploaded::default(), "", None);
        assert!(
            round.video_message.is_unset(),
            "a round video has its own field"
        );
        let ptv = round.ptv_message.as_option().unwrap();
        assert_eq!(ptv.gif_playback, None);
        let back = media(&round).unwrap();
        assert!(back.round && !back.gif);
        assert_eq!(back.kind, MediaKind::Video);

        let plain = outgoing(&clip(false, false), Uploaded::default(), "", None);
        let back = media(&plain).unwrap();
        assert!(!back.round && !back.gif);
        assert_eq!(plain.video_message.as_option().unwrap().gif_playback, None);
    }

    #[test]
    fn forward_scores_go_on_the_wire_as_whatsapp_counts() {
        let mut hop = Forward::NONE;
        let mut wire = vec![];
        for _ in 0..6 {
            hop = hop.next();
            let sent = outgoing_text("pass it on".into(), send_context(None, &[], hop.0, 0), None);
            let ctx = sent.context_info().unwrap();
            assert_eq!(ctx.is_forwarded, Some(true));
            wire.push(ctx.forwarding_score.unwrap());
            // The recipient reads back the same value.
            assert_eq!(extra(&sent).forward, hop);
        }
        assert_eq!(wire, [0, 1, 2, 3, 4, 127]);
        assert!(hop.is_many());
    }

    fn edit_of(content: wa::Message) -> Option<Event> {
        let mut key = wa::MessageKey::default();
        key.id = Some("3EB0EDIT".into());
        // The editor's own key: it wrote the message.
        key.from_me = Some(true);
        key.remote_jid = Some(ALICE.into());
        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
        protocol.key = MessageField::some(key);
        protocol.edited_message = MessageField::some(content);
        let mut msg = wa::Message::default();
        msg.protocol_message = MessageField::some(protocol);
        classify(origin(ALICE, ALICE), &msg)
    }

    #[test]
    fn edits_keep_their_kind_mentions_and_previews() {
        let up = Uploaded {
            url: "https://mmg.whatsapp.net/v/t62/p".into(),
            direct_path: "/v/t62/p".into(),
            media_key: vec![1; 32],
            file_sha256: vec![2; 32],
            file_enc_sha256: vec![3; 32],
            file_length: 9,
            media_key_timestamp: 1_700_000_000,
            ..Default::default()
        };
        // The handle Sup keeps for its own upload reads back the same file.
        let handle = uploaded_handle(MediaKind::Photo, &up);
        let again = forwarded(&handle, 0).unwrap();
        assert_eq!(
            (
                again.direct_path.as_str(),
                again.media_key.clone(),
                again.file_length
            ),
            ("/v/t62/p", vec![1; 32], 9)
        );
        let photo = MediaInfo {
            kind: MediaKind::Photo,
            mime: "image/jpeg".into(),
            width: 640,
            height: 480,
            ..Default::default()
        };
        // A caption edit sends the photo again with the new caption.
        let edit = edited(
            "نص جديد new caption".into(),
            Some(&photo),
            Some(again),
            &[],
            None,
        );
        let image = edit.image_message.as_option().unwrap();
        assert_eq!(image.caption.as_deref(), Some("نص جديد new caption"));
        assert_eq!(image.direct_path.as_deref(), Some("/v/t62/p"));
        assert!(edit.conversation.is_none());
        let Some(Event::Edited { text, .. }) = edit_of(edit) else {
            panic!("an edit")
        };
        assert_eq!(text, "نص جديد new caption");
        // Unknown file: the details go, no empty server fields.
        let blind = edited("caption".into(), Some(&photo), None, &[], None);
        let image = blind.image_message.as_option().unwrap();
        assert_eq!(image.caption.as_deref(), Some("caption"));
        assert_eq!((image.url.clone(), image.direct_path.clone()), (None, None));
        assert_eq!(image.media_key, None);
        // A video caption stays a video, a GIF stays a GIF.
        let clip = MediaInfo {
            kind: MediaKind::Video,
            gif: true,
            ..Default::default()
        };
        let edit = edited("loop".into(), Some(&clip), None, &[], None);
        let v = edit.video_message.as_option().unwrap();
        assert_eq!(
            (v.caption.as_deref(), v.gif_playback),
            (Some("loop"), Some(true))
        );
        // A document caption stays a document.
        let doc = MediaInfo {
            kind: MediaKind::Document,
            file_name: "plan.pdf".into(),
            ..Default::default()
        };
        let edit = edited("v2".into(), Some(&doc), None, &[], None);
        let d = edit.document_message.as_option().unwrap();
        assert_eq!(
            (d.caption.as_deref(), d.file_name.as_deref()),
            (Some("v2"), Some("plan.pdf"))
        );
        // Mentions stay listed.
        let nadia = "201000000001@s.whatsapp.net".to_string();
        let edit = edited(
            "@201000000001 hi".into(),
            None,
            None,
            std::slice::from_ref(&nadia),
            None,
        );
        let ctx = edit.context_info().unwrap();
        assert_eq!(ctx.mentioned_jid, vec![nadia]);
        let Some(Event::Edited { text, .. }) = edit_of(edit) else {
            panic!("an edit")
        };
        assert_eq!(text, "@201000000001 hi");
        // A link keeps its preview, which reads back as the same card.
        let preview = sup_protocol::LinkPreview {
            url: "https://example.com/trail".into(),
            title: "Coastal trail".into(),
            description: "Day 2".into(),
            thumbnail: vec![0xFF, 0xD8],
        };
        let edit = edited(
            "see https://example.com/trail".into(),
            None,
            None,
            &[],
            Some(&preview),
        );
        let (rich, text) = rich_of(&edit);
        assert_eq!(rich, Rich::Link(preview));
        assert_eq!(text, "see https://example.com/trail");
        // Plain text stays plain.
        let plain = edited("just words".into(), None, None, &[], None);
        assert_eq!(plain.conversation.as_deref(), Some("just words"));
    }

    #[test]
    fn lists_from_the_phone_tell_user_lists_from_labels_and_built_ins() {
        use wa::sync_action_value::{LabelEditAction, label_edit_action::ListType};
        let mut work = LabelEditAction::default();
        work.name = Some("عمل · Work".into());
        work.color = Some(3);
        work.order_index = Some(2);
        work.r#type = Some(ListType::CUSTOM);
        let Some(Event::List {
            name,
            color,
            kind,
            list_type,
            order,
            deleted,
            ..
        }) = list_edit("5", &work, 9)
        else {
            panic!("a list");
        };
        assert_eq!(
            (name.as_str(), color, kind, list_type, order, deleted),
            ("عمل · Work", 3, ListKind::Custom, 5, 2, false)
        );
        // A legacy label without a type is the user's; a predefined one is
        // a Business label.
        let mut legacy = LabelEditAction::default();
        legacy.name = Some("Old".into());
        assert!(matches!(
            list_edit("6", &legacy, 9),
            Some(Event::List {
                kind: ListKind::Custom,
                list_type: -1,
                ..
            })
        ));
        let mut order = LabelEditAction::default();
        order.name = Some("New order".into());
        order.predefined_id = Some(2);
        assert!(matches!(
            list_edit("7", &order, 9),
            Some(Event::List {
                kind: ListKind::Business,
                predefined: 2,
                ..
            })
        ));
        let mut unread = LabelEditAction::default();
        unread.r#type = Some(ListType::UNREAD);
        assert!(matches!(
            list_edit("8", &unread, 9),
            Some(Event::List {
                kind: ListKind::Hidden,
                ..
            })
        ));
        let mut off = work.clone();
        off.is_active = Some(false);
        assert!(matches!(
            list_edit("5", &off, 9),
            Some(Event::List {
                kind: ListKind::Hidden,
                ..
            })
        ));
        assert!(matches!(
            list_edit(META_AI_LIST, &work, 9),
            Some(Event::List {
                kind: ListKind::Hidden,
                ..
            })
        ));
        assert!(list_edit("", &work, 9).is_none());

        // A list Sup made goes out as a custom list; one from the phone
        // keeps its numbers.
        let label = chat_label("9", "Family", 4, -1, -1, 1);
        assert_eq!((label.color, label.order_index), (Some(4), Some(1)));
        assert_eq!(
            label.list_type,
            whatsapp_rust::ChatLabel::custom("9", "Family").list_type
        );
        let label = chat_label("7", "New order", 1, 2, 4, 0);
        assert_eq!((label.predefined_id, label.list_type), (Some(2), Some(4)));
    }

    #[test]
    fn list_chats_favorites_and_quick_replies_map_from_the_phone() {
        use wa::sync_action_value::{
            FavoritesAction, LabelAssociationAction, QuickReplyAction, favorites_action::Favorite,
        };
        let mut on = LabelAssociationAction::default();
        on.labeled = Some(true);
        assert_eq!(
            list_chat("3", "100000000000001:4@lid", &on, 7),
            Some(Event::ListChat {
                id: "3".into(),
                chat: "100000000000001@lid".into(),
                on: true,
                ts: 7
            })
        );
        assert!(
            list_chat(
                "3",
                "x@s.whatsapp.net",
                &LabelAssociationAction::default(),
                7
            )
            .is_none()
        );
        assert!(list_chat("3", "status@broadcast", &on, 7).is_none());

        let mut favs = FavoritesAction::default();
        for id in [
            "201001234567@s.whatsapp.net",
            "status@broadcast",
            "120363000000000001@g.us",
        ] {
            let mut f = Favorite::default();
            f.id = Some(id.into());
            favs.favorites.push(f);
        }
        assert_eq!(
            favorites(&favs, 5),
            Event::Favorites {
                chats: vec![
                    "201001234567@s.whatsapp.net".into(),
                    "120363000000000001@g.us".into()
                ],
                ts: 5
            }
        );
        let value = favorites_value(&["a@s.whatsapp.net".into()], 11);
        let back = favorites(value.favorites_action.as_option().unwrap(), 11);
        assert_eq!(
            back,
            Event::Favorites {
                chats: vec!["a@s.whatsapp.net".into()],
                ts: 11
            }
        );

        let mut q = QuickReplyAction::default();
        q.shortcut = Some("شكرا".into());
        q.message = Some("شكراً لك! Thanks".into());
        q.keywords = vec!["thanks".into()];
        q.count = Some(4);
        let Some(Event::QuickReply { reply, ts: 3 }) = quick_reply("12", &q, 3) else {
            panic!("a quick reply");
        };
        assert_eq!(
            (reply.shortcut.as_str(), reply.count, reply.deleted),
            ("شكرا", 4, false)
        );
        let mut gone = QuickReplyAction::default();
        gone.deleted = Some(true);
        assert!(
            matches!(quick_reply("12", &gone, 3), Some(Event::QuickReply { reply, .. }) if reply.deleted)
        );
        assert!(
            quick_reply("13", &QuickReplyAction::default(), 3).is_none(),
            "no shortcut"
        );
    }

    #[test]
    fn recent_sticker_removals_round_trip_their_hash_and_time() {
        use wa::sync_action_value::RemoveRecentStickerAction;
        let hash = "ab".repeat(32);
        let (index, value) = unrecent_value(&hash, 1_700_000_000_123, 9).unwrap();
        let action = value.remove_recent_sticker_action.as_option().unwrap();
        assert_eq!(
            recent_removed(&index, action, 9),
            Some(Event::RecentStickerRemoved {
                hash: hash.clone(),
                until: 1_700_000_000_123
            })
        );
        // Seconds read as seconds; a missing time takes the change's time.
        let mut secs = RemoveRecentStickerAction::default();
        secs.last_sticker_sent_ts = Some(1_700_000_000);
        assert!(matches!(
            recent_removed(&index, &secs, 9),
            Some(Event::RecentStickerRemoved {
                until: 1_700_000_000_000,
                ..
            })
        ));
        assert!(matches!(
            recent_removed(&index, &RemoveRecentStickerAction::default(), 9),
            Some(Event::RecentStickerRemoved { until: 9, .. })
        ));
        assert!(recent_removed("bm90IGEgaGFzaA==", &secs, 9).is_none());
        assert!(unrecent_value("zz", 1, 1).is_err());
    }
}
