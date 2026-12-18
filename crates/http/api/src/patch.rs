//! [`Patch`] and [`PatchOption`], one field of a request that changes part of a
//! resource.

use serde::de::{self, Deserialize, DeserializeOwned, Deserializer};
use serde_json::Value;
use uima_core::{Update, UpdateOption};
use utoipa::__dev::ComposeSchema;
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::{ObjectBuilder, OneOfBuilder, Schema, Type};
use utoipa::{PartialSchema, ToSchema};

/// A request's field that always has a value.
///
/// Left out it keeps the value, and given it sets a new one. A `null` is refused.
///
/// The field needs `#[serde(default)]`, on the field and not on the struct; without
/// it a request leaving the field out is refused. It converts into an [`Update`].
///
/// In the schema the field isn't required and is a reference to a component of
/// `T`'s schema; `#[schema(inline)]` writes `T`'s schema in place.
///
/// ```
/// use serde::Deserialize;
/// use uima_core::{Update, UpdateOption};
/// use uima_http_api::{Patch, PatchOption};
/// use utoipa::{PartialSchema, ToSchema};
///
/// #[derive(Deserialize, ToSchema)]
/// struct UpdateGroupRequest {
///     #[serde(default)]
///     member_limit: Patch<u32>,
///     #[serde(default)]
///     #[schema(inline)]
///     description: PatchOption<String>,
/// }
///
/// let request: UpdateGroupRequest = serde_json::from_str(r#"{"description": null}"#)?;
/// assert_eq!(Update::from(request.member_limit), Update::Keep);
/// assert_eq!(request.description.map(|text| text.len()), UpdateOption::Remove);
///
/// assert!(serde_json::from_str::<UpdateGroupRequest>(r#"{"member_limit": null}"#).is_err());
/// # Ok::<_, serde_json::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Patch<T> {
    #[default]
    Keep,
    Set(T),
}

/// A request's field that may be empty.
///
/// Left out it keeps the value, `null` removes it, and given it sets a new one.
///
/// The field needs `#[serde(default)]` and appears in the schema as a [`Patch`]
/// does, with `null` beside `T`'s schema. It converts into an [`UpdateOption`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PatchOption<T> {
    #[default]
    Keep,
    Remove,
    Set(T),
}

impl<T> Patch<T> {
    /// The [`Update`] of the value it sets, converted.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Update<U> {
        Update::from(self).map(f)
    }

    /// The [`Update`] of the value it sets, converted.
    ///
    /// # Errors
    ///
    /// Fails with `f`'s error when it fails on the value it sets.
    pub fn try_map<U, E>(self, f: impl FnOnce(T) -> Result<U, E>) -> Result<Update<U>, E> {
        Update::from(self).try_map(f)
    }
}

impl<T> PatchOption<T> {
    /// The [`UpdateOption`] of the value it sets, converted.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> UpdateOption<U> {
        UpdateOption::from(self).map(f)
    }

    /// The [`UpdateOption`] of the value it sets, converted.
    ///
    /// # Errors
    ///
    /// Fails with `f`'s error when it fails on the value it sets.
    pub fn try_map<U, E>(self, f: impl FnOnce(T) -> Result<U, E>) -> Result<UpdateOption<U>, E> {
        UpdateOption::from(self).try_map(f)
    }
}

impl<T> From<Patch<T>> for Update<T> {
    fn from(patch: Patch<T>) -> Self {
        match patch {
            Patch::Keep => Self::Keep,
            Patch::Set(value) => Self::Set(value),
        }
    }
}

impl<T> From<PatchOption<T>> for UpdateOption<T> {
    fn from(patch: PatchOption<T>) -> Self {
        match patch {
            PatchOption::Keep => Self::Keep,
            PatchOption::Remove => Self::Remove,
            PatchOption::Set(value) => Self::Set(value),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self::Set)
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for PatchOption<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Not `Option<T>`, which serde reads a field left out without `#[serde(default)]` as
        // `None` of, the same as a `null`. Reading a `Value` fails on that field instead.
        match Value::deserialize(deserializer)? {
            Value::Null => Ok(Self::Remove),
            value => T::deserialize(value)
                .map(Self::Set)
                .map_err(de::Error::custom),
        }
    }
}

impl<T: ComposeSchema> ComposeSchema for Patch<T> {
    fn compose(schemas: Vec<RefOr<Schema>>) -> RefOr<Schema> {
        first_or_compose::<T>(schemas)
    }
}

impl<T: ToSchema> ToSchema for Patch<T>
where
    Self: PartialSchema,
{
    fn schemas(schemas: &mut Vec<(String, RefOr<Schema>)>) {
        T::schemas(schemas);
    }
}

