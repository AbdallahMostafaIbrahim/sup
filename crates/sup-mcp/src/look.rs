//! What view_media asks the app to draw. Sup decodes files with the same
//! code its window uses; this crate only names the parts it wants.

/// Which part of a file to draw, and how large.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// The longer side in pixels. Each kind of file has its own default.
    pub edge: Option<u32>,
    /// Frames of a video, evenly spaced over the part.
    pub frames: usize,
    /// The part of a video, in seconds.
    pub from: f64,
    pub to: Option<f64>,
    /// First page of a PDF, from 1, and how many.
    pub page: usize,
    pub pages: usize,
    /// The part of each picture to keep: x, y, width and height as
    /// fractions of its size.
    pub crop: Option<[f64; 4]>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            edge: None,
            frames: 6,
            from: 0.0,
            to: None,
            page: 1,
            pages: 3,
            crop: None,
        }
    }
}

/// One drawn frame, page or photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picture {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Where in the video, in seconds.
    pub at: Option<f64>,
    /// Which page of a PDF, from 1.
    pub page: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Looked {
    pub pictures: Vec<Picture>,
    /// The whole length of a video or animation.
    pub seconds: Option<f64>,
    /// Pages in the whole document.
    pub pages: Option<usize>,
}
