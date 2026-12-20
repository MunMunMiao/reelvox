//! Message catalogs, native OS menu strings, and cross-platform terminology helpers.

#![forbid(unsafe_code)]

mod menu_copy;
mod menu_template;
#[cfg(test)]
mod placeholders;

pub use menu_copy::{ColumnLabels, MenuCopy, column_label, menu_copy};
pub use menu_template::{
    ApplicationMenuState, MenuRole, MenuTemplateEntry, build_application_menu_template,
};
pub use rv_core::{
    ColorThemeId, ColumnId, LOCALE_DISPLAY_NAMES, Locale, MenuAction, SUPPORTED_LOCALES,
    SupportedPlatform, ThemePreference, is_rtl_locale,
};

use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

const LOCALE_JSONS: [&str; 10] = [
    include_str!(concat!(env!("OUT_DIR"), "/messages/en-US.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/zh-Hans.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/zh-Hant-HK.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/zh-Hant-TW.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/ja.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/ko.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/ar.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/es.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/fr.json")),
    include_str!(concat!(env!("OUT_DIR"), "/messages/ru.json")),
];

fn locale_idx(locale: Locale) -> usize {
    match locale {
        Locale::EnUs => 0,
        Locale::ZhHans => 1,
        Locale::ZhHantHk => 2,
        Locale::ZhHantTw => 3,
        Locale::Ja => 4,
        Locale::Ko => 5,
        Locale::Ar => 6,
        Locale::Es => 7,
        Locale::Fr => 8,
        Locale::Ru => 9,
    }
}

fn locale_json(locale: Locale) -> &'static str {
    LOCALE_JSONS[locale_idx(locale)]
}

fn parse_catalog(json: &str) -> HashMap<String, String> {
    let value: Value = serde_json::from_str(json).expect("embedded catalog is valid JSON");
    value
        .as_object()
        .expect("catalog is an object")
        .iter()
        .filter_map(|(k, v)| {
            (k != "$schema")
                .then(|| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .flatten()
        })
        .collect()
}

fn catalogs() -> &'static [HashMap<String, String>; 10] {
    static CATALOGS: LazyLock<[HashMap<String, String>; 10]> =
        LazyLock::new(|| std::array::from_fn(|i| parse_catalog(locale_json(SUPPORTED_LOCALES[i]))));
    &CATALOGS
}

/// Exact catalog lookup. Missing keys are `None` so tests can prove every locale is complete.
pub fn lookup_raw(locale: Locale, key: &str) -> Option<&'static str> {
    catalogs()[locale_idx(locale)].get(key).map(String::as_str)
}

/// Translate `key`, falling back to `en-US` and finally returning `key` itself.
pub fn t(locale: Locale, key: &str) -> &str {
    lookup_raw(locale, key)
        .or_else(|| lookup_raw(Locale::EnUs, key))
        .unwrap_or(key)
}

