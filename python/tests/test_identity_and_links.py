"""Objects without a key, composite keys and links stated as matching rules."""
from __future__ import annotations

import datetime

import pytest
import tesela as ts


@ts.object()
class Trip:
    origin: str
    departure: int


@ts.object(key=("zone", "hour"))
class Count:
    zone: str
    hour: int
    cars: int = 0


TripsOfCount = ts.link("trips_of_count", Count, Trip,
                       matching=(ts.equal("zone", "origin"), ts.equal("hour", "departure")))
CountsOfZone = ts.link("counts_of_zone", Trip, Count, matching=(ts.equal("origin", "zone"),))

TRIPS = [Trip("a", 7), Trip("a", 7), Trip("b", 7)]
CONTEXT = ts.context("ana", request_id="identity")


def runtime() -> ts.Runtime:
    engine = ts.Runtime({Trip: ts.backend(scan=lambda _: iter(TRIPS)), Count: ts.MemoryBackend()},
                        policy=ts.policy.allow_all, links={TripsOfCount: None})
    for zone, hour in (("a", 7), ("a", 8)):
        engine.run(ts.create(Count(zone, hour, hour * 10)), CONTEXT)
    return engine


def test_objects_without_a_key_are_read_and_measured() -> None:
    engine = runtime()
    assert len(engine.run(ts.query(Trip), CONTEXT).items) == 3
    page = engine.run(ts.query(Trip).limit(2), CONTEXT)
    assert (len(page.items), page.next_cursor, page.truncated) == (2, None, True)
    counted = engine.run(ts.query(Trip).group_by("origin").agg(trips=ts.count()), CONTEXT)
    assert [dict(group) for group in counted.groups] == [{"origin": "a", "trips": 2}, {"origin": "b", "trips": 1}]
    with pytest.raises(ts.Error, match="no primary key"):
        engine.run(ts.get(Trip, "a"), CONTEXT)


def test_a_composite_key_is_passed_as_a_tuple() -> None:
    engine = runtime()
    assert engine.run(ts.get(Count, ("a", 8)), CONTEXT) == Count("a", 8, 80)
    assert engine.run(ts.get(Count, ("a", 6)), CONTEXT) is None


def test_a_matching_rule_needs_no_resolver() -> None:
    page = runtime().run(ts.traverse(TripsOfCount, ("a", 7)), CONTEXT)
    assert page.items == (Trip("a", 7), Trip("a", 7))


def test_an_aggregate_follows_a_link_without_counting_twice() -> None:
    engine = ts.Runtime({Trip: ts.backend(scan=lambda _: iter(TRIPS)), Count: ts.MemoryBackend()},
                        policy=ts.policy.allow_all, links={CountsOfZone: None})
    for zone, hour, cars in (("a", 7, 1), ("a", 8, 1), ("a", 9, 2)):
        engine.run(ts.create(Count(zone, hour, cars)), CONTEXT)
    plan = ts.query(Trip).group_by().agg(trips=ts.count()).through(CountsOfZone, group_by={"cars": "cars"})
    result = engine.run(plan, CONTEXT)
    assert [dict(group) for group in result.groups] == [
        {"cars": None, "trips": 1}, {"cars": 1, "trips": 2}, {"cars": 2, "trips": 2}]
    assert result.overlapping


def test_conditions_state_their_tolerance_and_relation() -> None:
    link = ts.link("around", Count, Count, matching=(
        ts.near("hour", "hour", datetime.timedelta(minutes=5)),
        ts.spatial("zone", "zone", "within_meters", meters=50)))
    assert [item["kind"] for item in link._wire()["matching"]] == ["near", "spatial"]
    assert link._wire()["matching"][0]["tolerance"] == {"seconds": 300.0}
    assert "cardinality" not in link._wire()
    with pytest.raises(ValueError, match="meters"):
        ts.spatial("zone", "zone", "within_meters")
