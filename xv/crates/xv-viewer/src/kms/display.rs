//! Scan out the decoder's NV12 DMA-BUF through an atomic KMS plane.
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use drm::Device as _;
use drm::buffer::{Buffer as _, DrmFourcc, DrmModifier, Handle, PlanarBuffer};
use drm::control::{
    self, AtomicCommitFlags as Commit, Device as _, FbCmd2Flags, PlaneType, atomic::AtomicModeReq,
    connector, crtc, dumbbuffer::DumbBuffer, framebuffer, property,
};

use crate::decode::pi::Picture;
use crate::menu;

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl control::Device for Card {}

pub struct Display {
    path: String,
    card: Arc<Card>,
    crtc: crtc::Handle,
    mode: control::Mode,
    plane: Properties,
    setup: AtomicModeReq,
    restore: AtomicModeReq,
    mode_blobs: Vec<u64>,
    current: Option<Scanout>,
    menu: Option<MenuScanout>,
}

impl Display {
    pub fn open() -> Result<Self> {
        let cards = if let Some(card) = std::env::var_os("XV_KMS_CARD") {
            vec![PathBuf::from(card)]
        } else {
            let mut paths: Vec<_> = std::fs::read_dir("/dev/dri")?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.strip_prefix("card"))
                        .is_some_and(|number| number.parse::<u32>().is_ok())
                })
                .collect();
            paths.sort_by_cached_key(|path| {
                let driver = std::fs::read_link(
                    Path::new("/sys/class/drm")
                        .join(path.file_name().unwrap())
                        .join("device/driver"),
                )
                .ok();
                (
                    !driver.as_ref().is_some_and(|d| d.ends_with("vc4-drm")),
                    path.clone(),
                )
            });
            paths
        };
        let mut failures = Vec::new();
        for path in cards {
            match Self::open_card(&path) {
                Ok(display) => return Ok(display),
                Err(error) => failures.push(format!("{}: {error:#}", path.display())),
            }
        }
        bail!(
            "no DRM card available for direct TV playback ({})",
            failures.join("; ")
        );
    }

    fn open_card(path: &Path) -> Result<Self> {
        let card = Arc::new(Card(OpenOptions::new().read(true).write(true).open(path)?));
        card.acquire_master_lock()
            .context("cannot acquire DRM master from this session")?;
        ensure!(
            card.get_driver_capability(drm::DriverCapability::MonotonicTimestamp)? != 0,
            "KMS does not provide monotonic page-flip timestamps"
        );
        card.set_client_capability(drm::ClientCapability::UniversalPlanes, true)?;
        card.set_client_capability(drm::ClientCapability::Atomic, true)?;
        let resources = card.resource_handles()?;
        let mut choice = None;
        for connector in resources
            .connectors()
            .iter()
            .filter_map(|&h| card.get_connector(h, true).ok())
        {
            if connector.state() != connector::State::Connected {
                continue;
            }
            let Some(mode) = connector
                .modes()
                .iter()
                .copied()
                .filter(|mode| {
                    let (width, height) = mode.size();
                    width <= 3840
                        && height <= 2160
                        && !mode.flags().contains(control::ModeFlags::INTERLACE)
                })
                .max_by_key(mode_rank)
            else {
                continue;
            };
            let encoders: Vec<_> = connector
                .encoders()
                .iter()
                .filter_map(|&h| card.get_encoder(h).ok())
                .collect();
            let current = connector
                .current_encoder()
                .and_then(|h| card.get_encoder(h).ok())
                .and_then(|e| e.crtc());
            let mut crtcs: Vec<_> = encoders
                .iter()
                .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
                .collect();
            crtcs.sort_by_key(|&handle| (Some(handle) != current, u32::from(handle)));
            crtcs.dedup();
            for crtc in crtcs {
                let candidate = card
                    .plane_handles()?
                    .into_iter()
                    .filter_map(|handle| {
                        let plane = card.get_plane(handle).ok()?;
                        if !plane.formats().contains(&(DrmFourcc::Nv12 as u32))
                            || !resources
                                .filter_crtcs(plane.possible_crtcs())
                                .contains(&crtc)
                            || plane.crtc().is_some_and(|other| other != crtc)
                        {
                            return None;
                        }
                        Properties::new(&card, handle).ok()
                    })
                    .min_by_key(|plane| !plane.has_value("type", PlaneType::Primary as u64));
                let Some(plane) = candidate else { continue };
                let hdmi = matches!(
                    connector.interface(),
                    connector::Interface::HDMIA | connector::Interface::HDMIB
                );
                let rank = (hdmi, mode_rank(&mode));
                if choice
                    .as_ref()
                    .is_none_or(|(previous, _, _, _, _)| rank > *previous)
                {
                    choice = Some((rank, connector.handle(), crtc, mode, plane));
                }
                break;
            }
        }
        let (_, connector, crtc, mode, plane) =
            choice.context("no connected screen with an NV12-capable KMS plane")?;
        let connector = Properties::new(&card, connector)?;
        let crtc_props = Properties::new(&card, crtc)?;
        let mut setup = AtomicModeReq::new();
        let mut restore = AtomicModeReq::new();
        let blob = u64::from(card.create_property_blob(&mode)?);
        let mut mode_blobs = vec![blob];
        let old_mode = card
            .get_crtc(crtc)?
            .mode()
            .map(|mode| card.create_property_blob(&mode).map(u64::from))
            .transpose()?;
        if let Some(old_mode) = old_mode {
            mode_blobs.push(old_mode);
        }

        connector.set(&mut setup, "CRTC_ID", u32::from(crtc).into())?;
        connector.save(&mut restore, "CRTC_ID")?;
        crtc_props.set(&mut setup, "ACTIVE", 1)?;
        crtc_props.save(&mut restore, "ACTIVE")?;
        crtc_props.set(&mut setup, "MODE_ID", blob)?;
        crtc_props.set(&mut restore, "MODE_ID", old_mode.unwrap_or(0))?;
        plane.set(&mut setup, "CRTC_ID", u32::from(crtc).into())?;
        for key in [
            "CRTC_ID",
            "FB_ID",
            "SRC_X",
            "SRC_Y",
            "SRC_W",
            "SRC_H",
            "CRTC_X",
            "CRTC_Y",
            "CRTC_W",
            "CRTC_H",
            "COLOR_ENCODING",
            "COLOR_RANGE",
        ] {
            plane.save(&mut restore, key)?;
        }
        plane.set_enum(&mut setup, "COLOR_ENCODING", "ITU-R BT.709 YCbCr")?;
        plane.set_enum(&mut setup, "COLOR_RANGE", "YCbCr limited range")?;
        Ok(Self {
            path: path.display().to_string(),
            card,
            crtc,
            mode,
            plane,
            setup,
            restore,
            mode_blobs,
            current: None,
            menu: None,
        })
    }

    pub fn node(&self) -> &str {
        &self.path
    }

    pub fn metrics(&self) -> (u32, u32, u32) {
        let (width, height) = self.mode.size();
        (u32::from(width), u32::from(height), self.mode.vrefresh())
    }

    fn geometry(&self, request: &mut AtomicModeReq, size: (u32, u32)) -> Result<()> {
        let (width, height) = size;
        let (tv_w, tv_h, _) = self.metrics();
        let (x, y, w, h) = fit(size, (tv_w, tv_h));
        for (key, value) in [
            ("SRC_X", 0),
            ("SRC_Y", 0),
            ("SRC_W", (width as u64) << 16),
            ("SRC_H", (height as u64) << 16),
            ("CRTC_X", x.into()),
            ("CRTC_Y", y.into()),
            ("CRTC_W", w.into()),
            ("CRTC_H", h.into()),
        ] {
            self.plane.set(request, key, value)?;
        }
        Ok(())
    }

    pub fn show_menu(&mut self, image: &[u8]) -> Result<()> {
        let (w, h, _) = self.metrics();
        let size = (w & !1, h & !1);
        let next = MenuScanout::new(self.card.clone(), size, image)?;
        let mut request = self.setup.clone();
        self.geometry(&mut request, size)?;
        self.plane
            .set(&mut request, "FB_ID", u32::from(next.fb).into())?;
        self.card
            .atomic_commit(Commit::ALLOW_MODESET, request)
            .context("show the controller menu on KMS")?;
        self.menu = Some(next);
        Ok(())
    }

    pub fn hide_menu(&mut self) -> Result<()> {
        if self.menu.is_none() {
            return Ok(());
        }
        let request = if let Some(video) = &self.current {
            let mut request = AtomicModeReq::new();
            self.geometry(&mut request, video.picture.size)?;
            self.plane
                .set(&mut request, "FB_ID", u32::from(video.fb).into())?;
            request
        } else {
            self.restore.clone()
        };
        self.card
            .atomic_commit(Commit::ALLOW_MODESET, request)
            .context("leave the controller menu on KMS")?;
        self.menu = None;
        Ok(())
    }

    /// Hold the previous decoder surface until the blocking kernel commit has replaced it.
    /// Read the corresponding page flip for the actual presentation timestamp.
    pub fn present(&mut self, picture: Picture) -> Result<u64> {
        let next = Scanout::new(self.card.clone(), picture)?;
        let mut flags = Commit::PAGE_FLIP_EVENT;
        let mut request = AtomicModeReq::new();
        if self.current.is_none() {
            flags |= Commit::ALLOW_MODESET;
            request = self.setup.clone();
        }
        if self
            .current
            .as_ref()
            .is_none_or(|current| current.picture.size != next.picture.size)
        {
            self.geometry(&mut request, next.picture.size)?;
        }
        self.plane
            .set(&mut request, "FB_ID", u32::from(next.fb).into())?;
        self.card
            .atomic_commit(flags, request)
            .context("scan out the V4L2 NV12 framebuffer")?;
        self.current = Some(next);

        let mut poll = libc::pollfd {
            fd: self.card.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, 200) };
        ensure!(
            ready > 0 && poll.revents & libc::POLLIN != 0,
            "KMS did not report the page flip"
        );
        for event in self.card.receive_events()? {
            if let control::Event::PageFlip(flip) = event
                && flip.crtc == self.crtc
            {
                return Ok(flip.duration.as_micros() as u64);
            }
        }
        bail!("KMS did not report a page flip for the selected screen")
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        if (self.current.is_some() || self.menu.is_some())
            && let Err(error) = self
                .card
                .atomic_commit(Commit::ALLOW_MODESET, std::mem::take(&mut self.restore))
        {
            tracing::warn!(%error, "could not restore the previous KMS state");
        }
        drop(self.current.take());
        drop(self.menu.take());
        for blob in self.mode_blobs.drain(..) {
            let _ = self.card.destroy_property_blob(blob);
        }
    }
}

