# Changelog

## Unreleased

### Security

- A property the policy redacts can no longer be inferred. Naming it in a filter, sort, group key, aggregate input or caller precondition is `policy_denied`, in search, traversal, aggregation, mutation, actions and `explain`; before, only sorting was refused, so `max(email)` or `email = guess` revealed it. Mutations return the record without redacted properties, and search and aggregate schemas leave them out.
- A policy that redacts an object's key denies reading its records, because every record and cursor carries the key. Aggregates still work.

### Breaking

- `ObjectType::primary_key` is a list and may be empty. Several properties can identify a record together, whose `Key::Tuple` is an array on the wire. An object type with no key can be filtered, sorted, aggregated and reached by a link, but its records cannot be fetched, changed or paged past the first page. Rust derives take `key = id`, `key(a, b)` or nothing, with `Object::Key` following as a scalar, a tuple or `()`; Python takes `key="id"`, `key=("a", "b")` or nothing. `Backend::batch`, `native_page` and `KeysetPosition::to_filter` take the key as a slice of names, and arrays project to `Key::Tuple` instead of `Key::Bytes`.
- `Cursor` converts to and from `String` with `From`; `FromStr`, which could never fail, is gone.
- `Page` has `truncated`: more rows match and no cursor can reach them, which happens only without a key.
- `LinkType::cardinality` is optional and gains `many_to_one`. Absent means unknown, and an unknown side is treated as one that may repeat. The Rust and Python facades spell the four cardinalities in full and default to unknown.
- Numbers compare, hash and group by magnitude: `5`, `5.0` and an unsigned `5` are equal, and integers beyond 2^53 compare exactly with floats. Before, every integer sorted before every float and negative floats sorted backwards, so `3.5 > 5` held.
- Filters use three-valued logic, as SQL engines do: comparing a missing or null value is unknown and selects nothing, also under `not`, `ne` and `not_in`. Comparing with a null operand is a validation error that points to `is_null`.
- Aggregates ignore missing values: `count(property)` counts present values, `min` and `max` never return null while a value exists, and `sum` of no value is null. Integer sums are exact and stay integers; a result that does not fit is an error.
- Aggregation validates its properties, types and output names, and honors `require_pushdown`. `AggregateAccumulator::new` no longer takes redactions, and `extend` and `finish` return a `Result`.

- Removed `Query.offset`, `TraversalQuery.offset`, the facade `Query::offset` and `.offset()`, the `results.read` `offset` input and `ResultHandle::page(offset, ..)`. `Query` and `TraversalQuery` reject unknown keys, so a leftover `offset` from any client fails loudly.
- Pagination is keyset-only. The opaque `Cursor` (`Query::after(cursor)`, Python `.after(cursor)`) resumes strictly after a page's last row, and `Page.next_cursor` is typed (`Option<Cursor>`, Python `str | None`, and a `TypedDict` in `_native.pyi`) and absent exactly when no row follows. Python `Traverse` also takes `.after()`.
- Unsorted results are ordered by primary key, and the requested sort always ends in a primary-key ascending tiebreak. JSON `null` sorts as missing, before present values under `Asc`.
- `limit` must be in `1..=max_query_limit`: a value outside it is a validation error, never silently clamped. Python `Query.limit` rejects values below 1.
- Removed the 1,000-value handle reference cap (`MAX_REFERENCE_VALUES`): `$handle` and program `$ref` references expand every row, bounded only by the execution row budget; a `$handle` that retains just one page of a larger query (`next_cursor` present) is refused instead of expanding a partial key list. Programs and traversal follow cursors to completion (`ResultHandle::page(context, after, limit)`, `ResultHandle::iter`, `Traverse::after`), and the aggregate fallback walks cursors under a termination guard.
- `search` and `traverse` reject a sort on a property the caller's policy redacts, because the keyset cursor carries the last row's sort values. Traversal charges the row budget for returned rows only.
- An evicted handle reports that its request expired, and `RuntimeBuilder::max_retained_requests` is configurable.
- Native backends must return rows ordered by filter, sort and limit; the keyset position arrives folded into the filter, one extra row is requested, and `native_page` verifies the order and reports a contract error otherwise. A Python `Native.search` returns only records and never a cursor.
- All crates and the Python package are `0.3.0`.

### Fixed

- A cursor has no length bound, so a sort over long values (or long string keys) can always be followed to the last row. Program `$ref` expansion no longer fails when a record guard rejects a long run of backend pages. The `$handle` partial-handle error now points at program `$ref` and `results.read`. `python-test` rebuilds the extension first, and the `_native.pyi` stub imports `NotRequired` and `TypedDict` from `typing_extensions`.

### Added

