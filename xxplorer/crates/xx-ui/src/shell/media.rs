//! Audio and video in Quick Look on Linux (V6): what the helper plays (`xx_thumb::media`), with
//! a bar under it to pause, move about and mute. Where nothing can play, the thumbnail and the
//! details stay. The Mac's are in `native_look`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, RenderImage, Subscription};
use mkit::slider::{ChangeRequested, InteractionCancelled, InteractionEnded, Slider};
use xx_core::media::format_duration;
use xx_thumb::media::{Frame, Player, State, Tell, Trouble};

use super::preview::{Version, header_button, version};
use super::*;
use crate::widgets::icon_button;

/// The bar's height.
pub(super) const BAR: f32 = 48.;
/// Items passed on the way to another don't start.
const SETTLE: Duration = Duration::from_millis(150);

/// What Quick Look plays.
pub(super) struct Media {
    of: Version,
    player: Option<Player>,
    state: State,
    picture: Option<Arc<RenderImage>>,
    muted: bool,
    /// Once the length is known, in seconds.
    slider: Option<(Entity<Slider>, [Subscription; 3])>,
    /// The slider is held, so it doesn't follow what plays.
    held: bool,
}

/// Whether `e` is something to play. It may still turn out that nothing here can.
fn plays(e: &Entry) -> bool {
    let mime = e.mime.as_deref().unwrap_or_default();
    (mime.starts_with("video/") || mime.starts_with("audio/"))
        && !e.online_only
        && e.is_regular_file()
        && e.size > 0
        && crate::thumbnails::shows_contents(e)
}

