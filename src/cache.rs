use std::{io::ErrorKind, path::Path, time::Duration};

use anyhow::Result;
use webview2_com::{ClearBrowsingDataCompletedHandler, Microsoft::Web::WebView2::Win32::*};
use windows::core::Interface;

use crate::{Bus, Event};

pub const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub fn delay(marker: &Path) -> Duration {
    match marker.metadata().and_then(|m| m.modified()) {
        // Une correction de l’horloge ne doit pas reporter le nettoyage indéfiniment.
        Ok(last) => WEEK.saturating_sub(last.elapsed().unwrap_or(WEEK)),
        Err(e) if e.kind() == ErrorKind::NotFound => Duration::ZERO,
        Err(_) => WEEK,
    }
}

pub fn clear(core: &ICoreWebView2, bus: Bus) -> Result<()> {
    unsafe {
        let profile = core.cast::<ICoreWebView2_13>()?.Profile()?;
        profile.cast::<ICoreWebView2Profile2>()?.ClearBrowsingData(
            COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE,
            &ClearBrowsingDataCompletedHandler::create(Box::new(move |hr| {
                bus.send(Event::CacheCleared(hr.is_ok()));
                Ok(())
            })),
        )?;
    }
    Ok(())
}

#[test]
fn missing_recent_and_week_old_markers() -> Result<()> {
    use std::{env, fs, process, time::SystemTime};

    let path = env::temp_dir().join(format!("livechat-cache-{}.tmp", process::id()));
    assert!(delay(&path).is_zero());
    let file = fs::File::create_new(&path)?;
    assert!(delay(&path) > WEEK / 2);
    file.set_modified(SystemTime::now() - WEEK)?;
    drop(file);
    assert!(delay(&path).is_zero());
    fs::remove_file(path)?;
    Ok(())
}
