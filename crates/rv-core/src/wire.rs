use serde::{Deserialize, Deserializer, de::Error};

/// An optional wire property with a non-null value when present.
pub(crate) fn present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

pub(crate) fn literal_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    if bool::deserialize(deserializer)? {
        Ok(true)
    } else {
        Err(D::Error::custom("expected true"))
    }
}

pub(crate) fn bounded_string<'de, const MIN: usize, const MAX: usize, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    check_string_length::<MIN, MAX, D::Error>(&value)?;
    Ok(value)
}

pub(crate) fn nullable_log_detail<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = Option::<String>::deserialize(deserializer)?;
    if let Some(detail) = &value {
        check_string_length::<0, 16384, D::Error>(detail)?;
    }
    Ok(value)
}

fn check_string_length<const MIN: usize, const MAX: usize, E: Error>(value: &str) -> Result<(), E> {
    if (MIN..=MAX).contains(&value.encode_utf16().count()) {
        Ok(())
    } else {
        Err(E::custom(format!("expected {MIN}–{MAX} UTF-16 code units")))
    }
}

/// Whitespace recognized by JavaScript's String.trim and regular expression \s.
pub fn is_ecmascript_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{feff}'
}

macro_rules! define_str_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $wire:literal ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $(
                $(#[$vmeta])*
                #[serde(rename = $wire)]
                $variant,
            )*
        }

        impl $name {
            pub const ALL: [Self; [$(Self::$variant,)*].len()] = [$(Self::$variant,)*];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }
        }
    };
}
pub(crate) use define_str_enum;

macro_rules! impl_display_as_str {
    ($($ty:ident),* $(,)?) => {
        $(
            impl std::fmt::Display for $ty {
                fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str(self.as_str())
                }
            }
        )*
    };
}
pub(crate) use impl_display_as_str;

macro_rules! define_wire_enums {
    (
        $(
            $(#[$meta:meta])*
            $rename:literal pub enum $name:ident { $( $(#[$vmeta:meta])* $variant:ident ),* $(,)? }
        )*
    ) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
            #[serde(rename_all = $rename)]
            pub enum $name { $( $(#[$vmeta])* $variant ),* }
        )*
    };
}
pub(crate) use define_wire_enums;

macro_rules! __wire_struct_fields {
    ([$($smeta:meta)*] $name:ident [$($acc:tt)*]) => {
        $(#[$smeta])*
        pub struct $name { $($acc)* }
    };
    ([$($smeta:meta)*] $name:ident [$($acc:tt)*] $(#[$fmeta:meta])* @opt $field:ident : $ty:ty $(, $($rest:tt)*)?) => {
        crate::wire::__wire_struct_fields!([$($smeta)*] $name [
            $($acc)*
            $(#[$fmeta])*
            #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::wire::present")]
            pub $field: Option<$ty>,
        ] $($($rest)*)?);
    };
    ([$($smeta:meta)*] $name:ident [$($acc:tt)*] $(#[$fmeta:meta])* @null $field:ident : $ty:ty $(, $($rest:tt)*)?) => {
        crate::wire::__wire_struct_fields!([$($smeta)*] $name [
            $($acc)*
            $(#[$fmeta])*
            #[serde(deserialize_with = "Option::deserialize")]
            pub $field: Option<$ty>,
        ] $($($rest)*)?);
    };
    ([$($smeta:meta)*] $name:ident [$($acc:tt)*] $(#[$fmeta:meta])* @patch $field:ident : $ty:ty $(, $($rest:tt)*)?) => {
        crate::wire::__wire_struct_fields!([$($smeta)*] $name [
            $($acc)*
            $(#[$fmeta])*
            #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::settings::deserialize_optional_field")]
            pub $field: Option<Option<$ty>>,
        ] $($($rest)*)?);
    };
    ([$($smeta:meta)*] $name:ident [$($acc:tt)*] $(#[$fmeta:meta])* $field:ident : $ty:ty $(, $($rest:tt)*)?) => {
        crate::wire::__wire_struct_fields!([$($smeta)*] $name [
            $($acc)*
            $(#[$fmeta])*
            pub $field: $ty,
        ] $($($rest)*)?);
    };
}
pub(crate) use __wire_struct_fields;

macro_rules! wire_structs {
    () => {};
    ($(#[$meta:meta])* camel eq pub struct $name:ident { $($body:tt)* } $($rest:tt)*) => {
        crate::wire::__wire_struct_fields!([derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize) serde(rename_all = "camelCase") $($meta)*] $name [] $($body)*);
        crate::wire::wire_structs!($($rest)*);
    };
    ($(#[$meta:meta])* camel pub struct $name:ident { $($body:tt)* } $($rest:tt)*) => {
        crate::wire::__wire_struct_fields!([derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize) serde(rename_all = "camelCase") $($meta)*] $name [] $($body)*);
        crate::wire::wire_structs!($($rest)*);
    };
    ($(#[$meta:meta])* plain eq pub struct $name:ident { $($body:tt)* } $($rest:tt)*) => {
        crate::wire::__wire_struct_fields!([derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize) $($meta)*] $name [] $($body)*);
        crate::wire::wire_structs!($($rest)*);
    };
    ($(#[$meta:meta])* plain pub struct $name:ident { $($body:tt)* } $($rest:tt)*) => {
        crate::wire::__wire_struct_fields!([derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize) $($meta)*] $name [] $($body)*);
        crate::wire::wire_structs!($($rest)*);
    };
}
pub(crate) use wire_structs;
