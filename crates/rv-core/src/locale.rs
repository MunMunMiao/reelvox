//! Locales from `shared/contracts/rpc.ts`.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! define_locales {
    ($($variant:ident => ($code:literal, $display:literal)),* $(,)?) => {
        /// UI locale. Wire values are the BCP-47-ish codes used by the message catalogs.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum Locale {
            $(
                #[serde(rename = $code)]
                $variant,
            )*
        }

        /// Locales the shell can switch to, in catalog order.
        pub const SUPPORTED_LOCALES: [Locale; [$(Locale::$variant,)*].len()] = [$(Locale::$variant,)*];

        /// Endonym shown in the language menu. Order matches [`SUPPORTED_LOCALES`].
        pub const LOCALE_DISPLAY_NAMES: [(Locale, &str); [$(Locale::$variant,)*].len()] = [
            $((Locale::$variant, $display),)*
        ];

        impl Locale {
            pub const fn code(self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)*
                }
            }

            pub const fn display_name(self) -> &'static str {
                match self {
                    $(Self::$variant => $display,)*
                }
            }

            pub fn from_code(code: &str) -> Option<Self> {
                SUPPORTED_LOCALES
                    .into_iter()
                    .find(|locale| locale.code() == code)
            }
        }
    };
}

define_locales! {
    EnUs => ("en-US", "English (US)"),
    ZhHans => ("zh-Hans", "简体中文"),
    ZhHantHk => ("zh-Hant-HK", "繁體中文（香港）"),
    ZhHantTw => ("zh-Hant-TW", "繁體中文（台灣）"),
    Ja => ("ja", "日本語"),
    Ko => ("ko", "한국어"),
    Ar => ("ar", "العربية"),
    Es => ("es", "Español"),
    Fr => ("fr", "Français"),
    Ru => ("ru", "Русский"),
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Arabic is the only right-to-left locale in the catalog.
pub const fn is_rtl_locale(locale: Locale) -> bool {
    matches!(locale, Locale::Ar)
}
