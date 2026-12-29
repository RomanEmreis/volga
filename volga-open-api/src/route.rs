//! Types and utils for OpenAPI route config.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use mime::{
    APPLICATION_JSON, APPLICATION_OCTET_STREAM, APPLICATION_WWW_FORM_URLENCODED,
    MULTIPART_FORM_DATA, TEXT_EVENT_STREAM, TEXT_PLAIN_UTF_8,
};

use super::{
    op::OpenApiOperation,
    param::OpenApiParameter,
    schema::{FieldConstraint, OpenApiSchema, Probed, ReadAsMap, probe},
};

/// Converts a value into an HTTP status code.
pub trait IntoStatusCode {
    /// Converts `self` into a `u16` HTTP status code.
    fn into_status_code(self) -> u16;
}

impl IntoStatusCode for u16 {
    #[inline]
    fn into_status_code(self) -> u16 {
        self
    }
}

impl IntoStatusCode for u32 {
    #[inline]
    fn into_status_code(self) -> u16 {
        self as u16
    }
}

impl IntoStatusCode for i32 {
    #[inline]
    fn into_status_code(self) -> u16 {
        self as u16
    }
}

impl IntoStatusCode for http::StatusCode {
    #[inline]
    fn into_status_code(self) -> u16 {
        self.as_u16()
    }
}

#[derive(Clone, Debug)]
enum ResponseBody {
    NoContent,
    Content {
        schema: Box<OpenApiSchema>,
        example: Option<Value>,
        content_type: String,
    },
}

/// What an extractor describes, and therefore what its constraints apply to
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConstraintTarget {
    /// The request body
    RequestBody,
    /// The query parameters this extractor added, which are the ones from
    /// `described_before` onward
    QueryParameter {
        /// How many parameters the operation already described
        described_before: usize,
    },
    /// The path parameters this extractor added; see [`ConstraintTarget::QueryParameter`]
    PathParameter {
        /// How many parameters the operation already described
        described_before: usize,
    },
}

/// A handler input an operation does not describe in full.
///
/// The shape of an input is inferred by driving the type's `Deserialize` impl and recording
/// what it asks for, and some types do not ask for what they take:
///
/// - A struct with a `#[serde(flatten)]` field asks to be read as a map - so that the keys it
///   does not name can be collected for the flattened member - and a map does not say which
///   keys it takes. None of the struct's fields can be inferred, the ones declared beside the
///   flattened member included. Such a request body is described as an object without
///   properties - or as any value, when the struct sits somewhere inside it - and such query
///   parameters are not described at all. See [`UndescribedInput::read_as_map`].
/// - An enum with `#[serde(tag = "..")]` or `#[serde(untagged)]` asks for any value, and picks
///   the variant by what it gets. It is described as any value, and so is a tuple; the fields
///   beside it are described as usual. See [`UndescribedInput::any_values`].
///
/// Describing the input by hand, with [`OpenApiRouteConfig::with_request_schema`] or
/// [`OpenApiRouteConfig::with_query_schema`], takes it off
/// [`OpenApiRouteConfig::undescribed_inputs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndescribedInput {
    kind: InputKind,
    type_name: &'static str,
    reason: Undescribed,
}

/// Why an input is not described in full
#[derive(Clone, Debug, PartialEq, Eq)]
enum Undescribed {
    ReadAsMap(ReadAsMap),
    AnyValues(Vec<String>),
}

impl UndescribedInput {
    fn new<T>(kind: InputKind, reason: Undescribed) -> Self {
        Self {
            kind,
            type_name: std::any::type_name::<T>(),
            reason,
        }
    }

    /// Returns what the input is read into
    pub fn kind(&self) -> InputKind {
        self.kind
    }

    /// Returns the type the extractor reads, as [`std::any::type_name`] spells it
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }

    /// Returns what serde expects of the struct it reads as a map, when that struct sits
    /// inside the type rather than being the type itself: `struct Name`, for a derived one
    pub fn read_as_map(&self) -> Option<&str> {
        match &self.reason {
            Undescribed::ReadAsMap(found) if !found.at_root => Some(&found.expecting),
            _ => None,
        }
    }

    /// Returns the places inside the type that are described as any value, for an input not
    /// described in full because of them: `Order.payment` for a field of a struct,
    /// `Payment::Card` for a variant of an enum. The list is empty when it is the type itself.
    pub fn any_values(&self) -> Option<&[String]> {
        match &self.reason {
            Undescribed::AnyValues(places) => Some(places),
            Undescribed::ReadAsMap(_) => None,
        }
    }
}

/// What a handler input is read into
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputKind {
    /// The request body
    RequestBody,
    /// The query parameters
    QueryParameters,
}

/// Per-route OpenAPI metadata.
#[derive(Clone, Debug, Default)]
pub struct OpenApiRouteConfig {
    tags: Vec<String>,
    docs: Option<Vec<String>>,
    summary: Option<String>,
    description: Option<String>,
    operation_id: Option<String>,
    request_schema: Option<OpenApiSchema>,
    request_example: Option<Value>,
    request_content_type: Option<String>,
    responses: BTreeMap<u16, ResponseBody>,
    extra_parameters: Vec<OpenApiParameter>,
    undescribed: Vec<UndescribedInput>,
}

impl OpenApiRouteConfig {
    /// Returns the handler inputs this operation does not describe in full, because what they
    /// take cannot be inferred - see [`UndescribedInput`].
    pub fn undescribed_inputs(&self) -> &[UndescribedInput] {
        &self.undescribed
    }

    /// Returns how many parameters this operation already describes.
    ///
    /// Taken before an extractor is described and handed back through [`ConstraintTarget`],
    /// so its constraints reach its own parameters and no others.
    pub fn described_parameters(&self) -> usize {
        self.extra_parameters.len()
    }

    /// Returns a list of docs that this route is assigned to
    pub(crate) fn docs(&self) -> Option<&[String]> {
        self.docs.as_deref()
    }

    /// Adds a tag to the operation.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiRouteConfig;
    ///
    /// let route = OpenApiRouteConfig::default().with_tag("orders");
    /// ```
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Adds multiple tags to the operation.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiRouteConfig;
    ///
    /// let route = OpenApiRouteConfig::default().with_tags(["orders", "admin"]);
    /// ```
    pub fn with_tags<I, T>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Binds the operation with a document
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiRouteConfig;
    ///
    /// let route = OpenApiRouteConfig::default().with_doc("admin");
    /// ```
    pub fn with_doc(mut self, doc: impl Into<String>) -> Self {
        self.docs.get_or_insert_with(Vec::new).push(doc.into());
        self
    }

    /// Binds the operation with documents
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiRouteConfig;
    ///
    /// let route = OpenApiRouteConfig::default().with_docs(["public", "admin"]);
    /// ```
    pub fn with_docs<I, S>(mut self, docs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.docs
            .get_or_insert_with(Vec::new)
            .extend(docs.into_iter().map(Into::into));
        self
    }

