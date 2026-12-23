//! Typed objects with no key or a composite one, linked by matching fields.

use tesela::prelude::*;

#[derive(Debug, Clone, PartialEq, Object)]
struct Trip {
    origin: String,
    departure: i64,
}

#[derive(Debug, Clone, PartialEq, Object)]
#[tesela(key(zone, hour))]
struct Count {
    zone: String,
    hour: i64,
    cars: i64,
}

#[derive(Link)]
#[tesela(from = Trip, to = Count, matching(origin = zone))]
struct ZoneCounts;

#[derive(Link)]
#[tesela(from = Count, to = Trip, matching(zone = origin, hour = departure))]
struct Trips;

fn trip(origin: &str, departure: i64) -> Trip {
    Trip {
        origin: origin.into(),
        departure,
    }
}

fn runtime() -> Result<Runtime, Error> {
    let trips = backend::<Trip>()
        .scan(|_| Ok(vec![trip("a", 7), trip("a", 7), trip("b", 7)]))
        .build();
    Runtime::builder()
        .object::<Trip>(trips)
        .object::<Count>(MemoryBackend::new())
        .matched_link::<Trips>()
        .matched_link::<ZoneCounts>()
        .policy(tesela::policy::allow_all)
        .build()
}

#[test]
fn the_type_of_a_key_follows_its_fields() -> Result<(), Error> {
    let context = Context::builder("ana").request_id("keys").build()?;
    let runtime = runtime()?;
    let busy = Count {
        zone: "a".into(),
        hour: 7,
        cars: 70,
    };
    runtime.run(create(busy.clone()), &context)?;
    let key = ("a".to_string(), 7);
    assert_eq!(
        runtime.run(get::<Count>(key.clone()), &context)?,
        Some(busy)
    );
    let linked = runtime.run(traverse::<Trips>(key), &context)?;
    assert_eq!(linked.items, [trip("a", 7), trip("a", 7)]);

    let by_hour = query::<Trip>()
        .aggregate()
        .linked(tesela::through::<ZoneCounts>().group_by(Count::hour(), "hour"))
        .agg([count("trips")]);
    let result = runtime.run(by_hour, &context)?;
    let trips: Vec<_> = result
        .groups
        .iter()
        .map(|group| group["trips"].clone())
        .collect();
    assert_eq!(trips, [1.into(), 2.into()], "one trip reaches no count");
    assert!(!result.overlapping);

    let page = runtime.run(query::<Trip>().limit(2), &context)?;
    assert!(page.truncated && page.next_cursor.is_none());
    let error = runtime.run(get::<Trip>(()), &context).err();
    assert_eq!(
        error.map(|error| error.code()),
        Some(tesela::ErrorCode::UnsupportedCapability)
    );
    Ok(())
}
