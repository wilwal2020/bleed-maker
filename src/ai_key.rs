//! The Google API key, kept in Windows Credential Manager on this PC only. It is never put in
//! the settings file, never written to a log and never shown.

use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};

/// Where Bleed Maker keeps its own copy.
const TARGET: &str = "Bleed Maker/Gemini API key";
const USER: &str = "Gemini API key";
/// Where PhotoCraft keeps the key, if it is on this PC too.
const PHOTOCRAFT: &str = "Google Gemini API key.PhotoCraft";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn read(target: &str) -> Option<String> {
    let name = wide(target);
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: the name ends with a zero, and what is found is freed below.
    if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 || found.is_null() {
        return None;
    }
    // SAFETY: Windows gives a credential with a blob of the size it says.
    let bytes = unsafe {
        let credential = &*found;
        let blob = std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize);
        let bytes = blob.to_vec();
        CredFree(found.cast());
        bytes
    };
    decode(&bytes).filter(|key| is_valid(key))
}

/// Saved as UTF-16, like PhotoCraft does, or else as plain bytes.
fn decode(bytes: &[u8]) -> Option<String> {
    let looks_wide = bytes.len() % 2 == 0 && bytes.len() >= 2 && bytes[1] == 0;
    let text = if looks_wide {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        String::from_utf16(&units).ok()?
    } else {
        String::from_utf8(bytes.to_vec()).ok()?
    };
    let text = text.trim_matches(char::from(0)).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The key, if one is saved.
pub fn saved() -> Option<String> {
    read(TARGET)
}

/// Whether PhotoCraft has a key here that can be used too.
pub fn photocraft_has_one() -> bool {
    read(PHOTOCRAFT).is_some()
}

/// Makes a copy of PhotoCraft's key for Bleed Maker.
pub fn copy_from_photocraft() -> Result<(), String> {
    let key = read(PHOTOCRAFT).ok_or("PhotoCraft's key wasn't found")?;
    save(&key)
}

/// What a key looks like: letters, numbers and a few signs, without spaces.
pub fn is_valid(key: &str) -> bool {
    (20..=200).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

pub fn save(key: &str) -> Result<(), String> {
    let key = key.trim();
    if !is_valid(key) {
        return Err("That doesn't look like an API key. Copy it again from Google AI Studio".into());
    }
    let (mut target, mut user) = (wide(TARGET), wide(USER));
    let mut blob: Vec<u8> = key.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        UserName: user.as_mut_ptr(),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: every pointer points into a buffer that lives until after the call.
    let done = unsafe { CredWriteW(&credential, 0) } != 0;
    blob.fill(0);
    if done { Ok(()) } else { Err("Windows Credential Manager couldn't save the key".into()) }
}

/// Deletes Bleed Maker's copy. PhotoCraft's own is left alone.
pub fn forget() {
    let name = wide(TARGET);
    // SAFETY: the name ends with a zero.
    unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_read_as_they_were_saved() {
        let wide: Vec<u8> = "AIzaTestKey-123_abc".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&wide).as_deref(), Some("AIzaTestKey-123_abc"));
        assert_eq!(decode(b"AIzaTestKey-456").as_deref(), Some("AIzaTestKey-456"));
        assert_eq!(decode(b""), None);
        assert!(is_valid("AIzaSyA-made-up-key_for_tests_0123456"));
        assert!(!is_valid("two words that are long enough"));
        assert!(!is_valid("short"));
    }
}