    /// Sets the operation summary.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiRouteConfig;
    ///
    /// let route = OpenApiRouteConfig::default().with_summary("Lists the orders of the current user");
    /// ```
    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Sets the operation description.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiRouteConfig;
    ///
    /// let route = OpenApiRouteConfig::default()
    ///     .with_description("Orders are listed newest first, 50 to a page.");
    /// ```
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets the operation id.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiRouteConfig;
    ///
    /// let route = OpenApiRouteConfig::default().with_operation_id("listOrders");
    /// ```
    pub fn with_operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.operation_id = Some(operation_id.into());
        self
    }

    /// Sets the request body schema for this operation.
    ///
    /// This is how a body whose fields cannot be inferred is described - see
    /// [`UndescribedInput`].
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiRouteConfig, OpenApiSchema};
    ///
    /// let route = OpenApiRouteConfig::default().with_request_schema(
    ///     OpenApiSchema::object()
    ///         .with_property("item", OpenApiSchema::string())
    ///         .with_property("quantity", OpenApiSchema::integer())
    ///         .with_required(["item"]),
    /// );
    /// ```
    pub fn with_request_schema(mut self, schema: OpenApiSchema) -> Self {
        self.request_schema = Some(schema);
        self.undescribed
            .retain(|input| input.kind != InputKind::RequestBody);
        self
    }

    /// Describes the query parameters by hand: one for each property of `schema`, required
    /// when its `required` list names it - the way a `Query<T>` extractor describes the
    /// fields of `T`.
    ///
    /// This is how a query whose fields cannot be inferred is described - see
    /// [`UndescribedInput`]. A parameter this operation already describes under the same
    /// name is replaced.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiRouteConfig, OpenApiSchema};
    ///
    /// let route = OpenApiRouteConfig::default().with_query_schema(
    ///     OpenApiSchema::object()
    ///         .with_property("page", OpenApiSchema::integer())
    ///         .with_property("q", OpenApiSchema::string()),
    /// );
    /// ```
    pub fn with_query_schema(mut self, schema: OpenApiSchema) -> Self {
        self.undescribed
            .retain(|input| input.kind != InputKind::QueryParameters);
        self.with_query_parameters(schema)
    }

    /// Sets the response schema for this operation.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiRouteConfig, OpenApiSchema};
    ///
    /// let route = OpenApiRouteConfig::default()
    ///     .with_response_schema(200, OpenApiSchema::array(OpenApiSchema::reference("Order")))
    ///     .with_response_schema(404, OpenApiSchema::object());
    /// ```
    pub fn with_response_schema(
        mut self,
        status: impl IntoStatusCode,
        schema: OpenApiSchema,
    ) -> Self {
        let status = status.into_status_code();
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(schema),
                example: None,
                content_type: APPLICATION_JSON.to_string(),
            },
        );
        self
    }

    /// Generates path parameters schema.
    pub fn consumes_named_path<T: DeserializeOwned>(self) -> Self {
        self.with_named_path_parameters_from_deserialize::<T>()
    }

    /// Generates query parameters schema.
    pub fn consumes_query<T: DeserializeOwned>(self) -> Self {
        self.with_query_parameters_from_deserialize::<T>()
    }

    /// Generates JSON request schema and example.
    pub fn consumes_json<T: DeserializeOwned>(self) -> Self {
        self.with_request_type_from_deserialize::<T>(APPLICATION_JSON.as_ref())
    }

    /// Generates form request schema and example.
    pub fn consumes_form<T: DeserializeOwned>(self) -> Self {
        self.with_request_type_from_deserialize::<T>(APPLICATION_WWW_FORM_URLENCODED.as_ref())
    }

    /// Generates multipart request schema.
    pub fn consumes_multipart(self) -> Self {
        self.with_multipart_request()
    }

    /// Generates stream request schema.
    pub fn consumes_stream(self) -> Self {
        self.with_stream_request()
    }

    /// Generates text/plain response schema.
    pub fn produces_text(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::string()),
                example: None,
                content_type: TEXT_PLAIN_UTF_8.to_string(),
            },
        );
        self
    }

    /// Generates a response without a schema.
    pub fn produces_no_schema(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        self.responses.insert(status, ResponseBody::NoContent);
        self
    }

    /// Generates JSON response schema and example from `T::default()`.
    pub fn produces_json<T: Serialize + Default>(self, status: impl IntoStatusCode) -> Self {
        self.produces_json_example(status, T::default())
    }

    /// Generates empty JSON response schema.
    pub fn produces_empty_json(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::object()),
                example: None,
                content_type: APPLICATION_JSON.to_string(),
            },
        );
        self
    }

    /// Generates form response schema and example from `T::default()`.
    pub fn produces_form<T: Serialize + Default>(self, status: impl IntoStatusCode) -> Self {
        self.produces_form_example(status, T::default())
    }

    /// Generates empty form response schema.
    pub fn produces_empty_form(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::object()),
                example: None,
                content_type: APPLICATION_WWW_FORM_URLENCODED.to_string(),
            },
        );
        self
    }

    /// Generates default `multipart/form-data` response schema.
    pub fn produces_multipart(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::multipart()),
                example: None,
                content_type: MULTIPART_FORM_DATA.to_string(),
            },
        );
        self
    }

    /// Generates stream response schema.
    pub fn produces_stream(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::binary()),
                example: None,
                content_type: APPLICATION_OCTET_STREAM.to_string(),
            },
        );
        self
    }

    /// Generates SSE stream response schema.
    pub fn produces_sse(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::string().with_title("SSE stream")),
                example: None,
                content_type: TEXT_EVENT_STREAM.to_string(),
            },
        );
        self
    }

    /// Generates JSON response schema and example.
    pub fn produces_json_example<T: Serialize>(
        mut self,
        status: impl IntoStatusCode,
        example: T,
    ) -> Self {
        let status = status.into_status_code();
        let example = serde_json::to_value(example).unwrap_or_else(|_| json!({}));
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::from_example(&example)),
                example: Some(example),
                content_type: APPLICATION_JSON.to_string(),
            },
        );
        self
    }

    /// Generates form response schema and example.
    pub fn produces_form_example<T: Serialize>(
        mut self,
        status: impl IntoStatusCode,
        example: T,
    ) -> Self {
        let status = status.into_status_code();
        let example = serde_json::to_value(example).unwrap_or_else(|_| json!({}));

        let encoded = match &example {
            Value::Object(map) => serde_urlencoded::to_string(map).unwrap_or_default(),
            _ => String::new(),
        };

        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::string()),
                example: Some(Value::String(encoded)),
                content_type: APPLICATION_WWW_FORM_URLENCODED.to_string(),
            },
        );
        self
    }

    /// Generates an `application/problem+json` response schema for the given status code (RFC 7807).
    ///
    /// The example is derived from the status code using its canonical reason phrase.
    #[cfg(feature = "problem-details")]
    pub fn produces_problem(mut self, status: impl IntoStatusCode) -> Self {
        let status = status.into_status_code();
        let title = http::StatusCode::from_u16(status)
            .ok()
            .and_then(|s| s.canonical_reason())
            .unwrap_or("Error");
        let example = json!({
            "type": "https://tools.ietf.org/html/rfc9110",
            "title": title,
            "status": status
        });
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::from_example(&example)),
                example: Some(example),
                content_type: "application/problem+json".to_string(),
            },
        );
        self
    }

    /// Generates an `application/problem+json` response schema and example (RFC 7807).
    ///
    /// The schema is inferred from the provided example value.
    #[cfg(feature = "problem-details")]
    pub fn produces_problem_example<T: Serialize>(
        mut self,
        status: impl IntoStatusCode,
        example: T,
    ) -> Self {
        let status = status.into_status_code();
        let example = serde_json::to_value(example).unwrap_or_else(|_| json!({}));
        self.responses.insert(
            status,
            ResponseBody::Content {
                schema: Box::new(OpenApiSchema::from_example(&example)),
                example: Some(example),
                content_type: "application/problem+json".to_string(),
            },
        );
        self
    }

    /// Generates default Multipart request schema
    fn with_multipart_request(mut self) -> Self {
        self.request_schema
            .get_or_insert_with(OpenApiSchema::multipart);
        self.request_content_type = Some(MULTIPART_FORM_DATA.to_string());
        self
    }

    /// Generates default stream request schema
    fn with_stream_request(mut self) -> Self {
        self.request_schema
            .get_or_insert_with(OpenApiSchema::binary);
        self.request_content_type = Some(APPLICATION_OCTET_STREAM.to_string());
        self
    }

    fn with_query_parameter(mut self, name: String, schema: OpenApiSchema, required: bool) -> Self {
        self.extra_parameters.push(OpenApiParameter {
            name,
            location: "query".to_string(),
            required,
            schema,
        });
        self
    }

    fn with_path_parameter(mut self, name: String, schema: OpenApiSchema) -> Self {
        self.extra_parameters.push(OpenApiParameter {
            name,
            location: "path".to_string(),
            required: true,
            schema,
        });
        self
    }

    /// Generates request schema and example from `T`.
    fn with_request_type_from_deserialize<T: DeserializeOwned>(
        mut self,
        content_type: &str,
    ) -> Self {
        match probe::<T>() {
            Probed::Shape {
                schema,
                example,
                any_values,
            } => {
                self.request_schema = Some(schema.with_title(type_display_name::<T>()));
                self.request_example = example;
                self.note_any_values::<T>(InputKind::RequestBody, any_values);
            }
            Probed::ReadAsMap(found) => {
                // What is known is that a body is sent: an object, when the struct read as a
                // map is the body itself, and anything at all when it sits inside it - a
                // `Vec` of them is an array. No example: one without the fields would be
                // an example of a request the server refuses
                let schema = if found.at_root {
                    OpenApiSchema::object()
                } else {
                    OpenApiSchema::empty()
                };
                self.request_schema = Some(schema.with_title(type_display_name::<T>()));
                self.undescribed.push(UndescribedInput::new::<T>(
                    InputKind::RequestBody,
                    Undescribed::ReadAsMap(found),
                ));
            }
            Probed::Nothing => {}
        }
        self.request_content_type = Some(content_type.to_string());
        self
    }

    /// Publishes the constraints of the extractor that declared them, on the one thing in
    /// this operation that extractor describes.
    ///
    /// The target matters: handler arguments are described one after another, so a body and
    /// a query struct sharing a field name would otherwise hand each other their bounds.
    /// A field the target does not describe is ignored.
    pub fn with_constraints(
        mut self,
        target: ConstraintTarget,
        constraints: &[FieldConstraint],
    ) -> Self {
        match target {
            ConstraintTarget::RequestBody => {
                if let Some(schema) = self.request_schema.as_mut() {
                    schema.apply_field_constraints(constraints);
                }
            }
            ConstraintTarget::QueryParameter { described_before } => {
                self.apply_to_parameters("query", described_before, constraints);
            }
            ConstraintTarget::PathParameter { described_before } => {
                self.apply_to_parameters("path", described_before, constraints);
            }
        }
        self
    }

    /// Applies the constraints to the parameters one extractor added, by name.
    ///
    /// Parameters are appended as each handler argument is described, so the ones belonging
    /// to the extractor that declared these constraints are exactly those past
    /// `described_before`. Searching further back would hand an earlier extractor a bound
    /// that is not its own - and an extractor whose schema could not be inferred adds no
    /// parameters at all, so there would be nothing else for the search to find.
    fn apply_to_parameters(
        &mut self,
        location: &str,
        described_before: usize,
        constraints: &[FieldConstraint],
    ) {
        let Some(described) = self.extra_parameters.get_mut(described_before..) else {
            return;
        };

        for parameter in described
            .iter_mut()
            .filter(|parameter| parameter.location == location)
        {
            // A field carries more than one constraint - a minimum and a maximum are two
            for constraint in constraints
                .iter()
                .filter(|constraint| constraint.field == parameter.name)
            {
                parameter.schema.apply_constraint(&constraint.constraint);
            }
        }
    }

    /// Keeps the places of an input that are described as any value, to be reported
    fn note_any_values<T>(&mut self, kind: InputKind, places: Option<Vec<String>>) {
        if let Some(places) = places {
            self.undescribed.push(UndescribedInput::new::<T>(
                kind,
                Undescribed::AnyValues(places),
            ));
        }
    }

    fn with_query_parameters_from_deserialize<T: DeserializeOwned>(mut self) -> Self {
        match probe::<T>() {
            Probed::Shape {
                mut schema,
                any_values,
                ..
            } => {
                // A query leaves a parameter out rather than send `null`
                for property in schema.properties.iter_mut().flat_map(BTreeMap::values_mut) {
                    if let Some(values) = property.enum_values.as_mut() {
                        values.retain(|value| !value.is_null());
                    }
                }
                self.note_any_values::<T>(InputKind::QueryParameters, any_values);
                self.with_query_parameters(schema)
            }
            Probed::ReadAsMap(found) => {
                self.undescribed.push(UndescribedInput::new::<T>(
                    InputKind::QueryParameters,
                    Undescribed::ReadAsMap(found),
                ));
                self
            }
            Probed::Nothing => self,
        }
    }

    /// Adds a query parameter for each property of `schema`
    fn with_query_parameters(mut self, schema: OpenApiSchema) -> Self {
        if let Some(properties) = schema.properties {
            let required = schema.required.unwrap_or_default();

            for (name, property_schema) in properties {
                let is_required = required.iter().any(|f| f == &name);
                self = self.with_query_parameter(name, property_schema, is_required);
            }
        }
        self
    }

    /// What cannot be inferred is not reported here: the route template names every path
    /// parameter whatever the extractor describes, and types them when it spells a type -
    /// `{id:integer}` - which is all a `Path<T>` gets as well
    fn with_named_path_parameters_from_deserialize<T: DeserializeOwned>(mut self) -> Self {
        if let Probed::Shape { schema, .. } = probe::<T>()
            && let Some(properties) = schema.properties
        {
            for (name, property_schema) in properties {
                self = self.with_path_parameter(name, property_schema);
            }
        }
        self
    }

    /// Merges the configuration of an enclosing scope - a route group - into this one.
    ///
    /// Whatever the route describes for itself wins, exactly as in [`merge`](Self::merge);
    /// the difference is the order of the tags, which read outermost first no matter when
    /// the group's configuration was registered.
    pub fn merge_outer(mut self, outer: &Self) -> Self {
        let own_tags = std::mem::take(&mut self.tags);
        let own_parameters = std::mem::take(&mut self.extra_parameters);

        let mut merged = self.merge(outer);

        merged.tags.extend(own_tags);
        // Same-name parameters replace one another in the order they reach the
        // operation, so the route's have to come last to win
        merged.extra_parameters.extend(own_parameters);
        merged
    }

    /// Merges configurations.
    pub fn merge(mut self, other: &Self) -> Self {
        if self.tags.is_empty() {
            self.tags = other.tags.clone();
        } else {
            self.tags.extend(other.tags.clone());
        }
        if self.summary.is_none() {
            self.summary = other.summary.clone();
        }
        if self.description.is_none() {
            self.description = other.description.clone();
        }
        if self.operation_id.is_none() {
            self.operation_id = other.operation_id.clone();
        }

        // An input taken on from `other` comes with what `other` could not describe of it:
        // its query parameters are added to these, and its body is taken where there is none -
        // example included, since an example is one of the body it was made for. A body kept
        // here keeps its own example, or its lack of one
        let inherits_body = self.request_schema.is_none();
        self.undescribed.extend(
            other
                .undescribed
                .iter()
                .filter(|input| match input.kind {
                    InputKind::RequestBody => inherits_body,
                    InputKind::QueryParameters => true,
                })
                .cloned(),
        );

        if inherits_body {
            self.request_schema = other.request_schema.clone();
            if self.request_example.is_none() {
                self.request_example = other.request_example.clone();
            }
        }

        if self.request_content_type.is_none() {
            self.request_content_type = other.request_content_type.clone();
        }

        for (status, body) in &other.responses {
            self.responses
                .entry(*status)
                .or_insert_with(|| body.clone());
        }

        if !other.extra_parameters.is_empty() {
            self.extra_parameters.extend(other.extra_parameters.clone());
        }

        match (&mut self.docs, &other.docs) {
            (None, Some(d)) => self.docs = Some(d.clone()),
            (Some(dst), Some(src)) => {
                for s in src {
                    if !dst.iter().any(|x| x == s) {
                        dst.push(s.clone());
                    }
                }
            }
            _ => {}
        }
        self
    }

    pub(super) fn apply_to_operation(
        &self,
        operation: &mut OpenApiOperation,
        schemas: &mut BTreeMap<String, OpenApiSchema>,
    ) {
        if let Some(summary) = &self.summary {
            operation.summary = Some(summary.clone());
        }
        if let Some(description) = &self.description {
            operation.description = Some(description.clone());
        }
        if let Some(operation_id) = &self.operation_id {
            operation.operation_id = Some(operation_id.clone());
        }

        if !self.tags.is_empty() {
            operation.tags = Some(self.tags.clone());
        }

        if self.request_schema.is_some() || self.request_example.is_some() {
            let mut schema = self
                .request_schema
                .clone()
                .unwrap_or_else(OpenApiSchema::object);
            let example = self.request_example.clone();
            let content_type = self
                .request_content_type
                .as_deref()
                .unwrap_or(APPLICATION_JSON.as_ref());

            schema = intern_schema_if_object_named(schema, schemas);
            operation.set_request_body(schema, example, content_type);
        }

        if !self.responses.is_empty() {
            operation.clear_all_responses();
            for (status, body) in &self.responses {
                match body {
                    ResponseBody::NoContent => {
                        operation.clear_response_body(*status);
                    }
                    ResponseBody::Content {
                        schema,
                        example,
                        content_type,
                    } => {
                        let schema = intern_schema_if_object_named((**schema).clone(), schemas);
                        operation.set_response_body(*status, schema, example.clone(), content_type);
                    }
                }
            }
        }

        if !self.extra_parameters.is_empty() {
            let params = operation.parameters.get_or_insert_with(Vec::new);

            for p in &self.extra_parameters {
                if let Some(existing) = params
                    .iter_mut()
                    .find(|x| x.name == p.name && x.location == p.location)
                {
                    *existing = p.clone();
                } else {
                    params.push(p.clone());
                }
            }
        }
    }
}

