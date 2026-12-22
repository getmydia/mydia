#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::sync::Arc;

use mydia_http::services::ServicesBuilder;

trait Greeter: Send + Sync {
    fn greet(&self) -> String;
}

struct English;
impl Greeter for English {
    fn greet(&self) -> String {
        "hello".to_owned()
    }
}

struct French;
impl Greeter for French {
    fn greet(&self) -> String {
        "bonjour".to_owned()
    }
}

#[test]
fn services_return_trait_objects_by_type() {
    let mut builder = ServicesBuilder::default();
    builder.insert::<dyn Greeter>(Arc::new(English)).unwrap();
    builder.insert(Arc::new(42_u32)).unwrap();
    let services = builder.build();

    let greeter = services.get::<dyn Greeter>().expect("greeter registered");
    assert_eq!(greeter.greet(), "hello");
    assert_eq!(*services.clone().get::<u32>().unwrap(), 42);
    assert!(services.get::<String>().is_none());
}

#[test]
fn duplicate_service_is_an_error() {
    let mut builder = ServicesBuilder::default();
    builder.insert::<dyn Greeter>(Arc::new(English)).unwrap();
    let err = builder
        .insert::<dyn Greeter>(Arc::new(French))
        .expect_err("a second Greeter must be refused");
    assert!(err.contains("Greeter"), "{err}");
    // The first registration stays.
    assert_eq!(
        builder.build().get::<dyn Greeter>().unwrap().greet(),
        "hello"
    );
}
