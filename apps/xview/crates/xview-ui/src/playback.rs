//! Play animations and step through the frames or pages of a picture.
use std::{
    io::{self, BufReader},
    path::PathBuf,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use blackbird::Palette;
use gpui::{Context, Window, div, prelude::*, px};
use image::RgbaImage;
use xview_core::{Views, frames::Message, image_edit::ImageEdit};

use crate::{Status, Viewer, button};

gpui::actions!(xview_playback, [TogglePlay, NextView, PreviousView]);

pub const BAR: f32 = 44.;
/// A short animation stays decoded. A longer one is decoded again on each pass.
const CACHE_BYTES: usize = 128 << 20;

pub enum Reply {
    Frame {
        image: Arc<RgbaImage>,
        delay: Duration,
    },
    /// The requested frame is past the last one.
    End { count: u32, plays: Option<u32> },
}

type Answer = async_channel::Sender<Result<Reply, String>>;

struct Client {
    requests: mpsc::Sender<(u32, Answer)>,
    worker: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        stop(&self.worker);
    }
}

impl Client {
    fn new(executable: PathBuf, path: PathBuf, edit: ImageEdit) -> Self {
        let (requests, receiver) = mpsc::channel::<(u32, Answer)>();
        let worker = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let mut source = Source {
            executable,
            path,
            edit,
            worker: worker.clone(),
            stopped: stopped.clone(),
            stream: None,
            cache: Some(Vec::new()),
            cached_bytes: 0,
            end: None,
        };
        thread::spawn(move || {
            for (index, answer) in receiver {
                let reply = source.get(index).map_err(|error| error.to_string());
                let _ = answer.send_blocking(reply);
            }
            stop(&source.worker);
        });
        Self {
            requests,
            worker,
            stopped,
        }
    }

    fn request(&self, index: u32) -> async_channel::Receiver<Result<Reply, String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.requests.send((index, tx));
        rx
    }
}

