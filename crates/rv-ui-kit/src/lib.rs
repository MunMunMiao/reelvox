#![forbid(unsafe_code)]
//! Shared GPUI components and theme for Reelvox.

/// Generates standard fluent `pub fn foo(mut self, ...) -> Self` builder setters inside an `impl`.
macro_rules! builder_setters {
    () => {};
    ($(#[$meta:meta])* $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: $ty) -> Self {
            self.$name = value;
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* into $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: impl Into<$ty>) -> Self {
            self.$name = value.into();
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: $ty) -> Self {
            self.$name = Some(value);
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_into $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: impl Into<$ty>) -> Self {
            self.$name = Some(value.into());
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_el $name:ident ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, value: impl gpui_kit::IntoElement) -> Self {
            self.$name = Some(value.into_any_element());
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_rc $name:ident : ($($arg:ty),*) $(-> $ret:ty)? ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, handler: impl Fn($($arg),*) $(-> $ret)? + 'static) -> Self {
            self.$name = Some(std::rc::Rc::new(handler));
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_as $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: $ty) -> Self {
            self.$field = Some(value);
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_into_as $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: impl Into<$ty>) -> Self {
            self.$field = Some(value.into());
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* opt_ref_clone $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: &$ty) -> Self {
            self.$field = Some(value.clone());
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* push_into $method:ident -> $field:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $method(mut self, value: impl Into<$ty>) -> Self {
            self.$field.push(value.into());
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* into_vec $name:ident : $ty:ty ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, values: impl IntoIterator<Item = impl Into<$ty>>) -> Self {
            self.$name.extend(values.into_iter().map(Into::into));
            self
        }
        builder_setters!($($rest)*);
    };
    ($(#[$meta:meta])* flag $name:ident ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self) -> Self {
            self.$name = true;
            self
        }
        builder_setters!($($rest)*);
    };
}

/// Forwards fluent builder methods onto `self.$field`.
macro_rules! delegate_inner {
    ($field:ident;) => {};
    ($field:ident; $(#[$meta:meta])* into $name:ident ( $arg:ident : $ty:ty ) ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, $arg: impl Into<$ty>) -> Self {
            self.$field = self.$field.$name($arg.into());
            self
        }
        delegate_inner!($field; $($rest)*);
    };
    ($field:ident; $(#[$meta:meta])* $name:ident ( $($arg:ident : $ty:ty),* ) ; $($rest:tt)*) => {
        $(#[$meta])*
        pub fn $name(mut self, $($arg: $ty),*) -> Self {
            self.$field = self.$field.$name($($arg),*);
            self
        }
        delegate_inner!($field; $($rest)*);
    };
}

/// Implements non-exhaustive `Debug` printing selected fields.
macro_rules! impl_debug_non_exhaustive {
    ($ty:ident $(, $field:ident)* $(,)?) => {
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($ty))
                    $(.field(stringify!($field), &self.$field))*
                    .finish_non_exhaustive()
            }
        }
    };
}

/// Implements `gpui_kit::Styled` delegating to `self.style`.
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
pub mod components;
pub mod elevation;
pub mod format;
pub mod image_zoom;
pub mod motion;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod theme;