fn intern_schema_if_object_named(
    mut schema: OpenApiSchema,
    schemas: &mut BTreeMap<String, OpenApiSchema>,
) -> OpenApiSchema {
    if schema.schema_ref.is_some() {
        return schema;
    }

    let base = match schema.title.clone() {
        Some(t) if !t.is_empty() => t,
        _ => return schema,
    };

    if schema.properties.is_none() {
        return schema;
    }

    let mut name = base.clone();
    if schemas.contains_key(&name) {
        let mut i = 2;
        while schemas.contains_key(&format!("{base}_{i}")) {
            i += 1;
        }
        name = format!("{base}_{i}");
    }

    schema.title = None;

    schemas.entry(name.clone()).or_insert(schema);

    OpenApiSchema::reference(&name)
}

fn type_display_name<T>() -> String {
    std::any::type_name::<T>()
        .rsplit("::")
        .next()
        .unwrap_or("Model")
        .to_string()
}

#[cfg(test)]
#[allow(unused)]
mod tests {
    use super::{ConstraintTarget, InputKind, IntoStatusCode, OpenApiRouteConfig, ResponseBody};
    use crate::{
        op::OpenApiOperation,
        schema::{FieldConstraint, OpenApiSchema, SchemaConstraint},
    };
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[derive(Deserialize)]
    struct Payload {
        name: String,
        age: u64,
    }