fn mode_rank(mode: &control::Mode) -> (bool, u32, u32) {
    let (width, height) = mode.size();
    let rate = mode.vrefresh();
    (
        (59..=61).contains(&rate),
        u32::from(width) * u32::from(height),
        rate,
    )
}

fn fit(source: (u32, u32), target: (u32, u32)) -> (u32, u32, u32, u32) {
    let ((sw, sh), (tw, th)) = (source, target);
    let (w, h) = if u64::from(sw) * u64::from(th) > u64::from(tw) * u64::from(sh) {
        (tw, (u64::from(tw) * u64::from(sh) / u64::from(sw)) as u32)
    } else {
        ((u64::from(th) * u64::from(sw) / u64::from(sh)) as u32, th)
    };
    ((tw - w) / 2, (th - h) / 2, w, h)
}

struct Properties {
    object: control::RawResourceHandle,
    fields: HashMap<String, (property::Info, u64)>,
}

impl Properties {
    fn new<H: control::ResourceHandle>(card: &Card, object: H) -> Result<Self> {
        let mut fields = HashMap::new();
        for (&handle, &raw) in card.get_properties(object)?.iter() {
            let info = card.get_property(handle)?;
            fields.insert(info.name().to_string_lossy().into_owned(), (info, raw));
        }
        Ok(Self {
            object: object.into(),
            fields,
        })
    }

