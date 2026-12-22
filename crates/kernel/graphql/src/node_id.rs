//! Global node IDs (`MydiaWeb.Schema.Resolvers.NodeId`). Only `Season.id`
//! and `node(id:)` use them; every other `id` field is the raw database id.

use async_graphql::Error;

/// What a node ID names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeRef {
    Movie(String),
    Show(String),
    Episode(String),
    Library(String),
    /// A show id and season number.
    Season(String, i32),
}

/// `movie:<id>`, `show:<id>`, `episode:<id>`, `library:<id>` or
/// `season:<show_id>:<n>`.
pub fn encode(node: NodeRef) -> String {
    match node {
        NodeRef::Movie(id) => format!("movie:{id}"),
        NodeRef::Show(id) => format!("show:{id}"),
        NodeRef::Episode(id) => format!("episode:{id}"),
        NodeRef::Library(id) => format!("library:{id}"),
        NodeRef::Season(show_id, n) => format!("season:{show_id}:{n}"),
    }
}

/// Parses a node ID. An unknown prefix, an empty id, or a season that is
/// not exactly `<show_id>:<integer>` fails with `Invalid node ID`.
pub fn decode(raw: &str) -> Result<NodeRef, Error> {
    decode_opt(raw).ok_or_else(|| Error::new("Invalid node ID"))
}

fn decode_opt(raw: &str) -> Option<NodeRef> {
    let (prefix, rest) = raw.split_once(':')?;
    let id = || Some(rest.to_owned()).filter(|id| !id.is_empty());
    match prefix {
        "movie" => id().map(NodeRef::Movie),
        "show" => id().map(NodeRef::Show),
        "episode" => id().map(NodeRef::Episode),
        "library" => id().map(NodeRef::Library),
        "season" => {
            // `String.split(rest, ":")` must give exactly two parts.
            let mut parts = rest.split(':');
            let (show_id, n) = (parts.next()?, parts.next()?);
            if parts.next().is_some() || show_id.is_empty() {
                return None;
            }
            Some(NodeRef::Season(show_id.to_owned(), n.parse().ok()?))
        }
        _ => None,
    }
}