fn substitute(template: &str, args: &[(&str, &str)]) -> String {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        output.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            output.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let name = &after[..end];
        if let Some((_, value)) = args.iter().find(|(candidate, _)| *candidate == name) {
            output.push_str(value);
        } else {
            output.push('{');
            output.push_str(name);
            output.push('}');
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    output
}

/// Substitute `{name}` placeholders in one pass. Values are inserted as text and are not scanned again.
pub fn t_args(locale: Locale, key: &str, args: &[(&str, &str)]) -> String {
    substitute(t(locale, key), args)
}

/// Strict 3-way OS file-reveal label (`在访达中显示 / 在文件资源管理器中显示 / 在文件管理器中显示`).
///
/// Fixes the legacy bug where Linux falsely displayed Windows `"File Explorer"`.
pub const fn reveal_in_file_manager_label(
    locale: Locale,
    platform: SupportedPlatform,
) -> &'static str {
    match (platform, locale) {
        (SupportedPlatform::Darwin, Locale::EnUs) => "Reveal in Finder",
        (SupportedPlatform::Darwin, Locale::ZhHans) => "在访达中显示",
        (SupportedPlatform::Darwin, Locale::ZhHantHk | Locale::ZhHantTw) => "在 Finder 中顯示",
        (SupportedPlatform::Darwin, Locale::Ja) => "Finder で表示",
        (SupportedPlatform::Darwin, Locale::Ko) => "Finder에서 보기",
        (SupportedPlatform::Darwin, Locale::Ar) => "إظهار في Finder",
        (SupportedPlatform::Darwin, Locale::Es) => "Mostrar en el Finder",
        (SupportedPlatform::Darwin, Locale::Fr) => "Afficher dans le Finder",
        (SupportedPlatform::Darwin, Locale::Ru) => "Показать в Finder",

        (SupportedPlatform::Win32, Locale::EnUs) => "Show in File Explorer",
        (SupportedPlatform::Win32, Locale::ZhHans) => "在文件资源管理器中显示",
        (SupportedPlatform::Win32, Locale::ZhHantHk | Locale::ZhHantTw) => "在檔案總管中顯示",
        (SupportedPlatform::Win32, Locale::Ja) => "エクスプローラーで表示",
        (SupportedPlatform::Win32, Locale::Ko) => "파일 탐색기에서 보기",
        (SupportedPlatform::Win32, Locale::Ar) => "إظهار في مستكشف الملفات",
        (SupportedPlatform::Win32, Locale::Es) => "Mostrar en el Explorador de archivos",
        (SupportedPlatform::Win32, Locale::Fr) => "Afficher dans l’Explorateur de fichiers",
        (SupportedPlatform::Win32, Locale::Ru) => "Показать в Проводнике",

        (SupportedPlatform::Linux, Locale::EnUs) => "Show in File Manager",
        (SupportedPlatform::Linux, Locale::ZhHans) => "在文件管理器中显示",
        (SupportedPlatform::Linux, Locale::ZhHantHk | Locale::ZhHantTw) => "在檔案管理器中顯示",
        (SupportedPlatform::Linux, Locale::Ja) => "ファイルマネージャーで表示",
        (SupportedPlatform::Linux, Locale::Ko) => "파일 관리자에서 보기",
        (SupportedPlatform::Linux, Locale::Ar) => "إظهار في مدير الملفات",
        (SupportedPlatform::Linux, Locale::Es) => "Mostrar en el gestor de archivos",
        (SupportedPlatform::Linux, Locale::Fr) => "Afficher dans le gestionnaire de fichiers",
        (SupportedPlatform::Linux, Locale::Ru) => "Показать в файловом менеджере",
    }
}

/// Platform-neutral folder opening label (`打开目录` / `Open Directory`) used for data/log/output directories.
pub const fn open_directory_label(locale: Locale) -> &'static str {
    match locale {
        Locale::EnUs => "Open Directory",
        Locale::ZhHans => "打开目录",
        Locale::ZhHantHk | Locale::ZhHantTw => "開啟目錄",
        Locale::Ja => "ディレクトリを開く",
        Locale::Ko => "디렉터리 열기",
        Locale::Ar => "فتح المجلد",
        Locale::Es => "Abrir directorio",
        Locale::Fr => "Ouvrir le répertoire",
        Locale::Ru => "Открыть каталог",
    }
}

/// Platform-native OS secret vault name (`系统钥匙串 / Windows 凭据管理器 / 系统密钥环服务`).
pub const fn secret_store_label(locale: Locale, platform: SupportedPlatform) -> &'static str {
    match (platform, locale) {
        (SupportedPlatform::Darwin, Locale::EnUs) => "macOS Keychain",
        (SupportedPlatform::Darwin, Locale::ZhHans) => "系统钥匙串",
        (SupportedPlatform::Darwin, Locale::ZhHantHk | Locale::ZhHantTw) => "系統鑰匙圈",
        (SupportedPlatform::Darwin, Locale::Ja) => "macOS キーチェーン",
        (SupportedPlatform::Darwin, Locale::Ko) => "macOS 키체인",
        (SupportedPlatform::Darwin, Locale::Ar) => "سلسلة مفاتيح macOS",
        (SupportedPlatform::Darwin, Locale::Es) => "Llavero de macOS",
        (SupportedPlatform::Darwin, Locale::Fr) => "Trousseau macOS",
        (SupportedPlatform::Darwin, Locale::Ru) => "Связка ключей macOS",

        (SupportedPlatform::Win32, Locale::EnUs) => "Windows Credential Manager",
        (SupportedPlatform::Win32, Locale::ZhHans) => "Windows 凭据管理器",
        (SupportedPlatform::Win32, Locale::ZhHantHk | Locale::ZhHantTw) => "Windows 認證管理員",
        (SupportedPlatform::Win32, Locale::Ja) => "Windows 資格情報マネージャー",
        (SupportedPlatform::Win32, Locale::Ko) => "Windows 자격 증명 관리자",
        (SupportedPlatform::Win32, Locale::Ar) => "مدير بيانات اعتماد Windows",
        (SupportedPlatform::Win32, Locale::Es) => "Administrador de credenciales de Windows",
        (SupportedPlatform::Win32, Locale::Fr) => "Gestionnaire d’identification Windows",
        (SupportedPlatform::Win32, Locale::Ru) => "Диспетчер учётных данных Windows",

        (SupportedPlatform::Linux, Locale::EnUs) => "System Secret Service",
        (SupportedPlatform::Linux, Locale::ZhHans) => "系统密钥环服务",
        (SupportedPlatform::Linux, Locale::ZhHantHk | Locale::ZhHantTw) => "系統金鑰環服務",
        (SupportedPlatform::Linux, Locale::Ja) => "システムシークレットサービス",
        (SupportedPlatform::Linux, Locale::Ko) => "시스템 키링 서비스",
        (SupportedPlatform::Linux, Locale::Ar) => "خدمة حلقة مفاتيح النظام",
        (SupportedPlatform::Linux, Locale::Es) => "Servicio de llavero del sistema",
        (SupportedPlatform::Linux, Locale::Fr) => "Service de trousseau système",
        (SupportedPlatform::Linux, Locale::Ru) => "Системная служба ключей",
    }
}

