use ratatui::layout::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Full,
    Compact,
    Process,
    Tiny,
}

#[derive(Clone, Copy, Debug)]
pub struct Areas {
    pub mode: Mode,
    pub header: Rect,
    pub cpu: Rect,
    pub gpu: Rect,
    pub memory: Rect,
    pub disk: Rect,
    pub network: Rect,
    pub processes: Rect,
    pub footer: Rect,
}

impl Areas {
    pub fn new(area: Rect) -> Self {
        Self::with_preset(area, crate::config::LayoutPreset::Auto)
    }

    pub fn with_boxes(area: Rect, preset: crate::config::LayoutPreset, boxes: [bool; 5]) -> Self {
        let mut result = Self::with_preset(area, preset);
        if boxes == [true; 5] || result.mode == Mode::Tiny {
            return result;
        }
        let top = boxes[0] || boxes[1];
        let top_height = if top {
            match result.mode {
                Mode::Full => (area.height / 4).clamp(9, 11),
                Mode::Compact => 6,
                _ => 2,
            }
        } else {
            0
        };
        let top_area = Rect::new(area.x, area.y + 1, area.width, top_height);
        result.cpu = Rect::default();
        result.gpu = Rect::default();
        if result.mode == Mode::Process {
            result.cpu = top_area;
        } else {
            match (boxes[0], boxes[1]) {
                (true, true) => {
                    let w = (area.width - 1) / 2;
                    result.cpu = Rect::new(top_area.x, top_area.y, w, top_height);
                    result.gpu = Rect::new(
                        top_area.x + w + 1,
                        top_area.y,
                        area.width - w - 1,
                        top_height,
                    );
                }
                (true, false) => result.cpu = top_area,
                (false, true) => result.gpu = top_area,
                _ => {}
            }
        }
        let lower = Rect::new(
            area.x,
            area.y + 1 + top_height,
            area.width,
            area.height.saturating_sub(top_height + 2),
        );
        let rail_count = boxes[2..].iter().filter(|&&v| v).count() as u16;
        result.memory = Rect::default();
        result.disk = Rect::default();
        result.network = Rect::default();
        if rail_count == 0 || result.mode == Mode::Process {
            result.processes = lower;
            return result;
        }
        let rail = if result.mode == Mode::Full {
            (area.width / 4).clamp(30, 34)
        } else {
            25
        };
        let mut y = lower.y;
        let mut remaining = rail_count;
        for (i, visible) in boxes[2..].iter().enumerate() {
            if !visible {
                continue;
            }
            let height = (lower.bottom() - y) / remaining;
            let r = Rect::new(lower.x, y, rail, height);
            y += height;
            remaining -= 1;
            match i {
                0 => result.memory = r,
                1 => result.disk = r,
                _ => result.network = r,
            }
        }
        result.processes = Rect::new(
            lower.x + rail + 1,
            lower.y,
            lower.width.saturating_sub(rail + 1),
            lower.height,
        );
        result
    }

    pub fn with_preset(area: Rect, preset: crate::config::LayoutPreset) -> Self {
        let mode = if area.width < 40 || area.height < 12 {
            Mode::Tiny
        } else if preset == crate::config::LayoutPreset::Processes {
            Mode::Process
        } else if preset == crate::config::LayoutPreset::Compact
            && area.width >= 80
            && area.height >= 24
        {
            Mode::Compact
        } else if area.width >= 120 && area.height >= 40 {
            Mode::Full
        } else if area.width >= 80 && area.height >= 24 {
            Mode::Compact
        } else {
            Mode::Process
        };
        let header = Rect::new(area.x, area.y, area.width, area.height.min(1));
        let footer = Rect::new(
            area.x,
            area.y + area.height.saturating_sub(1),
            area.width,
            area.height.min(1),
        );
        let mut result = Self {
            mode,
            header,
            footer,
            cpu: Rect::default(),
            gpu: Rect::default(),
            memory: Rect::default(),
            disk: Rect::default(),
            network: Rect::default(),
            processes: Rect::default(),
        };
        if mode == Mode::Tiny {
            return result;
        }
        let cpu_height = match mode {
            Mode::Full => (area.height / 4).clamp(9, 11),
            Mode::Compact => 6,
            _ => 2,
        };
        result.cpu = Rect::new(area.x, area.y + 1, area.width, cpu_height);
        if mode != Mode::Process {
            let width = (area.width - 1) / 2;
            result.cpu.width = width;
            result.gpu = Rect::new(
                area.x + width + 1,
                area.y + 1,
                area.width - width - 1,
                cpu_height,
            );
        }
        let lower = Rect::new(
            area.x,
            result.cpu.bottom(),
            area.width,
            area.height.saturating_sub(cpu_height + 2),
        );
        if mode == Mode::Process {
            result.processes = lower;
            return result;
        }
        let rail = if mode == Mode::Full {
            (area.width / 4).clamp(30, 34)
        } else {
            25
        };
        let memory_height = (lower.height * 2 / 5).max(5);
        let disk_height = (lower.height - memory_height) / 2;
        result.memory = Rect::new(lower.x, lower.y, rail, memory_height);
        result.disk = Rect::new(lower.x, result.memory.bottom(), rail, disk_height);
        result.network = Rect::new(
            lower.x,
            result.disk.bottom(),
            rail,
            lower.height - memory_height - disk_height,
        );
        result.processes = Rect::new(
            lower.x + rail + 1,
            lower.y,
            lower.width - rail - 1,
            lower.height,
        );
        result
    }
}

pub fn inset(area: Rect, x: u16, y: u16) -> Rect {
    Rect::new(
        area.x + x.min(area.width),
        area.y + y.min(area.height),
        area.width.saturating_sub(x * 2),
        area.height.saturating_sub(y * 2),
    )
}

pub fn popup(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = height.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}