    fn has_value(&self, name: &str, value: u64) -> bool {
        self.fields.get(name).is_some_and(|(_, raw)| *raw == value)
    }

    fn set(&self, request: &mut AtomicModeReq, name: &str, value: u64) -> Result<()> {
        let (info, _) = self
            .fields
            .get(name)
            .with_context(|| format!("KMS property {name} is unavailable"))?;
        request.add_raw_property(self.object, info.handle(), value);
        Ok(())
    }

    fn save(&self, request: &mut AtomicModeReq, name: &str) -> Result<()> {
        let (_, raw) = self
            .fields
            .get(name)
            .with_context(|| format!("KMS property {name} is unavailable"))?;
        self.set(request, name, *raw)
    }

    fn set_enum(&self, request: &mut AtomicModeReq, name: &str, value: &str) -> Result<()> {
        let (info, _) = self
            .fields
            .get(name)
            .with_context(|| format!("KMS property {name} is unavailable"))?;
        let property::ValueType::Enum(values) = info.value_type() else {
            bail!("KMS property {name} is not an enum")
        };
        let setting = values
            .values()
            .1
            .iter()
            .find(|item| item.name().to_bytes() == value.as_bytes())
            .with_context(|| format!("{value} is unavailable for {name}"))?;
        self.set(request, name, setting.value())
    }
}

struct Scanout {
    card: Arc<Card>,
    fb: framebuffer::Handle,
    picture: Picture,
}

