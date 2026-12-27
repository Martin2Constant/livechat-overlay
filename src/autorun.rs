use anyhow::{Result, ensure};
use std::{env::current_exe, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{Foundation::*, System::Registry::*},
    core::{PCWSTR, w},
};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const APPROVED: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const NAME: PCWSTR = w!("livechat-overlay");
const ELECTRON: PCWSTR = w!("electron.app.Electron");

fn command(exe: &Path) -> Vec<u16> {
    let quote = b'"' as u16;
    std::iter::once(quote)
        .chain(exe.as_os_str().encode_wide())
        .chain([quote, 0])
        .collect()
}

fn read(run: PCWSTR, name: PCWSTR) -> Result<Option<Vec<u16>>> {
    let mut value = vec![0u16; MAX_PATH as usize];
    let mut bytes = size_of_val(value.as_slice()) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            run,
            name,
            RRF_RT_REG_SZ | RRF_NOEXPAND,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        _ => {
            result.ok()?;
            ensure!(bytes.is_multiple_of(2), "Commande Windows invalide.");
            value.truncate(bytes as usize / 2);
            Ok(Some(value))
        }
    }
}

fn approved(key: PCWSTR, name: PCWSTR) -> bool {
    let mut state = [0u32; 3];
    let mut bytes = size_of_val(&state) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_BINARY | RRF_NOEXPAND,
            None,
            Some(state.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => true,
        ERROR_SUCCESS => bytes == size_of_val(&state) as u32 && matches!(state[0], 0 | 2),
        _ => false,
    }
}

fn write(run: PCWSTR, name: PCWSTR, value: &[u16]) -> Result<()> {
    ensure!(
        value.len() <= MAX_PATH as usize,
        "Chemin trop long pour le démarrage automatique."
    );
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            run,
            name,
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            size_of_val(value) as u32,
        )
        .ok()?;
    }
    Ok(())
}

fn is_livechat(value: &[u16]) -> bool {
    // L’identifiant Electron est partagé avec d’autres applications.
    let Ok(line) = String::from_utf16(value) else {
        return false;
    };
    let Some(path) = line.strip_prefix('"').and_then(|s| s.strip_suffix("\"\0")) else {
        return false;
    };
    !path.contains(['"', '\0'])
        && Path::new(path).is_absolute()
        && Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("livechat-overlay.exe")
                    || name.eq_ignore_ascii_case("livechat-overlay 1.0.0.exe")
            })
}

pub fn migrate(settings: &Path) -> Result<()> {
    transfer(RUN, APPROVED, &current_exe()?, settings)
}

fn transfer(run: PCWSTR, approval: PCWSTR, exe: &Path, settings: &Path) -> Result<()> {
    let Some(old) = read(run, ELECTRON)? else {
        return Ok(());
    };
    if !is_livechat(&old)
        || !approved(approval, ELECTRON)
        || !approved(approval, NAME)
        || !crate::settings::allows_startup_migration(settings)
    {
        return Ok(());
    }
    let new = command(exe);
    let existing = read(run, NAME)?;
    match &existing {
        Some(other) if other != &new => return Ok(()),
        None => write(run, NAME, &new)?,
        _ => {}
    }
    let retire = || -> Result<()> {
        ensure!(
            read(run, NAME)?.as_ref() == Some(&new) && approved(approval, NAME),
            "Démarrage Windows non enregistré."
        );
        ensure!(
            read(run, ELECTRON)?.as_ref() == Some(&old) && approved(approval, ELECTRON),
            "L’entrée Electron a changé."
        );
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, run, ELECTRON).ok()? };
        Ok(())
    };
    if let Err(error) = retire() {
        if existing.is_none() && read(run, NAME)?.as_ref() == Some(&new) {
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, run, NAME).ok()? };
        }
        return Err(error);
    }
    Ok(())
}

/// Active le démarrage au tout premier lancement. L’utilisateur peut ensuite le décocher.
pub fn enable_by_default(settings: &Path) -> Result<()> {
    first_launch(RUN, APPROVED, &current_exe()?, settings)
}