    #[derive(Serialize, Default)]
    struct ResponsePayload {
        message: String,
    }

    #[derive(Deserialize)]
    struct OptionalQuery {
        required_name: String,
        optional_age: Option<()>,
    }

    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct Page {
        page: u32,
    }

    #[test]
    fn with_constraints_touches_only_the_parameter_its_extractor_added() {
        // Two extractors describing a query parameter of the same name: each is described
        // in turn, appending its own parameter, and neither may reach into the other's
        let cfg = OpenApiRouteConfig::default();

        let described_before = cfg.described_parameters();
        let cfg = cfg.consumes_query::<Page>().with_constraints(
            ConstraintTarget::QueryParameter { described_before },
            &[FieldConstraint::new(
                "page",
                SchemaConstraint::Minimum(1.into()),
            )],
        );

        let described_before = cfg.described_parameters();
        let cfg = cfg.consumes_query::<Page>().with_constraints(
            ConstraintTarget::QueryParameter { described_before },
            &[FieldConstraint::new(
                "page",
                SchemaConstraint::Minimum(100.into()),
            )],
        );

        let bounds = cfg
            .extra_parameters
            .iter()
            .map(|parameter| parameter.schema.minimum.clone())
            .collect::<Vec<_>>();

        assert_eq!(bounds, vec![Some(1.into()), Some(100.into())]);
    }