fn stop(worker: &Mutex<Option<Child>>) {
    let child = worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Finds frames by number, from memory or from a worker that decodes them in order.
struct Source {
    executable: PathBuf,
    path: PathBuf,
    edit: ImageEdit,
    worker: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
    /// The running worker's output and the number of its next frame.
    stream: Option<(BufReader<ChildStdout>, u32)>,
    /// The frames from the first one on. None once they take too much memory.
    cache: Option<Vec<(Arc<RgbaImage>, Duration)>>,
    cached_bytes: usize,
    end: Option<(u32, Option<u32>)>,
}

impl Source {
    fn get(&mut self, index: u32) -> io::Result<Reply> {
        if let Some((count, plays)) = self.end
            && index >= count
        {
            return Ok(Reply::End { count, plays });
        }
        if let Some((image, delay)) = self.cache.as_ref().and_then(|c| c.get(index as usize)) {
            return Ok(Reply::Frame {
                image: image.clone(),
                delay: *delay,
            });
        }
        if self.stream.as_ref().is_none_or(|(_, next)| *next != index) {
            self.start(index)?;
        }
        let Some((input, next)) = &mut self.stream else {
            return Err(io::Error::other("The animation stopped"));
        };
        match Message::read(input) {
            Ok(Message::Frame(frame)) => {
                *next += 1;
                let image = Arc::new(frame.image);
                // As browsers do: files that ask for no delay were made for slower viewers.
                let delay = Duration::from_millis(match frame.delay_ms {
                    0..=10 => 100,
                    delay => delay.into(),
                });
                self.keep(index, &image, delay);
                Ok(Reply::Frame { image, delay })
            }
            Ok(Message::End { plays }) if index > 0 => {
                self.stream = None;
                stop(&self.worker);
                self.end = Some((index, plays));
                Ok(Reply::End {
                    count: index,
                    plays,
                })
            }
            _ => {
                self.stream = None;
                stop(&self.worker);
                Err(io::Error::other("Could not read the rest of the animation"))
            }
        }
    }

    fn keep(&mut self, index: u32, image: &Arc<RgbaImage>, delay: Duration) {
        let Some(cache) = &mut self.cache else { return };
        if cache.len() != index as usize {
            return;
        }
        self.cached_bytes += image.as_raw().len();
        if self.cached_bytes > CACHE_BYTES {
            self.cache = None;
        } else {
            cache.push((image.clone(), delay));
        }
    }

    fn start(&mut self, index: u32) -> io::Result<()> {
        self.stream = None;
        stop(&self.worker);
        let mut child = Command::new(&self.executable)
            .arg("--frame-worker")
            .arg(std::process::id().to_string())
            .arg(self.edit.rotation.to_string())
            .arg(&self.path)
            .args(self.edit.crop.map(|part| part.to_string()))
            .arg(index.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = child.stdout.take().expect("piped frame worker");
        *self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child);
        // The viewer may have moved on while the worker was starting.
        if self.stopped.load(Ordering::Relaxed) {
            stop(&self.worker);
        }
        self.stream = Some((BufReader::with_capacity(1 << 20, output), index));
        Ok(())
    }
}

pub struct Playback {
    client: Client,
    pub playing: bool,
    count: Option<u32>,
    error: Option<String>,
    /// Changes when playback starts, stops or steps, which ends the tasks from before.
    generation: u64,
}

impl Viewer {
    /// What the bar under the toolbar steps through, if this picture has more than one view.
    fn views(&self) -> Views {
        self.picture
            .as_ref()
            .map_or(Views::Single, |picture| picture.info.views)
    }

    pub(super) fn view_bar_height(&self) -> f32 {
        if self.views() == Views::Single {
            0.
        } else {
            BAR
        }
    }

    pub(super) fn start_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.views() != Views::Animation {
            return;
        }
        let entry = &mut self.entries[self.active];
        let playing = !entry.paused;
        self.playback = Some(Playback {
            client: Client::new(
                self.executable.clone(),
                entry.path.clone(),
                entry.edits().current,
            ),
            playing,
            count: None,
            error: None,
            generation: 0,
        });
        if playing {
            self.play(window, cx);
        }
    }

    pub(super) fn toggle_play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(playback) = &mut self.playback else {
            return;
        };
        let entry = &mut self.entries[self.active];
        playback.playing = !playback.playing;
        playback.generation += 1;
        entry.paused = !playback.playing;
        if playback.playing {
            // Play again after the last frame of an animation that has ended.
            if playback.count.is_some_and(|n| entry.view_index + 1 >= n) {
                entry.view_index = 0;
            }
            self.play(window, cx);
        }
        cx.notify();
    }

    pub(super) fn pause(&mut self, cx: &mut Context<Self>) {
        if let Some(playback) = &mut self.playback {
            playback.playing = false;
            playback.generation += 1;
            self.entries[self.active].paused = true;
            cx.notify();
        }
    }

    fn play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(playback) = &mut self.playback else {
            return;
        };
        playback.generation += 1;
        let generation = playback.generation;
        let mut wanted = self.entries[self.active].view_index;
        cx.spawn_in(window, async move |this, cx| {
            let mut due = Instant::now();
            let mut passes = 0;
            loop {
                let Ok(Some(answer)) = this.update(cx, |viewer, _| {
                    let playback = viewer.current_playback(generation)?;
                    Some(playback.client.request(wanted))
                }) else {
                    return;
                };
                match answer.recv().await {
                    Ok(Ok(Reply::Frame { image, delay })) => {
                        let wait = due.saturating_duration_since(Instant::now());
                        if !wait.is_zero() {
                            cx.background_executor().timer(wait).await;
                        }
                        let shown = this.update_in(cx, |viewer, window, cx| {
                            viewer.current_playback(generation)?;
                            viewer.show_frame(wanted, image, window, cx);
                            Some(())
                        });
                        if !matches!(shown, Ok(Some(()))) {
                            return;
                        }
                        // After a slow frame go on from now, without rushing to catch up.
                        due = due.max(Instant::now()) + delay;
                        wanted += 1;
                    }
                    Ok(Ok(Reply::End { count, plays })) => {
                        passes += 1;
                        wanted = 0;
                        let done = plays.is_some_and(|plays| passes >= plays);
                        let _ = this.update(cx, |viewer, cx| {
                            if let Some(playback) = viewer.current_playback(generation) {
                                playback.count = Some(count);
                                if done {
                                    viewer.pause(cx);
                                }
                                cx.notify();
                            }
                        });
                        if done {
                            return;
                        }
                    }
                    failed => {
                        let _ = this.update(cx, |viewer, cx| {
                            viewer.frame_failed(generation, failed, cx);
                        });
                        return;
                    }
                }
            }
        })
        .detach();
    }

    fn current_playback(&mut self, generation: u64) -> Option<&mut Playback> {
        self.playback
            .as_mut()
            .filter(|playback| playback.generation == generation)
    }

    fn frame_failed(
        &mut self,
        generation: u64,
        answer: Result<Result<Reply, String>, async_channel::RecvError>,
        cx: &mut Context<Self>,
    ) {
        if let Some(playback) = self.current_playback(generation) {
            playback.error = Some(match answer {
                Ok(Err(error)) => error,
                _ => "The animation stopped".into(),
            });
            self.pause(cx);
        }
    }

    fn show_frame(
        &mut self,
        index: u32,
        image: Arc<RgbaImage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(picture) = &mut self.picture {
            picture.replace(image, window);
            self.entries[self.active].view_index = index;
            cx.notify();
        }
    }

    pub(super) fn step_view(&mut self, delta: i64, window: &mut Window, cx: &mut Context<Self>) {
        let current = i64::from(self.entries.get(self.active).map_or(0, |e| e.view_index));
        self.go_to_view(current + delta, window, cx);
    }

    /// Show a page, or stop at a frame. Frames wrap around at either end and pages don't.
    pub(super) fn go_to_view(&mut self, target: i64, window: &mut Window, cx: &mut Context<Self>) {
        match self.views() {
            Views::Single => {}
            Views::Pages(count) => {
                let entry = &mut self.entries[self.active];
                let target = target.clamp(0, i64::from(count) - 1) as u32;
                if target != entry.view_index && !matches!(self.status, Status::Loading) {
                    entry.view_index = target;
                    entry.view.offset = [0.; 2];
                    self.select(self.active, window, cx);
                }
            }
            Views::Animation => {
                self.pause(cx);
                let Some(playback) = &mut self.playback else {
                    return;
                };
                playback.error = None;
                let target = match playback.count {
                    Some(count) => target.rem_euclid(i64::from(count)) as u32,
                    None => target.max(0) as u32,
                };
                self.show_view(target, window, cx);
            }
        }
    }

    fn show_view(&mut self, target: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(playback) = &mut self.playback else {
            return;
        };
        let generation = playback.generation;
        let answer = playback.client.request(target);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.recv().await;
            let _ = this.update_in(cx, |viewer, window, cx| {
                let Some(playback) = viewer.current_playback(generation) else {
                    return;
                };
                match answer {
                    Ok(Ok(Reply::Frame { image, .. })) => {
                        viewer.show_frame(target, image, window, cx);
                    }
                    Ok(Ok(Reply::End { count, .. })) => {
                        playback.count = Some(count);
                        viewer.show_view(0, window, cx);
                    }
                    failed => viewer.frame_failed(generation, failed, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn view_bar(&self, palette: Palette) -> Option<impl IntoElement + use<>> {
        let views = self.views();
        let index = self.entries.get(self.active)?.view_index + 1;
        let bar = div()
            .id("view-bar")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(BAR))
            .flex_shrink_0()
            .bg(palette.bg_panel)
            .border_b_1()
            .border_color(palette.border_subtle);
        match views {
            Views::Single => None,
            Views::Pages(count) => Some(
                bar.child(button("Previous Page", PreviousView, palette))
                    .child(button("Next Page", NextView, palette))
                    .child(format!("Page {index} of {count}")),
            ),
            Views::Animation => {
                let playback = self.playback.as_ref();
                let playing = playback.map_or(!self.entries[self.active].paused, |p| p.playing);
                let position = match playback.and_then(|p| p.count) {
                    Some(count) => format!("Frame {index} of {count}"),
                    None => format!("Frame {index}"),
                };
                Some(
                    bar.child(button(
                        if playing { "Pause" } else { "Play" },
                        TogglePlay,
                        palette,
                    ))
                    .child(button("Previous Frame", PreviousView, palette))
                    .child(button("Next Frame", NextView, palette))
                    .child(position)
                    .children(playback.and_then(|p| p.error.clone()).map(|error| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(palette.status_error)
                            .child(error)
                    })),
                )
            }
        }
    }
}
