//! Shared Disk Usage options (plan-ncdu §10).

token_enum!(
    /// The size the disk usage view measures (`[diskusage] size`).
    DuSize { Allocated = "allocated", Apparent = "apparent" }
);
token_enum!(
    /// Hidden items in disk usage scans (`[diskusage] hidden`).
    DuHidden {
        /// Counted like everything else: they take the space.
        Include = "include",
        /// Left out, as `[files]` hides them.
        Follow = "follow",
    }
);
token_enum!(
    /// How the map is coloured (`[diskusage] colours`).
    DuColours { Type = "type", Age = "age" }
);

/// The `[diskusage]` settings (plan-ncdu §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsagePrefs {
    pub size: DuSize,
    pub one_filesystem: bool,
    pub hidden: DuHidden,
    pub exclude: Vec<String>,
    pub colours: DuColours,
    pub cushions: bool,
    pub labels: bool,
    /// Pixels, 1–64.
    pub min_tile: u32,
    pub cache_scans: bool,
    /// `None` is "auto".
    pub threads: Option<u32>,
}

impl Default for DiskUsagePrefs {
    fn default() -> Self {
        Self {
            size: DuSize::Allocated,
            one_filesystem: true,
            hidden: DuHidden::Include,
            exclude: Vec::new(),
            colours: DuColours::Type,
            cushions: true,
            labels: true,
            min_tile: 4,
            cache_scans: true,
            threads: None,
        }
    }
}