    #[test]
    fn with_constraints_of_an_extractor_that_described_nothing_reach_nobody() {
        // A struct whose schema cannot be inferred - an enum field is enough - adds no
        // parameters, so its bounds have no target and must not fall back to someone else's
        let cfg = OpenApiRouteConfig::default();
        let described_before = cfg.described_parameters();
        let cfg = cfg.consumes_query::<Page>().with_constraints(
            ConstraintTarget::QueryParameter { described_before },
            &[FieldConstraint::new(
                "page",
                SchemaConstraint::Minimum(1.into()),
            )],
        );

        let described_before = cfg.described_parameters();
        let cfg = cfg.with_constraints(
            ConstraintTarget::QueryParameter { described_before },
            &[FieldConstraint::new(
                "page",
                SchemaConstraint::Minimum(100.into()),
            )],
        );

        assert_eq!(cfg.extra_parameters.len(), 1);
        assert_eq!(cfg.extra_parameters[0].schema.minimum, Some(1.into()));
    }

    #[test]
    fn with_constraints_intersects_a_bound_declared_twice() {
        // Both rules run at runtime, so the published bound is the one that survives both
        let cfg = OpenApiRouteConfig::default()
            .consumes_query::<Page>()
            .with_constraints(
                ConstraintTarget::QueryParameter {
                    described_before: 0,
                },
                &[
                    FieldConstraint::new("page", SchemaConstraint::Minimum(10.into())),
                    FieldConstraint::new("page", SchemaConstraint::Minimum(1.into())),
                    FieldConstraint::new("page", SchemaConstraint::Maximum(50.into())),
                    FieldConstraint::new("page", SchemaConstraint::Maximum(500.into())),
                ],
            );

        let schema = &cfg.extra_parameters[0].schema;

        assert_eq!(schema.minimum, Some(10.into()));
        assert_eq!(schema.maximum, Some(50.into()));
    }

    #[test]
    fn consumes_query_keeps_parameters_of_a_typed_optional_field() {
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OptionalString {
            per_page: u32,
            sort: Option<String>,
        }

        let cfg = OpenApiRouteConfig::default().consumes_query::<OptionalString>();
        let names = cfg
            .extra_parameters
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>();

        // A typed `Option` used to make the whole probe fail, dropping every parameter
        assert_eq!(names, vec!["per_page", "sort"]);
        assert!(!cfg.extra_parameters[1].required);
    }

    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct Inner {
        name: String,
    }

    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct Flat {
        #[serde(flatten)]
        inner: Inner,
        page: u32,
    }

    fn body_schema(cfg: &OpenApiRouteConfig) -> serde_json::Value {
        let mut operation = OpenApiOperation::default();
        let mut schemas = BTreeMap::new();
        cfg.apply_to_operation(&mut operation, &mut schemas);

        let operation = serde_json::to_value(&operation).expect("operation serializes");
        operation["requestBody"]["content"]["application/json"]["schema"].clone()
    }

    #[test]
    fn consumes_json_reports_a_body_read_as_a_map() {
        let cfg = OpenApiRouteConfig::default().consumes_json::<Flat>();

        let [input] = cfg.undescribed_inputs() else {
            panic!("one undescribed input: {:?}", cfg.undescribed_inputs());
        };
        assert_eq!(input.kind(), InputKind::RequestBody);
        assert_eq!(input.type_name(), std::any::type_name::<Flat>());
        assert_eq!(input.read_as_map(), None);

        // An object is all that is known, and an example without the fields would be one
        // the server refuses
        assert_eq!(
            body_schema(&cfg),
            json!({ "type": "object", "title": "Flat" })
        );
        assert!(cfg.request_example.is_none());
    }

    #[test]
    fn consumes_json_reports_a_struct_read_as_a_map_inside_the_body() {
        let cfg = OpenApiRouteConfig::default().consumes_json::<Vec<Flat>>();

        let [input] = cfg.undescribed_inputs() else {
            panic!("one undescribed input: {:?}", cfg.undescribed_inputs());
        };
        assert_eq!(input.kind(), InputKind::RequestBody);
        assert_eq!(input.read_as_map(), Some("struct Flat"));

        // The body is an array here, so publishing the struct's object would be wrong
        assert_eq!(body_schema(&cfg)["type"], serde_json::Value::Null);
    }

    #[test]
    fn consumes_form_reports_a_body_read_as_a_map() {
        let cfg = OpenApiRouteConfig::default().consumes_form::<Flat>();

        let [input] = cfg.undescribed_inputs() else {
            panic!("one undescribed input: {:?}", cfg.undescribed_inputs());
        };
        assert_eq!(input.kind(), InputKind::RequestBody);
        assert_eq!(
            cfg.request_content_type.as_deref(),
            Some("application/x-www-form-urlencoded")
        );
    }

    #[test]
    fn consumes_json_does_not_report_a_map() {
        let cfg =
            OpenApiRouteConfig::default().consumes_json::<std::collections::HashMap<String, u32>>();

        assert!(cfg.undescribed_inputs().is_empty());
        assert!(cfg.request_schema.is_some());
    }

    #[test]
    fn consumes_query_reports_a_query_read_as_a_map() {
        let cfg = OpenApiRouteConfig::default().consumes_query::<Flat>();

        let [input] = cfg.undescribed_inputs() else {
            panic!("one undescribed input: {:?}", cfg.undescribed_inputs());
        };
        assert_eq!(input.kind(), InputKind::QueryParameters);
        assert!(cfg.extra_parameters.is_empty());
    }

    #[test]
    fn consumes_named_path_leaves_a_struct_read_as_a_map_to_the_template() {
        let cfg = OpenApiRouteConfig::default().consumes_named_path::<Flat>();

        assert!(cfg.undescribed_inputs().is_empty());
        assert!(cfg.extra_parameters.is_empty());
    }

    #[test]
    fn with_request_schema_describes_an_undescribed_body() {
        let cfg = OpenApiRouteConfig::default()
            .consumes_query::<Flat>()
            .consumes_json::<Flat>()
            .with_request_schema(
                OpenApiSchema::object()
                    .with_property("name", OpenApiSchema::string())
                    .with_property("page", OpenApiSchema::integer())
                    .with_required(["name", "page"]),
            );

        // The query is still undescribed; only the body was described by hand
        let kinds = cfg
            .undescribed_inputs()
            .iter()
            .map(|input| input.kind())
            .collect::<Vec<_>>();
        assert_eq!(kinds, vec![InputKind::QueryParameters]);
        assert_eq!(
            body_schema(&cfg)["properties"]["page"]["type"],
            json!("integer")
        );
    }

