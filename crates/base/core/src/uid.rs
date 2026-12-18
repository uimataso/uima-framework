//! [`uid!`](crate::uid!), a newtype for an entity's uid.

use std::fmt;

/// Defines a newtype over [`Uuid`](crate::Uuid) for one entity's uid, such as a
/// user's or a post's.
///
/// ```
/// uima_core::uid!(
///     /// A post.
///     pub PostUid
/// );
///
/// let post = PostUid::generate();
/// let parsed: PostUid = post.to_string().parse()?;
/// assert_eq!(parsed, post);
/// # Ok::<_, Box<dyn std::error::Error>>(())
/// ```
///
/// The type is `Copy`, ordered, and hashable. It has:
///
/// - `generate`, a new UUID v7, ordered by when it was generated.
/// - `from_uuid`, usable in a `const`, and `as_uuid`.
/// - `From<Uuid>` and `From<Name> for Uuid`.
/// - `FromStr`, `TryFrom<String>`, `TryFrom<&str>`, and `From<Name> for String`.
/// - `Display` as the hyphenated uuid.
///
/// It has no `Default`, since a uid is generated or read back. Its errors are
/// [`Invalid<Name>`](crate::Invalid), whose kind is a [`UidErrorKind`].
///
/// # Distinct types
///
/// Two uid types don't mix, even though both wrap a `Uuid`:
///
/// ```compile_fail
/// uima_core::uid!(UserUid);
/// uima_core::uid!(PostUid);
///
/// fn author(_: UserUid) {}
/// author(PostUid::generate()); // error: expected `UserUid`, found `PostUid`
/// ```
#[macro_export]
macro_rules! uid {
    ($(#[$meta:meta])* $vis:vis $name:ident $(,)?) => {
        $(#[$meta])*
        #[derive(
            ::core::fmt::Debug,
            ::core::clone::Clone,
            ::core::marker::Copy,
            ::core::cmp::PartialEq,
            ::core::cmp::Eq,
            ::core::cmp::PartialOrd,
            ::core::cmp::Ord,
            ::core::hash::Hash,
        )]
        $vis struct $name($crate::__private::Uuid);

        impl $name {
            /// A new uid, ordered by when it was generated (UUID v7).
            ///
            /// # Panics
            ///
            /// When the OS can't give random bytes, or the system clock is before 1970.
            pub fn generate() -> Self {
                Self($crate::__private::Uuid::now_v7())
            }

            /// The uid `uuid`, usable in a `const`.
            pub const fn from_uuid(uuid: $crate::__private::Uuid) -> Self {
                Self(uuid)
            }

            /// The uuid itself.
            pub const fn as_uuid(self) -> $crate::__private::Uuid {
                self.0
            }
        }

        impl ::core::convert::From<$crate::__private::Uuid> for $name {
            fn from(uuid: $crate::__private::Uuid) -> Self {
                Self(uuid)
            }
        }

        impl ::core::convert::From<$name> for $crate::__private::Uuid {
            fn from(uid: $name) -> Self {
                uid.0
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                ::core::fmt::Display::fmt(&self.0, f)
            }
        }

        impl ::core::convert::TryFrom<&::core::primitive::str> for $name {
            type Error = $crate::Invalid<Self>;

            fn try_from(text: &::core::primitive::str) -> ::core::result::Result<Self, Self::Error> {
                <Self as ::core::str::FromStr>::from_str(text)
            }
        }

        impl ::core::convert::TryFrom<::std::string::String> for $name {
            type Error = $crate::Invalid<Self>;

            fn try_from(text: ::std::string::String) -> ::core::result::Result<Self, Self::Error> {
                <Self as ::core::str::FromStr>::from_str(&text)
            }
        }

        impl ::core::convert::From<$name> for ::std::string::String {
            fn from(uid: $name) -> Self {
                ::std::string::ToString::to_string(&uid.0)
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::Invalid<Self>;

            fn from_str(text: &::core::primitive::str) -> ::core::result::Result<Self, Self::Err> {
                match <$crate::__private::Uuid as ::core::str::FromStr>::from_str(text) {
                    ::core::result::Result::Ok(uuid) => ::core::result::Result::Ok(Self(uuid)),
                    ::core::result::Result::Err(_) => ::core::result::Result::Err(
                        $crate::Invalid::new($crate::UidErrorKind::NotAUuid),
                    ),
                }
            }
        }

        impl $crate::Newtype for $name {
            const NAME: &'static ::core::primitive::str = ::core::stringify!($name);
            type Kind = $crate::UidErrorKind;
        }
    };
}

/// What is wrong with a uid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UidErrorKind {
    /// The text isn't a uuid.
    NotAUuid,
}

