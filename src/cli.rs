use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Recognize the playing song via songrec and send it as an OSC string"
)]
pub struct Cli {
    /// List available audio devices and exit
    #[arg(short = 'l', long)]
    pub list: bool,

    /// Audio device to capture from (passed to songrec -d)
    #[arg(short = 'd', long)]
    pub device: Option<String>,

    /// Keep listening and send on every newly recognized song
    #[arg(long)]
    pub watch: bool,

    /// Seconds between Shazam requests (passed to songrec -i)
    #[arg(short = 'i', long, default_value_t = 10)]
    pub interval: u64,

    /// Template for the sent string; supports {artist}, {title}, and {offset}
    #[arg(long, default_value = "{artist} - {title}")]
    pub format: String,

    /// OSC destination host
    #[arg(long = "osc-host", default_value = "127.0.0.1")]
    pub osc_host: String,

    /// OSC destination port
    #[arg(long = "osc-port", default_value_t = 9100)]
    pub osc_port: u16,

    /// OSC address pattern
    #[arg(long = "osc-address", default_value = "/cannelloni/search")]
    pub osc_address: String,

    /// OSC address pattern for the in-track offset float
    #[arg(long = "osc-offset-address", default_value = "/ziti/offset")]
    pub osc_offset_address: String,

    /// Do not send the in-track offset float
    #[arg(long = "no-osc-offset")]
    pub no_osc_offset: bool,

    /// Print what would be sent without sending OSC
    #[arg(long)]
    pub dry_run: bool,

    /// Follow the deck playback position by matching the recorded audio (can run with --watch)
    #[arg(long)]
    pub sync: bool,

    /// Input device name for --sync (default: the system default input)
    #[arg(long = "sync-device")]
    pub sync_device: Option<String>,

    /// UDP port on which Cannelloni announces the deck videos
    #[arg(long = "deck-listen-port", default_value_t = 9101)]
    pub deck_listen_port: u16,

    /// Address to receive deck announcements on (0.0.0.0 accepts them from other machines)
    #[arg(long = "deck-listen-host", default_value = "127.0.0.1")]
    pub deck_listen_host: String,

    /// Seconds of recent audio matched on each --sync tick
    #[arg(long = "sync-window", default_value_t = 6.0)]
    pub sync_window: f64,

    /// Seconds between --sync ticks
    #[arg(long = "sync-interval", default_value_t = 2.0)]
    pub sync_interval: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let cli = Cli::parse_from(["ziti"]);
        assert_eq!(cli.interval, 10);
        assert_eq!(cli.format, "{artist} - {title}");
        assert_eq!(cli.osc_host, "127.0.0.1");
        assert_eq!(cli.osc_port, 9100);
        assert_eq!(cli.osc_address, "/cannelloni/search");
        assert_eq!(cli.osc_offset_address, "/ziti/offset");
        assert!(!cli.list && !cli.watch && !cli.dry_run && !cli.no_osc_offset);
        assert!(cli.device.is_none());
    }

    #[test]
    fn parses_overrides() {
        let cli = Cli::parse_from([
            "ziti",
            "--watch",
            "-d",
            "dev",
            "--osc-port",
            "9000",
            "--osc-offset-address",
            "/myapp/offset",
            "--no-osc-offset",
            "--dry-run",
        ]);
        assert!(cli.watch);
        assert_eq!(cli.device.as_deref(), Some("dev"));
        assert_eq!(cli.osc_port, 9000);
        assert_eq!(cli.osc_offset_address, "/myapp/offset");
        assert!(cli.no_osc_offset);
        assert!(cli.dry_run);
    }

    #[test]
    fn sync_defaults() {
        let cli = Cli::parse_from(["ziti"]);
        assert!(!cli.sync);
        assert!(cli.sync_device.is_none());
        assert_eq!(cli.deck_listen_port, 9101);
        assert_eq!(cli.deck_listen_host, "127.0.0.1");
        assert_eq!(cli.sync_window, 6.0);
        assert_eq!(cli.sync_interval, 2.0);
    }

    #[test]
    fn sync_and_watch_can_be_combined() {
        let cli = Cli::parse_from([
            "ziti",
            "--sync",
            "--watch",
            "--sync-device",
            "Loop",
            "--deck-listen-port",
            "9200",
            "--deck-listen-host",
            "0.0.0.0",
            "--sync-window",
            "8",
            "--sync-interval",
            "1.5",
        ]);
        assert!(cli.sync && cli.watch);
        assert_eq!(cli.sync_device.as_deref(), Some("Loop"));
        assert_eq!(cli.deck_listen_port, 9200);
        assert_eq!(cli.deck_listen_host, "0.0.0.0");
        assert_eq!(cli.sync_window, 8.0);
        assert_eq!(cli.sync_interval, 1.5);
    }

    #[test]
    fn version_flag_prints_package_version() {
        use clap::error::ErrorKind;
        let err = Cli::try_parse_from(["ziti", "--version"]).unwrap_err();
        let expected = concat!("ziti ", env!("CARGO_PKG_VERSION"), "\n");
        assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        assert_eq!(err.to_string(), expected);
    }

    #[test]
    fn verify_clap_config() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