    #[test]
    fn with_query_schema_describes_an_undescribed_query() {
        let cfg = OpenApiRouteConfig::default()
            .consumes_json::<Flat>()
            .consumes_query::<Flat>()
            .with_query_schema(
                OpenApiSchema::object()
                    .with_property("name", OpenApiSchema::string())
                    .with_property("page", OpenApiSchema::integer())
                    .with_required(["page"]),
            );

        let kinds = cfg
            .undescribed_inputs()
            .iter()
            .map(|input| input.kind())
            .collect::<Vec<_>>();
        assert_eq!(kinds, vec![InputKind::RequestBody]);

        let parameters = cfg
            .extra_parameters
            .iter()
            .map(|p| (p.name.as_str(), p.location.as_str(), p.required))
            .collect::<Vec<_>>();
        assert_eq!(
            parameters,
            vec![("name", "query", false), ("page", "query", true)]
        );
    }

    #[test]
    fn with_query_schema_replaces_a_parameter_of_the_same_name() {
        let cfg = OpenApiRouteConfig::default()
            .consumes_query::<Page>()
            .with_query_schema(
                OpenApiSchema::object().with_property("page", OpenApiSchema::string()),
            );

        let mut operation = OpenApiOperation::default();
        cfg.apply_to_operation(&mut operation, &mut BTreeMap::new());

        let parameters = operation.parameters.expect("parameters");
        assert_eq!(parameters.len(), 1);
        assert_eq!(parameters[0].schema.schema_type.as_deref(), Some("string"));
        assert!(!parameters[0].required);
    }

    fn kinds(cfg: &OpenApiRouteConfig) -> Vec<InputKind> {
        cfg.undescribed_inputs()
            .iter()
            .map(|input| input.kind())
            .collect()
    }

    /// A group's inputs reach a route with what could not be described of them: its query
    /// parameters always, since they are added to the route's, and its body only where the
    /// route has none of its own to keep
    #[test]
    fn merge_outer_inherits_the_undescribed_inputs_it_inherits() {
        let group = OpenApiRouteConfig::default()
            .consumes_query::<Flat>()
            .consumes_json::<Flat>();

        let bare = OpenApiRouteConfig::default().merge_outer(&group);
        assert_eq!(
            kinds(&bare),
            [InputKind::QueryParameters, InputKind::RequestBody]
        );

        let own_body = OpenApiRouteConfig::default()
            .consumes_json::<Payload>()
            .merge_outer(&group);
        assert_eq!(kinds(&own_body), [InputKind::QueryParameters]);
        assert!(
            own_body
                .request_schema
                .as_ref()
                .and_then(|schema| schema.properties.as_ref())
                .is_some_and(|properties| properties.contains_key("name")),
            "the route keeps its own body"
        );

        // A route's own undescribed body is the one kept, and reported once
        let own_flat_body = OpenApiRouteConfig::default()
            .consumes_json::<Vec<Flat>>()
            .merge_outer(&group);
        let bodies = own_flat_body
            .undescribed_inputs()
            .iter()
            .filter(|input| input.kind() == InputKind::RequestBody)
            .map(|input| input.type_name())
            .collect::<Vec<_>>();
        assert_eq!(bodies, [std::any::type_name::<Vec<Flat>>()]);
    }

    /// An example is an example of the body it was made for, so it goes with that body: a
    /// route with a body of its own keeps its own example, or its lack of one
    #[test]
    fn merge_outer_takes_an_example_only_with_the_body_it_belongs_to() {
        let group = OpenApiRouteConfig::default().consumes_json::<Payload>();
        assert!(group.request_example.is_some());

        let flat = OpenApiRouteConfig::default()
            .consumes_json::<Flat>()
            .merge_outer(&group);
        assert!(flat.request_example.is_none());

        let by_hand = OpenApiRouteConfig::default()
            .with_request_schema(OpenApiSchema::string())
            .merge_outer(&group);
        assert!(by_hand.request_example.is_none());

        let bare = OpenApiRouteConfig::default().merge_outer(&group);
        assert_eq!(bare.request_example, group.request_example);
    }

    #[test]
    fn merge_outer_inherits_no_input_a_group_describes_by_hand() {
        let group = OpenApiRouteConfig::default()
            .consumes_query::<Flat>()
            .with_query_schema(
                OpenApiSchema::object().with_property("name", OpenApiSchema::string()),
            );

        let merged = OpenApiRouteConfig::default().merge_outer(&group);

        assert!(merged.undescribed_inputs().is_empty());
    }

    #[test]
    fn consumes_query_marks_non_optional_fields_as_required() {
        let cfg = OpenApiRouteConfig::default().consumes_query::<OptionalQuery>();

        let required_name = cfg
            .extra_parameters
            .iter()
            .find(|p| p.name == "required_name")
            .expect("required_name param");
        let optional_age = cfg
            .extra_parameters
            .iter()
            .find(|p| p.name == "optional_age")
            .expect("optional_age param");

        assert!(required_name.required);
        assert!(!optional_age.required);
    }

    #[test]
    fn infer_request_schema_from_deserialize_type() {
        let cfg = OpenApiRouteConfig::default()
            .with_request_type_from_deserialize::<Payload>("application/json");

        let schema = cfg
            .request_schema
            .expect("request schema should be inferred");
        let props = schema.properties.expect("object properties should exist");

        assert!(props.contains_key("name"));
        assert!(props.contains_key("age"));
        assert_eq!(
            cfg.request_content_type.as_deref(),
            Some("application/json")
        );
    }

    #[test]
    fn infer_query_parameters_from_deserialize_type() {
        let cfg = OpenApiRouteConfig::default().with_query_parameters_from_deserialize::<Payload>();

        assert_eq!(cfg.extra_parameters.len(), 2);
        assert!(cfg.extra_parameters.iter().any(|p| p.name == "name"));
        assert!(cfg.extra_parameters.iter().any(|p| p.name == "age"));
        assert!(cfg.extra_parameters.iter().all(|p| p.location == "query"));
    }

    #[test]
    fn merge_outer_keeps_the_route_ahead_of_the_scope_it_is_in() {
        let group = OpenApiRouteConfig::default()
            .with_tag("group")
            .with_summary("group summary")
            .with_query_parameter("id".into(), OpenApiSchema::string(), false);
        let route = OpenApiRouteConfig::default()
            .with_tag("route")
            .with_query_parameter("id".into(), OpenApiSchema::integer(), true);

        let merged = route.merge_outer(&group);

        // The scope reads outermost first, and the route's own values win: a parameter
        // replaces a same-name one applied before it, so the route's has to come last
        assert_eq!(merged.tags, vec!["group".to_string(), "route".to_string()]);
        assert_eq!(merged.summary.as_deref(), Some("group summary"));
        assert_eq!(merged.extra_parameters.len(), 2);
        assert!(merged.extra_parameters[1].required);
    }