impl fmt::Display for UidErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAUuid => f.write_str("isn't a valid uuid"),
        }
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::check;
    use uuid::Uuid;

    use super::*;

    crate::uid!(TestUid);

    #[test]
    fn round_trips_through_uuid() {
        let raw = Uuid::from_u128(7);
        let uid = TestUid::from(raw);
        check!(uid.as_uuid() == raw);
        check!(Uuid::from(uid) == raw);
    }

    #[test]
    fn from_uuid_works_in_a_const() {
        const RAW: Uuid = Uuid::from_u128(7);
        const UID: TestUid = TestUid::from_uuid(RAW);
        check!(UID.as_uuid() == RAW);
    }

    #[test]
    fn generates_distinct_v7_uids_in_order() {
        let first = TestUid::generate();
        let second = TestUid::generate();
        check!(first.as_uuid().get_version_num() == 7);
        check!(first < second);
    }

    #[test]
    fn displays_and_parses_as_the_hyphenated_uuid() {
        let raw = Uuid::from_u128(7);
        let text = "00000000-0000-0000-0000-000000000007";
        check!(TestUid::from(raw).to_string() == text);
        check!(text.parse::<TestUid>().ok() == Some(TestUid::from(raw)));
    }

    #[test]
    fn accepts_a_v4_uuid() {
        let text = "67e55044-10b1-426f-9247-bb680e5fe0c8";
        let raw: Uuid = text.parse().unwrap();
        check!(raw.get_version_num() == 4);
        let uid = TestUid::from(raw);
        check!(uid.as_uuid() == raw);
        check!(text.parse::<TestUid>().ok() == Some(uid));
        check!(uid.to_string() == text);
    }

    #[test]
    fn converts_from_and_into_strings() {
        let text = "00000000-0000-0000-0000-000000000007";
        let uid = TestUid::from(Uuid::from_u128(7));
        check!(TestUid::try_from(text).ok() == Some(uid));
        check!(TestUid::try_from(String::from(text)).ok() == Some(uid));
        check!(String::from(uid) == text);
    }

    #[test]
    fn rejects_text_that_is_not_a_uuid() {
        let error = "not a uuid".parse::<TestUid>().unwrap_err();
        check!(error.into_kind() == UidErrorKind::NotAUuid);
        check!(
            "not a uuid".parse::<TestUid>().unwrap_err().to_string()
                == "TestUid isn't a valid uuid"
        );
    }
}

/// Compiles only if the macro uses none of the caller's names.
#[cfg(test)]
#[expect(
    dead_code,
    unused_macros,
    non_camel_case_types,
    reason = "only here to shadow names"
)]
mod shadowed {
    struct String;
    struct str;
    trait ToString {}
    struct Uuid;
    struct Invalid;
    struct UidErrorKind;
    trait Newtype {}
    type Result<T> = core::result::Result<T, ()>;
    mod uuid {}
    macro_rules! write {
        ($($t:tt)*) => {
            compile_error!("the macros must not use the caller's write!")
        };
    }

    crate::uid!(pub(crate) ShadowUid);
}
