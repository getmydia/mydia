//! Node IDs, against `MydiaWeb.Schema.Resolvers.NodeId`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use mydia_graphql::node_id::{NodeRef, decode, encode};

#[test]
fn node_id_round_trip_and_invalid_prefix() {
    let uuid = "3f1b9a4e-2c7d-4f52-9a11-8d2e6c0b7f31";
    let cases = [
        (NodeRef::Movie(uuid.to_owned()), format!("movie:{uuid}")),
        (NodeRef::Show("7".to_owned()), "show:7".to_owned()),
        (NodeRef::Episode("e".to_owned()), "episode:e".to_owned()),
        (NodeRef::Library("l".to_owned()), "library:l".to_owned()),
        (
            NodeRef::Season(uuid.to_owned(), 2),
            format!("season:{uuid}:2"),
        ),
    ];
    for (node, text) in cases {
        assert_eq!(encode(node.clone()), text);
        assert_eq!(decode(&text).unwrap(), node);
    }
    assert_eq!(
        decode("season:s:-1").unwrap(),
        NodeRef::Season("s".to_owned(), -1)
    );

    for bad in [
        "collection:abc",
        "abc",
        "",
        "movie:",
        "season:abc",
        "season:abc:x",
        "season::2",
        "season:a:b:2",
        "Movie:abc",
    ] {
        assert_eq!(decode(bad).unwrap_err().message, "Invalid node ID", "{bad}");
    }
}
