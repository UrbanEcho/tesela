"""Immutable typed plans. Plans never execute themselves."""

from __future__ import annotations

from dataclasses import dataclass, replace
from types import MappingProxyType
from typing import Any, Generic, Iterator, Mapping, TypeVar

from .expr import AggregateExpr, Expr, Order
from .model import LinkDefinition

T = TypeVar("T")
S = TypeVar("S")


@dataclass(frozen=True, slots=True)
class Page(Generic[T]):
    """One page of results.

    `next_cursor` is opaque: pass it unchanged to `after()` to resume strictly
    after this page's last row. It is `None` when no further row can be reached;
    `truncated` then tells whether more rows match, which happens only for
    objects declared without a key.
    """

    items: tuple[T, ...]
    next_cursor: str | None = None
    truncated: bool = False

    def __iter__(self) -> Iterator[T]:
        return iter(self.items)


@dataclass(frozen=True, slots=True)
class Execution(Generic[T]):
    value: T
    receipt: Mapping[str, Any]
    revision: str | None = None


@dataclass(frozen=True, slots=True)
class AggregationResult:
    """Aggregate rows. `overlapping` tells that a record belongs to several groups,
    so the groups do not add up to the whole."""

    groups: tuple[Mapping[str, Any], ...]
    overlapping: bool = False


@dataclass(frozen=True, slots=True)
class BatchResult:
    rows_affected: int | None


@dataclass(frozen=True, slots=True)
class Query(Generic[T]):
    model: type[T]
    predicates: tuple[Expr[bool], ...] = ()
    orders: tuple[Order, ...] = ()
    page_limit: int | None = None
    page_cursor: str | None = None

    def where(self, *predicates: Expr[bool]) -> Query[T]:
        if not predicates:
            raise ValueError("where requires at least one predicate")
        return replace(self, predicates=self.predicates + predicates)

    def order_by(self, *orders: Order) -> Query[T]:
        return replace(self, orders=self.orders + orders)

    def limit(self, value: int) -> Query[T]:
        if value < 1:
            raise ValueError("limit must be at least 1")
        return replace(self, page_limit=value)

    def after(self, cursor: str) -> Query[T]:
        """Resume strictly after the last row of a previous page's `next_cursor`."""
        return replace(self, page_cursor=cursor)

    def group_by(self, *fields: str) -> Aggregate[T]:
        return Aggregate(self.model, self.predicates, fields)

    def _wire(self) -> dict[str, Any]:
        query: dict[str, Any] = {"sort": [item._wire() for item in self.orders]}
        if self.predicates:
            filters = [item._wire() for item in self.predicates]
            query["filter"] = filters[0] if len(filters) == 1 else {"op": "and", "args": filters}
        if self.page_limit is not None:
            query["limit"] = self.page_limit
        if self.page_cursor is not None:
            query["cursor"] = self.page_cursor
        return query


def query(model: type[T]) -> Query[T]:
    return Query(model)


@dataclass(frozen=True, slots=True)
class Get(Generic[T]):
    model: type[T]
    key: Any


def get(model: type[T], key: Any) -> Get[T]:
    return Get(model, key)


@dataclass(frozen=True, slots=True)
class Create(Generic[T]):
    value: T


def create(value: T) -> Create[T]:
    return Create(value)


@dataclass(frozen=True, slots=True)
class Update(Generic[T]):
    model: type[T]
    key: Any
    changes: Mapping[str, Any]
    preconditions: tuple[Expr[bool], ...] = ()
    revision: str | None = None

    def require(self, predicate: Expr[bool]) -> Update[T]:
        return replace(self, preconditions=self.preconditions + (predicate,))

    def if_revision(self, revision: str) -> Update[T]:
        return replace(self, revision=revision)


def update(model: type[T], key: Any, **changes: Any) -> Update[T]:
    if not changes:
        raise ValueError("update requires at least one changed field")
    return Update(model, key, MappingProxyType(dict(changes)))


