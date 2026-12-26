//! A limit on what a document expands to, checked before anything walks it.
//!
//! async-graphql measures a document's depth by walking a fragment again at
//! every spread, so thirty short fragments that each spread the next one
//! three times keep a worker thread busy for years, before validation, the
//! complexity limit or any resolver's guard. Introspection has the same shape
//! at run time: `fields { type { fields { type ... } } }` returns the whole
//! schema again at each level, at a complexity of a few points. Neither needs
//! an account, so both are refused here, for every caller.

use std::collections::HashMap;

use async_graphql::parser::types::{
    ExecutableDocument, FragmentDefinition, Selection, SelectionSet,
};
use async_graphql::{Name, Positioned};

/// Selections a document may have once its fragments are expanded. The
/// player's largest document is far below it.
pub(crate) const MAX_SELECTIONS: usize = 10_000;

/// Fragment spreads and nested selection sets followed before giving up, so
/// a long chain of fragments cannot use up the stack. async-graphql refuses
/// documents deeper than 32 levels.
const MAX_DEPTH: usize = 128;

/// The introspection fields that list types or fields: the ones that
/// multiply when nested. Tools nest none of them.
const TYPE_LISTS: [&str; 4] = ["fields", "inputFields", "interfaces", "possibleTypes"];

/// Why `document` must not run, if it must not.
pub(crate) fn refusal(document: &ExecutableDocument) -> Option<&'static str> {
    let mut walk = Walk {
        fragments: &document.fragments,
        memo: HashMap::new(),
        nested_introspection: false,
    };
    let mut selections = 0usize;
    for (_, operation) in document.operations.iter() {
        let size = walk.selection_set(&operation.node.selection_set.node, 0);
        selections = selections.saturating_add(size.selections);
    }
    if selections > MAX_SELECTIONS {
        Some("The query is too large once its fragments are expanded")
    } else if walk.nested_introspection {
        Some("The query nests introspection fields too deeply")
    } else {
        None
    }
}

/// What a selection set expands to.
#[derive(Clone, Copy, Default)]
struct Size {
    selections: usize,
    /// How deep [`TYPE_LISTS`] fields nest in it.
    type_lists: usize,
}

const TOO_LARGE: Size = Size {
    selections: usize::MAX,
    type_lists: 0,
};

struct Walk<'a> {
    fragments: &'a HashMap<Name, Positioned<FragmentDefinition>>,
    /// Each fragment is measured once. It holds [`TOO_LARGE`] while it is
    /// being measured, so a cycle is refused.
    memo: HashMap<&'a str, Size>,
    nested_introspection: bool,
}

impl<'a> Walk<'a> {
    fn selection_set(&mut self, set: &'a SelectionSet, depth: usize) -> Size {
        if depth > MAX_DEPTH {
            return TOO_LARGE;
        }
        let mut total = Size::default();
        for item in &set.items {
            let size = self.selection(&item.node, depth + 1);
            total.selections = total
                .selections
                .saturating_add(size.selections)
                .saturating_add(1);
            total.type_lists = total.type_lists.max(size.type_lists);
        }
        total
    }

    fn selection(&mut self, selection: &'a Selection, depth: usize) -> Size {
        match selection {
            Selection::Field(field) => {
                let mut size = self.selection_set(&field.node.selection_set.node, depth);
                let name = field.node.name.node.as_str();
                if TYPE_LISTS.contains(&name) {
                    size.type_lists += 1;
                } else if matches!(name, "__schema" | "__type") && size.type_lists > 1 {
                    self.nested_introspection = true;
                }
                size
            }
            Selection::InlineFragment(inline) => {
                self.selection_set(&inline.node.selection_set.node, depth)
            }
            Selection::FragmentSpread(spread) => {
                self.fragment(spread.node.fragment_name.node.as_str(), depth)
            }
        }
    }

    fn fragment(&mut self, name: &'a str, depth: usize) -> Size {
        if let Some(size) = self.memo.get(name) {
            return *size;
        }
        // Validation reports an unknown fragment.
        let Some(fragment) = self.fragments.get(name) else {
            return Size::default();
        };
        self.memo.insert(name, TOO_LARGE);
        let size = self.selection_set(&fragment.node.selection_set.node, depth);
        self.memo.insert(name, size);
        size
    }
}
