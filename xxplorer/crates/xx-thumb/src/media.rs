//! Playing audio and video in Quick Look on Linux (V6), through the system's GStreamer.
//!
//! Decoders never run in the app, so the helper plays: `xxplorer-thumbnailer play PATH`. It
//! sends pictures and where it is on its standard output, and is told what to do on its
//! standard input, a line at a time. The sound it plays itself. When the app ends or closes the
//! player its input closes, and it ends too.
//!
//! GStreamer is loaded when it is needed. Where it isn't installed, nothing plays.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(target_os = "linux")]
mod gstreamer;

/// Larger pictures are made this small, in their own shape, before they are sent.
pub const MAX_WIDTH: u32 = 1280;
pub const MAX_HEIGHT: u32 = 720;

/// The helper's exit code when GStreamer isn't here.
const EXIT_NO_PLAYER: i32 = 3;

/// One picture, as blue, green, red and alpha bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
enum Message {
    Frame(Frame),
    /// Where it is and how long it all is (if known), and whether it is moving.
    Position {
        at: Duration,
        length: Option<Duration>,
        playing: bool,
    },
    Ended,
    Failed(String),
}

impl Message {
    #[cfg(any(target_os = "linux", test))]
    fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let nanos = |time: Duration| (time.as_nanos() as u64).to_le_bytes();
        match self {
            Message::Frame(frame) => {
                to.write_all(b"F")?;
                to.write_all(&frame.width.to_le_bytes())?;
                to.write_all(&frame.height.to_le_bytes())?;
                to.write_all(&frame.bgra)?;
            }
            Message::Position {
                at,
                length,
                playing,
            } => {
                to.write_all(&[b'P', u8::from(*playing)])?;
                to.write_all(&nanos(*at))?;
                to.write_all(&length.map_or([0xff; 8], nanos))?;
            }
            Message::Ended => to.write_all(b"E")?,
            Message::Failed(why) => {
                let why = &why.as_bytes()[..why.len().min(2000)];
                to.write_all(b"X")?;
                to.write_all(&(why.len() as u32).to_le_bytes())?;
                to.write_all(why)?;
            }
        }
        to.flush()
    }

    /// The other end met the file's contents, so its sizes aren't trusted.
    fn read(from: &mut impl Read) -> io::Result<Self> {
        fn bytes<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
            let mut bytes = [0; N];
            from.read_exact(&mut bytes)?;
            Ok(bytes)
        }
        let long = |from: &mut _| bytes(from).map(u64::from_le_bytes);
        let short = |from: &mut _| bytes(from).map(u32::from_le_bytes);
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "not what a player sends");
        let mut from = from;
        Ok(match bytes(from)? {
            [b'F'] => {
                let (width, height) = (short(&mut from)?, short(&mut from)?);
                if !(1..=MAX_WIDTH).contains(&width) || !(1..=MAX_HEIGHT).contains(&height) {
                    return Err(bad());
                }
                let mut bgra = vec![0; (width * height * 4) as usize];
                from.read_exact(&mut bgra)?;
                Message::Frame(Frame {
                    width,
                    height,
                    bgra,
                })
            }
            [b'P'] => {
                let [playing] = bytes(from)?;
                let (at, length) = (long(&mut from)?, long(&mut from)?);
                Message::Position {
                    at: Duration::from_nanos(at),
                    length: (length != u64::MAX).then(|| Duration::from_nanos(length)),
                    playing: playing != 0,
                }
            }
            [b'E'] => Message::Ended,
            [b'X'] => {
                let length = short(&mut from)?;
                if length > 2000 {
                    return Err(bad());
                }
                let mut why = vec![0; length as usize];
                from.read_exact(&mut why)?;
                Message::Failed(String::from_utf8_lossy(&why).into_owned())
            }
            _ => return Err(bad()),
        })
    }
}