    #[test]
    fn merge_combines_docs_and_preserves_existing_values() {
        let base = OpenApiRouteConfig::default()
            .with_tag("base")
            .with_summary("base summary")
            .with_doc("v1");
        let other = OpenApiRouteConfig::default()
            .with_tag("extra")
            .with_summary("other summary")
            .with_doc("v1")
            .with_doc("admin");

        let merged = base.merge(&other);

        assert_eq!(merged.summary.as_deref(), Some("base summary"));
        assert_eq!(merged.tags.as_slice(), ["base", "extra"]);
        assert_eq!(merged.docs.expect("docs"), vec!["v1", "admin"]);
    }

    #[test]
    fn apply_to_operation_adds_content_and_interns_named_schema() {
        let cfg = OpenApiRouteConfig::default()
            .with_request_schema(
                OpenApiSchema::object()
                    .with_title("CreateUser")
                    .with_property("name", OpenApiSchema::string()),
            )
            .with_response_schema(
                200u16,
                OpenApiSchema::object()
                    .with_title("User")
                    .with_property("id", OpenApiSchema::integer()),
            )
            .produces_json_example(
                200u16,
                ResponsePayload {
                    message: "ok".to_string(),
                },
            )
            .with_summary("create user")
            .with_operation_id("createUser");

        let mut op = OpenApiOperation::default();
        let mut schemas = BTreeMap::new();

        cfg.apply_to_operation(&mut op, &mut schemas);

        let op_json = serde_json::to_value(op).expect("serialize operation");
        assert_eq!(op_json["summary"], "create user");
        assert_eq!(op_json["operationId"], "createUser");
        assert!(
            op_json["requestBody"]["content"]
                .get("application/json")
                .is_some()
        );
        assert_eq!(
            op_json["responses"]["200"]["content"]["application/json"]["example"],
            json!({"message":"ok"})
        );

        assert!(schemas.contains_key("CreateUser"));
    }

    #[test]
    fn produces_no_schema_clears_content() {
        let cfg = OpenApiRouteConfig::default()
            .produces_json::<ResponsePayload>(200)
            .produces_no_schema(200);

        let mut op = OpenApiOperation::default();
        cfg.apply_to_operation(&mut op, &mut BTreeMap::new());

        let op_json = serde_json::to_value(op).expect("serialize operation");
        assert!(op_json["responses"]["200"].get("content").is_none());
    }

    #[test]
    fn with_tags_extends_existing_tags() {
        let cfg = OpenApiRouteConfig::default()
            .with_tag("base")
            .with_tags(["one", "two"]);

        assert_eq!(cfg.tags, vec!["base", "one", "two"]);
    }

    #[test]
    fn with_docs_initializes_and_extends_docs() {
        let cfg = OpenApiRouteConfig::default()
            .with_docs(["v1", "admin"])
            .with_doc("internal");

        assert_eq!(cfg.docs.expect("docs"), vec!["v1", "admin", "internal"]);
    }

    #[test]
    fn with_description_sets_operation_description() {
        let cfg = OpenApiRouteConfig::default().with_description("desc");
        assert_eq!(cfg.description.as_deref(), Some("desc"));
    }

