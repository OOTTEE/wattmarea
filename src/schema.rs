//! Texts of the API with a fixed list of values.

use std::borrow::Cow;

use utoipa::{
    PartialSchema, ToSchema,
    openapi::{ObjectBuilder, RefOr, Schema, Type},
};

use crate::{assistant::classify::UNKNOWN, bill::LINE_KINDS, meters::APPLIANCES};

/// Texts with a fixed list of values. Only for the description: the code handles them as text.
macro_rules! texts {
    ($($name:ident: $values:expr;)*) => { $(
        pub struct $name;

        impl PartialSchema for $name {
            fn schema() -> RefOr<Schema> {
                ObjectBuilder::new().schema_type(Type::String).enum_values(Some($values)).into()
            }
        }

        impl ToSchema for $name {
            fn name() -> Cow<'static, str> {
                stringify!($name).into()
            }
        }
    )* };
}

texts! {
    Appliance: APPLIANCES.iter().copied();
    Guess: APPLIANCES.iter().copied().chain([UNKNOWN]);
    LineKind: LINE_KINDS.iter().copied();
    RecipientKind: ["email", "telegram"];
}
