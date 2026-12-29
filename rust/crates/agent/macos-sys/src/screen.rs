//! Reads the screen with ScreenCaptureKit, which gives a picture of a display whenever something
//! on it changed.

use std::io;
use std::ptr::NonNull;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_graphics::{CGDisplayBounds, CGError, CGGetActiveDisplayList};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamErrorCode, SCStreamOutput, SCStreamOutputType, SCWindow,
};

const MAX_DISPLAYS: usize = 16;
const PIXEL_BYTES: usize = 4;
/// How long macOS may take to list the displays, or to start.
const ANSWER_TIME: Duration = Duration::from_secs(10);
const PICTURES_A_SECOND: i32 = 60;

/// A display and its place among the others, in points. The first one starts at 0, 0 and others
/// may lie to the left of it or above.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Display {
    pub id: u32,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

pub fn displays() -> io::Result<Vec<Display>> {
    let mut ids = [0; MAX_DISPLAYS];
    let mut count = 0;
    // SAFETY: macOS writes at most `MAX_DISPLAYS` numbers to `ids`, which has room for them, and
    // how many there are to `count`.
    let result =
        unsafe { CGGetActiveDisplayList(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count) };
    if result != CGError::Success {
        return Err(io::Error::other("macOS does not list its displays"));
    }
    let ids = ids.iter().take(count as usize);
    Ok(ids
        .map(|id| {
            let place = CGDisplayBounds(*id);
            Display {
                id: *id,
                left: place.origin.x,
                top: place.origin.y,
                width: place.size.width,
                height: place.size.height,
            }
        })
        .collect())
}

pub use crate::screen_meta::{DirtyPatch, Picture, PictureContent};
use crate::screen_meta::{extract_patches, merge_pictures, read_frame_meta};

/// Why no more pictures come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stopped {
    /// The person did it, with the button that macOS shows while the screen is captured.
    ByPerson,
    Failed(String),
}

/// The newest picture of each display that was not looked at yet.
#[derive(Default)]
pub struct Pictures {
    state: Mutex<State>,
    news: Condvar,
}

#[derive(Default)]
struct State {
    pictures: Vec<(usize, Picture)>,
    stopped: Option<Stopped>,
}

impl Pictures {
    /// Waits until there is a picture, or `most` is over. The number is the one that was given
    /// to [`Stream::start`].
    pub fn wait(&self, most: Duration) -> Result<Vec<(usize, Picture)>, Stopped> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let is_idle = |state: &mut State| state.pictures.is_empty() && state.stopped.is_none();
        let waited = self.news.wait_timeout_while(state, most, is_idle);
        let (mut state, _) = waited.unwrap_or_else(PoisonError::into_inner);
        match &state.stopped {
            Some(stopped) => Err(stopped.clone()),
            None => Ok(std::mem::take(&mut state.pictures)),
        }
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner));
        self.news.notify_all();
    }

    fn put(&self, index: usize, picture: Picture) {
        self.change(|state| {
            if let Some(pos) = state.pictures.iter().position(|(other, _)| *other == index) {
                let (_, existing) = state.pictures.remove(pos);
                state
                    .pictures
                    .push((index, merge_pictures(existing, picture)));
            } else {
                state.pictures.push((index, picture));
            }
        });
    }
}

/// What gets the pictures from macOS.
struct Sink {
    index: usize,
    pictures: Arc<Pictures>,
    sent_first: AtomicBool,
}

define_class!(
    // SAFETY: `NSObject` asks nothing of the classes below it, and `Output` has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Sink]
    struct Output;

    // SAFETY: the protocol asks for nothing beyond what `NSObject` does.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the method has the types of the protocol.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn got_sample(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == SCStreamOutputType::Screen {
                let sink = self.ivars();
                let force_full = !sink.sent_first.load(Ordering::Acquire);
                if let Some(picture) = copy(sample, force_full) {
                    sink.sent_first.store(true, Ordering::Release);
                    sink.pictures.put(sink.index, picture);
                }
            }
        }
    }

    // SAFETY: the method has the types of the protocol.
    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _: &SCStream, error: &NSError) {
            let stopped = if error.code() == SCStreamErrorCode::UserStopped.0 {
                Stopped::ByPerson
            } else {
                Stopped::Failed(error.localizedDescription().to_string())
            };
            self.ivars()
                .pictures
                .change(|state| state.stopped = Some(stopped));
        }
    }
);

impl Output {
    fn new(sink: Sink) -> Retained<Self> {
        let output = Self::alloc().set_ivars(sink);
        // SAFETY: `init` of `NSObject` takes nothing and gives the object back.
        unsafe { msg_send![super(output), init] }
    }
}

/// `None` when nothing changed or the sample is idle/blank/suspended.
fn copy(sample: &CMSampleBuffer, force_full: bool) -> Option<Picture> {
    // SAFETY: the sample comes from ScreenCaptureKit and lives across the call.
    let image = unsafe { sample.image_buffer() }?;
    let image: &CVPixelBuffer = &image;
    let (width, height) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
    let meta = read_frame_meta(sample, width, height);
    if !meta.is_complete {
        return None;
    }
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: it is unlocked below with the same flags, before anything else can happen.
    if unsafe { CVPixelBufferLockBaseAddress(image, flags) } != 0 {
        return None;
    }
    let stride = CVPixelBufferGetBytesPerRow(image);
    let start = CVPixelBufferGetBaseAddress(image).cast::<u8>();
    let picture = NonNull::new(start)
        .filter(|_| stride >= width * PIXEL_BYTES)
        .map(|start| {
            // SAFETY: while the buffer is locked, its `height` rows of `stride` bytes start here
            // and nobody writes to them.
            let pixels = unsafe { slice::from_raw_parts(start.as_ptr(), stride * height) };
            let dirty_rects = if force_full { None } else { meta.dirty_rects };
            let content = match dirty_rects {
                Some(rects) => {
                    let patches = extract_patches(pixels, stride, &rects);
                    if patches.is_empty() {
                        PictureContent::Full {
                            stride,
                            pixels: pixels.to_vec(),
                        }
                    } else {
                        PictureContent::Patches(patches)
                    }
                }
                None => PictureContent::Full {
                    stride,
                    pixels: pixels.to_vec(),
                },
            };
            Picture {
                width,
                height,
                content,
            }
        });
    // SAFETY: it was locked above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(image, flags) };
    picture
}

