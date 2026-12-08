//! Installed system fonts for Settings › Appearance (`GET /api/fonts`).

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct SystemFont {
    pub(super) family: String,
    pub(super) mono: bool,
}

pub(super) async fn fonts_read() -> Result<Json<Value>, ApiError> {
    let fonts = blocking(installed_fonts).await?;
    Ok(Json(json!({ "fonts": fonts })))
}

#[cfg(target_os = "macos")]
fn installed_fonts() -> Vec<SystemFont> {
    use std::ffi::{CStr, c_char, c_void};
    use std::ptr;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CT_FONT_TRAIT_MONOSPACE: u32 = 1 << 10;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
        fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFNumberGetValue(number: *const c_void, number_type: isize, value: *mut c_void) -> u8;
        fn CFRelease(cf: *const c_void);
        fn CFStringGetCString(
            string: *const c_void,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFStringGetLength(string: *const c_void) -> isize;
        fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    }

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        static kCTFontFamilyNameAttribute: *const c_void;
        static kCTFontTraitsAttribute: *const c_void;
        static kCTFontSymbolicTrait: *const c_void;
        fn CTFontCollectionCreateFromAvailableFonts(options: *const c_void) -> *const c_void;
        fn CTFontCollectionCreateMatchingFontDescriptors(
            collection: *const c_void,
        ) -> *const c_void;
        fn CTFontDescriptorCopyAttribute(
            descriptor: *const c_void,
            attribute: *const c_void,
        ) -> *const c_void;
    }

    struct CfOwned(*const c_void);
    impl Drop for CfOwned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    unsafe fn cf_string(raw: *const c_void) -> Option<String> {
        if raw.is_null() {
            return None;
        }
        let len = unsafe { CFStringGetLength(raw) };
        let cap = unsafe { CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) } + 1;
        if cap <= 1 {
            return None;
        }
        let mut buf = vec![0u8; cap as usize];
        let ok = unsafe {
            CFStringGetCString(
                raw,
                buf.as_mut_ptr().cast::<c_char>(),
                cap,
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if ok == 0 {
            return None;
        }
        let cstr = CStr::from_bytes_until_nul(&buf).ok()?;
        cstr.to_str().ok().map(str::to_owned)
    }

    let mut families: BTreeMap<String, bool> = BTreeMap::new();
    unsafe {
        let collection = CfOwned(CTFontCollectionCreateFromAvailableFonts(ptr::null()));
        if collection.0.is_null() {
            return Vec::new();
        }
        let descriptors = CfOwned(CTFontCollectionCreateMatchingFontDescriptors(collection.0));
        if descriptors.0.is_null() {
            return Vec::new();
        }
        let count = CFArrayGetCount(descriptors.0);
        for index in 0..count {
            let desc = CFArrayGetValueAtIndex(descriptors.0, index);
            if desc.is_null() {
                continue;
            }
            let family_cf = CfOwned(CTFontDescriptorCopyAttribute(
                desc,
                kCTFontFamilyNameAttribute,
            ));
            let Some(family) = cf_string(family_cf.0) else {
                continue;
            };
            // macOS internal system faces start with `.` (e.g. `.SF NS`) and are not pickable by CSS name.
            if family.starts_with('.') || !choices::valid_font_choice(&family) {
                continue;
            }
            let traits_cf = CfOwned(CTFontDescriptorCopyAttribute(desc, kCTFontTraitsAttribute));
            let mut mono = false;
            if !traits_cf.0.is_null() {
                let sym = CFDictionaryGetValue(traits_cf.0, kCTFontSymbolicTrait);
                if !sym.is_null() {
                    let mut bits: i32 = 0;
                    if CFNumberGetValue(
                        sym,
                        K_CF_NUMBER_SINT32_TYPE,
                        (&raw mut bits).cast::<c_void>(),
                    ) != 0
                    {
                        mono = (bits as u32 & K_CT_FONT_TRAIT_MONOSPACE) != 0;
                    }
                }
            }
            let entry = families.entry(family).or_insert(false);
            *entry |= mono;
        }
    }

    let mut out: Vec<SystemFont> = families
        .into_iter()
        .map(|(family, mono)| SystemFont { family, mono })
        .collect();
    out.sort_by(|a, b| {
        a.family
            .to_ascii_lowercase()
            .cmp(&b.family.to_ascii_lowercase())
            .then_with(|| a.family.cmp(&b.family))
    });
    out
}

#[cfg(not(target_os = "macos"))]
fn installed_fonts() -> Vec<SystemFont> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn installed_fonts_lists_macos_families_and_flags_monospace() {
        let fonts = installed_fonts();
        assert!(!fonts.is_empty());
        assert!(fonts.iter().all(|f| !f.family.starts_with('.')));
        assert!(fonts.iter().all(|f| choices::valid_font_choice(&f.family)));
        let menlo = fonts
            .iter()
            .find(|f| f.family == "Menlo")
            .expect("macOS ships Menlo");
        assert!(menlo.mono);
        assert!(fonts.iter().any(|f| f.family == "Helvetica" && !f.mono));
    }

    #[tokio::test]
    async fn fonts_route_returns_fonts_array() {
        let Json(body) = fonts_read().await.unwrap();
        let fonts = body["fonts"].as_array().expect("fonts array");
        if cfg!(target_os = "macos") {
            assert!(!fonts.is_empty());
            assert!(fonts.iter().all(|f| {
                f["family"].as_str().is_some_and(choices::valid_font_choice)
                    && f["mono"].is_boolean()
            }));
        }
    }
}