@dataclass(frozen=True, slots=True)
class Delete(Generic[T]):
    model: type[T]
    key: Any
    preconditions: tuple[Expr[bool], ...] = ()
    revision: str | None = None

    def require(self, predicate: Expr[bool]) -> Delete[T]:
        return replace(self, preconditions=self.preconditions + (predicate,))

    def if_revision(self, revision: str) -> Delete[T]:
        return replace(self, revision=revision)


def delete(model: type[T], key: Any) -> Delete[T]:
    return Delete(model, key)


@dataclass(frozen=True, slots=True)
class Upsert(Generic[T]):
    value: T
    preconditions: tuple[Expr[bool], ...] = ()
    revision: str | None = None

    def require(self, predicate: Expr[bool]) -> Upsert[T]:
        return replace(self, preconditions=self.preconditions + (predicate,))

    def if_revision(self, revision: str) -> Upsert[T]:
        return replace(self, revision=revision)


def upsert(value: T) -> Upsert[T]:
    return Upsert(value)


MutationPlan = Create[Any] | Update[Any] | Delete[Any] | Upsert[Any]


@dataclass(frozen=True, slots=True)
class Batch:
    items: tuple[MutationPlan, ...]


def batch(*items: MutationPlan) -> Batch:
    if not items:
        raise ValueError("batch requires at least one mutation")
    return Batch(items)


@dataclass(frozen=True, slots=True)
class Traverse(Generic[T]):
    link: LinkDefinition[Any, T]
    source_key: Any
    predicates: tuple[Expr[bool], ...] = ()
    orders: tuple[Order, ...] = ()
    page_limit: int | None = None
    page_cursor: str | None = None

    def where(self, *predicates: Expr[bool]) -> Traverse[T]:
        return replace(self, predicates=self.predicates + predicates)

    def order_by(self, *orders: Order) -> Traverse[T]:
        return replace(self, orders=self.orders + orders)

    def limit(self, value: int) -> Traverse[T]:
        return replace(self, page_limit=value)

    def after(self, cursor: str) -> Traverse[T]:
        """Resume strictly after the last row of a previous page's `next_cursor`."""
        return replace(self, page_cursor=cursor)


def traverse(link: LinkDefinition[S, T], source_key: Any) -> Traverse[T]:
    return Traverse(link, source_key)


@dataclass(frozen=True, slots=True)
class Aggregate(Generic[T]):
    model: type[T]
    predicates: tuple[Expr[bool], ...]
    groups: tuple[str, ...]
    aggregations: tuple[tuple[str, AggregateExpr], ...] = ()
    scopes: tuple[Mapping[str, Any], ...] = ()

    def agg(self, **expressions: AggregateExpr) -> Aggregate[T]:
        return replace(self, aggregations=self.aggregations + tuple(expressions.items()))

    def through(self, *links: LinkDefinition[Any, Any], where: Expr[bool] | None = None,
                group_by: Mapping[str, str] | None = None) -> Aggregate[T]:
        """Filter or group by the records reached by following `links` in order.

        `group_by` maps output columns to properties of the last object. Each
        record of the measured object counts once per group.
        """
        if not links:
            raise ValueError("through requires at least one link")
        scope: dict[str, Any] = {"through": [link.name for link in links]}
        if where is not None:
            scope["filter"] = where._wire()
        if group_by:
            scope["group_by"] = [{"property": name, "alias": alias} for alias, name in group_by.items()]
        return replace(self, scopes=self.scopes + (MappingProxyType(scope),))

    def _wire(self) -> dict[str, Any]:
        result: dict[str, Any] = {"group_by": list(self.groups),
                                  "aggregations": [expr._wire(alias) for alias, expr in self.aggregations]}
        if self.predicates:
            filters = [item._wire() for item in self.predicates]
            result["filter"] = filters[0] if len(filters) == 1 else {"op": "and", "args": filters}
        if self.scopes:
            result["links"] = [dict(scope) for scope in self.scopes]
        return result
