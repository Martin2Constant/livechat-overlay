use anyhow::{Result, ensure};
use std::{env::current_exe, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{Foundation::*, System::Registry::*},
    core::{PCWSTR, w},
};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("livechat-overlay");

fn command(exe: &Path) -> Vec<u16> {
    let quote = b'"' as u16;
    std::iter::once(quote)
        .chain(exe.as_os_str().encode_wide())
        .chain([quote, 0])
        .collect()
}

pub fn enabled() -> Result<bool> {
    let expected = command(&current_exe()?);
    let mut value = vec![0u16; expected.len()];
    let mut bytes = size_of_val(value.as_slice()) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ | RRF_NOEXPAND,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE => {
            Ok(false)
        }
        _ => {
            result.ok()?;
            Ok(bytes as usize == size_of_val(expected.as_slice()) && value == expected)
        }
    }
}

pub fn set(enable: bool) -> Result<()> {
    if enable {
        let value = command(&current_exe()?);
        ensure!(
            value.len() <= MAX_PATH as usize,
            "Chemin trop long pour le démarrage automatique."
        );
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(value.as_ptr().cast()),
                size_of_val(value.as_slice()) as u32,
            )
            .ok()?;
        }
    } else if enabled()? {
        // Une autre copie portable a pu reprendre cette entrée entre-temps.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME).ok()? };
    }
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
