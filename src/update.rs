use std::{
    fs,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use url::Url;
use windows::{
    Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, w},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/Ridzen1/livechat-overlay/releases/latest";
const PAGE: &str = "https://github.com/Ridzen1/livechat-overlay/releases/latest";
const FIRST_CHECK: Duration = Duration::from_secs(15);
const PERIOD: Duration = Duration::from_secs(6 * 60 * 60);

static BUSY: AtomicBool = AtomicBool::new(false);
static OFFERED: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, PartialEq)]
struct Update {
    version: String,
    notes: String,
    url: String,
    direct: bool,
}

/// Accepte « 2.1 », « v2.1.0 » ou « 1.07 ».
fn parse_version(raw: &str) -> Option<[u64; 3]> {
    let raw = raw.trim();
    let mut version = [0; 3];
    for (i, part) in raw
        .strip_prefix(['v', 'V'])
        .unwrap_or(raw)
        .split('.')
        .enumerate()
    {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *version.get_mut(i)? = part.parse().ok()?;
    }
    Some(version)
}

// Seuls les liens GitHub sont ouverts, jamais une adresse arbitraire.
fn github_url(raw: &Value) -> Option<String> {
    let url = Url::parse(raw.as_str()?).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.into())
}

fn newer(release: &Value, current: &str) -> Option<Update> {
    if release["draft"] == true || release["prerelease"] == true {
        return None;
    }
    let tag = release["tag_name"].as_str()?.trim();
    if parse_version(tag)? <= parse_version(current)? {
        return None;
    }
    // Uniquement l’exécutable x64 au nom attendu, sinon une archive, sinon la page. Un autre
    // .exe pourrait viser une autre architecture.
    let pick = |wanted: fn(&str) -> bool| {
        release["assets"].as_array()?.iter().find_map(|asset| {
            let usable = wanted(&asset["name"].as_str()?.to_ascii_lowercase())
                && asset["size"].as_u64().is_some_and(|size| size > 0)
                && asset["state"] == "uploaded";
            usable.then(|| github_url(&asset["browser_download_url"]))?
        })
    };
    let download =
        pick(|name| name == "livechat-overlay.exe").or_else(|| pick(|name| name.ends_with(".zip")));
    Some(Update {
        version: tag.trim_start_matches(['v', 'V']).to_owned(),
        notes: release["body"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(600)
            .collect(),
        direct: download.is_some(),
        url: download
            .or_else(|| github_url(&release["html_url"]))
            .unwrap_or_else(|| PAGE.to_owned()),
    })
}

async fn latest() -> Result<Value> {
    let response = reqwest::Client::builder()
        .user_agent("livechat-overlay-updater")
        .timeout(Duration::from_secs(15))
        .https_only(true)
        .build()?
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()?;
    Ok(serde_json::from_slice(&response.bytes().await?)?)
}

fn skipped(path: &Path) -> Option<String> {
    let data: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    data["skippedVersion"].as_str().map(str::to_owned)
}

fn skip(path: &Path, version: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, json!({ "skippedVersion": version }).to_string())?;
    Ok(())
}

// Une boîte de dialogue bloque son thread. Celui de l’overlay doit rester libre, et un
// thread détaché, contrairement à spawn_blocking, n’empêche pas de quitter l’application.
async fn dialog(text: String, style: MESSAGEBOX_STYLE, open: Option<String>) -> MESSAGEBOX_RESULT {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let answer = MessageBoxW(None, &HSTRING::from(text), w!("Livechat Overlay"), style);
        if answer == IDYES
            && let Some(url) = open
        {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(url),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
        if com {
            CoUninitialize();
        }
        let _ = tx.send(answer);
    });
    rx.await.unwrap_or(IDCANCEL)
}