- Aggregates can filter and group by linked objects (`AggregateQuery::links`, Rust `.aggregate().linked(through::<L>()...)`, Python `.through(link, ...)`), over any number of links. Each record of the measured object counts once per group, so a link that repeats never inflates a figure, and `overlapping` says when a record belongs to several groups. Every link and object on the path is authorized as a traversal, with its row filters and redactions.
- `LinkedAggregate` is that question as an engine-neutral plan with the policy already in its filters. A backend that holds every object and says it supports the plan (`supports_linked_aggregate`) executes it whole; otherwise the runtime does, holding at most `RuntimeBuilder::max_held_rows` records, and refuses instead of returning part of the answer. `Runtime::explain_linked_aggregate` returns the plan and who would execute it.
- Added `conformance::verify_linked_aggregates`, a written table over data that repeats on both sides of the rule.
- Links can state a matching rule: equality on any number of property pairs, numbers or dates within a tolerance, and spatial relations. Equality and numeric tolerance are answered with a filter over the target, so those links need no resolver; the others still need one and are refused without it. The compiler checks that each condition fits the declared types and derives whether following a link can repeat records.
- Traversal stops reading at the first row past the requested page instead of reading every linked row.
- Repositories and Python scans aggregate in one pass over the rows (`aggregate_rows`, `aggregate_residual`) instead of paging through the whole scan.
- Added `conformance::verify_semantics`, which checks the rows a backend's filters select and the values its aggregates return against a written table.

- Added the opaque keyset `Cursor`, `KeysetPosition` and the shared record order (`Sort`, `SortDirection`, `compare_records`) to `tesela-ir`. Pagination has one mechanism: the requested sort plus a mandatory primary-key tiebreak, where missing and `null` sort together before present values under `Asc`. `tesela-backend` re-exports the order types unchanged.
- Added `conformance::verify_cursors` and `CursorFixture`, a backend conformance check driven by a seeding hook: cursor walks are complete, unique and in total order for every sort shape and page size, stable under ties and concurrent writes, end with no cursor on the last page, and reject foreign cursors, malformed cursors and non-positive limits. Memory, repository-scan and native adapters all run it.
- Replaced the Rust and Python application facades with immutable semantic definitions and typed plans executed only by `Runtime`.
- Added explicit contexts, optional lookup, typed execution metadata, suffix filtering, operator/type validation, native aggregate pushdown, streaming bounded repository scans, typed links and action commands, atomic batches, schema inspection, and curated raw namespaces.
- Removed public `Spec`, `BindingsBuilder`, wire mutations/queries, mutable Python query sets, class-level field descriptors, implicit local identity, string policy sentinels, and per-operation facade methods.
- Moved Python typing to inline source and added strict consumer fixtures.
- Capabilities now carry real JSON Schema `input_schema` values derived from object properties, and MCP-style `annotations` (`read_only`, `destructive`, `idempotent`, `open_world`).
- Capability exposure uses whole-token matching; substring matches no longer promote a capability.
- Added `Runtime::invoke` and `Runtime.invoke`, which route a `CapabilityInvocation` through the existing checked paths and return `InvocationOutput`. Retained results are returned as a bounded handle summary; the Python facade rejects `retain_results`.
- Stale-generation invocations now name both generations and tell the caller to fetch the catalog again.
- Breaking: removed `Capability.idempotent`; read idempotency from `Capability.annotations.idempotent`.
- Added a record-level policy hook: `PolicyEngine::guards_records` and `admit_record` let a host admit rows no `Filter` can express. Search refills pages the guard thins out, lookups and traversals refuse rejected records, and aggregation falls back to the residual engine so it only counts admitted rows.
- Added `fields` to `Query` and `TraversalQuery`: results keep only the listed properties (and the primary key). Unknown properties are rejected up front.
- Added a `{object}.aggregate` capability and `InvocationOutput::Aggregate`, and `ExecutionContext::remaining_budget`.
- Retained results now live in a bounded per-request store under stable ids (`h1`, `h2`, ...). Added `results.read` and `results.count_by` capabilities, `{"$handle": id, "field": name}` references in invocation input, `Runtime::handle` and `Runtime::release_handles`.
- Added `Runtime::run_program` with `Program` and `ProgramStep`: a straight-line program of capability calls with `{"$ref": step, "field": name}` references, validated whole (catalog identity, visible capabilities, references, revisions, approvals, backend-call budget) before its first step runs.
- Added `ModelReport`, a model-facing view of an error with its retryability and a recovery hint.
- Reworked engine internals for data-oriented execution with no public API change: allocation-free filters and grouping, one residual engine shared by every row layout, a per-type locked in-memory table with an undo-log batch and link index, lazy repository search encoding, and an aggregate fallback that walks keyset cursors to completion.

All package versions are `0.3.0`.
