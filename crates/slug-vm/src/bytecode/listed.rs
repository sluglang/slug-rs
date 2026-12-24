//! Enums whose variants are numbered by their place in one list.

/// Declares a fieldless enum and `ALL`, its variants in declaration order, so
/// that a variant's position, which a `.cslug` artifact may store, is written
/// down once.
macro_rules! listed_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($(#[$variant_meta:meta])* $variant:ident,)* }
    ) => {
        $(#[$meta])*
        pub enum $name {
            $($(#[$variant_meta])* $variant,)*
        }

        impl $name {
            /// Every variant, each at its own position.
            pub(crate) const ALL: &[Self] = &[$(Self::$variant,)*];
        }
    };
}

pub(super) use listed_enum;