async fn offer(path: &Path, manual: bool) -> Result<()> {
    let focus = if manual {
        MB_SETFOREGROUND
    } else {
        MESSAGEBOX_STYLE::default()
    };
    let release = match latest().await {
        Ok(release) => release,
        Err(error) if manual => {
            dialog(
                "Impossible de vérifier les mises à jour.\n\nVérifiez votre connexion Internet puis réessayez.".into(),
                MB_OK | MB_ICONERROR | focus,
                None,
            )
            .await;
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    let Some(update) = newer(&release, VERSION) else {
        if manual {
            dialog(
                format!("Livechat Overlay est à jour.\n\nVersion installée : {VERSION}"),
                MB_OK | MB_ICONINFORMATION | focus,
                None,
            )
            .await;
        }
        return Ok(());
    };
    let offered = OFFERED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(update.version.clone());
    if !manual
        && (offered.as_ref() == Some(&update.version)
            || skipped(path).as_ref() == Some(&update.version))
    {
        return Ok(());
    }
    let notes = if update.notes.is_empty() {
        String::new()
    } else {
        format!("\n\nNouveautés :\n{}", update.notes)
    };
    let hint = if update.direct {
        "Le téléchargement s’ouvrira dans votre navigateur. Quittez ensuite l’application et remplacez l’ancien fichier."
    } else {
        "La page de téléchargement s’ouvrira dans votre navigateur."
    };
    let answer = dialog(
        format!(
            "Une nouvelle version est disponible : {}\nVersion installée : {VERSION}{notes}\n\n{hint}\n\nOui : télécharger\nNon : ignorer cette version\nAnnuler : plus tard",
            update.version
        ),
        MB_YESNOCANCEL | MB_ICONINFORMATION | focus,
        Some(update.url),
    )
    .await;
    if answer == IDNO {
        skip(path, &update.version).context("Choix non enregistré")?;
    }
    Ok(())
}

pub async fn check(path: &Path, manual: bool) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Err(error) = offer(path, manual).await {
        eprintln!("[Mise à jour] {error:#}");
    }
    BUSY.store(false, Ordering::Release);
}

pub async fn run(path: &Path) {
    tokio::time::sleep(FIRST_CHECK).await;
    loop {
        check(path, false).await;
        tokio::time::sleep(PERIOD).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> Value {
        let base = "https://github.com/Ridzen1/livechat-overlay/releases";
        json!({
            "tag_name": "v3.1", "body": " Corrections ", "draft": false, "prerelease": false,
            "html_url": format!("{base}/tag/v3.1"),
            "assets": [
                {"name":"Livechat.zip", "size":10, "state":"uploaded", "browser_download_url":format!("{base}/download/v3.1/Livechat.zip")},
                {"name":"livechat-overlay-arm64.exe", "size":10, "state":"uploaded", "browser_download_url":format!("{base}/download/v3.1/livechat-overlay-arm64.exe")},
                {"name":"Livechat-Overlay.EXE", "size":10, "state":"uploaded", "browser_download_url":format!("{base}/download/v3.1/livechat-overlay.exe")}
            ]
        })
    }

    #[test]
    fn existing_release_tags_are_ordered() {
        assert_eq!(parse_version("v1.06"), Some([1, 6, 0]));
        assert_eq!(parse_version("2.1"), Some([2, 1, 0]));
        assert!(parse_version("2.10") > parse_version("2.9.4"));
        assert_eq!(parse_version("v2.1"), parse_version("2.1.0"));
        for invalid in ["", "v", "beta", "2.", "2.1.0.1", "2.1-rc1", "+2.1"] {
            assert_eq!(parse_version(invalid), None, "{invalid}");
        }
        assert!(parse_version(VERSION) > parse_version("2.1"));
    }

    #[test]
    fn only_a_newer_published_release_is_offered() {
        let update = newer(&release(), "3.0.0").unwrap();
        assert_eq!(
            (update.version.as_str(), update.notes.as_str()),
            ("3.1", "Corrections")
        );
        for current in ["3.1.0", "4.0.0"] {
            assert_eq!(newer(&release(), current), None);
        }
        for (key, value) in [
            ("draft", json!(true)),
            ("prerelease", json!(true)),
            ("tag_name", json!("nightly")),
        ] {
            let mut release = release();
            release[key] = value;
            assert_eq!(newer(&release, "3.0.0"), None, "{key}");
        }
        assert_eq!(newer(&json!({"message":"Not Found"}), "3.0.0"), None);
    }

    #[test]
    fn downloads_prefer_the_executable_and_stay_on_github() {
        let mut release = release();
        let url = |release: &Value| newer(release, "3.0.0").unwrap().url;
        assert!(url(&release).ends_with("/livechat-overlay.exe"));
        for (key, value) in [
            ("size", json!(0)),
            ("state", json!("starter")),
            (
                "browser_download_url",
                json!("https://github.com.evil.test/a.exe"),
            ),
        ] {
            let mut release = release.clone();
            release["assets"][2][key] = value;
            assert!(url(&release).ends_with("/Livechat.zip"), "{key}");
        }
        release["assets"] = json!([]);
        assert!(url(&release).ends_with("/tag/v3.1"));
        assert!(!newer(&release, "3.0.0").unwrap().direct);
        for bad in [
            "http://github.com/a",
            "https://u:p@github.com/a",
            "file:///C:/a.exe",
        ] {
            release["html_url"] = json!(bad);
            assert_eq!(url(&release), PAGE);
        }
    }

    #[test]
    fn skipped_version_is_remembered() -> Result<()> {
        let path =
            std::env::temp_dir().join(format!("livechat-update-{}.json", std::process::id()));
        assert_eq!(skipped(&path), None);
        skip(&path, "3.1")?;
        assert_eq!(skipped(&path).as_deref(), Some("3.1"));
        fs::write(&path, "{")?;
        assert_eq!(skipped(&path), None);
        fs::remove_file(path)?;
        Ok(())
    }
}