/// Localized display name for the four archival matte color themes (`矿物棉纸 / 银盐暗房 / 胡桃黄铜 / 钛灰青黛`).
pub const fn color_theme_label(locale: Locale, theme: ColorThemeId) -> &'static str {
    match (theme, locale) {
        (ColorThemeId::ArchivalStone, Locale::EnUs) => "Archival Stone",
        (ColorThemeId::ArchivalStone, Locale::ZhHans) => "矿物棉纸",
        (ColorThemeId::ArchivalStone, Locale::ZhHantHk | Locale::ZhHantTw) => "礦物棉紙",
        (ColorThemeId::ArchivalStone, Locale::Ja) => "鉱物コットン紙",
        (ColorThemeId::ArchivalStone, Locale::Ko) => "미네랄 코튼지",
        (ColorThemeId::ArchivalStone, Locale::Ar) => "ورق قطني معدني",
        (ColorThemeId::ArchivalStone, Locale::Es) => "Piedra y algodón",
        (ColorThemeId::ArchivalStone, Locale::Fr) => "Pierre et coton",
        (ColorThemeId::ArchivalStone, Locale::Ru) => "Минеральный хлопок",

        (ColorThemeId::SilverGelatin, Locale::EnUs) => "Silver Gelatin",
        (ColorThemeId::SilverGelatin, Locale::ZhHans) => "银盐暗房",
        (ColorThemeId::SilverGelatin, Locale::ZhHantHk | Locale::ZhHantTw) => "銀鹽暗房",
        (ColorThemeId::SilverGelatin, Locale::Ja) => "銀塩暗室",
        (ColorThemeId::SilverGelatin, Locale::Ko) => "실버 젤라틴 암실",
        (ColorThemeId::SilverGelatin, Locale::Ar) => "غرفة الجيلاتين الفضي",
        (ColorThemeId::SilverGelatin, Locale::Es) => "Gelatina de plata",
        (ColorThemeId::SilverGelatin, Locale::Fr) => "Gélatine argentique",
        (ColorThemeId::SilverGelatin, Locale::Ru) => "Серебряно-желатиновая",

        (ColorThemeId::WalnutBrass, Locale::EnUs) => "Walnut & Brass",
        (ColorThemeId::WalnutBrass, Locale::ZhHans) => "胡桃黄铜",
        (ColorThemeId::WalnutBrass, Locale::ZhHantHk | Locale::ZhHantTw) => "胡桃黃銅",
        (ColorThemeId::WalnutBrass, Locale::Ja) => "ウォルナット真鍮",
        (ColorThemeId::WalnutBrass, Locale::Ko) => "월넛 브라스",
        (ColorThemeId::WalnutBrass, Locale::Ar) => "جوز ونحاس",
        (ColorThemeId::WalnutBrass, Locale::Es) => "Nogal y latón",
        (ColorThemeId::WalnutBrass, Locale::Fr) => "Noyer et laiton",
        (ColorThemeId::WalnutBrass, Locale::Ru) => "Орех и латунь",

        (ColorThemeId::PrussianTitanium, Locale::EnUs) => "Prussian Titanium",
        (ColorThemeId::PrussianTitanium, Locale::ZhHans) => "钛灰青黛",
        (ColorThemeId::PrussianTitanium, Locale::ZhHantHk | Locale::ZhHantTw) => "鈦灰青黛",
        (ColorThemeId::PrussianTitanium, Locale::Ja) => "チタン青黛",
        (ColorThemeId::PrussianTitanium, Locale::Ko) => "프러시안 티타늄",
        (ColorThemeId::PrussianTitanium, Locale::Ar) => "تيتانيوم أزرق بروسي",
        (ColorThemeId::PrussianTitanium, Locale::Es) => "Titanio de Prusia",
        (ColorThemeId::PrussianTitanium, Locale::Fr) => "Titane de Prusse",
        (ColorThemeId::PrussianTitanium, Locale::Ru) => "Титан и берлинская лазурь",
    }
}

