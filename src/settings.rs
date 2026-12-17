use crate::cli::Cli;
use crate::sync::run::SyncSettings;
use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Once,
    Watch,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    pub device: Option<String>,
    pub interval: u64,
    pub format: String,
    pub osc_host: String,
    pub osc_port: u16,
    pub osc_address: String,
    pub osc_offset_address: String,
    pub osc_offset_enabled: bool,
    pub dry_run: bool,
    pub sync_enabled: bool,
    pub sync_device: Option<String>,
    pub deck_port: u16,
    pub deck_host: String,
    pub sync_window: f64,
    pub sync_interval: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Watch,
            device: None,
            interval: 10,
            format: "{artist} - {title}".to_string(),
            osc_host: "127.0.0.1".to_string(),
            osc_port: 9100,
            osc_address: "/cannelloni/search".to_string(),
            osc_offset_address: "/ziti/offset".to_string(),
            osc_offset_enabled: true,
            dry_run: false,
            sync_enabled: false,
            sync_device: None,
            deck_port: 9101,
            deck_host: "127.0.0.1".to_string(),
            sync_window: 6.0,
            sync_interval: 2.0,
        }
    }
}

impl From<&Cli> for Settings {
    fn from(cli: &Cli) -> Self {
        Settings {
            mode: if cli.watch { Mode::Watch } else { Mode::Once },
            device: cli.device.clone(),
            interval: cli.interval,
            format: cli.format.clone(),
            osc_host: cli.osc_host.clone(),
            osc_port: cli.osc_port,
            osc_address: cli.osc_address.clone(),
            osc_offset_address: cli.osc_offset_address.clone(),
            osc_offset_enabled: !cli.no_osc_offset,
            dry_run: cli.dry_run,
            sync_enabled: cli.sync,
            sync_device: cli.sync_device.clone(),
            deck_port: cli.deck_listen_port,
            deck_host: cli.deck_listen_host.clone(),
            sync_window: cli.sync_window,
            sync_interval: cli.sync_interval,
        }
    }
}

impl Settings {
    pub fn sync_settings(&self) -> Result<SyncSettings> {
        let sync = SyncSettings {
            device: self.sync_device.clone(),
            deck_port: self.deck_port,
            deck_host: self.deck_host.clone(),
            window: self.sync_window,
            interval: self.sync_interval,
            osc_host: self.osc_host.clone(),
            osc_port: self.osc_port,
            dry_run: self.dry_run,
        };
        sync.validate()?;
        Ok(sync)
    }

    pub fn runs_watch(&self) -> bool {
        self.mode == Mode::Watch || !self.sync_enabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use clap::Parser;

    #[test]
    fn default_mode_is_watch_and_matches_cli_defaults() {
        let s = Settings::default();
        assert_eq!(s.mode, Mode::Watch);
        assert_eq!(s.interval, 10);
        assert_eq!(s.format, "{artist} - {title}");
        assert_eq!(s.osc_host, "127.0.0.1");
        assert_eq!(s.osc_port, 9100);
        assert_eq!(s.osc_address, "/cannelloni/search");
        assert_eq!(s.osc_offset_address, "/ziti/offset");
        assert!(s.osc_offset_enabled);
        assert_eq!(s.device, None);
        assert!(!s.dry_run);
    }

    #[test]
    fn sync_settings_default_off_and_copy_from_cli() {
        let s = Settings::default();
        assert!(!s.sync_enabled);
        assert_eq!(s.deck_port, 9101);
        assert_eq!(s.deck_host, "127.0.0.1");
        assert_eq!((s.sync_window, s.sync_interval), (6.0, 2.0));
        let cli = Cli::parse_from([
            "ziti",
            "--sync",
            "--watch",
            "--sync-device",
            "Loop",
            "--deck-listen-host",
            "0.0.0.0",
            "--osc-port",
            "9000",
            "--dry-run",
        ]);
        let s = Settings::from(&cli);
        assert!(s.sync_enabled && s.mode == Mode::Watch);
        let sync = s.sync_settings().unwrap();
        assert_eq!(sync.device.as_deref(), Some("Loop"));
        assert_eq!((sync.deck_port, sync.osc_port), (9101, 9000));
        assert_eq!(sync.deck_host, "0.0.0.0");
        assert!(sync.dry_run);
    }

    #[test]
    fn sync_settings_rejects_invalid_timing() {
        let bad = |window: f64, interval: f64| Settings {
            sync_window: window,
            sync_interval: interval,
            ..Settings::default()
        };
        assert!(bad(6.0, 0.0).sync_settings().is_err());
        assert!(bad(6.0, f64::NAN).sync_settings().is_err());
        assert!(bad(0.0, 2.0).sync_settings().is_err());
        assert!(bad(31.0, 2.0).sync_settings().is_err());
    }

    #[test]
    fn sync_alone_does_not_run_watch() {
        let sync_only = Settings {
            mode: Mode::Once,
            sync_enabled: true,
            ..Settings::default()
        };
        assert!(!sync_only.runs_watch());
        let both = Settings {
            mode: Mode::Watch,
            sync_enabled: true,
            ..Settings::default()
        };
        assert!(both.runs_watch());
        let once = Settings {
            mode: Mode::Once,
            ..Settings::default()
        };
        assert!(once.runs_watch());
    }

    #[test]
    fn from_cli_without_watch_is_once() {
        let cli = Cli::parse_from(["ziti", "-d", "dev"]);
        let s = Settings::from(&cli);
        assert_eq!(s.mode, Mode::Once);
        assert_eq!(s.device.as_deref(), Some("dev"));
    }

    #[test]
    fn from_cli_with_watch_is_watch_and_copies_fields() {
        let cli = Cli::parse_from([
            "ziti",
            "--watch",
            "--osc-port",
            "9000",
            "--osc-offset-address",
            "/myapp/offset",
            "--no-osc-offset",
            "--dry-run",
        ]);
        let s = Settings::from(&cli);
        assert_eq!(s.mode, Mode::Watch);
        assert_eq!(s.osc_port, 9000);
        assert_eq!(s.osc_offset_address, "/myapp/offset");
        assert!(!s.osc_offset_enabled);
        assert!(s.dry_run);
    }
}
