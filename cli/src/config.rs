use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripMode {
    All,
    Safe,
    None,
}

impl fmt::Display for StripMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => write!(f, "all"),
            Self::Safe => write!(f, "safe"),
            Self::None => write!(f, "none"),
        }
    }
}

impl FromStr for StripMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "all" => Ok(Self::All),
            "safe" => Ok(Self::Safe),
            "none" => Ok(Self::None),
            _ => Err(format!("unknown strip mode: {s}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Web,
    Discord,
    Telegram,
}

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Web => write!(f, "web"),
            Self::Discord => write!(f, "discord"),
            Self::Telegram => write!(f, "telegram"),
        }
    }
}

impl FromStr for Preset {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "web" => Ok(Self::Web),
            "discord" => Ok(Self::Discord),
            "telegram" | "tg" => Ok(Self::Telegram),
            _ => Err(format!("unknown preset '{s}' (use web, discord, or telegram)")),
        }
    }
}

impl Preset {
    /// Apply preset defaults to `config`, letting explicit CLI overrides win.
    pub fn apply(
        self,
        config: &mut ProcessingConfig,
        quality_explicit: bool,
        strip_explicit: bool,
    ) {
        match self {
            Self::Web => {
                if !quality_explicit {
                    config.quality = 80;
                }
                if config.resize_width.is_none() && config.resize_height.is_none() {
                    config.resize_width = Some(1920);
                }
                config.no_upscale = true;
                if !strip_explicit {
                    config.strip = StripMode::All;
                }
            }
            Self::Discord => {
                if !quality_explicit {
                    config.quality = 80;
                }
                if config.resize_width.is_none() && config.resize_height.is_none() {
                    config.resize_width = Some(1280);
                }
                config.no_upscale = true;
                if config.max_size.is_none() {
                    config.max_size = Some(10 * 1024 * 1024);
                }
                if !strip_explicit {
                    config.strip = StripMode::All;
                }
            }
            Self::Telegram => {
                if !quality_explicit {
                    config.quality = 85;
                }
                if config.resize_width.is_none() && config.resize_height.is_none() {
                    config.resize_width = Some(1600);
                }
                config.no_upscale = true;
                if config.max_size.is_none() {
                    config.max_size = Some(20 * 1024 * 1024);
                }
                if !strip_explicit {
                    config.strip = StripMode::All;
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessingConfig {
    /// Quantization quality 0-100 (lower = smaller file, worse quality)
    pub quality: u8,
    /// Speed 1-10 (1 = slowest/best, 10 = fastest/worst)
    pub speed: i32,
    /// Whether to skip lossy quantization (lossless only + strip)
    pub no_lossy: bool,
    /// Metadata strip mode
    pub strip: StripMode,
    /// Dry run - don't write anything
    pub dry_run: bool,
    /// Create .bak backup before overwriting
    pub backup: bool,
    /// Extract frames from MP4 to PNG
    pub extract_frames: bool,
    /// Frames per second to extract (0 = all frames)
    pub fps: f32,
    /// Target width for resize (None = no resize)
    pub resize_width: Option<u32>,
    /// Target height for resize (None = no resize)
    pub resize_height: Option<u32>,
    /// Do not upscale images or videos beyond their original dimensions
    pub no_upscale: bool,
    /// Target maximum output file size in bytes (None = no cap)
    pub max_size: Option<u64>,
    /// Audio bitrate for ffmpeg conversion, e.g. "192k" (None = derived from quality)
    pub audio_bitrate: Option<String>,
    /// Trim start for ffmpeg conversion, e.g. "1:30" or "90"
    pub start: Option<String>,
    /// Trim end (position in the source) for ffmpeg conversion
    pub end: Option<String>,
    /// Strip audio stream from video outputs (`-an`)
    pub mute: bool,
    /// Playback speed multiplier for audio/video (e.g. 2.0 = 2x faster, 0.5 = 2x slower)
    pub speed_rate: Option<f32>,
}

impl Default for ProcessingConfig {
    fn default() -> Self {
        Self {
            quality: 80,
            speed: 3,
            no_lossy: false,
            strip: StripMode::All,
            dry_run: false,
            backup: false,
            extract_frames: false,
            fps: 1.0,
            resize_width: None,
            resize_height: None,
            no_upscale: false,
            max_size: None,
            audio_bitrate: None,
            start: None,
            end: None,
            mute: false,
            speed_rate: None,
        }
    }
}

/// Parse a human-readable byte size like "500K", "2M", "1.5MB", "1024", "1G".
pub fn parse_byte_size(s: &str) -> Result<u64, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("size cannot be empty".to_string());
    }

    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    let value: f64 = num_part
        .parse()
        .map_err(|_| format!("invalid size number: '{s}'"))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("size must be positive: '{s}'"));
    }

    let mult: f64 = match unit_part.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        other => return Err(format!("unknown size unit '{other}' (use B, K/KB, M/MB, G/GB)")),
    };

    let bytes = (value * mult).round();
    if bytes < 1.0 || bytes > u64::MAX as f64 {
        return Err(format!("size out of range: '{s}'"));
    }
    Ok(bytes as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_byte_size_variants() {
        assert_eq!(parse_byte_size("1024").unwrap(), 1024);
        assert_eq!(parse_byte_size("500B").unwrap(), 500);
        assert_eq!(parse_byte_size("500K").unwrap(), 500 * 1024);
        assert_eq!(parse_byte_size("2mb").unwrap(), 2 * 1024 * 1024);
        assert_eq!(parse_byte_size("1.5M").unwrap(), 1572864);
        assert_eq!(parse_byte_size("1G").unwrap(), 1024 * 1024 * 1024);
        assert!(parse_byte_size("").is_err());
        assert!(parse_byte_size("0").is_err());
        assert!(parse_byte_size("-10M").is_err());
        assert!(parse_byte_size("10TB").is_err());
    }

    #[test]
    fn preset_defaults_and_explicit_overrides() {
        assert_eq!("web".parse::<Preset>().unwrap(), Preset::Web);
        assert_eq!("discord".parse::<Preset>().unwrap(), Preset::Discord);
        assert_eq!("tg".parse::<Preset>().unwrap(), Preset::Telegram);
        assert!("invalid".parse::<Preset>().is_err());

        // Discord preset defaults
        let mut cfg = ProcessingConfig::default();
        Preset::Discord.apply(&mut cfg, false, false);
        assert_eq!(cfg.quality, 80);
        assert_eq!(cfg.resize_width, Some(1280));
        assert!(cfg.no_upscale);
        assert_eq!(cfg.max_size, Some(10 * 1024 * 1024));
        assert_eq!(cfg.strip, StripMode::All);

        // Explicit CLI overrides must win over preset defaults
        let mut custom = ProcessingConfig {
            quality: 95,
            strip: StripMode::None,
            resize_width: Some(800),
            max_size: Some(2 * 1024 * 1024),
            ..Default::default()
        };
        Preset::Telegram.apply(&mut custom, true, true);
        assert_eq!(custom.quality, 95);
        assert_eq!(custom.strip, StripMode::None);
        assert_eq!(custom.resize_width, Some(800));
        assert_eq!(custom.max_size, Some(2 * 1024 * 1024));
        assert!(custom.no_upscale);
    }

    #[test]
    fn strip_mode_parsing() {
        assert_eq!("all".parse::<StripMode>().unwrap(), StripMode::All);
        assert_eq!("SAFE".parse::<StripMode>().unwrap(), StripMode::Safe);
        assert_eq!("none".parse::<StripMode>().unwrap(), StripMode::None);
        assert!("bogus".parse::<StripMode>().is_err());
    }
}
