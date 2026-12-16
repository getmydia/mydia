//! Errors as the player expects them from Absinthe: resolver messages, extra
//! keys at the top level of the error object, Absinthe's validation texts
//! and its complexity limit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_graphql::extensions::{
    Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextPrepareRequest,
    NextValidation,
};
use async_graphql::indexmap::IndexMap;
use async_graphql::parser::types::{
    DocumentOperations, ExecutableDocument, FragmentDefinition, OperationDefinition, Selection,
    SelectionSet,
};
use async_graphql::{
    Error, ErrorExtensions as _, Name, PathSegment, Pos, Positioned, Request, Response,
    ServerError, ServerResult, ValidationResult, Value, Variables,
};
use async_trait::async_trait;

use crate::context::{GqlCtx, Source};

/// `MydiaWeb.Schema.Middleware.RequireAuth`'s message.
pub const AUTHENTICATION_REQUIRED: &str = "Authentication required";

/// Absinthe's `max_complexity` on `/api/graphql`.
pub const MAX_COMPLEXITY: usize = 200;

/// The error for an anonymous caller on a protected field.
pub fn authentication_required() -> Error {
    Error::new(AUTHENTICATION_REQUIRED)
}

/// A resolver's refusal (`{:error, :unauthorized}`).
pub fn unauthorized() -> Error {
    Error::new("unauthorized")
}

/// `{:error, message: msg, details: details}`: `details` sits at the top
/// level of the error object, next to `message` (see [`to_json`]).
pub fn message_with(msg: impl Into<String>, details: serde_json::Value) -> Error {
    let details = Value::from_json(details).unwrap_or(Value::Null);
    Error::new(msg).extend_with(move |_, e| e.set("details", details.clone()))
}

/// Makes a response read as Absinthe's:
///
/// - Validation messages in Absinthe's text: `Unknown field "f" on type
///   "T".` becomes `Cannot query field "f" on type "T".`; `Unknown argument
///   "a" on field "f" of type "T".` is already Absinthe's. Suggestions must
///   be off (`disable_suggestions`), as Absinthe adds none to these. The
///   complexity text comes from [`ComplexityLimit`].
/// - A field whose resolver failed is `null` in `data`. async-graphql leaves
///   it out of its parent object (and `data` is `null` when every root
///   field failed). The field itself is nulled, which is Absinthe's answer
///   for a nullable field; for a non-null one Absinthe nulls the parent
///   instead, so a field that can fail should be nullable as in Elixir.
pub fn absinthe_compat(resp: &mut Response) {
    for error in &mut resp.errors {
        if let Some(rest) = error.message.strip_prefix("Unknown field ") {
            error.message = format!("Cannot query field {rest}");
        }
        if !error.path.is_empty() {
            null_at(&mut resp.data, &error.path);
        }
    }
}

/// Sets the first missing key along `path` to `null`.
fn null_at(data: &mut Value, path: &[PathSegment]) {
    if matches!(data, Value::Null) {
        *data = Value::Object(IndexMap::new());
    }
    let mut node = data;
    for segment in path {
        node = match (node, segment) {
            (Value::Object(map), PathSegment::Field(key)) => {
                let key = Name::new(key);
                if !map.contains_key(&key) {
                    map.insert(key, Value::Null);
                    return;
                }
                match map.get_mut(&key) {
                    Some(next) => next,
                    None => return,
                }
            }
            (Value::List(items), PathSegment::Index(i)) => match items.get_mut(*i) {
                Some(next) => next,
                None => return,
            },
            _ => return,
        };
    }
}

/// The response body as Absinthe writes it: each error's extension keys
/// (from [`message_with`]) at the top level of the error object, and no
/// `data` key when the request failed before execution.
pub fn to_json(resp: &Response) -> serde_json::Value {
    let mut body = serde_json::to_value(resp).unwrap_or_default();
    let Some(obj) = body.as_object_mut() else {
        return body;
    };
    if let Some(serde_json::Value::Array(errors)) = obj.get_mut("errors") {
        for error in errors
            .iter_mut()
            .filter_map(serde_json::Value::as_object_mut)
        {
            if let Some(serde_json::Value::Object(ext)) = error.remove("extensions") {
                for (k, v) in ext {
                    error.entry(k).or_insert(v);
                }
            }
        }
    }
    if obj.get("data").is_some_and(serde_json::Value::is_null) && obj.contains_key("errors") {
        obj.remove("data");
    }
    body
}

/// Absinthe's `analyze_complexity: true, max_complexity: max`: every field
/// costs 1 plus its children, with no list multiplier; a fragment spread
/// costs its fragment. Checked after the other validation rules, as in
/// Absinthe, and skipped for [`Source::P2p`] requests. When the operation is
/// over the limit, each operation, field and spread over it gets
/// `<Operation name|Field name|Spread name> is too complex: complexity is
/// <n> and maximum is <max>` (`complexity/result.ex:64`), in Absinthe's
/// order.
#[derive(Debug, Clone, Copy)]
pub struct ComplexityLimit {
    pub max: usize,
}

impl Default for ComplexityLimit {
    fn default() -> Self {
        Self {
            max: MAX_COMPLEXITY,
        }
    }
}

impl ExtensionFactory for ComplexityLimit {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(ComplexityCheck {
            max: self.max,
            state: Mutex::default(),
        })
    }
}

#[derive(Default)]
struct Parsed {
    operation_name: Option<String>,
    document: Option<ExecutableDocument>,
}

