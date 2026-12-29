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
use async_graphql::parser::parse_query;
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
use crate::expansion;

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
    Error::new(msg).extend_with(move |_, e| e.set("details", details))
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
///
/// [`ComplexityLimit::with_root_costs`] gives root fields their own
/// `complexity` (Absinthe's `complexity(20)` or `complexity(fn args, child
/// -> ... end)`), as the Library API declares them.
#[derive(Clone)]
pub struct ComplexityLimit {
    pub max: usize,
    root_costs: Option<RootCosts>,
}

/// A root field's own complexity: called with the field's name, its
/// arguments (variables resolved; an argument left out is absent, so the
/// callback applies the schema default) and its children's complexity.
/// `None` keeps Absinthe's default, `1 + children`.
pub type RootCosts =
    Arc<dyn Fn(&str, &IndexMap<Name, Value>, usize) -> Option<usize> + Send + Sync>;

impl ComplexityLimit {
    /// The limit `max`, with `costs` for root fields.
    pub fn with_root_costs(max: usize, costs: RootCosts) -> Self {
        Self {
            max,
            root_costs: Some(costs),
        }
    }
}

impl std::fmt::Debug for ComplexityLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComplexityLimit")
            .field("max", &self.max)
            .field("root_costs", &self.root_costs.is_some())
            .finish()
    }
}

impl Default for ComplexityLimit {
    fn default() -> Self {
        Self {
            max: MAX_COMPLEXITY,
            root_costs: None,
        }
    }
}

impl ExtensionFactory for ComplexityLimit {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(ComplexityCheck {
            max: self.max,
            root_costs: self.root_costs.clone(),
            state: Mutex::default(),
        })
    }
}

#[derive(Default)]
struct Parsed {
    operation_name: Option<String>,
    document: Option<ExecutableDocument>,
    variables: Variables,
}

struct ComplexityCheck {
    max: usize,
    root_costs: Option<RootCosts>,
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
        // Before `next.run`, whose depth check is what an expanding document
        // attacks. A document that does not parse gets its error from there.
        if let Ok(document) = parse_query(query)
            && let Some(message) = expansion::refusal(&document)
        {
            return Err(ServerError::new(message, None));
        }
        let document = next.run(ctx, query, variables).await?;
        self.with_state(|s| {
            s.document = Some(document.clone());
            s.variables = variables.clone();
        });
        Ok(document)
    }

    async fn validation(
        &self,
        ctx: &ExtensionContext<'_>,
        next: NextValidation<'_>,
    ) -> Result<ValidationResult, Vec<ServerError>> {
        let result = next.run(ctx).await?;
        // Signed-in callers only: a stranger who knows the node id is held to
        // the limit of `/api/graphql`.
        let trusted_p2p = ctx
            .data_opt::<GqlCtx>()
            .is_some_and(|c| matches!(c.source, Source::P2p { .. }) && c.principal.is_some());
        if trusted_p2p {
            return Ok(result);
        }
        let errors = self.with_state(|s| {
            let document = s.document.as_ref()?;
            let (name, op) = selected_operation(document, s.operation_name.as_deref())?;
            let costs = self.root_costs.as_ref().map(|c| (c, &s.variables));
            Some(too_complex(document, name, op, self.max, costs))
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
    costs: Option<(&RootCosts, &Variables)>,
) -> Vec<ServerError> {
    let mut walk = Walk {
        fragments: &document.fragments,
        memo: HashMap::new(),
        max,
        errors: Vec::new(),
        costs,
    };
    let complexity = walk.selection_set(&op.node.selection_set.node, true);
    if complexity > max {
        let node = name.map_or_else(|| "Operation".to_owned(), |n| format!("Operation {n}"));
        walk.error(&node, complexity, op.pos);
        walk.descend(&op.node.selection_set.node, true);
    }
    walk.errors.reverse();
    walk.errors
}

struct Walk<'a> {
    fragments: &'a HashMap<Name, Positioned<FragmentDefinition>>,
    /// Keyed by fragment name and whether it is spread at the root.
    memo: HashMap<(&'a str, bool), usize>,
    max: usize,
    errors: Vec<ServerError>,
    costs: Option<(&'a RootCosts, &'a Variables)>,
}

impl<'a> Walk<'a> {
    fn error(&mut self, node: &str, complexity: usize, pos: Pos) {
        self.errors.push(ServerError::new(
            too_complex_message(node, complexity, self.max),
            Some(pos),
        ));
    }

    fn selection_set(&mut self, set: &'a SelectionSet, root: bool) -> usize {
        set.items
            .iter()
            .map(|s| self.selection(&s.node, root))
            .sum()
    }

    fn selection(&mut self, selection: &'a Selection, root: bool) -> usize {
        match selection {
            Selection::Field(field) => {
                let children = self.selection_set(&field.node.selection_set.node, false);
                let own = if root {
                    self.root_cost(&field.node, children)
                } else {
                    None
                };
                own.unwrap_or(1 + children)
            }
            Selection::InlineFragment(inline) => {
                self.selection_set(&inline.node.selection_set.node, root)
            }
            Selection::FragmentSpread(spread) => {
                self.fragment(spread.node.fragment_name.node.as_str(), root)
            }
        }
    }

    /// The root field's own complexity from [`RootCosts`], if any.
    fn root_cost(
        &self,
        field: &async_graphql::parser::types::Field,
        children: usize,
    ) -> Option<usize> {
        let (costs, variables) = self.costs?;
        let args: IndexMap<Name, Value> = field
            .arguments
            .iter()
            .filter_map(|(name, value)| {
                let value = value
                    .node
                    .clone()
                    .into_const_with(|var| variables.get(&var).cloned().ok_or(()))
                    .ok()?;
                Some((name.node.clone(), value))
            })
            .collect();
        costs(field.name.node.as_str(), &args, children)
    }

    /// Validation has already refused unknown and cyclic fragments.
    fn fragment(&mut self, name: &'a str, root: bool) -> usize {
        if let Some(&n) = self.memo.get(&(name, root)) {
            return n;
        }
        let n = match self.fragments.get(name) {
            Some(def) => self.selection_set(&def.node.selection_set.node, root),
            None => 0,
        };
        self.memo.insert((name, root), n);
        n
    }

    /// Visits the children of a node that was over the limit.
    fn descend(&mut self, set: &'a SelectionSet, root: bool) {
        for item in &set.items {
            let complexity = self.selection(&item.node, root);
            match &item.node {
                Selection::Field(field) if complexity > self.max => {
                    let node = format!("Field {}", field.node.name.node);
                    self.error(&node, complexity, field.pos);
                    self.descend(&field.node.selection_set.node, false);
                }
                Selection::FragmentSpread(spread) if complexity > self.max => {
                    let node = format!("Spread {}", spread.node.fragment_name.node);
                    self.error(&node, complexity, spread.pos);
                }
                // Absinthe has no text for an inline fragment over the
                // limit; its fields are still checked.
                Selection::InlineFragment(inline) if complexity > self.max => {
                    self.descend(&inline.node.selection_set.node, root);
                }
                _ => {}
            }
        }
    }
}