#[cfg(test)]
#[expect(
    dead_code,
    reason = "the build script is compiled here only so its helpers are unit-tested; its `main` is unused"
)]
#[path = "../build.rs"]
mod build_script;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_english_key_exists_in_every_locale() {
        let english = &catalogs()[locale_idx(Locale::EnUs)];
        assert!(english.len() >= 1600, "message count: {}", english.len());
        for locale in SUPPORTED_LOCALES {
            for key in english.keys() {
                let value =
                    lookup_raw(locale, key).unwrap_or_else(|| panic!("{locale} missing {key}"));
                assert!(!value.is_empty(), "{locale} {key} is empty");
            }
            let foreign = &catalogs()[locale_idx(locale)];
            assert_eq!(foreign.len(), english.len(), "{locale} key count");
        }
    }

    #[test]
    fn three_way_cross_platform_labels_and_four_themes_are_distinct_and_non_empty() {
        for locale in SUPPORTED_LOCALES {
            let mac = reveal_in_file_manager_label(locale, SupportedPlatform::Darwin);
            let win = reveal_in_file_manager_label(locale, SupportedPlatform::Win32);
            let lin = reveal_in_file_manager_label(locale, SupportedPlatform::Linux);
            assert!(!mac.is_empty() && !win.is_empty() && !lin.is_empty());
            assert_ne!(mac, lin, "{locale}");
            assert_ne!(win, lin, "{locale}");
            assert!(!open_directory_label(locale).is_empty());

            for platform in [
                SupportedPlatform::Darwin,
                SupportedPlatform::Win32,
                SupportedPlatform::Linux,
            ] {
                assert!(!secret_store_label(locale, platform).is_empty());
            }
            for theme in ColorThemeId::ALL {
                assert!(!color_theme_label(locale, theme).is_empty());
            }
        }
        assert_eq!(
            reveal_in_file_manager_label(Locale::ZhHans, SupportedPlatform::Darwin),
            "在访达中显示"
        );
        assert_eq!(
            reveal_in_file_manager_label(Locale::ZhHans, SupportedPlatform::Win32),
            "在文件资源管理器中显示"
        );
        assert_eq!(
            reveal_in_file_manager_label(Locale::ZhHans, SupportedPlatform::Linux),
            "在文件管理器中显示"
        );
    }

    #[test]
    fn locale_names_rtl_and_menu_columns() {
        assert_eq!(LOCALE_DISPLAY_NAMES.len(), 10);
        assert!(is_rtl_locale(Locale::Ar));
        for locale in SUPPORTED_LOCALES {
            if locale != Locale::Ar {
                assert!(!is_rtl_locale(locale));
            }
            let copy = menu_copy(locale);
            assert_eq!(copy.app_name, "Reelvox");
            assert_eq!(t(locale, "shell.appName"), "Reelvox");
            assert_eq!(t(locale, "shell.appTitle"), "Reelvox");
            assert!(!copy.about.is_empty());
            assert!(!copy.settings.is_empty());
            assert!(!copy.audio.is_empty());
            assert!(!copy.dsp_window.is_empty());
            assert!(!copy.enable_dsp.is_empty());
            for column in rv_core::ALL_COLUMN_IDS {
                let label = column_label(locale, column);
                assert!(!label.is_empty(), "{locale} {column}");
                assert_eq!(label, copy.column_labels.get(column));
            }
        }
    }

    #[test]
    fn substitute_keeps_an_unclosed_brace_once() {
        assert_eq!(substitute("foo {bar", &[("bar", "baz")]), "foo {bar");
        assert_eq!(
            substitute("{count} items {unclosed", &[("count", "3")]),
            "3 items {unclosed"
        );
    }
}
