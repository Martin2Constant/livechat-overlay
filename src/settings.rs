use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const STARTUP_DECIDED: &str = "startupDecided";

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Auto,
    Portrait,
    Landscape,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub volume: f64,
    pub scale: f64,
    pub position_index: u8,
    pub youtube_format: Format,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Change {
    Volume(f64),
    Scale(f64),
    Position(u8),
    Format(Format),
    Reset,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 1.0,
            scale: 0.7,
            position_index: 0,
            youtube_format: Format::Auto,
        }
    }
}

fn read(path: &Path) -> Result<Map<String, Value>> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e.into()),
    }
}

pub fn allows_startup_migration(path: &Path) -> bool {
    read(path).is_ok_and(|data| data.get("openAtLogin").is_none_or(|v| v == true))
}

/// Vrai une seule fois, pour ne jamais réactiver une option que l’utilisateur a décochée.
pub fn claim_default_startup(path: &Path) -> Result<bool> {
    let mut data = read(path)?;
    if data.contains_key(STARTUP_DECIDED) {
        return Ok(false);
    }
    // L’ancienne version enregistrait déjà un refus dans openAtLogin.
    let wanted = data.get("openAtLogin").is_none_or(|v| v == true);
    data.insert(STARTUP_DECIDED.into(), true.into());
    write(path, &data)?;
    Ok(wanted)
}

fn write(path: &Path, data: &Map<String, Value>) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(data)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_added_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&temp)?;
    let result = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result.and_then(|_| fs::rename(&temp, path)) {
        let _ = fs::remove_file(temp);
        return Err(e.into());
    }
    Ok(())
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        let data = Value::Object(read(path)?);
        let defaults = Self::default();
        Ok(Self {
            volume: data["volume"]
                .as_f64()
                .unwrap_or(defaults.volume)
                .clamp(0.0, 1.0),
            scale: data["scale"]
                .as_f64()
                .unwrap_or(defaults.scale)
                .clamp(0.3, 1.5),
            position_index: data["positionIndex"]
                .as_u64()
                .filter(|n| *n < 4)
                .unwrap_or_default() as u8,
            youtube_format: serde_json::from_value(data["youtubeFormat"].clone())
                .unwrap_or(defaults.youtube_format),
        })
    }

    /// Garde les réglages modifiés depuis les valeurs par défaut et reprend les autres.
    pub fn adopt(&mut self, saved: Self) {
        let default = Self::default();
        if self.volume == default.volume {
            self.volume = saved.volume;
        }
        if self.scale == default.scale {
            self.scale = saved.scale;
        }
        if self.position_index == default.position_index {
            self.position_index = saved.position_index;
        }
        if self.youtube_format == default.youtube_format {
            self.youtube_format = saved.youtube_format;
        }
    }

    pub fn apply(&mut self, change: Change) -> bool {
        match change {
            Change::Volume(v) if (0.0..=1.0).contains(&v) => self.volume = v,
            Change::Scale(v) if (0.3..=1.5).contains(&v) => self.scale = v,
            Change::Position(i) if i < 4 => self.position_index = i,
            Change::Format(format) => self.youtube_format = format,
            Change::Reset => *self = Self::default(),
            _ => return false,
        }
        true
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        // Les clés hors interface restent sur disque, même après une réinitialisation.
        let mut data = read(path)?;
        let Value::Object(fields) = serde_json::to_value(self)? else {
            unreachable!()
        };
        data.extend(fields);
        write(path, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changes_are_validated() {
        let mut settings = Settings::default();
        for value in [
            json!({"volume":0.6}),
            json!({"scale":1.5}),
            json!({"position":2}),
            json!({"format":"portrait"}),
        ] {
            assert!(settings.apply(serde_json::from_value(value).unwrap()));
        }
        assert_eq!(
            serde_json::to_value(&settings).unwrap(),
            json!({"volume":0.6,"scale":1.5,"positionIndex":2,"youtubeFormat":"portrait"})
        );
        let before = settings.clone();
        for invalid in [
            Change::Volume(f64::NAN),
            Change::Scale(0.29),
            Change::Position(4),
        ] {
            assert!(!settings.apply(invalid));
        }
        assert_eq!(settings, before);
        assert!(serde_json::from_value::<Change>(json!({"format":"wide"})).is_err());
        assert!(settings.apply(serde_json::from_value(json!("reset")).unwrap()));
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn repaired_settings_keep_recent_changes() {
        let mut settings = Settings::default();
        settings.apply(Change::Position(2));
        settings.adopt(Settings {
            volume: 0.4,
            scale: 0.9,
            position_index: 1,
            youtube_format: Format::Portrait,
        });
        assert_eq!(
            settings,
            Settings {
                volume: 0.4,
                scale: 0.9,
                position_index: 2,
                youtube_format: Format::Portrait,
            }
        );
    }

    #[test]
    fn default_startup_is_claimed_once() -> Result<()> {
        let path = std::env::temp_dir().join(format!("livechat-claim-{}.json", std::process::id()));
        for (before, wanted) in [
            (None, true),
            (Some(r#"{"openAtLogin":true,"volume":0.5}"#), true),
            (Some(r#"{"openAtLogin":false,"volume":0.5}"#), false),
        ] {
            if let Some(json) = before {
                fs::write(&path, json)?;
            }
            assert_eq!(claim_default_startup(&path)?, wanted);
            let mut settings = Settings::load(&path)?;
            assert_eq!(settings.volume, if before.is_some() { 0.5 } else { 1.0 });
            settings.apply(Change::Reset);
            settings.save(&path)?;
            assert!(!claim_default_startup(&path)?);
            fs::remove_file(&path)?;
        }
        fs::write(&path, "{")?;
        assert!(claim_default_startup(&path).is_err());
        assert_eq!(fs::read_to_string(&path)?, "{");
        fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn legacy_settings_round_trip() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("livechat-settings-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("settings.json");
        assert_eq!(Settings::load(&path)?, Settings::default());
        assert!(allows_startup_migration(&path));
        fs::write(&path, r#"{"openAtLogin":true}"#)?;
        assert!(allows_startup_migration(&path));
        fs::write(&path, r#"{"openAtLogin":"true"}"#)?;
        assert!(!allows_startup_migration(&path));
        fs::write(
            &path,
            r#"{"volume":0.42,"scale":2,"positionIndex":-1,"youtubeFormat":"landscape","openAtLogin":false}"#,
        )?;
        let mut settings = Settings::load(&path)?;
        assert_eq!(
            settings,
            Settings {
                volume: 0.42,
                scale: 1.5,
                position_index: 0,
                youtube_format: Format::Landscape
            }
        );
        assert!(
            serde_json::to_value(&settings)?
                .get("openAtLogin")
                .is_none()
        );
        settings.apply(Change::Reset);
        settings.save(&path)?;
        assert_eq!(Settings::load(&path)?, Settings::default());
        assert_eq!(read(&path)?["openAtLogin"], false);
        assert!(!allows_startup_migration(&path));
        fs::write(&path, "{")?;
        assert!(!allows_startup_migration(&path));
        assert!(settings.save(&path).is_err());
        assert_eq!(fs::read_to_string(&path)?, "{");
        fs::remove_file(path)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}
