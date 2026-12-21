//! User interface language of the operating system.

use windows::Win32::Globalization::GetUserDefaultLocaleName;

/// Locale name of the current user (for example `en-US`), or `None` if Windows does not give one.
pub fn ui_language() -> Option<String> {
    let mut buffer = [0u16; 85];
    // SAFETY: the buffer outlives the call and its length is passed explicitly.
    let written = unsafe { GetUserDefaultLocaleName(&mut buffer) };
    if written <= 1 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..(written as usize - 1)]))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_system_reports_a_locale_name() {
        let name = super::ui_language().expect("locale name");
        assert!(name.len() >= 2, "{name}");
    }
}