/// What to do, as a line on the helper's input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tell {
    Play,
    Pause,
    /// Go to this time. `exactly`: not just to the nearest picture that stands alone, which is
    /// faster and good enough while dragging.
    Seek {
        to: Duration,
        exactly: bool,
    },
    Mute(bool),
}

impl Tell {
    fn line(self) -> String {
        match self {
            Tell::Play => "play\n".into(),
            Tell::Pause => "pause\n".into(),
            Tell::Seek { to, exactly } => {
                let how = if exactly { "seek" } else { "near" };
                format!("{how} {}\n", to.as_nanos())
            }
            Tell::Mute(mute) => format!("mute {}\n", u8::from(mute)),
        }
    }

    #[cfg(any(target_os = "linux", test))]
    fn parse(line: &str) -> Option<Self> {
        let (what, with) = line
            .trim_end()
            .split_once(' ')
            .unwrap_or((line.trim_end(), ""));
        let to = || with.parse().ok().map(Duration::from_nanos);
        Some(match what {
            "play" => Tell::Play,
            "pause" => Tell::Pause,
            "seek" => Tell::Seek {
                to: to()?,
                exactly: true,
            },
            "near" => Tell::Seek {
                to: to()?,
                exactly: false,
            },
            "mute" => Tell::Mute(with == "1"),
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Trouble {
    #[default]
    None,
    /// GStreamer isn't installed.
    NoPlayer,
    /// This file can't be played, and why.
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub at: Duration,
    pub length: Option<Duration>,
    pub playing: bool,
    pub ended: bool,
    pub trouble: Trouble,
}

#[derive(Default)]
struct Shared {
    state: State,
    /// Only the newest: one the app was too slow for is passed over.
    frame: Option<Frame>,
}

/// A helper playing one file. Dropping it stops the helper.
pub struct Player {
    child: Arc<Mutex<Child>>,
    tell: Option<ChildStdin>,
    shared: Arc<Mutex<Shared>>,
}

impl Player {
    /// Start `path` playing. `changed` is called, on another thread, when there is a new
    /// picture or the state is another.
    pub fn start(
        helper: &Path,
        path: &Path,
        changed: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let mut child = xx_core::paths::no_window(&mut Command::new(helper))
            .arg("play")
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let tell = child.stdin.take();
        let said = child.stdout.take().expect("piped");
        let child = Arc::new(Mutex::new(child));
        let shared = Arc::<Mutex<Shared>>::default();
        std::thread::Builder::new()
            .name("media-frames".into())
            .spawn({
                let (child, shared) = (child.clone(), shared.clone());
                move || listen(said, &child, &shared, changed)
            })?;
        Ok(Self {
            child,
            tell,
            shared,
        })
    }

    pub fn tell(&mut self, what: Tell) {
        // The state says when it has ended.
        if let Some(to) = &mut self.tell {
            let _ = to.write_all(what.line().as_bytes());
        }
    }

    pub fn state(&self) -> State {
        self.shared.lock().unwrap().state.clone()
    }

    /// The newest picture, if there is one since the last time.
    pub fn take_frame(&self) -> Option<Frame> {
        self.shared.lock().unwrap().frame.take()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.tell = None;
        // The thread that listens then finds the output closed, and waits for it.
        let _ = self.child.lock().unwrap().kill();
    }
}

fn listen(said: impl Read, child: &Mutex<Child>, shared: &Mutex<Shared>, changed: impl Fn()) {
    let mut said = io::BufReader::with_capacity(1 << 20, said);
    while let Ok(message) = Message::read(&mut said) {
        let mut shared = shared.lock().unwrap();
        let state = &mut shared.state;
        match message {
            Message::Frame(frame) => shared.frame = Some(frame),
            Message::Position {
                at,
                length,
                playing,
            } => {
                let new = State {
                    at,
                    length: length.or(state.length),
                    playing,
                    ended: state.ended && !playing,
                    trouble: std::mem::take(&mut state.trouble),
                };
                *state = new;
            }
            Message::Ended => (state.ended, state.playing) = (true, false),
            Message::Failed(why) => {
                state.playing = false;
                state.trouble = Trouble::Failed(why);
            }
        }
        drop(shared);
        changed();
    }
    drop(said);
    // It closed its output, so it is ending. One that isn't is stopped.
    let status = {
        let mut child = child.lock().unwrap();
        let mut status = child.try_wait().ok().flatten();
        for _ in 0..50 {
            if status.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            status = child.try_wait().ok().flatten();
        }
        status.or_else(|| {
            let _ = child.kill();
            child.wait().ok()
        })
    };
    let state = &mut shared.lock().unwrap().state;
    state.playing = false;
    if status.and_then(|status| status.code()) == Some(EXIT_NO_PLAYER) {
        state.trouble = Trouble::NoPlayer;
    } else if state.trouble == Trouble::None {
        state.trouble = Trouble::Failed("The player stopped".into());
    }
    changed();
}

/// The helper's side: play `path` until told to stop. Returns the exit code.
pub fn main(path: &Path) -> i32 {
    #[cfg(target_os = "linux")]
    return gstreamer::main(path);
    // The Mac's own Quick Look plays there. Windows has no player yet.
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        EXIT_NO_PLAYER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_orders_arrive_as_sent() {
        let messages = [
            Message::Frame(Frame {
                width: 2,
                height: 1,
                bgra: vec![1, 2, 3, 4, 5, 6, 7, 8],
            }),
            Message::Position {
                at: Duration::from_millis(1500),
                length: None,
                playing: true,
            },
            Message::Position {
                at: Duration::ZERO,
                length: Some(Duration::from_secs(9)),
                playing: false,
            },
            Message::Ended,
            Message::Failed("no codec".into()),
        ];
        let mut sent = Vec::new();
        for message in &messages {
            message.write(&mut sent).unwrap();
        }
        let mut from = &sent[..];
        for message in &messages {
            assert_eq!(&Message::read(&mut from).unwrap(), message);
        }
        assert!(Message::read(&mut from).is_err(), "nothing more");

        for tell in [
            Tell::Play,
            Tell::Pause,
            Tell::Seek {
                to: Duration::from_millis(2500),
                exactly: true,
            },
            Tell::Seek {
                to: Duration::ZERO,
                exactly: false,
            },
            Tell::Mute(true),
            Tell::Mute(false),
        ] {
            assert_eq!(Tell::parse(&tell.line()), Some(tell));
        }
        assert_eq!(Tell::parse("seek soon\n"), None);
        assert_eq!(Tell::parse("other\n"), None);
    }

    #[test]
    fn sizes_from_the_helper_are_checked() {
        let frame = |width: u32, height: u32| {
            let mut sent = b"F".to_vec();
            sent.extend(width.to_le_bytes());
            sent.extend(height.to_le_bytes());
            Message::read(&mut &sent[..]).unwrap_err().kind()
        };
        assert_eq!(frame(u32::MAX, u32::MAX), io::ErrorKind::InvalidData);
        assert_eq!(frame(0, 5), io::ErrorKind::InvalidData);
        let long = [b"X".as_slice(), &u32::MAX.to_le_bytes()].concat();
        assert!(Message::read(&mut &long[..]).is_err());
        assert!(Message::read(&mut &b"?"[..]).is_err());
    }

    /// With a stand-in for the helper.
    #[cfg(unix)]
    #[test]
    fn a_player_follows_its_helper_and_ends_with_it() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let play = |script: &str| {
            let helper = temp.path().join("helper");
            std::fs::write(&helper, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
            let (sender, changed) = std::sync::mpsc::channel();
            let player = Player::start(&helper, Path::new("/a.mp4"), move || {
                let _ = sender.send(());
            });
            (player.unwrap(), changed)
        };
        let soon = Duration::from_secs(10);
        let (player, changed) = play("exit 3");
        changed.recv_timeout(soon).unwrap();
        assert_eq!(player.state().trouble, Trouble::NoPlayer);

        // One red dot, then an end, then what it is told decides.
        let (mut player, changed) = play(
            r"printf 'F\001\000\000\000\001\000\000\000\000\000\377\377E'; read a; [ $a = play ] && printf 'X\002\000\000\000no'",
        );
        changed.recv_timeout(soon).unwrap();
        let frame = player.take_frame().unwrap();
        assert_eq!((frame.width, frame.bgra), (1, vec![0, 0, 255, 255]));
        assert!(player.take_frame().is_none());
        changed.recv_timeout(soon).unwrap();
        assert!(player.state().ended);
        player.tell(Tell::Play);
        changed.recv_timeout(soon).unwrap();
        assert_eq!(player.state().trouble, Trouble::Failed("no".into()));

        let (player, changed) = play("exec sleep 60");
        drop(player);
        changed.recv_timeout(soon).unwrap();
    }

    /// With the real helper and GStreamer: `XX_TEST_HELPER` is a built `xxplorer-thumbnailer`,
    /// `XX_TEST_VIDEO` and `XX_TEST_SONG` are files of a few seconds (the video's first
    /// picture lying down).
    #[ignore = "needs GStreamer and files to play"]
    #[test]
    fn real_files_play_pause_seek_and_end() {
        let var = |name: &str| std::path::PathBuf::from(std::env::var_os(name).expect(name));
        let start = |path: &Path| Player::start(&var("XX_TEST_HELPER"), path, || {}).unwrap();
        let until = |player: &Player, what: &str, done: &dyn Fn(&State) -> bool| {
            for _ in 0..1000 {
                let state = player.state();
                if done(&state) {
                    return state;
                }
                assert_eq!(state.trouble, Trouble::None, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("not in ten seconds: {what}: {:?}", player.state());
        };
        let frame = |player: &Player| {
            for _ in 0..1000 {
                if let Some(frame) = player.take_frame() {
                    return frame;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no picture: {:?}", player.state());
        };
        let secs = Duration::from_secs_f32;

        let mut player = start(&var("XX_TEST_VIDEO"));
        let first = frame(&player);
        assert!(first.width > first.height && first.width <= MAX_WIDTH);
        assert!(first.bgra.chunks(4).all(|dot| dot[3] == 255), "solid");
        let state = until(&player, "it moves", &|s| s.playing && s.at > secs(0.4));
        let length = state.length.expect("its length");
        player.tell(Tell::Mute(true));
        player.tell(Tell::Pause);
        let at = until(&player, "it pauses", &|s| !s.playing).at;
        std::thread::sleep(secs(0.4));
        assert!(player.state().at < at + secs(0.1), "it stands still");
        let _ = player.take_frame();
        // The picture follows a seek while it stands still.
        let to = length.mul_f32(0.7);
        player.tell(Tell::Seek { to, exactly: true });
        frame(&player);
        let near = |at: Duration| at.abs_diff(to) < secs(0.3);
        until(&player, "it seeks", &|s| near(s.at) && !s.playing);
        player.tell(Tell::Play);
        let state = until(&player, "it ends", &|s| s.ended);
        assert!(!state.playing && state.at + secs(0.3) > length);
        player.tell(Tell::Play);
        until(&player, "it plays again", &|s| {
            s.playing && !s.ended && s.at < length / 2
        });
        drop(player);

        let mut player = start(&var("XX_TEST_SONG"));
        until(&player, "a song plays", &|s| s.playing && s.at > secs(0.3));
        assert!(player.take_frame().is_none());
        player.tell(Tell::Pause);
        until(&player, "a song pauses", &|s| !s.playing);

        let bad = start(Path::new("/etc/passwd"));
        for _ in 0..1000 {
            if bad.state().trouble != Trouble::None {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(bad.state().trouble, Trouble::Failed(_)));
    }
}