fn image(frame: Frame) -> Option<Arc<RenderImage>> {
    // The window takes blue first too.
    let image = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

impl Media {
    /// The bar is there unless nothing here plays at all.
    fn has_bar(&self) -> bool {
        self.state.trouble != Trouble::NoPlayer
    }

    fn tell(&mut self, what: Tell) {
        if let Some(player) = &mut self.player {
            player.tell(what);
        }
    }
}

impl Shell {
    /// Per frame: play what Quick Look shows, and only that.
    pub(super) fn sync_media(&mut self, cx: &mut Context<Self>) {
        let look = &self.preview.looking;
        let one = self.preview.quick_look.is_some() && !look.playing() && !look.in_grid();
        let target = (one && crate::settings::general(cx).play_media)
            .then(|| self.preview_target())
            .flatten()
            .filter(plays);
        let wanted = target.as_ref().map(version);
        if self.preview.media.as_ref().map(|media| &media.of) == wanted.as_ref() {
            return;
        }
        self.stop_media();
        if let Some(of) = wanted
            && let Some(helper) = crate::thumbnails::helper(cx)
        {
            self.start_media(of, helper, cx);
        }
    }

    pub(super) fn stop_media(&mut self) {
        let old = self.preview.media.take();
        let picture = old.and_then(|media| media.picture);
        self.preview.rich.retired.extend(picture);
    }

    fn start_media(&mut self, of: Version, helper: PathBuf, cx: &mut Context<Self>) {
        self.preview.media = Some(Media {
            of: of.clone(),
            player: None,
            state: State::default(),
            picture: None,
            muted: false,
            slider: None,
            held: false,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let (changed, changes) = async_channel::bounded(1);
            let started = this.update(cx, |this, cx| {
                let media = this.media_of(&of)?;
                // A full channel already says so.
                let changed = move || {
                    let _ = changed.try_send(());
                };
                match Player::start(&helper, Path::new(&of.0), changed) {
                    Ok(player) => media.player = Some(player),
                    Err(error) => media.state.trouble = Trouble::Failed(error.to_string()),
                }
                cx.notify();
                Some(())
            });
            if !matches!(started, Ok(Some(()))) {
                return;
            }
            while changes.recv().await.is_ok() {
                let on = this.update(cx, |this, cx| this.media_changed(&of, cx));
                if !matches!(on, Ok(Some(()))) {
                    break;
                }
            }
        })
        .detach();
    }

    fn media_of(&mut self, of: &Version) -> Option<&mut Media> {
        self.preview.media.as_mut().filter(|media| media.of == *of)
    }

    fn media_changed(&mut self, of: &Version, cx: &mut Context<Self>) -> Option<()> {
        let media = self.media_of(of)?;
        let player = media.player.as_ref()?;
        media.state = player.state();
        let picture = player.take_frame().and_then(image);
        let at = media.state.at.as_secs_f64();
        let length = media.state.length.map(|length| length.as_secs_f64());
        let needs_slider = media.slider.is_none() && length.is_some_and(|length| length > 0.);
        if let Some((slider, _)) = media.slider.as_ref().filter(|_| !media.held) {
            slider.update(cx, |slider, cx| slider.set_value(vec![at], cx));
        }
        if picture.is_some() {
            let old = std::mem::replace(&mut media.picture, picture);
            self.preview.rich.retired.extend(old);
        }
        if let Some(length) = length.filter(|_| needs_slider) {
            let slider = Self::media_slider(at, length, cx);
            self.media_of(of)?.slider = Some(slider);
        }
        cx.notify();
        Some(())
    }

    fn media_slider(
        at: f64,
        length: f64,
        cx: &mut Context<Self>,
    ) -> (Entity<Slider>, [Subscription; 3]) {
        let step = (length / 500.).max(0.1);
        let slider = cx.new(|_| Slider::new("Position", at, 0., length, step));
        let subscriptions = [
            cx.subscribe(&slider, |this, _, event: &ChangeRequested, _| {
                if let Some(at) = event.0.first() {
                    this.seek_media(*at, false);
                }
            }),
            cx.subscribe(&slider, |this, _, event: &InteractionEnded, _| {
                if let Some(at) = event.0.first() {
                    this.seek_media(*at, true);
                }
            }),
            cx.subscribe(&slider, |this, _, event: &InteractionCancelled, _| {
                if let Some(at) = event.0.first() {
                    this.seek_media(*at, true);
                }
            }),
        ];
        (slider, subscriptions)
    }

    /// `let_go`: the slider isn't held any more, so go exactly there.
    fn seek_media(&mut self, seconds: f64, let_go: bool) {
        if let Some(media) = &mut self.preview.media {
            media.held = !let_go;
            media.tell(Tell::Seek {
                to: Duration::from_secs_f64(seconds.max(0.)),
                exactly: let_go,
            });
        }
    }

    /// Play or pause. False when nothing here plays.
    pub(super) fn toggle_media(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(media) = &mut self.preview.media else {
            return false;
        };
        if media.player.is_none() || media.state.trouble != Trouble::None {
            return false;
        }
        let tell = match media.state.playing {
            true => Tell::Pause,
            false => Tell::Play,
        };
        media.tell(tell);
        cx.notify();
        true
    }

    fn toggle_media_sound(&mut self, cx: &mut Context<Self>) {
        if let Some(media) = &mut self.preview.media {
            media.muted = !media.muted;
            media.tell(Tell::Mute(media.muted));
            cx.notify();
        }
    }

    /// The video's picture, once there is one.
    pub(super) fn media_picture(&self) -> Option<AnyElement> {
        let picture = self.preview.media.as_ref()?.picture.clone()?;
        let picture = gpui::img(picture)
            .size_full()
            .object_fit(gpui::ObjectFit::Contain);
        Some(
            div()
                .size_full()
                .bg(gpui::black())
                .child(picture)
                .into_any_element(),
        )
    }

    pub(super) fn has_media_bar(&self) -> bool {
        self.preview.media.as_ref().is_some_and(Media::has_bar)
    }

    pub(super) fn media_bar(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let media = self
            .preview
            .media
            .as_ref()
            .filter(|media| media.has_bar())?;
        let bar = div()
            .id("quick-look-media")
            .role(Role::Group)
            .aria_label("Playback")
            .h(px(BAR))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .border_t_1()
            .border_color(p.border)
            .text_size(px(12.));
        if let Trouble::Failed(why) = &media.state.trouble {
            let why = format!("Can't play this here · {why}");
            let text = div().truncate().text_color(p.text_muted).child(why);
            return Some(bar.child(text).into_any_element());
        }
        let playing = media.state.playing;
        let (glyph, label) = match playing {
            true => ("pause", "Pause"),
            false => ("play", "Play"),
        };
        let time = |time: Duration| {
            let text = format_duration(time.as_millis() as u64);
            div().flex_none().text_color(p.text_muted).child(text)
        };
        Some(
            bar.child(
                icon_button("quick-look-media-play", glyph, 28., p.text, p)
                    .role(Role::Button)
                    .aria_label(label)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.toggle_media(cx);
                    })),
            )
            .child(time(media.state.at))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(media.slider.as_ref().map(|(slider, _)| slider.clone())),
            )
            .children(media.state.length.map(time))
            .child(
                header_button("quick-look-media-mute", "Mute", "Mute", media.muted, p).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_media_sound(cx)),
                ),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::os::unix::fs::PermissionsExt;

    /// With a stand-in for the helper: it shows a picture, says where it is, and writes down
    /// what it is told.
    #[gpui::test]
    fn quick_look_plays_a_video_and_stops_with_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let away = tempfile::tempdir().unwrap();
        for name in ["a.mp4", "b.txt"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let (helper, told) = (away.path().join("helper"), away.path().join("told"));
        let script = format!(
            r"#!/bin/sh
printf 'F\002\000\000\000\001\000\000\000\000\000\377\377\000\000\377\377'
printf 'P\001\000\312\232\073\000\000\000\000\000\344\013\124\002\000\000\000'
exec cat > {}
",
            told.display()
        );
        std::fs::write(&helper, script).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            crate::thumbnails::init(cx);
            crate::thumbnails::set_helper(helper, cx);
            cx.bind_keys(super::super::preview::key_bindings());
        });
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(dir.path().to_path_buf(), cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                // As the MIME database would have it.
                shell.listing.update_entries(|e| {
                    let video = e.path.extension().is_some_and(|ext| ext == "mp4");
                    e.mime = Some(if video { "video/mp4" } else { "text/plain" }.into());
                    true
                });
                let video = shell.listing.index_of(&dir.path().join("a.mp4")).unwrap();
                shell.listing.select_only(video);
                shell.toggle_quick_look(window, cx);
            })
        });
        let until = |cx: &mut gpui::VisualTestContext, done: &dyn Fn(&Shell) -> bool| {
            for _ in 0..500 {
                cx.run_until_parked();
                if shell.read_with(cx, |shell, _| done(shell)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("not in five seconds");
        };
        cx.run_until_parked();
        cx.executor().advance_clock(SETTLE);
        until(cx, &|shell| {
            (shell.preview.media.as_ref()).is_some_and(|media| media.slider.is_some())
        });
        shell.read_with(cx, |shell, cx| {
            let media = shell.preview.media.as_ref().unwrap();
            assert!(media.picture.is_some() && media.state.playing);
            assert_eq!(media.state.at, Duration::from_secs(1));
            assert_eq!(media.state.length, Some(Duration::from_secs(10)));
            let (slider, _) = media.slider.as_ref().unwrap();
            assert_eq!(slider.read(cx).values(), [1.]);
            assert!(shell.has_media_bar());
        });
        cx.simulate_keystrokes("k");
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.seek_media(2.5, false);
                assert!(shell.preview.media.as_ref().unwrap().held);
                shell.seek_media(3., true);
                shell.toggle_media_sound(cx);
            })
        });
        let orders = "pause\nnear 2500000000\nseek 3000000000\nmute 1\n";
        until(cx, &|_| {
            std::fs::read_to_string(&told).is_ok_and(|told| told == orders)
        });

        // The next item isn't media, so nothing goes on playing.
        cx.simulate_keystrokes("down");
        until(cx, &|shell| shell.preview.media.is_none());
        cx.simulate_keystrokes("up");
        until(cx, &|shell| shell.preview.media.is_some());
        cx.simulate_keystrokes("escape");
        until(cx, &|shell| shell.preview.media.is_none());
    }
}