impl<T: ComposeSchema> ComposeSchema for PatchOption<T> {
    fn compose(schemas: Vec<RefOr<Schema>>) -> RefOr<Schema> {
        OneOfBuilder::new()
            .item(ObjectBuilder::new().schema_type(Type::Null))
            .item(first_or_compose::<T>(schemas))
            .into()
    }
}

impl<T: ToSchema> ToSchema for PatchOption<T>
where
    Self: PartialSchema,
{
    fn schemas(schemas: &mut Vec<(String, RefOr<Schema>)>) {
        T::schemas(schemas);
    }
}

/// `T`'s schema, which a derive hands over as the first of `schemas` when it has
/// one.
fn first_or_compose<T: ComposeSchema>(schemas: Vec<RefOr<Schema>>) -> RefOr<Schema> {
    match schemas.into_iter().next() {
        Some(schema) => schema,
        None => T::compose(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use uima_testing::{assert, check};

    #[derive(Debug, PartialEq, Deserialize, ToSchema)]
    #[serde(rename_all = "snake_case")]
    enum Visibility {
        Public,
        Private,
    }

    #[derive(Debug, PartialEq, Deserialize, ToSchema)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Shape {
        Circle { radius: u8 },
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Meters(u32);

    #[derive(Debug, PartialEq, Deserialize, ToSchema)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[derive(Debug, PartialEq, Default, Deserialize, ToSchema)]
    struct Request {
        #[serde(default)]
        id: Patch<String>,
        #[serde(default)]
        #[schema(inline)]
        limit: Patch<u8>,
        #[serde(default)]
        name: PatchOption<String>,
        #[serde(default)]
        #[schema(inline)]
        point: PatchOption<Point>,
    }

    fn read<T: for<'de> Deserialize<'de>>(value: &str) -> serde_json::Result<PatchOption<T>> {
        serde_json::from_str(value)
    }

    #[test]
    fn a_field_left_out_is_keep() {
        check!(serde_json::from_str::<Request>("{}").ok() == Some(Request::default()));
        check!(Request::default().id == Patch::Keep);
        check!(Request::default().name == PatchOption::Keep);
    }

    #[test]
    fn a_value_is_set() {
        let body = r#"{"id": "a", "limit": 3, "name": "n", "point": {"x": 1, "y": 2}}"#;
        let request: Request = serde_json::from_str(body).unwrap();

        check!(request.id == Patch::Set("a".to_owned()));
        check!(request.limit == Patch::Set(3));
        check!(request.name == PatchOption::Set("n".to_owned()));
        check!(request.point == PatchOption::Set(Point { x: 1, y: 2 }));
    }

    #[test]
    fn a_null_removes_a_patch_option_and_is_refused_by_a_patch() {
        let request: Request = serde_json::from_str(r#"{"name": null, "point": null}"#).unwrap();
        check!(request.name == PatchOption::Remove);
        check!(request.point == PatchOption::Remove);

        for body in [r#"{"id": null}"#, r#"{"limit": null}"#] {
            let error = serde_json::from_str::<Request>(body).unwrap_err();
            check!(error.to_string().contains("invalid type: null"));
        }
    }

    #[test]
    fn a_patch_option_reads_every_kind_of_value() {
        check!(read::<u8>("7").ok() == Some(PatchOption::Set(7)));
        check!(read::<i16>("-3").ok() == Some(PatchOption::Set(-3)));
        check!(read::<f32>("1.5").ok() == Some(PatchOption::Set(1.5)));
        check!(read::<f32>("2").ok() == Some(PatchOption::Set(2.0)));
        check!(read::<bool>("true").ok() == Some(PatchOption::Set(true)));
        check!(read::<char>(r#""c""#).ok() == Some(PatchOption::Set('c')));
        check!(read::<String>(r#""a\"b""#).ok() == Some(PatchOption::Set(r#"a"b"#.to_owned())));
        check!(read::<Vec<u8>>("[1, 2]").ok() == Some(PatchOption::Set(vec![1, 2])));
        check!(read::<Meters>("3").ok() == Some(PatchOption::Set(Meters(3))));
        check!(
            read::<(u8, String)>(r#"[1, "a"]"#).ok() == Some(PatchOption::Set((1, "a".to_owned())))
        );
        check!(
            read::<Visibility>(r#""private""#).ok() == Some(PatchOption::Set(Visibility::Private))
        );
        check!(
            read::<Shape>(r#"{"kind": "circle", "radius": 2}"#).ok()
                == Some(PatchOption::Set(Shape::Circle { radius: 2 }))
        );
        check!(read::<Value>(r#"{"a": [1]}"#).ok() == Some(PatchOption::Set(json!({"a": [1]}))));
    }

    #[test]
    fn they_read_a_value_already_parsed() {
        let request: Request = serde_json::from_value(json!({"name": null, "limit": 3})).unwrap();

        check!(request.name == PatchOption::Remove);
        check!(request.limit == Patch::Set(3));
    }

    #[test]
    fn a_value_t_refuses_is_refused_with_ts_error() {
        for (error, message) in [
            (
                read::<u8>("300").unwrap_err(),
                "invalid value: integer `300`, expected u8",
            ),
            (
                read::<u8>("-1").unwrap_err(),
                "invalid value: integer `-1`, expected u8",
            ),
            (
                read::<String>("5").unwrap_err(),
                "invalid type: integer `5`, expected a string",
            ),
            (
                read::<Point>(r#"{"x": 1}"#).unwrap_err(),
                "missing field `y`",
            ),
            (
                read::<Visibility>(r#""hidden""#).unwrap_err(),
                "unknown variant `hidden`",
            ),
        ] {
            check!(error.to_string().contains(message));
        }
    }

    #[test]
    fn a_field_left_out_without_a_default_is_refused() {
        #[derive(Debug, Deserialize)]
        struct NoDefault {
            #[expect(dead_code, reason = "only read by serde")]
            name: PatchOption<String>,
        }
        #[derive(Debug, Deserialize)]
        struct NoDefaultPatch {
            #[expect(dead_code, reason = "only read by serde")]
            id: Patch<String>,
        }

        let error = serde_json::from_str::<NoDefault>("{}").unwrap_err();
        check!(error.to_string().contains("missing field `name`"));
        let error = serde_json::from_str::<NoDefaultPatch>("{}").unwrap_err();
        check!(error.to_string().contains("missing field `id`"));
    }

    #[test]
    fn they_convert_into_updates() {
        check!(Update::from(Patch::<u8>::Keep) == Update::Keep);
        check!(Update::from(Patch::Set(1)) == Update::Set(1));
        check!(UpdateOption::from(PatchOption::<u8>::Keep) == UpdateOption::Keep);
        check!(UpdateOption::from(PatchOption::<u8>::Remove) == UpdateOption::Remove);
        check!(UpdateOption::from(PatchOption::Set(1)) == UpdateOption::Set(1));

        check!(Patch::<u8>::Keep.map(|n| n * 2) == Update::Keep);
        check!(Patch::Set(1).map(|n| n * 2) == Update::Set(2));
        check!(PatchOption::<u8>::Remove.map(|n| n * 2) == UpdateOption::Remove);
        check!(PatchOption::Set(1).map(|n| n * 2) == UpdateOption::Set(2));

        let half = |n: u8| {
            if n.is_multiple_of(2) {
                Ok(n / 2)
            } else {
                Err("odd")
            }
        };
        check!(Patch::Keep.try_map(half) == Ok(Update::Keep));
        check!(Patch::Set(4).try_map(half) == Ok(Update::Set(2)));
        check!(Patch::Set(3).try_map(half) == Err("odd"));
        check!(PatchOption::Keep.try_map(half) == Ok(UpdateOption::Keep));
        check!(PatchOption::Remove.try_map(half) == Ok(UpdateOption::Remove));
        check!(PatchOption::Set(4).try_map(half) == Ok(UpdateOption::Set(2)));
        check!(PatchOption::Set(3).try_map(half) == Err("odd"));
    }

    #[test]
    fn the_schema_has_no_field_required_and_null_only_for_a_patch_option() {
        let schema = serde_json::to_value(Request::schema()).unwrap();

        check!(schema.get("required") == None);
        check!(
            schema["properties"]
                == json!({
                    "id": {"$ref": "#/components/schemas/Patch_String"},
                    "limit": {"type": "integer", "format": "int32", "minimum": 0},
                    "name": {"$ref": "#/components/schemas/PatchOption_String"},
                    "point": {"oneOf": [{"type": "null"}, Point::schema()]},
                })
        );
    }

    #[test]
    fn a_field_not_inline_is_a_component_of_ts_schema() {
        let mut schemas = Vec::new();
        Request::schemas(&mut schemas);
        let component = |name: &str| {
            let found = schemas.iter().find(|(component, _)| component == name);
            assert!(let Some((_, schema)) = found);
            serde_json::to_value(schema).unwrap()
        };

        check!(component("Patch_String") == json!({"type": "string"}));
        check!(
            component("PatchOption_String")
                == json!({"oneOf": [{"type": "null"}, {"type": "string"}]})
        );
    }
}