    #[test]
    fn consumes_methods_set_request_content_type() {
        let query_cfg = OpenApiRouteConfig::default().consumes_query::<Payload>();
        assert_eq!(query_cfg.extra_parameters.len(), 2);

        let json_cfg = OpenApiRouteConfig::default().consumes_json::<Payload>();
        assert_eq!(
            json_cfg.request_content_type.as_deref(),
            Some("application/json")
        );
        assert!(json_cfg.request_schema.is_some());

        let form_cfg = OpenApiRouteConfig::default().consumes_form::<Payload>();
        assert_eq!(
            form_cfg.request_content_type.as_deref(),
            Some("application/x-www-form-urlencoded")
        );
        assert!(form_cfg.request_schema.is_some());

        let multipart_cfg = OpenApiRouteConfig::default().consumes_multipart();
        assert_eq!(
            multipart_cfg.request_content_type.as_deref(),
            Some("multipart/form-data")
        );

        let stream_cfg = OpenApiRouteConfig::default().consumes_stream();
        assert_eq!(
            stream_cfg.request_content_type.as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(
            stream_cfg.request_schema.expect("schema").format.as_deref(),
            Some("binary")
        );
    }

    #[test]
    fn produces_helpers_set_expected_response_schema_and_content_type() {
        fn apply(cfg: OpenApiRouteConfig) -> serde_json::Value {
            let mut op = OpenApiOperation::default();
            cfg.apply_to_operation(&mut op, &mut BTreeMap::new());
            serde_json::to_value(op).expect("serialize")
        }

        let text_json = apply(OpenApiRouteConfig::default().produces_text(200));
        assert!(
            text_json["responses"]["200"]["content"]
                .get("text/plain; charset=utf-8")
                .is_some()
        );
        assert_eq!(
            text_json["responses"]["200"]["content"]["text/plain; charset=utf-8"]["schema"]["type"],
            "string"
        );

        let empty_json_json = apply(OpenApiRouteConfig::default().produces_empty_json(200));
        assert!(
            empty_json_json["responses"]["200"]["content"]
                .get("application/json")
                .is_some()
        );
        assert_eq!(
            empty_json_json["responses"]["200"]["content"]["application/json"]["schema"]["type"],
            "object"
        );

        let form_json = apply(OpenApiRouteConfig::default().produces_form::<ResponsePayload>(200));
        assert!(
            form_json["responses"]["200"]["content"]
                .get("application/x-www-form-urlencoded")
                .is_some()
        );
        assert_eq!(
            form_json["responses"]["200"]["content"]["application/x-www-form-urlencoded"]["schema"]
                ["type"],
            "string"
        );

        let empty_form_json = apply(OpenApiRouteConfig::default().produces_empty_form(200));
        assert!(
            empty_form_json["responses"]["200"]["content"]
                .get("application/x-www-form-urlencoded")
                .is_some()
        );
        assert_eq!(
            empty_form_json["responses"]["200"]["content"]["application/x-www-form-urlencoded"]["schema"]
                ["type"],
            "object"
        );

        let stream_json = apply(OpenApiRouteConfig::default().produces_stream(200));
        assert!(
            stream_json["responses"]["200"]["content"]
                .get("application/octet-stream")
                .is_some()
        );
        assert_eq!(
            stream_json["responses"]["200"]["content"]["application/octet-stream"]["schema"]["format"],
            "binary"
        );

        let sse_json = apply(OpenApiRouteConfig::default().produces_sse(200));
        assert!(
            sse_json["responses"]["200"]["content"]
                .get("text/event-stream")
                .is_some()
        );
        assert_eq!(
            sse_json["responses"]["200"]["content"]["text/event-stream"]["schema"]["title"],
            "SSE stream"
        );
    }

    #[test]
    fn produces_form_example_encodes_object_into_string_example() {
        #[derive(Serialize)]
        struct FormOut {
            first: String,
            second: i32,
        }

        let cfg = OpenApiRouteConfig::default().produces_form_example(
            200u16,
            FormOut {
                first: "hello".to_string(),
                second: 7,
            },
        );

        let mut op = OpenApiOperation::default();
        cfg.apply_to_operation(&mut op, &mut BTreeMap::new());
        let op_json = serde_json::to_value(op).expect("serialize");

        assert!(
            op_json["responses"]["200"]["content"]
                .get("application/x-www-form-urlencoded")
                .is_some()
        );
        assert_eq!(
            op_json["responses"]["200"]["content"]["application/x-www-form-urlencoded"]["schema"]["type"],
            "string"
        );
        assert_eq!(
            op_json["responses"]["200"]["content"]["application/x-www-form-urlencoded"]["example"],
            "first=hello&second=7"
        );
    }

    #[test]
    fn produces_multiple_status_codes() {
        #[derive(Serialize, Default)]
        struct UserDto {
            id: u64,
        }
        #[derive(Serialize, Default)]
        struct ErrorDto {
            message: String,
        }

        let cfg = OpenApiRouteConfig::default()
            .produces_json::<UserDto>(200)
            .produces_json::<ErrorDto>(404);

        let mut op = OpenApiOperation::default();
        cfg.apply_to_operation(&mut op, &mut BTreeMap::new());
        let op_json = serde_json::to_value(op).expect("serialize");

        // Both statuses should appear
        assert!(
            op_json["responses"]["200"]["content"]
                .get("application/json")
                .is_some()
        );
        assert!(
            op_json["responses"]["404"]["content"]
                .get("application/json")
                .is_some()
        );
        // Default 200 is replaced by explicit responses
        assert_eq!(
            op_json["responses"]
                .as_object()
                .expect("responses object")
                .len(),
            2
        );
    }

    #[test]
    fn explicit_responses_replace_default_200() {
        let cfg = OpenApiRouteConfig::default().produces_json::<ResponsePayload>(201);

        let mut op = OpenApiOperation::default();
        cfg.apply_to_operation(&mut op, &mut BTreeMap::new());
        let op_json = serde_json::to_value(op).expect("serialize");

        // The default "200" must be gone - only "201" remains
        assert!(op_json["responses"].get("200").is_none());
        assert!(
            op_json["responses"]["201"]["content"]
                .get("application/json")
                .is_some()
        );
        assert_eq!(op_json["responses"]["201"]["description"], "Created");
    }

    #[test]
    fn merge_does_not_override_existing_responses() {
        let base = OpenApiRouteConfig::default().produces_json::<ResponsePayload>(200);
        let other = OpenApiRouteConfig::default()
            .produces_text(200)
            .produces_json::<ResponsePayload>(404);

        let merged = base.merge(&other);

        let mut op = OpenApiOperation::default();
        merged.apply_to_operation(&mut op, &mut BTreeMap::new());
        let op_json = serde_json::to_value(op).expect("serialize");

        // 200 should keep JSON (from base), not be overridden by text (from other)
        assert!(
            op_json["responses"]["200"]["content"]
                .get("application/json")
                .is_some()
        );
        assert!(
            op_json["responses"]["200"]["content"]
                .get("text/plain; charset=utf-8")
                .is_none()
        );
        // 404 should come from other
        assert!(
            op_json["responses"]["404"]["content"]
                .get("application/json")
                .is_some()
        );
    }

    #[test]
    fn into_status_code_works_for_u16_and_http_status_code() {
        assert_eq!(200u16.into_status_code(), 200);
        assert_eq!(201.into_status_code(), 201);
        assert_eq!(202u32.into_status_code(), 202);
        assert_eq!(http::StatusCode::NOT_FOUND.into_status_code(), 404);
        assert_eq!(http::StatusCode::CREATED.into_status_code(), 201);
    }

    #[cfg(feature = "problem-details")]
    mod problem_tests {
        use super::*;

        #[test]
        fn produces_problem_generates_problem_json_schema_for_status() {
            let cfg = OpenApiRouteConfig::default().produces_problem(400u16);
            let mut op = OpenApiOperation::default();
            cfg.apply_to_operation(&mut op, &mut BTreeMap::new());
            let op_json = serde_json::to_value(op).expect("serialize");

            let content = &op_json["responses"]["400"]["content"]["application/problem+json"];
            assert!(
                content.is_object(),
                "application/problem+json content should exist"
            );
            assert_eq!(content["example"]["title"], "Bad Request");
            assert_eq!(content["example"]["status"], 400);
            assert_eq!(
                content["example"]["type"],
                "https://tools.ietf.org/html/rfc9110"
            );
            assert_eq!(op_json["responses"]["400"]["description"], "Bad Request");
            // Default "200" must be gone
            assert!(op_json["responses"].get("200").is_none());
        }

        #[test]
        fn produces_problem_example_uses_provided_value() {
            #[derive(Serialize)]
            struct CustomProblem {
                r#type: String,
                title: String,
                status: u16,
                detail: String,
            }

            let cfg = OpenApiRouteConfig::default().produces_problem_example(
                422u16,
                CustomProblem {
                    r#type: "https://tools.ietf.org/html/rfc9110".into(),
                    title: "Unprocessable Content".into(),
                    status: 422,
                    detail: "Validation failed".into(),
                },
            );

            let mut op = OpenApiOperation::default();
            cfg.apply_to_operation(&mut op, &mut BTreeMap::new());
            let op_json = serde_json::to_value(op).expect("serialize");

            let content = &op_json["responses"]["422"]["content"]["application/problem+json"];
            assert!(
                content.is_object(),
                "application/problem+json content should exist"
            );
            assert_eq!(content["example"]["detail"], "Validation failed");
            assert_eq!(content["example"]["status"], 422);
            assert_eq!(
                op_json["responses"]["422"]["description"],
                "Unprocessable Entity"
            );
        }

        #[test]
        fn produces_problem_composes_with_other_status_responses() {
            let cfg = OpenApiRouteConfig::default()
                .produces_json::<ResponsePayload>(200)
                .produces_problem(400)
                .produces_problem(500);

            let mut op = OpenApiOperation::default();
            cfg.apply_to_operation(&mut op, &mut BTreeMap::new());
            let op_json = serde_json::to_value(op).expect("serialize");

            assert!(
                op_json["responses"]["200"]["content"]
                    .get("application/json")
                    .is_some()
            );
            assert!(
                op_json["responses"]["400"]["content"]
                    .get("application/problem+json")
                    .is_some()
            );
            assert!(
                op_json["responses"]["500"]["content"]
                    .get("application/problem+json")
                    .is_some()
            );
            assert_eq!(op_json["responses"].as_object().unwrap().len(), 3);
        }
    }

    #[test]
    fn produces_multipart_sets_response_content_type() {
        let cfg = OpenApiRouteConfig::default().produces_multipart(200u16);
        let resp = cfg.responses.get(&200u16).expect("200 response defined");
        match resp {
            ResponseBody::Content { content_type, .. } => {
                assert_eq!(content_type, "multipart/form-data");
            }
            _ => panic!("expected Content variant"),
        }
    }
}
