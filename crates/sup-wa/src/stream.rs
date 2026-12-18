//! Downloads that stream into the engine's sink. whatsapp-rust decrypts a
//! file a block at a time and writes it to a [`DownloadWriter`]; [`Stream`]
//! passes the bytes on to the sink, counts them and reports progress a few
//! times a second.
//!
//! whatsapp-rust empties the writer before each attempt (truncate to 0,
//! then rewind) and rewinds it once the file passed its MAC and SHA-256
//! checks. Nothing else seeks, so the sink only needs to start over.

use std::io::{Error, ErrorKind, Seek, SeekFrom, Write};
use std::time::Instant;
use sup_protocol::{SinkWriter, Throttle};
use wacore::download::DownloadWriter;

/// Called with bytes received and the total, when the throttle allows.
pub type Report = Box<dyn FnMut(u64, u64) + Send>;

/// The sink's own last error, such as a full disk or a cancel. whatsapp-rust
/// keeps the writer when a download fails, so the reason comes back here.
pub type Failure = std::sync::Arc<std::sync::Mutex<Option<String>>>;

pub struct Stream {
    sink: Box<dyn SinkWriter>,
    /// Bytes written since the last restart.
    written: u64,
    /// The declared size, 0 when unknown.
    total: u64,
    throttle: Throttle,
    report: Report,
    failure: Failure,
    /// The writer was rewound after it held bytes: whatsapp-rust is done
    /// with it, and a further write would land at the wrong place.
    rewound: bool,
}

impl Stream {
    pub fn new(sink: Box<dyn SinkWriter>, total: u64, report: Report, failure: Failure) -> Self {
        let mut throttle = Throttle::default();
        throttle.start(Instant::now());
        Self {
            sink,
            written: 0,
            total,
            throttle,
            report,
            failure,
            rewound: false,
        }
    }

    fn failed(&self, e: Error) -> Error {
        *self.failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
        e
    }

    /// Store the file. Call only after whatsapp-rust returned it.
    pub fn finish(self) -> Result<(), String> {
        self.sink.finish()
    }

    fn tick(&mut self, now: Instant) {
        if self.throttle.due(now, self.written) {
            (self.report)(self.written, self.total.max(self.written));
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.rewound && self.written > 0 {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "the download writer was rewound",
            ));
        }
        self.rewound = false;
        let n = self.sink.write(buf).map_err(|e| self.failed(e))?;
        self.written += n as u64;
        self.tick(Instant::now());
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.sink.flush()
    }
}

impl Seek for Stream {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match pos {
            SeekFrom::Start(0) => {
                self.rewound = true;
                Ok(0)
            }
            SeekFrom::Current(0) => Ok(if self.rewound { 0 } else { self.written }),
            _ => Err(Error::new(
                ErrorKind::Unsupported,
                "a download stream only rewinds",
            )),
        }
    }
}

impl DownloadWriter for Stream {
    fn truncate(&mut self, len: u64) -> std::io::Result<()> {
        if len == self.written {
            return Ok(());
        }
        if len != 0 {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "a download stream only empties",
            ));
        }
        self.sink.restart().map_err(|e| self.failed(e))?;
        self.written = 0;
        self.rewound = false;
        self.throttle.restart();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<(Vec<u8>, usize, bool)>>);

    struct Sink(Shared);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            (self.0).0.lock().unwrap().0.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl SinkWriter for Sink {
        fn restart(&mut self) -> std::io::Result<()> {
            let mut s = (self.0).0.lock().unwrap();
            s.0.clear();
            s.1 += 1;
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<(), String> {
            (self.0).0.lock().unwrap().2 = true;
            Ok(())
        }
    }

    #[test]
    fn a_stream_follows_whatsapp_rusts_writer_contract() {
        let shared = Shared::default();
        let mut s = Stream::new(
            Box::new(Sink(shared.clone())),
            10,
            Box::new(|_, _| {}),
            Default::default(),
        );
        // Each attempt starts by emptying the writer.
        s.truncate(0).unwrap();
        s.rewind().unwrap();
        s.write_all(b"broken").unwrap();
        // The host failed its MAC; the next attempt empties it again.
        s.truncate(0).unwrap();
        s.rewind().unwrap();
        s.write_all(b"0123456789").unwrap();
        assert_eq!(s.stream_position().unwrap(), 10);
        // Success rewinds; nothing may write after that.
        s.rewind().unwrap();
        assert!(s.write_all(b"x").is_err());
        assert!(s.seek(SeekFrom::Start(3)).is_err());
        assert!(s.truncate(4).is_err());
        s.finish().unwrap();
        let state = shared.0.lock().unwrap();
        assert_eq!(state.0, b"0123456789");
        assert_eq!(state.1, 1, "one restart: the first empty writer stays");
        assert!(state.2, "finished");
    }
}
