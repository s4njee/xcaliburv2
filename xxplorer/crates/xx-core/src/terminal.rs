//! The application Open Terminal Here starts (`[general] terminal_app`). Each platform offers
//! its own; one from another platform in the file is reported, as any unknown value is.

token_enum! {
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
        WindowsTerminal = "windows-terminal",
        PowerShell = "pwsh",
        WindowsPowerShell = "windows-powershell",
        CommandPrompt = "cmd",
    }
}

impl TerminalApp {
    #[cfg(target_os = "linux")]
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

    #[cfg(windows)]
    pub const OPTIONS: &[Self] = &[
        Self::Automatic,
        Self::WindowsTerminal,
        Self::WindowsPowerShell,
        Self::PowerShell,
        Self::CommandPrompt,
        Self::Alacritty,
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
            Self::WindowsTerminal => "Windows Terminal",
            Self::PowerShell => "PowerShell 7",
            Self::WindowsPowerShell => "Windows PowerShell",
            Self::CommandPrompt => "Command Prompt",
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

    /// Read only this key from the roaming Windows settings, leaving unrelated keys alone.
    #[cfg(windows)]
    pub fn load(path: &std::path::Path) -> std::io::Result<Self> {
        use std::io;
        let Some(text) = crate::windows_state::read_text(path)? else {
            return Ok(Self::default());
        };
        let doc = text
            .parse::<toml_edit::DocumentMut>()
            .map_err(io::Error::other)?;
        let Some(value) = doc
            .get("general")
            .and_then(|table| table.get("terminal_app"))
        else {
            return Ok(Self::default());
        };
        value
            .as_str()
            .and_then(Self::from_platform_token)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "general.terminal_app is not a Windows terminal choice",
                )
            })
    }

    #[cfg(windows)]
    pub fn save(self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io;
        use toml_edit::{DocumentMut, Item, Table, Value};
        let mut doc = crate::windows_state::read_text(path)?
            .unwrap_or_default()
            .parse::<DocumentMut>()
            .map_err(io::Error::other)?;
        let table = doc
            .entry("general")
            .or_insert_with(|| Item::Table(Table::new()));
        let table = table.as_table_like_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "general is not a settings table",
            )
        })?;
        let mut value = Value::from(self.token());
        if let Some(old) = table.get("terminal_app").and_then(Item::as_value) {
            *value.decor_mut() = old.decor().clone();
        }
        table.insert("terminal_app", Item::Value(value));
        crate::windows_state::replace(path, &doc.to_string())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn terminal_round_trip_preserves_other_settings_and_refuses_broken_toml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(TerminalApp::load(&path).unwrap(), TerminalApp::Automatic);
        std::fs::write(
            &path,
            "[general]\nterminal_app = \"automatic\" # keep\nother = true\n",
        )
        .unwrap();
        TerminalApp::CommandPrompt.save(&path).unwrap();
        assert_eq!(
            TerminalApp::load(&path).unwrap(),
            TerminalApp::CommandPrompt
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("other = true"));
        assert!(text.contains("# keep"));
        std::fs::write(&path, "[broken").unwrap();
        assert!(TerminalApp::PowerShell.save(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[broken");
    }
}
