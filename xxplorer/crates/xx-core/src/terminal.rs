//! The application Open Terminal Here starts (`[general] terminal_app`). Each platform offers
//! its own; one from another platform in the file is reported, as any unknown value is.

crate::config::token_enum! {
    TerminalApp {
        Automatic = "automatic",
        Konsole = "konsole",
        Alacritty = "alacritty",
        Kitty = "kitty",
        Foot = "foot",
        Ghostty = "ghostty",
        GnomeTerminal = "gnome-terminal",
        WezTerm = "wezterm",
        XTerm = "xterm",
        ITerm = "iterm",
        Warp = "warp",
    }
}

impl TerminalApp {
    #[cfg(not(target_os = "macos"))]
    pub const OPTIONS: &[Self] = &[
        Self::Automatic,
        Self::Konsole,
        Self::Alacritty,
        Self::Kitty,
        Self::Foot,
        Self::Ghostty,
        Self::GnomeTerminal,
        Self::WezTerm,
        Self::XTerm,
    ];

    #[cfg(target_os = "macos")]
    pub const OPTIONS: &[Self] = &[
        Self::Automatic,
        Self::ITerm,
        Self::Ghostty,
        Self::Warp,
        Self::Alacritty,
        Self::Kitty,
        Self::WezTerm,
    ];

    pub fn label(self) -> &'static str {
        match self {
            // The Mac has no default terminal to follow.
            Self::Automatic if cfg!(target_os = "macos") => "Terminal",
            Self::Automatic => "System default",
            Self::Konsole => "Konsole",
            Self::Alacritty => "Alacritty",
            Self::Kitty => "Kitty",
            Self::Foot => "Foot",
            Self::Ghostty => "Ghostty",
            Self::GnomeTerminal => "GNOME Terminal",
            Self::WezTerm => "WezTerm",
            Self::XTerm => "XTerm",
            Self::ITerm => "iTerm",
            Self::Warp => "Warp",
        }
    }

    /// How macOS knows the app. `None` for the one every Mac has.
    #[cfg(target_os = "macos")]
    pub fn bundle_id(self) -> Option<&'static str> {
        Some(match self {
            Self::ITerm => "com.googlecode.iterm2",
            Self::Ghostty => "com.mitchellh.ghostty",
            Self::Warp => "dev.warp.Warp-Stable",
            Self::Alacritty => "org.alacritty",
            Self::Kitty => "net.kovidgoyal.kitty",
            Self::WezTerm => "com.github.wez.wezterm",
            _ => return None,
        })
    }

    /// The service of this app that opens a folder in a tab of its front window.
    #[cfg(target_os = "macos")]
    pub fn tab_service(self) -> Option<&'static str> {
        match self {
            Self::Automatic => Some("New Terminal Tab at Folder"),
            Self::ITerm => Some("New iTerm2 Tab Here"),
            _ => None,
        }
    }

    pub fn from_platform_token(value: &str) -> Option<Self> {
        Self::from_token(value).filter(|app| Self::OPTIONS.contains(app))
    }
}
