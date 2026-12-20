#![forbid(unsafe_code)]
//! Headless CDK primitives, archival design tokens, theme, elevation, motion, and icons for Reelvox.

macro_rules! impl_debug_non_exhaustive {
    ($($tt:tt)*) => { rv_core::impl_debug_non_exhaustive!($($tt)*); };
}

/// Generates standard fluent `pub fn foo(mut self, ...) -> Self` builder setters inside an `impl`.
#[macro_export]
macro_rules! builder_setters {
    () => {};
    ($(#[$meta:meta])* $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: $ty) -> Self {
            self.$name = value;
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* into $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: impl Into<$ty>) -> Self {
            self.$name = value.into();
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: $ty) -> Self {
            self.$name = Some(value);
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_into $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: impl Into<$ty>) -> Self {
            self.$name = Some(value.into());
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_el $name:ident ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: impl gpui_kit::IntoElement) -> Self {
            self.$name = Some(value.into_any_element());
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_rc $name:ident : ($($arg:ty),*) $(-> $ret:ty)? ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, handler: impl Fn($($arg),*) $(-> $ret)? + 'static) -> Self {
            self.$name = Some(std::rc::Rc::new(handler));
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_as $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: $ty) -> Self {
            self.$field = Some(value);
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_into_as $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: impl Into<$ty>) -> Self {
            self.$field = Some(value.into());
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_ref_clone $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: &$ty) -> Self {
            self.$field = Some(value.clone());
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* push_into $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: impl Into<$ty>) -> Self {
            self.$field.push(value.into());
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* into_vec $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, values: impl IntoIterator<Item = impl Into<$ty>>) -> Self {
            self.$name.extend(values.into_iter().map(Into::into));
            self
        }
        $crate::builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* flag $name:ident ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self) -> Self {
            self.$name = true;
            self
        }
        $crate::builder_setters!($($rest)*);
    };
}

/// Forwards fluent builder methods onto `self.$field`.
#[macro_export]
macro_rules! delegate_inner {
    ($field:ident;) => {};
    ($field:ident; $(#[$meta:meta])* into $name:ident ( $arg:ident : $ty:ty ) ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, $arg: impl Into<$ty>) -> Self {
            self.$field = self.$field.$name($arg.into());
            self
        }
        $crate::delegate_inner!($field; $($rest)*);
    };
    ($field:ident; $(#[$meta:meta])* $name:ident ( $($arg:ident : $ty:ty),* ) ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, $($arg: $ty),*) -> Self {
            self.$field = self.$field.$name($($arg),*);
            self
        }
        $crate::delegate_inner!($field; $($rest)*);
    };
}

/// Implements `gpui_kit::Styled` delegating to `self.style`.
#[macro_export]
macro_rules! impl_styled {
    ($ty:ident) => {
        impl gpui_kit::Styled for $ty {
            fn style(&mut self) -> &mut gpui_kit::StyleRefinement {
                &mut self.style
            }
        }
    };
}

/// Implements `gpui_kit::ParentElement` delegating to `self.children`.
#[macro_export]
macro_rules! impl_parent_element {
    ($ty:ident) => {
        impl gpui_kit::ParentElement for $ty {
            fn extend(&mut self, elements: impl IntoIterator<Item = gpui_kit::AnyElement>) {
                self.children.extend(elements);
            }
        }
    };
}

pub mod assets;
pub mod cdk;
pub mod elevation;
pub mod format;
pub mod icon;
pub mod image_zoom;
pub mod interaction;
pub mod motion;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod theme;

pub use icon::{Icon, IconName, IconNameExt, IconNamed, IconSize};
pub use theme::{MonoTheme, ScrollbarVisibilityMode, ShellTheme, apply_theme_to_gpui, init};