struct ComplexityCheck {
    max: usize,
    state: Mutex<Parsed>,
}

impl ComplexityCheck {
    fn with_state<R>(&self, f: impl FnOnce(&mut Parsed) -> R) -> R {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[async_trait]
impl Extension for ComplexityCheck {
    async fn prepare_request(
        &self,
        ctx: &ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'_>,
    ) -> ServerResult<Request> {
        let name = request.operation_name.clone();
        self.with_state(|s| s.operation_name = name);
        next.run(ctx, request).await
    }

    async fn parse_query(
        &self,
        ctx: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        let document = next.run(ctx, query, variables).await?;
        self.with_state(|s| s.document = Some(document.clone()));
        Ok(document)
    }

    async fn validation(
        &self,
        ctx: &ExtensionContext<'_>,
        next: NextValidation<'_>,
    ) -> Result<ValidationResult, Vec<ServerError>> {
        let result = next.run(ctx).await?;
        let p2p = ctx
            .data_opt::<GqlCtx>()
            .is_some_and(|c| matches!(c.source, Source::P2p { .. }));
        if p2p {
            return Ok(result);
        }
        let errors = self.with_state(|s| {
            let document = s.document.as_ref()?;
            let (name, op) = selected_operation(document, s.operation_name.as_deref())?;
            Some(too_complex(document, name, op, self.max))
        });
        match errors {
            Some(errors) if !errors.is_empty() => Err(errors),
            _ => Ok(result),
        }
    }
}

/// The operation the request runs, as async-graphql selects it.
fn selected_operation<'a>(
    document: &'a ExecutableDocument,
    requested: Option<&str>,
) -> Option<(Option<&'a str>, &'a Positioned<OperationDefinition>)> {
    match (&document.operations, requested) {
        (DocumentOperations::Single(op), None) => Some((None, op)),
        (DocumentOperations::Multiple(ops), Some(name)) => ops
            .get_key_value(name)
            .map(|(name, op)| (Some(name.as_str()), op)),
        (DocumentOperations::Multiple(ops), None) if ops.len() == 1 => ops
            .iter()
            .next()
            .map(|(name, op)| (Some(name.as_str()), op)),
        _ => None,
    }
}

fn too_complex_message(node: &str, complexity: usize, max: usize) -> String {
    format!("{node} is too complex: complexity is {complexity} and maximum is {max}")
}

/// Absinthe's `Complexity.Result`: a prewalk that records an error for each
/// node over `max` and descends into it, and stops at nodes within it. The
/// errors come out in reverse visiting order (`[error | errors]`).
fn too_complex(
    document: &ExecutableDocument,
    name: Option<&str>,
    op: &Positioned<OperationDefinition>,
    max: usize,
) -> Vec<ServerError> {
    let mut walk = Walk {
        fragments: &document.fragments,
        memo: HashMap::new(),
        max,
        errors: Vec::new(),
    };
    let complexity = walk.selection_set(&op.node.selection_set.node);
    if complexity > max {
        let node = name.map_or_else(|| "Operation".to_owned(), |n| format!("Operation {n}"));
        walk.error(&node, complexity, op.pos);
        walk.descend(&op.node.selection_set.node);
    }
    walk.errors.reverse();
    walk.errors
}

struct Walk<'a> {
    fragments: &'a HashMap<Name, Positioned<FragmentDefinition>>,
    memo: HashMap<&'a str, usize>,
    max: usize,
    errors: Vec<ServerError>,
}

impl<'a> Walk<'a> {
    fn error(&mut self, node: &str, complexity: usize, pos: Pos) {
        self.errors.push(ServerError::new(
            too_complex_message(node, complexity, self.max),
            Some(pos),
        ));
    }

    fn selection_set(&mut self, set: &'a SelectionSet) -> usize {
        set.items.iter().map(|s| self.selection(&s.node)).sum()
    }

    fn selection(&mut self, selection: &'a Selection) -> usize {
        match selection {
            Selection::Field(field) => 1 + self.selection_set(&field.node.selection_set.node),
            Selection::InlineFragment(inline) => {
                self.selection_set(&inline.node.selection_set.node)
            }
            Selection::FragmentSpread(spread) => {
                self.fragment(spread.node.fragment_name.node.as_str())
            }
        }
    }

    /// Validation has already refused unknown and cyclic fragments.
    fn fragment(&mut self, name: &'a str) -> usize {
        if let Some(&n) = self.memo.get(name) {
            return n;
        }
        let n = match self.fragments.get(name) {
            Some(def) => self.selection_set(&def.node.selection_set.node),
            None => 0,
        };
        self.memo.insert(name, n);
        n
    }

    /// Visits the children of a node that was over the limit.
    fn descend(&mut self, set: &'a SelectionSet) {
        for item in &set.items {
            let complexity = self.selection(&item.node);
            match &item.node {
                Selection::Field(field) if complexity > self.max => {
                    let node = format!("Field {}", field.node.name.node);
                    self.error(&node, complexity, field.pos);
                    self.descend(&field.node.selection_set.node);
                }
                Selection::FragmentSpread(spread) if complexity > self.max => {
                    let node = format!("Spread {}", spread.node.fragment_name.node);
                    self.error(&node, complexity, spread.pos);
                }
                // Absinthe has no text for an inline fragment over the
                // limit; its fields are still checked.
                Selection::InlineFragment(inline) if complexity > self.max => {
                    self.descend(&inline.node.selection_set.node);
                }
                _ => {}
            }
        }
    }
}