fn first_launch(run: PCWSTR, approval: PCWSTR, exe: &Path, settings: &Path) -> Result<()> {
    if !crate::settings::claim_default_startup(settings)? {
        return Ok(());
    }
    // Un ancien Livechat encore inscrit ici a été désactivé dans Windows, voir transfer().
    let refused =
        read(run, ELECTRON)?.is_some_and(|old| is_livechat(&old)) && !approved(approval, ELECTRON);
    if refused || !approved(approval, NAME) || read(run, NAME)?.is_some() {
        return Ok(());
    }
    write(run, NAME, &command(exe))
}

pub fn enabled() -> Result<bool> {
    Ok(read(RUN, NAME)? == Some(command(&current_exe()?)) && approved(APPROVED, NAME))
}

pub fn set(enable: bool) -> Result<()> {
    if enable {
        ensure!(approved(APPROVED, NAME), "Démarrage bloqué par Windows.");
        write(RUN, NAME, &command(&current_exe()?))?;
    } else if enabled()? {
        // Une autre copie portable a pu reprendre cette entrée entre-temps.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME).ok()? };
    }
    Ok(())
}

// Clés volatiles indépendantes, hors des emplacements de démarrage Windows.
#[cfg(test)]
struct TempKey(windows::core::HSTRING);

#[cfg(test)]
impl TempKey {
    fn new(suffix: &str) -> Result<Self> {
        let path = windows::core::HSTRING::from(format!(
            r"Software\LivechatTest-{}-{suffix}",
            std::process::id()
        ));
        let mut key = HKEY::default();
        let mut disposition = REG_CREATE_KEY_DISPOSITION::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &path,
                None,
                PCWSTR::null(),
                REG_OPTION_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut key,
                Some(&mut disposition),
            )
            .ok()?;
            RegCloseKey(key).ok()?;
        }
        ensure!(
            disposition == REG_CREATED_NEW_KEY,
            "Clé de test déjà présente."
        );
        Ok(Self(path))
    }
}

#[cfg(test)]
impl Drop for TempKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &self.0);
        }
    }
}

#[test]
fn first_launch_enables_startup_once() -> Result<()> {
    let a = TempKey::new("first-commands")?;
    let b = TempKey::new("first-states")?;
    let (run, approval) = (PCWSTR(a.0.as_ptr()), PCWSTR(b.0.as_ptr()));
    let settings = std::env::temp_dir().join(format!("livechat-first-{}.json", std::process::id()));
    let exe = Path::new(r"D:\Vidéos\livechat-overlay.exe");
    let other = command(Path::new(r"C:\Autre\livechat-overlay.exe"));
    let launch = || first_launch(run, approval, exe, &settings);
    let forget = || std::fs::remove_file(&settings);
    let remove = |name| unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, run, name).ok() };
    let disable = |name| unsafe {
        let state = [3u32, 0, 0];
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            approval,
            name,
            REG_BINARY.0,
            Some(state.as_ptr().cast()),
            size_of_val(&state) as u32,
        )
        .ok()
    };

    launch()?;
    assert_eq!(read(run, NAME)?, Some(command(exe)));
    // L’utilisateur décoche l’option, le lancement suivant respecte son choix.
    remove(NAME)?;
    launch()?;
    assert_eq!(read(run, NAME)?, None);
    // Une autre copie garde sa place.
    forget()?;
    write(run, NAME, &other)?;
    launch()?;
    assert_eq!(read(run, NAME)?.as_ref(), Some(&other));
    remove(NAME)?;
    // Refus enregistré par l’ancienne version.
    std::fs::write(&settings, r#"{"openAtLogin":false}"#)?;
    launch()?;
    assert_eq!(read(run, NAME)?, None);
    // Ancien ou nouveau Livechat désactivé dans Windows.
    forget()?;
    write(run, ELECTRON, &other)?;
    disable(ELECTRON)?;
    launch()?;
    assert_eq!(read(run, NAME)?, None);
    remove(ELECTRON)?;
    forget()?;
    disable(NAME)?;
    launch()?;
    assert_eq!(read(run, NAME)?, None);
    forget()?;
    Ok(())
}