impl Scanout {
    fn new(card: Arc<Card>, picture: Picture) -> Result<Self> {
        let mut handles = [None; 4];
        let mut pitches = [0; 4];
        let mut offsets = [0; 4];
        let result = (|| {
            for (i, plane) in picture.planes.iter().enumerate() {
                // The AVFrame owns these file descriptors for the lifetime of picture.
                let fd = unsafe { BorrowedFd::borrow_raw(plane.fd) };
                handles[i] = Some(card.prime_fd_to_buffer(fd)?);
                pitches[i] = plane.pitch;
                offsets[i] = plane.offset;
            }
            let modifier = Some(DrmModifier::from(picture.modifier))
                .filter(|modifier| *modifier != DrmModifier::Invalid);
            let buffer = Planes {
                size: picture.size,
                modifier,
                handles,
                pitches,
                offsets,
            };
            let flags = if modifier.is_some() {
                FbCmd2Flags::MODIFIERS
            } else {
                FbCmd2Flags::empty()
            };
            card.add_planar_framebuffer(&buffer, flags)
        })();
        // A framebuffer keeps its own GEM references. Two planes can name the same GEM object.
        for (i, handle) in handles.iter().enumerate() {
            if let Some(handle) = handle
                && !handles[..i].contains(&Some(*handle))
            {
                let _ = card.close_buffer(*handle);
            }
        }
        let fb = result.context("import the NV12 DMA-BUF for KMS")?;
        Ok(Self { card, fb, picture })
    }
}

impl Drop for Scanout {
    fn drop(&mut self) {
        let _ = self.card.destroy_framebuffer(self.fb);
    }
}

struct Planes {
    size: (u32, u32),
    modifier: Option<DrmModifier>,
    handles: [Option<Handle>; 4],
    pitches: [u32; 4],
    offsets: [u32; 4],
}

struct MenuScanout {
    card: Arc<Card>,
    buffer: DumbBuffer,
    fb: framebuffer::Handle,
}

impl MenuScanout {
    fn new(card: Arc<Card>, size: (u32, u32), image: &[u8]) -> Result<Self> {
        let (width, height) = size;
        let mut buffer =
            card.create_dumb_buffer((width, height + height / 2), DrmFourcc::Nv12, 8)?;
        let pitch = buffer.pitch();
        let handle = buffer.handle();
        let result =
            (|| {
                {
                    let mut map = card.map_dumb_buffer(&mut buffer)?;
                    let (x, y, w, h) = fit(menu::SIZE, size);
                    let stride = pitch as usize;
                    let (iw, ih) = (menu::SIZE.0 as usize, menu::SIZE.1 as usize);
                    let mut scaled = Vec::with_capacity(iw * ih);
                    for source in image.chunks_exact(iw) {
                        scaled.extend((0..w as usize).map(|i| {
                            16 + (u16::from(source[i * iw / w as usize]) * 219 / 255) as u8
                        }));
                    }
                    let (luma, chroma) = map.split_at_mut(stride * height as usize);
                    luma.fill(16);
                    chroma.fill(128);
                    for (i, row) in luma
                        .chunks_exact_mut(stride)
                        .skip(y as usize)
                        .take(h as usize)
                        .enumerate()
                    {
                        let source = (i * ih / h as usize) * w as usize;
                        row[x as usize..(x + w) as usize]
                            .copy_from_slice(&scaled[source..source + w as usize]);
                    }
                }
                card.add_planar_framebuffer(
                    &Planes {
                        size,
                        modifier: None,
                        handles: [Some(handle), Some(handle), None, None],
                        pitches: [pitch, pitch, 0, 0],
                        offsets: [0, pitch * height, 0, 0],
                    },
                    FbCmd2Flags::empty(),
                )
            })();
        match result {
            Ok(fb) => Ok(Self { card, buffer, fb }),
            Err(error) => {
                let _ = card.destroy_dumb_buffer(buffer);
                Err(error).context("create the KMS menu framebuffer")
            }
        }
    }
}

impl Drop for MenuScanout {
    fn drop(&mut self) {
        let _ = self.card.destroy_framebuffer(self.fb);
        let _ = self.card.destroy_dumb_buffer(self.buffer);
    }
}

impl PlanarBuffer for Planes {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn format(&self) -> DrmFourcc {
        DrmFourcc::Nv12
    }
    fn modifier(&self) -> Option<DrmModifier> {
        self.modifier
    }
    fn handles(&self) -> [Option<Handle>; 4] {
        self.handles
    }
    fn pitches(&self) -> [u32; 4] {
        self.pitches
    }
    fn offsets(&self) -> [u32; 4] {
        self.offsets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcom_sand128_retains_its_column_height() {
        // BROADCOM vendor, SAND128 layout, FFmpeg's combined plane height.
        let sand128 = (7u64 << 56) | (3240 << 8) | 4;
        assert_eq!(u64::from(DrmModifier::from(sand128)), sand128);
    }
}