/// Pictures of one display. They stop when it is dropped.
pub struct Stream {
    stream: Retained<SCStream>,
    /// macOS does not keep it alive as the one that hears of an end.
    _output: Retained<Output>,
}

// SAFETY: `SCStream` may be used from any thread, one at a time, and `Output` only holds what may
// itself go to other threads.
unsafe impl Send for Stream {}

impl Stream {
    /// Starts to capture a display in points. `index` comes back with each of its pictures.
    pub fn start(
        display: &Display,
        index: usize,
        shows_pointer: bool,
        pictures: &Arc<Pictures>,
    ) -> io::Result<Self> {
        let filter = filter(display.id)?;
        let output = Output::new(Sink {
            index,
            pictures: Arc::clone(pictures),
            sent_first: AtomicBool::new(false),
        });
        let config = config(display, shows_pointer);
        let delegate: &ProtocolObject<dyn SCStreamDelegate> = ProtocolObject::from_ref(&*output);
        // SAFETY: all arguments are complete objects that live across the call.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(delegate),
            )
        };
        let queue = DispatchQueue::new("com.labtether.screen", DispatchQueueAttr::SERIAL);
        let kind = SCStreamOutputType::Screen;
        let receiver: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*output);
        // SAFETY: the stream keeps the output and the queue for as long as it needs them.
        let added = unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(receiver, kind, Some(&queue))
        };
        added.map_err(|error| failure(&error))?;
        let (tell, started) = channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: macOS gives nothing, or an error that lives until the block returns.
            let error = unsafe { error.as_ref() };
            let _ = tell.send(error.map_or(Ok(()), |error| Err(failure(error))));
        });
        // SAFETY: macOS keeps the block for as long as it needs it, and calls it on any thread,
        // where a `Sender` may be used.
        unsafe { stream.startCaptureWithCompletionHandler(Some(&done)) };
        let stream = Self {
            stream,
            _output: output,
        };
        answer(&started)??;
        Ok(stream)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: a stream may be stopped at any time, also when it stopped by itself.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

fn config(display: &Display, shows_pointer: bool) -> Retained<SCStreamConfiguration> {
    // SAFETY: `new` takes nothing and gives a complete object.
    let config = unsafe { SCStreamConfiguration::new() };
    // SAFETY: a number that ScreenCaptureKit checks.
    unsafe { config.setWidth(display.width as usize) };
    // SAFETY: a number that ScreenCaptureKit checks.
    unsafe { config.setHeight(display.height as usize) };
    // SAFETY: one of the formats that ScreenCaptureKit names.
    unsafe { config.setPixelFormat(kCVPixelFormatType_32BGRA) };
    // SAFETY: takes a yes or no.
    unsafe { config.setShowsCursor(shows_pointer) };
    // SAFETY: only computes a time from two numbers.
    let shortest = unsafe { CMTime::new(1, PICTURES_A_SECOND) };
    // SAFETY: a valid time.
    unsafe { config.setMinimumFrameInterval(shortest) };
    config
}

/// All that is on the display, the notice of LabTether included.
fn filter(display: u32) -> io::Result<Retained<SCContentFilter>> {
    let content = shareable_content()?;
    // SAFETY: only reads a list that does not change.
    let found = unsafe { content.displays() };
    let found = found.iter().find(|it| {
        // SAFETY: only reads a number.
        let id = unsafe { it.displayID() };
        id == display
    });
    let found = found.ok_or_else(|| io::Error::other("the display is gone"))?;
    let nothing = NSArray::<SCWindow>::new();
    // SAFETY: all arguments are complete objects that live across the call.
    Ok(unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &found,
            &nothing,
        )
    })
}

struct Content(Retained<SCShareableContent>);

// SAFETY: the list does not change after macOS made it, and only one thread has it at a time.
unsafe impl Send for Content {}

fn shareable_content() -> io::Result<Retained<SCShareableContent>> {
    let (tell, list): (Sender<io::Result<Content>>, _) = channel();
    let got = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: macOS gives nothing, or a list that this takes a share in.
            let content = unsafe { Retained::retain(content) };
            // SAFETY: macOS gives nothing, or an error that lives until the block returns.
            let error = unsafe { error.as_ref() };
            let content = content.map(Content).ok_or_else(|| {
                error.map_or_else(|| io::Error::other("macOS gives no reason"), failure)
            });
            let _ = tell.send(content);
        },
    );
    // SAFETY: macOS keeps the block for as long as it needs it, and calls it on any thread, where
    // a `Sender` may be used.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&got) };
    Ok(answer(&list)??.0)
}

fn answer<T>(from: &Receiver<T>) -> io::Result<T> {
    from.recv_timeout(ANSWER_TIME).map_err(|error| match error {
        RecvTimeoutError::Timeout => io::ErrorKind::TimedOut.into(),
        RecvTimeoutError::Disconnected => io::Error::other("macOS dropped the question"),
    })
}

fn failure(error: &NSError) -> io::Error {
    io::Error::other(error.localizedDescription().to_string())
}
