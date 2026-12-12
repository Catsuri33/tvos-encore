//! Slint on matte-sdk: the platform Encore's UI runs on when sandboxed
//! (`src/host.rs` installs it). Matte's `examples/hello-sandboxed/src/platform.rs`,
//! as it says to: copied, not changed but for these lines.
//!
//! - Slint's software renderer draws into the surface's buffer 0, at the
//!   stage's size (1920x1080 times the screen's scale, the first `Resize`).
//!   One buffer is enough: the shell copies a frame when it is committed
//!   and gives the buffer back at once (`Released`), so Slint's partial
//!   redraws (`ReusedBuffer`) stay correct, and only the damage is sent.
//! - A frame is drawn only after the shell's `Frame` event: the display's
//!   pace (decision 0039).
//! - `slint::invoke_from_event_loop` works: jobs from other threads wake
//!   the loop with the SDK's `Waker`.
//! - Everything else the system says goes to the handler of [`on_event`],
//!   on the UI thread.

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter, WindowEvent};
use slint::{EventLoopError, PhysicalSize, PlatformError};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use matte_sdk::{App, Event, Rect};

/// The stage apps are designed for: frames are this times the scale.
pub const STAGE: (u32, u32) = (1920, 1080);

type Job = Box<dyn FnOnce() + Send>;

static QUIT: AtomicBool = AtomicBool::new(false);

thread_local! {
    static APP: Cell<Option<&'static App>> = const { Cell::new(None) };
    static HANDLER: RefCell<Option<Box<dyn FnMut(Event)>>> = const { RefCell::new(None) };
}

/// The app's connection to the system (after [`install`]), on the UI
/// thread: for closures given to `slint::invoke_from_event_loop`.
pub fn app() -> &'static App {
    APP.with(|a| a.get()).expect("platform::install first")
}

/// What the app hears: `Open`, `Action`, `Text`, `Visible`, `Stop`, ...
/// (not the frame bookkeeping). The last handler set wins.
pub fn on_event(f: impl FnMut(Event) + 'static) {
    HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(f)));
}

fn deliver(e: Event) {
    // Out of its cell while it runs: it may set another.
    let h = HANDLER.with(|h| h.borrow_mut().take());
    if let Some(mut h) = h {
        h(e);
        HANDLER.with(|slot| {
            let mut s = slot.borrow_mut();
            if s.is_none() {
                *s = Some(h);
            }
        });
    }
}

struct Proxy {
    jobs: Arc<Mutex<Vec<Job>>>,
    waker: matte_sdk::Waker,
}

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        QUIT.store(true, Ordering::Release);
        self.waker.wake();
        Ok(())
    }

    fn invoke_from_event_loop(&self, job: Job) -> Result<(), EventLoopError> {
        self.jobs
            .lock()
            .map_err(|_| EventLoopError::EventLoopTerminated)?
            .push(job);
        if self.waker.wake() {
            Ok(())
        } else {
            Err(EventLoopError::EventLoopTerminated)
        }
    }
}

struct TvPlatform {
    window: Rc<MinimalSoftwareWindow>,
    app: &'static App,
    jobs: Arc<Mutex<Vec<Job>>>,
    start: Instant,
}

/// Connect Slint to the system. First thing in `main`, before any Slint
/// component is made; `app` lives as long as the process
/// (`Box::leak(Box::new(App::connect()?))`).
pub fn install(app: &'static App) {
    APP.with(|a| a.set(Some(app)));
    slint::platform::set_platform(Box::new(TvPlatform {
        window: MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer),
        app,
        jobs: Arc::default(),
        start: Instant::now(),
    }))
    .expect("the only Slint platform");
}

impl Platform for TvPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy {
            jobs: self.jobs.clone(),
            waker: self.app.waker(),
        }))
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        let app = self.app;
        // The stage's size comes first; what comes before it (the link to
        // open) is the app's.
        let (w, h) = loop {
            match app.next_event() {
                Some(Event::Resize(w, h)) => break (w, h),
                Some(Event::Closed | Event::Stop) | None => return Ok(()),
                Some(e) => deliver(e),
            }
        };
        let mut surface = app
            .create_surface(w, h)
            .map_err(|e| PlatformError::Other(format!("no surface: {e}")))?;
        self.window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: w as f32 / STAGE.0 as f32,
        });
        self.window.set_size(PhysicalSize::new(w, h));
        self.window.request_redraw();

        let (mut free, mut frame_due, mut ready) = (true, true, false);
        loop {
            slint::platform::update_timers_and_animations();
            let jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
            for job in jobs {
                job();
            }
            if QUIT.load(Ordering::Acquire) {
                return Ok(());
            }
            if free && frame_due {
                let mut damage = Vec::new();
                let bytes = surface.buffer_mut(0);
                // The buffer is R, G, B, A bytes, premultiplied: what
                // PremultipliedRgbaColor is.
                let pixels = unsafe {
                    std::slice::from_raw_parts_mut(
                        bytes.as_mut_ptr().cast::<PremultipliedRgbaColor>(),
                        bytes.len() / 4,
                    )
                };
                self.window.draw_if_needed(|r| {
                    let region = r.render(&mut pixels[..(w * h) as usize], w as usize);
                    damage = region
                        .iter()
                        .map(|(p, s)| Rect {
                            x: p.x.max(0) as i64,
                            y: p.y.max(0) as i64,
                            w: s.width as i64,
                            h: s.height as i64,
                        })
                        .filter(|r| r.w > 0 && r.h > 0)
                        .collect();
                });
                if !damage.is_empty() {
                    if let Err(e) = surface.commit(0, &damage) {
                        eprintln!("commit: {e}");
                    }
                    (free, frame_due) = (false, false);
                    if !ready {
                        // An update that never says so is rolled back.
                        let _ = app.ready();
                        ready = true;
                    }
                }
            }
            let wait = if self.window.window().has_active_animations() {
                Duration::from_millis(16)
            } else {
                slint::platform::duration_until_next_timer_update()
                    .unwrap_or(Duration::from_secs(1))
                    .min(Duration::from_secs(1))
            };
            let mut next = match app.next_event_timeout(wait) {
                Ok(e) => Some(e),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            };
            while let Some(e) = next {
                match e {
                    Event::Released(0) => free = true,
                    Event::Released(_) => {}
                    Event::Frame => frame_due = true,
                    Event::Wake => {}
                    // The surface keeps its size: the shell scales it.
                    Event::Resize(..) => {}
                    Event::Closed => return Ok(()),
                    Event::Stop => {
                        deliver(Event::Stop);
                        return Ok(());
                    }
                    e => deliver(e),
                }
                next = app.try_next_event();
            }
        }
    }
}