#[test]
fn quotes_the_full_unicode_path_and_distinguishes_copies() {
    let exe = command(Path::new(r"C:\Mes vidéos\livechat-overlay.exe"));
    assert_eq!(
        String::from_utf16(&exe).unwrap(),
        "\"C:\\Mes vidéos\\livechat-overlay.exe\"\0"
    );
    assert_ne!(
        exe,
        command(Path::new(r"D:\Mes vidéos\livechat-overlay.exe"))
    );
}

#[test]
fn recognizes_only_the_old_livechat_portable() {
    for path in [
        r"C:\Mes vidéos\livechat-overlay 1.0.0.exe",
        r"D:\LIVECHAT-OVERLAY.EXE",
    ] {
        assert!(is_livechat(&command(Path::new(path))));
    }
    for path in [
        r"C:\Autre\Electron.exe",
        r"C:\Autre\autre-livechat-overlay.exe",
        r".\livechat-overlay.exe",
        r#"C:\autre.exe" "C:\livechat-overlay.exe"#,
        r#"C:\livechat-overlay.exe" --flag"#,
        "C:\\autre.exe\0\\livechat-overlay.exe",
    ] {
        assert!(!is_livechat(&command(Path::new(path))), "{path}");
    }
}

#[test]
fn transfers_only_an_enabled_electron_entry() -> Result<()> {
    let a = TempKey::new("commands")?;
    let b = TempKey::new("states")?;
    let (run, approval) = (PCWSTR(a.0.as_ptr()), PCWSTR(b.0.as_ptr()));
    let settings = std::env::temp_dir().join(format!("livechat-login-{}.json", std::process::id()));
    let exe = Path::new(r"D:\Vidéos\livechat-overlay.exe");
    let old = command(Path::new(r"C:\Livechat\livechat-overlay 1.0.0.exe"));
    let migrate = || transfer(run, approval, exe, &settings);
    let state = |name, value: u8| -> Result<()> {
        let mut data = [0u8; 12];
        data[0] = value;
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                approval,
                name,
                REG_BINARY.0,
                Some(data.as_ptr().cast()),
                data.len() as u32,
            )
            .ok()?;
        }
        Ok(())
    };
    migrate()?;
    assert_eq!(read(run, NAME)?, None);
    let other = command(Path::new(r"C:\Autre\Electron.exe"));
    write(run, ELECTRON, &other)?;
    migrate()?;
    assert_eq!(read(run, ELECTRON)?, Some(other.clone()));
    assert_eq!(read(run, NAME)?, None);
    write(run, ELECTRON, &old)?;
    for (before, after) in [(3, 2), (2, 3), (255, 0)] {
        state(ELECTRON, before)?;
        state(NAME, after)?;
        migrate()?;
        assert_eq!(read(run, NAME)?, None);
        assert_eq!(read(run, ELECTRON)?.as_ref(), Some(&old));
    }
    state(ELECTRON, 2)?;
    write(run, NAME, &other)?;
    migrate()?;
    assert_eq!(read(run, NAME)?, Some(other));
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, run, NAME).ok()? };
    assert!(transfer(run, approval, Path::new(&"a".repeat(300)), &settings).is_err());
    assert_eq!(read(run, ELECTRON)?.as_ref(), Some(&old));
    migrate()?;
    assert_eq!(read(run, ELECTRON)?, None);
    assert_eq!(read(run, NAME)?, Some(command(exe)));
    migrate()?;
    assert_eq!(read(run, NAME)?, Some(command(exe)));
    write(run, ELECTRON, &old)?;
    migrate()?;
    assert_eq!(read(run, ELECTRON)?, None);
    assert_eq!(read(run, NAME)?, Some(command(exe)));
    Ok(())
}
